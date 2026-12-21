import { BookOpen, Bell, ChevronDown, ChevronRight, CircleAlert, Command, FolderCode, LayoutGrid, Menu, MessageSquare, Monitor, PanelLeftClose, PanelLeftOpen, Plus, Search, Settings, X } from 'lucide-react'
import { useCallback, useEffect, useMemo, useState } from 'react'
import { Toaster } from 'sonner'
import { AttentionList } from './components/attention'
import type { AttentionActions } from './components/attention'
import { FileReader } from './components/files'
import { MemoryPage } from './pages/memory'
import { SessionPanel } from './components/session'
import { Blank, Button, IconButton, Modal, Picker, Problem, Status } from './components/ui'
import type { Task } from './protocol/types'
import { loadDirect, retry, rpc, signOut, useData } from './store'
import { BoardPage, FilesPage, TeamPage } from './pages/board'
import { CreateSession, CreateTask } from './pages/forms'
import { Brand, Login } from './pages/login'
import { TaskPage, taskTabs } from './pages/task'
import type { TaskTab } from './pages/task'
import ConfigApp from './config/App'
import type { ConfigTransport, ReloadOutcome } from './config/App'

type Page = 'board' | 'team' | 'task' | 'direct' | 'files' | 'memory' | 'config' | 'nav'
interface Route { page: Page; id?: string; tab?: TaskTab; detail?: string }
type Theme = 'system' | 'light' | 'dark'
const themes = [{ value: 'system', label: '跟随系统' }, { value: 'light', label: 'One Light' }, { value: 'dark', label: 'One Dark' }]

function readRoute(): Route {
  try {
    const [page, id, tab, detail] = location.hash.slice(1).split('/').filter(Boolean).map(decodeURIComponent)
    if (page === 'task' && id) return { page, id, tab: tab === 'files' ? 'agents' : taskTabs.find(([key]) => key === tab)?.[0] ?? 'summary', detail }
    if (page === 'memory') return { page, id, detail: tab }
    if (page === 'config') return { page, id }
    if (page === 'team' && id || page === 'direct' || page === 'files' || page === 'nav') return { page, id }
  } catch { /* 无效的页面路径回到总览。 */ }
  return { page: 'board' }
}

function routeHref({ page, id, tab, detail }: Route) {
  return '#/' + [page === 'board' ? '' : page, id, tab, detail].filter(Boolean).map(value => encodeURIComponent(value!)).join('/')
}

function useRoute() {
  const [route, setRoute] = useState(readRoute)
  useEffect(() => {
    const sync = () => setRoute(readRoute())
    window.addEventListener('hashchange', sync)
    window.addEventListener('popstate', sync)
    return () => { window.removeEventListener('hashchange', sync); window.removeEventListener('popstate', sync) }
  }, [])
  const navigate = useCallback((next: Route, replace = false) => {
    const hash = routeHref(next)
    if (location.hash !== hash) history[replace ? 'replaceState' : 'pushState'](null, '', hash)
    setRoute(next)
  }, [])
  return [route, navigate] as const
}

function initialTheme(): Theme {
  try {
    const preference = localStorage.getItem('banzi.theme')
    if (preference === 'light' || preference === 'dark') return preference
  } catch { /* 跟随系统。 */ }
  return 'system'
}

