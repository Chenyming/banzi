import { ChevronDown, ChevronRight, RotateCcw, Trash2 } from 'lucide-react'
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
  ADAPTER_OPTIONS,
  asRecord,
  asString,
  asStringArray,
  DEFAULT_BREAKERS,
  DEFAULT_LIMITS,
  hasOwnPath,
  isRecord,
  POLICY_CATEGORIES,
  POLICY_LABELS,
  setPolicyChecked,
  worktreePolicy,
  tomlLiteral,
} from './model'
import type { BatchChangeFn, ChangeFn, PathPart } from './model'

import type { GlobalTab } from './model'

const INJECT_OPTIONS = [
  { value: 'index', label: '注入索引正文' },
  { value: 'search_only', label: '仅列简介按需检索' },
]

export function GlobalForm({
  mounts, configure, library,
  memoryLink,
  tab,
  data,
  onChange,
  onBatchChange,
}: {
  library?: React.ReactNode
  mounts?: Record<string, string[]>
  configure: (team: string) => void
  memoryLink?: React.ReactNode
  tab: GlobalTab
  data: Record<string, unknown>
  onChange: ChangeFn
  onBatchChange: BatchChangeFn
}) {
  const [collapsed, setCollapsed] = useState<Record<string, boolean>>({})

  const gateway = asRecord(data.gateway)
  const engines = asRecord(data.engines)
  const mcp = asRecord(data.mcp)
  const skills = asRecord(data.skills)
  const sources = asRecord(data.skill_sources)
  const sourceNames = Object.keys(sources)
  const auth = asRecord(data.auth)
  const limits = asRecord(data.limits)
  const policies = asRecord(data.policies)
  const breakers = asRecord(data.breakers)
  const records = asRecord(data.records)
  const notify = asRecord(data.notify)
  const memory = asRecord(data.memory)
  const memoryBlocks = asRecord(memory.blocks)

  const engineNames = Object.keys(engines)
  const mcpNames = Object.keys(mcp)
  const blockNames = Object.keys(memoryBlocks)

  const toggleCollapse = (key: string) =>
    setCollapsed((prev) => ({ ...prev, [key]: prev[key] === false }))

  if (tab === 'basic') {
    return (
      <div className="stack">
        <SectionCard
          title="网关"
          subtitle="仅绑定本机回环地址，对外访问经反向代理或 VPN/frp 转发。"
        >
          <div className="form-grid-3">
            <TextField
              label="监听地址"
              value={typeof gateway.listen === 'string' ? gateway.listen : undefined}
              monospace
              placeholder="默认 127.0.0.1:8765"
              help="修改后需重启 banzi serve。"
              onChange={(v) => onChange(['gateway', 'listen'], v, v === undefined ? null : tomlLiteral(v))}
            />
            <TextField
              label="本机套接字"
              value={typeof gateway.socket === 'string' ? gateway.socket : undefined}
              monospace
              placeholder="默认 ~/.local/state/banzi/control.sock"
              help="CLI、ACP 和 MCP 使用的 Unix socket，修改后需重启服务。"
              onChange={(v) => onChange(['gateway', 'socket'], v, v === undefined ? null : tomlLiteral(v))}
            />
            <TextField
              label="对外地址"
              value={typeof gateway.public_url === 'string' ? gateway.public_url : undefined}
              monospace
              placeholder="例如 wss://banzi.example.com/ws"
              help="生成设备连接链接时使用，支持 ws/wss/http/https。"
              onChange={(v) => onChange(['gateway', 'public_url'], v, v === undefined ? null : tomlLiteral(v))}
            />
          </div>
        </SectionCard>

        <SectionCard
          title="凭据目录"
          subtitle="配置外部引擎的凭据目录。"
        >
          <div className="form-grid">
            <TextField
              label="Codex 凭据目录"
              value={typeof auth.codex_home === 'string' ? auth.codex_home : undefined}
              monospace
              placeholder="默认 ~/.codex"
              onChange={(v) => onChange(['auth', 'codex_home'], v, v === undefined ? null : tomlLiteral(v))}
            />
            <TextField
              label="Claude 凭据目录"
              value={typeof auth.claude_home === 'string' ? auth.claude_home : undefined}
              monospace
              placeholder="默认 ~/.claude"
              onChange={(v) => onChange(['auth', 'claude_home'], v, v === undefined ? null : tomlLiteral(v))}
            />
          </div>
        </SectionCard>

        <SectionCard
          title="通知与记录"
        >
          <div className="form-grid-3">
            <TextField
              label="通知地址"
              value={typeof notify.ntfy_url === 'string' ? notify.ntfy_url : undefined}
              monospace
              placeholder="省略关闭，如 https://ntfy.example.org/banzi"
              onChange={(v) => onChange(['notify', 'ntfy_url'], v, v === undefined ? null : tomlLiteral(v))}
            />
            <NumberField
              label="原始记录保留天数"
              value={typeof records.raw_retention_days === 'number' ? records.raw_retention_days : undefined}
              integer
              min={1}
              placeholder="默认 90"
              onChange={(v, raw) => onChange(['records', 'raw_retention_days'], v, raw)}
            />
          </div>
        </SectionCard>
      </div>
    )
  }

  if (tab === 'engines') {
    return (
      <div className="stack">
        <SectionCard
          title="引擎配置"
          items={engineNames.map(name => 'engine:' + name)} setCollapsed={setCollapsed}
          subtitle="登记可用的模型引擎适配器，供项目角色选择。"
          badge={<span className="badge muted mono">{engineNames.length} 个引擎</span>}
        >
          <AddNamedBar
            placeholder="新引擎名称（如 pi、codex、demo）"
            buttonLabel="添加引擎"
            existingKeys={engineNames}
            onAdd={(name) => {
              const init = { adapter: 'pi' }
              onChange(['engines', name], init, tomlLiteral(init))
              setCollapsed((prev) => ({ ...prev, [`engine:${name}`]: false }))
            }}
          />
          {!engineNames.length && <Blank>尚未登记任何引擎，请先添加一个引擎。</Blank>}
          {engineNames.map((name) => {
            const engine = asRecord(engines[name])
            const adapter = asString(engine.adapter)
            const key = `engine:${name}`
            const isCollapsed = collapsed[key] ?? true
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
                    {adapter && <span className="badge brand mono">{adapter}</span>}
                    {typeof engine.version === 'string' && engine.version && (
                      <span className="badge muted mono">{engine.version}</span>
                    )}
                  </button>
                  <IconButton
                    label={`删除引擎 ${name}`}
                    variant="danger"
                    onClick={() => onChange(['engines', name], undefined, null)}
                  >
                    <Trash2 size={15} />
                  </IconButton>
                </div>
                {!isCollapsed && (
                  <div className="stack config-item-body">
                    <div className="form-grid">
                      <SelectField
                        label="适配器"
                        value={adapter || undefined}
                        required
                        options={ADAPTER_OPTIONS}
                        onChange={(v) =>
                          onChange(['engines', name, 'adapter'], v ?? '', tomlLiteral(v ?? ''))
                        }
                      />
                      <TextField
                        label="版本约束"
                        value={typeof engine.version === 'string' ? engine.version : undefined}
                        monospace
                        placeholder="可选，如 0.76.0 或 0.156.x"
                        help="自检时逐段比对版本，支持 x 或 * 通配。"
                        onChange={(v) =>
                          onChange(['engines', name, 'version'], v, v === undefined ? null : tomlLiteral(v))
                        }
                      />
                    </div>
                    <div className="form-grid">
                      <TextField
                        label="可执行命令"
                        value={typeof engine.command === 'string' ? engine.command : undefined}
                        monospace
                        required={adapter === 'external'}
                        placeholder={
                          adapter === 'pi'
                            ? '内置 Pi 自动使用当前 banzi，留空即可'
                            : adapter === 'fake'
                              ? 'fake 在进程内运行，留空即可'
                              : adapter === 'codex-app-server'
                                ? '默认 codex'
                                : adapter === 'agy-headless'
                                  ? '默认 agy'
                                  : '外置适配器可执行程序路径或命令名'
                        }
                        onChange={(v) =>
                          onChange(['engines', name, 'command'], v, v === undefined ? null : tomlLiteral(v))
                        }
                      />
                      {(adapter === 'fake' || typeof engine.script === 'string') && (
                        <TextField
                          label="Fake 脚本文件"
                          value={typeof engine.script === 'string' ? engine.script : undefined}
                          monospace
                          placeholder="相对配置目录，如 scripts/member.json"
                          onChange={(v) =>
                            onChange(['engines', name, 'script'], v, v === undefined ? null : tomlLiteral(v))
                          }
                        />
                      )}
                    </div>
                    <StringListField
                      label="启动参数"
                      values={asStringArray(engine.args)}
                      suggestions={adapter === 'pi' ? ['--no-permissions'] : undefined}
                      placeholder="逐个添加命令行参数"
                      help={
                        adapter === 'pi'
                          ? 'Pi 可选 --no-permissions 以关闭逐次工具审批转发。'
                          : '传递给外置适配器或命令行程序的参数列表。'
                      }
                      onChange={(next, remove) =>
                        onChange(
                          ['engines', name, 'args'],
                          remove ? undefined : next,
                          remove ? null : tomlLiteral(next),
                        )
                      }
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

  if (tab === 'skills' || tab === 'mcp' || tab === 'memory') {
    return (
      <div className="stack">
        {tab === 'skills' && library}
        {tab === 'skills' && <SectionCard title="技能源与包限制"
          items={sourceNames.map(name => 'source:' + name)} setCollapsed={setCollapsed} badge={<span className="badge muted">{sourceNames.length} 个来源</span>}>
          <div className="form-grid">
            <NumberField label="单文件最大字节数" min={1} placeholder="默认 4194304"
              value={typeof skills.max_file_bytes === 'number' ? skills.max_file_bytes : undefined}
              onChange={(value, raw) => onChange(['skills', 'max_file_bytes'], value, raw)} />
            <NumberField label="整包最大字节数" min={1} placeholder="默认 16777216"
              value={typeof skills.max_bundle_bytes === 'number' ? skills.max_bundle_bytes : undefined}
              onChange={(value, raw) => onChange(['skills', 'max_bundle_bytes'], value, raw)} />
          </div>
          <AddNamedBar placeholder="技能源名称（如 common）" buttonLabel="添加技能源" existingKeys={sourceNames}
            validate={name => /^[a-z0-9_][a-z0-9_-]*$/.test(name) ? null
              : '名称仅允许小写字母、数字、下划线和短横线，不能以短横线开头。'}
            onAdd={name => {
              const source = { url: '' }
              onChange(['skill_sources', name], source, tomlLiteral(source))
              setCollapsed(prev => ({ ...prev, ['source:' + name]: false }))
            }} />
          {sourceNames.map(name => {
            const source = asRecord(sources[name])
            const key = 'source:' + name
            const isCollapsed = collapsed[key] ?? true
            return <div key={name} className={`config-item-card ${isCollapsed ? 'collapsed' : ''}`}>
              <div className="row spread config-item-head">
                <button className="config-item-summary" type="button" aria-expanded={!isCollapsed} onClick={() => toggleCollapse(key)}>
                  {isCollapsed ? <ChevronRight size={16} /> : <ChevronDown size={16} />}
                  <strong>{name}</strong><small className="ellipsis">{asString(source.url)}</small>
                </button>
                <IconButton label={'删除技能源 ' + name} variant="danger" onClick={() => onChange(['skill_sources', name], undefined, null)}>
                  <Trash2 size={15} />
                </IconButton>
              </div>
              {!isCollapsed && <div className="form-grid-3 config-item-body">
                <TextField label="仓库地址" value={asString(source.url)} required optional={false}
                  onChange={value => onChange(['skill_sources', name, 'url'], value, tomlLiteral(value))} />
                {['branch', 'root'].map(field => <TextField key={field} label={field === 'branch' ? '分支' : '技能包根目录'}
                  value={asString(source[field])} placeholder={field === 'branch' ? '默认 main' : '默认 skills'}
                  onChange={value => onChange(['skill_sources', name, field], value, value ? tomlLiteral(value) : null)} />)}
              </div>}
            </div>
          })}
        </SectionCard>}

        {tab === 'mcp' && <SectionCard
          title="外部 MCP 服务"
          items={mcpNames.map(name => 'mcp:' + name)} setCollapsed={setCollapsed}
          subtitle="环境变量的值填写 daemon 宿主机环境变量名，不要直接写入密钥明文。"
          badge={<span className="badge muted mono">{mcpNames.length} 个服务</span>}
        >
          <AddNamedBar
            placeholder="新 MCP 服务名称（如 docs）"
            buttonLabel="添加 MCP"
            existingKeys={mcpNames}
            onAdd={(name) => {
              const init = { command: '' }
              onChange(['mcp', name], init, tomlLiteral(init))
              setCollapsed((prev) => ({ ...prev, [`mcp:${name}`]: false }))
            }}
          />
          {!mcpNames.length && <Blank>暂未配置外部 MCP 服务。</Blank>}
          {mcpNames.map((name) => {
            const server = asRecord(mcp[name])
            const envObj = asRecord(server.env)
            const envMap: Record<string, string> = {}
            for (const [k, v] of Object.entries(envObj)) {
              if (typeof v === 'string') envMap[k] = v
            }
            const key = `mcp:${name}`
            const isCollapsed = collapsed[key] ?? true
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
                    {typeof server.command === 'string' && server.command && (
                      <code className="muted small">{server.command}</code>
                    )}
                  </button>
                  <IconButton
                    label={`删除 MCP ${name}`}
                    variant="danger"
                    onClick={() => onChange(['mcp', name], undefined, null)}
                  >
                    <Trash2 size={15} />
                  </IconButton>
                </div>
                {!isCollapsed && (
                  <div className="stack config-item-body">
                    <TextField
                      label="可执行命令"
                      value={asString(server.command)}
                      required
                      optional={false}
                      monospace
                      placeholder="例如 /opt/tools/docs-mcp"
                      onChange={(v) => onChange(['mcp', name, 'command'], v ?? '', tomlLiteral(v ?? ''))}
                    />
                    <StringListField
                      label="启动参数"
                      values={asStringArray(server.args)}
                      placeholder="例如 --stdio"
                      onChange={(next, remove) =>
                        onChange(
                          ['mcp', name, 'args'],
                          remove ? undefined : next,
                          remove ? null : tomlLiteral(next),
                        )
                      }
                    />
                    <KeyValueField
                      label="环境变量映射"
                      entries={envMap}
                      keyPlaceholder="子进程变量名（如 API_KEY）"
                      valuePlaceholder="宿主机环境变量名（如 DOCS_API_TOKEN）"
                      onSet={(k, v) => onChange(['mcp', name, 'env', k], v, tomlLiteral(v))}
                      onRemove={(k) => onChange(['mcp', name, 'env', k], undefined, null)}
                    />
                  </div>
                )}
              </div>
            )
          })}
        </SectionCard>}

        {tab === 'memory' && <SectionCard
          title="记忆设置与自定义块"
          actions={memoryLink}
          items={blockNames.map(name => 'block:' + name)} setCollapsed={setCollapsed}
          subtitle="控制引擎原生记忆隔离，并登记可被多个项目组挂载的自定义 Markdown 资料块。"
        >
          <ToggleField
            label="隔离引擎原生记忆"
            checked={typeof memory.isolate_native === 'boolean' ? memory.isolate_native : true}
            explicit={Object.hasOwn(memory, 'isolate_native')}
            help="默认开启。适配器按引擎能力隔离原生记忆，项目记忆单独挂载和审核。"
            onChange={(v) => onChange(['memory', 'isolate_native'], v, tomlLiteral(v))}
            onReset={() => onChange(['memory', 'isolate_native'], undefined, null)}
          />
          <AddNamedBar
            placeholder="新记忆块名称（小写字母/数字/-/_，不可为 global）"
            buttonLabel="添加记忆块"
            existingKeys={blockNames}
            validate={(name) =>
              name === 'global' || !/^[a-z0-9_-]+$/.test(name)
                ? '仅支持小写英文字母、数字、短横线或下划线，且不能叫 global'
                : null
            }
            onAdd={(name) => {
              const init = { description: '' }
              onChange(['memory', 'blocks', name], init, tomlLiteral(init))
              setCollapsed(prev => ({ ...prev, ['block:' + name]: false }))
            }}
          />
          {blockNames.map((name) => {
            const block = asRecord(memoryBlocks[name])
            const key = 'block:' + name
            const isCollapsed = collapsed[key] ?? true
            return (
              <div key={name} className={`config-item-card ${isCollapsed ? 'collapsed' : ''}`}>
                <div className="row spread config-item-head">
                  <button className="config-item-summary" type="button" aria-expanded={!isCollapsed} onClick={() => toggleCollapse(key)}>
                    {isCollapsed ? <ChevronRight size={16} /> : <ChevronDown size={16} />}
                    <strong className="mono">{name}</strong>
                  </button>
                  <IconButton
                    label={`删除记忆块 ${name}`}
                    variant="danger"
                    onClick={() => onChange(['memory', 'blocks', name], undefined, null)}
                  >
                    <Trash2 size={15} />
                  </IconButton>
                </div>
                {!isCollapsed && <div className="form-grid-3 config-item-body">
                  <TextField
                    label="简介"
                    value={asString(block.description)}
                    optional={false}
                    placeholder="例如 已确认的发布约定"
                    onChange={(v) =>
                      onChange(['memory', 'blocks', name, 'description'], v ?? '', tomlLiteral(v ?? ''))
                    }
                  />
                  <SelectField label="存储来源" value={asString(block.source) || undefined} unsetLabel="默认目录"
                    options={[{ value: 'directory', label: '只读目录' }, { value: 'git', label: '独立 Git 分支' }]}
                    onChange={v => {
                      const path = ['memory', 'blocks', name]
                      const remove = v === 'git' ? ['path'] : ['url', 'branch', 'access']
                      onBatchChange([
                        { path: [...path, 'source'], value: v, literal: v ? tomlLiteral(v) : null },
                        ...remove.filter(k => block[k] !== undefined).map(k => ({ path: [...path, k], value: undefined, literal: null })),
                      ])
                    }} />
                  {block.source === 'git' && <>
                    {['url', 'branch'].map((key, i) =>
                      <TextField key={key} label={['仓库地址', '分支'][i]}
                        value={asString(block[key]) || undefined}
                        onChange={v => onChange(['memory', 'blocks', name, key], v, v ? tomlLiteral(v) : null)} />)}
                    <SelectField label="记忆访问" value={asString(block.access) || undefined} unsetLabel="默认只读"
                      options={[{ value: 'read_only', label: '只读' }, { value: 'propose', label: '允许提议' }]}
                      onChange={v => onChange(['memory', 'blocks', name, 'access'], v, v ? tomlLiteral(v) : null)} />
                  </>}
                  <TextField label="权威快照目录" value={asString(block.authority) || undefined} monospace
                    help="仅供手动核对来源。不会自动更新条目。"
                    onChange={v => onChange(['memory', 'blocks', name, 'authority'], v, v ? tomlLiteral(v) : null)} />
                  {block.source !== 'git' && <TextField
                    label="目录路径"
                    value={typeof block.path === 'string' ? block.path : undefined}
                    monospace
                    placeholder={`默认 <数据目录>/memory/blocks/${name}`}
                    onChange={(v) =>
                      onChange(
                        ['memory', 'blocks', name, 'path'],
                        v,
                        v === undefined ? null : tomlLiteral(v),
                      )
                    }
                  />}
                  {mounts && <div className="stack"><small>挂载组 · 在项目组设置里选择各自的记忆管理员</small>
                    <div className="row wrap">{mounts[name]?.map(team => <Button key={team} onClick={() => configure(team)}>{team}</Button>) ?? '未挂载'}</div>
                  </div>}
                  <SelectField
                    label="注入方式"
                    value={typeof block.inject === 'string' ? block.inject : undefined}
                    unsetLabel="默认（仅列简介）"
                    options={INJECT_OPTIONS}
                    onChange={(v) =>
                      onChange(
                        ['memory', 'blocks', name, 'inject'],
                        v,
                        v === undefined ? null : tomlLiteral(v),
                      )
                    }
                  />
                </div>}
              </div>
            )
          })}
        </SectionCard>}
      </div>
    )
  }

  // tab === 'limits'
  const updateBreaker = (
    kind: 'member_crash' | 'tool_failures',
    field: 'count' | 'window_minutes',
    val: number | undefined,
    raw: string | null,
  ) => {
    const existing = isRecord(breakers[kind]) ? breakers[kind] : undefined
    const defaults = DEFAULT_BREAKERS[kind]
    if (val === undefined || raw === null) {
      onChange(['breakers', kind], undefined, null)
      return
    }
    if (!existing) {
      const pair = { ...defaults, [field]: val }
      onChange(['breakers', kind], pair, tomlLiteral(pair))
    } else {
      const otherField = field === 'count' ? 'window_minutes' : 'count'
      if (!Object.hasOwn(existing, otherField)) {
        onBatchChange([
          { path: ['breakers', kind, field], value: val, literal: raw },
          { path: ['breakers', kind, otherField], value: defaults[otherField], literal: String(defaults[otherField]) },
        ])
      } else {
        onChange(['breakers', kind, field], val, raw)
      }
    }
  }

  const customPolicy = isRecord(policies.worktree) ? policies.worktree : undefined
  const policy = worktreePolicy(customPolicy)
  const conflicts = policy.allow.filter(name => policy.ask.includes(name))
  const updatePolicy = (field: 'allow' | 'ask', next: string[]) => {
    if (customPolicy) {
      onChange(['policies', 'worktree', field], next, tomlLiteral(next))
    } else {
      const initial = { ...policy, [field]: next }
      onChange(['policies', 'worktree'], initial, tomlLiteral(initial))
    }
  }

  return (
    <div className="stack">
      <SectionCard
        title="全局限额"
        subtitle="新任务优先使用创建时的设置，其次使用模板值，留空时使用全局默认值。"
      >
        <div className="form-grid">
          <NumberField
            label="空闲回收超时（分钟）"
            value={typeof limits.idle_timeout_minutes === 'number' ? limits.idle_timeout_minutes : undefined}
            min={1}
            placeholder={`默认 ${DEFAULT_LIMITS.idle_timeout_minutes}`}
            onChange={(v, raw) => onChange(['limits', 'idle_timeout_minutes'], v, raw)}
          />
          {(['max_turns', 'max_cards'] as const).map(key => <NumberField key={key}
            label={`${key === 'max_turns' ? '每次分派轮数上限' : '任务卡上限'}`}
            value={typeof limits[key] === 'number' ? limits[key] : undefined}
            min={1} placeholder={`默认 ${DEFAULT_LIMITS[key]}`}
            onChange={(v, raw) => onChange(['limits', key], v, raw)} />)}
          <ToggleField label="按来源建议自动派发"
            checked={typeof limits.hint_dispatch === 'boolean' ? limits.hint_dispatch : DEFAULT_LIMITS.hint_dispatch}
            explicit={Object.hasOwn(limits, 'hint_dispatch')}
            help="开启后，手动驱动的任务也会自动派发有明确有效建议的委派请求。"
            onChange={v => onChange(['limits', 'hint_dispatch'], v, tomlLiteral(v))}
            onReset={() => onChange(['limits', 'hint_dispatch'], undefined, null)} />
        </div>
      </SectionCard>

      <SectionCard
        title="熔断阈值"
        subtitle="时间窗口内连续崩溃或命令工具失败达到阈值后自动暂停并提醒。"
      >
        <div className="form-grid">
          {(['member_crash', 'tool_failures'] as const).map((kind) => {
            const win = asRecord(breakers[kind])
            const defaults = DEFAULT_BREAKERS[kind]
            const explicit = hasOwnPath(data, ['breakers', kind])
            return (
              <div key={kind} className="sub-card stack">
                <div className="row spread">
                  <h3>{kind === 'member_crash' ? '成员崩溃熔断' : '工具失败熔断'}</h3>
                  {explicit && (
                    <Button
                      variant="ghost"
                      className="reset-inline"
                      onClick={() => onChange(['breakers', kind], undefined, null)}
                    >
                      <RotateCcw size={13} /> 恢复默认
                    </Button>
                  )}
                </div>
                <div className="form-grid">
                  <NumberField
                    label="触发次数"
                    value={typeof win.count === 'number' ? win.count : undefined}
                    min={1}
                    placeholder={`默认 ${defaults.count}`}
                    onChange={(v, raw) => updateBreaker(kind, 'count', v, raw)}
                  />
                  <NumberField
                    label="窗口时长（分钟）"
                    value={typeof win.window_minutes === 'number' ? win.window_minutes : undefined}
                    min={1}
                    placeholder={`默认 ${defaults.window_minutes}`}
                    onChange={(v, raw) => updateBreaker(kind, 'window_minutes', v, raw)}
                  />
                </div>
              </div>
            )
          })}
        </div>
      </SectionCard>

      <SectionCard
        title="工作树授权策略"
        subtitle="仅处理引擎上报的请求。未获自动放行的操作由你审批，成员单独配置的放行规则仍生效。"
        actions={customPolicy && (
          <Button
            variant="ghost"
            className="reset-inline"
            onClick={() => onChange(['policies', 'worktree'], undefined, null)}
          >
            <RotateCcw size={13} /> 恢复默认
          </Button>
        )}
      >
        {conflicts.length > 0 && <p className="notice warning" role="status">
          {conflicts.join('、')} 同时选入两组，自动放行优先。如需审批，请取消相应的自动放行。
        </p>}
        {(['allow', 'ask'] as const).map(field => {
          const values = policy[field]
          const categories = [...new Set([...POLICY_CATEGORIES, ...values])]
          return <fieldset className="policy-list" key={field}>
            <legend>{field === 'allow' ? '自动放行类别' : '需审批类别'}</legend>
            {field === 'ask' && <p className="small muted">勾选用于明确标记审批意图。取消勾选不会自动放行。</p>}
            {categories.map(category => <label key={category} className="check-line">
              <input type="checkbox" value={category} checked={values.includes(category)}
                onChange={event => updatePolicy(field, setPolicyChecked(values, category, event.target.checked))} />
              <span>{Object.hasOwn(POLICY_LABELS, category) ? POLICY_LABELS[category as keyof typeof POLICY_LABELS] : '其他已配置类别'}</span>
              <code className="muted small">{category}</code>
            </label>)}
          </fieldset>
        })}
      </SectionCard>
    </div>
  )
}
