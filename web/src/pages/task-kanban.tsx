import { useEffect, useState } from 'react'
import { Plus, ChevronRight } from 'lucide-react'
import type { Assignment, Delegation, TaskTree, Team } from '../protocol/types'
import { RichText, PathChip, display } from '../components/content'
import { Blank, Button, Modal, Status, elapsed, terminalTask } from '../components/ui'
import { reloadResource, rpc, useData } from '../store'
import { eligibleMembers, FormDialog } from './forms'

type Cancel = (kind: 'cancel-assignment' | 'cancel-request', id: string) => void

interface Row {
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

function rowsFor(tree: TaskTree): Row[] {
  const assignments = new Map(tree.assignments.map(a => [a.id, a]))
  const requests = new Map(tree.delegations.map(r => [r.id, r]))
  const represented = new Set<string>()
  const rows = tree.board.published.map(({ card, assignment, curation_state, curation_session, issue }) => {
    const a = assignment ? assignments.get(assignment) : undefined
    const request = card.request_id ? requests.get(card.request_id) : undefined
    if (request) represented.add(request.id)
    return {
      id: request?.id ?? card.key, summary: request?.envelope.summary ?? card.brief,
      brief: card.brief, criteria: card.done_criteria,
      origin: request ? assignments.get(request.requester)?.member ?? request.requester : a?.created_by === 'superagent' ? 'superagent' : '用户',
      member: a?.member ?? card.member, state: a?.unreported ? 'unreported' : curation_state ?? a?.state ?? request?.state ?? 'awaiting_dispatch',
      assignment: a, request, session: a?.session ?? curation_session, reason: issue ?? request?.reason ?? a?.wait_reason,
    }
  })
  for (const request of tree.delegations) {
    if (represented.has(request.id)) continue
    rows.push({
      id: request.id, summary: request.envelope.summary, brief: request.envelope.brief, criteria: request.envelope.done_criteria ?? "",
      origin: assignments.get(request.requester)?.member ?? request.requester,
      member: null, state: request.state === 'pending' ? 'awaiting_dispatch' : request.state,
      assignment: undefined, request, session: undefined, reason: request.reason,
    })
  }
  return rows
}

function WaitingTime({ since }: { since: string }) {
  const [now, setNow] = useState(Date.now)
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 1000)
    return () => window.clearInterval(timer)
  }, [])
  return <span>已等待 {elapsed(since, null, now)}</span>
}

