import type { SessionEvent, TurnState, Usage } from './types'

export interface Row { key: string; frame: SessionEvent }
export interface Transcript {
  rows: Row[]
  indexes: Map<string, number>
  cursor: number
  textTailAt?: number
  turnUsage?: Usage
  totalUsage?: Usage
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
        next.turnUsage = event.turn
        next.totalUsage = event.total ?? next.totalUsage
      }
      if (canExtendText) next.textTailAt = frame.seq
      continue
    }
    if (event.type === 'turn_started') {
      if (frame.seq > next.latestUsageSeq) {
        next.turnUsage = undefined
        next.latestUsageSeq = frame.seq
      }
      continue
    }
    // 投递状态只推进游标，异常操作入口由任务的 deliveries 提供。
    if (event.type === 'settings_changed' || event.type === 'delivery_state_changed') {
      if (canExtendText) next.textTailAt = frame.seq
      continue
    }
    if (event.type === 'turn_completed' && event.reason === 'completed' && !event.error) continue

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
  return {
    ...current,
    started: current.started ?? older.started,
    totalUsage: current.totalUsage ?? older.totalUsage,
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
