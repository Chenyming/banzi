import { AlertTriangle, Check, ChevronRight, CircleHelp, FileDiff, FileText, GitMerge, ListTodo, ShieldAlert } from 'lucide-react'
import { useState } from 'react'
import { toast } from 'sonner'
import { RpcError } from '../protocol/connection'
import type { Answer, Attention, Session, TaskTree } from '../protocol/types'
import { reloadResource, rememberAttention, rpc, useData } from '../store'
import { display, pathFrom, PathChip, RichText } from './content'
import { Blank, Button, clock, explain, Modal, Status } from './ui'

export const attentionKinds: Record<string, [string, typeof ShieldAlert, string]> = {
  permission: ['权限审批', ShieldAlert, 'danger'],
  question: ['提问', CircleHelp, 'warning'],
  merge_confirm: ['合并确认', GitMerge, 'danger'],
  memory_proposal: ['记忆提议', FileDiff, 'warning'],
  task_waiting: ['任务等待', AlertTriangle, 'danger'],
  delegation: ['委派请求', ListTodo, 'warning'],
  access_request: ['目录访问', FileText, 'muted'],
  assignment_ended: ['分派结束', Check, 'muted'],
  breaker_opened: ['熔断', AlertTriangle, 'danger'],
}

const optionNames: Record<string, string> = {
  allow: '允许执行', deny: '拒绝', reject: '退回', merge: '确认按序合并',
  accept: '采纳写入', recover: '恢复任务', recover_fresh: '新建会话继续', confirm_commit: '已手动核对，按原报告结算',
  continue: '继续', cancel: '取消任务', reset: '重置熔断器', ack: '确认已核对',
}

export interface AttentionActions {
  openFile: (path: string, task?: string, team?: string, session?: string) => void
  editConfig: (team: string) => void
  openPlan: (task: string) => void
  openChanges: (task: string) => void
  assignRequest: (task: string, request: string) => void
}

