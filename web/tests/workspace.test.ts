import assert from 'node:assert/strict'
import { test } from 'node:test'
import { applyFrames, emptyTranscript, turnActivity } from '../src/protocol/transcript'
import type { Delivery, EventData, Session, SessionEvent, TaskTree, Team } from '../src/protocol/types'
import { deliveryReviews, teamRoots, locateFile, resolveFile, worktreeSummary, fileLink, type Worktree } from '../src/protocol/workspace'

test('待处理投递覆盖同一成员的历史休眠会话、已关闭和缺失会话，保留原投递 ID', () => {
  const sessions = [
    { id: 's_3', member: 'dev', status: 'active' },
    { id: 's_2', member: 'dev', status: 'dormant' },
    { id: 's_1', member: 'dev', status: 'closed' },
  ] as TaskTree['sessions']
  const delivery = (id: string, session: string, state: Delivery['state'], retry = false): Delivery => ({
    delivery_id: id, session_id: session, state, retry_allowed: retry, generation: 1, preview: '消息',
  })
  const reviews = deliveryReviews({ sessions, deliveries: [
    delivery('a', 's_2', 'uncertain'), delivery('b', 's_2', 'fenced', true),
    delivery('c', 's_1', 'uncertain'), delivery('d', 'missing', 'uncertain'),
    delivery('e', 's_3', 'acknowledged'), delivery('f', 's_2', 'fenced'),
    delivery('g', 's_3', 'uncertain'),
  ] })
  assert.deepEqual(reviews.map(r => [r.delivery_id, r.session?.id]), [
    ['a', 's_2'], ['b', 's_2'], ['c', 's_1'], ['d', undefined], ['g', 's_3'],
  ])
})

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

const team = { repo: { path: '/main/public', branch: 'main' }, roots: [] } as unknown as Team
const tree = { task: { id: 't_1', workspace_mode: 'independent', task_dir: '/task' }, assignments: [] } as unknown as TaskTree

test('项目文件页默认展示公共资料，任务页以任务工作区为首选', () => {
  assert.deepEqual(teamRoots(team), [{ key: 'public', name: '公共资料 · main/public', path: '/main/public', max_access: 'read' }])
  assert.deepEqual(teamRoots(team, tree).map(root => root.path), ['/task', '/main/public'])
  assert.deepEqual(teamRoots({ ...team, repo: null }), [])
})

test('任务外直接对话可选原目录，记忆整理目录不作为文件根', () => {
  const direct = { role: 'direct', team: 'demo', member: 'dev', cwd: '/direct', id: 's_1' } as TaskTree['sessions'][number]
  const demo = { ...team, name: 'demo' }
  assert.equal(teamRoots(demo, undefined, direct)[0].key, 'direct:s_1')
  assert.deepEqual(teamRoots(demo, tree, { ...direct, task: 't_1' }), teamRoots(demo, tree))
})

test('分派不改变文件根，可另选公共资料和外部目录', () => {
  const member = { member: 'dev', branch: 'work', cwd: '/dev' } as TaskTree['assignments'][number]
  const roots = teamRoots({ ...team, roots: [
    { name: 'src', path: '/src', max_access: 'write' },
    { name: 'docs', path: '/docs', max_access: 'read' },
  ] }, { ...tree, assignments: [member, member] })
  assert.deepEqual(roots.map(root => [root.name, root.max_access]), [
    ['任务工作区 · t_1', undefined], ['公共资料 · main/public', 'read'], ['src', 'write'], ['docs', 'read'],
  ])
})

test('任务文件按根定位，保留特殊字符，不回退到同名文件', () => {
  const roots = teamRoots(team,tree)
  const path = '/task/shared/测试 #100%/报告.md'
  const result = locateFile(roots,path)!
  assert.equal(result.root.key,'task')
  assert.equal(resolveFile(roots,'task',decodeURIComponent(encodeURIComponent(result.relative)))?.path,path)
  assert.equal(locateFile(roots, '/task2/报告.md'),undefined)
  assert.equal(resolveFile(roots,'task','../报告.md'),undefined)
  assert.equal(resolveFile(roots,'removed','报告.md'),undefined)
})

test('成员文件只按任务根打开，旧链接和 Git 内部路径不可用', () => {
  const roots = teamRoots(team, tree)
  assert.equal(locateFile(roots, '/task/homes/dev/report.md')?.root.key, 'task')
  assert.equal(resolveFile(roots, 'member:a_1', 'report.md'), undefined)
  assert.equal(locateFile(roots, '/task/homes/dev/.git/HEAD'), undefined)
  assert.equal(resolveFile(roots, 'public', '.GIT/config'), undefined)
  assert.equal(locateFile(roots, '/main/README.md'), undefined)
  assert.equal(locateFile(roots, '/task/.banzi/events.ndjson')?.relative, '.banzi/events.ndjson')
})

test('工作树分页保持主资料顺序，深页有改动的终态任务优先，未知数不冒充零', () => {
  const first: Worktree[] = [{ kind: 'main', changed: 4 }, { kind: 'meta', changed: 2 },
    { kind: 'task', task: 't_13', status: 'running', changed: 9 },
    { kind: 'task', task: 't_12', status: 'done', changed: 0 }]
  const initial = worktreeSummary(first, false)
  assert.equal(initial.total, null)
  assert.equal(initial.count, 0)
  const items: Worktree[] = [...first, { kind:'task', task:'t_12', status:'running', changed:2 },
    { kind: 'task', task: 't_10', status:'failed', changed:1 }, { kind: 'task', task: 't_9', status:'cancelled', changed:3 }]
  const done = worktreeSummary(items, true)
  assert.deepEqual(done.rows.map(row => row.task ?? row.kind), ['main','meta','t_10','t_9','t_13','t_12'])
  assert.equal(done.total, 2)
  const partial = worktreeSummary([...items, { kind:'task', task:'t_2', status:'done', error:{code:'worktree_missing', message:'缺失'} }], true)
  assert.deepEqual([partial.total, partial.count, partial.unknown], [null, 2, 1])
  assert.equal(worktreeSummary([...items, { kind:'task', task:'t_10', status:'running', changed:1 }], true).total, 1)
})

test('历史文件地址只含标识和相对路径，跨项目任务与直接对话不授予根目录', () => {
  assert.equal(fileLink('甲', { task:'t_1', root:'task', detail:'a/检查 #100%.md' }),
    '#/files/%E7%94%B2/t_1/task/' + encodeURIComponent('a/检查 #100%.md'))
  assert.equal(fileLink('demo',{ root:'direct:s_1' }), '#/files/demo/-/direct%3As_1/')
  const wrongTeam = { ...team, name:'other' }
  const wrongSession = { role:'direct', team:'demo', id:'s_3', cwd:'/private' } as Session
  assert.deepEqual(teamRoots(wrongTeam, tree, wrongSession), teamRoots(wrongTeam))
})
