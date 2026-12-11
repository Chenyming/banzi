import { useState } from 'react'
import type { FormEvent, ReactNode } from 'react'
import { Plus, Radio, Waypoints } from 'lucide-react'
import { toast } from 'sonner'
import type { CapabilityRequest, Driver, Session, Task, TaskTree, Team } from '../protocol/types'
import { reloadResource, rpc, useData } from '../store'
import { display } from '../components/content'
import { Button, explain, Modal, Picker, Problem } from '../components/ui'

export function FormDialog<T>({ title, description, close, submit, complete, children, label = '保存', danger = false, disabled = false }: {
  title: string; description?: string; close: () => void; submit: () => Promise<T>; complete?: (result: T) => void
  children?: ReactNode; label?: string; danger?: boolean; disabled?: boolean
}) {
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string>()
  const ready = useData(s => s.connection.phase === 'ready')
  async function onSubmit(event: FormEvent) {
    event.preventDefault()
    if (busy || !ready || disabled) return
    setBusy(true)
    setError(undefined)
    try {
      const result = await submit()
      complete?.(result)
      close()
    } catch (error) {
      setError(explain(error))
    } finally { setBusy(false) }
  }

  return <Modal title={title} description={description} close={() => { if (!busy) close() }}>
    <form className="stack form" onSubmit={event => void onSubmit(event)}>
      {children}
      <Problem message={error} />
      <div className="row actions wrap">
        <Button disabled={busy} onClick={close}>取消</Button>
        <Button type="submit" variant={danger ? 'danger' : 'primary'} disabled={!ready || busy || disabled}>{busy ? '处理中…' : label}</Button>
      </div>
    </form>
  </Modal>
}

export function CreateTask({ teams, preferred, close, complete }: {
  teams: Team[]; preferred?: string; close: () => void; complete: (task: Task) => void
}) {
  const enabled = teams.filter(team => team.ok)
  const [name, setTeam] = useState(preferred ?? enabled[0]?.name ?? '')
  const [title, setTitle] = useState('')
  const [goal, setGoal] = useState('')
  const [driver, setDriver] = useState<Driver | 'template'>('me')
  const [template, setTemplate] = useState('')
  const [plan, setPlan] = useState(true)
  const [args, setArgs] = useState('')
  const team = enabled.find(team => team.name === name)
  return <FormDialog title="新建任务" label="创建任务" close={close} complete={complete} disabled={!team || (!template && !goal.trim())}
    submit={() => {
      const parsed: unknown = args.trim() && template ? JSON.parse(args) : {}
      if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed) || Object.values(parsed).some(value => typeof value !== 'string')) {
        throw new Error('模板参数须为字符串键值组成的 JSON 对象')
      }
      return rpc<Task>('tasks/create', {
        team: name, title: title.trim() || undefined, prompt: goal.trim() || undefined,
        driver: driver === 'template' ? undefined : driver, plan_approval: plan, template: template || undefined, args: parsed,
      })
    }}>
    <div className="fields-two">
      <div className="field"><span>Team</span><Picker label="选择 Team" value={name} options={enabled.map(team => ({ value: team.name, label: team.name }))}
        change={value => { setTeam(value); setTemplate(''); if (driver === 'template') setDriver('me') }} /></div>
      {!!team?.templates.length && <div className="field"><span>任务模板</span>
        <Picker label="选择模板" value={template || '__none__'} options={[{ value: '__none__', label: '空白任务' }, ...team.templates.map(value => ({ value, label: value }))]}
          change={value => { setTemplate(value === '__none__' ? '' : value); setDriver(value === '__none__' ? 'me' : 'template') }} /></div>}
    </div>
    <label>任务标题<input placeholder="可选，默认使用任务目标" value={title} onChange={e => setTitle(e.target.value)} /></label>
    <label>任务目标<textarea placeholder="描述目标、范围和完成标准" value={goal} rows={4} onChange={e => setGoal(e.target.value)} required={!template} /></label>
    {template && <label>模板参数（JSON）<textarea value={args} rows={2} className="mono" placeholder='{"target":"web"}' onChange={e => setArgs(e.target.value)} /></label>}
    <fieldset className="driver-options">
      <legend>任务驱动</legend>
      <label><input type="radio" name="driver" checked={driver === 'me'} onChange={() => setDriver('me')} /><Radio size={16} /><span>手动 (me)<small>由我分派，superagent 在线接收我的消息</small></span></label>
      <label><input type="radio" name="driver" checked={driver === 'collab'} onChange={() => setDriver('collab')} /><Waypoints size={16} /><span>Auto (collab)<small>superagent 自动接力，我可随时介入</small></span></label>
      {template && <label><input type="radio" name="driver" checked={driver === 'template'} onChange={() => setDriver('template')} /><span>按模板配置</span></label>}
    </fieldset>
    <label className="check-line"><input type="checkbox" checked={plan} onChange={e => setPlan(e.target.checked)} /> 自动编排时，先审批计划再分派</label>
  </FormDialog>
}