export function AttentionCard({ item, actions, inline = false }: { item: Attention; actions: AttentionActions; inline?: boolean }) {
  const [expanded, setExpanded] = useState(inline)
  const [text, setText] = useState('')
  const [advanced, setAdvanced] = useState(false)
  const [input, setInput] = useState(() => JSON.stringify(item.payload?.input ?? null, null, 2))
  const [submitting, setBusy] = useState(false)
  const busy = submitting || item.payload?.processing === true
  const [already, setAlready] = useState(false)
  const [confirmation, setConfirmation] = useState<string>()
  const connected = useData(s => s.connection.phase === 'ready')
  const [kind, Icon, tone] = attentionKinds[item.kind] ?? [item.kind, AlertTriangle, 'warning']
  const payload = item.payload ?? {}
  const taskTitle=useData(s=>item.task && (s.tasks[item.task] ?? s.board?.running.find(t=>t.task.id===item.task))?.task.title)
  const member = useData(s => {
    const tree = item.task && (s.tasks[item.task] ?? s.board?.running.find(t => t.task.id === item.task))
    const assignment = item.assignment ?? payload.assignment
    return (tree && tree.assignments.find(a => a.id === assignment)?.member)
      || (item.session && (s.sessions[item.session]?.info?.member ?? s.direct[item.session]?.member))
      || (typeof payload.member === 'string' ? payload.member : undefined)
  })
  const action = payload.action as { command?: string; path?: string } | undefined
  const rawPath = payload.path ?? action?.path ?? (payload.input as {path?:string} | undefined)?.path
  const path = typeof rawPath === 'string' ? rawPath : undefined
  const request = typeof payload.request === 'string' ? payload.request : undefined
  const command = action?.command ?? (payload.input as { command?: string } | undefined)?.command
  const question = typeof payload.question === 'string' ? payload.question : undefined
  const proposed = Array.isArray(payload.proposed_diff) ? payload.proposed_diff as { path: string; old_path?: string; patch?: string }[] : []
  const options = item.options ?? []
  const mergeOrder = Array.isArray(payload.members) ? payload.members : []
  const reason = typeof payload.reason === 'string' ? payload.reason : undefined
  const resolved = item.resolution
  const label = (id: string, fallback?: string) => {
    if (item.kind === 'question') return fallback ?? id
    return optionNames[id] ?? fallback ?? id
  }

  async function resolveFile(value: string) {
      let path = pathFrom(value)
      if (!path && item.session) {
        const session = await rpc<Session>('sessions/get', { session: item.session })
        path = pathFrom(value, session.cwd)
      }
      if (!path && item.task) {
        const tree = await rpc<TaskTree>('tasks/get', { task: item.task })
        path = pathFrom(value, tree.task.task_dir)
      }
      if (!path) throw new Error('无法定位该路径')
      return path
  }

  async function resolve(option?: string, cancelRequest = false) {
    if (busy || !connected) return
    const includeText = (item.kind === 'permission' && option === 'deny')
      || (item.kind === 'question' && option === undefined)
    const answer: Answer = { option, text: includeText ? text.trim() || undefined : undefined }
    if (advanced && option === 'allow') {
      try { answer.updated_input = JSON.parse(input) } catch { toast.error('工具输入须为有效 JSON'); return }
    }
    setBusy(true)
    try {
      if (cancelRequest) await rpc('tasks/cancel_tool', { request })
      else rememberAttention(await rpc<Attention>('attention/answer', { id: item.id, ...answer }))
      setConfirmation(undefined)
    } catch (error) {
      if (error instanceof RpcError && [-32004, -32003].includes(error.code) && !cancelRequest) {
        try {
          const pending = await rpc<Attention[]>('attention/list')
          if (!pending.some(candidate => candidate.id === item.id)) {
            reloadResource('attention')
            setAlready(true)
            setConfirmation(undefined)
            toast.info('该项已处理或已失效')
            return
          }
        } catch { /* 保留原始应答错误。 */ }
      }
      toast.error(explain(error))
    } finally {
      setBusy(false)
    }
  }

  const critical = (id: string) => id === 'confirm_commit' || id === 'recover_fresh' || id === 'merge' || id === 'reset' || (item.kind === 'task_waiting' && id === 'cancel')
  return <article className={`attention-card ${resolved || already ? 'resolved' : tone}`}>
    <button type="button" className="attention-header" aria-expanded={expanded} onClick={() => setExpanded(!expanded)}>
      <span className="attention-icon"><Icon size={17} /></span>
      <span className="attention-main">
        <span className="attention-context mono">{item.team ?? '全局'}{taskTitle && ' / '+taskTitle}{member && ` / ${member}`}</span>
        <strong>{item.title}</strong>
        {typeof command === 'string' && !expanded && <code className="ellipsis">{command}</code>}
      </span>
      <span className="attention-end">
        {resolved ? <span className="badge success">✓ {resolved.reason && resolved.reason !== 'resolved' ? ({ task_ended: '任务结束', superseded: '操作已替换', session_ended: '会话结束' })[resolved.reason] : resolved.by + ' 已处理'}</span> : already ? <Status state="done" /> : <span className={`badge ${tone}`}>{kind}</span>}
        <time className="muted small">{clock(item.created_at)}</time><ChevronRight className={expanded ? 'turned' : ''} size={16} />
      </span>
    </button>
    {expanded && <div className="attention-body stack">
      {typeof command === 'string' && <pre className="payload">{command}</pre>}
      {item.kind === 'permission' && <p>操作 · {String((action as {kind?:string})?.kind ?? payload.tool_name ?? item.title)}</p>}
      {typeof payload.impact === 'string' && <p>影响 · {payload.impact}</p>}
      {question && <RichText text={question} />}
      {typeof payload.content === 'string' && <RichText text={payload.content} />}
      {reason && <p>{reason}</p>}
      {payload.processing === true && <p role="status">处理中…</p>}
      {!resolved && typeof payload.last_error === 'string' && <p role="alert">{payload.last_error}</p>}
      {!resolved && item.kind === 'task_waiting' && item.task && <Button onClick={() => actions.openPlan(item.task!)}>查看任务看板</Button>}
      {path && (['access_request', 'memory_proposal'].includes(item.kind) ? <code>{path}</code> : <PathChip path={path} resolve={resolveFile} open={value => actions.openFile(value, item.task ?? undefined, item.team ?? undefined, item.session ?? undefined)} />)}
      {item.kind === 'memory_proposal' && <>
        {typeof payload.diff === 'string' && <pre className="payload diff-preview">{payload.diff}</pre>}
        {typeof payload.evidence === 'string' && <div className="stack"><strong>证据来源</strong><RichText text={payload.evidence} /></div>}
      </>}
      {item.kind === 'merge_confirm' && mergeOrder.length > 0 && <ol className="merge-order">
        {mergeOrder.map((assignment, index) => <li key={index}><code>{display(assignment)}</code></li>)}
      </ol>}
      {item.kind === 'access_request' && item.team && <Button onClick={() => actions.editConfig(item.team!)}>编辑项目组配置</Button>}
      {payload.unknown_effects === true && <div className="problem">此前执行可能留下未知副作用，请核对现场。</div>}
      {item.kind === 'merge_confirm' && item.task && <Button onClick={() => actions.openChanges(item.task!)}><FileDiff size={15} />查看改动</Button>}
      {proposed.length > 0 && <div className="stack"><strong>拟改动</strong>{proposed.map((file, index) => <div key={`${file.path}:${index}`}>
        <PathChip path={file.path} resolve={resolveFile} open={value => actions.openFile(value, item.task ?? undefined, item.team ?? undefined, item.session ?? undefined)} />{file.patch && <pre className="payload diff-preview">{file.patch}</pre>}
      </div>)}</div>}
      {payload.input != null && typeof payload.input === 'object' && <dl className="properties">
        {Object.entries(payload.input).filter(([key]) => key !== 'command' || !command).map(([key, value]) =>
          <div key={key}><dt>{key}</dt><dd>{typeof value === 'object' ? <pre className="payload">{display(value)}</pre> : String(value)}</dd></div>)}
      </dl>}
      {Object.keys(payload).length > 0 && <details className="detail">
        <summary>完整载荷</summary><pre className="payload">{display(payload)}</pre>
      </details>}
      {resolved ? <span className="muted">由 {resolved.by} 于 {clock(resolved.at)} 处理{resolved.answer.option && ` · ${label(resolved.answer.option)}`}{resolved.answer.text && ` · ${resolved.answer.text}`}</span>
        : !already && <div className="stack">
          {item.kind === 'permission' && <details className="detail">
            <summary>{item.kind === 'permission' ? '填写拒绝理由（可选）' : '填写修改意见'}</summary>
            <textarea value={text} onChange={e => setText(e.target.value)} aria-label="回复意见" rows={2} />
          </details>}
          {item.kind === 'permission' && <details className="detail" onToggle={e => setAdvanced(e.currentTarget.open)}>
            <summary>高级：修改工具输入</summary>
            <textarea value={input} onChange={e => setInput(e.target.value)} className="mono" aria-label="工具输入 JSON" rows={4} />
          </details>}
          <div className="row wrap actions">
            {item.kind === 'delegation' && item.task && request
              ? <><Button disabled={busy || !connected} onClick={() => void resolve(undefined, true)}>取消请求</Button>
                <Button variant="primary" disabled={!connected} onClick={() => actions.assignRequest(item.task!, request)}>分派请求</Button></>
              : options.map(option => <Button key={option.id} variant={critical(option.id) ? 'danger' : ['allow', 'approve', 'accept'].includes(option.id) ? 'primary' : 'outline'}
                title={option.desc} disabled={busy || !connected}
                onClick={() => critical(option.id) ? setConfirmation(option.id) : void resolve(option.id)}>
                <span>{label(option.id, option.label)}{option.desc && <small className="option-desc">{option.desc}</small>}</span>
              </Button>)}
          </div>
          {item.kind === 'question' && <form className="row" onSubmit={e => { e.preventDefault(); void resolve() }}>
            <textarea aria-label="回答问题" placeholder={options.length ? '也可以填写自定义回复' : '填写回复'} rows={2} value={text} onChange={e => setText(e.target.value)} required />
            <Button type="submit" variant="primary" disabled={!text.trim() || busy || !connected}>回复</Button>
          </form>}
        </div>}
    </div>}
    {confirmation && !resolved && <Modal title={label(confirmation)} description={item.title} close={() => setConfirmation(undefined)}>
      <div className="row actions"><Button data-return onClick={() => setConfirmation(undefined)}>返回</Button>
        <Button variant="danger" disabled={busy || !connected} onClick={() => void resolve(confirmation)}>{busy ? '处理中…' : confirmation === 'cancel' ? '确认取消任务' : '确认'}</Button></div>
    </Modal>}
  </article>
}

export function AttentionList({ items, actions, empty = true }: { items: Attention[]; actions: AttentionActions; empty?: boolean }) {
  const sorted = [...items].sort((a, b) => Number(!!a.resolution) - Number(!!b.resolution)
    || Number(attentionKinds[b.kind]?.[2] === 'danger') - Number(attentionKinds[a.kind]?.[2] === 'danger')
    || b.created_at.localeCompare(a.created_at))
  if (!items.length) return empty ? <Blank><Check size={17} /> 暂无待审批权限</Blank> : null
  return <div className="stack">{sorted.map(item => <AttentionCard key={item.id} item={item} actions={actions} />)}</div>
}
