import type { Assignment, Delegation, Session, Task, TaskTree } from './types'

// 任务树与会话快照到达顺序不固定。任一侧已封存的会话只供回看。
export function currentTaskSessions({ task, sessions }: TaskTree, views: Record<string, { info?: Session }>) {
  const latest = new Map<string, Session>()
  for (const session of sessions) {
    if (session.cycle !== task.cycle) continue
    const previous = latest.get(session.member)
    if (previous && Number(previous.id.slice(2)) > Number(session.id.slice(2))) continue
    latest.set(session.member, session.status === 'closed' ? session : views[session.id]?.info ?? session)
  }
  if (!task.ended_at) {
    for (const [name, session] of latest) if (session.status === 'closed') latest.delete(name)
  }
  return latest
}

// 实时数据优先于分页快照。折叠时保留所有运行和排队任务，空位用最近的历史补足。
export function projectTasks(current: Task[], history: Task[]) {
  const tasks = new Map<string, Task>()
  for (const task of current) if (!tasks.has(task.id)) tasks.set(task.id, task)
  const previewCount = Math.max(5, tasks.size)
  for (const task of history) if (!tasks.has(task.id)) tasks.set(task.id, task)
  return { list: [...tasks.values()], previewCount }
}

export interface Row {
  cycle: number
  start?: string | null
  end?: string | null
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

export function formatCardTime(value?: string | null, full = false) {
  if (!value) return '—'
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return '—'
  if (full) return date.toLocaleString()
  const pad = (n: number) => String(n).padStart(2, '0')
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`
}

export function shortTitle(text: string) {
  const [first, ...rest] = text.trim().split(/\r?\n/)
  return rest.length ? first.trim() : first.split(/[。！？!?；;]|\.\s/u)[0].trim() || first
}

export const columns = [
  { title: '未开始', states: ['queued', 'paused', 'pending', 'awaiting_dispatch'] },
  { title: '执行中', states: ['approval', 'blocked', 'unreported', 'waiting', 'preparing', 'starting', 'running'] },
  { title: '已完成', states: ['done', 'failed', 'cancelled', 'interrupted', 'declined'] },
]
const terminal = columns[2].states
export function columnOf(state: string) {
  return columns.findIndex(column => column.states.includes(state))
}

export function rowsFor(tree: TaskTree): Row[] {
  const assignments = new Map(tree.assignments.map((a) => [a.id, a]))
  const requests = new Map(tree.delegations.map((r) => [r.id, r]))
  const represented = new Set<string>()
  const latest = new Map<string, TaskTree['board']['published'][number]>()
  for (const entry of tree.board.published) {
    const key = `${entry.cycle}:${entry.card.request_id || entry.card.key}`
    if ((latest.get(key)?.version ?? -1) <= (entry.version ?? 0)) latest.set(key, entry)
  }
  const rows: Row[] = [...latest.values()].map(({ cycle, card, assignment, issue }) => {
    const a = assignment ? assignments.get(assignment) : undefined
    const request = card.request_id ? requests.get(card.request_id) : undefined
    if (request) represented.add(request.id)
    const state = a?.state ?? request?.state ?? 'awaiting_dispatch'
    return {
      cycle,
      id: card.key,
      summary: request?.envelope.summary ?? card.brief,
      brief: card.brief,
      criteria: card.done_criteria,
      origin: request
        ? (assignments.get(request.requester)?.member ?? "来源成员未知")
        : a?.created_by === 'superagent'
          ? 'superagent'
          : '用户',
      member: a?.member ?? card.member,
      state: terminal.includes(state) ? state : a?.unreported ? 'unreported' : state,
      start: a?.started_at,
      end: a?.ended_at,
      assignment: a,
      request,
      session: a?.session,
      reason: issue ?? a?.wait_reason ?? request?.reason ?? (state === "failed" ? a?.report?.summary : null),
    }
  })
  for (const request of tree.delegations) {
    if (represented.has(request.id)) continue
    rows.push({
      cycle: request.cycle,
      id: request.id,
      summary: request.envelope.summary,
      brief: request.envelope.brief,
      criteria: request.envelope.done_criteria ?? '',
      origin: assignments.get(request.requester)?.member ?? "来源成员未知",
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
    if (control?.brief) {
      row.brief = control.brief
      row.criteria = control.done_criteria
    }
    row.summary = control?.brief ? shortTitle(row.brief) : row.request?.envelope.summary || shortTitle(row.brief)
    if (terminal.includes(row.state)) continue
    const preparing = tree.board.preparing.includes(row.id)
    // 恢复重排可沿用旧会话，绑定会话只限制编辑，不表示本轮已经开始。
    row.frozen = preparing || !!row.assignment?.session || !!row.assignment?.started_at
    if (row.state === 'queued' && preparing) row.state = 'preparing'
    if (
      ['queued', 'awaiting_dispatch'].includes(row.state) &&
      (control?.paused || (tree.board.paused && !control?.released))
    )
      row.state = 'paused'
    if (row.assignment && tree.approvals.some((a) => a.kind === 'permission' && a.assignment === row.assignment?.id && !a.resolution))
      row.state = 'approval'
  }
  return rows
}
