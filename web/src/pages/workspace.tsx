import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type KeyboardEvent, type PointerEvent } from 'react'
import { PanelLeft, Maximize2, Minimize2 } from 'lucide-react'
import { toast } from 'sonner'
import { Agents } from '../components/session'
import { WorkspaceFiles, type WorkspaceRoot } from '../components/files'
import { Button, explain, IconButton } from '../components/ui'
import type { AttentionActions } from '../components/attention'
import type { TaskTree } from '../protocol/types'
import { reloadResource, rpc, useData } from '../store'

const sizes = new Map<string, { top: number; files: number; agents: number }>()
export function Workspace({ tree, roots, session, select, changes, actions }: {
  tree: TaskTree; roots: WorkspaceRoot[]; session?: string; select: (s?: string) => void
  changes: (assignment?: string) => void; actions: AttentionActions
}) {
  const root = useRef<HTMLDivElement>(null)
  const conversations = useRef<HTMLDivElement>(null)
  const [max, setMax] = useState<'files' | 'agents'>()
  const [side, setSide] = useState(true)
  const [saving, setSaving] = useState(false)
  const [layout, setLayout] = useState(() => sizes.get(tree.task.id) ?? { top: 50, files: 22, agents: 22 })
  const ready = useData(s => s.connection.phase === 'ready')
  const policy = tree.board.session_policy ?? 'reuse'
  const blocked = tree.board.edit_blocked
  const canChange = ready && !saving && !blocked && !tree.task.ended_at
  const set = (field: keyof typeof layout, value: number) => {
    const [min, limit] = field === 'top' ? [20, 80] : [13, 48]
    setLayout(old => {
      const next = { ...old, [field]: Math.max(min, Math.min(limit, value)) }
      sizes.set(tree.task.id, next)
      return next
    })
  }
  const reading = useRef(0)
  useLayoutEffect(() => {
    if (conversations.current && !session) conversations.current.scrollTop = reading.current
  }, [session, max])
  useEffect(() => {
    function escape(e: globalThis.KeyboardEvent) {
      if (e.key !== 'Escape' || document.querySelector('[role="dialog"]')) return
      if (max) setMax(undefined)
      else if (session) select(undefined)
    }
    window.addEventListener('keydown', escape)
    return () => window.removeEventListener('keydown', escape)
  }, [max, select, session])

  function separator(field: keyof typeof layout, label: string) {
    const vertical = field !== 'top'
    function move(e: PointerEvent<HTMLDivElement>) {
      if (!e.currentTarget.hasPointerCapture(e.pointerId) || !root.current) return
      const rect = root.current.getBoundingClientRect()
      set(field, 100 * (vertical ? (e.clientX - rect.left) / rect.width : (e.clientY - rect.top) / rect.height))
    }
    function key(e: KeyboardEvent<HTMLDivElement>) {
      const delta = vertical ? { ArrowLeft: -4, ArrowRight: 4 } : { ArrowUp: -5, ArrowDown: 5 }
      const diff = delta[e.key as keyof typeof delta]
      if (e.key !== 'Home' && diff == null) return
      e.preventDefault()
      set(field, e.key === 'Home' ? vertical ? 22 : 50 : layout[field] + diff!)
    }
    return <div className={`workspace-divider ${vertical ? 'vertical' : 'horizontal'}`} role="separator" tabIndex={0}
      aria-label={label} aria-orientation={vertical ? 'vertical' : 'horizontal'} aria-valuenow={Math.round(layout[field])}
      aria-valuemin={vertical ? 13 : 20} aria-valuemax={vertical ? 48 : 80}
      onPointerDown={e => e.currentTarget.setPointerCapture(e.pointerId)} onPointerMove={move}
      onDoubleClick={() => set(field, vertical ? 22 : 50)} onKeyDown={key} />
  }
  async function change(policy: string) {
    setSaving(true)
    try { await rpc('tasks/set_session_policy', { task: tree.task.id, revision: tree.board.revision, policy }) }
    catch (error) { toast.error(explain(error)) }
    finally { reloadResource(`task:${tree.task.id}`); setSaving(false) }
  }

  return <div ref={root} className="task-workspace" style={{
    '--file-weight': layout.top, '--chat-weight': 100 - layout.top,
    '--file-width': `${layout.files}%`, '--agent-width': `${layout.agents}%`,
  } as CSSProperties}>
    <section className="workspace-top" aria-label="项目文件" hidden={max === 'agents'}>
      <WorkspaceFiles roots={roots} openFile={actions.openFile} divider={separator('files', '调整文件侧栏宽度')} tools={current => <>
        <Button className="workspace-commit-link" onClick={() => changes([...tree.assignments].reverse()
          .find(a => a.branch && a.branch === current.branch)?.id)}>查看改动并提交</Button>
        <IconButton label={max === 'files' ? '还原文件区' : '最大化文件区'} onClick={() => setMax(max === 'files' ? undefined : 'files')}>
          {max === 'files' ? <Minimize2 size={16} /> : <Maximize2 size={16} />}
        </IconButton>
      </>} />
    </section>
    {!max && separator('top', '调整文件与会话区高度')}
    <section className="workspace-bottom" aria-label="Agent 会话区" hidden={max === 'files'}>
      <Agents tree={tree} selected={session} select={select} actions={actions} sidebar={side}
        divider={separator('agents', '调整 Agent 侧栏宽度')} conversations={conversations}
        remember={top => { if (!session) reading.current = top }}
        tools={<>
          <IconButton label={side ? '折叠 Agent 侧栏' : '展开 Agent 侧栏'} aria-pressed={side} onClick={() => setSide(!side)}><PanelLeft size={16} /></IconButton>
          <label className="row" title={blocked ?? undefined}>执行会话
            <select aria-label="执行会话" disabled={!canChange} value={policy} onChange={e => void change(e.target.value)}>
              <option value="reuse">使用同一会话</option>
              <option value="new">默认新开</option>
            </select>
          </label>
          <Button className="right" onClick={() => setMax(max === 'agents' ? undefined : 'agents')}>{max === 'agents' ? '还原工作区' : '会话区全屏'}</Button>
        </>} />
    </section>
  </div>
}
