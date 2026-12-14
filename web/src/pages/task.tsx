import * as Tabs from '@radix-ui/react-tabs'
import { ArrowLeft, Bot, CircleStop, GitBranch, ListTree, MessageSquare, Plus, Radio, RotateCcw, Waypoints } from 'lucide-react'
import { useEffect, useMemo, useState } from 'react'
import { toast } from 'sonner'
import { AttentionList } from '../components/attention'
import type { AttentionActions } from '../components/attention'
import { Changes } from '../components/changes'
import { display, pathFrom, PathChip, RichText } from '../components/content'
import { WorkspaceFiles } from '../components/files'
import { Mailbox } from '../components/delivery'
import { Agents, MemberSessionActions } from '../components/session'
import { Blank, Button, clock, dollars, elapsed, explain, IconButton, Problem, Status, terminalAssignment, terminalTask } from '../components/ui'
import type { Assignment, CapabilityRequest, Root, TaskTree, Trace } from '../protocol/types'
import { openResource, reloadResource, rpc, useData } from '../store'
import { TaskPlan } from './task-plan'
import { Pulse } from './board'
import { AssignDialog, FormDialog } from './forms'

export const taskTabs = [
  ['summary', '概览'], ['agents', 'Agents'], ['files', '文件'], ['changes', '改动'], ['timeline', '时间线'],
] as const
export type TaskTab = typeof taskTabs[number][0]
type TaskDialog = { kind: 'assign'; request?: string; continueOf?: string }
  | { kind: 'cancel-assignment' | 'cancel-request'; id: string }
  | { kind: 'recover' | 'cleanup_worktrees' | 'cancel' | 'finish' | 'fail' }

