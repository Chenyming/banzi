import { useEffect, useState } from 'react'
import { Bot, ChevronDown, ChevronRight, Copy, Crown, Eye, Library, Plus, Trash2 } from 'lucide-react'
import { Button, explain, IconButton, Modal, namedOptions, Picker, Problem } from '../components/ui'
import { Instances, useInstances } from '../components/role-instances'
import { EnvironmentField, ProgramChoices } from './program-form'
import { SectionCard, StringListField, TextareaField, TextField, ToggleField } from './controls'
import { RoleEngine } from './role-engine'
import { PreviewDialog, usePreview } from './role-preview'
import { SkillChoices, useLibrary, type SkillEditor } from './skill-library'
import { asRecord, asString, asStringArray, defaultMemoryBlocks, POLICY_CATEGORIES, tomlLiteral,
  type BatchChangeFn, type ChangeFn, type DocResponse } from './model'
import { conflictingSkill, newMember, projectRoles, type RoleEntry, type Fields } from './roles'

interface RoleFormProps extends SkillEditor {
  saved: Fields
  team: string
  data: Fields
  global: Fields
  files: Record<string, string>
  dirty: boolean
  pendingReload: boolean
  draft: () => Promise<string>
  rules?: () => void
  focus?: string
  onChange: ChangeFn
  onBatchChange: BatchChangeFn
  collapsed: Record<string, boolean>
  setCollapsed: React.Dispatch<React.SetStateAction<Record<string, boolean>>>
}

function AddMember({ form, close, from, append }: {
  form: RoleFormProps; close: () => void; from?: string; append: (member: Fields) => void
}) {
  const [source, choose] = useState(from ? '@here' : '')
  const [roles, list] = useState<RoleEntry[]>([])
  const [original, select] = useState(from ?? '')
  const [id, setId] = useState('')
  const [error, fail] = useState<string>()
  const [reviewed, review] = useState(false)
  const other = !!source && source !== '@here'
  useEffect(() => {
    if (!other) return
    let current = true
    fail(undefined)
    list([])
    void form.request<DocResponse>('read', { file: form.files[source] }).then(result => {
      if (!current) return
      if (result.error || !result.data) throw new Error(result.error ?? '无法读取来源项目。')
      list(projectRoles(result.data))
    }).catch(err => { if (current) fail(explain(err)) })
    return () => { current = false }
  }, [source, other, form.request, form.files])
  const all = projectRoles(form.data)
  const candidates = other ? roles : all
  const role = candidates.find(item => item.id === original)
  const name = id.trim()
  const invalid = name && (!/^[\p{L}\p{N}_-]+$/u.test(name) ? 'ID 只能包含字母、数字、下划线和短横线。'
    : ['superagent', 'memory_curator'].includes(name) || all.some(r => r.id === name) ? '该 ID 已占用或为系统保留名。' : '')
  return <Modal title={source ? '复制为普通成员' : '添加成员'} close={close}>
    <div className="stack">
      <TextField label="成员 ID" value={id} onChange={value => setId(value ?? '')} required monospace
        help="保存后 ID 固定。重新使用曾经移除的 ID 会恢复原身份，并关联其工作文件与历史档案。" />
      <Problem message={invalid} />
      <div className="field"><span className="field-label">复制来源</span>
        <Picker label="复制来源" value={source} change={value => { choose(value); select(''); fail(undefined); review(false) }}
          options={[{ value: '', label: '从空白创建' }, { value: '@here', label: '本项目' },
            ...namedOptions(Object.keys(form.files).filter(key => key !== form.team))]} /></div>
      {!!source && <Picker label="来源角色" value={original} change={value => { select(value); review(false) }}
        options={candidates.filter(r => r.id).map(r => ({ value: r.id, label: r.label + ' · ' + r.id }))} />}
      <Problem message={error} />
      {other && role && <div className="notice stack warning">
        <p>跨项目只复制角色说明、引擎与通用参数。引擎专属选项、部署环境与各项授权需在本组重新配置。</p>
        <p>原外部目录　{Object.keys(asRecord(role.data.add_dirs)).join('、') || '无'}</p>
        <p>原命令工具　{asStringArray(role.data.tools).join('、') || '无'}</p>
        <p>原分派钩子　{asStringArray(role.data.hooks).join('、') || '无'}</p>
        <p>原环境变量名　{Object.keys(asRecord(role.data.env)).join('、') || '无'}</p>
        <p>原记忆范围　{role.data.memory_blocks ? asStringArray(role.data.memory_blocks).join('、') || '无' : '按来源组挂载'}</p>
        <label className="check-line"><input type="checkbox" checked={reviewed} onChange={e => review(e.target.checked)} />我会在本项目复核并重新授权</label>
      </div>}
      <div className="row actions">
        <Button onClick={close}>取消</Button>
        <Button variant="primary" disabled={!name || !!invalid || (!!source && !role) || (other && !reviewed)}
          onClick={() => append(newMember(name, Object.keys(asRecord(form.global.engines))[0] ?? '', source ? role : undefined, other))}>
          确认添加</Button>
      </div>
    </div>
  </Modal>
}

