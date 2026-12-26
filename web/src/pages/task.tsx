import { TaskMaterials } from '../memory/handoff'
import { drivers } from '../components/drivers'
import * as Tabs from '@radix-ui/react-tabs'
import {
  ArrowLeft, Bot, ChevronDown, Columns3, Files, FolderCode, History, LayoutDashboard,
  MessageSquarePlus, PanelsTopLeft, Plus, Radio, ShieldCheck, Waypoints,
} from 'lucide-react'
import { useEffect, useMemo, useRef, useState } from 'react'
import { toast } from 'sonner'
import { AttentionList } from '../components/attention'
import type { AttentionActions } from '../components/attention'
import { Changes } from '../components/changes'
import { display, PathChip, RichText } from '../components/content'
import { rowsFor } from '../protocol/task-desk'
import { deliveryReviews, teamRoots } from '../protocol/workspace'
import { Workspace } from './workspace'
import { CycleForm, CycleHistory, useWorktreeStatus, type CycleDialog } from './task-cycles'

import { Blank, Button, Modal, PageHeader, clock, explain, Problem, Status, terminalTask } from '../components/ui'
import { referenceLabel, referenceRates } from '../protocol/usage'
import type { TaskTree, Trace } from '../protocol/types'
import { pendingPermission, openResource, reloadResource, rpc, useData } from '../store'
import { TaskKanban } from './task-kanban'
import { AgentOverview } from './task-overview'
import { AssignDialog, FormDialog, EditTaskSettings } from './forms'

export const taskTabs = [
  ['summary', '概览', LayoutDashboard], ['plan', '任务看板', Columns3], ['agents', '工作台', PanelsTopLeft],
  ['changes', '改动', Files], ['timeline', '时间线', History],
] as const
export type TaskTab = typeof taskTabs[number][0]
type TaskDialog = { kind: 'settings' } | { kind: 'assign'; request?: string; continueOf?: string }
  | { kind: 'cancel-assignment' | 'cancel-request'; id: string }
  | { kind: 'recover' | 'cancel' | 'finish' | 'fail' }

function Timeline({ tree, actions }: { tree: TaskTree; actions: AttentionActions }) {
  const id = tree.task.id
  const cursor = tree.cursor
  const [limit, more] = useState(80)
  const cards = new Map(rowsFor(tree).map(row => [row.assignment?.id,row]))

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
  return <div className="stack task-trace">
    <Problem message={error} />
    {trace && <div className="row wrap">
      <h2 className="section-title"><History size={17} aria-hidden />任务事件</h2>
      <small className="muted" title={referenceRates}>{trace.turns} 轮次 · {trace.tool_calls} 工具请求 · {referenceLabel(trace.usage?.reference_cost_usd)}</small>
      {trace.usage && <small className="muted">非缓存输入 {trace.usage.uncached_input_tokens.toLocaleString()} · 输出 {trace.usage.output_tokens.toLocaleString()} · 缓存读取 {trace.usage.cache_read_tokens.toLocaleString()}</small>}
    </div>}
    {trace?.entries.length ? <ol className="card timeline">
      {trace.entries.slice(-limit).reverse().map(entry => {
        const card = entry.assignment && cards.get(entry.assignment)
        const actor = entry.actor.replace(/\b[ast]_\d+\b/g, '').trim() || '系统'
        const data = entry.data as { log_path?: string; by?: string; answer?: { option?: string }; path?: string; member?: string; turn_usage?: { reference_cost_usd: number } } | undefined
        const log = data?.log_path
        const decision = entry.kind === 'attention_resolved' && data?.answer?.option
        const permission = decision === 'allow' || decision === 'deny'
        return <li className="timeline-event" key={entry.seq}>
          <div className="timeline-time">
            <time dateTime={entry.ts} title={new Date(entry.ts).toLocaleString()}>{clock(entry.ts)}</time>
            <small className="muted">第 {entry.cycle} 次工作</small>
          </div>
          <div className="stack">
            <div className="row wrap"><strong>{permission ? '权限审批' : entry.title}</strong><span className="badge">{actor}</span></div>
            {card && <span>{card.member && card.member + ' · '}{card.summary}</span>}
            {permission && <span className={decision === 'allow' ? 'text-success' : 'text-danger'}>{data?.by} · {decision === 'allow' ? '允许执行' : '拒绝执行'}</span>}
            {entry.kind === 'task_usage_recorded' && <span>{data?.member} · {referenceLabel(data?.turn_usage?.reference_cost_usd)}</span>}
            {entry.kind === 'access_requested' && <code>{data?.member} 请求登记 {data?.path}</code>}
            {entry.kind === 'access_requested' && <Button onClick={() => actions.editConfig(tree.task.team)}>前往配置登记目录</Button>}
            {log && <PathChip path={log} open={actions.openFile} />}
            {entry.data != null && <details className="detail"><summary>事件详情 · <code>{entry.kind}</code></summary><pre className="payload">{display({assignment:entry.assignment,actor:entry.actor,data:entry.data})}</pre></details>}
          </div>
        </li>
      })}
    </ol> : <Blank>{trace ? '暂无任务事件。' : '正在读取时间线…'}</Blank>}
    {trace && trace.entries.length > limit && <Button onClick={() => more(limit+80)}>加载更早的事件</Button>}
  </div>
}