function ExecutionTree({ tree, openSession, actions, dialog }: {
  tree: TaskTree; openSession: (session: string) => void; actions: AttentionActions; dialog: (value: TaskDialog) => void
}) {
  const { task, assignments, capability_requests: requests } = tree
  const memberSessions = new Map(tree.sessions.filter(session => session.role === 'member').map(session => [session.member, session]))
  const latestAssignments = new Map(assignments.map(item => [item.member, item.id]))
  const ready = useData(s => s.connection.phase === 'ready')
  const [now, setNow] = useState(Date.now)
  const ticking = !terminalTask(task.state) && assignments.some(item =>
    (!terminalAssignment(item.state) && !item.ended_at)
    || item.tool_requests.some(tool => tool.state === 'running' && tool.started_at && !tool.ended_at))
  useEffect(() => {
    if (!ticking) return
    setNow(Date.now())
    const timer = setInterval(() => setNow(Date.now()), 1000)
    return () => clearInterval(timer)
  }, [ticking])

  function requestRow(request: CapabilityRequest) {
    const delegate = assignments.find(item => item.id === request.assignment)
    return <div className="delegate-row stack" key={request.id}>
      <div className="row spread wrap">
        <div className="row wrap"><GitBranch size={14} /><strong>{request.envelope.summary}</strong><code>{request.capability || "协助"}</code>
          {delegate && <span className="mono">→ {delegate.member}</span>}<Status state={request.state} /></div>
        <div className="row wrap">
          {request.state === 'pending' && !tree.board?.hold && <Button disabled={!ready} onClick={() => dialog({ kind: 'assign', request: request.id })}>分派</Button>}
          {['pending', 'assigned'].includes(request.state) && <IconButton label={`取消请求 ${request.id}`} disabled={!ready} onClick={() => dialog({ kind: 'cancel-request', id: request.id })}><CircleStop size={15} /></IconButton>}
        </div>
      </div>
      <details className="detail"><summary>请求 {request.id}{request.reason && ` · ${request.reason}`}</summary>
        <small>来源分派 {request.requester}{request.envelope.result_format && ` · 期望格式 ${request.envelope.result_format}`}</small>
        <p>{request.envelope.brief}</p><small>验收 · {request.envelope.done_criteria}</small>
        {request.envelope.refs.map(ref=><code key={ref}>{ref}</code>)}
        <pre className="payload">{display(request.args)}</pre>
        {request.report && <RichText text={request.report.summary} />}
      </details>
    </div>
  }

  function memberRow(item: Assignment) {
    const session = latestAssignments.get(item.member) === item.id ? memberSessions.get(item.member) : undefined
    const permission = tree.attention.some(att => att.kind === 'permission' && att.assignment === item.id)
    const activity = item.wait_reason ?? item.activity ?? item.report?.summary ?? item.brief
    const deliveries = tree.deliveries.filter(d => d.assignment_id === item.id)
    const requester = requests.find(request => request.assignment === item.id)?.requester
    const predecessors = Array.from(new Set([...item.after, ...(requester ? [requester] : [])]))
    const milestones: [string, boolean][] = [
      ['已受理', true], ['环境就绪', !!item.session], ['已执行', !!item.started_at],
      ['投递已确认', deliveries.some(d => d.state === 'acknowledged')], ['已结束', terminalAssignment(item.state)],
    ]
    return <div className="member-record" key={item.id} id={`assignment-${item.id}`}>
      <div className="member-row">
        <div className="row wrap min-zero">
          <button className="member-title mono" type="button" onClick={() => item.session && openSession(item.session)} disabled={!item.session}>
            {item.member}
          </button>
          <Status state={permission ? 'permission' : item.state} />
          <code className="muted small">{elapsed(item.started_at ?? item.created_at, item.ended_at, now)}</code>
        </div>
        <span className="member-activity monospace ellipsis" title={activity}>{activity}</span>
        <div className="row right">
          {session && <MemberSessionActions session={session} onReopen={openSession} taskEnded={!!task.ended_at} />}
          {item.session && <IconButton label={`发消息给 ${item.member}`} onClick={() => openSession(item.session!)}><MessageSquare size={16} /></IconButton>}
          {!terminalAssignment(item.state) && <IconButton label={`取消分派 ${item.id}`} disabled={!ready} onClick={() => dialog({ kind: 'cancel-assignment', id: item.id })}><CircleStop size={16} /></IconButton>}
          {tree.board.published.some(c => c.assignment === item.id) && item.mode === 'worktree' && ['done', 'failed', 'cancelled'].includes(item.state) && task.state === 'running' && !tree.board.hold &&
            <IconButton label={`续接分派 ${item.id}`} disabled={!ready} onClick={() => dialog({ kind: 'assign', continueOf: item.id })}><RotateCcw size={15} /></IconButton>}
        </div>
      </div>
      <div className="row wrap"><code>{item.id}</code>
        {predecessors.map(id => <Button key={id} variant="ghost" onClick={() => document.getElementById(`assignment-${id}`)?.scrollIntoView({ block: 'center' })}>
          {id === requester ? '委派来自' : '前置分派'} {id}</Button>)}
      </div>
      <ul className="assignment-milestones" aria-label="分派进程">{milestones.map(([label, reached]) =>
        <li key={label} data-reached={reached} aria-label={`${label}：${reached ? '是' : '否'}`}>{label}</li>)}</ul>
      <Mailbox task={task.id} deliveries={deliveries} />
      {item.report && <details className="detail report-detail"><summary>上报结果 <Status state={item.report.status} /></summary>
        <RichText text={item.report.summary} />
        {item.report.artifacts?.map(artifact => {
          const path = pathFrom(artifact, `${task.task_dir}/artifacts${task.legacy_artifacts ? "/" + item.id : ""}`)
          return path && <PathChip key={path} path={path} open={actions.openFile} />
        })}
      </details>}
      {item.tool_requests.map(tool => <div className="delegate-row row spread wrap" key={tool.id}>
        <div className="row wrap"><ListTree size={14} /><code>{tool.tool}</code><Status state={tool.state} />
          {tool.exit_code !== null && <small className="muted mono">exit {tool.exit_code}</small>}
          {tool.started_at && <small className="muted mono">{elapsed(tool.started_at, tool.ended_at, now)}</small>}
          {tool.log_path && <PathChip path={tool.log_path} open={actions.openFile} label="工具日志" />}</div>
        {['running', 'queued'].includes(tool.state) && <IconButton label={`取消工具请求 ${tool.id}`} disabled={!ready}
          onClick={() => dialog({ kind: 'cancel-request', id: tool.id })}><CircleStop size={15} /></IconButton>}
      </div>)}
      {requests.filter(request => request.requester === item.id && request.state!=='pending').map(requestRow)}
    </div>
  }

  return <section className="stack">
    <div className="row spread wrap"><h2 className="section-title"><ListTree size={18} />执行成员与委派树</h2>
      <Button variant="primary" disabled={!ready || (!task.recovery_pending && (task.state !== 'running' || !!tree.board?.hold))} onClick={() => dialog({ kind: 'assign' })}><Plus size={16} />分派成员</Button>
    </div>
    {requests.some(r=>r.state==='pending') && <section className="card padded stack"><h3>待分派信封</h3>{requests.filter(r=>r.state==='pending').map(requestRow)}</section>}
    {assignments.length ? <div className="card member-tree">{assignments.map(memberRow)}</div> : <Blank>尚未分派执行成员。</Blank>}
    {requests.filter(request => request.state!=='pending' && !assignments.some(item => item.id === request.requester)).map(requestRow)}
  </section>
}

