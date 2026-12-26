import { createContext, useCallback, useContext, useEffect, useRef, useState, type ReactNode } from 'react'
import { MoreHorizontal, RefreshCw } from 'lucide-react'
import { toast } from 'sonner'
import { loadDirect, reloadResource, rpc, useData } from '../store'
import { scenarios, type Instance, type ReloadResult } from '../config/roles'
import { Button, explain, Modal, Problem, Status } from './ui'

export const RoleNavigation = createContext<{
  open: (team: string, row: Instance) => void
  repair: (team: string) => void
}>({ open: () => {}, repair: () => {} })

// 同次渲染中，成员菜单与会话标题共享一次查询。手动刷新不复用前一次请求。
const pending = new Map<string, Promise<Instance[]>>()
function listInstances(team: string, member: string) {
  const key = JSON.stringify([team, member])
  const prev = pending.get(key)
  if (prev) return prev
  const request = rpc<Instance[]>('roles/instances', { team, member })
  pending.set(key, request)
  queueMicrotask(() => pending.delete(key))
  return request
}

export function useInstances(team: string, member: string, enabled: boolean, turn?: string) {
  const ready = useData(s => s.connection.phase === 'ready')
  const generation = useData(s => s.configGeneration)
  const [result, show] = useState<{
    team: string; member: string; query: string; rows?: Instance[]; error?: string
  }>()
  const [revision, bump] = useState(0)
  const refresh = useCallback(() => bump(n => n + 1), [])
  const query = JSON.stringify([generation, turn, revision])
  const available = ready && enabled && !!team && !!member
  useEffect(() => {
    if (!available) { show(undefined); return }
    let active = true
    if (!document.hidden) {
      void listInstances(team, member).then(rows => {
        if (active) show({ team, member, query, rows })
      }).catch(err => {
        if (active) show({ team, member, query, error: explain(err) })
      })
    }
    window.addEventListener('focus', refresh)
    window.addEventListener('banzi:roles-changed', refresh)
    document.addEventListener('visibilitychange', refresh)
    return () => {
      active = false
      window.removeEventListener('focus', refresh)
      window.removeEventListener('banzi:roles-changed', refresh)
      document.removeEventListener('visibilitychange', refresh)
    }
  }, [team, member, available, query, refresh])
  // 同一角色刷新时保留列表，跨角色和新一轮查询均不继承旧错误。
  const current = available && result?.team === team && result.member === member ? result : undefined
  const rows = current?.rows
  const error = current?.query === query ? current.error : undefined
  const loading = available && current?.query !== query
  return { team, member, ready, rows, error, refresh, loading, count: rows?.filter(row => row.needs_reload).length ?? 0 }
}

function Target({ row }: { row: Instance }) {
  const name = useData(s => row.task ? s.tasks[row.task]?.task.title ??
    s.board?.running.find(t => t.task.id === row.task)?.task.title : s.direct[row.session]?.title)
  return <div className="row wrap">
    <strong>{name || row.task || scenarios[row.scenario]}</strong>
    <code>{row.session}</code>
    {row.cycle != null && <span className="muted small">第 {row.cycle} 轮</span>}
    <Status state={row.turn ? 'running' : 'idle'} />
    <span className={'badge ' + (row.needs_reload === false ? 'muted' : 'warning')}>
      {row.needs_reload === null ? '配置异常' : row.needs_reload ? '待重载' : '已是最新'}</span>
  </div>
}

const fieldLabels: Record<string, string> = {
  engine: '引擎', model: '模型', mode: '模式', thinking: '思考强度', engine_config: '引擎配置', auth: '认证配置',
  system_prompt: '角色提示词', rules: '项目规则', options: '引擎参数', description: '角色职责', add_dirs: '附加目录',
  allow_tools: '允许的原生工具', deny_tools: '禁止的原生工具', tools: '项目工具', mcp: 'MCP 服务', roots: '外部目录',
  members: '成员清单', memory_blocks: '记忆范围', isolate_native: '原生记忆隔离', cache_env: '缓存环境',
  allow_delegate: '允许投卡', auto_approve: '自动审批', auto_approve_commands: '命令审批', policy: '任务权限策略',
  skills: '启用的技能', skill_versions: '技能版本', preload: '预加载正文',
}

