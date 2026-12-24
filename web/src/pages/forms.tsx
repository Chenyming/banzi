import { drivers } from '../components/drivers'
import { useState } from 'react'
import type { FormEvent, ReactNode } from 'react'
import { Plus, Radio, Waypoints } from 'lucide-react'
import { toast } from 'sonner'
import type { Delegation, Driver, Session, Task, TaskTree, Team } from '../protocol/types'
import { reloadResource, rpc, useData } from '../store'
import { Button, explain, Modal, Picker, Problem } from '../components/ui'

export function FormDialog<T>({ title, description, close, submit, complete, children, label = '保存', back, danger = false, disabled = false, wide = false }: {
  title: string; description?: string; close: () => void; submit: () => Promise<T>; complete?: (result: T) => void
  children?: ReactNode; label?: string; back?: string; danger?: boolean; disabled?: boolean; wide?: boolean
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

  return <Modal wide={wide} title={title} description={description} close={() => { if (!busy) close() }}>
    <form className="stack form" onSubmit={event => void onSubmit(event)}>
      {children}
      <Problem message={error} />
      <div className="row actions wrap">
        <Button data-return={danger} disabled={busy} onClick={close}>{back ?? (danger ? '返回' : '取消')}</Button>
        <Button type="submit" variant={danger ? 'danger' : 'primary'} disabled={!ready || busy || disabled}>{busy ? '处理中…' : label}</Button>
      </div>
    </form>
  </Modal>
}

function parseRefs(text: string) {
  return text.split('\n').map(line => line.trim()).filter(Boolean).map(line => {
    const [block, ...parts] = line.split('/')
    return { block, key: parts.join('/') }
  })
}
function References({ value, change }: { value: string; change: (v: string) => void }) {
  return <label>记忆引用<textarea rows={2} value={value} onChange={e => change(e.target.value)}
    placeholder="从记忆工作台复制，每行一个 块名/条目键，最多 5 条" /></label>
}

function useTaskSettings(task?: Task) {
  const [mode, setMode] = useState(task?.memory?.blocks ? 'custom' : 'inherit')
  const [names, setNames] = useState(task?.memory?.blocks?.join(', ') ?? '')
  const [refs, setRefs] = useState(task?.memory?.refs.map(r => `${r.block}/${r.key}`).join('\n') ?? '')
  const memory = mode === 'custom' || refs.trim() || task?.memory ? {
    blocks: mode === 'custom' ? names.split(/[,，\s]+/).filter(Boolean) : undefined, refs: parseRefs(refs),
  } : undefined
  const [turns, setTurns] = useState(String(task?.max_turns ?? ''))
  const [cards, setCards] = useState(String(task?.max_cards ?? ''))
  const [hint, setHint] = useState(String(task?.hint_dispatch ?? ''))
  const values = { memory, max_turns: turns ? Number(turns) : undefined, max_cards: cards ? Number(cards) : undefined,
    hint_dispatch: hint === '' ? undefined : hint === 'true' }
  const fields = <div className="stack">
    <div className="stack">
      <label>每次分派轮数上限<input type="number" min={1} required={!!task} placeholder="沿用模板或全局设置" value={turns} onChange={e => setTurns(e.target.value)} /></label>
      <label>任务卡上限<input type="number" min={1} required={!!task} placeholder="沿用模板或全局设置" value={cards} onChange={e => setCards(e.target.value)} /></label>
    </div>
    <label>按来源建议自动派发<Picker label="按来源建议自动派发" value={hint} change={setHint}
      options={[...task ? [] : [{ value: '', label: '沿用模板或全局设置' }], { value: 'false', label: '关闭' }, { value: 'true', label: '开启' }]} /></label>
    <label>任务记忆范围<Picker label="任务记忆范围" value={mode} change={setMode}
      options={[{ value: 'inherit', label: task || refs.trim() ? '沿用项目组挂载' : '沿用模板或项目组挂载' }, { value: 'custom', label: '限定记忆块' }]} /></label>
    {mode === 'custom' && <label>允许的记忆块<input placeholder="块名用逗号分隔，留空禁用全部" value={names} onChange={e => setNames(e.target.value)} /></label>}
    <References value={refs} change={setRefs} />
    <small className="muted">开启后，手动驱动的任务也会按新请求中有效的成员建议自动派发。已有卡片保持原状。</small>
  </div>
  return { values, fields }
}

export function EditTaskSettings({ task, close }: { task: Task; close: () => void }) {
  const { fields, values } = useTaskSettings(task)
  return <FormDialog title="任务设置" close={close} submit={() => rpc('tasks/settings', { task: task.id, ...values })}
    complete={() => { reloadResource(`task:${task.id}`); toast.success('任务设置已更新') }}>
    <p>已使用 {task.card_count} 张任务卡。达到上限后，已受理的卡片仍可派发和完成。</p>
    {fields}
  </FormDialog>
}

export function CreateTask({ teams, preferred, close, complete }: {
  teams: Team[]; preferred?: string; close: () => void; complete: (task: Task) => void
}) {
  const enabled = teams.filter(team => team.ok)
  const [name, setTeam] = useState(preferred ?? enabled[0]?.name ?? '')
  const [title, setTitle] = useState('')
  const [goal, setGoal] = useState('')
  const settings = useTaskSettings()
  const [driver, setDriver] = useState<Driver | 'template'>('me')
  const [template, setTemplate] = useState('')
  const [args, setArgs] = useState('')
  const team = enabled.find(team => team.name === name)
  return <FormDialog title="新建任务" label="创建任务" close={close} complete={complete} disabled={!team || (!template && !goal.trim())}
    submit={() => {
      let parsed: unknown = {}
      if (args.trim() && template) {
        try { parsed = JSON.parse(args) }
        catch { throw new Error('模板参数不是有效的 JSON，请检查双引号和逗号。') }
      }
      if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed) || Object.values(parsed).some(value => typeof value !== 'string')) {
        throw new Error('模板参数须为字符串键值组成的 JSON 对象')
      }
      return rpc<Task>('tasks/create', {
        ...settings.values,
        team: name, title: title.trim() || undefined, prompt: goal.trim() || undefined,
        driver: driver === 'template' ? undefined : driver, template: template || undefined, args: parsed,
      })
    }}>
    <div className="stack">
      <div className="field"><span>项目组</span><Picker label="选择项目组" value={name} options={enabled.map(team => ({ value: team.name, label: team.name }))}
        change={value => { setTeam(value); setTemplate(''); setArgs(''); if (driver === 'template') setDriver('me') }} /></div>
      {!!team?.templates.length && <div className="field"><span>任务模板</span>
        <Picker label="选择模板" value={template || '__none__'} options={[{ value: '__none__', label: '空白任务' }, ...team.templates.map(value => ({ value, label: value }))]}
          change={value => { setArgs(''); setTemplate(value === '__none__' ? '' : value); setDriver(value === '__none__' ? 'me' : 'template') }} /></div>}
    </div>
    <label>任务标题<input placeholder="可选，默认使用任务目标" value={title} onChange={e => setTitle(e.target.value)} /></label>
    <label>任务目标<textarea placeholder={template ? '留空使用模板提示词，填写后将覆盖模板提示词' : '描述目标、范围和完成标准'} value={goal} rows={4} onChange={e => setGoal(e.target.value)} required={!template} /></label>
    {template && <small>{goal.trim() ? "已用任务目标覆盖模板提示词" : "将使用模板提示词"}</small>}
    {template && <label>模板参数（JSON）<textarea value={args} rows={2} className="mono" placeholder='{"target":"web"}' onChange={e => setArgs(e.target.value)} /></label>}
    <fieldset className="driver-options">
      <legend>任务驱动</legend>
      {drivers.map(option => <label key={option.value}>
        <input type="radio" name="driver" checked={driver === option.value} onChange={() => setDriver(option.value)} />
        {option.value === 'me' ? <Radio size={16} /> : <Waypoints size={16} />}
        <span>{option.label}<small>{option.help}</small></span>
      </label>)}
      {template && <label><input type="radio" name="driver" checked={driver === 'template'} onChange={() => setDriver('template')} /><span>按模板配置</span></label>}
    </fieldset>
    <details><summary>任务设置</summary>{settings.fields}</details>
  </FormDialog>
}

