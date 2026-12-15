import assert from 'node:assert/strict'
import { test } from 'node:test'
import { applyFrames, emptyTranscript, turnActivity } from '../src/protocol/transcript'
import type { EventData, SessionEvent } from '../src/protocol/types'

function frame(seq: number, event: EventData, turn_id = 't1'): SessionEvent {
  return { seq, event, ts: new Date(seq * 1000).toISOString(), session: 's1', source: 'agent', turn_id }
}

test('首段前有等待提示，思考合并且与正文分离，完成后不播放旧活动', () => {
  const start = applyFrames(emptyTranscript, [frame(1, { type: 'turn_started' }), frame(2, { type: 'thought_delta', text: '' })])
  assert.equal(start.rows.length, 0)
  assert.equal(turnActivity(start, 'running')?.title, '正在等待 Agent 响应')
  const thought = applyFrames(start, [frame(3, { type: 'thought_delta', text: '正在' }), frame(4, { type: 'thought_delta', text: '检查' })])
  assert.equal(turnActivity(thought, 'running')?.thoughtSeq, 4)
  assert.equal(thought.rows.length, 1)
  const body = applyFrames(thought, [frame(5, { type: 'assistant_delta', text: '结果' })])
  assert.equal(turnActivity(body, 'running')?.title, '正在输出')
  const ended = applyFrames(body, [frame(6, { type: 'turn_completed', reason: 'completed' })])
  assert.equal(turnActivity(ended, 'idle')?.duration, '5 秒')
  assert.equal(turnActivity(ended, 'running')?.start, undefined)
  const failed = applyFrames(body, [frame(6, { type: 'turn_completed', reason: 'failed', error: '异常' })])
  assert.equal(turnActivity(failed, 'idle'), undefined)
})

test('工具交错更新与排队等待，不把授权或下一轮当作之前的执行', () => {
  const begin = (seq: number, id: string) => frame(seq, { type: 'tool_call_started', call_id: id, name: id, title: id, kind: 'command' })
  const active = applyFrames(emptyTranscript, [begin(1, 'a'), begin(2, 'b')])
  assert.match(turnActivity(active, 'running')!.title, /2 项/)
  assert.equal(turnActivity(active, 'waiting_for_input', '等待授权')?.title, '等待授权')
  const single = applyFrames(active, [frame(3, { type: 'tool_call_updated', call_id: 'b', status: 'completed' })])
  assert.equal(turnActivity(single, 'running')?.title, '执行中 · a')
  const ended = applyFrames(single, [frame(4, { type: 'tool_call_updated', call_id: 'a', status: 'failed' })])
  assert.equal(turnActivity(ended, 'running')?.title, '等待 Agent 继续响应')
  const next = applyFrames(active, [frame(5, { type: 'turn_started' }, 't2')])
  assert.equal(turnActivity(next, 'running')?.title, '正在等待 Agent 响应')
})