function Timeline({ id, cursor, open }: { id: string; cursor: number; open: (path: string) => void }) {
  const [trace, setTrace] = useState<Trace>()
  const [error, setError] = useState<string>()
  const ready = useData(s => s.connection.phase === 'ready')
  useEffect(() => {
    if (!ready) return
    let active = true
    void rpc<Trace>('tasks/trace', { task: id }).then(data => {
      if (active) { setTrace(data); setError(undefined) }
    }, error => { if (active) setError(explain(error)) })
    return () => { active = false }
  }, [id, ready, cursor])
  return <div className="stack">
    <Problem message={error} />
    {trace && <div className="row wrap"><span className="badge muted mono">{trace.turns} 轮次</span>
      <span className="badge muted mono">{trace.tool_calls} 工具请求</span>{trace.cost_usd != null && <span className="badge muted mono">{dollars(trace.cost_usd)}</span>}</div>}
    {trace?.entries.length ? <ol className="card timeline">
      {[...trace.entries].reverse().map(entry => {
        const log = (entry.data as { log_path?: string } | undefined)?.log_path
        return <li className="timeline-event" key={entry.seq}>
          <time className="mono muted">{clock(entry.ts)}</time>
          <div className="stack"><div className="row wrap"><strong>{entry.title}</strong><code className="muted small">{entry.actor}{entry.assignment && ` · ${entry.assignment}`}</code></div>
            {log && <PathChip path={log} open={open} />}
            {entry.data != null && <details className="detail"><summary>{entry.kind}</summary><pre className="payload">{display(entry.data)}</pre></details>}
          </div>
        </li>
      })}
    </ol> : <Blank>{trace ? '暂无任务事件。' : '正在读取时间线…'}</Blank>}
  </div>
}

