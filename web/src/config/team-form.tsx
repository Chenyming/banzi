import { ChevronDown, ChevronRight, Plus, RotateCcw, Trash2 } from 'lucide-react'
import { useState } from 'react'
import { Blank, Button, IconButton } from '../components/ui'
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
  tomlLiteral,
} from './model'
import type { ChangeFn } from './model'
import { TemplateForm } from './template-form'

export type TeamTab = 'basic' | 'roots' | 'members' | 'tools' | 'templates'

const ACCESS_OPTIONS = [
  { value: 'write', label: 'write · 可授权直接写入' },
  { value: 'read', label: 'read · 仅允许只读访问' },
]

const DIRECT_WRITE_OPTIONS = [
  { value: 'off', label: 'off · 关闭直接写' },
  { value: 'exclusive', label: 'exclusive · 允许独占租约直接写' },
]

const WRITE_MODE_OPTIONS = [
  { value: 'worktree', label: 'worktree · 独立 Git 工作树' },
  { value: 'read', label: 'read · 只读源码目录' },
  { value: 'direct', label: 'direct · 独占租约直接写入' },
]

const MEMBER_ROLE_OPTIONS = [{ value: 'memory_curator', label: 'memory_curator · 记忆管理员' }]

export function TeamForm({
  tab,
  data,
  global,
  onChange,
}: {
  tab: TeamTab
  data: Record<string, unknown>
  global: Record<string, unknown>
  onChange: ChangeFn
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
  const capabilities = Array.isArray(data.capabilities) ? data.capabilities : []
  const templates = Array.isArray(data.templates) ? data.templates : []

  const globalAgents = Object.keys(asRecord(global.agents))
  const globalMemoryBlocks = Object.keys(asRecord(asRecord(global.memory).blocks))
  const rootNames = Object.keys(roots)
  const memberIds = members
    .map((m) => (isRecord(m) && typeof m.id === 'string' ? m.id : ''))
    .filter(Boolean)
  const toolNames = tools
    .map((t) => (isRecord(t) && typeof t.name === 'string' ? t.name : ''))
    .filter(Boolean)
  const capabilityIds = capabilities
    .map((c) => (isRecord(c) && typeof c.id === 'string' ? c.id : ''))
    .filter(Boolean)
  const commandKeys = [
    ...new Set(
      [repo, ...Object.values(roots)].flatMap((r) => Object.keys(asRecord(asRecord(r).commands))),
    ),
  ]

  const toggleCollapse = (key: string) =>
    setCollapsed((prev) => ({ ...prev, [key]: !prev[key] }))

  if (tab === 'basic') {
    const customMemoryBlocks = hasOwnPath(data, ['memory', 'blocks'])
    const memoryBlockSuggestions = [
      ...(teamName ? [`team:${teamName}`] : []),
      'global',
      ...globalMemoryBlocks,
    ]
    return (
      <div className="stack">
        <SectionCard
          title="项目组基本信息"
          subtitle="项目组唯一标识用于 CLI --team 及任务模板目录名。"
        >
          <div className="form-grid-3">
            <TextField
              label="项目组标识 · name"
              value={teamName}
              required
              optional={false}
              monospace
              placeholder="字母、数字、短横线或下划线"
              onChange={(v) => onChange(['name'], v ?? '', tomlLiteral(v ?? ''))}
            />
            <TextField
              label="通用规则文件 · rules_file"
              value={typeof data.rules_file === 'string' ? data.rules_file : undefined}
              monospace
              placeholder="相对全局配置目录，如 rules/demo.md"
              onChange={(v) => onChange(['rules_file'], v, v === undefined ? null : tomlLiteral(v))}
            />
          </div>
          <div className="form-grid">
            <StringListField
              label="展示别名 · aliases"
              values={asStringArray(data.aliases)}
              placeholder="例如 示例项目、移动端"
              onChange={(next, remove) =>
                onChange(['aliases'], remove ? undefined : next, remove ? null : tomlLiteral(next))
              }
            />
            <NumberField
              label="实例缓存上限（GB）· workspace.cache_disk_limit_gb"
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
          <div className="sub-card stack">
            <div className="row spread wrap">
              <div className="row">
                <h3>挂载记忆块 · [memory].blocks</h3>
                <span className={`badge ${customMemoryBlocks ? 'brand' : 'muted'}`}>
                  {customMemoryBlocks ? '已自定义' : '默认（项目 + global）'}
                </span>
              </div>
              {customMemoryBlocks && (
                <Button
                  variant="ghost"
                  className="reset-inline"
                  onClick={() => onChange(['memory', 'blocks'], undefined, null)}
                >
                  <RotateCcw size={13} /> 恢复默认
                </Button>
              )}
            </div>
            <StringListField
              label="记忆块顺序"
              values={
                customMemoryBlocks
                  ? asStringArray(memory.blocks)
                  : [...(teamName ? [`team:${teamName}`] : []), 'global']
              }
              suggestions={memoryBlockSuggestions}
              keepEmpty
              help="显式清空为 [] 表示不挂载任何记忆块；点上方「恢复默认」回到默认清单。"
              onChange={(next) => onChange(['memory', 'blocks'], next, tomlLiteral(next))}
            />
          </div>
        </SectionCard>

        <SectionCard
          title="项目组带队人 · [superagent]"
          subtitle="每个项目组有且仅有一位带队人；不填 agent 时继承全局 [superagent].agent。"
        >
          <div className="form-grid-3">
            <SelectField
              label="Agent 定义 · superagent.agent"
              value={typeof superagent.agent === 'string' ? superagent.agent : undefined}
              unsetLabel="继承全局默认"
              options={globalAgents.map((n) => ({ value: n, label: n }))}
              onChange={(v) =>
                onChange(['superagent', 'agent'], v, v === undefined ? null : tomlLiteral(v))
              }
            />
            <NumberField
              label="并发任务上限 · max_concurrent_tasks"
              value={
                typeof superagent.max_concurrent_tasks === 'number'
                  ? superagent.max_concurrent_tasks
                  : undefined
              }
              min={1}
              placeholder="默认 3"
              onChange={(v, raw) => onChange(['superagent', 'max_concurrent_tasks'], v, raw)}
            />
            <NumberField
              label="单任务并发成员上限 · max_workers"
              value={typeof superagent.max_workers === 'number' ? superagent.max_workers : undefined}
              min={1}
              placeholder="默认 4"
              onChange={(v, raw) => onChange(['superagent', 'max_workers'], v, raw)}
            />
          </div>
          <ToggleField
            label="新任务默认先审批计划再动工 · plan_approval"
            checked={typeof superagent.plan_approval === 'boolean' ? superagent.plan_approval : true}
            explicit={Object.hasOwn(superagent, 'plan_approval')}
            onChange={(v) => onChange(['superagent', 'plan_approval'], v, tomlLiteral(v))}
            onReset={() => onChange(['superagent', 'plan_approval'], undefined, null)}
          />
          <TextareaField
            label="追加规则文本 · extra_rules"
            value={typeof superagent.extra_rules === 'string' ? superagent.extra_rules : undefined}
            rows={3}
            placeholder="直接写正文，追加到带队人系统提示词末尾"
            onChange={(v) =>
              onChange(['superagent', 'extra_rules'], v, v === undefined ? null : tomlLiteral(v))
            }
          />
          <div className="form-grid">
            <StringListField
              label="追加技能 · skills"
              values={asStringArray(superagent.skills)}
              placeholder="在 Agent 定义之外追加的技能名"
              onChange={(next, remove) =>
                onChange(
                  ['superagent', 'skills'],
                  remove ? undefined : next,
                  remove ? null : tomlLiteral(next),
                )
              }
            />
            <StringListField
              label="预加载技能正文 · preload"
              values={asStringArray(superagent.preload)}
              suggestions={asStringArray(superagent.skills)}
              placeholder="需已列入技能清单并同步"
              onChange={(next, remove) =>
                onChange(
                  ['superagent', 'preload'],
                  remove ? undefined : next,
                  remove ? null : tomlLiteral(next),
                )
              }
            />
          </div>
        </SectionCard>
      </div>
    )
  }

  if (tab === 'roots') {
    return (
      <div className="stack">
        <SectionCard title="受管 Git 仓库 · [repo]">
          <div className="form-grid">
            {([['url', '仓库地址', 'Git URL 或本地路径'], ['branch', '业务分支', 'main'], ['meta_branch', '项目资料分支', 'banzi/meta'], ['setup_hook', '工作树初始化命令', '可选']] as const).map(([key,label,placeholder]) => (
              <TextField key={key} label={label} value={typeof repo[key] === 'string' ? String(repo[key]) : undefined}
                required={key === 'url'} placeholder={placeholder} monospace
                onChange={(v) => onChange(['repo', key], v, v === undefined ? null : tomlLiteral(v))} />
            ))}
          </div>
          <KeyValueField label="仓库命令 · commands" entries={asRecord(repo.commands) as Record<string,string>}
            help="合并每个分派后执行 check。"
            onSet={(k,v) => onChange(['repo','commands',k], v, tomlLiteral(v))}
            onRemove={(k) => onChange(['repo','commands',k], undefined, null)} />
        </SectionCard>
        <SectionCard
          title="外部目录 · [roots.<目录名>]"
          subtitle="登记源码仓库或资料目录，成员与命令工具通过目录名引用。"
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
            const cmdsObj = asRecord(root.commands)
            const commands: Record<string, string> = {}
            for (const [k, v] of Object.entries(cmdsObj)) {
              if (typeof v === 'string') commands[k] = v
            }
            const key = `root:${name}`
            const isCollapsed = !!collapsed[key]
            return (
              <div key={name} className={`config-item-card ${isCollapsed ? 'collapsed' : ''}`}>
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
                      <TextField
                        label="宿主机目录路径 · path"
                        value={asString(root.path)}
                        required
                        optional={false}
                        monospace
                        placeholder="绝对路径或 ~/，如 ~/src/my-app"
                        onChange={(v) => onChange(['roots', name, 'path'], v ?? '', tomlLiteral(v ?? ''))}
                      />
                      <SelectField
                        label="最高访问权限 · max_access"
                        value={typeof root.max_access === 'string' ? root.max_access : undefined}
                        required
                        options={ACCESS_OPTIONS}
                        onChange={(v) =>
                          onChange(['roots', name, 'max_access'], v ?? 'read', tomlLiteral(v ?? 'read'))
                        }
                      />
                    </div>
                    <div className="form-grid-3">
                      <SelectField
                        label="直接写入策略 · direct_write"
                        value={typeof root.direct_write === 'string' ? root.direct_write : undefined}
                        unsetLabel="默认（off）"
                        options={DIRECT_WRITE_OPTIONS}
                        onChange={(v) =>
                          onChange(
                            ['roots', name, 'direct_write'],
                            v,
                            v === undefined ? null : tomlLiteral(v),
                          )
                        }
                      />
                      <ToggleField
                        label="直接写前要求工作区干净 · require_clean"
                        checked={typeof root.require_clean === 'boolean' ? root.require_clean : false}
                        explicit={Object.hasOwn(root, 'require_clean')}
                        onChange={(v) => onChange(['roots', name, 'require_clean'], v, tomlLiteral(v))}
                        onReset={() => onChange(['roots', name, 'require_clean'], undefined, null)}
                      />
                    </div>
                    <KeyValueField
                      label="登记命令 · commands"
                      entries={commands}
                      keyPlaceholder="命令键（如 check、test）"
                      valuePlaceholder="Shell 命令（如 cargo test）"
                      help="直接写入成员在此外部目录执行登记的命令。"
                      onSet={(k, v) => onChange(['roots', name, 'commands', k], v, tomlLiteral(v))}
                      onRemove={(k) => onChange(['roots', name, 'commands', k], undefined, null)}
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

  if (tab === 'members') {
    return (
      <div className="stack">
        <SectionCard
          title="项目组成员 · [[members]]"
          subtitle="将全局 Agent 定义绑定到本项目的目录、写入模式、命令工具与并发上限。"
          badge={<span className="badge muted mono">{members.length} 名成员</span>}
          actions={
            <Button
              variant="primary"
              onClick={() => {
                const init: Record<string, unknown> = {
                  id: '',
                  agent: globalAgents[0] ?? '',
                  mode: 'worktree',
                }
                onChange(['members', members.length], init, tomlLiteral(init))
                setCollapsed((prev) => ({ ...prev, [`member:${members.length}`]: false }))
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
            const cacheEnvObj = asRecord(member.cache_env)
            const cacheEnv: Record<string, string> = {}
            for (const [k, v] of Object.entries(cacheEnvObj)) {
              if (typeof v === 'string') cacheEnv[k] = v
            }
            const key = `member:${idx}`
            const isCollapsed = !!collapsed[key]
            const hasAdvanced =
              asStringArray(member.skills).length > 0 ||
              asStringArray(member.preload).length > 0 ||
              Object.keys(cacheEnv).length > 0 ||
              asStringArray(member.auto_approve).length > 0 ||
              asStringArray(member.auto_approve_commands).length > 0

            return (
              <div key={idx} className={`config-item-card ${isCollapsed ? 'collapsed' : ''}`}>
                <div className="row spread config-item-head">
                  <button
                    type="button"
                    className="config-item-summary"
                    aria-expanded={!isCollapsed}
                    onClick={() => toggleCollapse(key)}
                  >
                    {isCollapsed ? <ChevronRight size={16} /> : <ChevronDown size={16} />}
                    <strong className="mono">{id || `成员 #${idx + 1}`}</strong>
                    {typeof member.agent === 'string' && member.agent && (
                      <span className="badge brand mono">{member.agent}</span>
                    )}
                    {role && <span className="badge warning mono">{role}</span>}
                    {typeof member.mode === 'string' && member.mode && (
                      <span className="badge muted mono">{member.mode}</span>
                    )}
                    {typeof member.workdir === 'string' && member.workdir && (
                      <code className="muted small">{member.workdir}</code>
                    )}
                  </button>
                  <IconButton
                    label={`删除成员 ${id || idx + 1}`}
                    variant="danger"
                    onClick={() => onChange(['members', idx], undefined, null)}
                  >
                    <Trash2 size={15} />
                  </IconButton>
                </div>
                {!isCollapsed && (
                  <div className="stack config-item-body">
                    <div className="form-grid-3">
                      <TextField
                        label="成员 ID · id"
                        value={id}
                        required
                        optional={false}
                        monospace
                        placeholder="项目组内唯一，如 server-dev"
                        onChange={(v) => onChange(['members', idx, 'id'], v ?? '', tomlLiteral(v ?? ''))}
                      />
                      {globalAgents.length > 0 ? (
                        <SelectField
                          label="Agent 定义 · agent"
                          value={asString(member.agent) || undefined}
                          required
                          options={globalAgents.map((n) => ({ value: n, label: n }))}
                          onChange={(v) =>
                            onChange(['members', idx, 'agent'], v ?? '', tomlLiteral(v ?? ''))
                          }
                        />
                      ) : (
                        <TextField
                          label="Agent 定义 · agent"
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
                        label="特殊岗位 · role"
                        value={role}
                        unsetLabel="普通成员"
                        options={MEMBER_ROLE_OPTIONS}
                        onChange={(v) =>
                          onChange(['members', idx, 'role'], v, v === undefined ? null : tomlLiteral(v))
                        }
                      />
                    </div>
                    <TextareaField
                      label="职责说明 · description"
                      value={typeof member.description === 'string' ? member.description : undefined}
                      rows={2}
                      placeholder="省略则继承所引用 Agent 定义的职责说明"
                      onChange={(v) =>
                        onChange(
                          ['members', idx, 'description'],
                          v,
                          v === undefined ? null : tomlLiteral(v),
                        )
                      }
                    />
                    {!isCurator && (
                      <>
                        <div className="form-grid-3">
                          <SelectField
                            label="写入模式 · mode"
                            value={typeof member.mode === 'string' ? member.mode : undefined}
                            unsetLabel="未设置"
                            options={WRITE_MODE_OPTIONS}
                            onChange={(v) => {
                              if (v === 'worktree') {
                                if (member.workdir !== undefined) onChange(['members', idx, 'workdir'], undefined, null)
                                if (member.workdirs !== undefined) onChange(['members', idx, 'workdirs'], undefined, null)
                              }
                              onChange(['members', idx, 'mode'], v, v === undefined ? null : tomlLiteral(v))
                            }}
                          />
                          {member.mode !== 'worktree' && <SelectField
                            label="固定工作目录 · workdir"
                            value={typeof member.workdir === 'string' ? member.workdir : undefined}
                            unsetLabel="未设置（使用 workdirs 或不绑定）"
                            options={rootNames.map((n) => ({ value: n, label: n }))}
                            onChange={(v) =>
                              onChange(
                                ['members', idx, 'workdir'],
                                v,
                                v === undefined ? null : tomlLiteral(v),
                              )
                            }
                          />}
                          <NumberField
                            label="并发实例上限 · max_instances"
                            value={typeof member.max_instances === 'number' ? member.max_instances : undefined}
                            min={1}
                            placeholder="默认 1"
                            onChange={(v, raw) => onChange(['members', idx, 'max_instances'], v, raw)}
                          />
                        </div>
                        <div className="form-grid">
                          {member.mode !== 'worktree' && <StringListField
                            label="候选工作目录 · workdirs"
                            values={asStringArray(member.workdirs)}
                            suggestions={rootNames}
                            help="通用成员可填多个候选 root（与 workdir 互斥），分派时指定。"
                            onChange={(next, remove) =>
                              onChange(
                                ['members', idx, 'workdirs'],
                                remove ? undefined : next,
                                remove ? null : tomlLiteral(next),
                              )
                            }
                          />}
                          <StringListField
                            label="追加只读路径 · read"
                            values={asStringArray(member.read)}
                            suggestions={rootNames}
                            onChange={(next, remove) =>
                              onChange(
                                ['members', idx, 'read'],
                                remove ? undefined : next,
                                remove ? null : tomlLiteral(next),
                              )
                            }
                          />
                        </div>
                        <div className="form-grid">
                          <StringListField
                            label="可用命令工具 · tools"
                            values={asStringArray(member.tools)}
                            suggestions={toolNames}
                            help="read 模式成员不可配置命令工具。"
                            onChange={(next, remove) =>
                              onChange(
                                ['members', idx, 'tools'],
                                remove ? undefined : next,
                                remove ? null : tomlLiteral(next),
                              )
                            }
                          />
                          <StringListField
                            label="可承接能力 · capabilities"
                            values={asStringArray(member.capabilities)}
                            suggestions={capabilityIds}
                            onChange={(next, remove) =>
                              onChange(
                                ['members', idx, 'capabilities'],
                                remove ? undefined : next,
                                remove ? null : tomlLiteral(next),
                              )
                            }
                          />
                        </div>
                      </>
                    )}
                    <details className="detail" open={hasAdvanced}>
                      <summary>技能、缓存环境变量与额外自动放行规则</summary>
                      <div className="stack">
                        <div className="form-grid">
                          <StringListField
                            label="追加项目技能 · skills"
                            values={asStringArray(member.skills)}
                            onChange={(next, remove) =>
                              onChange(
                                ['members', idx, 'skills'],
                                remove ? undefined : next,
                                remove ? null : tomlLiteral(next),
                              )
                            }
                          />
                          <StringListField
                            label="预加载技能正文 · preload"
                            values={asStringArray(member.preload)}
                            suggestions={asStringArray(member.skills)}
                            onChange={(next, remove) =>
                              onChange(
                                ['members', idx, 'preload'],
                                remove ? undefined : next,
                                remove ? null : tomlLiteral(next),
                              )
                            }
                          />
                        </div>
                        <KeyValueField
                          label="实例环境变量 · cache_env"
                          entries={cacheEnv}
                          keyPlaceholder="变量名（如 CARGO_TARGET_DIR）"
                          valuePlaceholder="支持 {cache} 占位（如 {cache}/target）"
                          onSet={(k, v) => onChange(['members', idx, 'cache_env', k], v, tomlLiteral(v))}
                          onRemove={(k) => onChange(['members', idx, 'cache_env', k], undefined, null)}
                        />
                        <div className="form-grid">
                          <StringListField
                            label="额外放行类别 · auto_approve"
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
                            label="额外放行命令前缀 · auto_approve_commands"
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
          title="命令工具 · [[tools]]"
          subtitle="由系统在成员工作目录直接执行已登记的 root 命令，不经过模型解析。"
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
            const key = `tool:${idx}`
            const isCollapsed = !!collapsed[key]
            return (
              <div key={idx} className={`config-item-card ${isCollapsed ? 'collapsed' : ''}`}>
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
                        label="工具名 · name"
                        value={name}
                        required
                        optional={false}
                        monospace
                        placeholder="如 run_tests"
                        onChange={(v) => onChange(['tools', idx, 'name'], v ?? '', tomlLiteral(v ?? ''))}
                      />
                      <TextField
                        label="引用命令键 · command"
                        value={asString(tool.command)}
                        required
                        optional={false}
                        monospace
                        suggestions={commandKeys}
                        placeholder="roots.*.commands 中的键名"
                        onChange={(v) =>
                          onChange(['tools', idx, 'command'], v ?? '', tomlLiteral(v ?? ''))
                        }
                      />
                      <TextField
                        label="参数模板 · args_template"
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
                      label="用途说明 · description"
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
                        label="返回输出尾行数 · tail_lines"
                        value={typeof tool.tail_lines === 'number' ? tool.tail_lines : undefined}
                        min={1}
                        placeholder="默认 200"
                        onChange={(v, raw) => onChange(['tools', idx, 'tail_lines'], v, raw)}
                      />
                      <NumberField
                        label="每任务调用上限 · max_calls_per_task"
                        value={
                          typeof tool.max_calls_per_task === 'number' ? tool.max_calls_per_task : undefined
                        }
                        min={1}
                        placeholder="默认 20"
                        onChange={(v, raw) => onChange(['tools', idx, 'max_calls_per_task'], v, raw)}
                      />
                      <NumberField
                        label="超时（分钟）· timeout_minutes"
                        value={typeof tool.timeout_minutes === 'number' ? tool.timeout_minutes : undefined}
                        min={1}
                        placeholder="默认不限时"
                        onChange={(v, raw) => onChange(['tools', idx, 'timeout_minutes'], v, raw)}
                      />
                    </div>
                    <JsonField
                      label="参数 Schema（JSON）· input_schema"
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

        <SectionCard
          title="能力请求 · [[capabilities]]"
          subtitle="定义成员可发起的跨成员能力请求（通过 request_delegate 选择能力），由驱动方分派给具备该能力的成员。"
          badge={<span className="badge muted mono">{capabilities.length} 项能力</span>}
          actions={
            <Button
              variant="primary"
              onClick={() => {
                const emptySchema = { type: 'object', properties: {} }
                const init = {
                  id: '',
                  description: '',
                  requesters: [],
                  input_schema: emptySchema,
                  result_schema: emptySchema,
                }
                onChange(['capabilities', capabilities.length], init, tomlLiteral(init))
                setCollapsed((prev) => ({ ...prev, [`cap:${capabilities.length}`]: false }))
              }}
            >
              <Plus size={15} /> 添加能力
            </Button>
          }
        >
          {!capabilities.length && <Blank>暂未配置能力请求。</Blank>}
          {capabilities.map((rawCap, idx) => {
            const cap = asRecord(rawCap)
            const id = asString(cap.id)
            const key = `cap:${idx}`
            const isCollapsed = !!collapsed[key]
            return (
              <div key={idx} className={`config-item-card ${isCollapsed ? 'collapsed' : ''}`}>
                <div className="row spread config-item-head">
                  <button
                    type="button"
                    className="config-item-summary"
                    aria-expanded={!isCollapsed}
                    onClick={() => toggleCollapse(key)}
                  >
                    {isCollapsed ? <ChevronRight size={16} /> : <ChevronDown size={16} />}
                    <strong className="mono">{id || `能力 #${idx + 1}`}</strong>
                    {id && <span className="badge brand mono">request_{id}</span>}
                  </button>
                  <IconButton
                    label={`删除能力 ${id || idx + 1}`}
                    variant="danger"
                    onClick={() => onChange(['capabilities', idx], undefined, null)}
                  >
                    <Trash2 size={15} />
                  </IconButton>
                </div>
                {!isCollapsed && (
                  <div className="stack config-item-body">
                    <div className="form-grid-3">
                      <TextField
                        label="能力 ID · id"
                        value={id}
                        required
                        optional={false}
                        monospace
                        placeholder="如 build、inspect（不可为 access）"
                        onChange={(v) => onChange(['capabilities', idx, 'id'], v ?? '', tomlLiteral(v ?? ''))}
                      />
                      <NumberField
                        label="超时（分钟）· timeout_minutes"
                        value={typeof cap.timeout_minutes === 'number' ? cap.timeout_minutes : undefined}
                        min={1}
                        placeholder="省略不设截止时间"
                        onChange={(v, raw) => onChange(['capabilities', idx, 'timeout_minutes'], v, raw)}
                      />
                      <NumberField
                        label="每任务请求上限 · max_calls_per_task"
                        value={
                          typeof cap.max_calls_per_task === 'number' ? cap.max_calls_per_task : undefined
                        }
                        min={1}
                        placeholder="默认 20"
                        onChange={(v, raw) => onChange(['capabilities', idx, 'max_calls_per_task'], v, raw)}
                      />
                    </div>
                    <TextareaField
                      label="用途说明 · description"
                      value={asString(cap.description)}
                      required
                      optional={false}
                      rows={2}
                      onChange={(v) =>
                        onChange(['capabilities', idx, 'description'], v ?? '', tomlLiteral(v ?? ''))
                      }
                    />
                    <div className="form-grid">
                      <StringListField
                        label="允许发起请求的成员 · requesters"
                        values={asStringArray(cap.requesters)}
                        suggestions={memberIds}
                        keepEmpty
                        onChange={(next) =>
                          onChange(['capabilities', idx, 'requesters'], next, tomlLiteral(next))
                        }
                      />
                      <StringListField
                        label="历史匹配字段 · history_match_fields"
                        values={asStringArray(cap.history_match_fields)}
                        placeholder="省略表示比对完整参数"
                        onChange={(next, remove) =>
                          onChange(
                            ['capabilities', idx, 'history_match_fields'],
                            remove ? undefined : next,
                            remove ? null : tomlLiteral(next),
                          )
                        }
                      />
                    </div>
                    <div className="form-grid">
                      <JsonField
                        label="请求参数 Schema · input_schema"
                        value={cap.input_schema}
                        required
                        onChange={(parsed, raw) =>
                          onChange(['capabilities', idx, 'input_schema'], parsed, raw)
                        }
                      />
                      <JsonField
                        label="返回结果 Schema · result_schema"
                        value={cap.result_schema}
                        required
                        onChange={(parsed, raw) =>
                          onChange(['capabilities', idx, 'result_schema'], parsed, raw)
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

  // tab === 'templates'
  return (
    <div className="stack">
      <SectionCard
        title="内嵌任务模板 · [[templates]]"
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
            <div key={idx} className={`config-item-card ${isCollapsed ? 'collapsed' : ''}`}>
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
