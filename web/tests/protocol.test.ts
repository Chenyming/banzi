import assert from 'node:assert/strict'
import { test } from 'node:test'
import { parseDeviceLink, socketUrl } from '../src/protocol/connection'
import { diffGroups, parseDiff } from '../src/protocol/diff'
import { applyFrames, emptyTranscript, prependHistory } from '../src/protocol/transcript'
import type { EventData, SessionEvent } from '../src/protocol/types'

const frame = (seq: number, event: EventData, turn_id = 'turn') => ({
  session: 's_1', seq, ts: '2026-12-02T00:00:00Z', source: 'agent', turn_id, event,
} satisfies SessionEvent)

test('Web 设备链接仅使用当前站点的 WebSocket 地址', () => {
  const origin = 'https://banzi.example.com'
  assert.equal(socketUrl(origin), 'wss://banzi.example.com/ws')
  const link = (url: string) => `banzi://add?${new URLSearchParams({ url, token: 'very+secret' })}`
  assert.equal(parseDeviceLink(link(`${origin}/ws`), origin), 'very+secret')
  assert.throws(() => parseDeviceLink(link('wss://other.example.com/ws'), origin), /当前站点/)
  assert.throws(() => parseDeviceLink(link(`${origin}/ws?x=1`), origin), /当前站点/)
})

test('快照游标过滤快照已覆盖的文本，续传增量只追加一次', () => {
  const snapshot = applyFrames(emptyTranscript, [frame(4, { type: 'assistant_delta', text: '你好' })], true)
  const next = applyFrames(snapshot, [
    frame(4, { type: 'assistant_delta', text: '好' }),
    frame(5, { type: 'assistant_delta', text: '！' }),
    frame(5, { type: 'assistant_delta', text: '！' }),
    frame(6, { type: 'assistant_delta', text: '新一轮' }, 'turn-2'),
  ])
  assert.deepEqual(next.rows.map(item => item.frame.event), [
    { type: 'assistant_delta', text: '你好！' }, { type: 'assistant_delta', text: '新一轮' },
  ])
  assert.equal(next.cursor, 6)
})

test('历史中合并的工具卡继承 origin，同一工具 ID 在不同轮次保持独立', () => {
  const old = frame(3, { type: 'tool_call_updated', call_id: 'a', status: 'running', output_delta: '读',
    title: '读取文件', origin: { name: 'read', kind: 'read', input: { path: 'a.rs' } } })
  const initial = applyFrames(emptyTranscript, [old], true)
  const live = applyFrames(initial, [
    frame(4, { type: 'tool_call_updated', call_id: 'a', status: 'completed', output_delta: '完', exit_code: 0 }),
    frame(5, { type: 'tool_call_started', call_id: 'a', kind: 'read', name: 'read', title: '第二次读取' }, 'turn-2'),
  ])
  assert.deepEqual(live.rows[0].frame.event, {
    ...old.event, status: 'completed', output_delta: '读完', exit_code: 0, diff: undefined,
  })
  assert.equal(live.rows.length, 2)
  const older = prependHistory(live, [frame(1, { type: 'thought_delta', text: '先规划' }), old])
  assert.equal(older.rows.length, 3)
  assert.equal(older.cursor, 5)
  assert.equal(older.indexes.get(live.rows[0].key), 1)
})

test('能力请求和权限事件就地更新，跨轮次保留累计用量', () => {
  const history = applyFrames(emptyTranscript, [
    frame(1, { type: 'usage_updated', total: { input_tokens: 10, output_tokens: 2, cost_usd: 0.03 } }),
    frame(2, { type: 'attention_ref', attention_id: 'n_1', kind: 'permission', summary: '待审批', status: 'pending' }),
    frame(3, { type: 'capability_request_updated', request_id: 'c_1', capability: 'test', status: 'accepted' }),
  ], true)
  const live = applyFrames(history, [
    frame(4, { type: 'attention_ref', attention_id: 'n_1', kind: 'permission', summary: '已审批', status: 'resolved' }),
    frame(5, { type: 'capability_request_updated', request_id: 'c_1', capability: 'test', status: 'completed' }),
    frame(6, { type: 'turn_started' }, 'turn-2'),
    frame(7, { type: 'usage_updated', turn: { input_tokens: 5, output_tokens: 0, context_used: 5, context_window: 20 } }, 'turn-2'),
  ])
  assert.equal(live.rows.length, 2)
  assert.equal(live.rows[0].frame.seq, 4)
  assert.equal(live.rows[1].frame.seq, 5)
  assert.equal(live.totalUsage?.cost_usd, 0.03)
  assert.equal(live.turnUsage?.context_window, 20)
})

test('统一 Diff 保留删除行旧坐标、新增行新坐标与非 ASCII 路径', () => {
  const files = parseDiff(String.raw`diff --git "a/docs/\350\256\241\345\210\222.md" "b/docs/\350\256\241\345\210\222.md"
--- "a/docs/\350\256\241\345\210\222.md"
+++ "b/docs/\350\256\241\345\210\222.md"
@@ -11,2 +15,2 @@
-old
+new
 context
`)
  assert.equal(files[0].path, 'docs/计划.md')
  assert.equal(files[0].added, 1)
  assert.equal(files[0].removed, 1)
  const changed = diffGroups(files[0].lines)[1]
  assert.equal(changed[0].before, 11)
  assert.equal(changed[1].after, 15)
})
