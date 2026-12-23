import { homedir } from 'node:os'
import { isAbsolute, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { codes, isRecord, requireRecord, RpcError } from './types.js'
import type { Mode, Options, PromptBlock, RecordValue, StartSpec, Thinking, ToolAction, ToolKind, ToolSpec } from './types.js'

export const BUILTINS = ['read', 'bash', 'edit', 'write', 'grep', 'find', 'ls'] as const
const BUILTIN_NAMES = new Set<string>(BUILTINS)
export const PERMISSION_MODES = ['full-access', 'default', 'strict', 'read-only'] as const satisfies readonly Mode[]
const modes = new Set<unknown>(PERMISSION_MODES)
const thinkingLevels = new Set<unknown>(['off', 'minimal', 'low', 'medium', 'high', 'xhigh'])

export function stringField(value: unknown, field: string): string {
  if (typeof value !== 'string' || !value.trim()) throw new RpcError(codes.invalid, `${field} 必须是非空字符串`)
  return value
}

function openAIBaseUrl(value: unknown): string {
  const text = stringField(value, 'openai_compatible_base_url').trim().replace(/\/+$/, '')
  let url: URL
  try {
    url = new URL(text)
  } catch {
    throw new RpcError(codes.invalid, 'openai_compatible_base_url 必须是有效的 URL')
  }
  if (!['http:', 'https:'].includes(url.protocol) || url.username || url.password || url.hash) {
    throw new RpcError(codes.invalid, 'openai_compatible_base_url 只允许 http:// 或 https:// 地址')
  }
  return text
}

function environmentName(value: unknown): string {
  const name = stringField(value, 'openai_compatible_api_key_env').trim()
  if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(name)) {
    throw new RpcError(codes.invalid, 'openai_compatible_api_key_env 必须是环境变量名')
  }
  return name
}

function providerName(value: unknown): string {
  const name = stringField(value, 'openai_compatible_provider').trim()
  if (!/^[A-Za-z0-9_.-]+$/.test(name)) {
    throw new RpcError(codes.invalid, 'openai_compatible_provider 含有无效字符')
  }
  return name
}

function bool(value: unknown, field: string): boolean {
  if (typeof value !== 'boolean') throw new RpcError(codes.invalid, `${field} 必须是布尔值`)
  return value
}

function list(value: unknown, field: string): unknown[] {
  if (!Array.isArray(value)) throw new RpcError(codes.invalid, `${field} 必须是数组`)
  return value
}

function strings(value: unknown, field: string): string[] {
  return list(value, field).map(item => stringField(item, field))
}

export function mode(value: unknown): Mode {
  if (!modes.has(value)) throw new RpcError(codes.invalid, 'mode 必须是 full-access、default、strict 或 read-only')
  return value as Mode
}

export function thinking(value: unknown): Thinking {
  if (!thinkingLevels.has(value)) throw new RpcError(codes.invalid, 'thinking 必须是 off、minimal、low、medium、high 或 xhigh')
  return value as Thinking
}

export function parseOptions(value: unknown): Options {
  const supplied = requireRecord(value, 'options')
  const options: Options = { auto_compaction: true, auto_retry: false, no_context_files: false, builtin_tools: [...BUILTINS] }
  for (const [key, item] of Object.entries(supplied)) {
    switch (key) {
      case 'auth_home': options.auth_home = stringField(item, key); break
      case 'openai_compatible_base_url': options.openai_compatible_base_url = openAIBaseUrl(item); break
      case 'openai_compatible_api_key_env': options.openai_compatible_api_key_env = environmentName(item); break
      case 'openai_compatible_provider': options.openai_compatible_provider = providerName(item); break
      case 'auto_compaction':
      case 'auto_retry':
      case 'no_context_files': options[key] = bool(item, key); break
      case 'builtin_tools':
        options.builtin_tools = [...new Set(strings(item, key))]
        if (options.builtin_tools.some(name => !BUILTIN_NAMES.has(name))) {
          throw new RpcError(codes.invalid, 'builtin_tools 含未知 Pi 内置工具')
        }
        break
      default: throw new RpcError(codes.invalid, `未知的 Pi 选项：${key}`)
    }
  }
  return options
}

export function normalizeSchema(schema: RecordValue): RecordValue {
  const { $schema: _, ...fields } = schema
  if (fields.type !== undefined && fields.type !== 'object') {
    throw new RpcError(codes.invalid, '工具 input_schema 的顶层类型必须是 object')
  }
  return { ...fields, type: 'object' }
}

export function parseTools(value: unknown): ToolSpec[] {
  const seen = new Set<string>()
  return list(value, 'tools').map(item => {
    const { name: rawName, description, input_schema } = requireRecord(item, 'tools 元素')
    const name = stringField(rawName, '工具名')
    if (!/^[A-Za-z0-9_-]+$/.test(name) || BUILTIN_NAMES.has(name) || seen.has(name)) {
      throw new RpcError(codes.invalid, `无效或冲突的 banzi 工具名：${name}`)
    }
    seen.add(name)
    return { name, description: stringField(description, 'description'), input_schema: normalizeSchema(requireRecord(input_schema, 'input_schema')) }
  })
}