function MemberAccess({ role, form }: { role: RoleEntry; form: RoleFormProps }) {
  const { data, path } = role
  const roots = asRecord(form.data.roots)
  const dirs = asRecord(data.add_dirs)
  const mcp = Object.keys(asRecord(form.global.mcp))
  function set(field: string, value: unknown) {
    form.onChange([...path, field], value, value === undefined ? null : tomlLiteral(value))
  }
  function directory(name: string, access?: string) {
    const next = { ...dirs }
    if (access) next[name] = access
    else delete next[name]
    set('add_dirs', next)
  }
  function choices(key: string, label: string, suggestions?: string[], help?: string) {
    const values = asStringArray(data[key])
    const unknown = suggestions && values.filter(v => !suggestions.includes(v))
    return <div className="stack">
      <StringListField label={label} values={values} suggestions={suggestions} help={help} allowCustom={!suggestions}
        onChange={(next, remove) => set(key, remove ? undefined : next)} />
      {!!unknown?.length && <small className="field-error">未登记　{unknown.join('、')}</small>}
    </div>
  }
  return <>
    <fieldset className="member-dirs">
      <legend>外部目录</legend>
      {!Object.keys(roots).length && <p className="muted small">在「仓库与外部目录」登记外部路径。</p>}
      {[...new Set([...Object.keys(roots), ...Object.keys(dirs)])].map(name => {
        const root = asRecord(roots[name])
        const access = asString(dirs[name])
        return <div className="member-dir-row" key={name}>
          <label><input type="checkbox" checked={!!access} onChange={e => directory(name, e.target.checked ? 'read' : undefined)} />
            <span><strong>{name}</strong><code className="muted small">{asString(root.path)}</code>
              {!Object.hasOwn(roots, name) && <small className="field-error">目录已移除，请取消勾选或重新登记。</small>}
              {access === 'write' && root.max_access !== 'write' && <small className="field-error">超过只读上限，请改为只读。</small>}
            </span>
          </label>
          <Picker label={name + ' 权限'} disabled={!access} value={access || 'read'}
            options={[{ value: 'read', label: '只读' }, { value: 'write', label: '读写', disabled: root.max_access !== 'write' }]}
            change={value => directory(name, value)} />
        </div>
      })}
    </fieldset>
    <ProgramChoices kind="tools" data={form.data} role={role} onChange={form.onChange}/>
    <ProgramChoices kind="hooks" data={form.data} role={role} onChange={form.onChange}/>
    {choices('mcp', '外部 MCP 服务', mcp, '从全局配置已登记的服务中选择。')}
    <ToggleField label="允许投递任务" checked={data.allow_delegate !== false} onChange={value => set('allow_delegate', value)} />
    <details className="detail"><summary>原生工具与审批</summary>
      <div className="stack">
        {choices('allow_tools', '允许使用的原生工具')}
        {choices('deny_tools', '禁止使用的原生工具')}
        {choices('auto_approve', '额外放行类别', POLICY_CATEGORIES)}
        {choices('auto_approve_commands', '额外放行命令前缀')}
      </div>
    </details>
  </>
}

