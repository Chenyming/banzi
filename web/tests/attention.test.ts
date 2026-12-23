import assert from 'node:assert/strict'
import test from 'node:test'
import { mergeTaskAttention, pendingPermission } from '../src/protocol/attention'
import type { Attention } from '../src/protocol/types'

test('审批只计未决权限，保留直接对话，迟到的任务快照不会重开已答项目', () => {
  const direct: Attention = {
    id: 'direct', kind: 'permission', team: 'team', task: null, session: 's', assignment: null,
    title: '命令', payload: {}, options: [], created_at: '2026-12-23T00:00:00Z',
  }
  const card = { ...direct, id: 'card', task: 'task', assignment: 'a' }
  const others = ['question', 'task_waiting', 'merge_confirm', 'access_request', 'assignment_ended']
    .map(kind => ({ ...card, id: kind, kind, session: null }))
  const snapshot = { attention: [card, ...others], approvals: [card] }
  const live = mergeTaskAttention({ direct }, [snapshot])
  assert.deepEqual(Object.values(live).filter(pendingPermission), [direct, card])
  assert.equal(live.question.kind, 'question')
  const resolved = { ...card, resolution: { by: '手机', at: direct.created_at, answer: { option: 'deny' } } }
  const updated = mergeTaskAttention(live, [{ attention: [resolved], approvals: [] }, snapshot])
  assert.deepEqual(Object.values(updated).filter(pendingPermission), [direct])
  assert.equal(updated.card.resolution?.by, '手机')
  assert.equal(live.card.resolution, undefined)
})
