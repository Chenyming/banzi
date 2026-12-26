import { useEffect, useMemo, useRef, useState } from 'react'
import { ArrowUpRight, CircleCheck, FilePlus, ListChecks, Sparkles } from 'lucide-react'
import type { Task } from '../protocol/types'
import { applyFrames, emptyTranscript, foldReferences } from '../protocol/transcript'
import { rpc, watchCurator } from '../store'
import { UsageIndicator } from '../components/usage'
import { RichText } from '../components/content'
import { Button, explain, Problem } from '../components/ui'
import { useAction, useDesk, useQuery } from './hooks'
import { literal, parseRefs, version, type Curator, type Draft, type DraftRef, type Suggestion } from './model'
import { MemoryReferences } from './references'

export function ChatStream({ session, update, retry }: { session: string; update: () => void; retry: number }) {
  const { team, ready, read } = useDesk()
  const [error, setError] = useState<string>()
  const [stream, set] = useState(emptyTranscript)
  const cursor = useRef(0)
  const [attempt, resubscribe] = useState(0)
  useEffect(() => {
    if (!ready) return
    setError(undefined)
    return watchCurator(team.name, session, cursor.current, event => {
      if ('seq' in event) {
        cursor.current = Math.max(cursor.current, event.seq)
        set(prev => applyFrames(prev, [event]))
        if (event.event.type === 'turn_completed') update()
      } else update()
    }, (error, resetCursor) => {
      if (resetCursor) {
        // 不能把回退前的内容与重新读取的事件拼接。重试只订阅仍活动的同一实例。
        cursor.current = 0
        set(emptyTranscript)
        update()
      }
      setError(explain(error) + (resetCursor ? '，请重试以重新读取当前会话。' : ''))
    })
  }, [ready, team.name, session, retry, update, attempt])
  const rows = useMemo(() => foldReferences(stream.rows, stream.deliveryStates), [stream.rows, stream.deliveryStates])
  return <>
    <Problem message={error} retry={() => { update(); resubscribe(n => n + 1) }} />
    {rows.map(row => {
      const event = row.frame.event
      if (row.references) return <MemoryReferences entries={row.references} open={read} key={row.key} />
      if (event.type === 'user_message') return <div key={row.key} className="mem-bubble"><RichText text={event.text} memory={read} /></div>
      if (event.type === 'assistant_delta') return <div key={row.key} className="mem-answer stack">
        <strong className="row"><Sparkles size={15} />记忆管理员</strong><RichText text={event.text} memory={read} /></div>
      if (event.type === 'tool_call_started' || event.type === 'tool_call_updated') {
        return <small className="mem-tool" key={row.key}>{event.type === 'tool_call_started' || event.status === 'running' ? '正在处理' :
          event.status === 'completed' ? '已完成' : '已结束'} · {event.title || '工具调用'}</small>
      }
      if (event.type === 'turn_completed') return <small key={row.key} className="warning">{event.error || '本轮已中断'}</small>
      return null
    })}
    {(stream.turnUsage || stream.totalUsage || stream.sessionUsage || stream.turnCost != null || stream.sessionCost != null) &&
      <UsageIndicator stream={stream} />}
  </>
}

export function DreamProgress({ progress, running }: { progress: NonNullable<Curator['progress']>; running: boolean }) {
  const { read } = useDesk()
  const { total, checked, unchecked, changed_skipped, investigate, insufficient, items } = progress
  return <section className="mem-box stack">
    <strong>Dreaming · {running ? '检查中' : unchecked ? '已中断' : '本轮已结束'}</strong>
    <progress value={checked + changed_skipped} max={total || 1} />
    <span>已查 {checked} · 未查 {unchecked} · 变更跳过 {changed_skipped}</span>
    <small>证据不足 {insufficient} · 待调查 {investigate}</small>
    <details className="mem-details"><summary>本批明细 · {total} 条</summary>
      {items.map((item, index) => <button type="button" key={index} className="mem-nav" disabled={!item.block}
        onClick={() => read({ block: item.block, key: item.key, entry_version: item.entry_version })}>
        <span>{item.title || '不可用'} <code>{version(item.entry_version)}</code></span>
        <small className="right">{item.state === 'checked' ? '已查' : item.state === 'unchecked' ? '未查' : '已跳过'}
          {item.insufficient && ' · 证据不足'}{item.investigate && ' · 待调查'}</small>
      </button>)}
    </details>
  </section>
}

export function DraftCard({ proposal }: { proposal: DraftRef }) {
  const { team, draft, tick } = useDesk()
  const { data, error } = useQuery<Draft>('memory/inbox_read', { team: team.name, proposal_id: proposal.proposal_id }, tick)
  return <div className="mem-box stack">
    <span className="mem-pill amber"><FilePlus size={14} />本组草稿</span>
    <Problem message={error} />
    {data?.candidate && <>
      <strong>{data.title || data.candidate.key}</strong>
      <small>{data.candidate.block} / {data.candidate.to_key || data.candidate.key}</small>
      {data.revision !== proposal.expected_revision && <small>提交后有新修订</small>}
      <Button onClick={() => draft(proposal.proposal_id)}>{data.status === 'closed' ? '查看采纳记录' : '查看草稿差异'}</Button>
    </>}
    {data?.status === 'discarded' && <small>已丢弃</small>}
  </div>
}

export function TaskSuggestion({ suggestion, request }: { suggestion: Suggestion; request: string }) {
  const { team, task } = useDesk()
  const [title, set] = useState(suggestion.title)
  const [goal, change] = useState(suggestion.prompt)
  const [refs, select] = useState(suggestion.refs.map(literal).join('\n'))
  const [deliverables, edit] = useState(suggestion.deliverables)
  const [created, done] = useState<Task>()
  const action = useAction()
  if (created) return <Button onClick={() => task(created.id)}><CircleCheck size={15} />已创建 {created.id}<ArrowUpRight size={15} /></Button>
  return <details className="mem-box mem-details" open>
    <summary><ListChecks size={15} />普通任务预览</summary>
    <section className="mem-form stack">
      <small>本批创建一个普通任务。只提交以下字段，管理员对话和草稿留在工作台。</small>
      <label>任务标题<input value={title} onChange={e => set(e.target.value)} /></label>
      <label>目标<textarea value={goal} rows={4} onChange={e => change(e.target.value)} /></label>
      <label>引用 · 每行一项<textarea value={refs} rows={2} onChange={e => select(e.target.value)} /></label>
      <label>交付要求<textarea value={deliverables} rows={3} onChange={e => edit(e.target.value)} /></label>
      <Problem message={action.error} />
      <Button variant="primary" disabled={action.busy || !title.trim() || !goal.trim() || !deliverables.trim()}
        onClick={() => void action.run(async () => done(await rpc<Task>('tasks/create', {
          team: team.name, title: title.trim(), prompt: goal.trim() + '\n\n交付要求\n' + deliverables.trim(),
          memory: { refs: parseRefs(refs) }, idempotency_key: 'curator-' + request, driver: 'me',
        })))}>确认创建普通任务</Button>
    </section>
  </details>
}
