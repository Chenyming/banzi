import { ProjectRules } from './components/team-settings'
import { themes, useTheme, type Theme } from './theme'
import { useGuardedHistory } from './history'
import { BookOpen, Bell, ChevronDown, ChevronRight, CircleAlert, Command, LayoutGrid, Menu, MessageSquare, PanelLeftClose, PanelLeftOpen, Plus, Search, Settings, X } from 'lucide-react'
import { Activity, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { Toaster, toast } from 'sonner'
import { AttentionList } from './components/attention'
import type { AttentionActions } from './components/attention'
import { fileLink, locateFile, teamRoots, type ProjectLocation } from './protocol/workspace'
import type { TaskTree, Session } from './protocol/types'
import type { Handoff } from './memory/model'
import { MemoryNavigation } from './memory/hooks'
import { MemoryPage } from './pages/memory'
import { SessionPanel } from './components/session'
import { Blank, Button, IconButton, Modal, HeaderActions, PageHeader, Picker, Problem, Status } from './components/ui'
import type { Task } from './protocol/types'
import { pendingPermission, loadDirect, retry, rpc, signOut, useData } from './store'
import { RoleNavigation, SessionDialogs } from './components/role-instances'
import { BoardPage, TeamPage } from './pages/board'
import { CreateSession, CreateTask } from './pages/forms'
import { Brand, Login } from './pages/login'
import { TaskPage, taskTabs } from './pages/task'
import type { TaskTab } from './pages/task'
import { globalPages } from './config/model'
import ConfigApp from './config/App'
import type { ConfigTransport, ReloadOutcome } from './config/App'

type Page = 'board' | 'team' | 'task' | 'direct' | 'memory' | 'config' | 'nav'
interface Route extends ProjectLocation { page: Page; rules?: string; memory?: Handoff; id?: string; tab?: TaskTab; detail?: string; root?: string; task?: string }

function readRoute(): Route {
  try {
    const [page, id, tab, detail, task, root, relative] = location.hash.slice(1).split('/').filter(Boolean).map(decodeURIComponent)
    if (page === 'task' && id) return { page, id, tab: tab === 'files' ? 'agents' : taskTabs.find(([key]) => key === tab)?.[0] ?? 'summary', detail }
    if (page === 'files' && id && detail) return {
      page: 'team', project: 'workspace', view: 'files', id, task: tab === '-' ? undefined : tab, root: detail, detail: task,
    }
    if (page === 'team' && id) {
      if (tab === 'rules') return { page, id, project: 'workspace', view: 'trees', rules: id }
      if (tab === 'workspace') return { page, id, project: tab, view: detail === 'files' ? 'files' : 'trees',
        task: task === '-' ? undefined : task, root: root === '-' ? undefined : root, detail: relative }
      if (tab === 'roles') return { page, id, project: tab, detail }
      return { page, id }
    }
    if (page === 'memory') return { page, id, detail: tab }
    if (page === 'config') return { page, id, detail: tab }
    if (page === 'direct' || page === 'nav') return { page, id }
  } catch { /* 无效的页面路径回到总览。 */ }
  return { page: 'board' }
}

function routeHref({ page, id, tab, detail, task, root, project, view, rules }: Route) {
  if (rules) return '#/team/' + encodeURIComponent(rules) + '/rules'
  if (page === 'team' && id && project === 'workspace' && view === 'files') return fileLink(id, { task, root, detail })
  if (page === 'team' && id && project && project !== 'members')
    return '#/team/' + [id, project, project === 'roles' ? detail : undefined].filter(Boolean).map(part => encodeURIComponent(part!)).join('/')
  return '#/' + [page === 'board' ? '' : page, id, tab, detail].filter(Boolean).map(value => encodeURIComponent(value!)).join('/')
}

function useRoute() {
  const [route, setRoute] = useState(readRoute)
  const accept = useCallback((next:Route) => {
    if (next.page === 'nav') return true
    const id = next.page === 'config' || next.page === 'team' ? next.rules ?? next.id ?? '@global' : undefined
    return window.dispatchEvent(new CustomEvent('banzi:leave-config', { cancelable: true, detail: id }))
  }, [])
  const writeHistory = useGuardedHistory(true, () => {
    const next = readRoute()
    if (routeHref(next) === routeHref(route)) return true
    if (!accept(next)) return false
    setRoute(next)
    return true
  })
  const navigate = useCallback((next: Route, replace = false) => {
    if (!accept(next)) return false
    const hash = routeHref(next)
    if (location.hash !== hash) writeHistory(hash, replace)
    setRoute(next)
    return true
  }, [accept, writeHistory])
  return [route, navigate] as const
}

function Sidebar({ route, go, newSession, settings, theme, setTheme, collapsed, toggle }: {
  route: Route; go: (route: Route) => void; newSession: () => void; settings: () => void
  theme: Theme; setTheme: (theme: Theme) => void; collapsed: boolean; toggle: () => void
}) {
  const board = useData(s => s.board)
  const status = useData(s => s.connection)
  const teams = useData(s => s.teams)
  const currentTask = useData(s => route.id ? s.tasks[route.id]?.task : undefined)
  const directs = useData(s => s.direct)
  const more = useData(s => s.moreDirect)
  const ready = status.phase === 'ready'
  const [closed, setClosed] = useState<Record<string, boolean>>({})
  const count = useData(s => Object.values(s.attention).filter(pendingPermission).length)
  const all = [...(board?.running.map(item => item.task) ?? []), ...(board?.queued ?? []), ...(board?.recent ?? []), ...(currentTask ? [currentTask] : [])]
    .filter((task, index, list) => list.findIndex(other => other.id === task.id) === index)
  const direct = Object.values(directs).sort((a, b) => b.updated_at.localeCompare(a.updated_at))
  return <aside className="sidebar" aria-label="主导航">
    <div className="sidebar-brand row spread">
      <button type="button" className="plain" onClick={() => go({ page: 'board' })}><Brand /></button>
      <IconButton className="sidebar-toggle" label={collapsed ? '展开侧边栏' : '收起侧边栏'}
        aria-expanded={!collapsed} onClick={toggle}>{collapsed ? <PanelLeftOpen size={18} /> : <PanelLeftClose size={18} />}</IconButton>
    </div>
    <div className="sidebar-scroll stack">
      <nav className="stack nav-main">
        <button type="button" title="总览" aria-label="总览" className="nav-row" aria-current={route.page === 'board' ? 'page' : undefined} onClick={() => go({ page: 'board' })}>
          <LayoutGrid size={17} /><span>总览</span>{count > 0 && <span className="count has-count right">{count}</span>}</button>
        <button type="button" title="记忆工作台" aria-label="记忆工作台" className="nav-row" aria-current={route.page === 'memory' ? 'page' : undefined} onClick={() => go({ page: 'memory' })}>
          <BookOpen size={17} /><span>记忆工作台</span></button>
        <button type="button" title="配置" aria-label="配置" className="nav-row" aria-current={route.page === 'config' ? 'page' : undefined} onClick={() => go({ page: 'config' })}>
          <Settings size={17} /><span>配置</span></button>
        <IconButton className="rail-new" label="新建直接对话" onClick={newSession} disabled={!ready || !teams.some(team => team.ok && team.members.length)}>
          <Plus size={18} />
        </IconButton>
      </nav>
      <section className="stack sidebar-section">
        <h2>项目组</h2>
        {teams.map(team => {
          const tasks = all.filter(item => item.team === team.name)
          return <div className="sidebar-team" key={team.name}>
            <div className="nav-row team-nav" data-selected={route.page === 'team' && route.id === team.name}>
              <IconButton aria-expanded={!closed[team.name]} label={`${closed[team.name] ? '展开' : '收起'} ${team.name}`}
                onClick={() => setClosed(current => ({ ...current, [team.name]: !current[team.name] }))}>{closed[team.name] ? <ChevronRight size={15} /> : <ChevronDown size={15} />}</IconButton>
              <button type="button" className="nav-label" title={team.name} onClick={() => go({ page: 'team', id: team.name })}>{team.name}</button>
              <IconButton label={`${team.name} 记忆工作台`} aria-pressed={route.page === 'memory' && route.id === team.name} onClick={() => go({ page: 'memory', id: team.name })}><BookOpen size={14} /></IconButton>
              {!!tasks.length && <small className="muted right mono">{tasks.length}</small>}
            </div>
            {!closed[team.name] && <div className="nav-tasks">{tasks.slice(0, 8).map(task => <button key={task.id} type="button" title={task.title}
              className="nav-row" aria-current={route.page === 'task' && route.id === task.id ? 'page' : undefined} onClick={() => go({ page: 'task', id: task.id, tab: 'summary' })}>
              <Status state={task.state === 'new' && task.wait_reason === 'queued' ? 'queued' : task.state} compact />
              <span className="ellipsis">{task.title}</span></button>)}</div>}
          </div>
        })}
      </section>
      <section className="stack sidebar-section">
        <div className="row spread"><h2>直接对话</h2><IconButton label="新建直接对话" onClick={newSession} disabled={!ready || !teams.some(team => team.ok && team.members.length)}><Plus size={16} /></IconButton></div>
        {direct.map(item => <button key={item.id} type="button" className="nav-row" title={item.title}
          aria-current={route.page === 'direct' && route.id === item.id ? 'page' : undefined}
          onClick={() => go({ page: 'direct', id: item.id })}><MessageSquare size={15} /><span className="ellipsis">{item.title}</span></button>)}
        {more && <Button variant="ghost" onClick={() => void loadDirect(true)} disabled={!ready}>加载更多对话</Button>}
        {!direct.length && !more && <span className="muted small sidebar-empty">暂无直接对话</span>}
      </section>
    </div>
    <div className="sidebar-foot row spread">
      <span className="connection-dot" data-ready={ready} role="img" aria-label={ready ? '已连接' : '连接断开'}
        title={status.hello && `banzi ${status.hello.version} · 协议 v${status.hello.protocol}`} />
      {board && <span className="muted mono small" title="运行实例">运行 {board.agents_running}</span>}
      <Picker label="主题" options={themes} value={theme} change={value => setTheme(value as Theme)} />
      <IconButton label="连接设置" onClick={settings}><Settings size={17} /></IconButton>
    </div>
  </aside>
}

function QuickSearch({ close, go }: { close: () => void; go: (route: Route) => void }) {
  const [index, highlight] = useState(0)
  const [query, setQuery] = useState('')
  const teams = useData(s => s.teams)
  const board = useData(s => s.board)
  const direct = useData(s => s.direct)
  const tasks = [...(board?.running.map(item => item.task) ?? []), ...(board?.queued ?? []), ...(board?.recent ?? [])]
  const entries: { label: string; sub: string; route: Route }[] = [
    {label:'总览',sub:'全局',route:{page:'board'}},
    {label:'记忆工作台',sub:'记忆',route:{page:'memory'}},
    ...Object.entries(globalPages).map(([detail,label]) => ({label, sub:'全局配置',route:{page:'config' as const,id:'@global',detail}})),
    ...teams.map(team => ({ label: team.name, sub: '项目组', route: { page: 'team', id: team.name } as Route })),
    ...tasks.map(task => ({ label: task.title, sub: task.team, route: { page: 'task', id: task.id, tab: 'summary' } as Route })),
    ...Object.values(direct).map(session => ({ label: session.title, sub: `${session.team} / ${session.member}`, route: { page: 'direct', id: session.id } as Route })),
    ...teams.flatMap(team => ([
      { label: '工作区', sub: team.name, route: { page: 'team', id: team.name, project: 'workspace' } as Route },
      { label: '角色管理', sub: team.name, route: { page: 'team', id: team.name, project: 'roles' } as Route },
    ])),
    { label: '配置', sub: '系统配置', route: { page: 'config' } },
  ]
  const matches = entries.filter(item => `${item.label} ${item.sub}`.toLowerCase().includes(query.trim().toLowerCase()))
  const selected = Math.min(index, matches.length-1)
  return <Modal title="快速切换" close={close}>
    <small>搜索全局页面、配置和已加载的项目组、任务与对话。方向键选择，回车打开。</small>
    <label className="search-field"><Search size={18} /><input aria-label="搜索 Team、任务或对话" value={query} onChange={e => { highlight(0); setQuery(e.target.value) }} placeholder="搜索 Team、任务或对话" autoFocus
      onKeyDown={e => {
        if (e.nativeEvent.isComposing) return
        if (e.key === 'Enter' && matches[selected]) { go(matches[selected].route); close() }
        if (matches.length && ['ArrowDown','ArrowUp'].includes(e.key)) {
          e.preventDefault()
          highlight((selected + matches.length + (e.key === 'ArrowDown' ? 1 : -1)) % matches.length)
          requestAnimationFrame(() => document.querySelector('.search-result[aria-current]')?.scrollIntoView({block:'nearest'}))
        }
      }} /></label>
    <div className="search-results stack">
      {matches.map((item, i) => <Button variant="ghost" className="search-result" key={routeHref(item.route)} aria-current={i === selected || undefined} onClick={() => { go(item.route); close() }}>
        <span>{item.label}</span><small className="mono muted">{item.sub}</small>
      </Button>)}
      {!matches.length && <Blank>没有匹配的项目。</Blank>}
    </div>
  </Modal>
}

function ConnectionNotice({ settings }: { settings: () => void }) {
  const status = useData(s => s.connection)
  const lastSync = useData(s => s.boardSyncedAt)
  const [time, setTime] = useState(Date.now)
  useEffect(() => {
    if (status.phase !== 'retrying') return
    setTime(Date.now())
    const timer = setInterval(() => setTime(Date.now()), 300)
    return () => clearInterval(timer)
  }, [status.phase, status.retryAt])
  if (status.phase === 'ready') return null
  return <div className="connection-banner row spread wrap" role="status">
    <span className="row"><CircleAlert size={16} />
      {status.phase === 'retrying' ? `连接已断开，${Math.max(1, Math.ceil(((status.retryAt ?? time) - time) / 1000))} 秒后重连…`
        : status.phase === 'connecting' ? '正在重新连接…'
          : status.phase === 'auth' ? '设备令牌无效或已吊销。' : status.phase === 'version' ? '协议版本不匹配。' : status.error ?? '连接已中止。'}</span>
    {lastSync && <small>看板上次同步 {new Date(lastSync).toLocaleString()}</small>}
    {['retrying', 'network'].includes(status.phase) && <Button onClick={retry}>立即重试</Button>}
    {['auth', 'version'].includes(status.phase) && <Button onClick={settings}>连接设置</Button>}
  </div>
}

function Workbench({ theme, setTheme }: { theme: Theme; setTheme: (theme: Theme) => void }) {
  const [locationRoute, go] = useRoute()
  const [collapsed, setCollapsed] = useState(() => {
    const tablet = matchMedia('(min-width: 600px) and (max-width: 1023px)').matches
    try { return (localStorage.getItem('banzi.sidebarCollapsed') ?? String(tablet)) === 'true' } catch { return tablet }
  })
  useEffect(() => {
    try { localStorage.setItem('banzi.sidebarCollapsed', String(collapsed)) } catch { /* 当前页仍可折叠。 */ }
  }, [collapsed])
  const [previousPage, setPreviousPage] = useState<Route>({ page: 'board' })
  const viewingNav = locationRoute.page === 'nav'
  const target = viewingNav ? previousPage : locationRoute
  const [source, setSource] = useState<Route>()
  const reading = target.page === 'team' && target.project === 'workspace' && !!source
  const route = reading && source ? source : target
  const fileTrigger = useRef<HTMLElement | null>(null)
  useEffect(() => {
    if (reading) return
    setSource(undefined)
    const trigger = fileTrigger.current
    fileTrigger.current = null
    if (trigger?.isConnected) requestAnimationFrame(() => trigger.focus({ preventScroll: true }))
  }, [reading])
  const [createTask, setCreateTask] = useState<{ team?: string }>()
  const [newSession, setNewSession] = useState(false)
  const [settings, setSettings] = useState(false)
  const [inbox, setInbox] = useState(false)
  const [fileInbox, setFileInbox] = useState(false)
  useEffect(() => { setFileInbox(false) }, [target])
  const [search, setSearch] = useState(false)
  const [request, setRequest] = useState<string>()
  const ready = useData(s => s.connection.phase === 'ready')
  const teams = useData(s => s.teams)
  const memory = (id?: string, detail?: string) => go({ page: 'memory', id, detail })
  const [rulesOrigin, returnTo] = useState<Route>()
  const showRules = (team: string) => {
    returnTo(target)
    go({ ...target, rules: team })
  }
  const [lastProject, rememberProject] = useState<Route>()
  const [editorTeam, cacheEditor] = useState<string>()
  const projectRoute = target.page === 'team' ? target : lastProject
  const activeTeam = teams.find(team => team.name === projectRoute?.id)
  const editingRole = target.page === 'team' && target.project === 'roles'
  const compact = target.page === 'team' && !!activeTeam && (editingRole || editorTeam === target.id)
  useEffect(() => {
    if (target.page === 'team') rememberProject(target)
    if (editingRole || target.page === 'config') cacheEditor(target.id)
    else if (target.page !== 'team' || target.id !== editorTeam) cacheEditor(undefined)
  }, [target, editingRole, editorTeam])
  const chooseProject = useCallback((next: ProjectLocation, replace?: boolean) => {
    go({ page: 'team', id: activeTeam?.name, ...next }, replace)
  }, [go, activeTeam?.name])
  const pending = useData(s => s.visibleAttention)
  const count = useMemo(() => pending.filter(pendingPermission).length, [pending])
  const device = useData(s => s.connection.hello?.device)
  const teamError = useData(s => s.errors.teams)
  const directError = useData(s => s.errors.direct)
  const configTransport = useMemo<ConfigTransport>(() => ({
    request<T>(operation: string, params: Record<string, unknown> = {}) {
      if (operation === 'preview') return rpc<T>('prompts/preview', params.request as object)
      if (operation === 'skills_catalog') return rpc<T>('skills/catalog', params)
      if (operation === 'skills_refresh') return rpc<T>('skills/refresh', params).then(value => {
        window.dispatchEvent(new Event('banzi:roles-changed'))
        return value
      })
      if (operation === 'skills_read') return rpc<T>('skills/read', params.request as object)
      if (operation === 'instances') return rpc<T>('roles/instances', params)
      return rpc<T>('config/' + operation, params)
    },
    reload() {
      return rpc<ReloadOutcome>('daemon/reload')
    },
  }), [])

  useEffect(() => {
    function shortcut(event: KeyboardEvent) {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'k') {
        event.preventDefault()
        setSearch(value => !value)
      }
    }
    window.addEventListener('keydown', shortcut)
    return () => window.removeEventListener('keydown', shortcut)
  }, [])

  const openFile = useCallback(async (path: string, contextTask?: string, contextTeam?: string, contextSession?: string) => {
    const trigger = document.activeElement
    const data = useData.getState()
    const task = contextTask ?? (contextSession ? undefined : target.page === 'task' ? target.id : target.task)
    const sid = !task && (contextSession ?? (target.page === 'direct' ? target.id : target.root?.startsWith('direct:') ? target.root.slice(7) : undefined))
    try {
      const tree = task ? data.tasks[task] ?? data.board?.running.find(t => t.task.id === task) ??
        await rpc<TaskTree>('tasks/get', {task}) : undefined
      const direct = sid ? data.direct[sid] ?? data.sessions[sid]?.info ?? await rpc<Session>('sessions/get',{session:sid}) : undefined
      const preferred = tree?.task.team ?? contextTeam ?? direct?.team ?? target.id
      const matches = data.teams.filter(t => !preferred || t.name === preferred)
        .map(t => ({ team: t.name, match: locateFile(teamRoots(t, tree, direct), path) }))
        .filter(t => t.match).sort((a,b) => b.match!.root.path.length - a.match!.root.path.length)
      const first = matches[0]
      if (!first?.match?.root.key) throw new Error('路径不属于可用工作区，文件可能已清理或目录未登记。')
      if (target.page !== 'team' && !reading) {
        fileTrigger.current = trigger instanceof HTMLElement ? trigger : null
        setSource(route)
      }
      go({ page: 'team', project: 'workspace', view: 'files', id: first.team,
        task: first.match.root.key === 'task' ? task : undefined, root: first.match.root.key, detail: first.match.relative })
    } catch (error) { toast.error(String(error)) }
  }, [go, target, route, reading])
  const actions = useMemo<AttentionActions>(() => ({
    openFile,
    editConfig: id => { setInbox(false); go({ page: 'config', id }) },
    openPlan: id => { setInbox(false); go({ page: 'task', id, tab: 'plan' }) },
    openChanges: id => { setInbox(false); go({ page: 'task', id, tab: 'changes' }) },
    assignRequest: (id, request) => { setInbox(false); setRequest(request); go({ page: 'task', id, tab: 'summary' }) },
  }), [go, openFile])
  const openTeam = (id: string) => go({ page: 'team', id })
  const openTask = (id: string, detail?: string) => go({ page: 'task', id, tab: detail ? 'agents' : 'summary', detail })
  const nav = <IconButton className="mobile-nav" label="打开导航" onClick={() => { setPreviousPage(target); go({ page: 'nav' }) }}><Menu size={20} /></IconButton>

  // 从任务或对话切入记忆时保留来源页，在同组提供返回原页签的捷径。
  const [origin, setOrigin] = useState<Route>()
  const [lastMemoryTeam, rememberMemoryTeam] = useState<string>()
  useEffect(() => {
    if (route.page === 'memory') {
      if (route.id) rememberMemoryTeam(route.id)
    } else setOrigin(route.page === 'task' || route.page === 'direct' ? route : undefined)
  }, [route])
  const work = route.page === 'memory' ? origin : route
  const workTeam = useData(s => work?.id && work.page === 'task' ? s.tasks[work.id]?.task.team
    : work?.id && work.page === 'direct' ? s.direct[work.id]?.team ?? s.sessions[work.id]?.info?.team : undefined)
  const memoryTeam = route.page === 'memory'
    ? route.id ?? teams.find(t => t.ok && t.name === lastMemoryTeam)?.name ?? teams.find(t => t.ok)?.name : undefined
  const contextTeam = target.page === 'team' || target.page === 'config' ? target.id : memoryTeam ?? workTeam
  function openSection(next: Route) {
    if (!next.id && next.page === 'memory' && teams.some(t => t.ok && t.name === contextTeam)) {
      go({ ...next, id: contextTeam })
    } else go(next)
  }
  const openMemory = (id: string, memory: Handoff) => go({ page: 'memory', id, memory })
  return <MemoryNavigation.Provider value={openMemory}><RoleNavigation.Provider value={{
    open: (team, row) => {
      if (row.task) openTask(row.task, row.session)
      else if (row.scenario === 'memory_curator') memory(team, 'curator')
      else go({ page: 'direct', id: row.session })
    },
    repair: id => go({ page: 'config', id }),
  }}><SessionDialogs><div className={`app-shell ${viewingNav ? 'show-nav' : ''}`}
    data-sidebar-collapsed={collapsed}>
    <Sidebar route={target.page === 'memory' ? { ...target, id: memoryTeam } : target} go={openSection} newSession={() => setNewSession(true)}
      settings={() => setSettings(true)} theme={theme} setTheme={setTheme}
      collapsed={collapsed} toggle={() => setCollapsed(value => !value)} />
    <main className="stage" id="main">
      <HeaderActions.Provider value={<div className="row toolbar-actions">
        <Button aria-label={`全局权限审批 ${count}`} title="权限审批" variant="ghost" onClick={() => reading ? setFileInbox(true) : setInbox(true)}>
          <Bell size={16} />{count > 0 && <span className="count has-count">{count}</span>}
        </Button>
        <Button variant="ghost" onClick={() => setSearch(true)} aria-label="快速切换" title="快速切换（⌘K / Ctrl+K）">
          <Search size={16} /><kbd><Command size={11} />K</kbd>
        </Button>
      </div>}>
      <ConnectionNotice settings={() => setSettings(true)} />
      <Activity mode={reading ? 'hidden' : 'visible'}>
      {route.page === 'board' && <BoardPage memory={memory} nav={nav} actions={actions} teamPage={openTeam} taskPage={openTask} create={team => setCreateTask({ team })} />}
      <Activity mode={route.page === 'memory' ? 'hidden' : 'visible'}>
        {work?.page === 'task' && <TaskPage key={work.id} id={work.id!} tab={work.tab ?? 'summary'}
          session={work.tab === 'agents' ? work.detail : undefined}
          pendingRequest={request} clearRequest={() => setRequest(undefined)} nav={nav} teamPage={openTeam} actions={actions}
          navigate={(tab, detail) => go({ page: 'task', id: work.id, tab, detail }, work.tab === tab)} />}
        {work?.page === 'direct' && <>
          <PageHeader className="direct-header">
            <div className="row">{nav}<h1>直接对话</h1></div>
            <div className="row">
              {workTeam && <Button title="记忆工作台" aria-label="打开本组记忆工作台" onClick={() => memory(workTeam)}>
                <BookOpen size={16} /><span>记忆工作台</span>
              </Button>}
              <Button variant="primary" title="新建对话" aria-label="新建对话" disabled={!ready || !teams.some(team => team.ok && team.members.length)}
                onClick={() => setNewSession(true)}><Plus size={16} /><span>新建对话</span></Button>
            </div>
          </PageHeader>
          <div className="page-body direct-page"><Problem message={directError} retry={() => void loadDirect()} />
            {work.id ? <SessionPanel key={work.id} id={work.id} actions={actions} onReopen={id => go({ page: 'direct', id })} /> : <Blank>从导航选择一个对话，或新建对话。</Blank>}
          </div>
        </>}
      </Activity>
      <MemoryPage nav={nav} teams={teams} active={route.page === 'memory'} current={memoryTeam}
        tab={route.page === 'memory' ? route.detail : undefined} handoff={route.memory}
        choose={(id, transfer) => go({ page: 'memory', id, memory: transfer })}
        tasks={openTeam} home={() => go({ page: 'board' })} task={openTask} settings={id => go({ page: 'config', id, detail: 'basic' })}
        origin={origin && workTeam ? { team: workTeam, label: origin.page === 'task' ? '返回原任务' : '返回原对话', back: () => go(origin) } : undefined} />
      {inbox && <Modal title={`权限审批 · ${count}`} close={() => setInbox(false)} sheet><AttentionList items={pending.filter(pendingPermission)} actions={actions} /></Modal>}
      </Activity>
      {reading && fileInbox && <Modal title={`权限审批 · ${count}`} close={() => setFileInbox(false)} sheet>
        <AttentionList items={pending.filter(pendingPermission)} actions={actions} />
      </Modal>}
      <Activity mode={target.page === 'team' ? 'visible' : 'hidden'}>
        {projectRoute && (activeTeam
          ? <TeamPage memory={memory} key={activeTeam.name} team={activeTeam} nav={nav} back={() => go({ page: 'board' })}
              actions={actions} taskPage={openTask} create={() => setCreateTask({ team: activeTeam.name })}
              location={projectRoute} choose={chooseProject} rules={() => showRules(activeTeam.name)} changes={id => go({ page: 'task', id, tab: 'changes' })}
              editConfig={() => go({ page: 'config', id: activeTeam.name, detail: 'basic' })} />
          : <><PageHeader><div className="row">{nav}<h1>{projectRoute.id}</h1></div></PageHeader><div className="page-body">
              <Problem message={teamError} /><Blank>等待加载项目组配置，或该项目组已从配置中移除。</Blank></div></>)}
      </Activity>
      {(target.page === 'config' || compact) && <ConfigApp nav={nav} memory={memory} embedded transport={configTransport}
        compact={compact} hidden={compact && !editingRole} rules={showRules} rulesOpen={!!target.rules}
        route={compact ? { id: target.id, detail: 'members', role: editingRole ? target.detail : undefined } : target}
        project={(id, detail) => go({ page: 'team', project: 'roles', id, detail })}
        navigate={(id, detail, replace) => go({page:'config',id,detail},replace)} />}
      {target.rules && <ProjectRules key={target.rules} team={target.rules} close={() => {
        if (rulesOrigin && rulesOrigin.id === target.id) history.back()
        else go({ page: 'team', id: target.rules, project: 'workspace' }, true)
      }} />}
      </HeaderActions.Provider>
    </main>
    {viewingNav && <div className="mobile-nav-footer"><Button onClick={() => go(previousPage)}><X size={16} />关闭导航</Button></div>}
    {createTask && <CreateTask teams={teams} preferred={createTask.team} close={() => setCreateTask(undefined)} complete={(task: Task) => openTask(task.id)} />}
    {newSession && <CreateSession teams={teams} close={() => setNewSession(false)} complete={session => go({ page: 'direct', id: session.id })} />}
    {search && <QuickSearch close={() => setSearch(false)} go={openSection} />}
    {settings && <Modal title="连接设置" close={() => setSettings(false)}>
      <code className="mono">{device}</code>
      <Login key={device} embedded />
      <hr/><Button variant="danger" onClick={signOut}>断开并清除令牌</Button>
    </Modal>}
  </div></SessionDialogs></RoleNavigation.Provider></MemoryNavigation.Provider>
}

export default function App() {
  const { theme, setTheme, resolved } = useTheme()
  const generation = useData(s => s.generation)
  const hello = useData(s => s.connection.hello)
  useEffect(() => {
    const viewport = visualViewport
    if (!viewport) return
    const resize = () => {
      const typing = /^(INPUT|TEXTAREA)$/.test(document.activeElement?.tagName ?? '')
      const keyboard = typing && (window.screen.height - viewport.height > 230) && matchMedia('(pointer: coarse)').matches
      document.documentElement.classList.toggle('keyboard-open', keyboard)
    }
    viewport.addEventListener('resize', resize)
    document.addEventListener('focusin', resize)
    document.addEventListener('focusout', resize)
    return () => {
      viewport.removeEventListener('resize', resize)
      document.removeEventListener('focusin', resize)
      document.removeEventListener('focusout', resize)
    }
  }, [])
  return <>
    {hello ? <Workbench key={generation} theme={theme} setTheme={setTheme} /> : <Login />}
    <Toaster theme={resolved} position="bottom-right" closeButton />
  </>
}
