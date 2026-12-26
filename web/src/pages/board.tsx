import { CommitDialog } from '../components/changes'
import { ReloadConfig, PromptFiles, SkillPicker, SkillProposals } from '../components/team-settings'
import {
  Activity, ArrowLeft, BookOpen, Bot, ChevronRight, FolderCode, GitBranch, LayoutGrid,
  Crown, Inbox, ListTodo, Plus, Puzzle, Settings, ShieldCheck, ShieldAlert, Users, Wrench,
} from 'lucide-react'
import { useEffect, useMemo, useRef, useState } from 'react'
import { AttentionList } from '../components/attention'
import type { AttentionActions } from '../components/attention'
import { Blank, Button, dollars, elapsed, explain, Modal, PageHeader, TeamPicker, Problem, Status } from '../components/ui'
import type { EngineHealth, Session, Task, TaskTree, Team } from '../protocol/types'
import { pendingPermission, openResource, refreshTeams, reloadResource, rpc, useData } from '../store'
import { WorkspaceFiles } from '../components/files'
import { projectTasks } from '../protocol/task-desk'
import { resolveFile, teamRoots } from '../protocol/workspace'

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
        <code className="muted small">{elapsed(task.created_at, task.ended_at)} · {dollars(task.cost_usd)}</code><ChevronRight size={15} /></div>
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
                  <Button variant="ghost" onClick={() => teamPage(team.name)}>项目组面板 <ChevronRight size={15} /></Button>
                </div>
              </div>
              <div className="team-metrics row wrap">
                <span><b>{active.length}</b> 运行任务</span>
                <span><b>{new Set(active.flatMap(t => t.assignments.filter(a => a.session && !a.ended_at).map(a => a.member))).size}</b> 名成员执行中</span>
                <span><b>{team.members.length}</b> 名成员</span>
                {tasks.length > 0 && <span className="mono" title="当前任务列表的费用小计">{dollars(tasks.reduce((sum, task) => sum + task.cost_usd, 0))}</span>}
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
        {!teams.length && <Blank>{board ? <span>在服务器运行 <code>banzi config</code> 新建项目组，保存后点击「重载配置」。</span> : '正在读取看板…'}</Blank>}
      </section>
    </div>
  </>
}

export function TeamPage({ memory, team, nav, back, actions, taskPage, create, files, editConfig }: {
  memory: (team: string, tab?: string) => void
  team: Team; nav: React.ReactNode; back: () => void; actions: AttentionActions
  taskPage: (task: string, session?: string) => void; create: () => void; files: () => void; editConfig: () => void
}) {
  const drafts = useDraftCounts()
  const [history, setHistory] = useState<Task[]>([])
  const [before, setBefore] = useState<string>()
  const loadedOlder = useRef(false)
  const [error, setError] = useState<string>()
  const [busy, setBusy] = useState(false)
  const [allTasks, setAllTasks] = useState(false)
  const [moreOpen, showMore] = useState(false)
  const [operations, setOperations] = useState(false)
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
      <div className="row team-secondary">
        <Button onClick={() => memory(team.name)}><BookOpen size={15} />记忆工作台</Button>
        {!!drafts?.[team.name] && <Button onClick={() => memory(team.name, 'inbox')}>待审 {drafts[team.name]}</Button>}
        <Button onClick={editConfig}><Settings size={16} />编辑配置</Button>
        <Button onClick={files}><FolderCode size={16} /><span>工作区文件</span></Button>
      </div>
      <div className="row">
        {team.ok && <Button disabled={!ready} variant="primary" onClick={create}><Plus size={15} />新建任务</Button>}
        <Button className="team-more" onClick={() => showMore(true)}>更多</Button>
        {moreOpen && <Modal close={() => showMore(false)} title="项目组操作"><div className="stack">
          <Button onClick={() => memory(team.name)}>记忆工作台</Button>
          {!!drafts?.[team.name] && <Button onClick={() => memory(team.name,'inbox')}>待审草稿 {drafts[team.name]}</Button>}
          <Button onClick={files}>工作区文件</Button><Button onClick={editConfig}>编辑配置</Button>
        </div></Modal>}
      </div>
    </PageHeader>
    <div className="team-tabs">
      <div role="tablist" className="tabs-list" aria-label="项目组视图" onKeyDown={e => {
        if (!['ArrowLeft','ArrowRight','Home','End'].includes(e.key)) return
        e.preventDefault()
        const next = e.key === 'Home' ? false : e.key === 'End' ? true : !operations
        setOperations(next)
        document.getElementById(next ? 'ops-tab' : 'members-tab')?.focus()
      }}>
        <button role="tab" id="members-tab" aria-controls="members-panel" tabIndex={operations ? -1 : 0} data-state={!operations ? 'active' : 'inactive'} aria-selected={!operations} onClick={() => setOperations(false)}><Users size={16} />任务与成员</button>
        <button role="tab" id="ops-tab" aria-controls="ops-panel" tabIndex={!operations ? -1 : 0} data-state={operations ? 'active' : 'inactive'} aria-selected={operations} onClick={() => setOperations(true)}><Wrench size={16} />项目运维</button>
      </div>
    </div>
    <div className="page-body stack team-panel" role="tabpanel" id="members-panel" aria-labelledby="members-tab" hidden={operations}>
      {!!items.length && <section className="stack"><h2 className="section-title">权限审批 <span className="count">{items.length}</span></h2>
        <AttentionList items={items} actions={actions} /></section>}
      <AttentionList empty={false} items={visibleAttention.filter(i => i.team === team.name && i.kind === 'breaker_opened' && !i.resolution)} actions={actions}/>
      <section className="stack" aria-labelledby="project-tasks">
        <div className="row spread wrap">
          <h2 id="project-tasks" className="section-title"><ListTodo size={17} />任务</h2>
          <div className="row wrap team-stats small muted">
            <span>运行任务 {running.length}</span><span>排队 {queued.length}</span>
            <span>已加载任务费用 {dollars(list.reduce((sum, task) => sum + task.cost_usd, 0))}</span>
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
          {team.superagent && <li>
            <Crown size={16} aria-hidden />
            <div className="row wrap"><strong className="mono">superagent</strong>
              <span className="badge brand">带队人</span><span className="muted small">Agent · {team.superagent}</span>
            </div>
          </li>}
          {team.members.map(member => {
            const active = sessions.get(member.id)
            return <li key={member.id}>
              <Bot size={16} aria-hidden />
              <div className="row wrap">
                <strong className="mono">{member.id}</strong>
                <span className="row wrap muted small">
                  <span>Agent · {member.agent}</span>
                  <span>引擎 · {member.engine}</span>
                </span>
              </div>
              {member.description && <p>{member.description}</p>}
              {active?.map(({task, session}) => <Button key={session} variant="ghost" onClick={() => taskPage(task.id, session)}>
                <Activity size={14} />{task.title}<ChevronRight size={14} />
              </Button>)}
            </li>
          })}
        </ul> : <Blank>尚未配置成员</Blank>}
      </section>
    </div>
    <div className="page-body stack team-panel" role="tabpanel" id="ops-panel" aria-labelledby="ops-tab" hidden={!operations}>
      <TeamOperations team={team} ready={ready} visible={operations} editConfig={editConfig} />
    </div>
  </>
}

