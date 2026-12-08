import { ChevronDown, ChevronRight, RefreshCw, RotateCcw, Trash2 } from 'lucide-react'
import { useEffect, useId, useState } from 'react'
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
  ADAPTERS_WITH_MODEL_QUERY,
  asRecord,
  asString,
  asStringArray,
  DEFAULT_BREAKERS,
  DEFAULT_LIMITS,
  DEFAULT_POLICIES,
  hasOwnPath,
  isRecord,
  MODE_SUGGESTIONS,
  modelCacheKey,
  PI_BUILTIN_TOOLS,
  POLICY_CATEGORIES,
  THINKING_SUGGESTIONS,
  tomlLiteral,
} from './model'
import type { BatchChangeFn, ChangeFn, ModelCacheEntry, PathPart } from './model'

export type GlobalTab = 'basic' | 'engines' | 'agents' | 'services' | 'limits'

const INJECT_OPTIONS = [
  { value: 'index', label: 'index · 注入索引正文' },
  { value: 'search_only', label: 'search_only · 仅列简介按需检索' },
]

function AgentOptionsEditor({
  agentName,
  adapter,
  options,
  onChange,
}: {
  agentName: string
  adapter?: string
  options: Record<string, unknown>
  onChange: ChangeFn
}) {
  const [newKey, setNewKey] = useState('')
  const [newValue, setNewValue] = useState('')
  const [addError, setAddError] = useState('')
  const prefix: PathPart[] = ['agents', agentName, 'options']

  const isPi = adapter === 'pi'
  const piKeys = new Set(['auth_home', 'auto_compaction', 'auto_retry', 'no_context_files', 'builtin_tools'])
  const extraKeys = Object.keys(options).filter((k) => !isPi || !piKeys.has(k))

  function addCustomOption() {
    const key = newKey.trim()
    if (!key) {
      setAddError('请输入选项键名')
      return
    }
    if (Object.hasOwn(options, key)) {
      setAddError(`选项 ${key} 已存在`)
      return
    }
    try {
      const parsed: unknown = JSON.parse(newValue)
      const raw = tomlLiteral(parsed)
      onChange([...prefix, key], parsed, raw)
      setNewKey('')
      setNewValue('')
      setAddError('')
    } catch (err) {
      setAddError(err instanceof Error ? err.message : '请输入合法的 JSON 值')
    }
  }

  return (
    <div className="stack">
      {isPi && (
        <div className="stack sub-card">
          <h3>Pi 适配器选项</h3>
          <div className="form-grid">
            <TextField
              label="凭据与模型目录 · auth_home"
              value={typeof options.auth_home === 'string' ? options.auth_home : undefined}
              monospace
              placeholder="默认 PI_CODING_AGENT_DIR 或 ~/.pi/agent"
              onChange={(v) => onChange([...prefix, 'auth_home'], v, v === undefined ? null : tomlLiteral(v))}
            />
            <div className="stack">
              <ToggleField
                label="上下文自动压缩 · auto_compaction"
                checked={typeof options.auto_compaction === 'boolean' ? options.auto_compaction : true}
                explicit={Object.hasOwn(options, 'auto_compaction')}
                onChange={(v) => onChange([...prefix, 'auto_compaction'], v, tomlLiteral(v))}
                onReset={() => onChange([...prefix, 'auto_compaction'], undefined, null)}
              />
              <ToggleField
                label="模型请求自动重试 · auto_retry"
                checked={typeof options.auto_retry === 'boolean' ? options.auto_retry : false}
                explicit={Object.hasOwn(options, 'auto_retry')}
                onChange={(v) => onChange([...prefix, 'auto_retry'], v, tomlLiteral(v))}
                onReset={() => onChange([...prefix, 'auto_retry'], undefined, null)}
              />
              <ToggleField
                label="禁用目录上下文文件 · no_context_files"
                checked={typeof options.no_context_files === 'boolean' ? options.no_context_files : false}
                explicit={Object.hasOwn(options, 'no_context_files')}
                onChange={(v) => onChange([...prefix, 'no_context_files'], v, tomlLiteral(v))}
                onReset={() => onChange([...prefix, 'no_context_files'], undefined, null)}
              />
            </div>
          </div>
          <StringListField
            label="启用的内置工具集 · builtin_tools"
            values={asStringArray(options.builtin_tools)}
            suggestions={PI_BUILTIN_TOOLS}
            allowCustom={false}
            help="留空表示使用全部默认内置工具（read、bash、edit、write、grep、find、ls）。"
            onChange={(next, remove) =>
              onChange([...prefix, 'builtin_tools'], remove ? undefined : next, remove ? null : tomlLiteral(next))
            }
          />
        </div>
      )}

      {(!isPi || extraKeys.length > 0) && (
        <div className="stack sub-card">
          <h3>{isPi ? '其他扩展选项 · options' : '适配器专属选项 · options'}</h3>
          {extraKeys.map((key) => (
            <div key={key} className="stack">
              <div className="row spread">
                <code className="kv-key">{key}</code>
                <Button
                  variant="ghost"
                  className="reset-inline"
                  onClick={() => onChange([...prefix, key], undefined, null)}
                >
                  <Trash2 size={13} /> 删除选项
                </Button>
              </div>
              <JsonField
                label={`options.${key}`}
                value={options[key]}
                rows={2}
                required
                onChange={(parsed, raw) => onChange([...prefix, key], parsed, raw)}
              />
            </div>
          ))}
          {!isPi && (
            <div className="stack">
              <div className="kv-add">
                <input
                  className="mono"
                  aria-label="新增选项键名"
                  placeholder="选项键，如 modelProvider"
                  value={newKey}
                  onChange={(e) => {
                    setNewKey(e.target.value)
                    setAddError('')
                  }}
                />
                <input
                  className="mono"
                  aria-label="新增选项 JSON 值"
                  placeholder='JSON 值，如 "gemini" 或 true'
                  value={newValue}
                  onChange={(e) => {
                    setNewValue(e.target.value)
                    setAddError('')
                  }}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter') {
                      e.preventDefault()
                      addCustomOption()
                    }
                  }}
                />
                <Button variant="outline" onClick={addCustomOption}>
                  添加选项
                </Button>
              </div>
              {addError && (
                <small className="field-error" role="alert">
                  {addError}
                </small>
              )}
            </div>
          )}
        </div>
      )}
    </div>
  )
}