export function CreateSession({ teams, close, complete }: { teams: Team[]; close: () => void; complete: (session: Session) => void }) {
  const options = teams.filter(team => team.ok && team.members.some(item => !item.role))
  const [name, setTeam] = useState(options[0]?.name ?? '')
  const team = options.find(item => item.name === name)
  const [member, setMember] = useState('')
  const [title, setTitle] = useState('')
  const members = (team?.members ?? []).filter(item => !item.role)
  const id = member || members[0]?.id || ''
  return <FormDialog title="新建直接对话" label="创建对话" close={close} complete={complete} disabled={!name || !id}
    submit={() => rpc<Session>('sessions/create', { team: name, member: id, title: title.trim() || undefined })}>
    <div className="field"><span>项目组</span><Picker label="选择项目组" value={name} options={options.map(item => ({ value: item.name, label: item.name }))}
      change={value => { setTeam(value); setMember('') }} /></div>
    <div className="field"><span>成员</span><Picker label="选择成员" value={id} options={members.map(item => ({ value: item.id, label: item.id }))} change={setMember} /></div>
    <label>标题<input placeholder="可选" value={title} onChange={e => setTitle(e.target.value)} /></label>
  </FormDialog>
}

export function eligibleMembers(team: Team | undefined, origin?: string) {
  return (team?.members ?? []).filter(member => !member.role && member.id !== origin)
}