export function CreateSession({ teams, close, complete }: { teams: Team[]; close: () => void; complete: (session: Session) => void }) {
  const options = teams.filter(team => team.ok && team.members.length)
  const [name, setTeam] = useState(options[0]?.name ?? '')
  const team = options.find(item => item.name === name)
  const [member, setMember] = useState('')
  const [root, setRoot] = useState('')
  const [title, setTitle] = useState('')
  const id = member || team?.members[0]?.id || ''
  return <FormDialog title="新建直接对话" label="创建对话" close={close} complete={complete} disabled={!name || !id}
    submit={() => rpc<Session>('sessions/create', { team: name, member: id, title: title.trim() || undefined, workdir: root || undefined })}>
    <div className="field"><span>Team</span><Picker label="选择 Team" value={name} options={options.map(item => ({ value: item.name, label: item.name }))}
      change={value => { setTeam(value); setMember(''); setRoot('') }} /></div>
    <div className="field"><span>成员</span><Picker label="选择成员" value={id} options={(team?.members ?? []).map(item => ({ value: item.id, label: item.id }))} change={value => {setMember(value); setRoot('')}} /></div>
    {team?.members.find(item => item.id === id)?.mode !== 'worktree' && <div className="field"><span>工作路径</span><Picker label="选择工作路径" value={root || '__default__'}
      options={[{ value: '__default__', label: '使用配置的默认路径' }, ...(team?.roots ?? []).map(item => ({ value: item.name, label: item.name }))]}
      change={value => setRoot(value === '__default__' ? '' : value)} /></div>}
    <label>标题<input placeholder="可选" value={title} onChange={e => setTitle(e.target.value)} /></label>
  </FormDialog>
}

export function AssignDialog({ tree, team, request, continuation, close }: {
  tree: TaskTree; team?: Team; request?: CapabilityRequest; continuation?: string; close: () => void
}) {
  const members = (team?.members ?? []).filter(item => !request?.capability || item.capabilities.includes(request.capability))
  const previous = tree.assignments.filter(item => item.session && ['done', 'failed'].includes(item.state) && !item.merged)
  const target = previous.find(item => item.id === continuation)
  const [member, setMember] = useState(target?.member ?? members.find(item => item.id === request?.envelope.target_hint)?.id ?? members[0]?.id ?? '')
  const [brief, setBrief] = useState(request?.envelope.brief ?? '')
  const [criteria, setCriteria] = useState(request?.envelope.done_criteria ?? '')
  const [root, setRoot] = useState('')
  const [continueOf, setContinue] = useState(continuation ?? '')
  const [review, setReview] = useState<string[]>([])
  const [after,setAfter]=useState<string[]>([])
  const [inputs,setInputs]=useState<{from_assignment:string;artifact:string}[]>([])
  const [key]=useState(() => Array.from(crypto.getRandomValues(new Uint8Array(16)), b => b.toString(16).padStart(2, '0')).join(''))
  return <FormDialog title={request ? `分派委派请求 · ${request.envelope.summary}` : '分派成员'} close={close} label="确认分派"
    disabled={!member || !brief.trim() || (!!request && request.state !== 'pending')}
    submit={() => rpc('tasks/assign', { task: tree.task.id, member, brief: brief.trim(), done_criteria: criteria.trim() || undefined,
      workdir: continueOf ? previous.find(item => item.id === continueOf)?.workdir ?? undefined : root || undefined, continue_of: continueOf || undefined, review_of: review.length ? review : undefined, request_id: request?.id, after,inputs,idempotency_key:key })}
    complete={() => { reloadResource(`task:${tree.task.id}`); toast.success('分派已提交') }}>
    {request && <div className="notice warning"><span>请求 {request.id} · 来自 {request.requester}</span><pre className="payload">{display(request.args)}</pre></div>}
    <div className="field"><span>成员</span><Picker label="选择成员" value={member} options={members.map(item => ({ value: item.id, label: item.id }))}
      change={value => { setMember(value); setContinue(''); setRoot('') }} /></div>
    <label>任务说明<textarea value={brief} onChange={e => setBrief(e.target.value)} rows={4} required /></label>
    <label>完成标准<input value={criteria} placeholder="可选" onChange={e => setCriteria(e.target.value)} /></label>
    {team?.members.find(item => item.id === member)?.mode !== 'worktree' && <div className="field"><span>工作路径</span><Picker label="选择工作路径" value={root || '__default__'}
      options={[{ value: '__default__', label: '使用配置的默认路径' }, ...(team?.roots ?? []).map(item => ({ value: item.name, label: item.name }))]}
      change={value => setRoot(value === '__default__' ? '' : value)} /></div>}
    <details className="detail"><summary>续接或审查已有分派</summary>
      <div className="stack">
        <div className="field"><span>续接分派</span><Picker label="续接分派" value={continueOf || '__none__'}
          options={[{ value: '__none__', label: '新分派' }, ...previous.filter(item => item.member === member).map(item => ({ value: item.id, label: `${item.id} · ${item.instance ?? item.member}` }))]}
          change={value => setContinue(value === '__none__' ? '' : value)} /></div>
        {tree.assignments.map(item=><div key={item.id}>
          <label className="check-line"><input type="checkbox" checked={after.includes(item.id)} onChange={e=>setAfter(e.target.checked ? [...after,item.id] : after.filter(id=>id!==item.id))}/>等待 {item.id} · {item.member}</label>
          {item.report?.artifacts?.map(artifact=><label className="check-line" key={artifact}><input type="checkbox"
            checked={inputs.some(input=>input.from_assignment===item.id && input.artifact===artifact)}
            onChange={e=>setInputs(e.target.checked ? [...inputs,{from_assignment:item.id,artifact}] : inputs.filter(input=>input.from_assignment!==item.id || input.artifact!==artifact))}/>引用 {artifact}</label>)}
        </div>)}
        {tree.assignments.filter(item => item.branch).map(item => <label key={item.id} className="check-line">
          <input type="checkbox" checked={review.includes(item.id)} onChange={() => setReview(previous => previous.includes(item.id) ? previous.filter(id => id !== item.id) : [...previous, item.id])} />
          审查 {item.instance ?? item.member} · {item.id}
        </label>)}
      </div>
    </details>
  </FormDialog>
}

export function FormAdd({ onClick, label }: { onClick: () => void; label: string }) {
  return <Button variant="primary" onClick={onClick}><Plus size={17} />{label}</Button>
}
