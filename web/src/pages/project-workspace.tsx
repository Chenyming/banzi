import { Copy, Files, GitBranch, RefreshCw, Wrench } from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { ProjectToolsDialog } from '../components/project-tools'
import { CommitDialog } from '../components/changes'
import { WorkspaceFiles } from '../components/files'
import { Blank, Button, copy, explain, Picker, Problem, Status, statusLabel } from '../components/ui'
import { formatCardTime } from '../protocol/task-desk'
import type { Session, Team } from '../protocol/types'
import { finishedTree, pendingTree, resolveFile, teamRoots, worktreeSummary,
  type ProjectLocation, type Worktree, type WorktreePage } from '../protocol/workspace'
import { loadDirect, openResource, readRemote, rpc, useData } from '../store'

interface WorkspaceProps {
  team: Team
  active: boolean
  location: ProjectLocation
  choose: (next: ProjectLocation, replace?: boolean) => void
  taskPage: (id: string, changes: boolean) => void
  rules: () => void
  repair: () => void
}

function useWorktrees(team: string, visible: boolean) {
  const ready = useData(s => s.connection.phase === 'ready')
  const generation = useData(s => s.configGeneration)
  const [revision, setRevision] = useState(0)
  const [state, update] = useState<{ items: Worktree[]; busy: boolean; complete: boolean; error?: string }>({
    items: [], busy: false, complete: false,
  })
  useEffect(() => {
    if (!visible || !ready) return
    const controller = new AbortController()
    update(prev => ({ items: prev.items, busy: true, complete: false }))
    const items: Worktree[] = []
    const cursors = new Set<string>()
    async function read() {
      let before: string | undefined
      do {
        const page = await readRemote<WorktreePage>('teams/worktrees', { team, before }, controller.signal)
        if (controller.signal.aborted) return
        if (page.team !== team) throw new Error('工作树项目归属不匹配。')
        items.push(...page.items)
        before = page.next_before
        if (before && cursors.has(before)) throw new Error('工作树分页未向前移动，请刷新。')
        if (before) cursors.add(before)
        update({ items: items.slice(), busy: !!before, complete: !before })
      } while (before)
    }
    void read().catch(err => {
      if (!controller.signal.aborted) update({ items, busy: false, complete: false, error: explain(err) })
    })
    return () => controller.abort()
  }, [team, ready, revision, visible, generation])
  return { ...state, ...worktreeSummary(state.items, state.complete), refresh: () => setRevision(n => n + 1) }
}

const types = { main: '主工作树', meta: '资料工作树', task: '任务' }
const scopes = { main: '仅 public/', meta: '排除 memory/', task: '含任务档案' }

function TreeRow({ row, children }: { row: Worktree; children: React.ReactNode }) {
  return <li className="tree-row stack" data-kind={row.kind}>
    <div className="tree-facts">
      <div className="stack">
        <strong>{row.title || types[row.kind]}</strong>
        {row.task && <div className="row wrap"><code>{row.task}</code><Status state={row.status!}/>
          {pendingTree(row) && <span className="badge warning">仍有改动</span>}</div>}
      </div>
      <div className="stack"><small>分支</small><code>{row.branch || '未知'}</code></div>
      <div className="stack"><small>最近提交</small>
        {row.unborn ? <span>尚未提交</span> : row.head ? <div className="row wrap">
          <code title={row.head}>{row.head.slice(0, 8)}</code>
          {row.committed_at && <time dateTime={row.committed_at}>{formatCardTime(row.committed_at)}</time>}
        </div> : <span>未知</span>}</div>
      <div className="stack"><small>变更 · {scopes[row.kind]}</small><strong>{row.changed ?? '未知'}</strong></div>
    </div>
    {row.path && <div className="row wrap tree-path">
      <code>{row.path}</code><Button variant="ghost" onClick={() => copy(row.path!)}><Copy size={14} />复制路径</Button>
    </div>}
    {row.tools_error && <p className="notice warning" role="status">工具目录不可用 · {row.tools_error}</p>}
    {row.error && <p className="notice warning" role="status">{row.error.message} · {row.error.code}，无法使用此工作树的文件操作。</p>}
    <div className="row wrap">{children}</div>
  </li>
}