export function AssignDialog({ tree, team, request, continuation, close }: {
  tree: TaskTree; team?: Team; request?: Delegation; continuation?: string; close: () => void
}) {
  const [cycle] = useState(tree.task.cycle)
  const origin = tree.assignments.find(item => item.id === request?.requester)?.member
  const members = eligibleMembers(team, origin)
  const target = tree.assignments.find(item => item.id === continuation)
  const [member, setMember] = useState(target?.member ?? members.find(item => item.id === request?.envelope.target_hint)?.id ?? members[0]?.id ?? '')
  const override=tree.board.controls.find(c=>c.card===request?.id && c.brief)
  const [brief, setBrief] = useState(override?.brief ?? request?.envelope.brief ?? '')
  const [criteria, setCriteria] = useState(override?.done_criteria ?? request?.envelope.done_criteria ?? '')
  const [refs, setRefs] = useState('')
  const [continueOf, setContinue] = useState(target?.id ?? '')
  const [key]=useState(() => Array.from(crypto.getRandomValues(new Uint8Array(16)), b => b.toString(16).padStart(2, '0')).join(''))
  return <FormDialog wide={!!request} title={request ? '分派任务卡' : '分派成员'} close={close} label="确认分派"
    disabled={!members.some(item => item.id === member) || !brief.trim() || (!!request && request.state !== 'pending')}
    submit={() => rpc('tasks/assign', { task: tree.task.id, expected_cycle: cycle, member, brief: brief.trim(), done_criteria: criteria.trim() || undefined,
      memory_refs: parseRefs(refs), continue_of: continueOf || undefined, request_id: request?.id, idempotency_key: key })}
    complete={() => { reloadResource(`task:${tree.task.id}`); toast.success('分派已提交') }}>
    {request && <div className="notice warning"><strong>{request.envelope.summary}</strong>
      <span>来源 {origin ?? request.requester}</span>
      <span>{request.envelope.mode === 'handoff' ? '独立移交' : '请求协助'}</span></div>}
    <div className="field"><span>成员</span><Picker label="选择成员" value={member} options={members.map(item => ({ value: item.id, label: item.id }))}
      change={value => { setMember(value); setContinue('') }} /></div>
    {team && !members.length && <p className="notice warning">当前没有可承接此任务的成员。请检查项目组成员配置。</p>}
    <label>任务说明<textarea value={brief} onChange={e => setBrief(e.target.value)} rows={4} required /><small>首行用一句话概括动作与交付物（建议 12–28 字），次行起写详细说明。</small></label>
    <References value={refs} change={setRefs} />
    <label>完成标准<input value={criteria} placeholder="可选" onChange={e => setCriteria(e.target.value)} /></label>
  </FormDialog>
}

export function FormAdd({ onClick, label }: { onClick: () => void; label: string }) {
  return <Button variant="primary" onClick={onClick}><Plus size={17} />{label}</Button>
}
