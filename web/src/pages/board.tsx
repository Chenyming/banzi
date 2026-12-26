import { ReloadConfig } from '../components/team-settings'
import { ProjectWorkspace } from './project-workspace'
import type { ProjectLocation, ProjectTab } from '../protocol/workspace'
import {
  Activity, ArrowLeft, BookOpen, Bot, ChevronRight, FolderCode, LayoutGrid,
  Crown, Inbox, ListTodo, Plus, Settings, ShieldCheck, ShieldAlert, Users,
} from 'lucide-react'
import { useEffect, useMemo, useRef, useState } from 'react'
import { AttentionList } from '../components/attention'
import type { AttentionActions } from '../components/attention'
import { Blank, Button, elapsed, explain, Modal, PageHeader, Problem, Status } from '../components/ui'
import { referenceLabel, referenceRates, referenceSum } from '../protocol/usage'
import type { Task, TaskTree, Team } from '../protocol/types'
import { pendingPermission, refreshTeams, reloadResource, rpc, useData } from '../store'
import { projectTasks } from '../protocol/task-desk'

export function Pulse({ tree, open }: { tree: TaskTree; open: (session: string) => void }) {
  const { task, assignments } = tree
  const live = useData(s => s.visibleAttention)
  const members = [
    ...(task.superagent_session && !task.ended_at ? [{ id: 'superagent', session: task.superagent_session,
      name: 'SA', activity: task.driver === 'me' ? 'superagent · 仅响应我的对话' : 'superagent · 自动派发', state: 'online' }] : []),
    ...assignments.filter(item => !item.ended_at || !assignments.some(next => next.id !== item.id && next.session && next.session === item.session && next.created_at >= item.created_at))
      .map(item => ({ id: item.id, session: item.session, name: item.member,
        activity: item.wait_reason ?? item.activity ?? item.brief,
        state: live.some(att => pendingPermission(att) && att.assignment === item.id) ? 'permission' : item.state })),
  ]
  if (!members.length) return null
  return <div className="pulse row wrap" aria-label="成员状态脉冲条">
    {members.map(member => member.session
      ? <button type="button" key={member.id} className="pulse-chip mono" title={member.activity} onClick={() => open(member.session!)}>
        <Status state={member.state} compact /> {member.name}
      </button>
      : <span key={member.id} className="pulse-chip mono" title={member.activity}><Status state={member.state} compact /> {member.name}</span>)}
  </div>
}

export function TaskRow({ task, tree, open, openAgent }: {
  task: Task; tree?: TaskTree; open: () => void; openAgent?: (session: string) => void
}) {
  return <div className="task-list-item">
    <button type="button" className="task-list-button" onClick={open}>
      <div className="min-zero"><strong>{task.title}</strong></div>
      <div className="row wrap right"><Status state={task.state === 'new' && task.wait_reason === 'queued' ? 'queued' : task.state} />
        <code className="muted small">{elapsed(task.created_at, task.ended_at)} · {referenceLabel(task.usage?.reference_cost_usd)}</code><ChevronRight size={15} /></div>
    </button>
    {tree && openAgent && <Pulse tree={tree} open={openAgent} />}
  </div>
}

function useDraftCounts() {
  const ready = useData(s => s.connection.phase === 'ready')
  const cursor = useData(s => s.board?.cursor)
  const teams = useData(s => s.teams)
  const [counts, setCounts] = useState<Record<string, number> | null>()
  useEffect(() => {
    let stale = false
    if (ready) void Promise.all(teams.filter(t => t.ok).map(async ({ name }) => {
      const page = await rpc<{ total: number }>('memory/inbox_list', { team: name, limit: 1 })
      return [name, page.total] as const
    })).then(rows => { if (!stale) setCounts(Object.fromEntries(rows)) })
      .catch(() => { if (!stale) setCounts(null) })
    return () => { stale = true }
  }, [ready, cursor, teams])
  return counts
}