type LibraryView = ReturnType<typeof useLibrary>

function RoleFields({ role, form, saved, library }: {
  role: RoleEntry; form: RoleFormProps; saved?: RoleEntry; library: LibraryView
}) {
  const [preview, show] = useState(false)
  const { data, path, position } = role
  const { team, onChange, onBatchChange, online, request, global } = form
  const ordinary = position === 'member'
  const context = { ...form, role }
  const memory = asRecord(form.data.memory)
  const blocks = memory.blocks == null ? defaultMemoryBlocks(asString(form.data.name)) : asStringArray(memory.blocks)
  const configured = data.memory_blocks != null
  const selected = asStringArray(data.memory_blocks)
  const unknown = selected.filter(name => !blocks.includes(name))
  const chosen = asStringArray(data.skills)
  const removed = asStringArray(saved?.data.skills).filter(name => !chosen.includes(name))
  const direct = usePreview(context, 'direct', undefined, undefined, false, ordinary && !!chosen.length)
  const issues = usePreview(context, position, undefined, undefined, false, !!data.engine)
  const change = (name: string, value: unknown) => onChange([...path, name], value, value === undefined ? null : tomlLiteral(value))
  return <>
    <div className="row spread wrap">
      <span className="badge muted">{ordinary ? '执行成员' : role.label}</span>
      <Button onClick={() => show(true)} disabled={!team || !role.id}><Eye size={15} />预览</Button>
    </div>
    {!team && <small className="muted">请先保存项目组，之后可预览角色。</small>}
    {ordinary && <>
      {saved ? <div className="field"><span className="field-label">成员 ID</span>
        <input value={role.id} readOnly aria-label="成员 ID" className="mono" />
        <small className="field-help">成员 ID 绑定历史与工作文件。更换身份请创建新角色。</small></div>
        : <TextField label="成员 ID" value={role.id} required monospace onChange={v => change('id', v)} help="复用旧 ID 将恢复原身份。保存后 ID 固定。" />}
      <TextField label="显示名称" value={asString(data.display_name)} placeholder={role.id} onChange={v => change('display_name', v)} />
      <TextareaField label="职责说明" value={asString(data.description)} rows={2} required
        placeholder="向带队人和用户说明何时选择此成员" onChange={v => change('description', v)} />
      <ToggleField label="每次分派新建会话" checked={data.session_policy === 'per_assignment'}
        onChange={enabled => change('session_policy', enabled ? 'per_assignment' : 'persistent')}
        help="仅影响本项目后续任务分派。当前分派中的追问和工具调用沿用原会话，直接对话不受影响。" />
    </>}
    <RoleEngine {...{ role, request, global, onChange }} saved={form.saved} />
    <EnvironmentField role path={path} values={data.env} onChange={onChange}/>
    {issues.value?.issues.map((item, i) => <p key={i} className="notice warning">{item.message}</p>)}
    {issues.error && <small className="field-error">草稿预览　{issues.error}</small>}
    <TextareaField label="角色提示词" value={asString(data.system_prompt)} rows={6} monospace
      placeholder="填写此角色的自定义指令" help="项目规则由本组共享，位置限制由系统强制执行。" onChange={v => change('system_prompt', v)} />
    <div className="stack">
      <StringListField label="角色记忆范围" values={configured ? selected : blocks} keepEmpty allowCustom={false} suggestions={blocks}
        help={configured ? '仅可从项目挂载中收窄。全部移除即不挂载记忆。' : '默认使用本组挂载。'}
        onChange={next => change('memory_blocks', next)} />
      {!!unknown.length && <small className="field-error">项目未挂载　{unknown.join('、')}</small>}
      {configured && <Button onClick={() => change('memory_blocks', undefined)}>恢复项目记忆范围</Button>}
    </div>
    {position !== 'memory_curator' && <>
      <SkillChoices {...form} role={role} library={library} change={onBatchChange} direct={direct.value} />
      {!!removed.length && <p className="notice warning">将移除 {removed.join('、')}。生效后停止新读取和注入，已交付的正文或原生目录可能仍可用。请核对运行实例并按需重载。</p>}
    </>}
    {ordinary ? <MemberAccess role={role} form={form} /> :
      <div className="stack sub-card">
        {['外部目录','外部 MCP 服务','项目命令工具','分派钩子', ...(position === 'memory_curator' ? ['技能'] : [])].map(name =>
          <label key={name} className="row muted"><input type="checkbox" checked={false} disabled />{name} · {role.label}禁用</label>)}
      </div>}
    {preview && <PreviewDialog key={JSON.stringify([team, role.id, position, online])}
      context={context} close={() => show(false)} />}
  </>
}

