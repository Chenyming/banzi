import { useState } from 'react'
import { toast } from 'sonner'
import type { Delivery } from '../protocol/types'
import { reloadResource, rpc, useData } from '../store'
import { Button, explain, Status } from './ui'

export function Mailbox({ task, deliveries }: { task: string; deliveries: Delivery[] }) {
  const ready = useData(s => s.connection.phase === 'ready')
  const [selected, select] = useState('')
  const [reason, setReason] = useState('')
  const [busy, setBusy] = useState(false)
  if (!deliveries.length) return null
  const uncertain = deliveries.filter(item => item.state === 'uncertain')
  const latest = uncertain[0] ?? deliveries[deliveries.length - 1]
  async function review(id: string, decision: string) {
    setBusy(true)
    try {
      await rpc('tasks/review_delivery', { task, delivery_id: id, decision, reason: reason.trim() })
      reloadResource(`task:${task}`)
      select('')
      setReason('')
    } catch (error) { toast.error(explain(error)) } finally { setBusy(false) }
  }
  return <details className="detail"><summary>信箱 · {deliveries.length} 条 <Status state={latest.state} />
    {uncertain.length > 0 && <small> {uncertain.length} 条待核查</small>}</summary>
    {[...deliveries].reverse().map(item => <div className="stack mailbox-entry" key={item.delivery_id}>
      <div className="row wrap"><code>{item.delivery_id}</code><Status state={item.state} />
        <small>代次 {item.generation} · {item.turn_id ?? '尚未发送'}</small></div>
      {item.preview && <p>{item.preview}</p>}
      {item.reason && <small>{item.reason}</small>}
      {(item.state === 'uncertain' || item.retry_allowed) && (selected !== item.delivery_id
        ? <Button variant="ghost" onClick={() => { select(item.delivery_id); setReason('') }}>{item.retry_allowed ? '重新投递' : '人工核查'}</Button>
        : <div className="stack"><label>核查依据<input value={reason} onChange={e => setReason(e.target.value)} /></label>
          <div className="row">{(item.retry_allowed ? [['retry', '确认重新投递']] : [['delivered', '确认已送达'], ['undelivered', '确认未送达']]).map(([decision, label]) =>
            <Button key={decision} disabled={!ready || busy || !reason.trim()} onClick={() => void review(item.delivery_id, decision)}>{label}</Button>)}</div></div>)}
    </div>)}
  </details>
}
