import { useState } from 'react'
import { toast } from 'sonner'
import type { TaskTree } from '../protocol/types'
import { deliveryReviews } from '../protocol/workspace'
import { reloadResource, rpc, useData } from '../store'
import { Button, explain, Status } from './ui'

export function Mailbox({ tree }: { tree: TaskTree }) {
  const ready = useData(s => s.connection.phase === 'ready')
  const [selected, select] = useState('')
  const [reason, setReason] = useState('')
  const [busy, setBusy] = useState(false)
  const task = tree.task.id
  const deliveries = deliveryReviews(tree)
  if (!deliveries.length) return null
  const retries = deliveries.filter(item => item.retry_allowed).length
  async function review(id: string, decision: string) {
    setBusy(true)
    try {
      await rpc('tasks/review_delivery', { task, delivery_id: id, decision, reason: reason.trim() })
      reloadResource(`task:${task}`)
      select('')
      setReason('')
    } catch (error) { toast.error(explain(error)) } finally { setBusy(false) }
  }
  return <details className="detail"><summary>待处理投递
    {deliveries.length > retries && <small> · {deliveries.length - retries} 条待核查</small>}
    {retries > 0 && <small> · {retries} 条可重发</small>}</summary>
    {[...deliveries].reverse().map(item => <div id={'review-'+item.delivery_id} className="stack mailbox-entry" key={item.delivery_id}>
      <div className="row wrap"><strong>{item.session?.member ?? '原会话不可用'}</strong>
        {item.session?.cycle && <small>第 {item.session.cycle} 次工作</small>}
        <code>{item.session_id}</code><Status state={item.state} /></div>
      {(item.session?.status === 'closed' || item.session?.cycle !== tree.task.cycle) && <small className="muted">仅核查历史投递，确认未送达后不会重发。</small>}
      {item.preview && <p>{item.preview}</p>}
      {item.reason && <small>{item.reason}</small>}
      {selected !== item.delivery_id
        ? <Button variant="ghost" onClick={() => { select(item.delivery_id); setReason('') }}>{item.retry_allowed ? '重新投递' : '人工核查'}</Button>
        : <div className="stack"><label>核查依据<input value={reason} onChange={e => setReason(e.target.value)} /></label>
          <div className="row">{(item.retry_allowed ? [['retry', '确认重新投递']] : [['delivered', '确认已送达'], ['undelivered', '确认未送达']]).map(([decision, label]) =>
            <Button key={decision} disabled={!ready || busy || !reason.trim()} onClick={() => void review(item.delivery_id, decision)}>{label}</Button>)}</div></div>}
    </div>)}
  </details>
}