function RoleCard({ form, role, index, library, copy }: {
  form: RoleFormProps; role: RoleEntry; index: number; library: LibraryView; copy: () => void
}) {
  const { data, id, position, path } = role
  const { team, online, collapsed, setCollapsed, onChange } = form
  const [removing, remove] = useState(false)
  const duplicates = projectRoles(form.data).filter(role => role.id === id)
  const saved = projectRoles(form.saved).find(entry => entry.position === position && entry.id === id
    && (duplicates.length < 2 || entry.path[1] === path[1]))
  const lookupRequired = !!team && online && !!saved
  const listing = useInstances(team, id, lookupRequired)
  const ordinary = position === 'member'
  const key = 'role:' + index
  const closed = collapsed[key] ?? true
  const Icon = ordinary ? Bot : position === 'superagent' ? Crown : Library
  const issues: string[] = []
  if (ordinary && (!id || !/^[\p{L}\p{N}_-]+$/u.test(id))) issues.push('成员 ID 无效')
  if (ordinary && (duplicates.length > 1 || id === 'memory_curator')) issues.push('ID 重复或为保留名')
  if (ordinary && !asString(data.description).trim()) issues.push('请填写职责说明')
  if (!Object.hasOwn(asRecord(form.global.engines), asString(data.engine))) issues.push('请核对引擎')
  const skills = asStringArray(data.skills)
  if (skills.some(name => conflictingSkill(skills, name))) issues.push('技能短名冲突')
  if (asStringArray(data.preload).some(name => !skills.includes(name))) issues.push('预加载技能未启用')
  if (library.sources && skills.some(id => !library.sources!.some(row => row.skills.some(item => item.skill === id)))) issues.push('有技能缺失')
  const previous = asStringArray(saved?.data.skills).filter(name => !skills.includes(name))
  const unconfirmed = lookupRequired && (!listing.ready || listing.loading || !listing.rows || !!listing.error)
  const removingActive = unconfirmed || !!listing.rows?.length
  return <div className={'config-item-card' + (closed ? ' collapsed' : '')}
    data-config-index={ordinary ? path[1] : undefined} data-config-name={id}>
    <div className="row spread config-item-head">
      <button type="button" className="config-item-summary" aria-expanded={!closed}
        onClick={() => setCollapsed(prev => ({ ...prev, [key]: !closed }))}>
        {closed ? <ChevronRight size={16}/> : <ChevronDown size={16}/>}
        <span className="member-summary min-zero">
          <span className="row wrap">
            <Icon size={16}/><strong>{role.label}</strong>
            {role.label !== id && <small className="mono muted">{id}</small>}
            <small className="mono muted">{asString(data.engine)} · {asString(data.model) || '引擎默认'}</small>
            {!!listing.count && <span className="badge warning">{listing.count} 待重载</span>}
            {listing.rows?.some(item => item.needs_reload === null) && <span className="badge warning">配置异常</span>}
          </span>
          {!!issues.length && <small className="field-error">{issues.join('，')}</small>}
        </span>
      </button>
      <IconButton label={'复制角色 ' + id} onClick={copy}><Copy size={15}/></IconButton>
      {position !== 'superagent' && <IconButton label={'移除角色 ' + id} variant="danger" onClick={() => remove(true)}><Trash2 size={15}/></IconButton>}
    </div>
    {!closed && <div className="stack config-item-body">
      {lookupRequired && <Instances listing={listing} />}
      <RoleFields role={role} form={form} saved={saved} library={library}/>
      {!!previous.length && !!listing.rows?.length && <small>涉及 {listing.rows.length} 个运行实例。</small>}
    </div>}
    {removing && <Modal title={'移除角色 · ' + role.label} close={() => remove(false)}>
      <div className="stack">
        <p>移除后无法再分派此角色，原工作文件和档案将保留。重新使用相同 ID 会恢复原身份。</p>
        {position === 'memory_curator' && <p>请先在记忆工作台结束管理员会话，并核对写档。</p>}
        <p>保存时将核对模板引用{online ? '、活动会话、分派与卡片' : '。运行中的引用需要在线核对'}。</p>
        {unconfirmed && (listing.error ? <div className="row wrap">
          <Problem message={listing.error} />
          <Button onClick={listing.refresh} disabled={!listing.ready}>重新核对实例</Button>
        </div> : <p className="muted small" role="status">{listing.ready ? '正在核对运行实例…' : '连接恢复后才能核对运行实例。'}</p>)}
        {listing.rows?.map(row => <p key={row.session} className="notice warning">运行中　{row.task} / {row.session} {row.assignment}</p>)}
        <div className="row actions"><Button data-return="true" onClick={() => remove(false)}>取消</Button>
          <Button variant="danger" disabled={removingActive} onClick={() => {
            remove(false)
            onChange(path, undefined, null)
            setCollapsed({})
          }}>确认移除</Button></div>
      </div>
    </Modal>}
  </div>
}

