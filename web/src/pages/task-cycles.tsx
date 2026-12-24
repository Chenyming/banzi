import { useEffect, useState } from 'react'
import { toast } from 'sonner'
import { PathChip, RichText } from '../components/content'
import { Button, explain, Picker, Problem } from '../components/ui'
import { type Quota, type TaskTree } from '../protocol/types'
import { readRemote, reloadResource, rpc, useData } from '../store'
import { FormDialog } from './forms'

export type CycleDialog = { kind: 'reopen' | 'requirement' | 'chat'; member?: string }

function Limit({ name, quota }: { name: string; quota: Quota }) {
  return <div className="row spread wrap"><strong>{name}</strong>
    <span className={quota.remaining === 0 ? 'warning' : 'muted'}>已用 {quota.used} · 上限 {quota.limit} · 剩余 {quota.remaining}{!quota.remaining && '（已用尽）'}</span>
  </div>
}

function key() {
  return Array.from(crypto.getRandomValues(new Uint8Array(16)), b => b.toString(16).padStart(2, '0')).join('')
}

export function CycleForm({ dialog, tree, close, chat, edit, review }: {
  dialog: CycleDialog; tree: TaskTree; close: () => void; chat: (session: string) => void; edit: () => void; review: () => void
}) {
  const { task, reopen_preview: preview } = tree
  const [initial] = useState(task)
  const [note, setNote] = useState('')
  const [criteria, setCriteria] = useState('')
  const [member, setMember] = useState(dialog.member ?? 'superagent')
  const [token, setToken] = useState(key)
  const ref = { task: initial.id, expected_cycle: initial.cycle }
  const stale = task.cycle !== initial.cycle || task.state !== initial.state
  function refresh() { reloadResource(`task:${task.id}`) }
  if (dialog.kind === 'reopen') return <FormDialog title="重开任务" back="返回" label="确认重开" close={close}
    disabled={stale || !preview || !!preview.blocked}
    submit={async () => {
      try { return await rpc<TaskTree['task']>('tasks/reopen', { ...ref, reason: note.trim() || undefined }) }
      finally { refresh() }
    }} complete={result => {
      if (result.archive.error) toast.warning('已重开，档案待核对')
      else toast.success('已重开任务，可保存需求、发起对话或派发新卡')
    }}>
    <strong>{initial.title} · 第 {initial.cycle} 次工作</strong>
    {initial.ended_at && <small>上次完成于 {new Date(initial.ended_at).toLocaleString()}</small>}
    {initial.summary && <RichText text={initial.summary} />}
    <p>沿用原任务和工作区，保留未提交改动、未跟踪文件、驱动方式和看板暂停状态。旧卡与会话可查阅，新工作将使用新会话。</p>
    <p>重开只更新任务状态，不会启动模型、投递消息或提交 Git。</p>
    {preview && <>
      <div className="card padded stack">
        <Limit name="累计任务卡" quota={preview.cards} />
        <small>重开后可在任务设置中调高上限。卡片用尽只影响新建卡片。</small>
        {Object.entries(preview.tools).map(([name, quota]) => <Limit name={name} quota={quota} key={name} />)}
        {!!Object.keys(preview.tools).length && <div>
          <small>命令次数累计。修改 max_calls_per_task 并重载后对同组其他任务也生效。</small>
          <Button variant="ghost" onClick={() => { close(); edit() }}>项目组配置</Button>
        </div>}
        <span>历史待核查投递 {preview.uncertain} 条</span>
        {!!preview.uncertain && <div><small>仍可查看原会话和核查投递，不能重发。</small>
          <Button variant="ghost" onClick={() => { close(); review() }}>定位原投递</Button></div>}
      </div>
      <Problem message={preview.blocked ?? undefined} retry={refresh} />
    </>}
    {stale && <p className="notice warning">任务已变化，请返回核对当前工作序号和状态。</p>}
    <label>重开原因（可选，仅作记录）<textarea rows={3} value={note} onChange={e => setNote(e.target.value)} /></label>
  </FormDialog>
  if (dialog.kind === 'requirement') return <FormDialog title="补充需求" label="保存补充需求" close={close}
    disabled={stale || !note.trim()}
    submit={() => rpc<TaskTree['task']>('tasks/add_requirement', { ...ref, text: note.trim(), done_criteria: criteria.trim() || undefined })}
    complete={result => {
      refresh()
      if (result.archive.error) toast.warning('需求已保存，档案待核对')
      else toast.success('补充需求已保存')
    }}>
    <p>追加到第 {initial.cycle} 次工作。保存不会启动模型或发送消息。</p>
    <label>需求内容<textarea rows={5} value={note} onChange={e => setNote(e.target.value)} required /></label>
    <label>完成标准（可选）<textarea rows={2} value={criteria} onChange={e => setCriteria(e.target.value)} /></label>
    {stale && <Problem message="任务已变化，请核对后重新填写。" />}
  </FormDialog>
  const members = ['superagent', ...tree.eligible_members]
  return <FormDialog title="发起对话" label="发送消息" close={close}
    disabled={stale || !note.trim() || !members.includes(member)}
    submit={() => rpc<{ session: string; delivery_id: string }>('tasks/prompt_member', {
      ...ref, member, idempotency_key: token, content: [{ type: 'text', text: note.trim() }],
    })} complete={result => { refresh(); chat(result.session) }}>
    <p>发送至第 {initial.cycle} 次工作的会话。首次发送会启动新会话，不会自动建卡。</p>
    <Picker label="对话成员" value={member} change={name => { setMember(name); setToken(key()) }}
      options={members.map(value => ({ value, label: value === 'superagent' ? 'superagent · 带队人' : value }))} />
    <label>消息内容<textarea rows={5} value={note} required onChange={e => { setNote(e.target.value); setToken(key()) }} /></label>
    {stale && <Problem message="任务已变化，消息尚未发送。请保留草稿并核对工作序号。" />}
  </FormDialog>
}