function CardDetail({ row, tree, close, chat, assign, cancel, openFile }: {
  row: Row; tree: TaskTree; close: () => void; chat: (id: string) => void
  assign: (id: string) => void; cancel: Cancel; openFile: (path: string) => void
}) {
  const [editing, setEditing] = useState(false)
  const [revision, setRevision] = useState(tree.board.revision)
  const [brief, setBrief] = useState(row.brief)
  const [criteria, setCriteria] = useState(row.criteria ?? '')
  const ready = useData(s => s.connection.phase === 'ready')
  const active = !terminalTask(tree.task.state)
  const canEdit = active && row.assignment?.state === 'queued' && !row.assignment.session && !row.assignment.started_at
  const report = row.assignment?.report ?? row.request?.report
  if (editing && canEdit) return <FormDialog wide title="编辑排队任务卡" close={() => setEditing(false)} disabled={!brief.trim()}
    submit={() => rpc('tasks/update_card_brief', { assignment: row.assignment!.id, revision, brief, done_criteria: criteria })}
    complete={() => { reloadResource(`task:${tree.task.id}`); close() }}>
    <label>发给 Agent 的说明<textarea rows={8} value={brief} onChange={event => setBrief(event.target.value)} /></label>
    <label>完成标准<textarea rows={4} value={criteria} onChange={event => setCriteria(event.target.value)} /></label>
  </FormDialog>
  return <Modal wide title="任务卡详情" close={close}>
    <div className="kanban-detail stack">
      <dl className="kanban-meta">
        <div><dt>来源</dt><dd>{row.origin}</dd></div>
        <div><dt>执行方</dt><dd>{row.member ?? '待选择'}</dd></div>
        <div><dt>状态</dt><dd><Status state={row.state} /></dd></div>
      </dl>
      {row.assignment && <small className="muted">
        派发方式 {row.assignment.dispatch_method === 'target_hint' ? '按来源建议自动派发' : row.assignment.created_by === 'superagent' ? 'superagent' : '用户'} · {row.assignment.id} ·
        {row.assignment.started_at ? ' 开始于 ' : ' 入队于 '}{new Date(row.assignment.started_at ?? row.assignment.created_at).toLocaleString()}
      </small>}
      {row.request?.state === 'pending' && <small className="muted">
        投递于 {new Date(row.request.created_at).toLocaleString()} · <WaitingTime since={row.request.created_at} />
      </small>}
      {row.assignment?.state === 'queued' && <small className="muted"><WaitingTime since={row.assignment.created_at} /></small>}
      {row.assignment?.state === 'running' && row.assignment.activity && <small className="muted">最近活动 · {row.assignment.activity}</small>}
      {row.assignment?.unreported && <p className="notice warning">本轮已结束，成员没有上报终态。可打开工作台会话补充说明或取消分派。</p>}
      {row.assignment?.commit_sha && <small>关联提交 <code>{row.assignment.commit_sha}</code></small>}
      {row.reason && <p className="muted">{row.reason}</p>}
      <section><h3>执行说明</h3><RichText text={row.brief} /></section>
      {row.criteria && <section><h3>完成标准</h3><RichText text={row.criteria} /></section>}
      {row.request && <section><h3>委派方式</h3>{row.request.envelope.mode === 'handoff' ? '独立移交' : '请求协助'}</section>}
      {!!row.request?.envelope.refs.length && <section className="stack">
        <h3>交接材料</h3>
        {row.request?.envelope.refs.map(path => <PathChip key={path} path={`${tree.task.task_dir}/${path}`} open={openFile} />)}
      </section>}
      {report && <section className="stack"><h3>执行报告</h3><RichText text={report.summary} />
        {report.result != null && <pre className="payload">{display(report.result)}</pre>}
        {report.artifacts?.map(path => <PathChip key={path} path={`${tree.task.task_dir}/artifacts/${path}`} open={openFile} />)}
      </section>}
      <div className="row wrap actions">
        {row.session && <Button onClick={() => { close(); chat(row.session!) }}>打开工作台会话</Button>}
        {canEdit && <Button disabled={!ready} onClick={() => {
          setRevision(tree.board.revision); setBrief(row.brief); setCriteria(row.criteria ?? ''); setEditing(true)
        }}>编辑发给 Agent 的说明</Button>}
        {active && row.request?.state === 'pending' && <>
          <Button variant="danger" disabled={!ready} onClick={() => { close(); cancel('cancel-request', row.request!.id) }}>取消请求</Button>
          <Button variant="primary" disabled={!ready} onClick={() => { close(); assign(row.request!.id) }}>分派成员</Button>
        </>}
        {active && row.assignment && ['queued', 'running', 'waiting', 'blocked'].includes(row.assignment.state) &&
          <Button variant="danger" disabled={!ready} onClick={() => { close(); cancel('cancel-assignment', row.assignment!.id) }}>取消分派</Button>}
      </div>
    </div>
  </Modal>
}

