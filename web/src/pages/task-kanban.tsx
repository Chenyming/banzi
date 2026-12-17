import { rowsFor, type Row } from '../protocol/task-desk'
import { toast } from 'sonner'
import { CardOverview, Parties } from './task-overview'
import { Mailbox } from '../components/delivery'
import { useEffect, useState } from 'react'
import { Plus } from 'lucide-react'
import type { TaskTree, Team } from '../protocol/types'
import { RichText, PathChip, display } from '../components/content'
import { Blank, Button, Modal, Status, elapsed, terminalTask, explain, statusLabel } from '../components/ui'
import { reloadResource, rpc, useData } from '../store'
import { eligibleMembers, FormDialog } from './forms'

type Cancel = (kind: 'cancel-assignment' | 'cancel-request', id: string) => void

function WaitingTime({ since }: { since: string }) {
  const [now, setNow] = useState(Date.now)
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 1000)
    return () => window.clearInterval(timer)
  }, [])
  return <span>已等待 {elapsed(since, null, now)}</span>
}

function CardDetail({ row, tree, close, chat, assign, cancel, openFile, edit }: {
  edit: (row:Row)=>void
  row: Row; tree: TaskTree; close: () => void; chat: (id: string) => void
  assign: (id: string) => void; cancel: Cancel; openFile: (path: string) => void
}) {
  const ready = useData(s => s.connection.phase === 'ready')
  const active = !terminalTask(tree.task.state)
  const canEdit = active && row.assignment?.state === 'queued' && !row.frozen
  const report = row.assignment?.report ?? row.request?.report
  return <Modal wide title="任务卡详情" close={close}>
    <div className="kanban-detail stack">
      <dl className="kanban-meta">
        <div><dt>来源</dt><dd>{row.origin}</dd></div>
        <div><dt>执行者</dt><dd>{row.member ?? '待选择'}</dd></div>
        <div><dt>状态</dt><dd><Status state={row.state} /></dd></div>
      </dl>
      {row.assignment && <small className="muted">
        派发方式 {row.assignment.dispatch_method === 'target_hint' ? '按来源建议自动派发' : row.assignment.created_by === 'superagent' ? 'superagent' : '用户'} ·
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
      {row.request && <p className="muted">报告回送给 {row.origin}，{row.request.delivered ? '已登记回送' : '等待回送'}</p>}
      {row.request && row.request.envelope.brief !== row.brief && <details><summary>来源原文</summary><RichText text={row.request.envelope.brief} /></details>}
      {row.assignment && <Mailbox recipient={row.member ?? undefined} task={tree.task.id} deliveries={tree.deliveries.filter(d=>d.assignment_id===row.assignment?.id)} />}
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
          close(); edit(row)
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

function EditCard({ tree, team, row, close }: { tree: TaskTree; team?: Team; row: Row; close: () => void }) {
  const [revision] = useState(tree.board.revision)
  const [member, setMember] = useState(row.member ?? '')
  const [brief, setBrief] = useState(row.brief)
  const [criteria, setCriteria] = useState(row.criteria ?? '')
  const independent = tree.board.controls.some((c) => c.card === row.id && c.paused)
  const [pause, setPause] = useState(row.state === 'paused')
  const continuation = tree.board.published.find((c) => c.card.key === row.id)?.card.continue_of
  const choices = eligibleMembers(team, row.request ? row.origin : undefined)
  return (
    <FormDialog
      wide
      title="编辑任务卡"
      close={close}
      label={pause ? '保存并保持暂停' : '保存'}
      disabled={!brief.trim() || (!!row.assignment && !member)}
      submit={() =>
        rpc('tasks/control_card', {
          task: tree.task.id,
          revision,
          card: row.id,
          action: pause ? 'edit_paused' : 'edit',
          member: member || undefined,
          brief: brief.trim(),
          done_criteria: criteria.trim(),
        })
      }
      complete={() => reloadResource(`task:${tree.task.id}`)}
    >
      <label>
        执行者
        <select value={member} disabled={!!continuation} onChange={(e) => setMember(e.target.value)}>
          {!row.assignment && <option value="">待选择</option>}
          {choices.map((m) => (
            <option key={m.id} value={m.id}>
              {m.id}
            </option>
          ))}
        </select>
      </label>
      <label>
        发给 Agent 的说明
        <textarea rows={7} value={brief} onChange={(e) => setBrief(e.target.value)} />
      </label>
      <label>
        完成标准
        <textarea rows={3} value={criteria} onChange={(e) => setCriteria(e.target.value)} />
      </label>
      <label>
        <input type="checkbox" disabled={independent} checked={pause} onChange={(e) => setPause(e.target.checked)} />{' '}
        设置独立暂停点
      </label>
      {row.state === 'paused' && <small>保存不会启动任务，核对后可在看板继续。</small>}
      {tree.board.revision !== revision && (
        <p className="notice warning">看板已更新，输入已保留。请重新核对后再编辑。</p>
      )}
    </FormDialog>
  )
}

export function TaskKanban({
  tree,
  team,
  chat,
  assign,
  cancel,
  openFile,
  overview = false,
  approvals,
}: {
  team?: Team
  tree: TaskTree
  chat: (id: string) => void
  assign: (id?: string) => void
  cancel: Cancel
  openFile: (path: string) => void
  overview?: boolean
  approvals: (assignment?: string) => void
}) {
  const [selected, setSelected] = useState<string>()
  const [editing, edit] = useState<Row>()
  const [filter, setFilter] = useState('')
  const [batch, setBatch] = useState(false)
  const [busy, setBusy] = useState(false)
  const ready = useData((s) => s.connection.phase === 'ready')
  const rows = rowsFor(tree)
  const pending = rows.filter((row) => row.request?.state === 'pending')
  const detail = rows.find((row) => row.id === selected)
  const currentFilter = rows.some((r) => r.state === filter) ? filter : ''
  const visible = rows.filter((row) => !currentFilter || row.state === currentFilter)
  const active = !terminalTask(tree.task.state)
  const disabled = !ready || busy || !!tree.board.edit_blocked
  async function control(action: 'pause' | 'resume', card?: string) {
    setBusy(true)
    try {
      await rpc('tasks/control_card', { task: tree.task.id, revision: tree.board.revision, action, card })
    } catch (error) {
      toast.error(explain(error))
    } finally {
      reloadResource(`task:${tree.task.id}`)
      setBusy(false)
    }
  }
  return (
    <div className="stack task-kanban">
      {overview ? (
        <CardOverview tree={tree} rows={rows} select={setSelected} />
      ) : (
        <>
          <div className="row spread wrap">
            <div className="row wrap">
              <h2>任务总量 {rows.length}</h2>
              <select aria-label="筛选任务状态" value={currentFilter} onChange={(e) => setFilter(e.target.value)}>
                <option value="">全部状态</option>
                {[...new Set(rows.map((r) => r.state))].map((state) => (
                  <option value={state} key={state}>
                    {statusLabel(state)}
                  </option>
                ))}
              </select>
            </div>
            {active && (
              <div className="row wrap desk-actions">
                {team && pending.length > 1 && (
                  <Button disabled={disabled} onClick={() => setBatch(true)}>
                    批量分派
                  </Button>
                )}
                <Button
                  disabled={disabled}
                  aria-label={tree.board.paused ? '恢复全板' : '暂停全板'}
                  onClick={() => void control(tree.board.paused ? 'resume' : 'pause')}
                >
                  {tree.board.paused ? '恢复' : '暂停'}
                </Button>
                <Button
                  variant="primary"
                  disabled={disabled || (tree.task.state !== 'running' && !tree.task.recovery_pending)}
                  onClick={() => assign()}
                >
                  <Plus size={14} />
                  分派任务
                </Button>
              </div>
            )}
          </div>
          {tree.board.paused && (
            <p className="notice warning">全板已暂停，已有和新增任务都将在启动前等待。执行中的工作和人工对话继续。</p>
          )}
          {tree.board.reason && <p className="notice warning">{tree.board.reason}</p>}
          {visible.length ? (
            <div className="card kanban-list">
              <div className="desk-row kanban-heading" aria-hidden>
                <span>任务概要</span>
                <span>状态</span>
                <span>来源</span>
                <span>执行者</span>
                <span>任务操作</span>
              </div>
              {visible.map((row) => (
                <div key={row.id} className="desk-row">
                  <button
                    className="desk-title"
                    title={row.brief}
                    aria-label={row.summary + ' ' + statusLabel(row.state)}
                    onClick={() => setSelected(row.id)}
                  >
                    {row.summary}
                  </button>
                  <Status state={row.state} />
                  <Parties row={row} />
                  <div className="row desk-actions">
                    {active && !row.frozen && ['queued', 'paused', 'awaiting_dispatch'].includes(row.state) ? (
                      <>
                        <Button disabled={disabled} onClick={() => edit(row)}>
                          编辑
                        </Button>
                        {row.state === 'paused' ? (
                          row.member ? (
                            <Button disabled={disabled} onClick={() => void control('resume', row.id)}>
                              {tree.board.paused ? '仅此卡继续' : '继续'}
                            </Button>
                          ) : (
                            <Button disabled={disabled} onClick={() => edit(row)}>
                              选择执行者
                            </Button>
                          )
                        ) : (
                          <Button
                            disabled={disabled}
                            aria-label={'暂停 ' + row.summary}
                            onClick={() => void control('pause', row.id)}
                          >
                            暂停
                          </Button>
                        )}
                      </>
                    ) : row.state === 'approval' ? (
                      <Button onClick={() => approvals(row.assignment?.id)}>处理审批</Button>
                    ) : (
                      <Button onClick={() => setSelected(row.id)}>查看详情</Button>
                    )}
                  </div>
                </div>
              ))}
            </div>
          ) : (
            <Blank>暂无任务卡</Blank>
          )}
        </>
      )}
      {editing && <EditCard tree={tree} team={team} row={editing} close={() => edit(undefined)} />}
      {batch && team && <BatchDispatch team={team} tree={tree} pending={pending} close={() => setBatch(false)} />}
      {detail && (
        <CardDetail
          key={detail.id}
          row={detail}
          tree={tree}
          close={() => setSelected(undefined)}
          chat={chat}
          edit={edit}
          assign={assign}
          cancel={cancel}
          openFile={openFile}
        />
      )}
    </div>
  )
}