export function TaskPage({ id, tab, session, branch, pendingRequest, clearRequest, navigate, teamPage, nav, actions }: {
  id: string; tab: TaskTab; session?: string; branch?: string; pendingRequest?: string; clearRequest: () => void
  navigate: (tab: TaskTab, session?: string) => void; teamPage: (team: string) => void
  nav: React.ReactNode; actions: AttentionActions
}) {
  const [dialog, setDialog] = useState<TaskDialog>()
  const [note, setNote] = useState('')
  const [busy, setBusy] = useState(false)
  const tree = useData(s => s.tasks[id])
  const ready = useData(s => s.connection.phase === 'ready')
  const team = useData(s => s.teams.find(item => item.name === tree?.task.team))
  const error = useData(s => s.errors[`task:${id}`])
  const visibleAttention = useData(s => s.visibleAttention)
  const attentionById = useData(s => s.attention)
  const attention = useMemo(() => visibleAttention.filter(item => item.task === id), [visibleAttention, id])
  useEffect(() => openResource(`task:${id}`), [id])
  const task = tree?.task
  function chat(id: string) { navigate('agents', id) }
  const [allowFresh, setAllowFresh] = useState(false)
  function show(value: TaskDialog) { setAllowFresh(false); setNote(''); setDialog(value) }

  const current = pendingRequest ? { kind: 'assign' as const, request: pendingRequest } : dialog
  const close = () => { clearRequest(); setDialog(undefined) }
  async function mutate(method: string, params: object = {}) {
    if (!ready || busy) return
    setBusy(true)
    try { await rpc(method, { task: id, ...params }); reloadResource(`task:${id}`); if (method === "memory/extract") toast.success("记忆提炼已排队") }
    catch (error) { toast.error(explain(error)) } finally { setBusy(false) }
  }

  if (!tree || !task) return <><header className="page-header"><div className="row">{nav}<h1 className="mono">{id}</h1></div></header>
    <div className="page-body"><Problem message={error} retry={() => reloadResource(`task:${id}`)} />{!error && <Blank>正在读取任务…</Blank>}</div></>

  const end = terminalTask(task.state)
  const roots: (Root & { branch?: string })[] = [
    { name: '任务共享目录', path: task.task_dir },
    ...(team?.roots ?? []),
    ...tree.assignments.flatMap(item => item.branch && item.cwd ? [{ name: item.member, path: item.cwd, branch: item.branch }] : []),
  ].filter((item, index, list) => list.findIndex(other => other.path === item.path) === index)
  const taskPending = tree.attention.filter(item => !attentionById[item.id]?.resolution)
  const mergedAttention = [...new Map([...taskPending, ...attention].map(item => [item.id, item])).values()]
  const changeCount = tree.assignments.filter(item => item.branch || item.mode === 'direct').length
  const configuredRequest = current?.kind === 'assign' && current.request ? tree.capability_requests.find(item => item.id === current.request) : undefined
  const titles = { cleanup_worktrees: '清理工作树', recover: '恢复任务', cancel: '取消任务', finish: '结束任务', fail: '标记任务失败',
    'cancel-request': '取消请求', 'cancel-assignment': '取消分派' }
  const stages=['新建','执行','等待处理','终态']
  const stage=end ? 3 : task.state==='new' ? 0 : task.state==='waiting_for_me' ? 2 : 1
  const bottlenecks=[...new Set(tree.assignments.filter(a=>a.state==='queued' && a.wait_reason).map(a=>a.wait_reason))]
  const uncertain=tree.deliveries.filter(d=>d.state==='uncertain').length
  const awaiting=tree.capability_requests.filter(r=>r.state==='pending').length
  const worktreeActions = <>
    {end && changeCount > 0 && <Button disabled={!ready || busy} onClick={() => show({ kind: 'cleanup_worktrees' })}>清理工作树</Button>}
    {end && <Button disabled={!ready || busy || tree.board?.published.some(c => ['queued', 'starting', 'running'].includes(c.curation_state ?? ''))} onClick={() => void mutate("memory/extract")}>提炼记忆草稿</Button>}
    {!end && <details className="task-operations">
      <summary className="button button-outline">任务操作</summary>
      <div className="dropdown-menu stack">
        {task.recovery_available && <Button disabled={!ready} onClick={() => show({ kind: 'recover' })}>恢复任务</Button>}
        <Button disabled={!ready} onClick={() => show({ kind: 'finish' })}>结束任务</Button>
        <Button disabled={!ready} onClick={() => show({ kind: 'fail' })}>标记失败</Button>
        <Button variant="danger" disabled={!ready} onClick={() => show({ kind: 'cancel' })}>取消任务</Button>
      </div>
    </details>}
  </>

  return <>
    <header className="page-header task-header">
      <div className="stack min-zero">
        <div className="row wrap">
          {nav}<Button variant="ghost" onClick={() => teamPage(task.team)}><ArrowLeft size={15} />{task.team}</Button>
          <span className="mono muted small">{task.id}</span>
        </div>
        <div className="row wrap min-zero"><h1>{task.title}</h1>
          <Status state={task.state === 'new' && task.wait_reason === 'queued' ? 'queued' : task.state} />
          <code className="muted small">{dollars(task.cost_usd)}</code></div>
      </div>
      <div className="row wrap">{worktreeActions}</div>
    </header>
    <nav className="row wrap task-stages" aria-label="任务阶段">{stages.map((label,i)=><span key={label} aria-current={i===stage?'step':undefined}>{label}</span>)}</nav>
    {(uncertain>0 || awaiting>0 || bottlenecks.length>0) && <button className="notice warning" onClick={()=>navigate('summary')}>
      {[uncertain ? `${uncertain} 条投递待核查` : '',awaiting ? `${awaiting} 个信封待分派` : '',...bottlenecks].filter(Boolean).join(' · ')}
    </button>}
    <Tabs.Root value={tab} onValueChange={value => navigate(value as TaskTab)} className="task-tabs">
      <div className="tabs-bar">
        <Tabs.List className="tabs-list" aria-label="任务视图">
          {taskTabs.map(([key, label]) => <Tabs.Trigger value={key} key={key}>
            {label}{key === 'changes' && changeCount > 0 && <span className="tab-count">{changeCount}</span>}
          </Tabs.Trigger>)}
        </Tabs.List>
      </div>
      <Tabs.Content value="summary" className="page-body stack">
        <Problem message={error} retry={() => reloadResource(`task:${id}`)} />
        <div className="ownership card row spread wrap">
          <div className="row min-zero"><span className="ownership-icon">{task.driver === 'me' ? <Radio size={18} /> : <Waypoints size={18} />}</span>
            <div><strong>{task.driver === 'me' ? '手动 (me)' : `Auto (${task.driver})`}</strong>
              <p className="muted">{task.driver === 'me' ? 'superagent 就绪后仅响应我的消息。' : 'superagent 自动接力，你可随时直连成员。'}</p></div></div>
          <div className="row wrap">
            {!end && <label className="toggle-label"><input type="checkbox" role="switch" checked={task.assignment_replay} disabled={!ready || busy}
              onChange={event => void mutate('tasks/set_assignment_replay', { enabled: event.target.checked })} />自动代分派</label>}
            {!end && <Button disabled={!ready || busy || task.state === 'new'}
              onClick={() => void mutate(task.driver === 'me' ? 'tasks/hand_over' : 'tasks/take_over', task.driver === 'me' ? { driver: 'collab' } : {})}>
              {task.driver === 'me' ? '开启自动编排' : '切回由我驱动'}
            </Button>}
            {task.superagent_session && <Button variant="ghost" onClick={() => chat(task.superagent_session!)}><Bot size={16} />与 superagent 对话</Button>}
          </div>
        </div>
        <Pulse tree={{ ...tree, task: { ...task, superagent_session: null } }} open={chat} />
        {task.wait_reason && task.wait_reason !== 'queued' && <Problem message={task.wait_reason} />}
        {task.summary && <section className="card padded stack"><h2>任务总结</h2><RichText text={task.summary} /></section>}
        {mergedAttention.length > 0 && <section className="stack"><h2 className="section-title">待处理 <span className="count">{mergedAttention.filter(item => !item.resolution).length}</span></h2>
          <AttentionList items={mergedAttention} actions={actions} empty={false} /></section>}
        <Mailbox task={id} deliveries={tree.deliveries.filter(d=>!d.assignment_id)}/>
        <TaskPlan tree={tree} />
        <ExecutionTree tree={tree} openSession={chat} actions={actions} dialog={show} />
      </Tabs.Content>
      <Tabs.Content value="agents" className="page-body"><Agents tree={tree} task={task} assignments={tree.assignments} selected={session}
        select={id => navigate('agents', id)} actions={actions} /></Tabs.Content>
      <Tabs.Content value="files" className="page-body"><WorkspaceFiles roots={roots} openFile={actions.openFile} /></Tabs.Content>
      <Tabs.Content value="changes" className="page-body"><Changes tree={tree} initialAssignment={branch} /></Tabs.Content>
      <Tabs.Content value="timeline" className="page-body stack"><ExecutionTree tree={tree} openSession={chat} actions={actions} dialog={show} /><Timeline id={id} cursor={tree.cursor} open={actions.openFile} /></Tabs.Content>
    </Tabs.Root>
    {current?.kind === 'assign' && (!current.request || configuredRequest) && <AssignDialog key={current.request ?? current.continueOf ?? 'assign'}
      tree={tree} team={team} request={configuredRequest || undefined} continuation={current.continueOf} close={close} />}
    {current?.kind === 'assign' && current.request && !configuredRequest && <FormDialog title="请求已失效" close={close} disabled submit={async () => {}}><p>该能力请求无法在当前任务中找到。</p></FormDialog>}
    {current && current.kind !== 'assign' && <FormDialog title={titles[current.kind]} close={close} label={titles[current.kind]}
      description={current.kind === 'recover' ? task.wait_reason ?? undefined : undefined}
      danger={['cleanup_worktrees', 'cancel', 'fail', 'cancel-assignment', 'cancel-request'].includes(current.kind)}
      disabled={['finish', 'fail'].includes(current.kind) && !note.trim()}
      submit={() => {
        if (current.kind === 'cancel-assignment') return rpc('tasks/cancel_assignment', { assignment: current.id })
        if (current.kind === 'cancel-request') return rpc('tasks/cancel_tool', { request: current.id })
        return rpc(`tasks/${current.kind}`, { task: id, allow_fresh: current.kind === 'recover' ? allowFresh : undefined, summary: current.kind === 'finish' ? note.trim() : undefined, reason: current.kind === 'fail' ? note.trim() : undefined })
      }} complete={() => { reloadResource(`task:${id}`); toast.success('任务状态已更新') }}>
      {current.kind === 'recover' && <label><input type="checkbox" checked={allowFresh} onChange={e => setAllowFresh(e.target.checked)} />原会话无法恢复时，允许用原工作树新建会话</label>}
      {current.kind === 'cleanup_worktrees' && <p>清理会永久删除成员工作树目录，包括 Git 忽略的本地文件、环境配置和构建缓存。含有未提交改动或未跟踪且未忽略文件的工作树会跳过。成员分支、任务产物和历史记录会保留。</p>}
      {['finish', 'fail'].includes(current.kind)
        ? <label>{current.kind === 'finish' ? '任务总结' : '失败原因'}<textarea rows={3} value={note} onChange={e => setNote(e.target.value)} required /></label>
        : <p className="muted">确认{titles[current.kind]} {('id' in current && current.id) || id}？</p>}
    </FormDialog>}
  </>
}