function ProjectFiles({ team, location, choose, tasks, noPublic }: Pick<WorkspaceProps, 'team' | 'location' | 'choose'> & {
  tasks: Worktree[]; noPublic: boolean
}) {
  const { root, task, detail } = location
  const tree = useData(s => task ? s.tasks[task] : undefined)
  const error = useData(s => s.errors['task:' + task])
  const ready = useData(s => s.connection.phase === 'ready')
  const directs = useData(s => s.direct)
  const more = useData(s => s.moreDirect)
  const [problem, fail] = useState<string>()
  const [direct, remember] = useState<Session>()
  const sid = root?.startsWith('direct:') ? root.slice(7) : undefined
  useEffect(() => task && root === 'task' ? openResource('task:' + task) : undefined, [task, root])
  useEffect(() => {
    fail(undefined)
    if (!sid || !ready) return
    let active = true
    void rpc<Session>('sessions/get', { session: sid }).then(result => {
      if (active) remember(result)
    }, err => { if (active) fail(explain(err)) })
    return () => { active = false }
  }, [sid, ready])
  const roots = useMemo(
    () => teamRoots(team, root === 'task' ? tree : undefined, direct?.id === sid ? direct : undefined)
      .filter(item => !noPublic || item.key !== 'public'),
    [team, root, tree, direct, sid, noPublic],
  )
  const target = root ? resolveFile(roots, root, detail || '') : undefined
  const select = useCallback((key: string, path?: string, taskId?: string) => {
    choose({ project: 'workspace', view: 'files', root: key, task: key === 'task' ? taskId : undefined, detail: path }, true)
  }, [choose])
  const open = useCallback((path: string) => {
    const match = roots.filter(item => path === item.path || path.startsWith(item.path + '/')).sort((a, b) => b.path.length - a.path.length)[0]
    if (!match?.key) { fail('链接超出当前可用的文件目录。'); return }
    const relative = path.slice(match.path.length).replace(/^\//, '')
    if (!resolveFile(roots, match.key, relative)) { fail('无法定位该路径。'); return }
    select(match.key, relative, task)
  }, [roots, select, task])
  const available = Object.values(directs).filter(s => s.team === team.name && s.role === 'direct' && s.cwd)
  const invalid = root && !target || (task && (root !== 'task' || tree && tree.task.team !== team.name))
  return <>
    <div className="row wrap project-file-picks">
      <Picker label="选择任务目录" value={task ?? ''} placeholder="任务目录" change={id => select('task', undefined, id)}
        options={tasks.filter(row => !row.error).map(item => ({ value: item.task!, label: item.title + ' · ' + item.task }))}/>
      <Picker label="选择对话目录" value={sid ?? ''} placeholder="直接对话目录" change={id => select('direct:' + id)}
        options={available.map(item => ({ value: item.id, label: item.title + ' · ' + item.id }))} />
      {more && <Button variant="ghost" onClick={() => void loadDirect(true)}>加载更早的对话</Button>}
      {(task || sid) && <Button onClick={() => choose({ project: 'workspace', view: 'files' }, true)}>项目目录</Button>}
    </div>
    <Problem message={problem ?? (task ? error : undefined)} />
    <div className="page-body files-page">{(task && root === 'task' && !tree || sid && direct?.id !== sid)
      ? <Blank>{problem || error || '正在读取工作目录…'}</Blank>
      : invalid ? <Blank>任务或根目录已失效，无法定位此文件。</Blank>
      : roots.length ? <WorkspaceFiles key={JSON.stringify([team.name, task, sid, roots.map(r => r.path)])}
        roots={roots} initial={target} openFile={open} selected={(key, path) => select(key, path, task)} />
      : <Blank>没有可用的项目目录。请核对工作树状态，或选择任务和对话目录。</Blank>}</div>
  </>
}

export function ProjectWorkspace({ team, location, choose, active, taskPage, repair, rules }: WorkspaceProps) {
  const [filter, setFilter] = useState('')
  const [hide, collapse] = useState(false)
  const [dialog, open] = useState<'commit' | 'tools' | 'commit-tools'>()
  const panel = useRef<HTMLDivElement>(null)
  const ready = useData(s => s.connection.phase === 'ready')
  const [lastFile, remember] = useState<ProjectLocation>()
  const files = location.view === 'files'
  const selected = files ? location : lastFile
  const state = useWorktrees(team.name, active && team.ok)
  const tasks = state.rows.filter(item => item.kind === 'task')
  const rows = state.rows.filter(row => row.kind !== 'task' ||
    (filter === 'pending' ? pendingTree(row) : (!hide || !finishedTree(row)) && (!filter || filter === row.status)))
  useEffect(() => {
    if (files) remember(location)
  }, [files, location])
  if (!team.ok) return <section className="page-body stack"><Problem message={team.errors.join('、') || '项目配置异常，已停止读取工作树。'} />
    <Button onClick={repair}>修复配置</Button></section>
  function showPending() {
    setFilter('pending')
    collapse(false)
    requestAnimationFrame(() => panel.current?.querySelector('[data-kind="task"]')?.scrollIntoView({ block: 'nearest' }))
  }
  return <>
    <div className="row wrap spread workspace-switch">
      <div className="segmented">
        <button type="button" aria-pressed={!files} onClick={() => choose({ project: 'workspace', view: 'trees' })}>工作树</button>
        <button type="button" aria-pressed={files} onClick={() => choose(lastFile ?? { project: 'workspace', view: 'files' })}>文件浏览</button>
      </div>
      {!files && <Button disabled={!ready || state.busy} onClick={state.refresh}><RefreshCw size={14}/>{state.busy ? '正在读取…' : '刷新'}</Button>}
    </div>
    <div className="page-body stack worktrees" ref={panel} hidden={files}>
      <div className="row wrap spread">
        <Button onClick={showPending} aria-pressed={filter === 'pending'}>已结束仍有改动 · {state.total ?? '未知'}</Button>
        <small className="muted" role="status">已加载 {tasks.length} 个任务
          {state.total === null && ' · 已确认 ' + state.count + ' 项 · ' + state.unknown + ' 项读取失败'}
          {state.busy && ' · 正在加载'}</small>
      </div>
      <div className="row wrap">
        <Picker label="任务状态" value={filter} change={v => { setFilter(v); collapse(false) }}
          options={[{ value: '', label: '全部任务状态' }, { value: 'pending', label: '已结束仍有改动' },
            ...['new','running','waiting_for_me','done','failed','cancelled'].map(value => ({ value, label: statusLabel(value) }))]} />
        <label className="check-line small"><input type="checkbox" checked={hide} onChange={e => {
          collapse(e.target.checked)
          if (['pending','done','failed','cancelled'].includes(filter)) setFilter('')
        }}/>收起已结束任务</label>
      </div>
      <Problem message={state.error} retry={state.refresh} />
      <ul className="card tree-list">{rows.map(row => {
        const disabled = !!row.error || !ready
        return <TreeRow key={row.task ?? row.kind} row={row}>
          {row.kind === 'meta' ? <>
            <Button disabled={disabled} onClick={rules}>编辑项目规则</Button>
            <Button disabled={disabled || !row.changed} onClick={() => open('commit')}><GitBranch size={14}/>提交项目资料</Button>
          </> : <>
            <Button disabled={disabled} onClick={() => choose({ project: 'workspace', view: 'files', root: row.task ? 'task' : 'public', task: row.task })}>
              <Files size={14}/>查看文件</Button>
            {row.kind === 'main' && <>
              <Button disabled={disabled || !!row.tools_error} onClick={() => open('tools')}><Wrench size={14}/>管理工具</Button>
              <Button disabled={disabled || !!row.tools_error || !row.tools_changed} onClick={() => open('commit-tools')}>
                <GitBranch size={14}/>提交工具 · {row.tools_changed ?? '未知'}</Button>
            </>}
            {row.task && <>
              <Button disabled={disabled} onClick={() => taskPage(row.task!, true)}>查看改动</Button>
              <Button onClick={() => taskPage(row.task!, false)}>查看任务</Button>
            </>}
          </>}
        </TreeRow>
      })}</ul>
      {filter && !rows.some(row => row.task) && state.complete && <Blank>没有符合条件的任务。</Blank>}
    </div>
    {selected && <div hidden={!files} className="project-file-view">
      <ProjectFiles team={team} location={selected} choose={choose} tasks={tasks} noPublic={!!state.rows.find(row => row.kind === 'main')?.error} />
    </div>}
    {dialog === 'tools' && <ProjectToolsDialog key={team.name} team={team.name} close={() => open(undefined)} changed={state.refresh}/>}
    {(dialog === 'commit' || dialog === 'commit-tools') && <CommitDialog scope={{ team: team.name, tools: dialog === 'commit-tools' }} close={() => open(undefined)} saved={state.refresh} />}
  </>
}
