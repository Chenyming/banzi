// 从 Rust 配置 schema 生成逐级下拉框。开放键（如引擎名称）由用户命名。
export const titles = {
  gateway: '网关',
  engines: '引擎',
  mcp: 'MCP 服务',
  agents: 'Agent 定义',
  superagent: '带队人',
  skills: '技能',
  auth: '凭据目录',
  limits: '限额',
  policies: '授权策略',
  breakers: '熔断',
  recovery: '恢复',
  records: '记录',
  notify: '通知',
  memory: '记忆',
  roots: '项目路径',
  workspace: '工作区',
  members: '成员',
  tools: '工具',
  capabilities: '能力',
  templates: '任务模板',
  name: '名称',
  id: '标识',
  aliases: '别名',
  rules_file: '规则文件',
  agent: 'Agent',
  engine: '引擎',
  adapter: '适配器',
  description: '职责或用途',
  model: '模型',
  thinking: '思考强度',
  mode: '模式',
  prompt_file: '角色提示词文件',
  options: '适配器选项',
  allow_tools: '允许的工具',
  deny_tools: '禁用的工具',
  blocks: '记忆块',
  source: '来源',
  listen: '监听地址',
  socket: '本机套接字',
  public_url: '对外地址',
  path: '路径',
  max_access: '最高权限',
  commands: '登记命令',
  workdir: '工作目录',
  workdirs: '候选工作目录',
  plan_approval: '计划审批',
  title: '标题',
  prompt: '提示词',
  driver: '驱动方',
  reference_flow: '参考流程',
  args: '参数',
  command: '命令',
  version: '版本',
  script: '脚本',
  role: '岗位',
  brief: '分派说明',
  request: '能力请求',
  direct_write: '直接写入',
  max_workers: '并发成员上限',
  timeout_minutes: '超时分钟数',
  input_schema: '输入 Schema',
  result_schema: '结果 Schema',
  preload: '预加载技能',
  after: '依赖步骤',
  allow: '允许类别',
  ask: '需审批类别',
  args_template: '参数模板',
  auto_approve: '额外放行类别',
  auto_approve_commands: '放行命令前缀',
  auto_resume: '自动恢复',
  cache: '技能缓存目录',
  cache_disk_limit_gb: '缓存上限（GB）',
  cache_env: '实例环境变量',
  capability: '请求能力',
  claude_home: 'Claude 凭据目录',
  codex_home: 'Codex 凭据目录',
  continue_of: '续接步骤',
  count: '触发次数',
  default_assignment_max_minutes: '分派时长上限（分钟）',
  default_assignment_max_turns: '分派轮数上限',
  default_task_max_assignments: '任务分派上限',
  default_task_max_cost_usd: '任务费用上限（美元）',
  default_task_max_failed: '失败分派上限',
  default_task_max_wakeups: '任务唤醒上限',
  direct: '直接写入策略',
  env: '环境变量映射',
  extra_rules: '追加规则',
  history_match_fields: '历史匹配字段',
  idle_timeout_minutes: '空闲超时（分钟）',
  inject: '记忆注入方式',
  isolate_native: '隔离原生记忆',
  local_library: '本地技能库',
  max_agents_total: '实例总数上限',
  max_calls_per_task: '每任务调用上限',
  max_concurrent_tasks: '并发任务上限',
  max_instances: '成员实例上限',
  member: '成员',
  member_crash: '成员崩溃熔断',
  ntfy_url: '通知地址',
  raw_retention_days: '原始记录保留天数',
  read: '只读',
  requester: '请求方',
  requesters: '允许的请求方',
  require_clean: '要求工作区干净',
  setup_hook: '工作树初始化命令',
  skit: 'skit 可执行文件',
  tail_lines: '保留输出行数',
  tool_failures: '工具失败熔断',
  window_minutes: '窗口时长（分钟）',
  worktree: '工作树策略',
}
export const label = (key) => (Object.hasOwn(titles, key) ? titles[key] + ' · ' + key : key)
export function element(tag, text) {
  const node = document.createElement(tag)
  if (text !== undefined) node.textContent = text
  return node
}
function labeled(name, input) {
  const el = element('label', name)
  input.setAttribute('aria-label', name)
  el.append(input)
  return el
}
function button(title, action) {
  const node = element('button', title)
  node.type = 'button'
  node.className = 'button button-outline'
  node.onclick = action
  return node
}
function option(select, value, text) {
  select.add(new Option(text, value))
}
function schemaOf(raw, root) {
  if (!raw || raw === true) return {}
  if (raw.$ref) return { ...schemaOf(root.$defs?.[raw.$ref.split('/').pop()], root), ...raw }
  const variant = raw.anyOf?.find((s) => s.type !== 'null')
  return variant ? { ...schemaOf(variant, root), ...raw } : raw
}
export function literal(value) {
  if (value === null || value === undefined) throw Error('TOML 值不能为空，可移除字段以使用默认值')
  if (Array.isArray(value)) return '[' + value.map(literal).join(', ') + ']'
  if (typeof value === 'object')
    return (
      '{' +
      Object.entries(value)
        .map(([k, v]) => JSON.stringify(k) + ' = ' + literal(v))
        .join(', ') +
      '}'
    )
  return JSON.stringify(value)
}
const owns = (obj, k) => obj != null && Object.hasOwn(obj, k)
function objectKeys(obj) {
  return obj && typeof obj === 'object' ? Object.keys(obj) : []
}
function pretty(v) {
  return Array.isArray(v) || (v !== null && typeof v === 'object')
    ? JSON.stringify(v, null, 2)
    : String(v ?? '')
}
function kind(schema) {
  return (
    (Array.isArray(schema.type) ? schema.type.find((t) => t !== 'null') : schema.type) ||
    (schema.properties ? 'object' : '')
  )
}
function choices(schema) {
  return (schema.enum ?? schema.oneOf?.map((s) => s.const ?? s.enum?.[0]) ?? []).filter(
    (v) => typeof v === 'string',
  )
}
function suggestions(path, global, team, data) {
  const field = path.filter((k) => typeof k === 'string').at(-1)
  const ids = (rows, key) => (Array.isArray(rows) ? rows.map((row) => row?.[key]).filter(Boolean) : [])
  const refs = {
    members: ids(team.members, 'id'),
    tools: ids(team.tools, 'name'),
    capabilities: ids(team.capabilities, 'id'),
    engine: objectKeys(global.engines),
    agent: objectKeys(global.agents),
    workdir: objectKeys(team.roots),
    workdirs: objectKeys(team.roots),
    read: objectKeys(team.roots),
    requester: ids(team.members, 'id'),
    member: ids(team.members, 'id'),
    requesters: ids(team.members, 'id'),
    capability: ids(team.capabilities, 'id'),
    driver: ['me', 'collab', 'superagent'],
    inject: ['index', 'search_only'],
    mcp: objectKeys(global.mcp),
  }
  if (path[0] === 'agents' && ['mode', 'thinking'].includes(field)) {
    const adapter = global.engines?.[data.agents?.[path[1]]?.engine]?.adapter
    if (field === 'mode')
      return (
        {
          pi: ['full-access', 'default', 'strict', 'read-only'],
          'agy-headless': ['full-access', 'accept-edits', 'auto', 'plan'],
          'codex-app-server': ['full-access', 'workspace-write', 'read-only'],
        }[adapter] ?? []
      )
    return adapter === 'pi'
      ? ['off', 'minimal', 'low', 'medium', 'high', 'xhigh']
      : ['low', 'medium', 'high', 'xhigh', 'max']
  }
  return refs[field] ?? []
}

