import { ArrowDown, ArrowUp, GitBranch, Users, ChevronDown, ChevronRight, Plus, RotateCcw, Trash2 } from 'lucide-react'
import { useState } from 'react'
import { Blank, Button, IconButton, Picker } from '../components/ui'
import {
  AddNamedBar,
  JsonField,
  KeyValueField,
  NumberField,
  SectionCard,
  SelectField,
  StringListField,
  TextareaField,
  TextField,
  ToggleField,
} from './controls'
import {
  asRecord,
  asString,
  asStringArray,
  hasOwnPath,
  isRecord,
  POLICY_CATEGORIES,
  skillChoices,
  teamRoles,
  tomlLiteral,
} from './model'
import type { BatchChangeFn, ChangeFn } from './model'
import { TemplateForm } from './template-form'

export type TeamTab = 'basic' | 'roots' | 'members' | 'tools' | 'templates'

const ACCESS_OPTIONS = [
  { value: 'write', label: '可授权读写' },
  { value: 'read', label: '仅允许只读访问' },
]

type DirAccess = 'read' | 'write'
const legacyDirectoryFields = ['mode', 'workdir', 'workdirs', 'read']

function memberDirectories(member: Record<string, unknown>, roots: Record<string, unknown>) {
  const access: Record<string, DirAccess> = Object.create(null)
  if (isRecord(member.add_dirs)) {
    for (const [name, value] of Object.entries(member.add_dirs)) {
      if (value === 'read' || value === 'write') access[name] = value
    }
    return access
  }
  for (const name of asStringArray(member.read)) access[name] = 'read'
  for (const name of [asString(member.workdir), ...asStringArray(member.workdirs)].filter(Boolean)) {
    const root = asRecord(roots[name])
    access[name] = member.mode === 'direct' && root.max_access === 'write'
      && root.direct_write === 'exclusive' ? 'write' : 'read'
  }
  return access
}

const MEMBER_ROLE_OPTIONS = [{ value: 'memory_curator', label: '记忆管理员' }]

