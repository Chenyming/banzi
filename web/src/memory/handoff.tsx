import { useContext, useState } from 'react'
import { BookMarked, Inbox, Sparkles } from 'lucide-react'
import { Button, IconButton, Modal, Picker, Problem } from '../components/ui'
import type { Session, TaskTree } from '../protocol/types'
import type { Row } from '../protocol/transcript'
import { MemoryNavigation, useQuery } from './hooks'
import { selectRow, type Messages, type Page, type Picked, type Summary } from './model'

export function TaskMaterials({ tree }: { tree: TaskTree }) {
  const [open, show] = useState(false)
  const [round, select] = useState<number>()
  const [selected, set] = useState<string[]>([])
  const navigate = useContext(MemoryNavigation)
  const { task, completion_history, assignments } = tree
  const cycle = round ?? task.cycle
  const available = [...new Set([task.cycle, ...completion_history.map(c => c.cycle), ...assignments.map(a => a.cycle)])]
  const scope = { task: task.id, cycle }
  const drafts = useQuery<Page<Summary>>('memory/inbox_list', open ? { team: task.team, ...scope, limit: 50 } : undefined)
  const summary = completion_history.find(c => c.cycle === cycle)?.summary
  const materials: Picked[] = []
  if (summary) materials.push({ title: `${task.id} 第 ${cycle} 轮摘要 · ${summary.slice(0, 80)}`, value: { kind: 'summary', ...scope } })
  for (const a of assignments) {
    if (a.cycle !== cycle || !a.report) continue
    materials.push({ title: `${a.member} · 第 ${cycle} 轮报告 · ${a.report.summary.slice(0, 80)}`,
      value: { kind: 'report', ...scope, assignment: a.id } })
  }
  for (const d of drafts.data?.items ?? []) materials.push({ ...selectRow(d), title: `第 ${cycle} 轮草稿 · ${d.title}` })
  const picked = materials.filter(item => selected.includes(JSON.stringify(item.value)))
  return <>
    <Button onClick={() => { select(task.cycle); set([]); show(true) }}><BookMarked size={15} />任务记忆</Button>
    {open && <Modal title="选择任务材料" close={() => show(false)}>
      <div className="mem-form stack">
        <strong>{task.title} · {task.id}</strong>
        <Picker label="工作轮次" value={String(cycle)} change={v => { select(Number(v)); set([]) }}
          options={available.map(c => ({ value: String(c), label: `第 ${c} 轮` }))} />
        <Button onClick={() => { show(false); navigate(task.team, { inbox: scope }) }}><Inbox size={15} />查看本轮草稿{drafts.data && ' · ' + drafts.data.total}</Button>
        <Problem message={drafts.error} retry={drafts.retry} />
        {materials.map(item => {
          const id = JSON.stringify(item.value)
          return <label className="row mem-box" key={id}>
            <input type="checkbox" checked={selected.includes(id)} onChange={e => set(e.target.checked ? [...selected, id] : selected.filter(n => n !== id))} />
            {item.title}
          </label>
        })}
        {!materials.length && <small>本轮还没有可选摘要、报告或草稿。</small>}
        <p>可从成员或带队人会话中另选消息。管理员收到材料前会再次核对范围。</p>
        <div className="row actions">
          <Button onClick={() => show(false)}>取消</Button>
          <Button variant="primary" disabled={!picked.length} onClick={() => { show(false); navigate(task.team, { materials: picked }) }}>
            <Sparkles size={15} />加入管理员对话 · {picked.length}</Button>
        </div>
      </div>
    </Modal>}
  </>
}

export function SessionMaterials({ session, rows, older }: { session: Session; rows: Row[]; older?: () => void }) {
  const navigate = useContext(MemoryNavigation)
  const [open, show] = useState(false)
  const [selected, set] = useState<number[]>([])
  const messages = rows.flatMap(({ frame: { event, seq } }) => event.type === 'user_message' || event.type === 'assistant_delta'
    ? [{ seq, label: event.type === 'user_message' ? '输入' : '助手', text: event.text }] : [])
  const source: Messages = { kind: 'messages', session: session.id,
    messages: messages.filter(m => selected.includes(m.seq)).map(m => m.seq), task: session.task || undefined, cycle: session.cycle ?? undefined }
  const title = [session.member, session.task, session.cycle && `第 ${session.cycle} 轮`, `${source.messages.length} 条消息`].filter(Boolean).join(' · ')
  const invalid = !selected.length || source.messages.length !== selected.length
  return <>
    <IconButton label="选取消息作为记忆依据" onClick={() => { set([]); show(true) }}><BookMarked size={15} /></IconButton>
    {open && <Modal title="选取消息作为记忆依据" close={() => show(false)}>
      <div className="mem-form stack">
        <strong>{title}</strong>
        <small>同一会话可选择 1–20 条用户或助手消息。附件和工具输出不随消息带入。</small>
        {older && <Button onClick={older}>显示更早消息</Button>}
        {messages.map(m => <label key={m.seq} className="row mem-box">
          <input type="checkbox" checked={selected.includes(m.seq)} disabled={selected.length === 20 && !selected.includes(m.seq)}
            onChange={e => set(e.target.checked ? [...selected, m.seq] : selected.filter(id => id !== m.seq))} />
          <span><strong>{m.label} · {m.seq}</strong>　{m.text}</span>
        </label>)}
        {!messages.length && <p>暂无可选消息</p>}
        <div className="mem-dialog-footer row actions wrap">
          <Button disabled={invalid} onClick={() => { show(false); navigate(session.team, { draft: source }) }}>作为草稿依据</Button>
          <Button variant="primary" disabled={invalid} onClick={() => { show(false); navigate(session.team, { materials: [{ title, value: source }] }) }}>加入管理员对话</Button>
        </div>
      </div>
    </Modal>}
  </>
}