function TeamOperations({ team, ready, visible, editConfig }: {
  team: Team; ready: boolean; visible: boolean; editConfig: () => void
}) {
  const [feedback, setFeedback] = useState('')
  const [revision, setRevision] = useState(0)
  const [health, setHealth] = useState<Record<string, EngineHealth>>()
  const [checking, setChecking] = useState(false)
  const [checkError, setCheckError] = useState<string>()
  async function checkConfig() {
    setChecking(true)
    setHealth(undefined)
    setCheckError(undefined)
    try {
      const data = await rpc<{ engines: Record<string, EngineHealth> }>('teams/check')
      setHealth(data.engines)
      await refreshTeams()
    } catch (error) { setCheckError(explain(error)) }
    finally { setChecking(false) }
  }
  const [metaCommit, setMetaCommit] = useState(false)
  const [syncing, setSyncing] = useState(false)
  const [syncResult, setSyncResult] = useState<string[]>([])
  async function syncSkills() {
    setSyncing(true)
    setSyncResult([])
    try {
      const results = await rpc<{ member: string; status: string; changes?: { added: string[]; updated: string[]; removed: string[] }; error?: string; active?: { task?: string; session: string }[] }[]>('skills/sync', { team: team.name })
      setSyncResult(results.map(item => {
        if (item.status === 'skipped') return item.member + '：有活跃会话，已跳过 ' + item.active?.map(s => s.task ?? s.session).join('、')
        if (item.status === 'failed') return item.member + '：' + item.error
        const changes = item.changes
        const details = changes && [
          changes.added.length && '新增 ' + changes.added.join('、'),
          changes.updated.length && '更新 ' + changes.updated.join('、'),
          changes.removed.length && '移除 ' + changes.removed.join('、'),
        ].filter(Boolean).join('，')
        return item.member + '：已同步' + (details ? '（' + details + '）' : '')
      }))
    } catch (error) { setSyncResult([explain(error)]) }
    finally { setSyncing(false) }
  }

  return <>
    <section className="card ops-section" aria-labelledby="ops-config-title">
      <div className="ops-head row spread wrap">
        <div>
          <h2 id="ops-config-title" className="section-title"><Wrench size={17} />配置与引擎</h2>
          <p>检查服务已加载的引擎。重载配置会应用所有项目组已保存的修改。</p>
        </div>
        <div className="row wrap ops-actions">
          <Button disabled={!ready || checking} onClick={checkConfig}>{checking ? '正在检查…' : '检查配置与引擎'}</Button>
          <ReloadConfig feedback={setFeedback} onReload={() => {
            setRevision(value => value + 1)
            setHealth(undefined)
            setCheckError(undefined)
            setSyncResult([])
          }} />
        </div>
      </div>
      {feedback && <p role="status">{feedback}</p>}
      {team.errors.map((error, index) => <Problem key={index} message={error} />)}
      {!team.ok && <Button onClick={editConfig}>修复项目组配置</Button>}
      <Problem message={checkError} />
      {health && <section className="ops-results stack" aria-label="引擎检查结果">
        <h3>服务已加载的引擎</h3>
        {!Object.keys(health).length && <span className="muted">当前没有已登记的引擎。</span>}
        {Object.entries(health).map(([name, result]) => <div key={name} className="row wrap">
          <span className={`badge ${result.ok ? 'success' : 'danger'}`}>{result.ok ? '通过' : '异常'}</span>
          <code>{name}</code><small className="muted">{result.version}</small>
          {result.problems.map((issue, i) => <span className="text-danger" key={i}>{issue}</span>)}
        </div>)}
      </section>}
    </section>
    {team.ok && <>
      <section className="card ops-section" aria-labelledby="ops-skills-title">
        <div className="ops-head row spread wrap">
          <div>
            <h2 id="ops-skills-title" className="section-title"><Puzzle size={17} />成员技能</h2>
            <p>保存技能选择后，先重载配置，再同步到成员。同步会跳过有活跃会话的成员。</p>
          </div>
          <Button disabled={!ready || syncing} onClick={syncSkills}>{syncing ? '正在同步…' : '同步技能'}</Button>
        </div>
        {!!syncResult.length && <div role="status">{syncResult.map((message, index) => <p key={index}>{message}</p>)}</div>}
        <SkillPicker team={team} ready={ready} revision={revision} />
        <SkillProposals team={team.name} ready={ready && visible} />
      </section>
      <section className="card ops-section" aria-labelledby="ops-meta-title">
        <div className="ops-head row spread wrap">
          <div>
            <h2 id="ops-meta-title" className="section-title"><GitBranch size={17} />项目资料</h2>
            <p>编辑规则、预览提示词。提交时只包含资料分支中选中的文件。</p>
          </div>
          <Button disabled={!ready} onClick={() => setMetaCommit(true)}>提交项目资料</Button>
        </div>
        {metaCommit && <CommitDialog key={team.name} scope={{ team: team.name }} close={() => setMetaCommit(false)} />}
        <PromptFiles team={team} ready={ready} revision={revision} />
      </section>
    </>}
  </>
}

