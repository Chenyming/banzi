import { RpcError } from '../protocol/connection'
import { Command, ProcessBlock, ProcessText, TurnActivity } from './activity'
import { MemoryReferences } from '../memory/references'
import { MemoryNavigation } from '../memory/hooks'
import { SessionMaterials } from '../memory/handoff'
import { turnActivity, foldReferences } from '../protocol/transcript'
import { Mailbox } from './delivery'
import { useVirtualizer } from '@tanstack/react-virtual'
import { Bot, ChevronDown, GitBranch, LayoutGrid, Maximize2, Minimize2, Pencil, Send, Square, Terminal } from 'lucide-react'
import { memo, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { toast } from 'sonner'
import type { Row } from '../protocol/transcript'
import type { Assignment, Attention, ModelInfo, Session, Settings, Task } from '../protocol/types'
import { SessionReload } from './role-instances'
import { openResource, olderHistory, refreshSession, reloadResource, rpc, useData } from '../store'
import { AttentionCard } from './attention'
import type { AttentionActions } from './attention'
import { DiffView } from './changes'
import { display, pathFrom, PathChip, RichText } from './content'
import { parseDiff } from '../protocol/diff'
import { Blank, Button, clock, dollars, explain, IconButton, Modal, Picker, Problem, Status, terminalAssignment } from './ui'

const actorLabel = { me: '我', superagent: 'superagent', system: '系统', agent: 'Agent' }
const noRows: Row[] = []
const scrollPositions = new Map<string, number>()
const usageFormat = Intl.NumberFormat('zh-CN', { notation: 'compact', maximumFractionDigits: 1 })

function getDraft(key: string) {
  try { return localStorage.getItem(key) ?? '' } catch { return '' }
}
function saveDraft(key: string, text: string) {
  try {
    if (text) localStorage.setItem(key, text)
    else localStorage.removeItem(key)
  } catch { /* 页面仍保留输入。 */ }
}

function pathValues(input: unknown, cwd?: string): string[] {
  if (!input || typeof input !== 'object') return []
  if (Array.isArray(input)) return input.flatMap(value => pathValues(value, cwd))
  return Object.entries(input).flatMap(([key, value]) => {
    if (/^(path|file|filename|file_path|filePath|filepath|workdir|cwd|directory)$/i.test(key) && typeof value === 'string') {
      const path = pathFrom(value, cwd)
      return path ? [path] : []
    }
    if (/^(paths|files)$/i.test(key) && Array.isArray(value)) {
      return value.flatMap(path => typeof path === 'string' ? [pathFrom(path, cwd)].filter((p): p is string => !!p) : pathValues(path, cwd))
    }
    return pathValues(value, cwd)
  })
}

function filePaths(paths: (string | undefined)[], cwd: string | undefined, open: (path: string) => void) {
  const resolved = paths.flatMap(value => {
    const path = value && pathFrom(value, cwd)
    return path ? [path] : []
  })
  return [...new Set(resolved)].map(path => <PathChip key={path} path={path} open={open} />)
}

const EventRow = memo(function EventRow({ row, team, identity, thinking, current, cwd, taskDir, actions, attached, attention }: {
  row: Row; team?: string; identity: string; thinking: boolean; current: boolean; cwd?: string; taskDir?: string; actions: AttentionActions
  attached?: Attention[]; attention?: Attention
}) {
  const { event, source, ts } = row.frame
  const navigate = useContext(MemoryNavigation)
  const memory = (target: import('../memory/model').Target) => { if (team) navigate(team, { target }) }
  switch (event.type) {
    case 'memory_reference':
      return <MemoryReferences entries={row.references ?? [event]} open={memory} />
    case 'user_message':
    case 'assistant_delta': {
      const label = actorLabel[source]
      return <div className={`message ${source}`}>
        <div className="message-meta row">
          {(source === 'agent' || source === 'superagent') && <Bot size={16} aria-hidden />}
          <span className={`actor ${source}`}>{label}</span><time dateTime={ts}>{clock(ts)}</time>
        </div>
        <RichText text={event.text} cwd={cwd} open={actions.openFile} memory={memory} />
        {event.type === 'user_message' && filePaths(event.attachments?.map(item => item.path) ?? [], cwd, actions.openFile)}
      </div>
    }
    case 'thought_delta':
      return <ProcessBlock kind="thought" identity={identity} header={<>
        <span className={thinking ? 'brand' : ''}>{thinking ? '思考中' : '思考过程'}</span>
        <small className="muted">{event.text.length} 字符</small>
      </>}>
        <ProcessText><RichText text={event.text} cwd={cwd} open={actions.openFile} /></ProcessText>
      </ProcessBlock>
    case 'tool_call_started':
    case 'tool_call_updated': {
      const input = event.type === 'tool_call_started' ? event.input : event.origin?.input
      const command = (input as { command?: string } | undefined)?.command
      const title = event.title ?? (event.type === 'tool_call_updated' ? event.origin?.name : event.name) ?? '工具调用'
      const progress = event.type === 'tool_call_updated' ? event : undefined
      const pending = attached?.find(item => !item.resolution)
      const state = pending ? pending.kind === 'permission' ? 'permission' : 'waiting_for_input'
        : progress?.status && progress.status !== 'running' ? progress.status : current ? 'running' : 'unconfirmed'
      const output = progress?.output_delta
      const count = output ? output.trimEnd().split('\n').length : 0
      const paths = [...pathValues(input, cwd), ...(progress?.diff ?? []).map(item => item.path), progress?.log_path]
      return <div className="stack">
        <ProcessBlock kind="tool" identity={identity} header={<>
          <Terminal size={14} aria-hidden /><code className="ellipsis" title={title}>{title}</code>
          {count > 0 && <small className="muted">{count} 行输出</small>}
          {progress?.exit_code != null && <small className="mono">exit {progress.exit_code}</small>}
          <Status state={state} />
        </>}>
          {typeof command === 'string' && <Command text={command} />}
          {typeof command !== 'string' && input != null && <pre className="payload">{display(input)}</pre>}
          {output ? <ProcessText><pre>{output}</pre></ProcessText> : state === 'running' && <small className="muted">等待工具返回</small>}
          {progress?.result_summary && state !== 'failed' && <p>{progress.result_summary}</p>}
          {filePaths(paths, cwd, actions.openFile)}
          {progress?.diff?.flatMap(item => item.patch ? parseDiff(item.patch, item.path) : []).map((file, index) => <DiffView key={index} file={file} />)}
        </ProcessBlock>
        {state === 'failed' && progress?.result_summary && <p className="danger">{progress.result_summary}</p>}
        {attached?.map(item => <AttentionCard key={item.id} item={item} inline actions={actions} />)}
      </div>
    }
    case 'attention_ref':
      return attention ? <AttentionCard item={attention} inline actions={actions} />
        : <div className="event-card"><strong>{event.summary}</strong>
          {event.resolution ? <span className="muted"> · {event.resolution.by} 已处理 · {event.resolution.choice}</span> : <Status state={event.status} />}
        </div>
    case 'assignment_brief':
      return <div className="event-card stack">
        <strong>分派说明</strong><RichText text={event.brief} cwd={event.workdir} open={actions.openFile} />
        {event.criteria && <><strong>验收标准</strong><RichText text={event.criteria} cwd={event.workdir} open={actions.openFile} /></>}
        <code className="muted">工作目录 {event.workdir}</code>
        {event.continue_of && <small className="muted">续接之前的分派</small>}
      </div>
    case 'member_report':
      return <div className="event-card stack">
        <span className="row"><strong>成员上报</strong><Status state={event.status} /></span>
        <RichText text={event.summary} cwd={cwd} open={actions.openFile} />
        {filePaths(event.artifacts ?? [], taskDir && `${taskDir}/artifacts`, actions.openFile)}
        {event.result != null && <details className="detail"><summary>结构化结果</summary><pre className="payload">{display(event.result)}</pre></details>}
      </div>
    case 'delegate_envelope_updated':
      return <div className="event-card stack">
        <span className="row"><strong>委派请求</strong><code>{event.kind === "handoff" ? "独立移交" : "请求协助"}</code><Status state={event.status} /></span>
        {event.executor_member && <span className="muted">{event.executor_member}</span>}
        {event.summary && <p>{event.summary}</p>}{filePaths([event.log_path, ...event.refs ?? []], taskDir, actions.openFile)}{filePaths(event.artifacts ?? [], taskDir && `${taskDir}/artifacts`, actions.openFile)}
      </div>
    case 'plan_updated':
      return <div className="event-card stack"><strong>当前计划</strong>
        {event.entries.map(item => <div className="row" key={item.id}><Status state={item.status} />{item.title}</div>)}
      </div>
    case 'turn_completed':
      return <div className="event-card row"><Status state={event.reason} /><span>{event.error ?? '轮次结束'}</span></div>
    default:
      return <div className="event-card muted">会话更新 · {event.type}</div>
  }
})

const settingsLabels: Record<keyof Settings, string> = { model: '模型', mode: '权限模式', thinking: '思考强度' }

export function MemberSessionActions({ session, onReopen }: {
  session: Session; onReopen: (id: string) => void
}) {
  const ready = useData(s => s.connection.phase === 'ready')
  const busyMember = session.reopen_blocked || session.turn !== 'idle'
  const [request, setRequest] = useState<'close' | 'reopen'>()
  const [busy, setBusy] = useState(false)
  if (session.role !== 'direct' || session.task !== null) return null

  async function change(action: 'close' | 'reopen') {
    setBusy(true)
    try {
      const next = await rpc<Session>(`sessions/${action}`, { session: session.id })
      if (action === 'reopen') onReopen(next.id)
      else await refreshSession(session.id)
    } catch (error) {
      toast.error(explain(error))
      reloadResource('board')
    } finally {
      setBusy(false)
      setRequest(undefined)
    }
  }
  function choose(action: 'close' | 'reopen') {
    setRequest(action)
  }
  return <>
    {session.status === 'active' && <Button disabled={!ready || busy}
      title="关闭会话，保留只读历史"
      onClick={() => choose('close')}>关闭会话</Button>}
    {session.role === 'direct' && <Button disabled={!ready || busy || busyMember} title={busyMember ? '该成员尚未空闲' : '在原工作区开启空上下文的会话'}
      onClick={() => choose('reopen')}>新开会话</Button>}
    {request && <Modal title={request === 'close' ? '关闭会话' : '新开会话'} close={() => setRequest(undefined)}>
      <div className="stack">
        <p>{session.turn !== 'idle' && '当前轮次将中断。'}旧会话归档后可只读回看。工作区和未提交改动会保留，输入草稿留在原会话，不带入新会话。</p>
        <div className="row actions">
          <Button onClick={() => setRequest(undefined)}>取消</Button>
          <Button variant="primary" disabled={busy || (request === 'reopen' && busyMember)}
            onClick={() => void change(request)}>确认</Button>
        </div>
      </div>
    </Modal>}
  </>
}

export const SessionPanel = memo(function SessionPanel({ id, title, assignment, task, actions, expanded, focus, metadata, onReopen, collapsed, toggle }:  {
  id: string; title?: string; assignment?: Assignment; task?: Task; actions: AttentionActions
  collapsed?: boolean; toggle?: () => void
  expanded?: boolean; focus?: () => void; metadata?: Session; onReopen?: (id: string) => void
}) {
  const view = useData(state => state.sessions[id])
  const connected = useData(state => state.connection.phase === 'ready')
  const serverId = useData(state => state.connection.hello?.server_id)
  const error = useData(state => state.errors[`session:${id}`])
  const initialSnapshot = useData(state => state.direct[id])
  const allAttention = useData(state => state.attention)
  const attention = useMemo(() => Object.values(allAttention).filter(item => item.session === id && ['permission','question'].includes(item.kind)), [allAttention, id])
  const info = view?.info ?? initialSnapshot ?? metadata
  const direct = info?.role === 'direct' && !info.task
  const readOnly = info?.status === 'closed' || (!!info?.task && (!task || info.cycle !== task.cycle || !!task.ended_at))
  const rows = view?.stream.rows ?? noRows
  const draftKey = `banzi.draft:${serverId}:${id}`
  const [draft, setDraft] = useState(() => getDraft(draftKey))
  const [busy, setBusy] = useState(false)
  const [paging, setPaging] = useState(false)
  const [renaming, setRenaming] = useState(false)
  const [value, setValue] = useState('')
  const [jump, setJump] = useState(false)
  const scroll = useRef<HTMLDivElement>(null)
  const pinned = useRef(true)
  const restored = useRef(false)
  const anchor = useRef<{ key: string; offset: number } | undefined>(undefined)
  const [fresh, setFresh] = useState<string>()
  const [sending, setSending] = useState(false)
  type Catalog = { supported: boolean; models: ModelInfo[]; set_model:boolean; set_thinking:boolean }
  const [catalog, setCatalog] = useState<Catalog>()
  // 工作区会保留折叠和隐藏的会话，首次可见时才请求适配器。
  const panel = useRef<HTMLElement>(null)
  const [seen, setSeen] = useState(false)
  useEffect(() => {
    if (collapsed || seen || !panel.current) return
    const observer = new IntersectionObserver(entries => {
      if (entries.some(entry => entry.isIntersecting)) setSeen(true)
    })
    observer.observe(panel.current)
    return () => observer.disconnect()
  }, [collapsed, seen])
  const [catalogError, setCatalogError] = useState('')
  const currentModel = info?.settings.model
  const levels = catalog?.models.find(m => m.id === currentModel)?.thinking_levels
  const invalidLevel = !!info?.capabilities?.set_thinking && !!info?.settings.thinking && !!levels?.length && !levels.includes(info.settings.thinking)
  useEffect(() => {
    setCatalog(undefined)
    setCatalogError('')
    if (!seen || !connected || !info || readOnly) return
    let current = true
    void rpc<Catalog>('sessions/models', { session: id }).then(data => {
      if (!current) return
      setCatalog(data)
      if (!data.supported || !data.models.length) setCatalogError(data.supported ? '没有可用模型' : '适配器不支持枚举模型')
    }, error => { if (current) setCatalogError(explain(error)) })
    return () => { current = false }
  }, [connected, id, info?.status, serverId, seen, readOnly])

  useEffect(() => openResource(`session:${id}`), [id])
  const attentionById = useMemo(() => new Map(attention.map(item => [item.id, item])), [attention])
  const attachedByRow = useMemo(() => {
    const byRow = new Map<string, Attention[]>()
    if (!attention.length) return byRow
    const tools = new Map<string, Row[]>()
    const references = new Map<string, Row>()
    for (const row of rows) {
      const { event } = row.frame
      if (event.type === 'attention_ref') references.set(event.attention_id, row)
      if (event.type !== 'tool_call_started' && event.type !== 'tool_call_updated') continue
      const matches = tools.get(event.call_id) ?? []
      matches.push(row)
      tools.set(event.call_id, matches)
    }
    for (const item of attention) {
      const call = item.payload?.tool_call_id
      if (typeof call !== 'string') continue
      const candidates = tools.get(call)
      const reference = references.get(item.id)
      const matchingTurn = reference?.frame.turn_id && candidates?.find(row => row.frame.turn_id === reference.frame.turn_id)
      const target = reference?.frame.turn_id ? matchingTurn : candidates?.length === 1 ? candidates[0] : undefined
      if (!target) continue
      const existing = byRow.get(target.key) ?? []
      byRow.set(target.key, [...existing, item])
    }
    return byRow
  }, [rows, attention])
  const visibleRows = useMemo(() => {
    const folded = foldReferences(rows, view?.stream.deliveryStates)
    if (!attachedByRow.size) return folded
    const attachedIds = new Set([...attachedByRow.values()].flatMap(items => items.map(item => item.id)))
    return folded.filter(row => row.frame.event.type !== 'attention_ref' || !attachedIds.has(row.frame.event.attention_id))
  }, [rows, attachedByRow, view?.stream.deliveryStates])
  const virtual = useVirtualizer({
    count: visibleRows.length,
    getScrollElement: () => scroll.current,
    estimateSize: () => 92,
    getItemKey: index => visibleRows[index]?.key ?? index,
    overscan: 6,
  })

  function end() {
    const element = scroll.current
    if (!element?.clientHeight) return
    if (visibleRows.length) virtual.scrollToIndex(visibleRows.length - 1, { align: 'end' })
    element.scrollTop = element.scrollHeight
  }

  useLayoutEffect(() => {
    const element = scroll.current
    if (!visibleRows.length || !element?.clientHeight) return
    if (!restored.current) {
      restored.current = true
      const previous = scrollPositions.get(draftKey)
      if (previous !== undefined) element.scrollTop = previous
      else end()
    } else if (anchor.current) {
      const index = visibleRows.findIndex(row => row.key === anchor.current?.key)
      if (index >= 0) {
        const offset = anchor.current.offset
        virtual.scrollToIndex(index, { align: 'start' })
        element.scrollTop += offset
      }
      anchor.current = undefined
    } else if (pinned.current) end()
  }, [visibleRows, draftKey, virtual])

  useEffect(() => {
    const element = scroll.current
    if (!element) return
    const observer = new ResizeObserver(() => {
      if (pinned.current && element.clientHeight) element.scrollTop = element.scrollHeight
    })
    observer.observe(element)
    if (element.firstElementChild) observer.observe(element.firstElementChild)
    return () => observer.disconnect()
  }, [visibleRows.length > 0])

  async function historyPage() {
    if (paging || !connected || view?.before == null) return
    setPaging(true)
    try {
      const y = scroll.current?.scrollTop ?? 0
      const first = virtual.getVirtualItems().find(item => item.end > y)
      if (first) anchor.current = { key: String(first.key), offset: y - first.start }
      await olderHistory(id)
    } catch (error) { anchor.current = undefined; toast.error(explain(error)) } finally { setPaging(false) }
  }

  const available = !!info && !readOnly && !info.input_blocked && (
    direct || info.status === 'dormant' || !!info.capabilities || !!assignment && !terminalAssignment(assignment.state)
  )
  async function send(allowFresh = false) {
    if (!draft.trim() || busy || !connected || !available || invalidLevel) return
    const text = draft
    setBusy(true)
    setSending(true)
    setFresh(undefined)
    try {
      const expected = info?.role === 'member' ? (assignment && !terminalAssignment(assignment.state) ? assignment.id : '') : undefined
      await rpc('sessions/prompt', { session: id, content: [{ type: 'text', text }], allow_fresh: allowFresh, expected_assignment: expected })
      setDraft(current => {
        if (current !== text) return current
        saveDraft(draftKey, '')
        return ''
      })
      if (turn !== 'idle') toast.success('消息已提交，等待下一轮')
      pinned.current = true
      end()
    } catch (error) {
      if (error instanceof RpcError && (error.data as {fresh_required?:boolean})?.fresh_required) setFresh(error.message)
      else toast.error(explain(error))
    } finally { setBusy(false); setSending(false) }
  }

  async function control(method: string, params: object = {}, update = true) {
    try {
      await rpc(method, { session: id, ...params })
      if (update) await refreshSession(id)
      return true
    } catch (error) { toast.error(explain(error)); return false }
  }

  async function persistSetting(setting: keyof Settings, text: string) {
    if (busy || !text.trim()) return
    setBusy(true)
    try {
      await control(`sessions/set_${setting}`, { [setting]: text.trim() })
    } finally { setBusy(false) }
  }

  function setting(k: keyof Settings) {
    const current = info?.settings[k]
    if (k !== 'mode') {
      if (k === 'thinking' && !levels?.length) {
        const hint = levels ? '该模型不支持思考强度' : '暂未提供思考强度列表'
        return <span key={k} title={catalogError || hint}>
          <Picker label={settingsLabels[k]} disabled value="" options={[]} change={() => {}}
            placeholder={levels ? '不支持思考强度' : current || (catalog ? '暂未提供列表' : settingsLabels[k])} />
        </span>
      }
      const options = k === 'model' ? (catalog?.models ?? []).map(m => ({value:m.id, label:m.label || m.id})) : (levels ?? []).map(value => ({value, label:value}))
      const unsupported = !options.length
      if (current && !options.some(o => o.value === current) && !(k === 'thinking' && invalidLevel)) options.unshift({value:current, label:current})
      const disabled = !connected || busy || info?.turn !== 'idle' || !info?.capabilities?.[`set_${k}`] || unsupported || !catalog?.[`set_${k}`]
      return <span key={k} title={catalogError || (unsupported ? '暂无可选项' : settingsLabels[k])}>
        <Picker label={settingsLabels[k]} value={k === 'thinking' && invalidLevel ? '' : current ?? ''} options={options}
          disabled={disabled} change={value => void persistSetting(k, value)} />
      </span>
    }
    const modes = info?.permission_modes
    if (!info?.capabilities?.set_mode || !modes?.length) {
      const hint = info?.mode_reason || (info?.capabilities?.set_mode && !modes
        ? '适配器未提供权限模式列表' : '当前会话不可切换权限模式')
      return (current || info?.capabilities?.set_mode) && <span key={k} className="badge muted mono"
        title={hint} aria-label={`权限模式 ${current || '未知'}，${hint}`}>{current || '权限模式未知'}</span>
    }
    const options = modes.map(value => ({ value, label: value + ' · 仅当前会话', disabled: false }))
    if (current && !modes.includes(current)) {
      options.unshift({ value: current, label: current + '（当前生效）', disabled: true })
    }
    return <Picker key={k} label={settingsLabels[k]} value={current ?? ''} disabled={!connected || busy}
      placeholder="权限模式 · 仅当前会话" options={options} change={value => void persistSetting(k, value)} />
  }

  const turn = info?.turn ?? 'idle'
  const pendingInput = attention.find(item => !item.resolution && (item.kind === 'permission' || item.kind === 'question'))
  const waiting = pendingInput && (pendingInput.kind === 'permission' ? '等待审批' : '等待回答')
  const activity = useMemo(() => view?.stream && info?.status !== 'closed' ? turnActivity(view.stream, turn, waiting) : undefined,
    [view?.stream, turn, waiting, info?.status])
  const used = view?.stream.turnUsage?.context_used ?? view?.stream.totalUsage?.context_used
  const windowSize = view?.stream.turnUsage?.context_window ?? view?.stream.totalUsage?.context_window
  const percent = used != null && windowSize ? Math.round(100 * used / windowSize) : undefined
  const total = view?.stream.totalUsage?.cost_usd
  const cost = view?.stream.turnUsage?.cost_usd
  const driven = task?.driver ?? info?.driver
  const name = title ?? info?.title ?? id
  const superagent = info?.role === 'superagent' || title === 'superagent'

  return <section ref={panel} className={`card session-panel ${collapsed ? 'collapsed-session' : ''}`} aria-label={`${name} 会话`}>
    <div className="session-head stack">
      <div className="row spread wrap min-zero">
        <div className="session-title row min-zero">
          {toggle ? <IconButton label={collapsed ? "展开会话" : "折叠会话"} aria-expanded={!collapsed} onClick={toggle}>
            <ChevronDown size={15} className={collapsed ? "collapsed-chevron" : undefined} />
          </IconButton> : <span className="session-emblem"><Bot size={19} aria-hidden /></span>}
          <h2 className="ellipsis" title={name}>{name}</h2>
          {info && <Status state={info.status !== 'active' ? info.status : superagent && turn === 'idle' && info.capabilities ? 'online' : turn} />}
        </div>
        <div className="session-actions row wrap right">
          <span tabIndex={0} className="usage-ring" style={{ '--usage-share': `${Math.min(percent ?? 0, 100)}%` } as React.CSSProperties}
            aria-label={percent === undefined ? '暂无上下文统计' : `上下文窗口占用 ${percent}%`}>
            <span role="tooltip">{percent === undefined ? '暂无上下文统计' : `上下文 ${usageFormat.format(used!)} / ${usageFormat.format(windowSize!)} · ${percent}%`}</span>
          </span>
          {info && !collapsed && <SessionMaterials session={info} rows={rows} older={view?.before != null && !paging ? () => void historyPage() : undefined} />}
          {info && onReopen && !readOnly && info.status === 'active' && <SessionReload key={info.id} team={info.team}
            member={info.member} session={info.id} turn={turn} replaced={onReopen} />}
          {info && onReopen && <MemberSessionActions session={info} onReopen={onReopen} />}
          {direct && !readOnly && <IconButton label="重命名对话" disabled={!connected} onClick={() => { setValue(info.title); setRenaming(true) }}><Pencil size={15} /></IconButton>}
          {focus && <IconButton label={expanded ? '返回总览' : '放大会话'} onClick={focus}>{expanded ? <Minimize2 size={16} /> : <Maximize2 size={16} />}</IconButton>}
        </div>
      </div>
      {info && !collapsed && <>
        <div className="session-meta row wrap">
          {direct && <><strong>{info.team} / {info.member}</strong><span className="separator" /></>}
          <code title={location.host}>{location.host}</code><span className="separator" />
          <code className="ellipsis" title={info.cwd}>{info.cwd}</code>
          {assignment?.branch && <><span className="separator" /><span className="row"><GitBranch size={13} /><code>{assignment.branch}</code></span></>}
        </div>
        {task && <div className="session-ownership row spread wrap">
          <span>{readOnly ? '历史会话 · 只读' : superagent ? driven === 'me' ? '手动 (me) · 仅响应我的对话' : '自动派发 · 可直接发消息'
            : info.taken_over ? '会话已接管' : driven === 'me' ? '手动 (me) · 直连成员' : '自动派发 · 可直连或接管'}</span>
          {info.role === 'member' && !readOnly && (info.taken_over || driven !== 'me') && <Button disabled={!connected} onClick={() => void control(info.taken_over ? 'sessions/hand_back' : 'sessions/take_over')}>{info.taken_over ? '交回会话' : '接管会话'}</Button>}
        </div>}
      </>}
    </div>
    <div className="session-body" hidden={collapsed}>
    <Problem message={error} retry={connected ? () => reloadResource(`session:${id}`) : undefined} />
    {view?.before != null && <Button className="history-button" variant="ghost" disabled={paging || !connected} onClick={() => void historyPage()}>{paging ? '加载中…' : '加载更早的记录'}</Button>}
    <div className="session-scroll" ref={scroll} role="log" aria-live="off" aria-relevant="additions" aria-label="会话消息" onScroll={event => {
      const element = event.currentTarget
      if (!element.clientHeight) return
      pinned.current = element.scrollHeight - element.clientHeight - element.scrollTop < 92
      setJump(!pinned.current)
      if (pinned.current) scrollPositions.delete(draftKey)
      else scrollPositions.set(draftKey, element.scrollTop)
    }}>
      {visibleRows.length ? <div className="virtual-rows" style={{ height: virtual.getTotalSize() }}>
        {virtual.getVirtualItems().map(item => {
          const row = visibleRows[item.index]
          const event = row.frame.event
          return <div className="virtual-row" key={item.key} data-index={item.index} ref={virtual.measureElement} style={{ transform: `translateY(${item.start}px)` }}>
            <EventRow row={row} team={info?.team} identity={`${draftKey}:${row.key}`}
              thinking={connected && activity?.thoughtSeq === row.frame.seq}
              current={connected && turn !== 'idle' && row.frame.turn_id === activity?.turn}
              cwd={info?.cwd} taskDir={task?.task_dir} actions={actions}
              attached={attachedByRow.get(row.key)} attention={event.type === 'attention_ref' ? attentionById.get(event.attention_id) : undefined} />
          </div>
        })}
      </div> : activity || busy ? null : <Blank>{view?.loaded ? (readOnly ? '这段会话仅供查看。' : '发送消息即可开始对话。') : error ? '会话暂不可用。' : '正在加载会话…'}</Blank>}
    </div>
    {jump && <Button className="jump-bottom" onClick={() => { pinned.current = true; end() }}><ChevronDown size={14} />最新消息</Button>}
    <TurnActivity activity={activity} connected={connected} sending={sending} waking={sending && info?.status === 'dormant'} />
    <Problem message={view?.turnNotice?.error} />
    {fresh && <Modal title="无法恢复原上下文" close={() => setFresh(undefined)}>
      <p>{fresh}</p><p>原有历史和工作树保留。新上下文不会继承此前的对话。</p>
      <div className="row actions"><Button onClick={() => setFresh(undefined)}>取消</Button>
      <Button variant="primary" onClick={() => void send(true)}>使用新上下文发送</Button></div>
    </Modal>}
    <form className="composer" onSubmit={event => { event.preventDefault(); void send() }}>
      {info?.role === 'member' && available && (!assignment || terminalAssignment(assignment.state)) && <small className="muted">{info.status === 'dormant' ? '发送后自动唤醒 · ' : ''}可修改当前工作树，不会自动建卡</small>}
      {invalidLevel && <small className="warning">请选择当前模型支持的思考强度</small>}
      {catalogError && <small className="muted">{catalogError}</small>}
      <textarea value={draft} rows={2} disabled={!available && !!info} aria-label={`发消息给 ${name}`} placeholder={available || !info ? '输入消息…' : info?.input_blocked || '会话当前为只读'}
        onChange={event => { setDraft(event.target.value); saveDraft(draftKey, event.target.value) }}
        onKeyDown={event => {
          if (event.key === 'Enter' && !event.shiftKey && !event.nativeEvent.isComposing) {
            event.preventDefault()
            void send()
          }
        }} />
      <div className="composer-footer row spread wrap">
        <div className="row wrap settings">{info?.mode_reason && <small className="muted" title={info.mode_reason}>{info.mode_reason}</small>}{!readOnly && (['model', 'thinking', 'mode'] as const).map(setting)}</div>
        <div className="row wrap composer-actions">
          {(cost != null || total != null) && <span className="mono small muted" title="本轮 / 累计费用">{cost != null && dollars(cost)}{cost != null && total != null && ' / '}{total != null && dollars(total)}</span>}
          {!readOnly && turn !== 'idle' && (info?.capabilities?.cancel || info?.capabilities?.resume) &&
            <IconButton label="停止当前轮次" variant="outline" disabled={!connected} onClick={() => void control('sessions/cancel', {}, false)}><Square size={14} /></IconButton>}
          <Button variant="primary" type="submit" disabled={!connected || !available || !draft.trim() || busy || invalidLevel} title="Enter 发送，Shift + Enter 换行">
            <Send size={15} />{busy ? '发送中…' : turn === 'idle' ? '发送' : '排队发送'}
          </Button>
        </div>
      </div>
    </form>
    </div>
    {renaming && <Modal title="重命名对话" close={() => setRenaming(false)}>
      <form className="stack" onSubmit={async event => {
        event.preventDefault()
        if (!value.trim() || !connected || busy) return
        setBusy(true)
        try { if (await control('sessions/rename', { title: value.trim() })) setRenaming(false) } finally { setBusy(false) }
      }}>
        <label>对话名称<input value={value} onChange={event => setValue(event.target.value)} required autoFocus /></label>
        <div className="row actions"><Button type="submit" variant="primary" disabled={!value.trim() || !connected || busy}>保存</Button></div>
      </form>
    </Modal>}
  </section>
})

export function Agents({ tree, selected, select, start, actions, sidebar, divider, tools, conversations, remember }: {
  tree: import('../protocol/types').TaskTree; selected?: string; select: (id?: string) => void; actions: AttentionActions
  start?: (member: string) => void; sidebar: boolean; divider: React.ReactNode; tools: React.ReactNode
  conversations: React.RefObject<HTMLDivElement | null>; remember: (top: number) => void
}) {
  const views = useData(s => s.sessions)
  const [fold, setFold] = useState<Record<string, boolean>>({})
  const { task, assignments } = tree
  const sessions = [...tree.sessions].sort((a, b) => Number(b.id.slice(2)) - Number(a.id.slice(2)))
  const latest = new Map<string, Session>()
  for (const session of sessions) if (session.cycle === task.cycle && !latest.has(session.member)) latest.set(session.member, session)
  const chosen = sessions.find(session => session.id === selected)
  const names = [...new Set([
    'superagent',
    ...sessions.map(s => s.member),
    ...tree.eligible_members,
    ...assignments.map(a => a.member),
  ])]
  return <div className="workspace-agents" data-sidebar={sidebar}>
    {sidebar && <nav className="agent-sidebar" aria-label="Agent 列表">
      <div className="row spread"><strong>成员</strong><small>{names.length}</small></div>
      <Button variant="ghost" aria-current={!selected} onClick={() => select(undefined)}><LayoutGrid size={15} aria-hidden />总览</Button>
      {names.map(name => {
        const base = latest.get(name)
        const info = base && (views[base.id]?.info ?? base)
        const attention = tree.attention.filter(item => !item.resolution && ['permission','question'].includes(item.kind) && item.session === info?.id).length
        return <div className="member-actions" key={name}>
          <Button variant="ghost" title={name} aria-current={chosen?.member === name || selected === name} onClick={() => select(info?.id ?? name)}>
          <span className={`agent-dot ${attention ? 'waiting' : info?.turn === 'running' ? 'live' : ''}`} />
          <span className="ellipsis">{name}</span>
          <small className="right">{attention ? `${attention} 待处理` : info?.status === 'dormant' ? '休眠' : info?.status === 'closed' ? '已关闭' : info ? info.turn === 'idle' ? '空闲' : info.turn === 'running' ? '执行中' : '等待应答' : '待启动'}</small>
          </Button>
          {info?.status === 'active' && !task.ended_at && <SessionReload menu team={task.team} session={info.id}
            member={name} turn={info.turn} replaced={select} />}
        </div>
      })}
    </nav>}
    {sidebar && divider}
    <div className="workspace-conversations">
      <div className="row wrap workspace-chat-tools">{tools}</div>
      <div className={`workspace-chats ${selected ? 'focused' : ''}`} ref={conversations}
        onScroll={e => { if (e.currentTarget.clientHeight) remember(e.currentTarget.scrollTop) }}>
        <Mailbox tree={tree} />
        {names.map(name => {
          const active = latest.get(name)
          const info = chosen?.member === name ? chosen : active
          const show = !selected || selected === info?.id || selected === name
          const collapsed = !selected && (fold[name] ?? name === 'superagent')
          const history = sessions.filter(s => s.member === name)
          return <div hidden={!show} key={name} className="workspace-chat">
            {!!history.length && (!active || history.length > 1) && !!selected && <Picker label={`${name} 会话历史`} value={info?.id ?? ''}
                placeholder="选择历史会话" options={history.map(s => ({ value: s.id, label: `第 ${s.cycle} 次工作 · ${s.id === active?.id ? '当前会话' : '历史 · ' + new Date(s.updated_at).toLocaleString()}` }))} change={select} />}
            {info ? <>
              {info.cycle !== task.cycle && <div className="notice row spread">第 {info.cycle} 次工作 · 历史只读
                <Button onClick={() => select(active?.id ?? name)}>返回当前工作</Button></div>}
              <SessionPanel key={info.id} id={info.id} title={name} assignment={assignments.find(a => a.id === info.assignment)}
                task={task} metadata={info} actions={actions} expanded={!!selected} collapsed={collapsed}
                toggle={selected ? undefined : () => setFold(old => ({ ...old, [name]: !collapsed }))}
                focus={() => select(selected ? undefined : info.id)}
                onReopen={info.id === active?.id ? select : undefined} />
            </> : <div className="card padded row spread"><strong>{name}</strong>{start && (name === 'superagent' || tree.eligible_members.includes(name))
              ? <Button onClick={() => start(name)}>发起对话</Button> : <small>本次工作没有会话</small>}
              {!!history.length && <Button onClick={() => select(history[0].id)}>查看历史会话</Button>}</div>}
          </div>
        })}
      </div>
    </div>
  </div>
}
