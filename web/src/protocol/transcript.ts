import type { SessionEvent, Usage } from './types'

export interface Row { key: string; frame: SessionEvent }
export interface Transcript {
  rows: Row[]
  indexes: Map<string, number>
  cursor: number
  textTailAt?: number
  turnUsage?: Usage
  totalUsage?: Usage
  latestUsageSeq: number
}

export const emptyTranscript: Transcript = {
  rows: [], indexes: new Map(), cursor: 0, latestUsageSeq: 0,
}

function eventKey({ turn_id, event, seq }: SessionEvent) {
  switch (event.type) {
    case 'tool_call_started':
    case 'tool_call_updated': return JSON.stringify(['tool', turn_id, event.call_id])
    case 'attention_ref': return `attention:${event.attention_id}`
    case 'delivery_state_changed': return `delivery:${event.delivery_id}`
    case 'delegate_envelope_updated': return `request:${event.request_id}`
    case 'plan_updated': return 'plan'
    default: return String(seq)
  }
}

function mergeTool(old: SessionEvent['event'], incoming: SessionEvent['event']): SessionEvent['event'] {
  if (incoming.type !== 'tool_call_updated' || incoming.origin) return incoming
  if (old.type === 'tool_call_started') {
    return { ...incoming, title: incoming.title ?? old.title, origin: { kind: old.kind, name: old.name, input: old.input } }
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
    if (event.type === 'settings_changed') {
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
    totalUsage: current.totalUsage ?? older.totalUsage,
    rows,
    indexes: new Map(rows.map((row, index) => [row.key, index])),
  }
}
