import assert from 'node:assert/strict'
import { test } from 'node:test'
import { Connection, PROTOCOL, parseDeviceLink, socketUrl } from '../src/protocol/connection'
import type { ConnectionStatus } from '../src/protocol/connection'
import { assignmentDiffSelection, diffGroups, parseDiff } from '../src/protocol/diff'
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

test('曾成功连接的网络错误可以限频探测，认证错误停止重连', async () => {
  let socket: FakeSocket
  let opened = 0
  class FakeSocket {
    onopen?: () => Promise<void>
    onclose?: () => void
    onmessage?: (message: { data: string }) => void
    constructor() { socket = this; opened++ }
    close() { this.onclose?.() }
    send(text: string) {
      const { id } = JSON.parse(text)
      queueMicrotask(() => this.onmessage?.({ data: JSON.stringify({ id, jsonrpc: '2.0', ...hello }) }))
    }
  }
  let hello: object = { result: { protocol: PROTOCOL } }
  const original = globalThis.WebSocket
  const document = Object.getOwnPropertyDescriptor(globalThis, 'document')
  const storage = Object.getOwnPropertyDescriptor(globalThis, 'localStorage')
  globalThis.WebSocket = FakeSocket as unknown as typeof WebSocket
  Object.defineProperty(globalThis, 'document', { configurable: true, value: { hidden: false } })
  Object.defineProperty(globalThis, 'localStorage', { configurable: true, value: undefined })
  let phase: ConnectionStatus['phase'] = 'login'
  const connection = new Connection('ws://localhost/ws', status => { phase = status.phase }, () => {})
  const failTwice = () => {
    socket.close()
    connection.retry()
    socket.close()
  }
  const credentials = { token: 'test-token', sessionOnly: true }
  try {
    connection.connect(credentials)
    failTwice()
    assert.equal(phase, 'network')
    connection.retryAfterNetworkChange()
    assert.equal(opened, 2)

    connection.retry(true)
    await socket!.onopen?.()
    assert.equal(phase, 'ready')
    socket!.close()
    connection.retry()
    failTwice()
    assert.equal(phase, 'network')
    connection.retryAfterNetworkChange()
    assert.equal(phase, 'connecting')
    socket!.close()
    const afterProbe = opened
    connection.retryAfterNetworkChange()
    assert.equal(opened, afterProbe)

    hello = { error: { code: -32002, message: '令牌已失效' } }
    connection.retry(true)
    await socket!.onopen?.()
    assert.equal(phase, 'auth')
    connection.retryAfterNetworkChange()
    assert.equal(opened, afterProbe + 1)
  } finally {
    connection.disconnect()
    globalThis.WebSocket = original
    if (document) Object.defineProperty(globalThis, 'document', document)
    else Reflect.deleteProperty(globalThis, 'document')
    if (storage) Object.defineProperty(globalThis, 'localStorage', storage)
    else Reflect.deleteProperty(globalThis, 'localStorage')
  }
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

test('实时、快照和翻页均隐藏投递记录，保留游标和连续正文', () => {
  const delivery = { type: 'delivery_state_changed', delivery_id: 'dl_1', session_id: 's_1',
    generation: 1, preview: '内部任务材料', retry_allowed: false } as const
  const frames = [
    frame(1, { ...delivery, state: 'queued' }),
    frame(2, { type: 'assistant_delta', text: '甲' }),
    frame(3, { ...delivery, state: 'in_flight' }),
    frame(4, { type: 'assistant_delta', text: '乙' }),
    frame(5, { ...delivery, state: 'acknowledged' }),
  ]
  const live = applyFrames(applyFrames(emptyTranscript, frames.slice(0, 3)), frames.slice(3))
  assert.equal(live.cursor, 5)
  assert.deepEqual(live.rows.map(row => row.frame.event), [{ type: 'assistant_delta', text: '甲乙' }])
  assert.deepEqual(applyFrames(emptyTranscript, frames, true).rows, live.rows)
  assert.deepEqual(prependHistory(live, [frame(0, { ...delivery, state: 'uncertain' })]).rows, live.rows)
})

test('合并跨批次元数据的流式文本，保留可见事件、缺帧和轮次边界', () => {
  const first = frame(1, { type: 'assistant_delta', text: '甲' })
  const usage = frame(2, { type: 'usage_updated', turn: { input_tokens: 1, output_tokens: 0 } })
  const settings = frame(3, { type: 'settings_changed', model: 'test' })
  const second = frame(4, { type: 'assistant_delta', text: '乙' })
  const base = applyFrames(emptyTranscript, [first, usage])
  const live = applyFrames(base, [usage, settings, second])
  assert.deepEqual(live.rows.map(row => row.frame.event), [{ type: 'assistant_delta', text: '甲乙' }])
  assert.equal(live.cursor, 4)
  assert.equal(live.turnUsage?.input_tokens, 1)
  assert.deepEqual(applyFrames(emptyTranscript, [first, usage, settings, second], true).rows, live.rows)
  assert.equal(applyFrames(base, [second]).rows.length, 2)
  assert.equal(applyFrames(base, [{ ...second, seq: 3, turn_id: 'next' }]).rows.length, 2)

  const tool = frame(1, { type: 'tool_call_started', call_id: 'read', kind: 'read', name: 'read', title: '读取' })
  const tools = applyFrames(emptyTranscript, [tool, { ...first, seq: 2 },
    frame(3, { type: 'tool_call_updated', call_id: 'read', status: 'completed' }), second])
  assert.deepEqual(tools.rows.slice(1).map(row => row.frame.event), [first.event, second.event])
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

test('委派请求和权限事件就地更新，跨轮次保留累计用量', () => {
  const history = applyFrames(emptyTranscript, [
    frame(1, { type: 'usage_updated', total: { input_tokens: 10, output_tokens: 2, cost_usd: 0.03 } }),
    frame(2, { type: 'attention_ref', attention_id: 'n_1', kind: 'permission', summary: '待审批', status: 'pending' }),
    frame(3, { type: 'delegate_envelope_updated', request_id: 'c_1', kind: 'test', from_member:'dev', from_assignment:'a_1', refs:[], artifacts:[], status: 'open' }),
  ], true)
  const live = applyFrames(history, [
    frame(4, { type: 'attention_ref', attention_id: 'n_1', kind: 'permission', summary: '已审批', status: 'resolved' }),
    frame(5, { type: 'delegate_envelope_updated', request_id: 'c_1', kind: 'test', from_member:'dev', from_assignment:'a_1', refs:[], artifacts:[], status: 'completed' }),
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

test('旧分派链接选中同一分支的最新分派', () => {
  const unrelated = { id: 'a_1', branch: 'main-work', mode: 'worktree' }
  const original = { id: 'a_2', branch: 'fix', mode: 'worktree' }
  const continued = { ...original, id: 'a_3' }
  const direct = { id: 'a_4', branch: null, mode: 'direct' }
  const assignments = [unrelated, original, continued, direct]
  assert.deepEqual(assignmentDiffSelection(assignments, original.id), {
    eligible: [unrelated, continued, direct], selected: continued,
  })
  assert.equal(assignmentDiffSelection(assignments, direct.id).selected, direct)
})