export function TaskPage({ id, tab, session, pendingRequest, clearRequest, navigate, teamPage, nav, actions }: {
  id: string; tab: TaskTab; session?: string; pendingRequest?: string; clearRequest: () => void
  navigate: (tab: TaskTab, session?: string) => void; teamPage: (team: string) => void
  nav: React.ReactNode; actions: AttentionActions
}) {
  const [dialog, setDialog] = useState<TaskDialog>()
  const [cycleDialog, setCycleDialog] = useState<CycleDialog>()
  const [expected, setExpected] = useState(0)
  const operations = useRef<HTMLDivElement>(null)
  const trigger = useRef<HTMLButtonElement>(null)
  const [menuOpen, setMenuOpen] = useState(false)
  useEffect(() => {
    if (!menuOpen) return
    const closeOutside = (event: Event) => {
      if (event.target instanceof Node && !operations.current?.contains(event.target)) setMenuOpen(false)
    }
    const escape = (event: KeyboardEvent) => {
      if (event.key === 'Escape') { event.preventDefault(); setMenuOpen(false); trigger.current?.focus() }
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
  const [visited, setVisited] = useState(tab === 'agents')
  useEffect(() => { if (tab === 'agents') setVisited(true) }, [tab])
  const attention = useMemo(() => visibleAttention.filter(item => item.task === id), [visibleAttention, id])
  useEffect(() => openResource(`task:${id}`), [id])
  const task = tree?.task
  const changes = useWorktreeStatus(tree, tab)
  function start(member?: string) { setCycleDialog({ kind: 'chat', member }) }
  function chat(id: string) { navigate('agents', id) }
  const [approvalFor, setApprovalFor] = useState<string>()
  const [allowFresh, setAllowFresh] = useState(false)
  function show(value: TaskDialog) { setMenuOpen(false); setExpected(task?.cycle ?? 0); setAllowFresh(false); setNote(''); setDialog(value) }

  const current = pendingRequest ? { kind: 'assign' as const, request: pendingRequest } : dialog
  const close = () => { clearRequest(); setDialog(undefined) }
  async function mutate(method: string, params: object = {}) {
    if (!ready || busy) return
    setBusy(true)
    try {
      const result = await rpc<{path?: string}>(method, { task: id, ...params })
      if (method === 'tasks/check_archive') toast.success('任务档案已核对')
      if (method === 'tasks/archive') toast.success('已归档到 ' + result.path)
    } catch (error) { toast.error(explain(error)) } finally {
      reloadResource(`task:${id}`)
      changes.refresh()
      setBusy(false)
    }
  }

  if (!tree || !task) return <><PageHeader><div className="row">{nav}<h1>任务</h1></div></PageHeader>
    <div className="page-body"><Problem message={error} retry={() => reloadResource(`task:${id}`)} />{!error && <Blank>正在读取任务…</Blank>}</div></>

  const end = terminalTask(task.state)
  const driver = drivers.find(item => item.value === task.driver)
  const roots = teamRoots(team, tree)
  const pending = attention.filter(pendingPermission)
  const others = attention.filter(i => !i.resolution && (
    (i.kind === 'task_waiting' && (i.payload.manual_commit_intent != null || i.options.some(o => o.id !== 'ack'))) ||
    i.kind === 'breaker_opened' ||
    (i.kind === 'question' && !tree.sessions.some(s => s.id === i.session && s.status !== 'closed'))))
  const independent = task.workspace_mode === 'independent'
  const running = independent && task.state === 'running' && !task.recovery_pending
  const changeCount = changes.status?.changed ?? 0
  const cardProps={tree:{...tree,approvals:pending,attention},team,chat,openFile:actions.openFile,approvals:(assignment?:string)=>setApprovalFor(assignment??''),
    assign:(request?:string)=>show({kind:'assign',request}),cancel:(kind:'cancel-assignment'|'cancel-request',id:string)=>show({kind,id})}
  const configuredRequest = current?.kind === 'assign' && current.request ? tree.delegations.find(item => item.id === current.request) : undefined
  const titles = { recover: '恢复任务', cancel: '取消任务', finish: '结束任务', fail: '标记任务失败',
    'cancel-request': '取消请求', 'cancel-assignment': '取消分派' }
  const bottlenecks=[...new Set(tree.assignments.filter(a=>a.cycle===task.cycle && a.state==='queued' && a.wait_reason).map(a=>a.wait_reason))]
  const reviews = deliveryReviews(tree)
  function reviewDelivery(item: typeof reviews[number]) {
    navigate('agents', item.session?.id)
    requestAnimationFrame(() => requestAnimationFrame(() => {
      const row = document.getElementById('review-'+item.delivery_id)
      row?.closest('details')?.setAttribute('open','')
      row?.querySelector<HTMLElement>('input, button')?.focus()
      row?.scrollIntoView({block:'center'})
    }))
  }
  const awaiting=tree.delegations.filter(r=>r.cycle===task.cycle && r.state==='pending').length
  const worktreeActions = <>
    <TaskMaterials tree={tree} />
    {task.state === 'done' && <Button variant="primary" disabled={!ready || busy} onClick={() => setCycleDialog({ kind: 'reopen' })}>重开任务</Button>}
    {!end && <div className="task-operations" ref={operations}>
      <button type="button" ref={trigger} className="button button-outline" aria-expanded={menuOpen}
        aria-controls="task-operations" onClick={() => setMenuOpen(open => !open)}>任务操作<ChevronDown size={14} aria-hidden /></button>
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
    <PageHeader className="task-header">
      <div className="row min-zero desk-heading">
        {nav}<Button variant="ghost" title={task.team} onClick={()=>teamPage(task.team)}><ArrowLeft size={15} aria-hidden /><span className="ellipsis">{task.team}</span></Button>
        <h1 className="ellipsis" title={task.title}>{task.title}</h1>
        <Status state={task.state==='new' && task.wait_reason==='queued'?'queued':task.state}/>
        <code className="muted small">第 {task.cycle} 次工作 · {referenceLabel(task.usage?.reference_cost_usd)}</code>
      </div>
      <div className="row task-controls">
        <Button variant="ghost" onClick={()=>setApprovalFor('')}>
          <ShieldCheck size={16} aria-hidden />权限审批 <span className={pending.length ? 'count has-count' : 'muted'}>{pending.length}</span>
        </Button>
        {worktreeActions}
      </div>
    </PageHeader>
    {approvalFor!==undefined && <Modal wide title="权限审批" close={()=>setApprovalFor(undefined)}>
      <AttentionList items={pending.filter(i=>!approvalFor || i.assignment===approvalFor)} actions={actions}/>
    </Modal>}
    {!independent && <p className="notice warning">旧版成员工作树尚未迁移，保留原任务历史。</p>}
    {independent && (task.archive.pending || task.archive.error || task.archive.warning) && <div className="notice warning row wrap">
      <span>{task.archive.error ? '档案待核对 · ' + task.archive.error : task.archive.pending ? '档案尚待写入' : ''} {task.archive.warning}</span>
      <Button disabled={!ready || busy} onClick={() => void mutate('tasks/check_archive')}>核对档案</Button>
    </div>}
    {!!reviews.length && <div className="notice warning row wrap">
      {reviews.map((item,i) => <Button key={item.delivery_id} onClick={() => reviewDelivery(item)}>
        {item.retry_allowed ? '投递可重发' : '投递待核查'} · {item.session?.cycle && `第 ${item.session.cycle} 次工作 · `}{item.session?.member ?? '原会话不可用'} {i+1}
      </Button>)}
    </div>}
    {tab !== 'summary' && tab !== 'plan' && (awaiting>0 || bottlenecks.length>0) && <button className="notice warning" onClick={()=>navigate('plan')}>
      {[awaiting ? `${awaiting} 张卡待分派` : '',...bottlenecks].filter(Boolean).join(' · ')}
    </button>}
    <Tabs.Root value={tab} onValueChange={value => navigate(value as TaskTab)} className="task-tabs">
      <div className="tabs-bar">
        <Tabs.List className="tabs-list" aria-label="任务视图">
          {taskTabs.map(([key, label, Icon]) => <Tabs.Trigger value={key} key={key}>
            <Icon size={16} aria-hidden />{label}{key === 'changes' && changeCount > 0 && <span className="tab-count">{changeCount}</span>}
          </Tabs.Trigger>)}
        </Tabs.List>
      </div>
      <Tabs.Content forceMount value="summary" className="page-body stack task-summary">
        <Problem message={error} retry={() => reloadResource(`task:${id}`)} />
        <div className="ownership card row spread wrap">
          <div className="row min-zero"><span className="ownership-icon" aria-hidden>{task.driver === 'me' ? <Radio size={18} /> : <Waypoints size={18} />}</span>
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
            {running && <>
              <Button disabled={!ready} onClick={() => setCycleDialog({ kind: 'requirement' })}>补充需求</Button>
              <Button disabled={!ready} onClick={() => start()}><MessageSquarePlus size={15} aria-hidden />发起对话</Button>
            </>}
            {task.superagent_session && <Button variant="ghost" onClick={() => chat(task.superagent_session!)}><Bot size={16} aria-hidden />{end ? '查看 superagent 历史' : '与 superagent 对话'}</Button>}
            {!end && <Button variant="primary" disabled={!ready || !!tree.board.edit_blocked} onClick={()=>show({kind:'assign'})}><Plus size={16} aria-hidden />分派任务</Button>}
          </div>
        </div>
        {task.wait_reason && task.wait_reason !== 'queued' && <Problem message={task.wait_reason} />}
        {task.card_count >= task.max_cards && !end && <p className="notice warning">任务卡已达上限，已受理的卡片继续执行。<Button onClick={() => show({kind:'settings'})}>调整上限</Button></p>}
        {pending.length>0 && <section className="stack"><h2 className="section-title"><ShieldCheck size={17} aria-hidden />权限审批</h2><AttentionList items={pending} actions={actions}/></section>}
        <AttentionList items={others} empty={false} actions={actions}/>
        <AgentOverview tree={cardProps.tree} team={team} open={chat} start={running ? start : undefined}/>
        <TaskKanban key={task.cycle} {...cardProps} overview/>
        {independent && task.state !== 'new' && <section className="task-files stack">
          <div className="row spread wrap">
            <h2 className="section-title"><FolderCode size={17} aria-hidden />任务工作区</h2>
            <div className="row wrap">
              {changes.status && <small className="muted">{changeCount ? `${changeCount} 项未提交改动` : '暂无未提交改动'}{changes.status.ignored > 0 && ` · 已忽略 ${changes.status.ignored} 项`}</small>}
              <Button onClick={() => navigate('changes')}>查看改动</Button>
              <Button disabled={!ready || busy} onClick={() => void mutate('tasks/check_archive')}>核对任务档案</Button>
              {end && <Button disabled={!ready || busy || task.archive.pending} onClick={() => void mutate('tasks/archive')}>创建归档副本</Button>}
            </div>
          </div>
          <Problem message={changes.error} retry={changes.refresh} />
          <PathChip path={task.task_dir + '/AGENTS.md'} open={actions.openFile} />
          {end && <small className="muted">任务结束后原工作区和未提交改动均保留。归档副本包含本地文件，不会提交、发布或删除工作区。</small>}
        </section>}
        {task.summary && task.state !== 'done' && <section className="card padded stack"><h2>任务总结</h2><RichText text={task.summary} /></section>}
        <CycleHistory tree={tree} open={actions.openFile} />
      </Tabs.Content>
      <Tabs.Content value="plan" className="page-body">
        <TaskKanban key={task.cycle} {...cardProps}/>
      </Tabs.Content>
      <Tabs.Content forceMount value="agents" className="page-body task-workspace-page">
        {(visited || tab === 'agents') && <Workspace tree={cardProps.tree} roots={roots} session={session} select={id => navigate('agents', id)}
          changes={() => navigate('changes')} start={running ? start : undefined} actions={actions} />}
      </Tabs.Content>
      <Tabs.Content value="changes" className="page-body"><Changes tree={tree} key={task.cycle} saved={changes.refresh} /></Tabs.Content>
      <Tabs.Content value="timeline" className="page-body stack"><Timeline tree={tree} actions={actions} /></Tabs.Content>
    </Tabs.Root>
    {current?.kind === 'assign' && (!current.request || configuredRequest) && <AssignDialog key={current.request ?? current.continueOf ?? 'assign'}
      tree={tree} team={team} request={configuredRequest || undefined} continuation={current.continueOf} close={close} />}
    {current?.kind === 'assign' && current.request && !configuredRequest && <FormDialog title="请求已失效" close={close} disabled submit={async () => {}}><p>该委派请求无法在当前任务中找到。</p></FormDialog>}
    {cycleDialog && <CycleForm tree={tree} dialog={cycleDialog} close={() => setCycleDialog(undefined)} chat={chat}
      edit={() => actions.editConfig(task.team)} review={() => { if (reviews.length) reviewDelivery(reviews[0]) }} />}
    {current?.kind === 'settings' && <EditTaskSettings task={task} close={close} />}
    {current && current.kind !== 'assign' && current.kind !== 'settings' && <FormDialog title={titles[current.kind]} close={close} label={(current.kind.startsWith('cancel') ? '确认' : '') + titles[current.kind]}
      description={current.kind === 'recover' ? task.wait_reason ?? undefined : undefined}
      danger={['cancel', 'fail', 'cancel-assignment', 'cancel-request'].includes(current.kind)}
      disabled={['finish', 'fail'].includes(current.kind) && !note.trim()}
      submit={() => {
        if (current.kind === 'cancel-assignment') return rpc('tasks/cancel_assignment', { assignment: current.id })
        if (current.kind === 'cancel-request') return rpc('tasks/cancel_tool', { request: current.id })
        return rpc(`tasks/${current.kind}`, { task: id, expected_cycle: current.kind === 'recover' ? undefined : expected, allow_fresh: current.kind === 'recover' ? allowFresh : undefined, summary: current.kind === 'finish' ? note.trim() : undefined, reason: current.kind === 'fail' ? note.trim() : undefined })
      }} complete={() => { reloadResource(`task:${id}`); toast.success('任务状态已更新') }}>
      {current.kind === 'recover' && <label><input type="checkbox" checked={allowFresh} onChange={e => setAllowFresh(e.target.checked)} />原会话无法恢复时，允许用原工作树新建会话</label>}
      {['finish','fail','cancel'].includes(current.kind) && <p className="muted">保留原工作区和所有未提交内容，不自动提交、发布或清理。{changes.status && `当前有 ${changeCount} 项未提交改动。`}</p>}
      {['finish', 'fail'].includes(current.kind)
        ? <label>{current.kind === 'finish' ? '任务总结' : '失败原因'}<textarea rows={3} value={note} onChange={e => setNote(e.target.value)} required /></label>
        : <p className="muted">确认{titles[current.kind]}「{current.kind === 'cancel-request' ? tree.delegations.find(r => r.id === current.id)?.envelope.summary ?? tree.assignments.flatMap(a => a.tool_requests).find(r => r.id === current.id)?.tool ?? current.id : current.kind === 'cancel-assignment' ? tree.assignments.find(a => a.id === current.id)?.brief : task.title}」？</p>}
    </FormDialog>}
  </>
}