function useTheme() {
  const [theme, setTheme] = useState(initialTheme)
  const [resolved, setResolved] = useState<'light' | 'dark'>('dark')
  useEffect(() => {
    const media = matchMedia('(prefers-color-scheme: dark)')
    const apply = () => {
      const mode = theme === 'system' ? media.matches ? 'dark' : 'light' : theme
      document.documentElement.dataset.theme = mode
      document.querySelector('meta[name="theme-color"]')?.setAttribute('content', mode === 'dark' ? '#21252b' : '#f3f4f6')
      setResolved(mode)
    }
    apply()
    media.addEventListener('change', apply)
    try { localStorage.setItem('banzi.theme', theme) } catch { /* 当前页仍可切换。 */ }
    return () => media.removeEventListener('change', apply)
  }, [theme])
  return { theme, setTheme, resolved }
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
  const count = useData(s => Object.values(s.attention).filter(item => !item.resolution).length)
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
        <button type="button" className="nav-row" aria-current={route.page === 'board' ? 'page' : undefined} onClick={() => go({ page: 'board' })}>
          <LayoutGrid size={17} /><span>总览</span>{count > 0 && <span className="count has-count right">{count}</span>}</button>
        <button type="button" className="nav-row" aria-current={route.page === 'files' ? 'page' : undefined} onClick={() => go({ page: 'files' })}>
          <FolderCode size={17} /><span>工作区文件</span></button>
        <button type="button" className="nav-row" aria-current={route.page === 'memory' ? 'page' : undefined} onClick={() => go({ page: 'memory' })}>
          <BookOpen size={17} /><span>记忆工作台</span></button>
        <button type="button" className="nav-row" aria-current={route.page === 'config' ? 'page' : undefined} onClick={() => go({ page: 'config' })}>
          <Settings size={17} /><span>配置</span></button>
      </nav>
      <section className="stack sidebar-section">
        <h2>项目组</h2>
        {teams.map(team => {
          const tasks = all.filter(item => item.team === team.name)
          return <div className="sidebar-team" key={team.name}>
            <div className="nav-row team-nav" data-selected={route.page === 'team' && route.id === team.name}>
              <IconButton aria-expanded={!closed[team.name]} label={`${closed[team.name] ? '展开' : '收起'} ${team.name}`}
                onClick={() => setClosed(current => ({ ...current, [team.name]: !current[team.name] }))}>{closed[team.name] ? <ChevronRight size={15} /> : <ChevronDown size={15} />}</IconButton>
              <button type="button" className="nav-label mono" onClick={() => go({ page: 'team', id: team.name })}>{team.name}</button>
              <IconButton label={`${team.name} 记忆工作台`} onClick={() => go({ page: 'memory', id: team.name })}><BookOpen size={14} /></IconButton>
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
    <div className="sidebar-foot stack">
      <div className="row spread wrap"><Status state={ready ? 'connected' : 'disconnected'} />
        {status.hello && <div className="row wrap mono muted small">
          <span>banzi {status.hello.version}</span><span>协议 v{status.hello.protocol}</span>
        </div>}</div>
      {board && <span className="muted mono small">运行实例 {board.agents_running}</span>}
      <div className="row spread">
        <div className="theme-picker row"><Monitor size={15} /><Picker label="主题" options={themes} value={theme} change={value => setTheme(value as Theme)} /></div>
        <IconButton label="连接设置" onClick={settings}><Settings size={17} /></IconButton>
      </div>
    </div>
  </aside>
}

function QuickSearch({ close, go }: { close: () => void; go: (route: Route) => void }) {
  const [query, setQuery] = useState('')
  const teams = useData(s => s.teams)
  const board = useData(s => s.board)
  const direct = useData(s => s.direct)
  const tasks = [...(board?.running.map(item => item.task) ?? []), ...(board?.queued ?? []), ...(board?.recent ?? [])]
  const entries: { label: string; sub: string; route: Route }[] = [
    ...teams.map(team => ({ label: team.name, sub: '项目组', route: { page: 'team', id: team.name } as Route })),
    ...tasks.map(task => ({ label: task.title, sub: `${task.team} / ${task.id}`, route: { page: 'task', id: task.id, tab: 'summary' } as Route })),
    ...Object.values(direct).map(session => ({ label: session.title, sub: `${session.team} / ${session.member}`, route: { page: 'direct', id: session.id } as Route })),
    { label: '工作区文件', sub: '文件', route: { page: 'files' } },
    { label: '配置', sub: '系统配置', route: { page: 'config' } },
  ]
  const matches = entries.filter(item => `${item.label} ${item.sub}`.toLowerCase().includes(query.trim().toLowerCase()))
  return <Modal title="快速切换" close={close}>
    <label className="search-field"><Search size={18} /><input aria-label="搜索 Team、任务或对话" value={query} onChange={e => setQuery(e.target.value)} placeholder="搜索 Team、任务或对话" autoFocus
      onKeyDown={e => { if (e.key === 'Enter' && matches[0]) { go(matches[0].route); close() } }} /></label>
    <div className="search-results stack">
      {matches.slice(0, 16).map((item, index) => <Button variant="ghost" className="search-result" key={index} onClick={() => { go(item.route); close() }}>
        <span>{item.label}</span><small className="mono muted">{item.sub}</small>
      </Button>)}
      {!matches.length && <Blank>没有匹配的项目。</Blank>}
    </div>
  </Modal>
}

function ConnectionNotice({ settings }: { settings: () => void }) {
  const status = useData(s => s.connection)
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
    {['retrying', 'network'].includes(status.phase) && <Button onClick={retry}>立即重试</Button>}
    {['auth', 'version'].includes(status.phase) && <Button onClick={settings}>连接设置</Button>}
  </div>
}

function Workbench({ theme, setTheme }: { theme: Theme; setTheme: (theme: Theme) => void }) {
  const [locationRoute, go] = useRoute()
  const [collapsed, setCollapsed] = useState(() => {
    try { return localStorage.getItem('banzi.sidebarCollapsed') === 'true' } catch { return false }
  })
  useEffect(() => {
    try { localStorage.setItem('banzi.sidebarCollapsed', String(collapsed)) } catch { /* 当前页仍可折叠。 */ }
  }, [collapsed])
  const [previousPage, setPreviousPage] = useState<Route>({ page: 'board' })
  const viewingNav = locationRoute.page === 'nav'
  const route = viewingNav ? previousPage : locationRoute
  const [createTask, setCreateTask] = useState<{ team?: string }>()
  const [newSession, setNewSession] = useState(false)
  const [settings, setSettings] = useState(false)
  const [inbox, setInbox] = useState(false)
  const [search, setSearch] = useState(false)
  const [file, setFile] = useState<string>()
  const [request, setRequest] = useState<string>()
  const ready = useData(s => s.connection.phase === 'ready')
  const teams = useData(s => s.teams)
  const memory = (id: string, detail?: string) => go({ page: 'memory', id, detail })
  const activeTeam = teams.find(team => team.name === route.id)
  const pending = useData(s => s.visibleAttention)
  const count = useMemo(() => pending.filter(item => !item.resolution).length, [pending])
  const device = useData(s => s.connection.hello?.device)
  const teamError = useData(s => s.errors.teams)
  const directError = useData(s => s.errors.direct)
  const configTransport = useMemo<ConfigTransport>(() => ({
    request<T>(operation: string, params: Record<string, unknown> = {}) {
      return rpc<T>(`config/${operation}`, params)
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

  const openFile = useCallback((path: string) => setFile(path), [])
  const actions = useMemo<AttentionActions>(() => ({
    openFile,
    openPlan: id => { setInbox(false); go({ page: 'task', id, tab: 'plan' }) },
    openChanges: id => { setInbox(false); go({ page: 'task', id, tab: 'changes' }) },
    assignRequest: (id, request) => { setInbox(false); setRequest(request); go({ page: 'task', id, tab: 'summary' }) },
  }), [go, openFile])
  const openTeam = (id: string) => go({ page: 'team', id })
  const openTask = (id: string, detail?: string) => go({ page: 'task', id, tab: detail ? 'agents' : 'summary', detail })
  const nav = <IconButton className="mobile-nav" label="打开导航" onClick={() => { setPreviousPage(route); go({ page: 'nav' }) }}><Menu size={20} /></IconButton>

  return <div className={`app-shell ${viewingNav ? 'show-nav' : ''}`} data-sidebar-collapsed={collapsed}>
    <Sidebar route={route} go={go} newSession={() => setNewSession(true)}
      settings={() => setSettings(true)} theme={theme} setTheme={setTheme}
      collapsed={collapsed} toggle={() => setCollapsed(value => !value)} />
    <main className="stage" id="main">
      <div className="stage-toolbar row spread">
        <span className="stage-context row min-zero"><span className="toolbar-status"><Status state={ready ? 'connected' : 'disconnected'} compact /></span>
          <code className="muted ellipsis">{location.host}</code></span>
        <div className="row toolbar-actions">
          {route.page !== 'board' && <Button variant="ghost" onClick={() => setInbox(true)}><Bell size={16} /><span>待处理</span>{count > 0 && <span className="count has-count">{count}</span>}</Button>}
          <Button variant="ghost" onClick={() => setSearch(true)} aria-label="快速切换"><Search size={16} /><span className="search-label">快速切换</span><kbd><Command size={11} />K</kbd></Button>
        </div>
      </div>
      <ConnectionNotice settings={() => setSettings(true)} />
      {route.page === 'board' && <BoardPage memory={memory} nav={nav} actions={actions} teamPage={openTeam} taskPage={openTask} create={() => setCreateTask({})} />}
      {route.page === 'team' && (activeTeam ? <TeamPage memory={memory} key={activeTeam.name} team={activeTeam} nav={nav} back={() => go({ page: 'board' })}
        actions={actions} taskPage={openTask} create={() => setCreateTask({ team: activeTeam.name })} files={() => go({ page: 'files', id: activeTeam.name })}
        editConfig={() => go({ page: 'config', id: activeTeam.name })} />
        : <><header className="page-header"><div className="row">{nav}<h1>{route.id}</h1></div></header><div className="page-body">
          <Problem message={teamError} /><Blank>等待加载项目组配置，或该项目组已从配置中移除。</Blank></div></>)}
      {route.page === 'task' && <TaskPage key={route.id} id={route.id!} tab={route.tab ?? 'summary'}
        session={route.tab === 'agents' ? route.detail : undefined} branch={route.tab === 'changes' ? route.detail : undefined}
        pendingRequest={request} clearRequest={() => setRequest(undefined)} nav={nav} teamPage={openTeam} actions={actions}
        navigate={(tab, detail) => go({ page: 'task', id: route.id, tab, detail }, route.tab === tab)} />}
      {route.page === 'memory' && <MemoryPage nav={nav} teams={teams} current={route.id} tab={route.detail} choose={memory} />}
      {route.page === 'files' && <FilesPage teams={teams} current={route.id} choose={id => go({ page: 'files', id })} nav={nav} openFile={openFile} />}
      {route.page === 'config' && <ConfigApp embedded transport={configTransport} initialFile={route.id ? `teams/${route.id}.toml` : undefined} />}
      {route.page === 'direct' && <>
        <header className="page-header"><div className="row">{nav}<h1>直接对话</h1></div>
          <Button disabled={!ready || !teams.some(team => team.ok && team.members.length)} onClick={() => setNewSession(true)}><Plus size={16} />新建对话</Button>
        </header>
        <div className="page-body direct-page"><Problem message={directError} retry={() => void loadDirect()} />
          {route.id ? <SessionPanel key={route.id} id={route.id} actions={actions} onReopen={id => go({ page: 'direct', id })} /> : <Blank>从导航选择一个对话，或新建对话。</Blank>}
        </div>
      </>}
    </main>
    {viewingNav && <div className="mobile-nav-footer"><Button onClick={() => go(previousPage)}><X size={16} />关闭导航</Button></div>}
    {inbox && <Modal title={`待处理 · ${count}`} close={() => setInbox(false)} sheet><AttentionList items={pending} actions={actions} /></Modal>}
    {file && <Modal title="文件预览" close={() => setFile(undefined)} sheet>
      <FileReader key={file} file={{ path: file }} openFile={openFile} />
    </Modal>}
    {createTask && <CreateTask teams={teams} preferred={createTask.team} close={() => setCreateTask(undefined)} complete={(task: Task) => openTask(task.id)} />}
    {newSession && <CreateSession teams={teams} close={() => setNewSession(false)} complete={session => go({ page: 'direct', id: session.id })} />}
    {search && <QuickSearch close={() => setSearch(false)} go={go} />}
    {settings && <Modal title="连接设置" close={() => setSettings(false)}>
      <div className="row spread wrap"><code className="mono">{device}</code><Button variant="danger" onClick={signOut}>断开并清除令牌</Button></div>
      <Login key={device} embedded />
    </Modal>}
  </div>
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
