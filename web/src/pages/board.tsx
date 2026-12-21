import { BatchCommit } from '../components/changes'
import { ReloadConfig, PromptFiles, SkillPicker } from '../components/team-settings'
import { BookOpen, Settings, Activity, ArrowLeft, ChevronRight, FolderCode, LayoutGrid, Radio, Wrench } from 'lucide-react'
import { useEffect, useMemo, useRef, useState } from 'react'
import { AttentionList } from '../components/attention'
import type { AttentionActions } from '../components/attention'
import { IconButton, Blank, Button, dollars, elapsed, explain, Picker, Problem, Status } from '../components/ui'
import type { EngineHealth, Task, TaskTree, Team } from '../protocol/types'
import { refreshTeams, reloadResource, rpc, useData } from '../store'
import { WorkspaceFiles } from '../components/files'
import { FormAdd } from './forms'

export function Pulse({ tree, open }: { tree: TaskTree; open: (session: string) => void }) {
  const { task, assignments } = tree
  const members = [
    ...(task.superagent_session && !task.ended_at ? [{ id: 'superagent', session: task.superagent_session,
      name: 'SA', activity: task.driver === 'me' ? 'superagent · 仅响应我的对话' : 'superagent · 自动派发', state: 'online' }] : []),
    ...assignments.filter(item => !item.ended_at || !assignments.some(next => next.id !== item.id && next.session && next.session === item.session && next.created_at >= item.created_at))
      .map(item => ({ id: item.id, session: item.session, name: item.member,
        activity: item.wait_reason ?? item.activity ?? item.brief,
        state: tree.attention.some(att => att.kind === 'permission' && att.assignment === item.id) ? 'permission' : item.state })),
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
  const [counts, setCounts] = useState<Record<string, number>>({})
  useEffect(() => {
    let stale = false
    if (ready) void rpc<{ team: string }[]>('memory/proposals', {}).then(rows => {
      const next: Record<string, number> = Object.create(null)
      for (const { team } of rows) next[team] = (next[team] || 0) + 1
      if (!stale) setCounts(next)
    }).catch(() => { if (!stale) setCounts({}) })
    return () => { stale = true }
  }, [ready, cursor])
  return counts
}

export function BoardPage({ memory, actions, teamPage, taskPage, create, nav }: {
  memory: (team: string, tab?: string) => void
  actions: AttentionActions; teamPage: (team: string) => void
  taskPage: (task: string, session?: string) => void; create: () => void; nav: React.ReactNode
}) {
  const drafts = useDraftCounts()
  const board = useData(s => s.board)
  const teams = useData(s => s.teams)
  const items = useData(s => s.visibleAttention)
  const attentionLoaded = useData(s => s.attentionLoaded)
  const pending = items.filter(item => !item.resolution)
  const errors = useData(s => s.errors)
  const ready = useData(s => s.connection.phase === 'ready')
  const running = board?.running ?? []
  const queued = board?.queued ?? []
  const recent = board?.recent ?? []
  return <>
    <header className="page-header">
      <div className="row wrap min-zero">{nav}<h1>总览</h1>
        {board && <div className="row wrap"><span className="badge brand mono"><Activity size={14} /> 运行实例 {board.agents_running}</span>
          <span className="badge muted mono">排队 {queued.length}</span></div>}
      </div>
      <div className="row wrap"><ReloadConfig /><Button variant="primary" onClick={create} disabled={!ready || !teams.some(team => team.ok)}>＋ 新建任务</Button></div>
    </header>
    <div className="page-body board-body stack">
      <section aria-labelledby="board-attention" className="stack">
        <h2 id="board-attention" className="section-title">待处理 {attentionLoaded && <span className={`count ${pending.length ? 'has-count' : ''}`}>{pending.length}</span>}</h2>
        <Problem message={errors.attention} retry={() => reloadResource('attention')} />
        {attentionLoaded ? <AttentionList items={items} actions={actions} /> : !errors.attention && <Blank>正在读取待处理项…</Blank>}
      </section>
      <section className="stack">
        <h2 className="section-title"><LayoutGrid size={17} /> 项目组状态</h2>
        <Problem message={errors.board || errors.teams} retry={() => { reloadResource('board'); void refreshTeams() }} />
        <div className="team-grid">
          {teams.map(team => {
            const active = running.filter(value => value.task.team === team.name)
            const tasks = [...active.map(tree => tree.task), ...queued.filter(task => task.team === team.name), ...recent.filter(task => task.team === team.name)]
              .filter((task, index, list) => list.findIndex(other => other.id === task.id) === index)
            const count = pending.filter(item => item.team === team.name).length
            return <section className="card padded stack team-card" key={team.name}>
              <div className="row spread wrap">
                <div className="row wrap min-zero"><h3 className="mono">{team.name}</h3>{count > 0
                  ? <span className="badge warning">⚠ {count} 待处理</span> : <Status state={team.ok ? 'ok' : 'error'} />}</div>
                <Button variant="ghost" onClick={() => teamPage(team.name)}>项目组面板 <ChevronRight size={15} /></Button>
              </div>
              <div className="row wrap">
                <span className="badge muted mono">{active.length} 运行任务</span>
                <span className="badge muted mono">{new Set(active.flatMap(t => t.assignments.filter(a => a.session && !a.ended_at).map(a => a.member))).size} 名成员执行中</span>
                <span className="badge muted mono">{team.members.length} 名成员</span>
                {tasks.length > 0 && <span className="badge muted mono" title="当前任务列表的费用小计">{dollars(tasks.reduce((sum, task) => sum + task.cost_usd, 0))}</span>}
              </div>
              {!!drafts[team.name] && <Button onClick={() => memory(team.name, 'inbox')}>查看草稿 · 待审 {drafts[team.name]}</Button>}
              <div className="team-tasks">
                {tasks.slice(0, 5).map(task => <TaskRow key={task.id} task={task} tree={active.find(tree => tree.task.id === task.id)}
                  open={() => taskPage(task.id)} openAgent={session => taskPage(task.id, session)} />)}
                {!tasks.length && <p className="muted">此项目组暂无任务。</p>}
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
  const settings = useRef<HTMLElement>(null)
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
  const [syncResult, setSyncResult] = useState('')
  async function syncSkills() {
    setSyncing(true)
    setSyncResult('')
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
      }).join('。'))
    } catch (error) { setSyncResult(explain(error)) }
    finally { setSyncing(false) }
  }
  const board = useData(s => s.board)
  const ready = useData(s => s.connection.phase === 'ready')
  const running = board?.running.filter(tree => tree.task.team === team.name) ?? []
  const queued = board?.queued.filter(task => task.team === team.name) ?? []
  const visibleAttention = useData(s => s.visibleAttention)
  const items = useMemo(() => visibleAttention.filter(item => item.team === team.name), [visibleAttention, team.name])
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

  const list = [...running.map(item => item.task), ...queued, ...firstPage, ...history]
    .filter((task, index, all) => index === all.findIndex(item => item.id === task.id))
  async function moreTasks() {
    if (!before || busy) return
    setBusy(true)
    try {
      const page = await rpc<Task[]>('tasks/list', { team: team.name, all: true, limit: 30, before })
      loadedOlder.current = true
      setHistory(previous => [...previous, ...page])
      setBefore(page.length === 30 ? page.at(-1)?.id : undefined)
    } catch (error) { setError(explain(error)) } finally { setBusy(false) }
  }

  return <>
    <header className="page-header">
      <div className="row wrap min-zero">{nav}<Button className="desktop-back" variant="ghost" onClick={back}><ArrowLeft size={16} />总览</Button>
        <h1 className="mono">{team.name}</h1><Status state={team.ok ? 'ok' : 'error'} /></div>
      <div className="row memory-shortcuts">
        <Button onClick={() => memory(team.name)}><BookOpen size={15} />记忆工作台</Button>
        {!!drafts[team.name] && <Button onClick={() => memory(team.name, 'inbox')}>待审 {drafts[team.name]}</Button>}
        <IconButton label="设置记忆挂载范围" onClick={() => memory(team.name, 'manage')}><Settings size={16} /></IconButton>
      </div>
      <div className="row wrap">
        <Button onClick={() => { settings.current?.focus(); settings.current?.scrollIntoView({ block: 'start' }) }}>
          <Wrench size={16} />项目组配置
        </Button>
        <Button onClick={editConfig}><Settings size={16} />编辑文件配置</Button>
        <Button onClick={files}><FolderCode size={16} /><span>工作区文件</span></Button>
        {team.ok && ready && <FormAdd onClick={create} label="新建任务" />}</div>
    </header>
    <div className="page-body stack">
      <div className="metrics-grid">
        <div className="card metric"><span>运行任务</span><strong>{running.length}</strong></div>
        <div className="card metric"><span>排队</span><strong>{queued.length}</strong></div>
        <div className="card metric"><span>执行成员</span><strong>{running.flatMap(item => item.assignments).filter(item => item.session && !item.ended_at).length}</strong></div>
        <div className="card metric"><span>已加载任务费用</span><strong>{dollars(list.reduce((sum, task) => sum + task.cost_usd, 0))}</strong></div>
      </div>
      <section className="stack"><h2 className="section-title">待处理 <span className="count">{items.filter(item => !item.resolution).length}</span></h2>
        <AttentionList items={items} actions={actions} /></section>
      <div className="team-work">
      <section className="stack">
        <h2 className="section-title">任务</h2><Problem message={error} />
        {list.length ? <div className="card task-list">{list.map(task => <TaskRow key={task.id} task={task} tree={running.find(tree => tree.task.id === task.id)}
          open={() => taskPage(task.id)} openAgent={session => taskPage(task.id, session)} />)}</div> : <Blank>此项目组尚无任务。</Blank>}
        {before && <Button onClick={() => void moreTasks()} disabled={!ready || busy}>加载更早的任务</Button>}
      </section>
      <section className="stack">
        <h2 className="section-title">Agent <span className="count">{team.members.length + Number(!!team.superagent)}</span></h2>
        <div className="card team-agents">
          {team.superagent && <div className="row spread"><strong>superagent</strong><code>{team.superagent}</code></div>}
          {team.members.map(m => {
            const active = running.flatMap(t => t.assignments.filter(a => a.member === m.id && a.session && !a.ended_at).map(a => ({ task: t.task, session: a.session })))
            return <div className="stack" key={m.id}>
              <div className="row spread"><strong className="mono">{m.id}</strong><small className="muted">{m.role === 'memory_curator' ? '记忆管理员' : m.agent}</small></div>
              {active.map(a => <Button variant="ghost" key={a.session} onClick={() => taskPage(a.task.id, a.session!)}><Activity size={14} /><span className="ellipsis">{a.task.title}</span></Button>)}
            </div>
          })}
          {!team.members.length && !team.superagent && <Blank>尚未配置成员</Blank>}
        </div>
      </section>
      </div>
      <section className="stack" tabIndex={-1} ref={settings} aria-label="项目组配置">
        <div className="row spread wrap">
          <h2 className="section-title"><Wrench size={17} />项目组配置</h2>
          {team.ok && <Button disabled={!ready} onClick={() => setMetaCommit(true)}>提交项目资料</Button>}
          {metaCommit && <BatchCommit key={team.name} team={team.name} close={() => setMetaCommit(false)} />}
          <ReloadConfig onReload={() => {
            setRevision(value => value + 1)
            setHealth(undefined)
            setCheckError(undefined)
            setSyncResult('')
          }} />
          <div className="row wrap">
            <Button disabled={!ready || syncing || !team.ok} onClick={syncSkills}>{syncing ? '正在同步…' : '同步技能'}</Button>
            <Button disabled={!ready || checking} onClick={checkConfig}>{checking ? '正在检查…' : '检查配置与引擎'}</Button>
          </div>
        </div>
        <p className="muted">在服务器运行 <code>banzi config</code> 编辑仓库、成员和权限。保存后重载配置，变更技能还需同步。忙碌成员会跳过。</p>
        {team.errors.map((error, index) => <Problem key={index} message={error} />)}
        <Problem message={checkError} />
        {health && <section className="card padded stack" aria-label="引擎检查结果">
          <h3>服务已加载的引擎</h3>
          {!Object.keys(health).length && <span className="muted">当前没有已登记的引擎。</span>}
          {Object.entries(health).map(([name, result]) => <div key={name} className="row wrap">
            <span className={`badge ${result.ok ? 'success' : 'danger'}`}>{result.ok ? '通过' : '异常'}</span>
            <code>{name}</code><small className="muted">{result.version}</small>
            {result.problems.map((issue, i) => <span className="text-danger" key={i}>{issue}</span>)}
          </div>)}
        </section>}
        {syncResult && <p role="status">{syncResult}</p>}
        {team.ok && <>
          <SkillPicker key={'SkillPicker-' + team.name} team={team} ready={ready} revision={revision} />
          <PromptFiles key={'PromptFiles-' + team.name} team={team} ready={ready} revision={revision} />
        </>}
        {team.ok && <div className="card padded stack">
          <div className="config-grid">
            {team.repo && <div className="stack"><h3>受管仓库</h3><code>{team.repo.url}</code>
              <span>业务分支 <code>{team.repo.branch}</code></span><span>资料分支 <code>{team.repo.meta_branch}</code></span>
              {team.repo.setup_hook && <pre className="payload">{team.repo.setup_hook}</pre>}</div>}
            <div className="stack"><h3>外部目录</h3>{team.roots.map(root => <div key={root.name} className="config-entry">
              <span className="row"><FolderCode size={15} /><strong>{root.name}</strong></span><code>{root.path}</code>

            </div>)}{!team.roots.length && <span className="muted">暂无登记路径。</span>}</div>
            <div className="stack"><h3>Agents</h3>
              {team.superagent && <div className="config-entry"><span className="row"><Radio size={15} /><strong>superagent</strong></span><code>{team.superagent}</code></div>}
              {team.members.map(member => <div key={member.id} className="config-entry"><strong>{member.id}</strong>
                {member.description && <span>{member.description}</span>}
                <div className="row wrap"><code>{member.agent}</code><span className="badge muted">{member.role === 'memory_curator' ? '记忆管理员' : '独立 Git 工作树'}</span>
                <small className="muted">引擎 <code>{member.engine}</code></small>
                {Object.entries(member.add_dirs).map(([name, access]) =>
                  <span key={name} className="badge muted">{name} · {access === 'write' ? '读写' : '只读'}</span>)}
                {!!member.tools.length && <small className="muted">命令工具 {member.tools.join('、')}</small>}
                {!member.role && <small className="muted">{member.allow_delegate ? "可投递任务" : "仅接单上报"}</small>}</div>
              </div>)}
            </div>
          </div>
        </div>}
      </section>
    </div>
  </>
}

export function FilesPage({ teams, current, choose, nav, openFile }: {
  teams: Team[]; current?: string; choose: (team: string) => void; nav: React.ReactNode; openFile: (path: string) => void
}) {
  const team = teams.find(item => item.name === current) ?? teams[0]
  return <>
    <header className="page-header"><div className="row wrap">{nav}<h1>工作区文件</h1></div>
      {team && <Picker label="选择项目组" value={team.name} options={teams.map(item => ({ value: item.name, label: item.name }))} change={choose} />}
    </header>
    <div className="page-body">{team ? <WorkspaceFiles key={team.name} roots={team.roots} openFile={openFile} /> : <Blank>尚无可用 Team。</Blank>}</div>
  </>
}
