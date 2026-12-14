import { useState } from 'react'
import { Button, explain, Problem, terminalTask } from '../components/ui'
import { reloadResource, rpc, useData } from '../store'
import type { BoardCard, TaskTree } from '../protocol/types'
import { FormDialog } from './forms'

function Draft({ tree, close }: { tree: TaskTree; close: () => void }) {
  const [revision] = useState(tree.board.revision)
  const [cards, setCards] = useState(tree.board.draft)
  const change = (index: number, patch: Partial<BoardCard>) =>
    setCards(current => current.map((card, i) => i === index ? { ...card, ...patch } : card))
  return <FormDialog title="编辑任务板草稿" close={close} label="保存草稿"
    submit={() => rpc('tasks/edit_board', { task: tree.task.id, revision, action: 'save', cards })}
    complete={() => void reloadResource(`task:${tree.task.id}`)}>
    {cards.map((card, i) => <fieldset key={i} className="stack">
      <label>卡片标识<input value={card.key} onChange={e => change(i, { key: e.target.value })} /></label>
      <label>任务说明<textarea value={card.brief} onChange={e => change(i, { brief: e.target.value })} /></label>
      <label>完成条件<input value={card.done_criteria} onChange={e => change(i, { done_criteria: e.target.value })} /></label>
      <label>结果格式（说明或 JSON Schema）<textarea value={card.result_format ?? ''} onChange={e => change(i, { result_format: e.target.value || null })} /></label>
      <label>审查卡片（逗号分隔）<input value={(card.review_of ?? []).join(',')} onChange={e => change(i, { review_of: e.target.value.split(',').map(x => x.trim()) })} onBlur={() => change(i, { review_of: card.review_of?.filter(Boolean) })} /></label>
      {!card.request_id && <label>续接卡片（沿用原成员）<input value={card.continue_of ?? ''} onChange={e => change(i, { continue_of: e.target.value || null, member: null })} /></label>}
      <label>指定成员（可选）<input disabled={!!card.continue_of} value={card.member ?? ''} onChange={e => change(i, { member: e.target.value || null })} /></label>
      <label>前置卡片（逗号分隔）<input value={card.after.join(',')} onChange={e => change(i, { after: e.target.value.split(',').map(x => x.trim()) })} onBlur={() => change(i, { after: card.after.filter(Boolean) })} /></label>
      {card.inputs.map((input, n) => <div className="row wrap" key={n}>
        <label>来源卡片<input value={input.card} onChange={e => change(i, { inputs: card.inputs.map((x, j) => j === n ? { ...x, card: e.target.value } : x) })} /></label>
        <label>产物路径<input value={input.artifact} onChange={e => change(i, { inputs: card.inputs.map((x, j) => j === n ? { ...x, artifact: e.target.value } : x) })} /></label>
        <Button onClick={() => change(i, { inputs: card.inputs.filter((_, j) => j !== n) })}>移除输入</Button>
      </div>)}
      <div className="row"><Button onClick={() => change(i, { inputs: [...card.inputs, { card: '', artifact: '' }] })}>添加输入</Button>
      <Button onClick={() => setCards(cards.filter((_, j) => j !== i))}>删除卡片</Button></div>
    </fieldset>)}
    <Button onClick={() => setCards([...cards, { key: '', brief: '', done_criteria: '', member: null, after: [], inputs: [], request_id: null }])}>添加卡片</Button>
  </FormDialog>
}

const groups = {
  added: '新增', removed: '移除', modified: '修改', affected_completed: '受影响的已完成卡片',
  rebind_queued: '重新绑定排队项', unchanged: '不变',
}
type Issue = { card?: string; field: string; message: string }
interface Validation {
  revision: number
  preview: string
  valid: boolean
  errors: Issue[]
  warnings: Issue[]
  impact: Record<keyof typeof groups, string[]>
}

const curationLabels: Record<string, string> = { queued: '排队中', starting: '启动中', running: '整理中', done: '已完成', failed: '失败' }