export function BoardPage({ memory, actions, teamPage, taskPage, create, nav }: {
  memory: (team: string, tab?: string) => void
  actions: AttentionActions; teamPage: (team: string) => void
  taskPage: (task: string, session?: string) => void; create: (team?: string) => void; nav: React.ReactNode
}) {
  const [feedback, setFeedback] = useState('')
  const drafts = useDraftCounts()
  const board = useData(s => s.board)
  const teams = useData(s => s.teams)
  const items = useData(s => s.visibleAttention)
  const attentionLoaded = useData(s => s.attentionLoaded)
  const pending = items.filter(pendingPermission)
  const errors = useData(s => s.errors)
  const ready = useData(s => s.connection.phase === 'ready')
  const running = board?.running ?? []
  const queued = board?.queued ?? []
  const recent = board?.recent ?? []
  return <>
    <PageHeader className="board-header">
      <div className="row wrap min-zero">{nav}<h1>总览</h1>
        {board && <div className="row wrap"><span className="badge brand mono"><Activity size={14} /> 运行实例 {board.agents_running}</span>
          <span className="badge muted mono">排队 {queued.length}</span></div>}
      </div>
      <div className="row wrap">
        <ReloadConfig feedback={setFeedback} />
        <Button variant="primary" title="新建任务" aria-label="新建任务" onClick={() => create()} disabled={!ready || !teams.some(team => team.ok)}>
          <Plus size={16} /><span>新建任务</span>
        </Button>
      </div>
    </PageHeader>
    <div className="page-body board-body stack">
      {feedback && <p className="reload-status" role="status">{feedback}</p>}
      <section aria-labelledby="board-attention" className="stack board-approvals">
        <h2 id="board-attention" className="section-title"><ShieldCheck size={18} />权限审批 {attentionLoaded && <span className={`count ${pending.length ? 'has-count' : ''}`}>{pending.length}</span>}</h2>
        <Problem message={errors.attention} retry={() => reloadResource('attention')} />
        {attentionLoaded ? <AttentionList items={pending} actions={actions} /> : !errors.attention && <Blank>正在读取权限审批项…</Blank>}
      </section>
      <section className="stack">
        <h2 className="section-title"><LayoutGrid size={18} />项目组状态</h2>
        <Problem message={errors.board || errors.teams} retry={() => { reloadResource('board'); void refreshTeams() }} />
        {drafts === null && <p role="alert">草稿数读取失败</p>}
        <div className="team-grid">
          {teams.map(team => {
            const active = running.filter(value => value.task.team === team.name)
            const { list: tasks } = projectTasks(
              [...active.map(tree => tree.task), ...queued.filter(task => task.team === team.name)],
              recent.filter(task => task.team === team.name),
            )
            const count = pending.filter(item => item.team === team.name).length
            const draftCount = drafts?.[team.name]
            return <section className="card team-card" key={team.name}>
              <div className="team-card-head row wrap">
                <div className="row wrap min-zero">
                  <span className="team-icon"><Users size={18} /></span>
                  <h3>{team.name}</h3>
                  <Status state={team.ok ? 'ok' : 'error'} />
                  {count > 0 && <span className="badge danger"><ShieldAlert size={14} />{count} 权限审批</span>}
                </div>
                <div className="row">
                  {team.ok && (draftCount
                    ? <Button variant="ghost" className="draft-link" onClick={() => memory(team.name, 'inbox')}><Inbox size={15} />待审草稿 {draftCount}</Button>
                    : <Button variant="ghost" onClick={() => memory(team.name)}><BookOpen size={15} />记忆</Button>)}
                  {!team.ok && <Button onClick={() => actions.editConfig(team.name)}>修复配置</Button>}
                  <Button variant="ghost" onClick={() => teamPage(team.name)}>项目组面板 <ChevronRight size={15} /></Button>
                </div>
              </div>
              {!team.ok && <div className="project-error"><Problem message={team.errors.join('、')}/></div>}
              <div className="team-metrics row wrap">
                <span><b>{active.length}</b> 运行任务</span>
                <span><b>{new Set(active.flatMap(t => t.assignments.filter(a => a.session && !a.ended_at).map(a => a.member))).size}</b> 名成员执行中</span>
                <span><b>{team.members.length}</b> 名成员</span>
                {tasks.length > 0 && <span className="mono" title={referenceRates}>{referenceLabel(referenceSum(tasks))}</span>}
              </div>
              <div className="team-tasks">
                {tasks.slice(0, 5).map(task => <TaskRow key={task.id} task={task} tree={active.find(tree => tree.task.id === task.id)}
                  open={() => taskPage(task.id)} openAgent={session => taskPage(task.id, session)} />)}
                {!tasks.length && team.ok && <div className="row spread team-start">
                  <span>暂无任务</span>
                  <Button variant="ghost" disabled={!ready} onClick={() => create(team.name)}><Plus size={15} />新建任务</Button>
                </div>}
              </div>
            </section>
          })}
        </div>
        {!teams.length && <Blank>{board ? <span>在服务器运行 <code>banzi config</code> 新建项目组，保存后点击「重读配置」。</span> : '正在读取看板…'}</Blank>}
      </section>
    </div>
  </>
}

const projectTabs = [
  ['members', '任务与成员', Users], ['workspace', '工作区', FolderCode], ['roles', '角色管理', Bot],
] as const

