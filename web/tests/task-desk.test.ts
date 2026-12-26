import assert from 'node:assert/strict'
import { test } from 'node:test'
import type { Task, TaskTree } from '../src/protocol/types'
import { rowsFor, columnOf, currentTaskSessions, formatCardTime, projectTasks, shortTitle } from '../src/protocol/task-desk'

test('同次工作选择最新会话，封存后不会因快照延迟退回旧会话', () => {
  const tree = {
    task: { cycle: 2, ended_at: null },
    sessions: [
      { id: 's_12', member: 'dev', cycle: 2, status: 'active' },
      { id: 's_9', member: 'dev', cycle: 2, status: 'dormant' },
      { id: 's_8', member: 'qa', cycle: 2, status: 'dormant' },
      { id: 's_7', member: 'other', cycle: 1, status: 'active' },
    ],
  } as TaskTree
  const active = currentTaskSessions(tree, {})
  assert.deepEqual([...active.values()].map(s => s.id), ['s_12', 's_8'])
  const info = tree.sessions[0]
  const closed = { ...info, status: 'closed' as const }
  assert.equal(currentTaskSessions(tree, { s_12: { info: closed } }).has('dev'), false)
  tree.sessions[0] = closed
  assert.equal(currentTaskSessions(tree, { s_12: { info } }).has('dev'), false)
  tree.task.ended_at = new Date().toISOString()
  assert.equal(currentTaskSessions(tree, {}).get('dev')?.id, 's_12')
})

test('任务卡始终显示本地年月日和时分，缺失时间不补值', () => {
  const local = new Date(2026, 0, 2, 0, 5, 30)
  assert.equal(formatCardTime(local.toISOString()), '2026-01-02 00:05')
  assert.equal(formatCardTime(local.toISOString(), true), local.toLocaleString())
  assert.equal(formatCardTime(null), '—')
  assert.equal(formatCardTime(undefined), '—')
  assert.equal(formatCardTime('invalid'), '—')
})

test('项目组任务折叠时保留全部运行和排队任务，跨页重复项采用实时记录', () => {
  const task = (id: string, state = 'done') => ({ id, state } as Task)
  const current = Array.from({ length: 7 }, (_, i) => task(String(i), i < 4 ? 'running' : 'new'))
  const history = [task('0'), task('7'), task('8'), task('8'), task('9'), task('10')]
  const busy = projectTasks(current, history)
  assert.deepEqual(busy.list.slice(0, busy.previewCount), current)
  assert.deepEqual(busy.list.slice(busy.previewCount).map(t => t.id), ['7', '8', '9', '10'])
  const quiet = projectTasks(current.slice(0, 2), history)
  assert.deepEqual(quiet.list.slice(0, quiet.previewCount).map(t => t.id), ['0', '1', '7', '8', '9'])
})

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
  assert.equal(shortTitle('修复移动端登录流程中的竞态问题'), '修复移动端登录流程中的竞态问题')
  tree.board.preparing.push('c_1')
  assert.equal(rowsFor(tree)[1].state, 'preparing')
})

test('最新编辑优先，终态不回退，委派只计一次', () => {
  const tree = example()
  tree.board.controls.push({card:'c_1', brief:'复核交付结果并撰写完整报告\n执行说明', paused:false, released:false,done_criteria:null,changed_at:at(3)})
  tree.board.published.push(tree.board.published[1])
  tree.assignments[0].state = 'failed'
  tree.assignments[0].ended_at = at(11)
  tree.approvals[0].resolution = undefined
  tree.approvals[0].kind = 'permission'
  const rows = rowsFor(tree)
  assert.equal(rows.length,2)
  assert.equal(rows[1].summary,'复核交付结果并撰写完整报告')
  assert.equal(rows[0].state,'failed')
  assert.equal(rows[0].end,at(11))
  assert.equal(rows[1].start,undefined)
  assert.deepEqual(['paused','starting','failed','interrupted','unknown'].map(columnOf),[0,1,2,2,-1])
  tree.assignments[0].state = 'running'
  assert.equal(rowsFor(tree)[0].state,'approval')
})

test('恢复重排保留原会话，准备阶段只看本轮看板', () => {
  const tree = example()
  tree.board.paused = false
  tree.assignments[1].session = 'old'
  const row = rowsFor(tree)[1]
  assert.equal(row.state, 'queued')
  assert.equal(row.frozen, true)
  assert.equal(columnOf(row.state), 0)
  tree.board.preparing.push('c_1')
  assert.equal(rowsFor(tree)[1].state, 'preparing')
})
