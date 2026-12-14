import { Mailbox } from './delivery'
import { useVirtualizer } from '@tanstack/react-virtual'
import { Bot, ChevronDown, GitBranch, Maximize2, Minimize2, Pencil, Send, Square, Terminal } from 'lucide-react'
import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { toast } from 'sonner'
import type { Row } from '../protocol/transcript'
import type { Assignment, Attention, Session, Settings, Task } from '../protocol/types'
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

const EventRow = memo(function EventRow({ row, cwd, taskDir, legacyArtifacts, actions, attached, attention }: {
  row: Row; cwd?: string; taskDir?: string; legacyArtifacts?: boolean; actions: AttentionActions
  attached?: Attention[]; attention?: Attention
}) {
  const { event, source, ts } = row.frame
  switch (event.type) {
    case 'user_message':
    case 'assistant_delta': {
      const label = actorLabel[source]
      return <div className={`message ${source}`}>
        <div className="message-meta row"><span className={`actor ${source}`}>{label}</span><time>{clock(ts)}</time></div>
        <RichText text={event.text} cwd={cwd} open={actions.openFile} />
        {event.type === 'user_message' && filePaths(event.attachments?.map(item => item.path) ?? [], cwd, actions.openFile)}
      </div>
    }
    case 'thought_delta':
      return <details className="event-detail thought"><summary>思考过程 <span className="muted">· {event.text.length} 字符</span></summary>
        <RichText text={event.text} cwd={cwd} open={actions.openFile} />
      </details>
    case 'tool_call_started':
    case 'tool_call_updated': {
      const input = event.type === 'tool_call_started' ? event.input : event.origin?.input
      const command = (input as { command?: string } | undefined)?.command
      const title = event.title ?? (event.type === 'tool_call_updated' ? event.origin?.name : event.name) ?? '工具调用'
      const progress = event.type === 'tool_call_updated' ? event : undefined
      const state = attached?.some(item => !item.resolution) ? 'permission' : progress?.status ?? 'running'
      const paths = [...pathValues(input, cwd), ...(progress?.diff ?? []).map(item => item.path), progress?.log_path]
      return <div className="stack">
        <details className="event-detail tool" open={state === 'failed' || state === 'permission' ? true : undefined}>
          <summary><span className="row min-zero"><Terminal size={15} /><code className="ellipsis" title={title}>{title}</code></span>
            <span className="row"><Status state={state} />{progress?.exit_code !== undefined && <code className="small muted">exit {progress.exit_code}</code>}</span></summary>
          <div className="stack">
            {typeof command === 'string' && command !== title && <pre className="payload">{command}</pre>}
            {progress?.output_delta && <pre className="terminal-output">{progress.output_delta}</pre>}
            {progress?.result_summary && <p>{progress.result_summary}</p>}
            {filePaths(paths, cwd, actions.openFile)}
            {!progress?.output_delta && input !== undefined && <pre className="payload">{display(input)}</pre>}
            {progress?.diff?.flatMap(item => item.patch ? parseDiff(item.patch, item.path) : []).map((file, index) => <DiffView key={index} file={file} />)}
          </div>
        </details>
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
        <strong>分派说明 <code>{event.assignment_id}</code></strong><RichText text={event.brief} cwd={event.workdir} open={actions.openFile} />
        {event.criteria && <><strong>验收标准</strong><RichText text={event.criteria} cwd={event.workdir} open={actions.openFile} /></>}
        {event.result_format && <p>结果格式：{event.result_format}</p>}
        <code className="muted">工作目录 {event.workdir}</code>
        {event.continue_of && <small className="muted">续接 {event.continue_of}</small>}
      </div>
    case 'member_report':
      return <div className="event-card stack">
        <span className="row"><strong>成员上报</strong><Status state={event.status} /></span>
        <RichText text={event.summary} cwd={cwd} open={actions.openFile} />
        {filePaths(event.artifacts ?? [], taskDir && `${taskDir}/artifacts${legacyArtifacts ? "/" + event.assignment_id : ""}`, actions.openFile)}
        {event.result != null && <details className="detail"><summary>结构化结果</summary><pre className="payload">{display(event.result)}</pre></details>}
      </div>
    case 'delivery_state_changed':
      return <details className="detail"><summary>投递 {event.delivery_id} <Status state={event.state} /></summary><p>{event.preview}</p><small>代次 {event.generation} · {event.turn_id} {event.reason}</small></details>
    case 'delegate_envelope_updated':
      return <div className="event-card stack">
        <span className="row"><strong>委派请求</strong><code>{event.kind ?? "协助"}</code><Status state={event.status} /></span>
        {event.executor_member && <span className="muted">{event.executor_member} · {event.executor_assignment}</span>}
        {event.summary && <p>{event.summary}</p>}{filePaths([event.log_path], taskDir, actions.openFile)}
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

export function MemberSessionActions({ session, onReopen, taskEnded = false }: {
  session: Session; onReopen: (id: string) => void; taskEnded?: boolean
}) {
  const ready = useData(s => s.connection.phase === 'ready')
  const busyMember = useData(s => s.board
    ? s.board.running.some(tree => tree.task.team === session.team && tree.assignments.some(
      item => item.member === session.member && !terminalAssignment(item.state)))
    : session.reopen_blocked)
  const currentAssignment = useData(s => s.board?.running.some(tree => tree.assignments.some(
    item => item.session === session.id && !terminalAssignment(item.state))) ?? false)
  const [request, setRequest] = useState<'close' | 'reopen'>()
  const [busy, setBusy] = useState(false)
  if (session.role === 'dispatcher' || session.role === 'superagent' || (session.role === 'direct' && session.task !== null) || taskEnded) return null

  async function change(action: 'close' | 'reopen') {
    setBusy(true)
    try {
      const next = await rpc<Session>(`sessions/${action}`, { session: session.id })
      if (session.task) reloadResource(`task:${session.task}`)
      if (action === 'reopen') onReopen(next.id)
      else await refreshSession(session.id)
    } catch (error) {
      toast.error(explain(error))
      if (session.task) reloadResource(`task:${session.task}`)
      reloadResource('board')
    } finally {
      setBusy(false)
      setRequest(undefined)
    }
  }
  function choose(action: 'close' | 'reopen') {
    if (session.turn !== 'idle') setRequest(action)
    else void change(action)
  }
  return <>
    {session.status === 'active' && <Button disabled={!ready || busy || currentAssignment}
      title={currentAssignment ? '请先结束当前分派' : '关闭会话，保留只读历史'}
      onClick={() => choose('close')}>关闭会话</Button>}
    <Button disabled={!ready || busy || busyMember} title={busyMember ? '该成员还有未结束的分派' : '在原工作区开启空上下文的会话'}
      onClick={() => choose('reopen')}>新开会话</Button>
    {request && <Modal title={request === 'close' ? '关闭会话' : '新开会话'} close={() => setRequest(undefined)}>
      <div className="stack">
        <p>当前轮次将中断，旧会话会归档供只读回看。工作区和未提交改动会保留。</p>
        <div className="row actions">
          <Button onClick={() => setRequest(undefined)}>取消</Button>
          <Button variant="primary" disabled={busy || (request === 'reopen' ? busyMember : currentAssignment)}
            onClick={() => void change(request)}>确认</Button>
        </div>
      </div>
    </Modal>}
  </>
}

export const SessionPanel = memo(function SessionPanel({ id, title, assignment, task, actions, expanded, focus, metadata, onReopen }: {
  id: string; title?: string; assignment?: Assignment; task?: Task; actions: AttentionActions
  expanded?: boolean; focus?: () => void; metadata?: Session; onReopen?: (id: string) => void
}) {
  const view = useData(state => state.sessions[id])
  const connected = useData(state => state.connection.phase === 'ready')
  const serverId = useData(state => state.connection.hello?.server_id)
  const error = useData(state => state.errors[`session:${id}`])
  const initialSnapshot = useData(state => state.direct[id])
  const allAttention = useData(state => state.attention)
  const attention = useMemo(() => Object.values(allAttention).filter(item => item.session === id), [allAttention, id])
  const info = view?.info ?? initialSnapshot ?? metadata
  const rows = view?.stream.rows ?? noRows
  const draftKey = `banzi.draft:${serverId}:${id}`
  const [draft, setDraft] = useState(() => getDraft(draftKey))
  const [busy, setBusy] = useState(false)
  const [paging, setPaging] = useState(false)
  const [editSetting, setEditSetting] = useState<keyof Settings>()
  const [renaming, setRenaming] = useState(false)
  const [value, setValue] = useState('')
  const [jump, setJump] = useState(false)
  const scroll = useRef<HTMLDivElement>(null)
  const pinned = useRef(true)
  const restored = useRef(false)
  const anchor = useRef<{ key: string; offset: number } | undefined>(undefined)
  const modelChoices = useRef<Record<string, Set<string>>>({})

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
      const target = matchingTurn || candidates?.findLast(row => Date.parse(row.frame.ts) <= Date.parse(item.created_at))
        || (candidates?.length === 1 ? candidates[0] : undefined)
      if (!target) continue
      const existing = byRow.get(target.key) ?? []
      byRow.set(target.key, [...existing, item])
    }
    return byRow
  }, [rows, attention])
  const visibleRows = useMemo(() => {
    if (!attachedByRow.size) return rows
    const attachedIds = new Set([...attachedByRow.values()].flatMap(items => items.map(item => item.id)))
    return rows.filter(row => row.frame.event.type !== 'attention_ref' || !attachedIds.has(row.frame.event.attention_id))
  }, [rows, attachedByRow])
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

  const available = !!info && info.status !== 'closed' && (info.role === 'direct' || (task && !task.ended_at && (assignment ? !terminalAssignment(assignment.state) : !!info.capabilities)))
  async function send() {
    if (!draft.trim() || busy || !connected || !available) return
    const text = draft
    setBusy(true)
    try {
      await rpc('sessions/prompt', { session: id, content: [{ type: 'text', text }] })
      setDraft(current => {
        if (current !== text) return current
        saveDraft(draftKey, '')
        return ''
      })
      pinned.current = true
      end()
    } catch (error) { toast.error(explain(error)) } finally { setBusy(false) }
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
      if (await control(`sessions/set_${setting}`, { [setting]: text.trim() })) {
        ;(modelChoices.current[setting] ??= new Set()).add(text.trim())
        setEditSetting(undefined)
      }
    } finally { setBusy(false) }
  }

  function setting(k: keyof Settings) {
    const current = info?.settings[k]
    if (info?.capabilities?.[`set_${k}`]) {
      const disabled = !connected || busy
      if (k === 'model' || k === 'thinking') {
        return <Button key={k} disabled={disabled || info.turn !== 'idle'} aria-label={`修改${settingsLabels[k]}`}
          title={info.turn === 'idle' ? '对本会话的下一轮生效' : '等待当前轮次结束后修改'}
          onClick={() => { setEditSetting(k); setValue(current ?? '') }}>
          {settingsLabels[k]} · {current || '引擎默认'}
        </Button>
      }
      const choices = [...new Set([...(current ? [current] : []), ...(modelChoices.current[k] ?? [])])]
      return <Picker key={k} label={settingsLabels[k]} value={current ?? ''} disabled={disabled}
        options={[...choices.map(value => ({ value, label: value })), { value: '__custom__', label: `输入${settingsLabels[k]}…` }]}
        change={value => {
          if (value === '__custom__') { setEditSetting(k); setValue('') }
          else void persistSetting(k, value)
        }} />
    }
    return current && <span key={k} className="badge muted mono" title={settingsLabels[k]}>{current}</span>
  }

  const turn = info?.turn ?? 'idle'
  const used = view?.stream.turnUsage?.context_used ?? view?.stream.totalUsage?.context_used
  const windowSize = view?.stream.turnUsage?.context_window ?? view?.stream.totalUsage?.context_window
  const percent = used != null && windowSize ? Math.round(100 * used / windowSize) : undefined
  const total = view?.stream.totalUsage?.cost_usd
  const cost = view?.stream.turnUsage?.cost_usd
  const driven = task?.driver ?? info?.driver
  const name = title ?? info?.title ?? id
  const dispatcher = info?.role === 'dispatcher'
  const superagent = info?.role === 'superagent' || title === 'superagent'

  return <section className="card session-panel" aria-label={`${name} 会话`}>
    <div className="session-head stack">
      <div className="row spread min-zero">
        <div className="row min-zero"><Bot size={18} /><h2 className="ellipsis" title={name}>{name}</h2>
          {info && <Status state={info.status === 'closed' ? 'closed' : superagent && turn === 'idle' && info.capabilities ? 'online' : turn} />}</div>
        <div className="row">
          {info && onReopen && <MemberSessionActions session={info} onReopen={onReopen} taskEnded={!!task?.ended_at} />}
          {info?.role === 'direct' && info.status !== 'closed' && <IconButton label="重命名对话" disabled={!connected} onClick={() => { setValue(info.title); setRenaming(true) }}><Pencil size={15} /></IconButton>}
          {focus && <IconButton label={expanded ? '恢复平铺' : '聚焦会话'} onClick={focus}>{expanded ? <Minimize2 size={16} /> : <Maximize2 size={16} />}</IconButton>}
        </div>
      </div>
      {info && <>
        <div className="session-meta row wrap">
          <code title={location.host}>{location.host}</code><span className="separator" />
          <code className="ellipsis" title={info.cwd}>{info.cwd}</code>
          {assignment?.branch && <><span className="separator" /><span className="row"><GitBranch size={13} /><code>{assignment.branch}</code></span></>}
        </div>
        {task && <div className="session-ownership row spread wrap">
          <span>{dispatcher ? '派发会话 · 选择承接成员' : superagent ? driven === 'me' ? '手动 (me) · 仅响应我的对话' : '自动编排 · 可直接发消息'
            : info.taken_over ? '会话已接管' : driven === 'me' ? '手动 (me) · 直连成员' : '自动编排 · 可直连或接管'}</span>
          {!dispatcher && !superagent && info.status !== 'closed' && (info.taken_over || driven !== 'me') && <Button disabled={!connected} onClick={() => void control(info.taken_over ? 'sessions/hand_back' : 'sessions/take_over')}>{info.taken_over ? '交回会话' : '接管会话'}</Button>}
        </div>}
      </>}
    </div>
    <Problem message={error} retry={connected ? () => reloadResource(`session:${id}`) : undefined} />
    {view?.before != null && <Button className="history-button" variant="ghost" disabled={paging || !connected} onClick={() => void historyPage()}>{paging ? '加载中…' : '加载更早的记录'}</Button>}
    <div className="session-scroll" ref={scroll} role="log" aria-relevant="additions" aria-label="会话消息" onScroll={event => {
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
            <EventRow row={row} cwd={info?.cwd} taskDir={task?.task_dir} legacyArtifacts={task?.legacy_artifacts} actions={actions}
              attached={attachedByRow.get(row.key)} attention={event.type === 'attention_ref' ? attentionById.get(event.attention_id) : undefined} />
          </div>
        })}
      </div> : <Blank>{view?.loaded ? (info?.status === 'closed' ? '这段会话已关闭。' : '发送消息即可开始对话。') : error ? '会话暂不可用。' : '正在加载会话…'}</Blank>}
    </div>
    {jump && <Button className="jump-bottom" onClick={() => { pinned.current = true; end() }}><ChevronDown size={14} />最新消息</Button>}
    <Problem message={view?.turnNotice?.error} />
    {!dispatcher && <form className="composer" onSubmit={event => { event.preventDefault(); void send() }}>
      <textarea value={draft} rows={2} disabled={!available && !!info} aria-label={`发消息给 ${name}`} placeholder={available || !info ? '输入消息…' : '会话当前为只读'}
        onChange={event => { setDraft(event.target.value); saveDraft(draftKey, event.target.value) }}
        onKeyDown={event => {
          if (event.key === 'Enter' && (event.metaKey || event.ctrlKey) && !event.nativeEvent.isComposing) {
            event.preventDefault()
            void send()
          }
        }} />
      <div className="composer-footer row spread wrap">
        <div className="row wrap settings">{(['model', 'mode', 'thinking'] as const).map(setting)}</div>
        <div className="row wrap composer-actions">
          {percent !== undefined && <div className={`usage ${percent >= 85 ? 'danger' : percent >= 70 ? 'warning' : 'brand'}`}>
            <div className="row spread small"><span>上下文</span><code>{usageFormat.format(used!)} / {usageFormat.format(windowSize!)} · {percent}%</code></div>
            <progress aria-label="上下文窗口占用" value={Math.min(100, percent)} max={100} />
          </div>}
          {(cost != null || total != null) && <span className="mono small muted" title="本轮 / 累计费用">{cost != null && dollars(cost)}{cost != null && total != null && ' / '}{total != null && dollars(total)}</span>}
          {turn !== 'idle' && (info?.capabilities?.cancel || info?.capabilities?.resume) &&
            <IconButton label="停止当前轮次" variant="outline" disabled={!connected} onClick={() => void control('sessions/cancel', {}, false)}><Square size={14} /></IconButton>}
          <Button variant="primary" type="submit" disabled={!connected || !available || !draft.trim() || busy} title="⌘/Ctrl + Enter">
            <Send size={15} />{turn === 'idle' ? '发送' : '排队发送'}
          </Button>
        </div>
      </div>
    </form>}
    {(editSetting || renaming) && <Modal title={renaming ? '重命名对话' : `修改${settingsLabels[editSetting!]}`} close={() => { setEditSetting(undefined); setRenaming(false) }}>
      <form className="stack" onSubmit={async event => {
        event.preventDefault()
        if (!value.trim() || !connected || busy) return
        if (editSetting) await persistSetting(editSetting, value)
        else {
          setBusy(true)
          try { if (await control('sessions/rename', { title: value.trim() })) setRenaming(false) } finally { setBusy(false) }
        }
      }}>
        <label>{renaming ? '对话名称' : settingsLabels[editSetting!]}<input value={value} list={editSetting ? `settings-${id}` : undefined} onChange={event => setValue(event.target.value)} required autoFocus /></label>
        {editSetting && <><small>仅对当前会话生效，从下一轮开始使用。</small>
          <datalist id={`settings-${id}`}>{[...(modelChoices.current[editSetting] ?? [])].map(item =>
            <option key={item} value={item} />)}</datalist></>}
        <div className="row actions"><Button type="submit" variant="primary" disabled={!value.trim() || !connected || busy || (!!editSetting && editSetting !== 'mode' && info?.turn !== 'idle')}>保存</Button></div>
      </form>
    </Modal>}
  </section>
})

