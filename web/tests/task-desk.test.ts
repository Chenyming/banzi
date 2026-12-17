import assert from 'node:assert/strict'
import { test } from 'node:test'
import type { TaskTree } from '../src/protocol/types'
import { rowsFor, segments, shortTitle } from '../src/protocol/task-desk'

const at = (minutes: number) => new Date(minutes * 60000).toISOString()
function example() {
  return {
    task: { ended_at: null },
    assignments: [
      { id: 'a_1', state: 'running', member: 'dev' },
      { id: 'a_2', state: 'queued', member: 'builder' },
    ],
    delegations: [
      { id: 'c_1', requester: 'a_1', state: 'assigned', envelope: { summary: '构建', brief: '原始输入' } },
    ],
    approvals: [{ assignment: 'a_1', created_at: at(4), resolution: { at: at(9) } }],
    board: {
      published: [
        { card: { key: 'a_1', brief: '修复登录。运行测试' }, assignment: 'a_1' },
        { card: { key: 'c_1', request_id: 'c_1', brief: '生效输入' }, assignment: 'a_2' },
      ],
      paused: true,
      controls: [],
      preparing: [],
      phases: [
        { card: 'a_1', state: 'running', at: at(0) },
        { card: 'a_1', state: 'done', at: at(11) },
      ],
    },
  } as unknown as TaskTree
}

test('概览和看板共用稳定卡键，暂停不改变已启动卡，短标题保留第一句', () => {
  const tree = example()
  const rows = rowsFor(tree)
  assert.equal(rows.length, 2)
  assert.equal(rows[0].summary, '修复登录')
  assert.equal(rows[0].state, 'running')
  assert.equal(rows[0].origin, '用户')
  assert.equal(rows[1].origin, 'dev')
  assert.equal(rows[1].state, 'paused')
  assert.equal(rows[1].brief, '生效输入')
  assert.equal(rows[1].request?.envelope.brief, '原始输入')
  assert.equal(Array.from(shortTitle('修复移动端登录流程中的竞态问题')).length, 10)
  tree.board.preparing.push('c_1')
  assert.equal(rowsFor(tree)[1].state, 'preparing')
})

test('甘特图单列审批时间，审批前后的执行段独立，缺少记录时不估算', () => {
  const tree = example()
  const [a, b] = rowsFor(tree)
  assert.deepEqual(
    segments(tree, a, 900000).map((s) => [s.state, (s.end - s.start) / 60000]),
    [
      ['running', 4],
      ['approval', 5],
      ['running', 2],
    ],
  )
  assert.deepEqual(segments(tree, b, 900000), [])
  tree.approvals[0].resolution = undefined
  tree.board.phases.pop()
  assert.equal(rowsFor(tree)[0].state, 'approval')
  assert.equal(segments(tree, a, 600000).at(-1)?.state, 'approval')
})