export function parseStart(value: unknown): StartSpec {
  const input = requireRecord(value, 'session/start 参数')
  const cwd = stringField(input.cwd, 'cwd')
  const home = stringField(input.home, 'home')
  if (!isAbsolute(cwd) || !isAbsolute(home)) throw new RpcError(codes.invalid, 'cwd 与 home 必须是绝对路径')
  if (Object.keys(requireRecord(input.mcp_servers ?? {}, 'mcp_servers')).length) {
    throw new RpcError(codes.invalid, 'Pi 不支持外部 MCP 服务')
  }
  const add_dirs = list(input.add_dirs ?? [], 'add_dirs').map(item => {
    const dir = requireRecord(item, 'add_dirs 元素')
    return { path: stringField(dir.path, 'add_dirs.path'), writable: bool(dir.writable, 'add_dirs.writable') }
  })
  const skill_dirs = strings(input.skill_dirs ?? [], 'skill_dirs')
  if (skill_dirs.some(path => !isAbsolute(path))) throw new RpcError(codes.invalid, 'skill_dirs 必须是绝对路径')
  const max_turns = input.max_turns
  if (max_turns != null && (typeof max_turns !== 'number' || !Number.isSafeInteger(max_turns) || max_turns < 1)) {
    throw new RpcError(codes.invalid, 'max_turns 必须是正整数')
  }
  const resume = input.resume == null ? undefined : requireRecord(input.resume, 'resume')
  if (input.system_prompt != null && typeof input.system_prompt !== 'string') {
    throw new RpcError(codes.invalid, 'system_prompt 必须是字符串')
  }
  return {
    cwd, home, add_dirs, system_prompt: input.system_prompt ?? '',
    allow_tools: strings(input.allow_tools ?? [], 'allow_tools'),
    deny_tools: strings(input.deny_tools ?? [], 'deny_tools'),
    deny_actions: strings(input.deny_actions ?? [], 'deny_actions'),
    permission_mode: input.permission_mode == null ? 'full-access' : mode(input.permission_mode),
    model: input.model == null ? undefined : stringField(input.model, 'model'),
    thinking: input.thinking == null ? undefined : thinking(input.thinking),
    options: parseOptions(input.options ?? {}), max_turns: max_turns ?? undefined, skill_dirs,
    tools: parseTools(input.tools ?? []),
    resume: resume && { session_id: stringField(resume.session_id, 'resume.session_id'), fork: bool(resume.fork, 'resume.fork') },
  }
}

export function parsePrompt(value: unknown): PromptBlock[] {
  return list(requireRecord(value, 'session/prompt 参数').content, 'content').map(item => {
    const block = requireRecord(item, 'content 元素')
    if (block.type === 'text' && typeof block.text === 'string') return { type: 'text', text: block.text }
    if (block.type === 'attachment') {
      return {
        type: 'attachment', kind: stringField(block.kind, 'kind'), name: stringField(block.name, 'name'),
        path: block.path == null ? undefined : stringField(block.path, 'path'),
        mime_type: block.mime_type == null ? undefined : stringField(block.mime_type, 'mime_type'),
      }
    }
    throw new RpcError(codes.invalid, '无效的 prompt 内容块')
  })
}

export function resolvePiPath(cwd: string, input: string, home = homedir()): string {
  const path = input.replace(/[\u00a0\u2000-\u200a\u202f\u205f\u3000]/g, ' ').replace(/^@/, '')
  if (path === '~') return home
  if (path.startsWith('~/')) return join(home, path.slice(2))
  return resolve(cwd, path.startsWith('file://') ? fileURLToPath(path) : path)
}

export function actionFor(name: string, input: RecordValue, cwd: string, inBand = false): ToolAction {
  if (inBand) return { kind: 'banzi_tool' }
  switch (name) {
    case 'grep':
    case 'find':
    case 'ls': return { kind: 'search' }
    case 'bash': return typeof input.command === 'string' ? { kind: 'execute', command: input.command } : { kind: 'other' }
    case 'read':
    case 'edit':
    case 'write':
      if (typeof input.path !== 'string' || !input.path) return { kind: 'other' }
      try {
        return { kind: name === 'read' ? 'read' : 'edit', paths: [resolvePiPath(cwd, input.path)] }
      } catch { return { kind: 'other' } }
    default: return { kind: 'other' }
  }
}

export function toolKind(name: string, inBand: boolean): ToolKind {
  const kind = actionFor(name, { path: '.', command: '' }, '/', inBand).kind
  return kind === 'execute' ? 'command' : kind
}

export function activeBuiltins(spec: StartSpec, currentMode: Mode, permissions: boolean) {
  const allow = new Set(spec.allow_tools)
  const deny = new Set(spec.deny_tools)
  if (spec.deny_actions.includes('read')) {
    for (const name of ['read', 'grep', 'find', 'ls']) deny.add(name)
  }
  if (currentMode === 'read-only' || spec.deny_actions.includes('edit')) {
    deny.add('edit')
    deny.add('write')
  }
  // 无审批模式无法验证 bash 的只读性。
  if (spec.deny_actions.includes('execute') || (!permissions && (currentMode === 'read-only' || spec.deny_actions.includes('edit')))) {
    deny.add('bash')
  }
  return spec.options.builtin_tools.filter(name => !deny.has(name) && (!allow.size || allow.has(name)))
}

export function titleFor(name: string, value: unknown): string {
  const input = isRecord(value) ? value : {}
  const raw = name === 'bash' ? input.command : name === 'grep' || name === 'find' ? input.pattern : input.path
  return typeof raw === 'string' && raw ? raw.split('\n', 1)[0].slice(0, 200) : name
}