export function TeamPage({ memory, team, nav, back, actions, taskPage, create, location, choose, changes, editConfig, rules }: {
  location: ProjectLocation; choose: (next: ProjectLocation, replace?: boolean) => void
  changes: (task: string) => void; rules: () => void
  memory: (team: string, tab?: string) => void
  team: Team; nav: React.ReactNode; back: () => void; actions: AttentionActions
  taskPage: (task: string, session?: string) => void; create: () => void; editConfig: () => void
}) {
  const drafts = useDraftCounts()
  const [history, setHistory] = useState<Task[]>([])
  const [before, setBefore] = useState<string>()
  const loadedOlder = useRef(false)
  const [error, setError] = useState<string>()
  const [busy, setBusy] = useState(false)
  const [allTasks, setAllTasks] = useState(false)
  const tab = location.project ?? 'members'
  const [workspace, remember] = useState<ProjectLocation>()
  useEffect(() => {
    if (tab === 'workspace') remember(location)
  }, [tab, location])
  function show(next: ProjectTab) {
    if (next !== tab) choose(next === 'workspace' && workspace ? workspace : { project: next })
  }
  const board = useData(s => s.board)
  const ready = useData(s => s.connection.phase === 'ready')
  const running = board?.running.filter(tree => tree.task.team === team.name) ?? []
  const queued = board?.queued.filter(task => task.team === team.name) ?? []
  const visibleAttention = useData(s => s.visibleAttention)
  const items = useMemo(() => visibleAttention.filter(item => pendingPermission(item) && item.team === team.name), [visibleAttention, team.name])
  const [firstPage, setFirstPage] = useState<Task[]>([])
  useEffect(() => {
    if (!ready) return
    let mounted = true
    void rpc<Task[]>('tasks/list', { team: team.name, all: true, limit: 30 }).then(result => {
      if (!mounted) return
      setFirstPage(result)
      if (!loadedOlder.current) setBefore(result.length === 30 ? result.at(-1)?.id : undefined)
      setError(undefined)
    }, error => { if (mounted) setError(explain(error)) })
    return () => { mounted = false }
  }, [team.name, ready, board?.cursor])

  const { list, previewCount } = projectTasks([...running.map(item => item.task), ...queued], [...firstPage, ...history])
  const visibleTasks = allTasks ? list : list.slice(0, previewCount)
  const memberCount = team.members.length + Number(!!team.superagent)
  const sessions = new Map<string, { task: Task; session: string }[]>()
  for (const { task, assignments } of running) {
    for (const { member, session, ended_at } of assignments) {
      if (!session || ended_at) continue
      const active = sessions.get(member) ?? []
      active.push({ task, session })
      sessions.set(member, active)
    }
  }

  async function moreTasks() {
    if (!before || busy) return
    setBusy(true)
    try {
      const page = await rpc<Task[]>('tasks/list', { team: team.name, all: true, limit: 30, before })
      loadedOlder.current = true
      setHistory(previous => [...previous, ...page])
      if (page.length) setAllTasks(true)
      setBefore(page.length === 30 ? page.at(-1)?.id : undefined)
      setError(undefined)
    } catch (error) { setError(explain(error)) } finally { setBusy(false) }
  }

  return <>
    <PageHeader className="team-header">
      <div className="row wrap min-zero">{nav}<Button className="desktop-back" variant="ghost" onClick={back}><ArrowLeft size={16} />总览</Button>
        <h1>{team.name}</h1><Status state={team.ok ? 'ok' : 'error'} /></div>
      <div className="row wrap team-secondary">
        <div className="row project-memory">
          <Button onClick={() => memory(team.name)}><BookOpen size={15} />记忆工作台</Button>
          {!!drafts?.[team.name] && <Button className="draft-count" aria-label={'待审 ' + drafts[team.name]}
            onClick={() => memory(team.name, 'inbox')}>{drafts[team.name]}</Button>}
        </div>
        <Button onClick={editConfig}><Settings size={16} />{team.ok ? '项目设置' : '修复配置'}</Button>
        <Button disabled={!ready || !team.ok} variant="primary" onClick={create}><Plus size={15} />新建任务</Button>
      </div>
    </PageHeader>
    <div className="team-tabs">
      <div role="tablist" className="tabs-list" aria-label="项目组视图">
        {projectTabs.map(([key, title, Icon], index) => <button type="button" key={key} role="tab"
          id={key + '-tab'} aria-controls={key + '-panel'} tabIndex={tab === key ? 0 : -1}
          data-state={tab === key ? 'active' : 'inactive'} aria-selected={tab === key}
          onClick={() => show(key)} onKeyDown={event => {
            const count = projectTabs.length
            const i = { ArrowRight: (index + 1) % count, ArrowLeft: (index + count - 1) % count, Home: 0, End: count - 1 }[event.key]
            if (i === undefined) return
            event.preventDefault()
            const next = projectTabs[i][0]
            show(next)
            document.getElementById(next + '-tab')?.focus()
          }}><Icon size={16} />{title}</button>)}
      </div>
    </div>
    {!team.ok && tab !== 'workspace' && <div className="project-error"><Problem message={team.errors.join('、') || '项目配置异常，请先修复配置。'}/></div>}
    <div className="page-body stack team-panel" role="tabpanel" id="members-panel" aria-labelledby="members-tab" hidden={tab !== 'members'}>
      {!!items.length && <section className="stack"><h2 className="section-title">权限审批 <span className="count">{items.length}</span></h2>
        <AttentionList items={items} actions={actions} /></section>}
      <AttentionList empty={false} items={visibleAttention.filter(i => i.team === team.name && i.kind === 'breaker_opened' && !i.resolution)} actions={actions}/>
      <section className="stack" aria-labelledby="project-tasks">
        <div className="row spread wrap">
          <h2 id="project-tasks" className="section-title"><ListTodo size={17} />任务</h2>
          <div className="row wrap team-stats small muted">
            <span>运行任务 {running.length}</span><span>排队 {queued.length}</span>
            <span>已加载任务 · {referenceLabel(referenceSum(list))}</span>
          </div>
        </div>
        <Problem message={error} />
        {list.length ? <div className="card task-list">
          {visibleTasks.map(task => <TaskRow key={task.id} task={task} tree={running.find(tree => tree.task.id === task.id)}
            open={() => taskPage(task.id)} openAgent={session => taskPage(task.id, session)} />)}
          {(list.length > previewCount || before) && <div className="row wrap task-list-more">
            {list.length > previewCount && <Button variant="ghost" aria-expanded={allTasks} onClick={() => setAllTasks(!allTasks)}>
              {allTasks ? '收起历史任务' : `展开其余 ${list.length - previewCount} 个任务`}
            </Button>}
            {before && visibleTasks.length === list.length && <Button variant="ghost" onClick={() => void moreTasks()} disabled={!ready || busy}>
              {busy ? '加载中' : '加载更早的任务'}
            </Button>}
          </div>}
        </div> : !error && <Blank>此项目组尚无任务。</Blank>}
      </section>
      <section className="stack" aria-labelledby="project-members">
        <div className="row spread wrap">
          <h2 id="project-members" className="section-title"><Users size={17} />成员 <span className="count">{memberCount}</span></h2>
          <span className="muted small">执行成员 {sessions.size}</span>
        </div>
        {memberCount > 0 ? <ul className="card team-agents">
          {[...(team.superagent ? [team.superagent] : []), ...team.members].map(member => {
            const lead = !('description' in member)
            const active = lead ? running.flatMap(({ task }) => task.superagent_session ? [{ task, session: task.superagent_session }] : [])
              : sessions.get(member.id)
            return <li key={member.id}>
              {lead ? <Crown size={16} aria-hidden /> : <Bot size={16} aria-hidden />}
              <div className="row wrap">
                <strong>{lead ? '带队人' : member.display_name || member.id}</strong>
                {!lead && member.display_name && <code className="small muted">{member.id}</code>}
                <span className="muted small">{member.engine} · {member.model || '引擎默认'}</span>
                <Button variant="ghost" aria-label={member.id + ' 角色设置'} className="right"
                  onClick={() => choose({ project: 'roles', detail: member.id })}><Settings size={14}/>角色设置</Button>
              </div>
              {!lead && member.description && <p>{member.description}</p>}
              {active?.map(({task, session}) => <Button key={session} variant="ghost" onClick={() => taskPage(task.id, session)}>
                <Activity size={14} />{task.title}<ChevronRight size={14} />
              </Button>)}
            </li>
          })}
        </ul> : <Blank>尚未配置成员</Blank>}
      </section>
    </div>
    <section className="project-workspace" role="tabpanel" id="workspace-panel" aria-labelledby="workspace-tab" hidden={tab !== 'workspace'}>
      {/* 项目损坏或修复后丢弃旧路径、分页和提交预览。 */}
      {(tab === 'workspace' || workspace) && <ProjectWorkspace key={team.ok ? 'ready' : 'broken'} team={team} active={tab === 'workspace'}
        location={tab === 'workspace' ? location : workspace!} choose={choose}
        taskPage={(task, diff) => diff ? changes(task) : taskPage(task)} repair={editConfig} rules={rules} />}
    </section>
  </>
}