export function TeamForm({
  tab,
  navigate,
  data,
  global,
  onChange,
  onBatchChange,
}: {
  tab: TeamTab
  navigate: (tab: TeamTab) => void
  data: Record<string, unknown>
  global: Record<string, unknown>
  onChange: ChangeFn
  onBatchChange: BatchChangeFn
}) {
  const [collapsed, setCollapsed] = useState<Record<string, boolean>>({})

  const teamName = asString(data.name)
  const memory = asRecord(data.memory)
  const repo = asRecord(data.repo)
  const workspace = asRecord(data.workspace)
  const superagent = asRecord(data.superagent)
  const roots = asRecord(data.roots)
  const members = Array.isArray(data.members) ? data.members : []
  const tools = Array.isArray(data.tools) ? data.tools : []
  const templates = Array.isArray(data.templates) ? data.templates : []

  const agents = asRecord(global.agents)
  const globalAgents = Object.keys(agents)
  const roles = teamRoles(data, global)
  const sourceNames = Object.keys(asRecord(global.skill_sources))
  function roleHelp(name: string) {
    if (!name) return '请在本组选择 Agent，或先在全局配置中设置默认带队人。'
    if (!Object.hasOwn(agents, name)) return `全局配置中找不到 Agent「${name}」。`
    const agent = asRecord(agents[name])
    return [asString(agent.engine), asString(agent.model)].filter(Boolean).join(' · ')
  }
  const globalMemoryBlocks = Object.keys(asRecord(asRecord(global.memory).blocks))
  const rootNames = Object.keys(roots)
  const memberIds = members
    .map((m) => (isRecord(m) && typeof m.id === 'string' ? m.id : ''))
    .filter(Boolean)
  const toolNames = tools
    .map((t) => (isRecord(t) && typeof t.name === 'string' ? t.name : ''))
    .filter(Boolean)
  const commandKeys = Object.keys(asRecord(repo.commands))
  const toolDirectories = [
    { value: 'home', label: '成员私有目录（默认）' },
    { value: 'shared', label: '任务共享目录' },
    ...rootNames.filter(name => asRecord(roots[name]).max_access === 'write')
      .map(name => ({ value: 'root:' + name, label: '外部目录 · ' + name })),
  ]

  const toggleCollapse = (key: string) =>
    setCollapsed((prev) => ({ ...prev, [key]: !prev[key] }))

  if (tab === 'basic') {
    const customMemoryBlocks = hasOwnPath(data, ['memory', 'blocks'])
    const defaults = [
      ...(teamName ? [`team:${teamName}`, `tasks:${teamName}`] : []),
      'global',
    ]
    const memoryBlockSuggestions = [...defaults, ...globalMemoryBlocks]
    const blocks = customMemoryBlocks ? asStringArray(memory.blocks) : defaults
    const branch = asString(repo.branch) || 'main'

    const ordinary = members.filter(member => !asRecord(member).role).length
    const setBlocks = (next: string[]) => onChange(['memory', 'blocks'], next, tomlLiteral(next))
    function moveBlock(index: number, offset: number) {
      const next = [...blocks]
      next.splice(index + offset, 0, ...next.splice(index, 1))
      setBlocks(next)
    }
    return (
      <div className="stack">
        <div className="team-links card">
          <button type="button" onClick={() => navigate('roots')}>
            <GitBranch size={17} />
            <span className="min-zero"><strong>受管仓库</strong>
              {asString(repo.url).trim()
                ? <span className="ellipsis mono" title={asString(repo.url)}>{asString(repo.url)} · {branch}</span>
                : <span className="missing">填写仓库地址（必填）</span>}
            </span>
            <ChevronRight size={16} />
          </button>
          <button type="button" onClick={() => navigate('members')}>
            <Users size={17} />
            <span><strong>项目组成员</strong>
              <span>{members.length ? `${ordinary} 名执行成员 · ${members.length - ordinary} 名记忆管理员` : '添加执行成员'}</span>
            </span>
            <ChevronRight size={16} />
          </button>
        </div>
        <SectionCard
          title="项目组基本信息"
          subtitle="项目组唯一标识用于 CLI --team 及任务模板目录名。"
        >
          <div className="form-grid">
            <TextField
              label="项目组标识"
              value={teamName}
              required
              optional={false}
              monospace
              placeholder="字母、数字、短横线或下划线"
              onChange={(v) => onChange(['name'], v ?? '', tomlLiteral(v ?? ''))}
            />
          </div>
          <div className="form-grid">
            <StringListField
              label="展示别名"
              values={asStringArray(data.aliases)}
              placeholder="例如 示例项目、移动端"
              onChange={(next, remove) =>
                onChange(['aliases'], remove ? undefined : next, remove ? null : tomlLiteral(next))
              }
            />
            <NumberField
              label="项目组缓存上限（GB）"
              value={
                typeof workspace.cache_disk_limit_gb === 'number'
                  ? workspace.cache_disk_limit_gb
                  : undefined
              }
              integer
              min={1}
              placeholder="省略不设上限，如 20"
              onChange={(v, raw) => onChange(['workspace', 'cache_disk_limit_gb'], v, raw)}
            />
          </div>
        </SectionCard>

        <SectionCard
          title="带队人"
          subtitle="带队人为看板上的任务选择执行成员。"
        >
          <div className="form-grid">
            <SelectField
              label="Agent 定义"
              value={typeof superagent.agent === 'string' ? superagent.agent : undefined}
              unsetLabel={roles.defaultLead ? `继承全局 · ${roles.defaultLead}` : '全局未指定'}
              help={roleHelp(roles.lead)}
              options={globalAgents.map((n) => ({ value: n, label: n }))}
              onChange={(v) =>
                onChange(['superagent', 'agent'], v, v === undefined ? null : tomlLiteral(v))
              }
            />
          </div>
          <StringListField label="带队人记忆范围" values={asStringArray(superagent.memory_blocks)}
            suggestions={blocks} help="未设置时沿用项目组挂载"
            onChange={(next, remove) => onChange(['superagent', 'memory_blocks'], remove ? undefined : next, remove ? null : tomlLiteral(next))} />
          <TextareaField
            label="追加规则文本"
            value={typeof superagent.extra_rules === 'string' ? superagent.extra_rules : undefined}
            rows={3}
            placeholder="直接写正文，追加到带队人系统提示词末尾"
            onChange={(v) =>
              onChange(['superagent', 'extra_rules'], v, v === undefined ? null : tomlLiteral(v))
            }
          />
          <PositionSkills position={superagent} prefix={['superagent']} sources={sourceNames} onChange={onChange} />
        </SectionCard>
        <SectionCard
          title="记忆挂载"
          subtitle="按下方顺序挂载。任务记录只读，派发历史独立保留。移除全部挂载会写入空列表。"
          badge={<span className="badge muted">{customMemoryBlocks ? '自定义' : '默认'}</span>}
          actions={customMemoryBlocks && (
            <Button variant="ghost" onClick={() => onChange(['memory', 'blocks'], undefined, null)}>
              <RotateCcw size={13} /> 恢复默认
            </Button>
          )}
        >
          <ol className="block-order">
            {blocks.map((block, index) => (
              <li key={index} className="row">
                <span className="muted">{index + 1}</span>
                <code>{block}</code>
                <span className="muted small">{block === 'global' ? '全局记忆' : block === `tasks:${teamName}` ? '项目任务记录' : block === `team:${teamName}` ? '项目记忆' : globalMemoryBlocks.includes(block) ? '自定义记忆' : '未找到此块'}</span>
                <div className="row right">
                  <IconButton label={`上移 ${block}`} disabled={!index} onClick={() => moveBlock(index, -1)}><ArrowUp size={15} /></IconButton>
                  <IconButton label={`下移 ${block}`} disabled={index === blocks.length - 1} onClick={() => moveBlock(index, 1)}><ArrowDown size={15} /></IconButton>
                  <IconButton label={`移除 ${block}`} onClick={() => setBlocks(blocks.filter((_, i) => i !== index))}><Trash2 size={14} /></IconButton>
                </div>
              </li>
            ))}
          </ol>
          {!blocks.length && <p className="muted">当前不挂载任何记忆块。</p>}
          <div className="row wrap">
            {memoryBlockSuggestions.filter(block => !blocks.includes(block)).map(block =>
              <Button key={block} onClick={() => setBlocks([...blocks, block])}><Plus size={14} />{block}</Button>
            )}
          </div>
        </SectionCard>
      </div>
    )
  }

  if (tab === 'roots') {
    return (
      <div className="stack">
        <SectionCard title="受管 Git 仓库" subtitle="每个任务使用独立的空分支。公共资料存放在 main/public，项目规则与记忆存放在资料分支。">
          <div className="form-grid">
            {([['url', '仓库地址', 'Git URL 或本地路径'], ['branch', '数据分支', 'main'], ['meta_branch', '项目资料分支', 'banzi/meta']] as const).map(([key,label,placeholder]) => (
              <TextField key={key} label={label} value={typeof repo[key] === 'string' ? String(repo[key]) : undefined}
                required={key === 'url'} placeholder={placeholder} monospace
                onChange={(v) => onChange(['repo', key], v, v === undefined ? null : tomlLiteral(v))} />
            ))}
          </div>
          {(repo.branch ?? 'main') === (repo.meta_branch ?? 'banzi/meta') &&
            <p className="field-error" role="alert">数据分支和项目资料分支必须不同。</p>}
          {Object.hasOwn(repo, 'setup_hook') && <div className="notice warning">
            工作树初始化命令已停用。请先将需要的操作登记为命令工具。
            <Button onClick={() => onChange(['repo','setup_hook'], undefined, null)}>移除 setup_hook</Button>
          </div>}
          <KeyValueField label="仓库命令" entries={asRecord(repo.commands) as Record<string,string>}
            help="仅供显式调用的命令工具引用。check 不会自动运行。"
            onSet={(k,v) => onChange(['repo','commands',k], v, tomlLiteral(v))}
            onRemove={(k) => onChange(['repo','commands',k], undefined, null)} />
        </SectionCard>
        <SectionCard
          title="外部目录"
          items={rootNames.map(name => 'root:' + name)} setCollapsed={setCollapsed}
          subtitle="登记可附加给成员的目录，并设定每个目录的最高访问权限。"
          badge={<span className="badge muted mono">{rootNames.length} 个路径</span>}
        >
          <AddNamedBar
            placeholder="新路径名（如 source、server、app）"
            buttonLabel="添加路径"
            existingKeys={rootNames}
            onAdd={(name) => {
              const init = { path: '', max_access: 'write' }
              onChange(['roots', name], init, tomlLiteral(init))
              setCollapsed((prev) => ({ ...prev, [`root:${name}`]: false }))
            }}
          />
          {!rootNames.length && <Blank>暂未登记任何项目路径。</Blank>}
          {rootNames.map((name) => {
            const root = asRecord(roots[name])
            const oldCommands = Object.keys(asRecord(root.commands))
            const key = `root:${name}`
            const isCollapsed = !!collapsed[key]
            return (
              <div key={name} data-config-name={name} className={`config-item-card ${isCollapsed ? 'collapsed' : ''}`}>
                <div className="row spread config-item-head">
                  <button
                    type="button"
                    className="config-item-summary"
                    aria-expanded={!isCollapsed}
                    onClick={() => toggleCollapse(key)}
                  >
                    {isCollapsed ? <ChevronRight size={16} /> : <ChevronDown size={16} />}
                    <strong className="mono">{name}</strong>
                    {typeof root.max_access === 'string' && (
                      <span className={`badge ${root.max_access === 'write' ? 'brand' : 'muted'} mono`}>
                        {root.max_access}
                      </span>
                    )}
                    {typeof root.path === 'string' && root.path && (
                      <code className="muted small ellipsis">{root.path}</code>
                    )}
                  </button>
                  <IconButton
                    label={`删除路径 ${name}`}
                    variant="danger"
                    onClick={() => onChange(['roots', name], undefined, null)}
                  >
                    <Trash2 size={15} />
                  </IconButton>
                </div>
                {!isCollapsed && (
                  <div className="stack config-item-body">
                    <div className="form-grid">
                      {!!oldCommands.length && <div className="notice warning">
                        <p>roots.{name}.commands 已停用。请先将需要的命令移入仓库命令，并为工具选择工作目录。</p>
                        <div className="row wrap">
                          {oldCommands.map(command => <code key={command}>{command}</code>)}
                          <Button onClick={() => onChange(['roots', name, 'commands'], undefined, null)}>移除 {name} 旧命令</Button>
                        </div>
                      </div>}
                      <TextField
                        label="宿主机目录路径"
                        value={asString(root.path)}
                        required
                        optional={false}
                        monospace
                        placeholder="绝对路径或 ~/，如 ~/src/my-app"
                        onChange={(v) => onChange(['roots', name, 'path'], v ?? '', tomlLiteral(v ?? ''))}
                      />
                      <SelectField
                        label="最高访问权限"
                        value={typeof root.max_access === 'string' ? root.max_access : undefined}
                        required
                        options={ACCESS_OPTIONS}
                        onChange={(v) =>
                          onChange(['roots', name, 'max_access'], v ?? 'read', tomlLiteral(v ?? 'read'))
                        }
                      />
                    </div>
                  </div>
                )}
              </div>
            )
          })}
        </SectionCard>
      </div>
    )
  }

  if (tab === 'members') {
    return (
      <div className="stack">
        <SectionCard
          title="项目组成员"
          items={members.map((_, name) => 'member:' + name)} setCollapsed={setCollapsed}
          itemNames={members.map((item, i) => asString(asRecord(item).id) || `成员 #${i+1}`)}
          subtitle="普通成员在任务内各有私有工作目录，可共同读写 shared/。在这里配置可访问的外部目录和命令工具。"
          badge={<span className="badge muted mono">{members.length} 名成员</span>}
          actions={
            <Button
              variant="primary"
              onClick={() => {
                const init: Record<string, unknown> = {
                  id: '',
                  agent: globalAgents[0] ?? '',
                }
                onChange(['members', members.length], init, tomlLiteral(init))
                setCollapsed((prev) => ({ ...prev, [`member:${members.length}`]: false }))
                requestAnimationFrame(() => document.querySelector<HTMLInputElement>(`#member-${members.length} input`)?.focus())
              }}
            >
              <Plus size={15} /> 添加成员
            </Button>
          }
        >
          {!members.length && <Blank>暂未配置项目组成员。</Blank>}
          {members.map((rawMember, idx) => {
            const member = asRecord(rawMember)
            const id = asString(member.id)
            const role = typeof member.role === 'string' ? member.role : undefined
            const isCurator = role === 'memory_curator'
            const addDirs = memberDirectories(member, roots)
            const agent = asRecord(agents[asString(member.agent)])
            const description = isCurator ? '只读记忆管理员' : asString(member.description) || asString(agent.description)
            const issues: string[] = []
            if (!id || !/^[\p{L}\p{N}_-]+$/u.test(id)) issues.push('请填写有效成员 ID')
            else if (id === 'superagent') issues.push('成员 ID 为系统保留名')
            else if (memberIds.filter(name => name === id).length > 1) issues.push('成员 ID 重复')
            if (!globalAgents.includes(asString(member.agent))) issues.push('找不到 Agent 定义')
            if (!description) issues.push('请补充职责说明')
            const incompatible = isCurator && (Object.keys(addDirs).length > 0 || asStringArray(member.tools).length > 0 || member.allow_skill_propose === true)
            if (incompatible) issues.push('记忆管理员不能附加外部目录、命令工具或提议技能')
            const choices = skillChoices(member)
            const missing = asStringArray(member.preload).filter(name => !choices.includes(name))
            if (missing.length) issues.push(`预加载技能未选配：${missing.join('、')}`)
            function changeDirectory(name: string, access: DirAccess | undefined) {
              const next = { ...addDirs }
              if (access) next[name] = access
              else delete next[name]
              onBatchChange([
                { path: ['members', idx, 'add_dirs'], value: next, literal: tomlLiteral(next) },
                ...legacyDirectoryFields.filter(key => Object.hasOwn(member, key)).map(key => ({
                  path: ['members', idx, key], value: undefined, literal: null,
                })),
              ])
            }
            const cacheEnvObj = asRecord(member.cache_env)
            const cacheEnv: Record<string, string> = {}
            for (const [k, v] of Object.entries(cacheEnvObj)) {
              if (typeof v === 'string') cacheEnv[k] = v
            }
            const key = `member:${idx}`
            const isCollapsed = collapsed[key] ?? !!id
            const hasAdvanced =
              member.allow_skill_propose === true ||
              asStringArray(member.skill_sources).length > 0 ||
              asStringArray(member.skills).length > 0 ||
              asStringArray(member.preload).length > 0 ||
              Object.keys(cacheEnv).length > 0 ||
              asStringArray(member.auto_approve).length > 0 ||
              asStringArray(member.auto_approve_commands).length > 0

            return (
              <div key={idx} id={`member-${idx}`} data-config-index={idx} data-config-name={id}
                className={`config-item-card ${isCollapsed ? 'collapsed' : ''}`}>
                <div className="row spread config-item-head">
                  <button
                    type="button"
                    className="config-item-summary"
                    aria-expanded={!isCollapsed}
                    onClick={() => setCollapsed(prev => ({ ...prev, [key]: !isCollapsed }))}
                  >
                    {isCollapsed ? <ChevronRight size={16} /> : <ChevronDown size={16} />}
                    <span className="member-summary min-zero">
                      <span className="row wrap">
                        <strong className="mono">{id || `成员 #${idx + 1}`}</strong>
                        {typeof member.agent === 'string' && member.agent && (
                          <span className="badge brand mono">{member.agent}</span>
                        )}
                        {isCurator && <span className="badge muted">记忆管理员</span>}
                        <small className="mono muted">{[asString(agent.engine), asString(agent.model)].filter(Boolean).join(' · ')}</small>
                      </span>
                      {isCollapsed && description && <span className="muted ellipsis">{description}</span>}
                      {!!issues.length && <small className="field-error">{issues.join('，')}</small>}
                    </span>
                  </button>
                  <IconButton
                    label={`删除成员 ${id || idx + 1}`}
                    variant="danger"
                    onClick={() => {
                      if (id && !window.confirm(`从当前草稿移除成员「${id}」？请同步核对模板引用。`)) return
                      onChange(['members', idx], undefined, null)
                      setCollapsed({})
                    }}
                  >
                    <Trash2 size={15} />
                  </IconButton>
                </div>
                {!isCollapsed && (
                  <div className="stack config-item-body">
                    <div className="form-grid-3">
                      <TextField
                        label="成员 ID"
                        value={id}
                        required
                        optional={false}
                        monospace
                        placeholder="项目组内唯一，如 server-dev"
                        onChange={(v) => onChange(['members', idx, 'id'], v ?? '', tomlLiteral(v ?? ''))}
                      />
                      {globalAgents.length > 0 ? (
                        <SelectField
                          label="Agent 定义"
                          value={asString(member.agent) || undefined}
                          required
                          options={globalAgents.map((n) => ({ value: n, label: n }))}
                          onChange={(v) =>
                            onChange(['members', idx, 'agent'], v ?? '', tomlLiteral(v ?? ''))
                          }
                        />
                      ) : (
                        <TextField
                          label="Agent 定义"
                          value={asString(member.agent)}
                          required
                          optional={false}
                          monospace
                          placeholder="引用全局 [agents.*]"
                          onChange={(v) =>
                            onChange(['members', idx, 'agent'], v ?? '', tomlLiteral(v ?? ''))
                          }
                        />
                      )}
                      <SelectField
                        label="特殊岗位"
                        value={role}
                        unsetLabel="普通成员"
                        options={MEMBER_ROLE_OPTIONS}
                        onChange={(v) =>
                          onChange(['members', idx, 'role'], v, v === undefined ? null : tomlLiteral(v))
                        }
                      />
                    </div>
                    <StringListField label="成员记忆范围" values={asStringArray(member.memory_blocks)}
                      suggestions={asStringArray(memory.blocks).concat(globalMemoryBlocks)} help="未设置时沿用项目组挂载"
                      onChange={(next, remove) => onChange(['members', idx, 'memory_blocks'], remove ? undefined : next, remove ? null : tomlLiteral(next))} />
                    {!isCurator && <TextareaField
                      label="职责说明"
                      value={typeof member.description === 'string' ? member.description : undefined}
                      rows={2}
                      placeholder={asString(agent.description) || '填写职责，供带队人派发时参考'}
                      help={agent.description ? '留空时沿用 Agent 的职责说明。' : undefined}
                      onChange={(v) =>
                        onChange(
                          ['members', idx, 'description'],
                          v,
                          v === undefined ? null : tomlLiteral(v),
                        )
                      }
                    />}
                    {isCurator && <div className="sub-card stack">
                      <span>任务结束后，由你发布整理卡。记忆管理员只读资料并提交草稿，归档需你审核。</span>
                      {incompatible && <Button onClick={() => {
                        const keys = ['add_dirs', ...legacyDirectoryFields, 'tools', 'allow_skill_propose'].filter(key => Object.hasOwn(member, key))
                        onBatchChange(keys.map(key => ({ path: ['members', idx, key], value: undefined, literal: null })))
                      }}>清理不兼容授权</Button>}
                    </div>}
                    {!isCurator && (
                      <>
                        <fieldset className="member-dirs">
                          <legend>外部目录</legend>
                          {rootNames.length === 0 && <p className="muted small">请先在「仓库与外部目录」登记路径。</p>}
                          {[...new Set([...rootNames, ...Object.keys(addDirs)])].map(name => {
                            const root = asRecord(roots[name])
                            const access = addDirs[name]
                            return (
                              <div className="member-dir-row" key={name}>
                                <label>
                                  <input
                                    type="checkbox"
                                    checked={access !== undefined}
                                    onChange={event => changeDirectory(name, event.target.checked ? 'read' : undefined)}
                                  />
                                  <span>
                                    <strong>{name}</strong>
                                    {!rootNames.includes(name) && <small className="field-error">目录已移除，请取消勾选或重新登记。</small>}
                                    {rootNames.includes(name) && access === 'write' && root.max_access !== 'write' &&
                                      <small className="field-error">超过只读上限，请改为只读。</small>}
                                    {typeof root.path === 'string' && <code className="muted small">{root.path}</code>}
                                  </span>
                                </label>
                                <Picker
                                  label={`${name} 权限`}
                                  disabled={access === undefined}
                                  value={access ?? 'read'}
                                  options={[
                                    { value: 'read', label: '只读' },
                                    { value: 'write', label: '读写', disabled: root.max_access !== 'write' },
                                  ]}
                                  change={value => changeDirectory(name, value === 'write' ? 'write' : 'read')}
                                />
                              </div>
                            )
                          })}
                        </fieldset>
                        <div className="form-grid">
                          <StringListField
                            label="可用命令工具"
                            values={asStringArray(member.tools)}
                            suggestions={toolNames}
                            help="工作目录由工具指定。使用外部目录时，成员必须拥有该目录的写权限。"
                            onChange={(next, remove) =>
                              onChange(
                                ['members', idx, 'tools'],
                                remove ? undefined : next,
                                remove ? null : tomlLiteral(next),
                              )
                            }
                          />
                          <label className="row">
                            <input type="checkbox" checked={member.allow_delegate !== false}
                              onChange={e => onChange(['members', idx, 'allow_delegate'], e.target.checked, tomlLiteral(e.target.checked))} />
                            允许投递任务
                          </label>
                          <small className="muted">关闭后，成员仍可接单、使用工具和上报结果。</small>
                        </div>
                      </>
                    )}
                    <details className="detail" open={hasAdvanced}>
                      <summary>技能与高级授权</summary>
                      <div className="stack">
                        <PositionSkills position={member} prefix={['members', idx]} sources={sourceNames} onChange={onChange} />
                        {!isCurator && <ToggleField label="允许提议技能" checked={member.allow_skill_propose === true}
                          onChange={value => onChange(['members', idx, 'allow_skill_propose'], value, tomlLiteral(value))} />}
                        <KeyValueField
                          label="成员环境变量"
                          entries={cacheEnv}
                          keyPlaceholder="变量名（如 CARGO_TARGET_DIR）"
                          valuePlaceholder="支持 {cache} 占位（如 {cache}/target）"
                          onSet={(k, v) => onChange(['members', idx, 'cache_env', k], v, tomlLiteral(v))}
                          onRemove={(k) => onChange(['members', idx, 'cache_env', k], undefined, null)}
                        />
                        <div className="form-grid">
                          <StringListField
                            label="额外放行类别"
                            values={asStringArray(member.auto_approve)}
                            suggestions={POLICY_CATEGORIES}
                            onChange={(next, remove) =>
                              onChange(
                                ['members', idx, 'auto_approve'],
                                remove ? undefined : next,
                                remove ? null : tomlLiteral(next),
                              )
                            }
                          />
                          <StringListField
                            label="额外放行命令前缀"
                            values={asStringArray(member.auto_approve_commands)}
                            placeholder="例如 cargo check"
                            onChange={(next, remove) =>
                              onChange(
                                ['members', idx, 'auto_approve_commands'],
                                remove ? undefined : next,
                                remove ? null : tomlLiteral(next),
                              )
                            }
                          />
                        </div>
                      </div>
                    </details>
                  </div>
                )}
              </div>
            )
          })}
        </SectionCard>
      </div>
    )
  }

  if (tab === 'tools') {
    return (
      <div className="stack">
        <SectionCard
          title="命令工具"
          items={tools.map((_, name) => 'tool:' + name)} setCollapsed={setCollapsed}
          itemNames={tools.map((item, i) => asString(asRecord(item).name) || `工具 #${i+1}`)}
          subtitle="由系统执行 repo.commands 中登记的命令。每次调用前都会核对成员与工作目录权限。"
          badge={<span className="badge muted mono">{tools.length} 个工具</span>}
          actions={
            <Button
              variant="primary"
              onClick={() => {
                const init = {
                  name: '',
                  description: '',
                  command: commandKeys[0] ?? '',
                }
                onChange(['tools', tools.length], init, tomlLiteral(init))
                setCollapsed((prev) => ({ ...prev, [`tool:${tools.length}`]: false }))
              }}
            >
              <Plus size={15} /> 添加命令工具
            </Button>
          }
        >
          {!tools.length && <Blank>暂未配置命令工具。</Blank>}
          {tools.map((rawTool, idx) => {
            const tool = asRecord(rawTool)
            const name = asString(tool.name)
            const directory = tool.workdir === undefined ? 'home' : asString(tool.workdir)
            const validDirectory = toolDirectories.some(option => option.value === directory)
            const key = `tool:${idx}`
            const isCollapsed = !!collapsed[key]
            return (
              <div key={idx} data-config-index={idx} data-config-name={name}
                className={`config-item-card ${isCollapsed ? 'collapsed' : ''}`}>
                <div className="row spread config-item-head">
                  <button
                    type="button"
                    className="config-item-summary"
                    aria-expanded={!isCollapsed}
                    onClick={() => toggleCollapse(key)}
                  >
                    {isCollapsed ? <ChevronRight size={16} /> : <ChevronDown size={16} />}
                    <strong className="mono">{name || `工具 #${idx + 1}`}</strong>
                    {typeof tool.command === 'string' && tool.command && (
                      <span className="badge brand mono">cmd: {tool.command}</span>
                    )}
                  </button>
                  <IconButton
                    label={`删除工具 ${name || idx + 1}`}
                    variant="danger"
                    onClick={() => onChange(['tools', idx], undefined, null)}
                  >
                    <Trash2 size={15} />
                  </IconButton>
                </div>
                {!isCollapsed && (
                  <div className="stack config-item-body">
                    <div className="form-grid-3">
                      <TextField
                        label="工具名"
                        value={name}
                        required
                        optional={false}
                        monospace
                        placeholder="如 run_tests"
                        onChange={(v) => onChange(['tools', idx, 'name'], v ?? '', tomlLiteral(v ?? ''))}
                      />
                      <TextField
                        label="引用命令键"
                        value={asString(tool.command)}
                        required
                        optional={false}
                        monospace
                        suggestions={commandKeys}
                        placeholder="repo.commands 中的键名"
                        onChange={(v) =>
                          onChange(['tools', idx, 'command'], v ?? '', tomlLiteral(v ?? ''))
                        }
                      />
                      <SelectField
                        label="命令工作目录"
                        value={directory}
                        options={toolDirectories}
                        help="只改变命令的启动目录。外部目录还需要执行成员有写权限。"
                        onChange={value => onChange(['tools', idx, 'workdir'], value, value === undefined ? null : tomlLiteral(value))}
                      />
                      {!validDirectory && (
                        <p className="field-error" role="alert">
                          已保存的命令工作目录无效或不再允许写入。请核对目录授权或重新选择。
                        </p>
                      )}
                      <TextField
                        label="参数模板"
                        value={typeof tool.args_template === 'string' ? tool.args_template : undefined}
                        monospace
                        placeholder="可选，如 -- {path}"
                        onChange={(v) =>
                          onChange(
                            ['tools', idx, 'args_template'],
                            v,
                            v === undefined ? null : tomlLiteral(v),
                          )
                        }
                      />
                    </div>
                    <TextareaField
                      label="用途说明"
                      value={asString(tool.description)}
                      required
                      optional={false}
                      rows={2}
                      onChange={(v) =>
                        onChange(['tools', idx, 'description'], v ?? '', tomlLiteral(v ?? ''))
                      }
                    />
                    <div className="form-grid-3">
                      <NumberField
                        label="返回输出尾行数"
                        value={typeof tool.tail_lines === 'number' ? tool.tail_lines : undefined}
                        min={1}
                        placeholder="默认 200"
                        onChange={(v, raw) => onChange(['tools', idx, 'tail_lines'], v, raw)}
                      />
                      <NumberField
                        label="每任务调用上限"
                        value={
                          typeof tool.max_calls_per_task === 'number' ? tool.max_calls_per_task : undefined
                        }
                        min={1}
                        placeholder="默认 20"
                        onChange={(v, raw) => onChange(['tools', idx, 'max_calls_per_task'], v, raw)}
                      />
                      <NumberField
                        label="超时（分钟）"
                        value={typeof tool.timeout_minutes === 'number' ? tool.timeout_minutes : undefined}
                        min={1}
                        placeholder="默认不限时"
                        onChange={(v, raw) => onChange(['tools', idx, 'timeout_minutes'], v, raw)}
                      />
                    </div>
                    <JsonField
                      label="参数 Schema（JSON）"
                      value={tool.input_schema}
                      placeholder='默认 {"type": "object", "properties": {}}'
                      onChange={(parsed, raw) => onChange(['tools', idx, 'input_schema'], parsed, raw)}
                    />
                  </div>
                )}
              </div>
            )
          })}
        </SectionCard>

      </div>
    )
  }

  // tab === 'templates'
  return (
    <div className="stack">
      <SectionCard
        title="内嵌任务模板"
          items={templates.map((_, name) => 'tpl:' + name)} setCollapsed={setCollapsed}
          itemNames={templates.map((item, i) => asString(asRecord(item).id) || `模板 #${i+1}`)}
        subtitle="也可点击左上角「新建」将任务模板保存为独立文件 teams/<项目组>.templates.d/<模板>.toml。"
        badge={<span className="badge muted mono">{templates.length} 个模板</span>}
        actions={
          <Button
            variant="primary"
            onClick={() => {
              const init = { id: '', title: '', prompt: '' }
              onChange(['templates', templates.length], init, tomlLiteral(init))
              setCollapsed((prev) => ({ ...prev, [`tpl:${templates.length}`]: false }))
            }}
          >
            <Plus size={15} /> 添加内嵌模板
          </Button>
        }
      >
        {!templates.length && <Blank>该项目组文件内暂无内嵌任务模板。</Blank>}
        {templates.map((rawTpl, idx) => {
          const tpl = asRecord(rawTpl)
          const id = asString(tpl.id)
          const key = `tpl:${idx}`
          const isCollapsed = !!collapsed[key]
          return (
            <div key={idx} data-config-index={idx} data-config-name={id}
              className={`config-item-card ${isCollapsed ? 'collapsed' : ''}`}>
              <div className="row spread config-item-head">
                <button
                  type="button"
                  className="config-item-summary"
                  aria-expanded={!isCollapsed}
                  onClick={() => toggleCollapse(key)}
                >
                  {isCollapsed ? <ChevronRight size={16} /> : <ChevronDown size={16} />}
                  <strong className="mono">{id || `模板 #${idx + 1}`}</strong>
                  {typeof tpl.title === 'string' && tpl.title && (
                    <span className="muted small">{tpl.title}</span>
                  )}
                </button>
                <IconButton
                  label={`删除模板 ${id || idx + 1}`}
                  variant="danger"
                  onClick={() => onChange(['templates', idx], undefined, null)}
                >
                  <Trash2 size={15} />
                </IconButton>
              </div>
              {!isCollapsed && (
                <div className="stack config-item-body">
                  <TemplateForm
                    data={tpl}
                    prefix={['templates', idx]}
                    team={data}
                    onChange={onChange}
                  />
                </div>
              )}
            </div>
          )
        })}
      </SectionCard>
    </div>
  )
}

function PositionSkills({ position, prefix, sources, onChange }: {
  position: Record<string, unknown>; prefix: (string | number)[]; sources: string[]; onChange: ChangeFn
}) {
  function update(key: string) {
    return (next: string[], remove?: boolean) =>
      onChange([...prefix, key], remove ? undefined : next, remove ? null : tomlLiteral(next))
  }
  return <div className="form-grid-3">
    <StringListField label="授权技能源" values={asStringArray(position.skill_sources)} suggestions={sources}
      placeholder="具名 Git 技能源" onChange={update('skill_sources')} />
    <StringListField label="启用技能" values={asStringArray(position.skills)}
      placeholder="source/name" onChange={update('skills')} />
    <StringListField label="预加载技能" values={asStringArray(position.preload)}
      suggestions={skillChoices(position)} allowCustom={false} help="从已启用的技能中选择。"
      onChange={update('preload')} />
  </div>
}