function Differences({ row }: { row: Instance }) {
  return <div className="stack small">
    {row.changes.map(item => <div className="role-diff" key={item.field}>
      <strong>{fieldLabels[item.field] ?? item.field}</strong>
      <span>{item.before === item.after ? '已更改，具体内容已隐藏'
        : <>{item.before ?? '未设置'} → {item.after ?? '未设置'}</>}</span>
    </div>)}
    {row.changes.some(c => ['skills', 'skill_versions', 'preload'].includes(c.field)) && <p className="muted">已交付的技能正文和原生目录可能仍在旧实例中，重载后使用新版本与当前授权。</p>}
    {!row.needs_reload && row.needs_reload !== null && <p>按当前配置重新开始。</p>}
  </div>
}

type Listing = ReturnType<typeof useInstances>
interface Outcome { row: Instance; result: ReloadResult }

export function Instances({ listing, session, replaced, changed, close }: {
  listing: Listing; close?: () => void; session?: string; replaced?: (id: string) => void; changed?: () => void
}) {
  const { team, member, rows, ready, error, refresh } = listing
  const targets = rows?.filter(row => !session || row.session === session) ?? []
  const [confirmation, confirm] = useState<Instance[]>()
  const [outcomes, display] = useState<Outcome[]>([])
  const [problem, warn] = useState<string>()
  const [busy, setBusy] = useState(false)
  const [check, requireCheck] = useState(false)
  const submitting = useRef(false)
  const navigation = useContext(RoleNavigation)
  async function reload() {
    if (!confirmation || submitting.current || !ready) return
    submitting.current = true
    setBusy(true)
    warn(undefined)
    display([])
    try {
      const results = await rpc<ReloadResult[]>('roles/reload', {
        team, member, targets: confirmation.map(({ session, expected }) => ({ session, expected })),
      })
      const list = confirmation.map((row, index) => ({ row, result: results[index] }))
      display(list)
      const next = list[0]?.result.new_session
      if (session && next) {
        toast.success('已重载角色，正在打开空白会话。' + (list[0].row.assignment ? '原分派已中断。' : ''))
        replaced?.(next)
      }
    } catch (err) {
      warn(explain(err) + '。请先核对实际运行实例，确认后再操作。')
      requireCheck(true)
    } finally {
      submitting.current = false
      setBusy(false)
      confirm(undefined)
      for (const row of confirmation) {
        if (row.task) reloadResource('task:' + row.task)
        if (row.scenario !== 'memory_curator') reloadResource('session:' + row.session)
      }
      if (confirmation.some(row => row.scenario === 'direct')) void loadDirect()
      reloadResource('board')
      window.dispatchEvent(new Event('banzi:roles-changed'))
      changed?.()
    }
  }
  async function reconcile() {
    setBusy(true)
    try {
      await rpc('memory/reconcile', { team })
      display([])
      toast.success('已核对档案，请在记忆工作台手动启动管理员。')
      changed?.()
      refresh()
    } catch (err) { warn(explain(err)) }
    finally { setBusy(false) }
  }
  const disabled = busy || !ready || check || !!error || listing.loading
  const body = <div className="stack instance-list">
    <div className="row wrap spread">
      <strong>运行实例{rows && ' · ' + targets.length}</strong>
      <div className="row wrap">
        <Button disabled={busy || !ready} onClick={() => { refresh(); requireCheck(false); warn(undefined) }}>
          <RefreshCw size={14}/>{check ? '核对实例' : '刷新'}</Button>
        {!session && !!targets.length && <Button disabled={disabled || targets.some(row => !row.expected)}
          onClick={() => confirm(targets)}>全部重载</Button>}
      </div>
    </div>
    <Problem message={problem || error} />
    {!error && !targets.length && <p className="muted small">{rows ? '当前没有运行实例。' : '正在读取运行实例…'}</p>}
    {targets.map(row => <div className="stack role-line" key={row.session}>
      <Target row={row} />
      {row.issues.map((issue, i) => <p className="notice warning" key={i}>{issue.message}</p>)}
      {!!row.changes.length && <details className="detail"><summary>查看差异</summary><Differences row={row} /></details>}
      <div className="row wrap">
        {row.needs_reload === null && <Button onClick={() => { close?.(); navigation.repair(team) }}>修复配置</Button>}
        {!session && <Button onClick={() => navigation.open(team, row)}>打开会话</Button>}
        <Button disabled={disabled || !row.expected} onClick={() => confirm([row])}>重载角色</Button>
      </div>
    </div>)}
    {outcomes.map(({ row, result }) => <div className={'notice stack ' + (result.status === 'reloaded' ? '' : 'warning')}
      role="status" key={row.session}>
      <strong>{row.session} · {{ reloaded: '已重载', rejected: '本次未停止原实例', start_failed: '原实例已停止，未能启动新会话' }[result.status]}</strong>
      {result.status === 'start_failed' && result.error?.code !== 'archive_error' && <p>当前没有新会话，档案和工作文件已保留。请核对现场后手动启动。</p>}
      {result.status !== 'rejected' && row.assignment && <p>分派 {row.assignment} 因角色重载中断。</p>}
      {result.error && <p>{result.error.message}{result.error.code === 'stale_target' && ' 请重新查看差异并确认。'}</p>}
      {row.scenario === 'memory_curator' && result.error?.code === 'archive_error' && <Button disabled={busy || !ready} onClick={reconcile}>重新核对档案</Button>}
      {!session && result.new_session && <Button onClick={() => navigation.open(team, { ...row, session: result.new_session! })}>
        打开新会话 {result.new_session}</Button>}
    </div>)}
  </div>
  const name = team + ' / ' + member
  if (confirmation) return <Modal key="confirm" title={'重载角色 · ' + name} close={() => { if (!busy) confirm(undefined) }}>
      <div className="stack">
        {confirmation.map(row => <section key={row.session} className="stack role-line">
          <Target row={row} /><Differences row={row}/>
          {!!(row.turn || row.assignment) && <strong className="text-danger">当前工作将立即中断，已经执行的操作可能已产生结果。</strong>}
        </section>)}
        <p>保留原对话档案、任务看板和工作文件。新会话清空上下文与临时设置，审批、排队消息和未发草稿不会转入。请重新发送消息或派卡。</p>
        <div className="row actions wrap">
          <Button data-return="true" disabled={busy} onClick={() => confirm(undefined)}>取消</Button>
          <Button variant="danger" disabled={busy || !ready} onClick={reload}>{busy ? '正在重载…' : '确认停止并重载'}</Button>
        </div>
      </div>
    </Modal>
  return close ? <Modal key="inspect" title={name} close={() => { if (!busy) close() }}>{body}</Modal> : body
}