export function TaskPlan({ tree }: { tree: TaskTree }) {
  const [dialog, setDialog] = useState<'draft' | 'pause'>()
  const [reason, setReason] = useState('')
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)
  const [validation, setValidation] = useState<Validation>()
  const [redo, setRedo] = useState<string[]>([])
  const ready = useData(s => s.connection.phase === 'ready')
  const plan = tree.board
  if (!plan) return null
  const draining = plan.hold === 'drain' && tree.assignments.some(a => plan.drain.includes(a.id) && ['queued','running','waiting','blocked'].includes(a.state))
  const editable = ready && !terminalTask(tree.task.state) && !busy
  const check = validation?.revision === plan.revision ? validation : undefined
  const affected = check?.impact.affected_completed ?? []
  async function inspect(selection: string[]) {
    setBusy(true)
    setError('')
    setValidation(undefined)
    setRedo(selection)
    try {
      setValidation(await rpc<Validation>('tasks/validate_board', {
        task: tree.task.id, revision: plan.revision, redo: plan.hold ? selection : [],
      }))
    } catch (e) { setError(explain(e)) } finally { setBusy(false) }
  }
  const send = (action: 'publish' | 'publish_only' | 'pause') => rpc<TaskTree['board']>('tasks/edit_board', {
    preview: action !== 'pause' ? check?.preview : undefined,
    task: tree.task.id, revision: plan.revision, action, reason: action === 'pause' && reason ? reason : undefined, redo: action !== 'pause' && plan.hold ? redo : [],
  })
  const canPublish = editable && plan.revision > 0 && !draining && check?.valid !== false && (!plan.hold || !!check)
  async function publish(only = false) {
    setBusy(true)
    setError('')
    try {
      const published = await send(only ? 'publish_only' : 'publish')
      setValidation(undefined)
      setRedo([])
      if (!only && plan.hold && (published.hold === 'interrupted' || tree.task.recovery_pending)) {
        await rpc('tasks/recover', { task: tree.task.id, allow_fresh: false })
      }
    } catch (e) { setError(explain(e)) } finally {
      void reloadResource(`task:${tree.task.id}`)
      setBusy(false)
    }
  }
  return <section className="card padded stack">
    <div className="row spread wrap"><h2 className="section-title">任务编排</h2><div className="row wrap">
      <Button disabled={!editable} onClick={() => setDialog('draft')}>编辑草稿</Button>
      <Button disabled={!editable} onClick={() => void inspect(redo)}>预检与影响</Button>
      {plan.hold && <Button disabled={!canPublish} onClick={() => void publish(true)}>仅发布</Button>}
      <Button variant="primary" disabled={!canPublish} onClick={() => void publish()}>{plan.hold ? '发布并恢复' : '发布草稿'}</Button>
      <Button disabled={!editable || plan.hold === 'failed' || plan.hold === 'interrupted'} onClick={() => setDialog('pause')}>{plan.hold === 'drain' ? '纳入收尾协助' : '设置暂停点'}</Button>
    </div></div>
    <Problem message={error} />
    {check && <div className="stack" aria-live="polite">
      <strong>{check.valid ? '预检通过' : '请先修正发布问题'}</strong>
      {check.errors.map((e,i) => <Problem key={i} message={[e.card,e.field,e.message].filter(Boolean).join(' · ')} />)}
      {check.warnings.map((e,i) => <small key={i}>{[e.card,e.field,e.message].filter(Boolean).join(' · ')}</small>)}
      {(Object.keys(groups) as (keyof typeof groups)[]).map(k => check.impact[k].length > 0 &&
        <div key={k}>{groups[k]} · {check.impact[k].join('、')}</div>)}
      {affected.length > 0 && <div className="row wrap">
        <strong>默认保留已完成结果，可勾选重新执行</strong>
        <Button disabled={!editable} onClick={() => void inspect(redo.filter(k => !affected.includes(k)))}>全部保留</Button>
        <Button disabled={!editable} onClick={() => void inspect([...new Set([...redo, ...affected])])}>全部重做</Button>
      </div>}
    </div>}
    {plan.hold && <strong>{plan.reason ?? '等待用户介入'}</strong>}
    {plan.hold === 'drain' && <strong>{draining ? '正在收尾，可先编辑草稿。需要新增协助时点「纳入收尾协助」。' : '收尾完成，可重排并发布。'}</strong>}
    {plan.drain.length > 0 && <small>暂停点前分派 · {plan.drain.join('、')}</small>}
    <small>版本 {plan.revision} · 草稿 {plan.draft.length} 张 · 已发布 {plan.published.length} 张</small>
    {plan.published.map(({ card, assignment, issue, basis, version, curation_state, curation_session }) => <div className="stack" key={card.key}>
      {plan.hold && plan.draft.some(c => c.key === card.key) && <label><input disabled={!editable} type="checkbox" checked={redo.includes(card.key)} onChange={e => void inspect(e.target.checked ? [...redo, card.key] : redo.filter(k => k !== card.key))} />{affected.includes(card.key) ? "上游已变化，重新执行" : "重新执行"}</label>}
      <strong>{card.key} · {card.brief}</strong><small>{card.done_criteria}</small>
      <small>版本 {version} · {curation_state ? [card.member, curationLabels[curation_state], curation_session].filter(Boolean).join(' · ') : assignment ?? '待派发'}{basis && ` · ${basis}`}{card.after.length > 0 && ` · 等待 ${card.after.join('、')}`}</small>
      {card.continue_of && <small>续接 {card.continue_of}</small>}
      {!!card.review_of?.length && <small>审查 {card.review_of.join('、')}</small>}
      {card.result_format && <small>结果格式 · {card.result_format}</small>}
      {issue && <Problem message={issue} />}
    </div>)}
    {plan.history.length > 0 && <details><summary>历史版本（{plan.history.length}）</summary>
      {plan.history.map(entry => <p key={`${entry.card.key}-${entry.version}`}>{entry.card.key} · 版本 {entry.version} · {entry.curation_state ? curationLabels[entry.curation_state] : entry.assignment ?? '未分派'} · {entry.card.brief}</p>)}
    </details>}
    {dialog === 'draft' && <Draft tree={tree} close={() => setDialog(undefined)} />}
    {dialog === 'pause' && <FormDialog title="设置暂停点" close={() => setDialog(undefined)} submit={() => send('pause')} complete={() => void reloadResource(`task:${tree.task.id}`)}>
      <label>暂停原因<input value={reason} onChange={e => setReason(e.target.value)} /></label>
    </FormDialog>}
  </section>
}