export function FilesPage({ teams, current, choose, nav, openFile, task, root, relative }: {
  task?: string; root?: string; relative?: string
  teams: Team[]; current?: string; choose: (team: string) => void; nav: React.ReactNode; openFile: (path: string) => void
}) {
  const team = current ? teams.find(item => item.name === current) : teams.find(item => item.ok) ?? teams[0]
  const tree = useData(s => task ? s.tasks[task] : undefined)
  const error = useData(s => s.errors['task:' + task])
  useEffect(() => task ? openResource('task:' + task) : undefined, [task])
  const sid = root?.startsWith('direct:') ? root.slice(7) : undefined
  const [direct, setDirect] = useState<Session>()
  const [problem, setProblem] = useState<string>()
  const ready = useData(s => s.connection.phase === 'ready')
  useEffect(() => {
    if (!sid || !ready) return
    let active = true
    setProblem(undefined)
    void rpc<Session>('sessions/get',{session:sid}).then(session => {
      if (active) setDirect(session)
    }, e => { if (active) setProblem(explain(e)) })
    return () => { active = false }
  },[sid,ready])
  const roots = teamRoots(team, tree, sid && direct?.id === sid ? direct : undefined)
  const target = root && resolveFile(roots, root, relative ?? '')
  const invalid = task && tree && tree.task.team !== current || root && !target
  return <>
    <PageHeader className="files-header">
      <div className="row">{nav}<h1>工作区文件</h1>
      {team && <TeamPicker label="选择项目组" value={team.name} options={teams.map(item => ({ value: item.name, label: item.name }))} change={choose} />}
      </div>
    </PageHeader>
    <div className="page-body files-page">{(task && !tree || sid && direct?.id !== sid) ? <Blank>{problem || error || '正在读取工作目录…'}</Blank>
      : invalid ? <Blank>任务或根目录已失效，无法定位此文件。</Blank>
      : team ? <WorkspaceFiles key={JSON.stringify([team.name, task, root, relative])} roots={roots} initial={target || undefined} openFile={openFile} /> : <Blank>尚无可用项目组。</Blank>}</div>
  </>
}
