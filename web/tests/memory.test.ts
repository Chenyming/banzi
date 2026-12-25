import assert from 'node:assert/strict'
import test from 'node:test'
import { createElement } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { RichText } from '../src/components/content'
import { conflicts, diffLines, Patch, SensitiveNote } from '../src/memory/compare'
import {
  browseParams, combine, identity, literal, parseRefs, parseTarget, referenceGroups, type Picked,
} from '../src/memory/model'
import { MemoryReferences } from '../src/memory/references'
import { applyFrames, emptyTranscript, foldReferences, prependHistory, type Row } from '../src/protocol/transcript'
import type { MemoryReference } from '../src/protocol/types'

const ref = (extra: Partial<MemoryReference> = {}): MemoryReference => ({
  type: 'memory_reference', kind: 'entry', action: 'read', origins: ['tool'], deduplicated: 0,
  coverage: 'full', start_char: 0, chars: 3, block: 'global', key: '读写.md', entry_version: 'v1', ...extra,
})

test('块、目录和带转义的完整引用可以往返', () => {
  const targets = [
    { block: 'global', key: '' },
    { block: 'team:组一', key: '测试/蓝牙/' },
    { block: 'tasks:组一', key: 't_1' },
    { block: 'research', key: 'USB/蓝牙 } 回连\\问题.md' },
  ]
  assert.equal(literal(targets[1]), '@memory:team:组一/测试/蓝牙/')
  assert.equal(literal(targets[3]), '@memory:{research/USB/蓝牙 \\} 回连\\\\问题.md}')
  for (const r of targets) assert.deepEqual(parseTarget(literal(r)), r)
  assert.deepEqual(parseRefs(' \n' + targets.map(literal).join('\n') + '\n  '), targets)
})

test('只有正文引用生成导航，代码示例、转义和已有链接均保留原义', () => {
  const text = [
    '示例 \\@memory:skip，@memory:team:固件/路径。@memory:{wiki/蓝牙 \\} 回连.md}',
    '`@memory:example` [@memory:link](https://example.test) @memory:，@memory:global',
    '~~~text', '@memory:code', '~~~',
  ].join('\n')
  const html = renderToStaticMarkup(createElement(RichText, { text, memory: () => {} }))
  assert.deepEqual([...html.matchAll(/class="mem-link">([^<]+)<\/button>/g)].map(match => match[1]),
    ['@memory:team:固件/路径', '@memory:{wiki/蓝牙 } 回连.md}', '@memory:global'])
  assert.match(html, /href="https:\/\/example.test"/)
  assert.doesNotMatch(renderToStaticMarkup(createElement(RichText, { text })), /mem-link/)
})

test('同轮参考跨页折叠，保留读取顺序和匿名异常，不跨版本合并', () => {
  const rows: Row[] = [ref({ action: 'injected', origins: ['user_message'] }), ref({ call_id: 'c1' }),
    ref({ entry_version: 'v2', call_id: 'c2' }), ref({ call_id: 'c3' })].map((event, i) => ({
      key: String(i), frame: { seq: i + 1, session: 's', ts: '', source: 'system', turn_id: i === 3 ? 'u2' : 'u1', event },
    }))
  const folded = foldReferences(rows)
  assert.deepEqual(folded.map(r => r.key), ['0', '3'])
  assert.deepEqual(folded[0].references?.map(r => r.call_id), [undefined, 'c1', 'c2'])
  assert.equal(rows[0].references, undefined)
  const unavailable = ref({ block: undefined, key: undefined, entry_version: undefined, action: 'unavailable', coverage: 'none' })
  const groups = referenceGroups([...folded[0].references!, unavailable, unavailable,
    ref({ kind: 'directory', key: '知识/', entry_version: undefined, coverage: 'summary' })])
  assert.deepEqual([groups.entries, groups.blocks, groups.unavailable, groups.navigation], [2, 1, 2, 1])
  assert.deepEqual(groups.rows.map(g => g.length), [2, 1, 1, 1, 1])
  assert.equal(renderToStaticMarkup(createElement(MemoryReferences, { entries: [], open: () => {} })), '')
  const html = renderToStaticMarkup(createElement(MemoryReferences, { entries: [
    unavailable, ref({ coverage: 'excerpt', start_char: 3, reason: 'delivery_uncertain', commit: 'abc' }),
  ], open: () => {} }))
  assert.match(html, /送达不确定 · 摘录 4–6 字/)
  assert.match(html, /查看当时版本/)
  assert.doesNotMatch(html, /已使用/)
})

test('追加跨页选择不会用另一窗口的新版本覆盖已选条目或候选', () => {
  const old: Picked[] = [
    { title: '初稿', value: { kind: 'draft', proposal_id: 'p1', expected_revision: 2 } },
    { title: '条目', value: { block: 'global', key: 'a.md', entry_version: 'v1' } },
  ]
  const next: Picked[] = [
    { title: '修改', value: { kind: 'draft', proposal_id: 'p1', expected_revision: 3 } },
    { title: '已变更', value: { block: 'global', key: 'a.md', entry_version: 'v2' } },
    { title: '同名', value: { block: 'wiki', key: 'a.md', entry_version: 'v1' } },
  ]
  assert.deepEqual(combine(old, next), [...old, next[2]])
  assert.deepEqual(combine([], next), next)
  assert.notEqual(identity(old[0].value), identity({ kind: 'conflict', proposal_id: 'p1', expected_revision: 2 }))
  assert.notEqual(identity({ kind: 'summary', task: 'x', cycle: 1 }), identity({ kind: 'summary', task: 'x', cycle: 2 }))
})