export function CycleHistory({ tree, open }: { tree: TaskTree; open: (path: string) => void }) {
  return <>
    {!!tree.requirements.length && <section className="card padded stack"><h2>补充需求</h2>
      {tree.requirements.map((item, i) => <div key={i} className="stack">
        <small className="muted">第 {item.cycle} 次工作 · {new Date(item.created_at).toLocaleString()}</small>
        <RichText text={item.text} />
        {item.done_criteria && <p>完成标准　{item.done_criteria}</p>}
      </div>)}
    </section>}
    {!!tree.completion_history.length && <section className="card padded stack"><h2>历次完成记录</h2>
      {[...tree.completion_history].reverse().map(record => <details key={record.cycle} open={record.cycle === tree.task.cycle}>
        <summary>第 {record.cycle} 次工作 · {record.ended_at ? new Date(record.ended_at).toLocaleString() : '结束时间缺失'}</summary>
        {record.summary && <RichText text={record.summary} />}
        {!!record.deliverables.length && <small>交付路径 · 打开当前内容</small>}
        {record.deliverables.map((path, i) => <PathChip key={i} path={tree.task.task_dir + '/' + path} open={open} />)}
      </details>)}
    </section>}
  </>
}

export function useWorktreeStatus(tree?: TaskTree, tab?: string) {
  const task = tree?.task
  const [revision, update] = useState(0)
  const [result, setResult] = useState<{ cycle: number; changed: number; ignored: number }>()
  const [error, setError] = useState<string>()
  const ready = useData(s => s.connection.phase === 'ready')
  useEffect(() => {
    if (!ready || !task || task.workspace_mode !== 'independent' || task.state === 'new') return
    const control = new AbortController()
    const timer = setTimeout(() => {
      void readRemote<NonNullable<typeof result>>('tasks/worktree_status', { task: task.id }, control.signal).then(result => {
        if (!control.signal.aborted) { setResult(result); setError(undefined) }
      }, error => { if (!control.signal.aborted) { setResult(undefined); setError(explain(error)) } })
    }, 200)
    return () => { clearTimeout(timer); control.abort() }
  }, [tab, task?.id, task?.cycle, task?.state, tree?.cursor, ready, revision])
  return { status: result?.cycle === task?.cycle ? result : undefined, error, refresh: () => update(n => n + 1) }
}
