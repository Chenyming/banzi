import type { Delivery, MemoryReference, SessionEvent, TokenUsage, TurnState, Usage } from './types'

export interface Row { key: string; frame: SessionEvent; references?: MemoryReference[] }

// 原始游标和服务端顺序保持不变。历史向前翻页后重新折叠跨页的同一轮参考。
export function foldReferences(rows: Row[], states?: ReadonlyMap<string, Delivery['state']>) {
  const groups = new Map<string, MemoryReference[]>()
  // 普通直接对话不产生投递账本推送，异常结束时依照同一轮的结束事件显示。
  const interrupted = new Set(rows.flatMap(({ frame }) => frame.turn_id && frame.event.type === 'turn_completed'
    && (frame.event.error || frame.event.reason !== 'completed') ? [frame.turn_id] : []))
  function groupKey({ session, turn_id, seq, event }: SessionEvent) {
    if (turn_id) return JSON.stringify([session, 'turn', turn_id])
    if (event.type === 'memory_reference') {
      if (event.delivery_id) return JSON.stringify([session, 'delivery', event.delivery_id])
      if (event.call_id) return JSON.stringify([session, 'call', event.call_id])
    }
    return JSON.stringify([session, 'seq', seq])
  }
  return rows.filter(row => {
    const { event, turn_id } = row.frame
    if (event.type !== 'memory_reference') return true
    const key = groupKey(row.frame)
    const group = groups.get(key)
    const state = event.delivery_id && states?.get(event.delivery_id)
    const uncertain = event.delivery_id && event.action !== 'unavailable' && state !== 'acknowledged'
      && (state === 'uncertain' || (turn_id && interrupted.has(turn_id)))
    const view = uncertain ? { ...event, reason: 'delivery_uncertain' } : event
    if (group) group.push(view)
    else groups.set(key, [view])
    return !group
  }).map(row => {
    if (row.frame.event.type !== 'memory_reference') return row
    return { ...row, references: groups.get(groupKey(row.frame)) }
  })
}
export interface Transcript {
  rows: Row[]
  deliveryStates?: ReadonlyMap<string, Delivery['state']>
  indexes: Map<string, number>
  cursor: number
  textTailAt?: number
  turnUsage?: Usage
  totalUsage?: Usage
  usageTurnId?: string
  turnReference?: number
  sessionUsage?: TokenUsage
  turnCost?: number
  sessionCost?: number
  latestUsageSeq: number
  started?: SessionEvent
  latest?: SessionEvent
}

export const emptyTranscript: Transcript = {
  rows: [], indexes: new Map(), cursor: 0, latestUsageSeq: 0,
}

function eventKey({ turn_id, event, seq }: SessionEvent) {
  switch (event.type) {
    case 'tool_call_started':
    case 'tool_call_updated': return JSON.stringify(['tool', turn_id, event.call_id])
    case 'attention_ref': return `attention:${event.attention_id}`
    case 'delegate_envelope_updated': return `request:${event.request_id}`
    case 'plan_updated': return 'plan'
    default: return String(seq)
  }
}

function mergeTool(old: SessionEvent['event'], incoming: SessionEvent['event']): SessionEvent['event'] {
  if (incoming.type !== 'tool_call_updated') return incoming
  if (old.type === 'tool_call_started') {
    return { ...incoming, title: incoming.title ?? old.title, origin: incoming.origin ?? { kind: old.kind, name: old.name, input: old.input } }
  }
  if (old.type !== 'tool_call_updated') return incoming
  return {
    ...old, ...incoming,
    output_delta: (old.output_delta ?? '') + (incoming.output_delta ?? ''),
    diff: incoming.diff?.length ? [...(old.diff ?? []), ...incoming.diff] : old.diff,
  }
}