test('草稿和条目的查询字段分开，保留任务轮次、归档筛选和游标', () => {
  const filters = { query: ' 连接 ', prefix: 'usb/', key: 'a.md', task: 't', cycle: 3, before: '2026-06-01T12:00:00Z', banzi_archived: true }
  const params = (inbox: boolean) => JSON.parse(JSON.stringify(browseParams('demo', inbox, filters, 30)))
  const common = { team: 'demo', query: '连接', task: 't', cursor: 30, limit: 30 }
  assert.deepEqual(params(false), { ...common, prefix: 'usb/', banzi_archived: true })
  assert.deepEqual(params(true), { ...common, inspect: true, cycle: 3, key: 'a.md', before: '2026-06-01T12:00:00.000Z' })
  const discarded = browseParams('demo', true, { ...filters, block: 'global', status: 'discarded' }, 30)
  assert.deepEqual(JSON.parse(JSON.stringify(discarded)), { ...common, inspect: true, cycle: 3, status: 'discarded', before: '2026-06-01T12:00:00.000Z' })
})

test('敏感提示适用于编辑时的本地输入和服务端检查结果', () => {
  for (const params of [{ text: 'Authorization: 示例' }, { text: 'xoxb-example' }, { detected: true }]) {
    assert.match(renderToStaticMarkup(createElement(SensitiveNote, params)), /可能包含敏感内容/)
  }
  assert.equal(renderToStaticMarkup(createElement(SensitiveNote, { text: '普通说明' })), '')
})

test('正文对比独立呈现多处编辑，长段截取上下文，超多行时保持有界', () => {
  assert.deepEqual(diffLines('未改', '未改'), [])
  assert.deepEqual(diffLines('', '正文'), ['+正文'])
  assert.deepEqual(diffLines('旧一\n原文\n旧二', '新一\n原文\n新二'), ['-旧一', '+新一', ' 原文', '-旧二', '+新二'])
  const middle = '行\n'.repeat(30000)
  const lines = diffLines('旧\n' + middle + '末', '新\n' + middle + '尾')
  assert.equal(lines.length, 9)
  assert.match(lines[4], /29996 行/)
  const html = renderToStaticMarkup(createElement(Patch, { before: '', after: middle }))
  assert.equal(html.match(/class="mem-add"/g)?.length, 1)
})

test('三方冲突逐段定位，保留基线、双方文本和编辑区中间行', () => {
  const piece = '<<<<<<< latest\n正式\n||||||| base\n旧版\n=======\n草稿\n>>>>>>> candidate\n'
  const text = '前文\n' + piece + '中间\n' + piece.trimEnd()
  const ranges = conflicts(text)
  assert.equal(ranges.length, 2)
  assert.deepEqual(ranges[0].slice(1), ['正式\n', '旧版\n', '草稿\n'])
  assert.equal(text.slice(ranges[0].index! + ranges[0][0].length, ranges[1].index), '中间\n')
  assert.equal(conflicts(text.replace(piece, '正文\n')).length, 1)
})


test('投递账本跨页关联，不改原始引用和主动读取记录，核实后解除提示', () => {
  const base = { session: 's', ts: '', source: 'system' as const, turn_id: 't' }
  const input = { ...base, seq: 1, event: ref({ action: 'injected', delivery_id: 'dl_1' }) }
  const read = { ...base, seq: 2, event: ref({ call_id: 'call_1' }) }
  const state = (seq: number, state: 'uncertain' | 'acknowledged') => ({ ...base, seq, event: {
    type: 'delivery_state_changed' as const, session_id: 's', turn_id: 't', delivery_id: 'dl_1',
    generation: 0, preview: '', retry_allowed: false, state,
  } })
  const stream = prependHistory(applyFrames(emptyTranscript, [state(3, 'uncertain')]), [input, read])
  const refs = foldReferences(stream.rows, stream.deliveryStates)[0].references!
  assert.equal(refs[0].reason, 'delivery_uncertain')
  assert.equal(refs[1].reason, undefined)
  assert.equal(input.event.reason, undefined)
  assert.equal(referenceGroups(refs).unavailable, 1)
  const resolved = applyFrames(stream, [state(4, 'acknowledged')])
  assert.equal(foldReferences(resolved.rows, resolved.deliveryStates)[0].references![0].reason, undefined)
  const interrupted = applyFrames(emptyTranscript, [input, read, { ...base, seq: 3, event: { type: 'turn_completed', reason: 'interrupted' } }])
  assert.deepEqual(foldReferences(interrupted.rows)[0].references!.map(r => r.reason), ['delivery_uncertain', undefined])
  const skipped = ref({ reason: 'budget', action: 'unavailable', coverage: 'none', chars: 0, delivery_id: 'dl_1' })
  assert.equal(referenceGroups([skipped]).unexpanded, 1)
  assert.equal(referenceGroups([skipped, read.event]).unexpanded, 0)
})
