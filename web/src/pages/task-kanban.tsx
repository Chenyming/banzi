import { useState } from 'react'
import { Plus, ChevronRight } from 'lucide-react'
import type { Assignment, CapabilityRequest, TaskTree } from '../protocol/types'
import { RichText, PathChip, display } from '../components/content'
import { Blank, Button, Modal, Status, terminalTask } from '../components/ui'
import { reloadResource, rpc, useData } from '../store'
import { FormDialog } from './forms'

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
  request?: CapabilityRequest
  session?: string | null
  reason?: string | null
  snapshot?: string | null
  format?: string | null
}

function rowsFor(tree: TaskTree): Row[] {
  const assignments = new Map(tree.assignments.map(a => [a.id, a]))
  const requests = new Map(tree.capability_requests.map(r => [r.id, r]))
  const represented = new Set<string>()
  const rows = tree.board.published.map(({ card, assignment, curation_state, curation_session, issue }) => {
    const a = assignment ? assignments.get(assignment) : undefined
    const request = card.request_id ? requests.get(card.request_id) : undefined
    if (request) represented.add(request.id)
    return {
      id: request?.id ?? card.key, summary: request?.envelope.summary ?? card.brief,
      brief: card.brief, criteria: card.done_criteria,
      origin: request ? assignments.get(request.requester)?.member ?? request.requester : a?.created_by === 'superagent' ? 'superagent' : '用户',
      member: a?.member ?? card.member, state: curation_state ?? a?.state ?? request?.state ?? 'awaiting_dispatch',
      assignment: a, request, session: a?.session ?? curation_session, reason: issue ?? request?.reason ?? a?.wait_reason,
      snapshot: card.source_snapshot, format: card.result_format,
    }
  })
  for (const request of tree.capability_requests) {
    if (represented.has(request.id)) continue
    rows.push({
      id: request.id, summary: request.envelope.summary, brief: request.envelope.brief, criteria: request.envelope.done_criteria,
      origin: assignments.get(request.requester)?.member ?? request.requester,
      member: null, state: request.state === 'pending' ? 'awaiting_dispatch' : request.state,
      assignment: undefined, request, session: undefined, reason: request.reason,
      snapshot: request.envelope.source_snapshot, format: request.envelope.result_format,
    })
  }
  return rows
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
      {row.reason && <p className="muted">{row.reason}</p>}
      <section><h3>执行说明</h3><RichText text={row.brief} /></section>
      {row.criteria && <section><h3>完成标准</h3><RichText text={row.criteria} /></section>}
      {row.format && <section><h3>结果格式</h3><pre className="payload">{row.format}</pre></section>}
      {(row.snapshot || row.request?.capability || !!row.request?.envelope.refs.length) && <section className="stack">
        <h3>交接材料</h3>
        {row.snapshot && <code>{row.snapshot}</code>}
        {row.request?.capability && <><strong>{row.request.capability}</strong><pre className="payload">{display(row.request.args)}</pre></>}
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

export function TaskKanban({ tree, chat, assign, cancel, openFile }: {
  tree: TaskTree; chat: (id: string) => void; assign: (id?: string) => void; cancel: Cancel; openFile: (path: string) => void
}) {
  const [selected, setSelected] = useState<string>()
  const ready = useData(s => s.connection.phase === 'ready')
  const rows = rowsFor(tree)
  const detail = rows.find(row => row.id === selected)
  return <div className="stack task-kanban">
    {!terminalTask(tree.task.state) && <div className="row actions"><Button variant="primary"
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
    {detail && <CardDetail key={detail.id} row={detail} tree={tree} close={() => setSelected(undefined)}
      chat={chat} assign={assign} cancel={cancel} openFile={openFile} />}
  </div>
}