interface SessionTarget {
  team: string; member: string; session: string; turn?: string
  replaced?: (id: string) => void; changed?: () => void
}
const Inspect = createContext<(target: SessionTarget) => void>(() => {})

// 等待响应期间旧会话可能已经卸载，弹窗在工作台层持有，直到收到逐项结果。
export function SessionDialogs({ children }: { children: ReactNode }) {
  const [target, inspect] = useState<SessionTarget>()
  return <Inspect.Provider value={inspect}>
    {children}
    {target && <SessionDialog key={target.session} target={target} close={() => inspect(undefined)} />}
  </Inspect.Provider>
}

function SessionDialog({ target, close }: { target: SessionTarget; close: () => void }) {
  const listing = useInstances(target.team, target.member, true)
  return <Instances listing={listing} session={target.session} changed={target.changed} close={close}
    replaced={id => { close(); target.replaced?.(id) }} />
}

export function SessionReload({ menu, beforeOpen, ...target }: SessionTarget & {
  menu?: boolean; beforeOpen?: () => void
}) {
  const { team, member, session, turn } = target
  const listing = useInstances(team, member, true, turn)
  const row = listing.rows?.find(item => item.session === session)
  const inspect = useContext(Inspect)
  if (!row && !listing.error) return null
  const badge = row?.needs_reload === null ? '配置异常' : row?.needs_reload ? '待重载' : ''
  const label = menu ? member + ' 成员菜单' : '重载角色'
  return <Button variant="ghost" className={'session-reload' + (badge ? ' pending' : '')} aria-label={label}
    aria-haspopup="dialog" title={badge || label} onClick={() => { beforeOpen?.(); inspect(target) }}>
    {menu ? <MoreHorizontal size={16} /> : <RefreshCw size={14} />}{badge || (member === 'memory_curator' ? label : '')}
  </Button>
}