export function RoleForm(form: RoleFormProps) {
  const { data, global, setCollapsed, focus, onChange } = form
  const [add, setAdd] = useState<string>()
  const roles = projectRoles(data)
  const library = useLibrary(form.request)
  const ids = roles.map(role => role.id)
  const target = focus ? ids.indexOf(focus) : -1
  function expand(index: number, only = false) {
    setCollapsed(prev => ({ ...prev, ...(only && Object.fromEntries(roles.map((_, i) => ['role:' + i, true]))), ['role:' + index]: false }))
    requestAnimationFrame(() => {
      const element = document.querySelectorAll<HTMLButtonElement>('.project-roles .config-item-summary')[index]
      element?.focus()
      element?.scrollIntoView({ block: 'start' })
    })
  }
  useEffect(() => { if (target >= 0) expand(target, true) }, [focus, target])
  const count = Array.isArray(data.members) ? data.members.length : 0
  return <div className="project-roles stack">
    <SectionCard title="项目角色" items={roles.map((_, i) => 'role:' + i)} setCollapsed={setCollapsed}
      itemNames={roles.map(r => r.id && r.id !== r.label ? r.label + ' · ' + r.id : r.label)}
      subtitle={form.online ? '保存角色并重读后，新会话使用新配置。运行中的实例需单独重载。'
        : '独立编辑器仅保存到磁盘。实际任务、来源更新和运行实例请在在线工作台操作。'}
      actions={<>
        <Button variant="primary" onClick={() => setAdd('')}><Plus size={15}/>添加成员</Button>
        {!data.memory_curator && <Button onClick={() => {
          const init = { engine: Object.keys(asRecord(global.engines))[0] ?? '' }
          onChange(['memory_curator'], init, tomlLiteral(init))
          expand(roles.length)
        }}>添加记忆管理员</Button>}
      </>}>
      {roles.map((role, index) => <RoleCard key={role.position + '-' + role.path.join('.')} {...{ role, index, form, library }} copy={() => setAdd(role.id)}/>)}
    </SectionCard>
    {add !== undefined && <AddMember form={form} from={add} close={() => setAdd(undefined)} append={member => {
      onChange(['members', count], member, tomlLiteral(member))
      setAdd(undefined)
      expand(count + 1)
    }} />}
  </div>
}
