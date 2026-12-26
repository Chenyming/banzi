import { ArrowDown, ArrowUp, ChevronDown, ChevronRight, Plus, Trash2 } from 'lucide-react'
import { useState } from 'react'
import { Blank, Button, IconButton } from '../components/ui'
import { hookLabels, hookOptions, type HookTrigger } from '../protocol/programs'
import { JsonField, KeyValueField, NumberField, SectionCard, SelectField, TextareaField, TextField } from './controls'
import { asRecord, asString, asStringArray, tomlLiteral, type ChangeFn, type PathPart } from './model'
import type { Fields, RoleEntry } from './roles'

const roleVars = '{ctx.team}、{ctx.member}、{ctx.session_id}、{ctx.home}、{ctx.cache}'

export function EnvironmentField({ path, values, onChange, role = false }: {
  path: PathPart[]; values: unknown; onChange: ChangeFn; role?: boolean
}) {
  const env = Object.fromEntries(Object.entries(asRecord(values)).map(([key, value]) => [key, asString(value)]))
  return <KeyValueField label={role ? '角色环境变量' : '程序环境变量'} entries={env}
    keyPlaceholder="变量名" valuePlaceholder={role ? '{ctx.cache}/target' : '{ctx.shared}/{ctx.assignment_id}'}
    help={(role ? '新实例和重载时生效。可用 ' + roleVars + '。' : '仅为当前程序覆盖角色的同名变量。') +
      '敏感值用 {env.NAME} 引用宿主变量。不能设置 PATH、HOME 或 BANZI_*。'}
    onSet={(key, value) => onChange([...path, 'env', key], value, tomlLiteral(value))}
    onRemove={key => onChange([...path, 'env', key], undefined, null)} />
}

function move(items: string[], i: number, by: number) {
  const result = items.slice()
  result.splice(i + by, 0, ...result.splice(i, 1))
  return result
}

function Order({ name, position, count, change }: {
  name: string; position: number; count: number; change: (by: number) => void
}) {
  return <>
    <IconButton label={'上移' + name} variant="ghost" disabled={position === 0} onClick={() => change(-1)}><ArrowUp size={15}/></IconButton>
    <IconButton label={'下移' + name} variant="ghost" disabled={position + 1 === count} onClick={() => change(1)}><ArrowDown size={15}/></IconButton>
  </>
}

export function ProgramChoices({ kind, data, role, onChange }: {
  kind: 'tools' | 'hooks'; data: Fields; role: RoleEntry; onChange: ChangeFn
}) {
  const source = data[kind]
  const available = new Map((Array.isArray(source) ? source : []).map(asRecord)
    .filter(p => asString(p.name)).map(p => [asString(p.name), p]))
  const chosen = asStringArray(role.data[kind])
  const names = [...new Set([...chosen, ...available.keys()])]
  const hooks = kind === 'hooks'
  function set(values: string[]) {
    onChange([...role.path, kind], values, tomlLiteral(values))
  }
  return <fieldset className="member-dirs">
    <legend>{hooks ? '分派钩子' : '可用命令工具'}</legend>
    <p className="muted small">{hooks ? '勾选后由系统自动执行。同一触发时机按下列顺序运行。'
      : '由成员在执行分派时调用。使用外部目录需先获得写权限。'}</p>
    {!names.length && <small className="muted">前往「命令工具与钩子」添加{hooks ? '钩子' : '工具'}。</small>}
    {names.map(name => {
      const item = available.get(name)
      const index = chosen.indexOf(name)
      const trigger = hookLabels[item?.trigger as HookTrigger]
      return <div key={name} className="member-dir-row">
        <label><input type="checkbox" aria-label={(hooks ? '启用钩子 ' : '允许工具 ') + name}
          checked={index >= 0} onChange={e => set(e.target.checked ? [...chosen, name] : chosen.filter(n => n !== name))}/>
          <span><strong>{name}</strong>
            {item ? <small className="muted">{[trigger, asString(item.description) || asString(item.program)].filter(Boolean).join(' · ')}</small>
              : <small className="field-error">未登记，请取消勾选或补充配置。</small>}
          </span>
        </label>
        {hooks && index >= 0 && chosen.length > 1 && <div className="row">
          <Order name={'钩子 ' + name} position={index} count={chosen.length} change={by => set(move(chosen, index, by))}/>
        </div>}
      </div>
    })}
  </fieldset>
}