// 文本输入即时写入内存草稿。只有标识、枚举及取值确定的字段使用固定选择。
export function showFields(container, { schema: root, data, path, choose, change, global, team }) {
  container.replaceChildren()
  const selectors = element('div')
  selectors.className = 'selectors'
  container.append(selectors)
  let schema = schemaOf(root, root),
    current = data,
    prefix = []
  for (let depth = 0; ; depth++) {
    const type = kind(schema),
      map = schema.additionalProperties
    const piOptions =
      prefix.length === 3 &&
      prefix[0] === 'agents' &&
      prefix[2] === 'options' &&
      global.engines?.[data.agents?.[prefix[1]]?.engine]?.adapter === 'pi'
    const defs = piOptions
      ? {
          auth_home: { type: 'string' },
          auto_compaction: { type: 'boolean', default: true },
          auto_retry: { type: 'boolean', default: false },
          no_context_files: { type: 'boolean', default: false },
          builtin_tools: {
            type: 'array',
            items: { type: 'string', enum: ['read', 'bash', 'edit', 'write', 'grep', 'find', 'ls'] },
          },
        }
      : schema.properties
    const list = type === 'array',
      object = type === 'object' && (defs || map)
    if (!list && !object) break
    const keys = list
      ? (Array.isArray(current) ? current : []).map((_, i) => i)
      : [...new Set([...Object.keys(defs ?? {}), ...objectKeys(current)])]
    const select = element('select')
    option(select, '', list ? '选择条目…' : defs ? '选择配置项…' : '选择名称…')
    for (const key of keys) {
      const existing = owns(current, key)
      const item = current?.[key]
      const text = list
        ? '第 ' + (key + 1) + ' 项' + (item?.id || item?.name ? ' · ' + (item.id || item.name) : '')
        : defs
          ? label(key)
          : key
      option(
        select,
        String(key),
        text +
          (schema.required?.includes(key) ? '（必填）' : '') +
          (existing && !list && defs ? '  •' : ''),
      )
    }
    const here = [...prefix]
    select.value = path.length > depth ? String(path[depth]) : ''
    select.onchange = () =>
      choose(select.value === '' ? here : [...here, list ? Number(select.value) : select.value])
    selectors.append(labeled(depth === 0 ? '配置项' : label(String(prefix.at(-1))) + ' / 子项', select))
    if (path.length <= depth || !keys.includes(path[depth])) {
      const panel = element('div')
      panel.className = 'control'
      container.append(panel)
      if (list) {
        panel.append(
          button('＋ 添加条目', () => {
            const index = current?.length ?? 0,
              sub = schemaOf(schema.items, root),
              t = kind(sub)
            const value =
              t === 'object'
                ? {}
                : t === 'array'
                  ? []
                  : t === 'integer' || t === 'number'
                    ? 0
                    : t === 'boolean'
                      ? false
                      : ''
            change([...here, index], value, literal(value))
            choose([...here, index])
          }),
        )
      } else if (map && !defs) {
        const box = element('div')
        box.className = 'inline row wrap'
        const input = element('input')
        input.placeholder = '新条目的名称'
        input.setAttribute('aria-label', '新条目的名称')
        box.append(
          input,
          button('＋ 添加名称', () => {
            const k = input.value.trim()
            if (!k || owns(current, k)) {
              input.setCustomValidity('请输入尚未使用的名称')
              input.reportValidity()
              return
            }
            const t = kind(schemaOf(map, root)),
              value = t === 'object' ? {} : t === 'array' ? [] : ''
            change([...here, k], value, literal(value))
            choose([...here, k])
          }),
        )
        input.oninput = () => input.setCustomValidity('')
        panel.append(box)
      } else {
        const hint = element('p', '选择要编辑的配置项。已有值以圆点标出。')
        hint.className = 'field-help'
        panel.append(hint)
      }
      addRemove(panel, here, current)
      return
    }
    const key = path[depth]
    prefix.push(key)
    const child = list ? schema.items : owns(defs, key) ? defs[key] : map
    current = owns(current, key) ? current[key] : undefined
    schema = schemaOf(child, root)
  }
  const panel = element('div')
  panel.className = 'control'
  container.append(panel)
  const here = [...prefix],
    type = kind(schema),
    enums = choices(schema),
    key = here.at(-1)
  const preferred = suggestions(here, global, team, data)
  const name = typeof key === 'number' ? '条目值' : label(key ?? '值')
  let input
  if (type === 'boolean' || enums.length || ['driver', 'inject'].includes(key)) {
    input = element('select')
    option(input, '', schema.default !== undefined ? '使用默认值' : '未设置')
    for (const v of type === 'boolean' ? ['true', 'false'] : enums.length ? enums : preferred)
      option(input, v, v)
    input.value = current === undefined ? '' : String(current)
    input.onchange = () => {
      if (input.value === '') change(here, undefined, null)
      else {
        const v = type === 'boolean' ? input.value === 'true' : input.value
        change(here, v, literal(v))
      }
    }
  } else {
    const free = !type,
      numeric = type === 'number' || type === 'integer'
    const multiline =
      free || ['description', 'prompt', 'extra_rules', 'brief', 'args_template'].includes(key)
    input = element(multiline ? 'textarea' : 'input')
    input.value = free && current !== undefined ? JSON.stringify(current, null, 2) : pretty(current)
    input.placeholder =
      schema.default !== undefined
        ? '默认 ' + pretty(schema.default)
        : free
          ? 'JSON 值，如 true、"名称" 或 {"key": 1}'
          : '输入值'
    if (preferred.length && !multiline) {
      const dl = element('datalist')
      dl.id = 'field-options'
      for (const v of preferred) dl.append(new Option(v, v))
      input.setAttribute('list', dl.id)
      panel.append(dl)
    }
    input.oninput = () => {
      try {
        let raw, v
        if (free) {
          v = JSON.parse(input.value)
          raw = literal(v)
        } else if (numeric) {
          raw = input.value.trim()
          if (
            !(type === 'integer' ? /^-?(0|[1-9]\d*)$/ : /^-?(0|[1-9]\d*)(\.\d+)?([eE][+-]?\d+)?$/).test(
              raw,
            )
          )
            throw Error('请输入有效数字')
          v = Number(raw)
        } else {
          v = input.value
          raw = literal(v)
        }
        input.setCustomValidity('')
        change(here, v, raw)
      } catch (error) {
        input.setCustomValidity(error.message)
        input.reportValidity()
      }
    }
  }
  panel.append(labeled(name, input))
  if (schema.description || schema.default !== undefined) {
    const help = element(
      'p',
      [schema.description, schema.default !== undefined ? '默认值 ' + pretty(schema.default) : '']
        .filter(Boolean)
        .join('\n'),
    )
    help.className = 'field-help'
    panel.append(help)
  }
  addRemove(panel, here, current)
  function addRemove(panel, at, v) {
    if (!at.length || v === undefined) return
    const remove = button('从草稿移除此项', () => {
      change(at, undefined, null)
      choose(at.slice(0, -1))
    })
    remove.className = 'button button-danger'
    panel.append(remove)
  }
}
