import assert from 'node:assert/strict'
import { test } from 'node:test'
import { outputDelta, translate, usage } from '../dist/translate.js'

test('终端输出累积快照只发送新增文本', () => {
  assert.equal(outputDelta('a', 'ab'), 'b')
  assert.equal(outputDelta('ab', 'ab'), undefined)
  assert.match(outputDelta('ab', 'c'), /输出窗口已更新.*\nc/s)
})

test('统一补丁、拒绝和取消映射到正确的工具事件', () => {
  const turn = { calls: new Map(), cancelled: false }
  const run = event => translate(event, turn, '/work', () => false)
  const start = { type: 'tool_execution_start', toolCallId: 'c', toolName: 'edit', args: { path: 'example.txt' } }
  assert.equal(run(start).kind, 'edit')
  const end = { type: 'tool_execution_end', toolCallId: 'c', toolName: 'edit', isError: false,
    result: { content: [{ type: 'text', text: 'done' }], details: { patch: '@@ -1 +1 @@' } } }
  assert.deepEqual(run(end).diff, [{ path: '/work/example.txt', patch: '@@ -1 +1 @@' }])
  run(start)
  turn.calls.get('c').declined = true
  assert.equal(run({ ...end, isError: true }).status, 'declined')
  run(start)
  turn.cancelled = true
  assert.equal(run({ ...end, isError: true }).status, 'cancelled')
})

test('免费模型省略费用，已知价格保留零费用', () => {
  const stats = { tokens: { input: 2, output: 4, cacheRead: 1 }, cost: 0, contextUsage: { tokens: 6, contextWindow: 128 } }
  const current = { input: 2, output: 4, cacheRead: 1, cost: { total: 0 } }
  assert.equal(usage(current, stats, false).turn.cost_usd, undefined)
  assert.equal(usage(current, stats, false).total.context_used, 6)
  assert.equal(usage(current, stats, true).turn.cost_usd, 0)
})
