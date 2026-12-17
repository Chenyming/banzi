import type { Assignment, Delegation, TaskTree } from './types'

export interface Row {
  changed?: string
  frozen?: boolean
  id: string
  summary: string
  brief: string
  criteria?: string | null
  origin: string
  member?: string | null
  state: string
  assignment?: Assignment
  request?: Delegation
  session?: string | null
  reason?: string | null
}

export function shortTitle(text: string) {
  const first = text.trim().split(/[。！？!?；;\n]/u)[0] || text.trim()
  const chars = Array.from(first)
  return chars.length > 10 ? chars.slice(0, 9).join('') + '…' : first
}

export function rowsFor(tree: TaskTree): Row[] {
  const assignments = new Map(tree.assignments.map((a) => [a.id, a]))
  const requests = new Map(tree.delegations.map((r) => [r.id, r]))
  const represented = new Set<string>()
  const rows: Row[] = tree.board.published.map(({ card, assignment, curation_state, curation_session, issue }) => {
    const a = assignment ? assignments.get(assignment) : undefined
    const request = card.request_id ? requests.get(card.request_id) : undefined
    if (request) represented.add(request.id)
    return {
      id: card.key,
      summary: request?.envelope.summary ?? card.brief,
      brief: card.brief,
      criteria: card.done_criteria,
      origin: request
        ? (assignments.get(request.requester)?.member ?? request.requester)
        : a?.created_by === 'superagent'
          ? 'superagent'
          : '用户',
      member: a?.member ?? card.member,
      state: a?.unreported ? 'unreported' : (curation_state ?? a?.state ?? request?.state ?? 'awaiting_dispatch'),
      assignment: a,
      request,
      session: a?.session ?? curation_session,
      reason: issue ?? request?.reason ?? a?.wait_reason,
    }
  })
  for (const request of tree.delegations) {
    if (represented.has(request.id)) continue
    rows.push({
      id: request.id,
      summary: request.envelope.summary,
      brief: request.envelope.brief,
      criteria: request.envelope.done_criteria ?? '',
      origin: assignments.get(request.requester)?.member ?? request.requester,
      member: null,
      state: request.state === 'pending' ? 'awaiting_dispatch' : request.state,
      assignment: undefined,
      request,
      session: undefined,
      reason: request.reason,
    })
  }
  const controls = new Map(tree.board.controls.map((c) => [c.card, c]))
  for (const row of rows) {
    const control = controls.get(row.id)
    row.changed = control?.changed_at
    row.summary = shortTitle(row.summary || row.brief)
    if (!row.assignment && control?.brief) {
      row.brief = control.brief
      row.criteria = control.done_criteria
    }
    row.frozen = tree.board.preparing.includes(row.id) || !!row.assignment?.session || !!row.assignment?.started_at
    if (row.state === 'queued' && row.frozen) row.state = 'preparing'
    if (
      ['queued', 'awaiting_dispatch'].includes(row.state) &&
      (control?.paused || (tree.board.paused && !control?.released))
    )
      row.state = 'paused'
    if (row.assignment && tree.approvals.some((a) => a.assignment === row.assignment?.id && !a.resolution))
      row.state = 'approval'
  }
  return rows
}

export type Segment = { start: number; end: number; state: string }
const terminal = ['cancelled', 'done', 'failed', 'interrupted', 'declined']
export function segments(tree: TaskTree, row: Row, now: number): Segment[] {
  const steps = tree.board.phases.filter((p) => p.card === row.id)
  const taskEnd = tree.task.ended_at ? Date.parse(tree.task.ended_at) : now
  const waits = tree.approvals
    .filter((a) => a.assignment && a.assignment === row.assignment?.id)
    .map((a) => ({ start: Date.parse(a.created_at), end: a.resolution ? Date.parse(a.resolution.at) : now }))
  const pieces: Segment[] = []
  steps.forEach((step, i) => {
    if (terminal.includes(step.state)) return
    const start = Date.parse(step.at)
    const end = steps[i + 1] ? Date.parse(steps[i + 1].at) : taskEnd
    if (!(end > start)) return
    const bounds = [
      start,
      ...waits
        .flatMap((a) => [a.start, a.end])
        .filter((t) => t > start && t < end)
        .sort((a, b) => a - b),
      end,
    ]
    for (let j = 1; j < bounds.length; j++) {
      const t = bounds[j - 1]
      if (t === bounds[j]) continue
      const state = waits.some((a) => a.start <= t && a.end > t) ? 'approval' : step.state
      pieces.push({ start: t, end: bounds[j], state })
    }
  })
  return pieces
}