function BatchDispatch({ tree, pending, team, close }: {
  tree: TaskTree; pending: Row[]; team: Team; close: () => void
}) {
  const [choices, setChoices] = useState<Record<string, string>>({})
  const [errors, setErrors] = useState<Record<string, string>>({})
  const [submitted, setSubmitted] = useState<string[]>([])
  const rows = pending.filter(row => !submitted.includes(row.id))
  const selected = rows.filter(row => choices[row.id])
  async function submit() {
    const failed: Record<string, string> = {}
    const sent: string[] = []
    for (const row of selected) {
      try {
        await rpc('tasks/assign', {
          task: tree.task.id, request_id: row.id, member: choices[row.id],
          brief: row.brief, done_criteria: row.criteria || undefined,
        })
        sent.push(row.id)
      } catch (error) {
        failed[row.id] = error instanceof Error ? error.message : String(error)
      }
    }
    setSubmitted(old => [...old, ...sent])
    setErrors(failed)
    reloadResource(`task:${tree.task.id}`)
    if (Object.keys(failed).length) throw new Error(`已派发 ${sent.length} 张，${Object.keys(failed).length} 张未能派发。`)
  }
  return <FormDialog wide title="批量分派" close={close} label={`确认分派 ${selected.length} 张`}
    disabled={!selected.length} submit={submit}>
    {rows.map(row => <label key={row.id}>{row.summary} · 来源 {row.origin}
      <select aria-label={`为「${row.summary}」选择成员`} value={choices[row.id] ?? ''}
        onChange={event => setChoices({ ...choices, [row.id]: event.target.value })}>
        <option value="">暂不分派</option>
        {eligibleMembers(team, row.origin).map(m => <option key={m.id} value={m.id}>
          {m.id} · {m.description}{m.id === row.request?.envelope.target_hint ? '（来源建议）' : ''}
        </option>)}
      </select>
      {errors[row.id] && <small className="notice warning">{errors[row.id]}</small>}
    </label>)}
  </FormDialog>
}

export function TaskKanban({ tree, team, chat, assign, cancel, openFile }: {
  team?: Team
  tree: TaskTree; chat: (id: string) => void; assign: (id?: string) => void; cancel: Cancel; openFile: (path: string) => void
}) {
  const [selected, setSelected] = useState<string>()
  const ready = useData(s => s.connection.phase === 'ready')
  const rows = rowsFor(tree)
  const [batch, setBatch] = useState(false)
  const pending = rows.filter(row => row.request?.state === 'pending')
  const detail = rows.find(row => row.id === selected)
  return <div className="stack task-kanban">
    {!terminalTask(tree.task.state) && <div className="row actions">
      {team && pending.length > 1 && <Button disabled={!ready || !!tree.board.edit_blocked} onClick={() => setBatch(true)}>批量分派</Button>}
      <Button variant="primary"
      disabled={!ready || (tree.task.state !== 'running' && !tree.task.recovery_pending) || !!tree.board.edit_blocked} onClick={() => assign()}><Plus size={16} />分派任务</Button></div>}
    {tree.board.reason && <p className="notice warning">{tree.board.reason}</p>}
    {rows.length ? <div className="card kanban-list">
      <div className="kanban-row kanban-heading" aria-hidden="true"><span>任务概要</span><span>来源</span><span>执行方</span><span>状态</span><span /></div>
      {rows.map(row => <button type="button" key={row.id} className="kanban-row" onClick={() => setSelected(row.id)}>
        <strong className="kanban-summary">{row.summary}</strong>
        <span className="kanban-party" aria-label={`来源 ${row.origin}`}>{row.origin}</span>
        <span className="kanban-party" aria-label={`执行方 ${row.member ?? '待选择'}`}>{row.member ?? '待选择'}</span>
        <span><Status state={row.state} /></span>
        <ChevronRight size={17} aria-hidden="true" />
      </button>)}
    </div> : <Blank>暂无任务卡</Blank>}
    {batch && team && <BatchDispatch team={team} tree={tree} pending={pending} close={() => setBatch(false)} />}
    {detail && <CardDetail key={detail.id} row={detail} tree={tree} close={() => setSelected(undefined)}
      chat={chat} assign={assign} cancel={cancel} openFile={openFile} />}
  </div>
}