function Arguments({ values, set, hook }: { values: string[]; set: (next: string[]) => void; hook: boolean }) {
  return <div className="stack program-arguments">
    <div className="row spread wrap">
      <strong className="small">程序参数</strong>
      <Button onClick={() => set([...values, ''])}><Plus size={14}/>添加参数</Button>
    </div>
    {values.map((value, i) => <div className="row" key={i}>
      <textarea className="mono" rows={value.includes('\n') ? 3 : 1} aria-label={'参数 ' + (i + 1)}
        value={value} spellCheck={false} placeholder={hook ? '{ctx.assignment_id}' : '{args.path}'}
        onChange={event => set(values.map((v, pos) => i === pos ? event.target.value : v))}/>
      <Order name={'参数 ' + (i + 1)} position={i} count={values.length} change={by => set(move(values, i, by))}/>
      <IconButton label={'删除参数 ' + (i + 1)} variant="danger" onClick={() => set(values.filter((_, pos) => pos !== i))}><Trash2 size={15}/></IconButton>
    </div>)}
    <small className="muted">每项是一个独立参数，保留空格和空值。{hook ? '钩子没有调用参数。' : '用 {args.字段名} 传入 Schema 声明的值。'}</small>
  </div>
}

function Programs({ kind, data, onChange }: { kind: 'tools' | 'hooks'; data: Fields; onChange: ChangeFn }) {
  const [collapsed, setCollapsed] = useState<Record<string, boolean>>({})
  const hook = kind === 'hooks'
  const noun = hook ? '钩子' : '工具'
  const source = data[kind]
  const items = (Array.isArray(source) ? source : []).map(asRecord)
  const roots = asRecord(data.roots)
  const directories = [
    { value: 'home', label: '成员私有目录（默认）' },
    { value: 'shared', label: '任务共享目录' },
    ...Object.keys(roots).filter(name => asRecord(roots[name]).max_access === 'write')
      .map(name => ({ value: 'root:' + name, label: '外部目录 · ' + name })),
  ]
  function add() {
    const init = { name: '', program: '', ...(hook ? { trigger: 'before_assignment_done' } : { description: '' }) }
    onChange([kind, items.length], init, tomlLiteral(init))
    setCollapsed(prev => ({ ...prev, [kind + items.length]: false }))
  }
  return <SectionCard title={hook ? '分派钩子' : '命令工具'}
    subtitle={hook ? '在角色管理中选用后自动执行。开始前失败会终止分派，完成前失败会拒绝上报，结束后的失败仅记录。'
      : '在角色管理中授权后，由执行中的成员按需调用。程序名优先使用主工作树 tools/ 中的可执行文件。'}
    items={items.map((_, i) => kind + i)} itemNames={items.map((p, i) => asString(p.name) || noun + ' #' + (i + 1))}
    badge={<span className="badge muted mono">{items.length}</span>} setCollapsed={setCollapsed}
    actions={<Button variant="primary" onClick={add}><Plus size={15}/>{hook ? '添加分派钩子' : '添加命令工具'}</Button>}>
    {!items.length && <Blank>{hook ? '暂无自动执行的钩子。' : '暂未配置命令工具。'}</Blank>}
    {items.map((item, i) => {
      const path = [kind, i]
      const name = asString(item.name)
      const directory = asString(item.workdir) || 'home'
      const key = kind + i
      const closed = !!collapsed[key]
      const set = (field: string, value: unknown) =>
        onChange([...path, field], value, value === undefined ? null : tomlLiteral(value))
      const number = (field: string, label: string, placeholder: string, min = 0) => <NumberField label={label}
        value={typeof item[field] === 'number' ? item[field] : undefined} min={min} placeholder={placeholder}
        onChange={(v, raw) => onChange([...path, field], v, raw)}/>
      return <div key={key} data-config-name={name} data-config-index={i} data-program-kind={kind}
        className={'config-item-card' + (closed ? ' collapsed' : '')}>
        <div className="row spread config-item-head">
          <button type="button" className="config-item-summary" aria-expanded={!closed}
            onClick={() => setCollapsed(prev => ({ ...prev, [key]: !closed }))}>
            {closed ? <ChevronRight size={16}/> : <ChevronDown size={16}/>}
            <strong className="mono">{name || noun + ' #' + (i + 1)}</strong>
            {hook && <span className="badge brand">{hookLabels[item.trigger as HookTrigger]}</span>}
            {asString(item.program) && <span className="badge muted mono">{asString(item.program)}</span>}
          </button>
          <IconButton label={'删除' + noun + ' ' + (name || i + 1)} variant="danger"
            onClick={() => onChange(path, undefined, null)}><Trash2 size={15}/></IconButton>
        </div>
        {!closed && <div className="stack config-item-body">
          <div className="form-grid">
            <TextField label={noun + '名'} value={name} required optional={false} monospace
              placeholder={hook ? 'verify_downloads' : 'list_files'} onChange={v => set('name', v ?? '')}/>
            {hook && <SelectField label="触发时机" options={hookOptions} value={asString(item.trigger)}
              required onChange={v => set('trigger', v)}/>}
            <TextField label="执行程序" value={asString(item.program)} required optional={false} monospace
              placeholder="可执行文件名或绝对路径" onChange={v => set('program', v ?? '')}/>
            <SelectField label="命令工作目录" value={directory} options={directories} onChange={v => set('workdir', v)}
              help="只改变程序的启动目录。外部目录需要成员有写权限。"/>
          </div>
          {!directories.some(d => d.value === directory) && <p className="field-error" role="alert">已保存的命令工作目录无效或不再允许写入。请核对目录授权或重新选择。</p>}
          <TextareaField label="用途说明" value={asString(item.description)} rows={2} required={!hook}
            placeholder={hook ? '此检查或收尾程序的用途' : '告诉成员何时调用及如何填写参数'}
            onChange={v => set('description', v ?? (hook ? undefined : ''))}/>
          {!hook && <JsonField label="参数 Schema（JSON）" value={item.input_schema}
            placeholder='默认 {"type":"object","properties":{}}'
            onChange={(parsed, raw) => onChange([...path, 'input_schema'], parsed, raw)}/>}
          <Arguments values={asStringArray(item.args)} set={v => set('args', v)} hook={hook}/>
          <EnvironmentField path={path} values={item.env} onChange={onChange}/>
          <details className="detail"><summary>可用的上下文变量</summary>
            <p className="muted small">{roleVars}、{'{ctx.task_id}、{ctx.assignment_id}、{ctx.cycle}、{ctx.request_id}、{ctx.worktree}、{ctx.shared}、{ctx.tools}、{ctx.cwd}、{ctx.trigger}'}</p>
          </details>
          <div className="form-grid">
            <SelectField label="输出格式" options={[{value:'text', label:'文本'}, {value:'json', label:'JSON'}]}
              value={asString(item.output_format) || 'text'} onChange={v => set('output_format', v)}/>
            {number('timeout_seconds', '超时（秒）', hook ? '默认 60' : '默认不限时', 1)}
            {number('tail_lines', '输出尾部行数', '默认 200')}
            {!hook && number('max_calls_per_task', '每任务调用上限', '默认 20')}
          </div>
          {item.output_format === 'json' && <p className="muted small">标准输出只写一个 JSON 对象，支持 message、artifacts 和 data。
            {item.trigger === 'before_assignment_done' && '通过检查后，artifacts 中的 shared/ 文件会自动加入交付清单。'}</p>}
        </div>}
      </div>
    })}
  </SectionCard>
}

export function ProgramForm({ data, onChange }: { data: Fields; onChange: ChangeFn }) {
  return <div className="stack">
    <Programs kind="tools" data={data} onChange={onChange}/>
    <Programs kind="hooks" data={data} onChange={onChange}/>
  </div>
}