export function Agents({ task, assignments, selected, select, actions, tree }: {
  tree: import('../protocol/types').TaskTree; task: Task; assignments: Assignment[]; selected?: string; select: (id?: string) => void; actions: AttentionActions
}) {
  const views = useData(s => s.sessions)
  const sessions = tree.sessions.filter(session => session.role === 'member')
  const selectedSession = sessions.find(item => item.id === selected)
  const latest = new Map(sessions.map(session => [session.member, session]))
  const panels = [
    ...(task.superagent_session ? [{ id: task.superagent_session, name: 'superagent', assignment: undefined, info: undefined }] : []),
    ...Array.from(latest.values(), session => {
      const info = selectedSession?.member === session.member ? selectedSession : session
      return { id: info.id, name: info.member, assignment: assignments.find(item => item.id === info.assignment), info }
    }),
  ]
  if (!panels.length) return <Blank>{task.state === 'new' ? '任务排队中，获得名额后会启动 superagent。' : '当前任务尚无可查看的会话。'}</Blank>
  const current = panels.some(item => item.id === selected) ? selected : undefined
  return <div className="agents-view stack">
    <div className={`agents-grid ${current ? 'focused' : ''}`}>
      {panels.map(item => {
        const history = item.info ? sessions.filter(session => session.member === item.info?.member) : []
        return <div hidden={!!current && current !== item.id} key={item.id}>
          {history.length > 1 && <Picker label={`${item.name} 会话历史`} value={item.id}
            options={history.map(session => ({ value: session.id, label: `${session.id} · ${session.status === 'closed' ? '已关闭' : '当前会话'}` }))}
            change={select} />}
          <SessionPanel id={item.id} title={item.name} assignment={item.assignment} task={task} metadata={item.info}
            actions={actions} expanded={current === item.id} focus={() => select(current === item.id ? undefined : item.id)}
            onReopen={item.info && latest.get(item.name)?.id === item.id ? select : undefined} />
          <Mailbox task={task.id} deliveries={tree.deliveries.filter(d => d.session_id === item.id)} />
        </div>
      })}
    </div>
    <nav className="agents-nav row worker-dock" aria-label="成员工作台">
      <Button variant="ghost" aria-pressed={!current} onClick={() => select(undefined)}>全部平铺</Button>
      {panels.map(item => {
        const deliveries = tree.deliveries.filter(d => d.session_id === item.id)
        const delivery = deliveries.find(d => d.state === 'uncertain') ?? deliveries.at(-1)
        const usage = views[item.id]?.stream.turnUsage ?? views[item.id]?.stream.totalUsage
        const attention = tree.attention.filter(a => a.session === item.id && !a.resolution).length
        const requests = tree.capability_requests.filter(r => r.state === 'pending' && (!item.assignment || r.requester === item.assignment.id)).length
        const info = views[item.id]?.info ?? item.info
        return <div className="row wrap" key={item.id}>
          <Button variant="ghost" aria-pressed={item.id === current} onClick={() => select(item.id)}>
            {item.name} {item.assignment && <Status state={item.assignment.state} />} {delivery && <Status state={delivery.state} />}
            {usage?.context_used != null && usage.context_window ? <small>上下文 {Math.round(100 * usage.context_used / usage.context_window)}%</small> : null}
            {(attention + requests) > 0 && <small>{attention + requests} 待处理</small>}
          </Button>
          {info && latest.get(item.name)?.id === item.id && <MemberSessionActions session={info} onReopen={select} taskEnded={!!task.ended_at} />}
        </div>
      })}
    </nav>
  </div>
}
