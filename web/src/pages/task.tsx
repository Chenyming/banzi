import { drivers } from '../components/drivers'
import * as Tabs from '@radix-ui/react-tabs'
import { ArrowLeft, Bot, Radio, Waypoints } from 'lucide-react'
import { useEffect, useMemo, useRef, useState } from 'react'
import { toast } from 'sonner'
import { AttentionList } from '../components/attention'
import type { AttentionActions } from '../components/attention'
import { Changes } from '../components/changes'
import { display, PathChip, RichText } from '../components/content'
import { Workspace } from './workspace'

import { Blank, Button, Modal, clock, dollars, explain, Problem, Status, terminalTask } from '../components/ui'
import type { Root, TaskTree, Trace } from '../protocol/types'
import { openResource, reloadResource, rpc, useData } from '../store'
import { TaskKanban } from './task-kanban'
import { AgentOverview } from './task-overview'
import { AssignDialog, FormDialog, EditTaskSettings } from './forms'

export const taskTabs = [
  ['summary', '概览'], ['plan', '任务看板'], ['agents', '工作台'], ['changes', '改动'], ['timeline', '时间线'],
] as const
export type TaskTab = typeof taskTabs[number][0]
type TaskDialog = { kind: 'settings' } | { kind: 'assign'; request?: string; continueOf?: string }
  | { kind: 'cancel-assignment' | 'cancel-request'; id: string }
  | { kind: 'recover' | 'cleanup_worktrees' | 'cancel' | 'finish' | 'fail' }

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
  const operations = useRef<HTMLDivElement>(null)
  const trigger = useRef<HTMLButtonElement>(null)
  const [menuOpen, setMenuOpen] = useState(false)
  useEffect(() => {
    if (!menuOpen) return
    const closeOutside = (event: Event) => {
      if (event.target instanceof Node && !operations.current?.contains(event.target)) setMenuOpen(false)
    }
    const escape = (event: KeyboardEvent) => {
      if (event.key === 'Escape') { setMenuOpen(false); trigger.current?.focus() }
    }
    document.addEventListener('pointerdown', closeOutside, true)
    document.addEventListener('focusin', closeOutside)
    document.addEventListener('keydown', escape)
    return () => {
      document.removeEventListener('pointerdown', closeOutside, true)
      document.removeEventListener('focusin', closeOutside)
      document.removeEventListener('keydown', escape)
    }
  }, [menuOpen])
  useEffect(() => setMenuOpen(false), [tab])
  const [note, setNote] = useState('')
  const [busy, setBusy] = useState(false)
  const tree = useData(s => s.tasks[id])
  const ready = useData(s => s.connection.phase === 'ready')
  const configuredTeam = useData(s => s.teams.find(item => item.name === tree?.task.team))
  const team = configuredTeam && tree ? {...configuredTeam,members:configuredTeam.members.filter(m=>tree.eligible_members.includes(m.id))}:configuredTeam
  const error = useData(s => s.errors[`task:${id}`])
  const visibleAttention = useData(s => s.visibleAttention)
  const attentionById = useData(s => s.attention)
  const attention = useMemo(() => visibleAttention.filter(item => item.task === id), [visibleAttention, id])
  useEffect(() => openResource(`task:${id}`), [id])
  const task = tree?.task
  function chat(id: string) { navigate('agents', id) }
  const [targetBlock, setTargetBlock] = useState('')
  const [blocks, setBlocks] = useState<string[]>([])
  useEffect(() => {
    if (!ready || !task || !terminalTask(task.state)) return
    let stale = false
    void rpc<{ blocks: { block: string; writable: boolean }[] }>('memory/blocks', { team: task.team, task: id })
      .then(result => { if (!stale) setBlocks(result.blocks.filter(b => b.writable).map(b => b.block)) }).catch(() => {})
    return () => { stale = true }
  }, [ready, id, task?.state])
  const [approvalFor, setApprovalFor] = useState<string>()
  const [allowFresh, setAllowFresh] = useState(false)
  function show(value: TaskDialog) { setMenuOpen(false); setAllowFresh(false); setNote(''); setDialog(value) }

  const current = pendingRequest ? { kind: 'assign' as const, request: pendingRequest } : dialog
  const close = () => { clearRequest(); setDialog(undefined) }
  async function mutate(method: string, params: object = {}) {
    if (!ready || busy) return
    setBusy(true)
    try { await rpc(method, { task: id, ...params }); reloadResource(`task:${id}`); if (method === "memory/extract") toast.success("记忆提炼已排队") }
    catch (error) { toast.error(explain(error)) } finally { setBusy(false) }
  }

  if (!tree || !task) return <><header className="page-header"><div className="row">{nav}<h1>任务</h1></div></header>
    <div className="page-body"><Problem message={error} retry={() => reloadResource(`task:${id}`)} />{!error && <Blank>正在读取任务…</Blank>}</div></>

  const end = terminalTask(task.state)
  const driver = drivers.find(item => item.value === task.driver)
  const roots: (Root & { branch?: string })[] = [
    { name: '任务共享目录', path: task.task_dir },
    ...(team?.roots ?? []),
    ...tree.assignments.flatMap(item => item.branch && item.cwd ? [{ name: item.member, path: item.cwd, branch: item.branch }] : []),
  ].filter((item, index, list) => list.findIndex(other => other.path === item.path) === index)
  const taskPending = tree.attention.filter(item => !item.resolution && !attentionById[item.id]?.resolution)
  const mergedAttention = [...new Map([...taskPending, ...attention].map(item => [item.id, item])).values()]
  const approvals=[...new Map([...tree.approvals,...mergedAttention.filter(i=>i.kind==='permission')].map(i=>[i.id,attentionById[i.id]?.resolution?attentionById[i.id]:i])).values()]
  const pending=approvals.filter(i=>!i.resolution)
  const others=mergedAttention.filter(i=>i.kind!=='permission')
  const cardProps={tree:{...tree,approvals},team,chat,openFile:actions.openFile,approvals:(assignment?:string)=>setApprovalFor(assignment??''),
    assign:(request?:string)=>show({kind:'assign',request}),cancel:(kind:'cancel-assignment'|'cancel-request',id:string)=>show({kind,id})}
  const changeCount = new Set(tree.assignments.filter(item => item.branch || item.mode === 'direct').map(a => a.branch || a.id)).size
  const configuredRequest = current?.kind === 'assign' && current.request ? tree.delegations.find(item => item.id === current.request) : undefined
  const titles = { cleanup_worktrees: '清理工作树', recover: '恢复任务', cancel: '取消任务', finish: '结束任务', fail: '标记任务失败',
    'cancel-request': '取消请求', 'cancel-assignment': '取消分派' }
  const bottlenecks=[...new Set(tree.assignments.filter(a=>a.state==='queued' && a.wait_reason).map(a=>a.wait_reason))]
  const uncertain=tree.deliveries.filter(d=>d.state==='uncertain').length
  const awaiting=tree.delegations.filter(r=>r.state==='pending').length
  const worktreeActions = <>
    {end && changeCount > 0 && <Button disabled={!ready || busy} onClick={() => show({ kind: 'cleanup_worktrees' })}>清理工作树</Button>}
    {end && !!blocks.length && <select aria-label="指定整理记忆块" value={targetBlock} onChange={e => setTargetBlock(e.target.value)}>
      <option value="">默认整理范围</option>{blocks.map(b => <option key={b}>{b}</option>)}</select>}
    {end && <Button disabled={!ready || busy || tree.board?.published.some(c => ['queued', 'starting', 'running'].includes(c.curation_state ?? ''))} onClick={() => void mutate("memory/extract", { block: targetBlock || undefined })}>提炼记忆草稿</Button>}
    {!end && <div className="task-operations" ref={operations}>
      <button type="button" ref={trigger} className="button button-outline" aria-expanded={menuOpen}
        aria-controls="task-operations" onClick={() => setMenuOpen(open => !open)}>任务操作</button>
      {menuOpen && <div className="dropdown-menu stack" id="task-operations">
        <Button disabled={!ready} onClick={() => show({ kind: 'settings' })}>任务设置</Button>
        {task.recovery_available && <Button disabled={!ready} onClick={() => show({ kind: 'recover' })}>恢复任务</Button>}
        <Button disabled={!ready} onClick={() => show({ kind: 'finish' })}>结束任务</Button>
        <Button disabled={!ready} onClick={() => show({ kind: 'fail' })}>标记失败</Button>
        <Button variant="danger" disabled={!ready} onClick={() => show({ kind: 'cancel' })}>取消任务</Button>
      </div>}
    </div>}
  </>

  return <>
    <header className="page-header task-header">
      <div className="row min-zero wrap desk-heading">
        {nav}<Button variant="ghost" onClick={()=>teamPage(task.team)}><ArrowLeft size={15}/>{task.team}</Button>
        <h1 className="ellipsis" title={task.title}>{task.title}</h1>
        <Status state={task.state==='new' && task.wait_reason==='queued'?'queued':task.state}/>
        <code className="muted small">{dollars(task.cost_usd)}</code>
      </div>
      <div className="row wrap"><Button variant={pending.length?'primary':'outline'} onClick={()=>setApprovalFor('')}>审批 {pending.length}</Button>{worktreeActions}</div>
    </header>
    {approvalFor!==undefined && <Modal wide title="任务审批" close={()=>setApprovalFor(undefined)}>
      <AttentionList items={approvals.filter(i=>!approvalFor || i.assignment===approvalFor)} actions={actions}/>
    </Modal>}
    {tab !== 'summary' && tab !== 'plan' && (uncertain>0 || awaiting>0 || bottlenecks.length>0) && <button className="notice warning" onClick={()=>navigate(uncertain?'agents':'plan')}>
      {[uncertain ? `${uncertain} 条投递待核查` : '',awaiting ? `${awaiting} 张卡待分派` : '',...bottlenecks].filter(Boolean).join(' · ')}
    </button>}
    <Tabs.Root value={tab} onValueChange={value => navigate(value as TaskTab)} className="task-tabs">
      <div className="tabs-bar">
        <Tabs.List className="tabs-list" aria-label="任务视图">
          {taskTabs.map(([key, label]) => <Tabs.Trigger value={key} key={key}>
            {label}{key === 'changes' && changeCount > 0 && <span className="tab-count">{changeCount}</span>}
          </Tabs.Trigger>)}
        </Tabs.List>
      </div>
      <Tabs.Content forceMount value="summary" className="page-body stack task-summary">
        <Problem message={error} retry={() => reloadResource(`task:${id}`)} />
        <div className="ownership card row spread wrap">
          <div className="row min-zero"><span className="ownership-icon">{task.driver === 'me' ? <Radio size={18} /> : <Waypoints size={18} />}</span>
            <div><strong>{end && '结束时的驱动方式 · '}{driver?.label ?? task.driver}</strong>
              {!end && <p className="muted">{driver?.help}</p>}</div></div>
          <div className="row wrap">
            {!end && (task.driver === 'me'
              ? drivers.filter(item => item.value !== 'me').map(option =>
                <Button key={option.value} disabled={!ready || busy || task.state === 'new'} title={option.help}
                  onClick={() => void mutate('tasks/hand_over', { driver: option.value })}>
                  {option.value === 'collab' ? '开启协作' : '交给带队人'}
                </Button>)
              : <Button disabled={!ready || busy || task.state === 'new'} onClick={() => void mutate('tasks/take_over')}>切回由我驱动</Button>)}
            {!end && <Button variant="primary" disabled={!ready || !!tree.board.edit_blocked} onClick={()=>show({kind:'assign'})}>分派任务</Button>}
            {task.superagent_session && <Button variant="ghost" onClick={() => chat(task.superagent_session!)}><Bot size={16} />与 superagent 对话</Button>}
          </div>
        </div>
        {task.wait_reason && task.wait_reason !== 'queued' && <Problem message={task.wait_reason} />}
        {task.summary && <section className="card padded stack"><h2>任务总结</h2><RichText text={task.summary} /></section>}
        {pending.length>0 && <section className="stack"><h2>待审批</h2><AttentionList items={pending} actions={actions}/></section>}
        <AgentOverview tree={cardProps.tree} team={team} open={chat}/>
        <TaskKanban {...cardProps} overview/>
        {others.length>0 && <section className="stack"><h2>待处理 {others.length}</h2><AttentionList items={others} actions={actions}/></section>}
      </Tabs.Content>
      <Tabs.Content value="plan" className="page-body">
        <TaskKanban {...cardProps}/>
      </Tabs.Content>
      <Tabs.Content forceMount value="agents" className="page-body task-workspace-page">
        <Workspace tree={tree} roots={roots} session={session} select={id => navigate('agents', id)}
          changes={assignment => navigate('changes', assignment)} actions={actions} />
      </Tabs.Content>
      <Tabs.Content value="changes" className="page-body"><Changes tree={tree} initialAssignment={branch} /></Tabs.Content>
      <Tabs.Content value="timeline" className="page-body stack"><Timeline id={id} cursor={tree.cursor} open={actions.openFile} /></Tabs.Content>
    </Tabs.Root>
    {current?.kind === 'assign' && (!current.request || configuredRequest) && <AssignDialog key={current.request ?? current.continueOf ?? 'assign'}
      tree={tree} team={team} request={configuredRequest || undefined} continuation={current.continueOf} close={close} />}
    {current?.kind === 'assign' && current.request && !configuredRequest && <FormDialog title="请求已失效" close={close} disabled submit={async () => {}}><p>该委派请求无法在当前任务中找到。</p></FormDialog>}
    {current?.kind === 'settings' && <EditTaskSettings task={task} close={close} />}
    {current && current.kind !== 'assign' && current.kind !== 'settings' && <FormDialog title={titles[current.kind]} close={close} label={titles[current.kind]}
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
        : <p className="muted">确认{titles[current.kind]} {task.title}？</p>}
    </FormDialog>}
  </>
}