export function applyFrames(base: Transcript, frames: SessionEvent[], snapshot = false): Transcript {
  const next = { ...base, rows: [...base.rows], indexes: new Map(base.indexes) }
  let states: Map<string, Delivery['state']> | undefined
  for (const frame of frames) {
    if (!snapshot && frame.seq <= next.cursor) continue
    const canExtendText = next.textTailAt === frame.seq - 1 && next.cursor === frame.seq - 1
    next.textTailAt = undefined
    next.cursor = Math.max(next.cursor, frame.seq)
    const event = frame.event
    if ((event.type === 'thought_delta' || event.type === 'assistant_delta') && !event.text) {
      if (canExtendText) next.textTailAt = frame.seq
      continue
    }
    // 历史工具快照按首次出现位置排列，更新序号可能大于后面的行。
    if (event.type === 'turn_started' && frame.seq > (next.started?.seq ?? -1)) next.started = frame
    if (['turn_started', 'turn_completed', 'thought_delta', 'assistant_delta', 'tool_call_started', 'tool_call_updated', 'plan_updated', 'member_report'].includes(event.type)
      && frame.seq > (next.latest?.seq ?? -1)) next.latest = frame
    if (event.type === 'usage_updated') {
      if (frame.seq >= next.latestUsageSeq) {
        next.latestUsageSeq = frame.seq
        next.turnUsage = event.turn ?? (next.usageTurnId === frame.turn_id ? next.turnUsage : undefined)
        next.usageTurnId = frame.turn_id
        next.turnReference = next.turnUsage?.reference_cost_usd
        next.turnCost = next.turnUsage?.cost_usd
        next.totalUsage = event.total ?? next.totalUsage
      }
      if (canExtendText) next.textTailAt = frame.seq
      continue
    }
    if (event.type === 'turn_started') {
      if (frame.seq > next.latestUsageSeq) {
        next.turnUsage = undefined
        next.turnReference = undefined
        next.turnCost = undefined
        next.usageTurnId = frame.turn_id
        next.latestUsageSeq = frame.seq
      }
      continue
    }
    // 账本本身不插入正文行，仅在参考区关联终态。任务异常处理入口仍由 deliveries 提供。
    if (event.type === 'delivery_state_changed' && (event.state === 'uncertain' || event.state === 'acknowledged')) {
      states ??= new Map(base.deliveryStates)
      states.set(event.delivery_id, event.state)
      next.deliveryStates = states
    }
    if (event.type === 'settings_changed' || event.type === 'delivery_state_changed') {
      if (canExtendText) next.textTailAt = frame.seq
      continue
    }
    if (event.type === 'turn_completed') {
      if (frame.seq > next.latestUsageSeq) {
        if (frame.turn_id !== next.usageTurnId) next.turnUsage = undefined
        next.usageTurnId = frame.turn_id
        next.turnReference = event.usage?.reference_cost_usd ?? next.turnUsage?.reference_cost_usd
        next.sessionUsage = event.session_usage ?? next.sessionUsage
        next.turnCost = event.cost_usd ?? next.turnUsage?.cost_usd
        next.sessionCost = event.session_cost_usd ?? next.sessionCost
        next.latestUsageSeq = frame.seq
      }
      if (event.reason === 'completed' && !event.error) continue
    }

    const last = next.rows.at(-1)
    if (event.type === 'assistant_delta' || event.type === 'thought_delta') {
      next.textTailAt = frame.seq
      if (canExtendText && last && last.frame.event.type === event.type && last.frame.turn_id === frame.turn_id
        && last.frame.source === frame.source && last.frame.assignment === frame.assignment) {
        next.rows[next.rows.length - 1] = { key: last.key, frame: { ...frame, event: { ...event, text: last.frame.event.text + event.text } } }
        continue
      }
    }

    const key = eventKey(frame)
    const index = next.indexes.get(key)
    if (index === undefined) {
      next.indexes.set(key, next.rows.length)
      next.rows.push({ key, frame })
    } else {
      const old = next.rows[index].frame
      if (old.seq < frame.seq) {
        next.rows[index] = { key, frame: snapshot ? frame : { ...frame, event: mergeTool(old.event, event) } }
      }
    }
  }
  return next
}

export function prependHistory(current: Transcript, entries: SessionEvent[]): Transcript {
  const older = applyFrames(emptyTranscript, entries, true)
  const rows = [...older.rows.filter(row => !current.indexes.has(row.key)), ...current.rows]
  const usageTurnId = current.latestUsageSeq ? current.usageTurnId : current.latest?.turn_id ?? older.usageTurnId
  const sameTurn = usageTurnId === older.usageTurnId
  return {
    ...current,
    started: current.started ?? older.started,
    deliveryStates: older.deliveryStates ? new Map([...older.deliveryStates, ...(current.deliveryStates ?? [])]) : current.deliveryStates,
    totalUsage: current.totalUsage ?? older.totalUsage,
    sessionCost: current.sessionCost ?? older.sessionCost,
    sessionUsage: current.sessionUsage ?? older.sessionUsage,
    turnReference: current.turnReference ?? (sameTurn ? older.turnReference : undefined),
    usageTurnId,
    latestUsageSeq: current.latestUsageSeq || older.latestUsageSeq,
    turnUsage: current.turnUsage ?? (sameTurn ? older.turnUsage : undefined),
    turnCost: current.turnCost ?? (sameTurn ? older.turnCost : undefined),
    rows,
    indexes: new Map(rows.map((row, index) => [row.key, index])),
  }
}

export interface Activity {
  title: string
  start?: string
  updated?: string
  waiting?: boolean
  ended?: boolean
  duration?: string
  thoughtSeq?: number
  turn?: string
}

export function turnActivity(stream: Transcript, state: TurnState, question?: string): Activity | undefined {
  const { latest, started } = stream
  const event = latest?.event
  const start = started && started.turn_id === latest?.turn_id ? started.ts : undefined
  const timing = { start, updated: latest?.ts, turn: latest?.turn_id }
  if (question || state === 'waiting_for_input') return { ...timing, title: question ?? '等待回答', waiting: true }
  if (state === 'idle') {
    if (event?.type !== 'turn_completed' || event.error || event.reason !== 'completed') return
    const ms = start && latest ? Date.parse(latest.ts) - Date.parse(start) : NaN
    return { title: '本轮已完成', ended: true, duration: ms >= 0 ? (ms < 1000 ? '不足 1 秒' : `${Math.floor(ms / 1000)} 秒`) : undefined }
  }
  if (!latest || event?.type === 'turn_completed') return { title: '正在等待 Agent 响应' }
  const running = stream.rows.filter(({ frame }) => frame.turn_id === latest.turn_id && frame.seq >= (started?.seq ?? 0)
    && (frame.event.type === 'tool_call_started' || (frame.event.type === 'tool_call_updated' && frame.event.status === 'running')))
  const tool = running[0]?.frame.event
  if (tool?.type === 'tool_call_started' || tool?.type === 'tool_call_updated') {
    return { ...timing, title: running.length > 1 ? `${running.length} 项工具执行中` : `执行中 · ${tool.title || '工具调用'}` }
  }
  if (event?.type === 'thought_delta') return { ...timing, title: '思考中', thoughtSeq: latest.seq }
  if (event?.type === 'assistant_delta') return { ...timing, title: '正在输出' }
  return { ...timing, title: event?.type === 'turn_started' ? '正在等待 Agent 响应' : '等待 Agent 继续响应' }
}