const MODEL_UNSET = '__unset__'

function AgentModelField({
  engine,
  authHome,
  value,
  cacheEntry,
  onFetch,
  onChange,
}: {
  engine: Record<string, unknown>
  authHome?: string
  value: string | undefined
  cacheEntry?: ModelCacheEntry
  onFetch: (engine: Record<string, unknown>, authHome?: string, force?: boolean) => void
  onChange: (next: string | undefined) => void
}) {
  const inputId = useId()
  const adapter = asString(engine.adapter)
  const canQuery = ADAPTERS_WITH_MODEL_QUERY.has(adapter) && (adapter !== 'external' || !!asString(engine.command))
  const key = modelCacheKey(engine, authHome)

  useEffect(() => {
    if (canQuery && !cacheEntry) {
      onFetch(engine, authHome, false)
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [canQuery, key])

  const models = cacheEntry?.models ?? []
  const loading = cacheEntry?.status === 'loading'
  const options = [
    { value: MODEL_UNSET, label: '使用引擎默认' },
    ...models.map((m) => ({
      value: m.id,
      label: m.label && m.label !== m.id ? `${m.id} · ${m.label}` : m.id,
    })),
    ...(value && !models.some((m) => m.id === value)
      ? [{ value, label: `${value}（自定义）` }]
      : []),
  ]

  return (
    <div className="field">
      <div className="row spread wrap">
        <label htmlFor={inputId}>
          <span className="field-label">模型 · model</span>
        </label>
        {canQuery && (
          <Button
            variant="ghost"
            className="reset-inline"
            disabled={loading}
            onClick={() => onFetch(engine, authHome, true)}
          >
            <RefreshCw size={13} /> {loading ? '获取中…' : '刷新模型'}
          </Button>
        )}
      </div>
      {models.length > 0 && (
        <Picker
          label="选择模型 · model"
          value={value ?? MODEL_UNSET}
          options={options}
          change={(next) => onChange(next === MODEL_UNSET ? undefined : next)}
        />
      )}
      <input
        id={inputId}
        className="mono"
        value={value ?? ''}
        placeholder={
          models.length > 0
            ? '可直接输入自定义模型 ID，留空用引擎默认'
            : '省略使用引擎默认，Pi 可写 provider/model-id'
        }
        onChange={(e) => onChange(e.target.value === '' ? undefined : e.target.value)}
      />
      {loading && <small className="field-help">正在从适配器获取可用模型…</small>}
      {cacheEntry?.status === 'error' && cacheEntry.error && (
        <small className="field-error" role="alert">
          获取模型失败：{cacheEntry.error}（仍可手动输入）
        </small>
      )}
      {cacheEntry?.status === 'ready' && cacheEntry.supported && models.length === 0 && (
        <small className="field-help">适配器未返回可用模型（可能尚未登录或未配置凭据），可直接手动输入。</small>
      )}
    </div>
  )
}

export function GlobalForm({
  tab,
  data,
  modelCache,
  onFetchModels,
  onChange,
  onBatchChange,
}: {
  tab: GlobalTab
  data: Record<string, unknown>
  modelCache: Record<string, ModelCacheEntry>
  onFetchModels: (engine: Record<string, unknown>, authHome?: string, force?: boolean) => void
  onChange: ChangeFn
  onBatchChange: BatchChangeFn
}) {
  const [collapsed, setCollapsed] = useState<Record<string, boolean>>({})

  const gateway = asRecord(data.gateway)
  const engines = asRecord(data.engines)
  const agents = asRecord(data.agents)
  const superagent = asRecord(data.superagent)
  const mcp = asRecord(data.mcp)
  const skills = asRecord(data.skills)
  const auth = asRecord(data.auth)
  const limits = asRecord(data.limits)
  const policies = asRecord(data.policies)
  const breakers = asRecord(data.breakers)
  const recovery = asRecord(data.recovery)
  const records = asRecord(data.records)
  const notify = asRecord(data.notify)
  const memory = asRecord(data.memory)
  const memoryBlocks = asRecord(memory.blocks)

  const engineNames = Object.keys(engines)
  const agentNames = Object.keys(agents)
  const mcpNames = Object.keys(mcp)
  const blockNames = Object.keys(memoryBlocks)

  const toggleCollapse = (key: string) =>
    setCollapsed((prev) => ({ ...prev, [key]: !prev[key] }))

  if (tab === 'basic') {
    return (
      <div className="stack">
        <SectionCard
          title="网关 · [gateway]"
          subtitle="仅绑定本机回环地址，对外访问经反向代理或 VPN/frp 转发。"
        >
          <div className="form-grid-3">
            <TextField
              label="监听地址 · listen"
              value={typeof gateway.listen === 'string' ? gateway.listen : undefined}
              monospace
              placeholder="默认 127.0.0.1:8765"
              help="修改后需重启 banzi serve。"
              onChange={(v) => onChange(['gateway', 'listen'], v, v === undefined ? null : tomlLiteral(v))}
            />
            <TextField
              label="本机套接字 · socket"
              value={typeof gateway.socket === 'string' ? gateway.socket : undefined}
              monospace
              placeholder="默认 ~/.local/state/banzi/control.sock"
              help="CLI、ACP 和 MCP 使用的 Unix socket。"
              onChange={(v) => onChange(['gateway', 'socket'], v, v === undefined ? null : tomlLiteral(v))}
            />
            <TextField
              label="对外地址 · public_url"
              value={typeof gateway.public_url === 'string' ? gateway.public_url : undefined}
              monospace
              placeholder="例如 wss://banzi.example.com/ws"
              help="生成设备连接链接时使用，支持 ws/wss/http/https。"
              onChange={(v) => onChange(['gateway', 'public_url'], v, v === undefined ? null : tomlLiteral(v))}
            />
          </div>
        </SectionCard>

        <SectionCard
          title="凭据目录与技能库 · [auth] / [skills]"
          subtitle="配置外部引擎凭据来源及本地/skit 技能路径。"
        >
          <div className="form-grid">
            <TextField
              label="Codex 凭据目录 · auth.codex_home"
              value={typeof auth.codex_home === 'string' ? auth.codex_home : undefined}
              monospace
              placeholder="默认 ~/.codex"
              onChange={(v) => onChange(['auth', 'codex_home'], v, v === undefined ? null : tomlLiteral(v))}
            />
            <TextField
              label="Claude 凭据目录 · auth.claude_home"
              value={typeof auth.claude_home === 'string' ? auth.claude_home : undefined}
              monospace
              placeholder="默认 ~/.claude"
              onChange={(v) => onChange(['auth', 'claude_home'], v, v === undefined ? null : tomlLiteral(v))}
            />
          </div>
          <div className="form-grid-3">
            <TextField
              label="本地技能库 · skills.local_library"
              value={typeof skills.local_library === 'string' ? skills.local_library : undefined}
              monospace
              placeholder="默认 ~/.config/banzi/skills"
              onChange={(v) =>
                onChange(['skills', 'local_library'], v, v === undefined ? null : tomlLiteral(v))
              }
            />
            <TextField
              label="skit 可执行文件 · skills.skit"
              value={typeof skills.skit === 'string' ? skills.skit : undefined}
              monospace
              placeholder="默认 skit"
              onChange={(v) => onChange(['skills', 'skit'], v, v === undefined ? null : tomlLiteral(v))}
            />
            <TextField
              label="技能缓存目录 · skills.cache"
              value={typeof skills.cache === 'string' ? skills.cache : undefined}
              monospace
              placeholder="默认 ~/.cache/skit"
              onChange={(v) => onChange(['skills', 'cache'], v, v === undefined ? null : tomlLiteral(v))}
            />
          </div>
        </SectionCard>

        <SectionCard
          title="通知、记录与恢复 · [notify] / [records] / [recovery]"
        >
          <div className="form-grid-3">
            <TextField
              label="通知地址 · notify.ntfy_url"
              value={typeof notify.ntfy_url === 'string' ? notify.ntfy_url : undefined}
              monospace
              placeholder="省略关闭，如 https://ntfy.example.org/banzi"
              onChange={(v) => onChange(['notify', 'ntfy_url'], v, v === undefined ? null : tomlLiteral(v))}
            />
            <NumberField
              label="原始记录保留天数 · raw_retention_days"
              value={typeof records.raw_retention_days === 'number' ? records.raw_retention_days : undefined}
              integer
              min={1}
              placeholder="默认 90"
              onChange={(v, raw) => onChange(['records', 'raw_retention_days'], v, raw)}
            />
            <ToggleField
              label="启动恢复时自动续跑符合条件的任务 · auto_resume"
              checked={typeof recovery.auto_resume === 'boolean' ? recovery.auto_resume : false}
              explicit={Object.hasOwn(recovery, 'auto_resume')}
              help="默认关闭，仅对无未知外部副作用的中断任务生效。"
              onChange={(v) => onChange(['recovery', 'auto_resume'], v, tomlLiteral(v))}
              onReset={() => onChange(['recovery', 'auto_resume'], undefined, null)}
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
          title="引擎配置 · [engines.<名称>]"
          subtitle="登记可用的模型引擎适配器，供 Agent 定义引用。"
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
                        label="适配器 · adapter"
                        value={adapter || undefined}
                        required
                        options={ADAPTER_OPTIONS}
                        onChange={(v) =>
                          onChange(['engines', name, 'adapter'], v ?? '', tomlLiteral(v ?? ''))
                        }
                      />
                      <TextField
                        label="版本约束 · version"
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
                        label="可执行命令 · command"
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
                          label="Fake 脚本文件 · script"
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
                      label="启动参数 · args"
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

  if (tab === 'agents') {
    return (
      <div className="stack">
        <SectionCard
          title="全局默认带队人 · [superagent]"
          subtitle="项目组未单独指定 [superagent].agent 时回退使用此处的 Agent 定义。"
        >
          <SelectField
            label="默认带队人 Agent · superagent.agent"
            value={typeof superagent.agent === 'string' ? superagent.agent : undefined}
            unsetLabel="未设置（由各项目组自行指定）"
            options={agentNames.map((n) => ({ value: n, label: n }))}
            onChange={(v) =>
              onChange(['superagent', 'agent'], v, v === undefined ? null : tomlLiteral(v))
            }
          />
        </SectionCard>

        <SectionCard
          title="Agent 定义 · [agents.<名称>]"
          subtitle="与项目解耦的可复用角色定义。同一定义可供不同项目组成员或带队人引用。"
          badge={<span className="badge muted mono">{agentNames.length} 个定义</span>}
        >
          <AddNamedBar
            placeholder="新 Agent 定义名称（如 lead、coder、reviewer）"
            buttonLabel="添加 Agent"
            existingKeys={agentNames}
            validate={(name) =>
              name === 'superagent' ? 'Agent 定义不能命名为 superagent（带队人由项目组位置决定）' : null
            }
            onAdd={(name) => {
              const init = { engine: engineNames[0] ?? '' }
              onChange(['agents', name], init, tomlLiteral(init))
              setCollapsed((prev) => ({ ...prev, [`agent:${name}`]: false }))
            }}
          />
          {!agentNames.length && <Blank>尚未定义任何 Agent，请先添加一个 Agent 定义。</Blank>}
          {agentNames.map((name) => {
            const agent = asRecord(agents[name])
            const engineName = asString(agent.engine)
            const engineObj = asRecord(engines[engineName])
            const adapter = asString(engineObj.adapter)
            const key = `agent:${name}`
            const isCollapsed = !!collapsed[key]
            const modeSuggestions = MODE_SUGGESTIONS[adapter] ?? []
            const options = asRecord(agent.options)
            const authHome =
              adapter === 'pi'
                ? typeof options.auth_home === 'string'
                  ? options.auth_home
                  : undefined
                : adapter === 'codex-app-server'
                  ? typeof auth.codex_home === 'string'
                    ? auth.codex_home
                    : undefined
                  : undefined
            const cacheEntry = modelCache[modelCacheKey(engineObj, authHome)]
            const selectedModelInfo =
              typeof agent.model === 'string'
                ? cacheEntry?.models.find((m) => m.id === agent.model)
                : undefined
            const thinkingSuggestions =
              selectedModelInfo?.thinking_levels?.length
                ? selectedModelInfo.thinking_levels
                : adapter === 'pi'
                  ? THINKING_SUGGESTIONS.pi
                  : THINKING_SUGGESTIONS.default
            const hasAdvanced =
              asStringArray(agent.allow_tools).length > 0 ||
              asStringArray(agent.deny_tools).length > 0 ||
              Object.keys(options).length > 0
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
                    {engineName && <span className="badge brand mono">{engineName}</span>}
                    {typeof agent.model === 'string' && agent.model && (
                      <span className="badge muted mono">{agent.model}</span>
                    )}
                    {typeof agent.mode === 'string' && agent.mode && (
                      <span className="badge muted mono">{agent.mode}</span>
                    )}
                  </button>
                  <IconButton
                    label={`删除 Agent ${name}`}
                    variant="danger"
                    onClick={() => onChange(['agents', name], undefined, null)}
                  >
                    <Trash2 size={15} />
                  </IconButton>
                </div>
                {!isCollapsed && (
                  <div className="stack config-item-body">
                    <div className="form-grid">
                      {engineNames.length > 0 ? (
                        <SelectField
                          label="引擎 · engine"
                          value={engineName || undefined}
                          required
                          options={engineNames.map((n) => ({
                            value: n,
                            label: asString(asRecord(engines[n]).adapter)
                              ? `${n} · ${asString(asRecord(engines[n]).adapter)}`
                              : n,
                          }))}
                          onChange={(v) =>
                            onChange(['agents', name, 'engine'], v ?? '', tomlLiteral(v ?? ''))
                          }
                        />
                      ) : (
                        <TextField
                          label="引擎 · engine"
                          value={engineName}
                          required
                          optional={false}
                          monospace
                          placeholder="请先在「引擎」页添加引擎"
                          onChange={(v) =>
                            onChange(['agents', name, 'engine'], v ?? '', tomlLiteral(v ?? ''))
                          }
                        />
                      )}
                      <AgentModelField
                        engine={engineObj}
                        authHome={authHome}
                        value={typeof agent.model === 'string' ? agent.model : undefined}
                        cacheEntry={cacheEntry}
                        onFetch={onFetchModels}
                        onChange={(v) =>
                          onChange(['agents', name, 'model'], v, v === undefined ? null : tomlLiteral(v))
                        }
                      />
                      <TextField
                        label="权限模式 · mode"
                        value={typeof agent.mode === 'string' ? agent.mode : undefined}
                        monospace
                        suggestions={modeSuggestions}
                        placeholder="例如 full-access / default / read-only"
                        onChange={(v) =>
                          onChange(['agents', name, 'mode'], v, v === undefined ? null : tomlLiteral(v))
                        }
                      />
                      <TextField
                        label="思考强度 · thinking"
                        value={typeof agent.thinking === 'string' ? agent.thinking : undefined}
                        monospace
                        suggestions={thinkingSuggestions}
                        placeholder="例如 low / medium / high"
                        onChange={(v) =>
                          onChange(['agents', name, 'thinking'], v, v === undefined ? null : tomlLiteral(v))
                        }
                      />
                    </div>
                    <TextareaField
                      label="职责或用途 · description"
                      value={typeof agent.description === 'string' ? agent.description : undefined}
                      rows={2}
                      placeholder="默认职责说明，项目组成员条目可覆盖"
                      onChange={(v) =>
                        onChange(['agents', name, 'description'], v, v === undefined ? null : tomlLiteral(v))
                      }
                    />
                    <div className="form-grid">
                      <TextField
                        label="角色提示词文件 · prompt_file"
                        value={typeof agent.prompt_file === 'string' ? agent.prompt_file : undefined}
                        monospace
                        placeholder="相对配置目录，如 prompts/coder.md"
                        onChange={(v) =>
                          onChange(
                            ['agents', name, 'prompt_file'],
                            v,
                            v === undefined ? null : tomlLiteral(v),
                          )
                        }
                      />
                      <StringListField
                        label="外部 MCP 服务 · mcp"
                        values={asStringArray(agent.mcp)}
                        suggestions={mcpNames}
                        placeholder="选择或输入已登记的 MCP 名称"
                        onChange={(next, remove) =>
                          onChange(
                            ['agents', name, 'mcp'],
                            remove ? undefined : next,
                            remove ? null : tomlLiteral(next),
                          )
                        }
                      />
                    </div>
                    <StringListField
                      label="自带技能 · skills"
                      values={asStringArray(agent.skills)}
                      placeholder="输入技能名，项目组成员可追加"
                      onChange={(next, remove) =>
                        onChange(
                          ['agents', name, 'skills'],
                          remove ? undefined : next,
                          remove ? null : tomlLiteral(next),
                        )
                      }
                    />
                    <details className="detail" open={hasAdvanced}>
                      <summary>高级设置（工具白/黑名单与适配器选项 options）</summary>
                      <div className="stack">
                        <div className="form-grid">
                          <StringListField
                            label="允许的原生工具 · allow_tools"
                            values={asStringArray(agent.allow_tools)}
                            placeholder="引擎原生工具名（Codex/agy 要求留空）"
                            onChange={(next, remove) =>
                              onChange(
                                ['agents', name, 'allow_tools'],
                                remove ? undefined : next,
                                remove ? null : tomlLiteral(next),
                              )
                            }
                          />
                          <StringListField
                            label="禁用的原生工具 · deny_tools"
                            values={asStringArray(agent.deny_tools)}
                            placeholder="例如 bash、shell、write"
                            onChange={(next, remove) =>
                              onChange(
                                ['agents', name, 'deny_tools'],
                                remove ? undefined : next,
                                remove ? null : tomlLiteral(next),
                              )
                            }
                          />
                        </div>
                        <AgentOptionsEditor
                          agentName={name}
                          adapter={adapter}
                          options={options}
                          onChange={onChange}
                        />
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

  if (tab === 'services') {
    return (
      <div className="stack">
        <SectionCard
          title="外部 MCP 服务 · [mcp.<名称>]"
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
                      label="可执行命令 · command"
                      value={asString(server.command)}
                      required
                      optional={false}
                      monospace
                      placeholder="例如 /opt/tools/docs-mcp"
                      onChange={(v) => onChange(['mcp', name, 'command'], v ?? '', tomlLiteral(v ?? ''))}
                    />
                    <StringListField
                      label="启动参数 · args"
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
                      label="环境变量映射 · env"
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
        </SectionCard>

        <SectionCard
          title="记忆设置与自定义资料块 · [memory]"
          subtitle="控制引擎原生记忆隔离，并登记可被多个项目组挂载的自定义 Markdown 资料块。"
        >
          <ToggleField
            label="隔离引擎原生记忆 · memory.isolate_native"
            checked={typeof memory.isolate_native === 'boolean' ? memory.isolate_native : true}
            explicit={Object.hasOwn(memory, 'isolate_native')}
            help="默认开启：独立运行目录禁止引擎读取/生成用户全局原生记忆。"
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
            }}
          />
          {blockNames.map((name) => {
            const block = asRecord(memoryBlocks[name])
            return (
              <div key={name} className="sub-card stack">
                <div className="row spread">
                  <strong className="mono">{name}</strong>
                  <IconButton
                    label={`删除记忆块 ${name}`}
                    variant="danger"
                    onClick={() => onChange(['memory', 'blocks', name], undefined, null)}
                  >
                    <Trash2 size={15} />
                  </IconButton>
                </div>
                <div className="form-grid-3">
                  <TextField
                    label="简介 · description"
                    value={asString(block.description)}
                    optional={false}
                    placeholder="例如 已确认的发布约定"
                    onChange={(v) =>
                      onChange(['memory', 'blocks', name, 'description'], v ?? '', tomlLiteral(v ?? ''))
                    }
                  />
                  <TextField
                    label="目录路径 · path"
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
                  />
                  <SelectField
                    label="注入方式 · inject"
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
                </div>
              </div>
            )
          })}
        </SectionCard>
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

  const updatePolicy = (
    mode: 'worktree' | 'read' | 'direct',
    field: 'allow' | 'ask',
    next: string[],
  ) => {
    const existing = isRecord(policies[mode]) ? policies[mode] : undefined
    const defaults = DEFAULT_POLICIES[mode]
    if (!existing) {
      const otherField = field === 'allow' ? 'ask' : 'allow'
      const obj = { [field]: next, [otherField]: defaults[otherField] }
      onChange(['policies', mode], obj, tomlLiteral(obj))
    } else {
      onChange(['policies', mode, field], next, tomlLiteral(next))
    }
  }

  return (
    <div className="stack">
      <SectionCard
        title="全局限额 · [limits]"
        subtitle="留空将沿用加载器默认值。单次分派只能设置更低的轮次或时间上限。"
      >
        <div className="form-grid">
          <NumberField
            label="实例总数上限 · max_agents_total"
            value={typeof limits.max_agents_total === 'number' ? limits.max_agents_total : undefined}
            min={1}
            placeholder={`默认 ${DEFAULT_LIMITS.max_agents_total}`}
            onChange={(v, raw) => onChange(['limits', 'max_agents_total'], v, raw)}
          />
          <NumberField
            label="空闲回收超时（分钟）· idle_timeout_minutes"
            value={typeof limits.idle_timeout_minutes === 'number' ? limits.idle_timeout_minutes : undefined}
            min={1}
            placeholder={`默认 ${DEFAULT_LIMITS.idle_timeout_minutes}`}
            onChange={(v, raw) => onChange(['limits', 'idle_timeout_minutes'], v, raw)}
          />
          <NumberField
            label="分派轮数上限 · default_assignment_max_turns"
            value={
              typeof limits.default_assignment_max_turns === 'number'
                ? limits.default_assignment_max_turns
                : undefined
            }
            min={1}
            placeholder={`默认 ${DEFAULT_LIMITS.default_assignment_max_turns}`}
            onChange={(v, raw) => onChange(['limits', 'default_assignment_max_turns'], v, raw)}
          />
          <NumberField
            label="分派时长上限（分钟）· default_assignment_max_minutes"
            value={
              typeof limits.default_assignment_max_minutes === 'number'
                ? limits.default_assignment_max_minutes
                : undefined
            }
            min={1}
            placeholder={`默认 ${DEFAULT_LIMITS.default_assignment_max_minutes}`}
            onChange={(v, raw) => onChange(['limits', 'default_assignment_max_minutes'], v, raw)}
          />
          <NumberField
            label="任务唤醒上限 · default_task_max_wakeups"
            value={
              typeof limits.default_task_max_wakeups === 'number'
                ? limits.default_task_max_wakeups
                : undefined
            }
            min={1}
            placeholder={`默认 ${DEFAULT_LIMITS.default_task_max_wakeups}`}
            onChange={(v, raw) => onChange(['limits', 'default_task_max_wakeups'], v, raw)}
          />
          <NumberField
            label="任务分派上限 · default_task_max_assignments"
            value={
              typeof limits.default_task_max_assignments === 'number'
                ? limits.default_task_max_assignments
                : undefined
            }
            min={1}
            placeholder={`默认 ${DEFAULT_LIMITS.default_task_max_assignments}`}
            onChange={(v, raw) => onChange(['limits', 'default_task_max_assignments'], v, raw)}
          />
          <NumberField
            label="失败分派上限 · default_task_max_failed"
            value={
              typeof limits.default_task_max_failed === 'number'
                ? limits.default_task_max_failed
                : undefined
            }
            min={1}
            placeholder={`默认 ${DEFAULT_LIMITS.default_task_max_failed}`}
            onChange={(v, raw) => onChange(['limits', 'default_task_max_failed'], v, raw)}
          />
          <NumberField
            label="任务费用上限（美元）· default_task_max_cost_usd"
            value={
              typeof limits.default_task_max_cost_usd === 'number'
                ? limits.default_task_max_cost_usd
                : undefined
            }
            integer={false}
            min={0}
            placeholder="省略不设上限，如 5.0"
            onChange={(v, raw) => onChange(['limits', 'default_task_max_cost_usd'], v, raw)}
          />
        </div>
      </SectionCard>

      <SectionCard
        title="熔断阈值 · [breakers]"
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
                  <h3>{kind === 'member_crash' ? '成员崩溃熔断 · member_crash' : '工具失败熔断 · tool_failures'}</h3>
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
                    label="触发次数 · count"
                    value={typeof win.count === 'number' ? win.count : undefined}
                    min={1}
                    placeholder={`默认 ${defaults.count}`}
                    onChange={(v, raw) => updateBreaker(kind, 'count', v, raw)}
                  />
                  <NumberField
                    label="窗口时长（分钟）· window_minutes"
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
        title="默认授权策略 · [policies]"
        subtitle="处理引擎提交的权限请求。显式自定义某个模式时会同时写入 allow 与 ask，未修改可点恢复默认。"
      >
        <div className="stack">
          {(['worktree', 'read', 'direct'] as const).map((mode) => {
            const explicit = hasOwnPath(data, ['policies', mode])
            const current = explicit ? asRecord(policies[mode]) : DEFAULT_POLICIES[mode]
            const allow = asStringArray(current.allow)
            const ask = asStringArray(current.ask)
            return (
              <div key={mode} className="sub-card stack">
                <div className="row spread wrap">
                  <div className="row">
                    <h3 className="mono">[policies.{mode}]</h3>
                    <span className={`badge ${explicit ? 'brand' : 'muted'}`}>
                      {explicit ? '已自定义' : '默认值'}
                    </span>
                  </div>
                  {explicit && (
                    <Button
                      variant="ghost"
                      className="reset-inline"
                      onClick={() => onChange(['policies', mode], undefined, null)}
                    >
                      <RotateCcw size={13} /> 恢复默认
                    </Button>
                  )}
                </div>
                <div className="form-grid">
                  <StringListField
                    label="自动放行类别 · allow"
                    values={allow}
                    suggestions={POLICY_CATEGORIES}
                    keepEmpty
                    onChange={(next) => updatePolicy(mode, 'allow', next)}
                  />
                  <StringListField
                    label="需审批类别 · ask"
                    values={ask}
                    suggestions={POLICY_CATEGORIES}
                    keepEmpty
                    onChange={(next) => updatePolicy(mode, 'ask', next)}
                  />
                </div>
              </div>
            )
          })}
        </div>
      </SectionCard>
    </div>
  )
}
