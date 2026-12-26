import { constants, existsSync } from 'node:fs'
import { lstat, mkdir, open, readdir, realpath, stat } from 'node:fs/promises'
import { homedir } from 'node:os'
import { basename, dirname, extname, join, resolve } from 'node:path'
import type { AgentSession, AgentSessionEvent, ModelRegistry, SettingsManager } from '@earendil-works/pi-coding-agent'
import type { Api, AssistantMessage, ImageContent, Model } from '@earendil-works/pi-ai'
import { ToolBridge } from './extension.js'
import type { ToolTurn } from './extension.js'
import { parseTools, mode, resolvePiPath, stringField, thinking } from './normalize.js'
import { Peer } from './protocol.js'
import { translate, usage } from './translate.js'
import { codes, requireRecord, RpcError } from './types.js'
import type { Options, PromptBlock, PromptResult, StartSpec, Thinking, Usage } from './types.js'

type Sdk = typeof import('@earendil-works/pi-coding-agent')
export type ConfigureRegistry = (registry: ModelRegistry) => void
type SettingResult = { model?: string; thinking?: Thinking | null }
interface Turn extends ToolTurn {
  count: number
  usage?: Usage
  limited: boolean
  assistant?: AssistantMessage
}

const registryName = (model: Model<Api>) => `${model.provider}/${model.id}`
const IMAGE_LIMIT = 20 * 1024 * 1024
const imageTypes: Record<string, string> = { '.jpg': 'image/jpeg', '.jpeg': 'image/jpeg', '.png': 'image/png', '.gif': 'image/gif', '.webp': 'image/webp' }

const PI_THINKING_LEVELS = ['off', 'minimal', 'low', 'medium', 'high', 'xhigh'] as const

export interface ListedModel {
  id: string
  label?: string
  thinking_levels?: string[]
  context_window?: number
  max_output_tokens?: number
}

type DiscoveryOptions = Pick<Options, 'openai_compatible_base_url' | 'openai_compatible_api_key_env' | 'openai_compatible_provider'>
type DiscoveryResult = { ids: string[]; metadata: Map<string, Omit<ListedModel, 'id' | 'label'>> }

async function registerOpenAICompatibleModels(registry: ModelRegistry, options: DiscoveryOptions): Promise<DiscoveryResult> {
  const baseUrl = options.openai_compatible_base_url?.replace(/\/+$/, '')
  if (!baseUrl) return { ids: [], metadata: new Map() }
  const apiBaseUrl = baseUrl.endsWith('/v1') ? baseUrl : `${baseUrl}/v1`
  const provider = options.openai_compatible_provider || 'omlx'
  const endpoint = `${apiBaseUrl}/models`
  const apiKey = options.openai_compatible_api_key_env
    ? process.env[options.openai_compatible_api_key_env]
    : undefined
  if (options.openai_compatible_api_key_env && !apiKey) {
    throw new RpcError(codes.internal, `模型服务所需环境变量未设置：${options.openai_compatible_api_key_env}`)
  }
  let response: Response
  try {
    response = await fetch(endpoint, {
      headers: apiKey ? { Authorization: `Bearer ${apiKey}` } : {},
      signal: AbortSignal.timeout(5000),
    })
  } catch (error) {
    throw new RpcError(codes.internal, `模型发现请求失败：${error instanceof Error ? error.message : String(error)}`)
  }
  if (!response.ok) throw new RpcError(codes.internal, `模型发现请求失败：HTTP ${response.status}`)
  let payload: Record<string, unknown>
  try {
    payload = requireRecord(await response.json(), '模型发现响应')
  } catch (error) {
    throw new RpcError(codes.internal, `模型发现响应不是有效 JSON：${error instanceof Error ? error.message : String(error)}`)
  }
  const entries = Array.isArray(payload.data) ? payload.data : []
  const metadata: DiscoveryResult['metadata'] = new Map()
  const models = entries.flatMap(item => {
    const record = typeof item === 'string'
      ? { id: item }
      : item && typeof item === 'object' && !Array.isArray(item)
        ? item as Record<string, unknown>
        : undefined
    if (!record || typeof record.id !== 'string' || !record.id.trim()) return []
    // 注册动态目录会整体替换该 provider。仅同一端点、同一个模型可沿用已有单价。
    const configured = registry.find(provider, record.id)
    const cost = configured?.baseUrl.replace(/\/+$/, '') === apiBaseUrl ? configured.cost : undefined
    const contextWindow = typeof record.context_window === 'number'
      ? record.context_window
      : typeof record.context_length === 'number' ? record.context_length : undefined
    const maxTokens = typeof record.max_output_tokens === 'number'
      ? record.max_output_tokens
      : typeof record.max_tokens === 'number' ? record.max_tokens : undefined
    // SDK 需要布尔值和容量兜底，目录只公布服务明确提供的信息。
    const rawLevels = record.thinking_levels
    const supported = Array.isArray(rawLevels) ? PI_THINKING_LEVELS.filter(level => rawLevels.includes(level)) : []
    const levels = record.reasoning === false || (Array.isArray(rawLevels) && !rawLevels.length)
      ? [] : supported.length ? supported : undefined
    metadata.set(`${provider}/${record.id}`, {
      thinking_levels: levels, context_window: contextWindow, max_output_tokens: maxTokens,
    })
    const reasoning = levels ? levels.length > 0 : record.reasoning === true
    const thinkingLevelMap = levels?.length
      ? Object.fromEntries(PI_THINKING_LEVELS.map(level => [level, levels.includes(level) ? level : null]))
      : undefined
    return [{
      id: record.id,
      name: typeof record.name === 'string' && record.name.trim() ? record.name : record.id,
      reasoning,
      ...(thinkingLevelMap ? { thinkingLevelMap } : {}),
      input: ['text' as const],
      cost: cost ?? { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
      contextWindow: contextWindow ?? 32768,
      maxTokens: maxTokens ?? 4096,
    }]
  })
  registry.registerProvider(provider, {
    baseUrl: apiBaseUrl, api: 'openai-completions', apiKey: apiKey || 'local', models,
  })
  return { ids: models.map(model => `${provider}/${model.id}`), metadata }
}

export async function listPiModels(
  authHomeParam?: string,
  discoveryOptions: DiscoveryOptions = {},
  configureRegistry?: ConfigureRegistry,
): Promise<ListedModel[]> {
  const sdk = await import('@earendil-works/pi-coding-agent')
  const authHome = resolvePiPath(
    process.cwd(),
    authHomeParam ?? process.env.PI_CODING_AGENT_DIR ?? join(homedir(), '.pi', 'agent'),
  )
  const authStorage = sdk.AuthStorage.create(join(authHome, 'auth.json'))
  const modelRegistry = sdk.ModelRegistry.create(authStorage, join(authHome, 'models.json'))
  configureRegistry?.(modelRegistry)
  const discovered = await registerOpenAICompatibleModels(modelRegistry, discoveryOptions)
  const seen = new Set<string>()
  const models: ListedModel[] = []
  for (const model of modelRegistry.getAll()) {
    if (!modelRegistry.hasConfiguredAuth(model)) continue
    const id = registryName(model)
    if (seen.has(id)) continue
    seen.add(id)
    const label = model.name && model.name !== model.id && model.name !== id ? model.name : undefined
    const levels = model.reasoning
      ? PI_THINKING_LEVELS.filter(level => {
          const map = model.thinkingLevelMap as Record<string, unknown> | undefined
          return !map || map[level] !== null
        })
      : []
    const dynamicMetadata = discovered.metadata.get(id)
    models.push({
      id,
      ...(label ? { label } : {}),
      ...(dynamicMetadata ?? {
        thinking_levels: levels, context_window: model.contextWindow, max_output_tokens: model.maxTokens,
      }),
    })
  }
  models.sort((a, b) => a.id.localeCompare(b.id))
  return models
}

function resolveModel(registry: ModelRegistry, requested: string): Model<Api> {
  const models = registry.getAll()
  const exact = models.find(model => registryName(model) === requested)
  const available = exact ? [exact].filter(model => registry.hasConfiguredAuth(model))
    : models.filter(model => model.id === requested && registry.hasConfiguredAuth(model))
  if (available.length === 1) return available[0]
  throw new RpcError(codes.invalid, available.length > 1
    ? `模型名不唯一，请使用 provider/modelId：${requested}`
    : `模型不存在或未配置凭据：${requested}`)
}

async function plainDir(path: string) {
  try {
    return (await lstat(path)).isDirectory() && await realpath(path) === path
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return false
    throw error
  }
}

async function sessionFile(dir: string, id: string) {
  if (!await plainDir(dir)) return
  const entries = await readdir(dir, { withFileTypes: true })
  const file = entries.find(item => item.isFile() && item.name.endsWith(`_${id}.jsonl`))
  if (file) return join(dir, file.name)
}

async function openSession(sdk: Sdk, spec: StartSpec, home: string) {
  const dir = join(home, 'sessions')
  await mkdir(dir, { recursive: true, mode: 0o700 })
  if (!await plainDir(dir)) throw new RpcError(codes.invalid, 'sessions 必须是实例目录内的普通目录')
  const request = spec.resume
  if (!request) return sdk.SessionManager.create(spec.cwd, dir)
  const id = request.session_id
  if (!/^[A-Za-z0-9_-]{1,128}$/.test(id)) throw new RpcError(codes.invalid, '无效的续接会话 ID')
  const localFile = await sessionFile(dir, id)
  if (localFile) {
    return request.fork ? sdk.SessionManager.forkFrom(localFile, spec.cwd, dir) : sdk.SessionManager.open(localFile, dir, spec.cwd)
  }
  const member = /^(.*)-\d+$/.exec(basename(home))?.[1]
  if (member && member === basename(dirname(home))) {
    const parent = dirname(home)
    for (const entry of await readdir(parent, { withFileTypes: true })) {
      const prefix = `${member}-`
      if (!entry.isDirectory() || !entry.name.startsWith(prefix) || !/^\d+$/.test(entry.name.slice(prefix.length))) continue
      const file = await sessionFile(join(parent, entry.name, 'sessions'), id)
      if (file) return sdk.SessionManager.forkFrom(file, spec.cwd, dir)
    }
  }
  throw new RpcError(codes.missing, `找不到 Pi 会话：${id}`)
}

async function buildPrompt(blocks: PromptBlock[], cwd: string, signal: AbortSignal) {
  const lines: string[] = []
  const images: ImageContent[] = []
  let remainingBytes = IMAGE_LIMIT
  for (const block of blocks) {
    signal.throwIfAborted()
    if (block.type === 'text') {
      lines.push(block.text)
      continue
    }
    if (block.kind === 'image' && block.path) {
      try {
        const path = resolvePiPath(cwd, block.path)
        const mimeType = block.mime_type ?? imageTypes[extname(path).toLowerCase()]
        if (!Object.values(imageTypes).includes(mimeType)) throw new Error('不支持此图片格式')
        if (!(await stat(path)).isFile()) throw new Error('附件必须是普通文件')
        const file = await open(path, constants.O_RDONLY | constants.O_NONBLOCK)
        try {
          const info = await file.stat()
          if (!info.isFile() || info.size > remainingBytes) throw new Error('图片附件超过本轮 20 MiB 上限')
          const content = Buffer.alloc(info.size)
          const { bytesRead } = await file.read(content, 0, content.length, 0)
          if (bytesRead !== content.length || (await file.stat()).size !== info.size) throw new Error('附件在读取过程中发生变化')
          remainingBytes -= bytesRead
          images.push({ type: 'image', data: content.toString('base64'), mimeType })
          continue
        } finally { await file.close() }
      } catch (error) {
        console.error('Pi 图片附件改以路径提供：', error instanceof Error ? error.message : String(error))
      }
    }
    lines.push(`[Attachment ${block.kind}: ${block.name}${block.path ? ` (${block.path})` : ''}]`)
  }
  return { text: lines.join('\n'), images }
}

export class PiSession {
  private turn?: Turn
  private explicitSettings = 0

  private constructor(
    private readonly spec: StartSpec, private readonly peer: Peer, private readonly session: AgentSession,
    private readonly settings: SettingsManager, private readonly tools: ToolBridge,
    private readonly discovered: DiscoveryResult['metadata'],
  ) {}

  private applySettings() {
    this.settings.applyOverrides({
      compaction: { enabled: this.spec.options.auto_compaction },
      retry: { enabled: this.spec.options.auto_retry },
      shellCommandPrefix: '',
    })
  }

  static async start(spec: StartSpec, peer: Peer, permissions: boolean, configureRegistry?: ConfigureRegistry) {
    const sdk = await import('@earendil-works/pi-coding-agent')
    if (!(await stat(spec.cwd)).isDirectory()) throw new RpcError(codes.invalid, 'cwd 必须是目录')
    await mkdir(spec.home, { recursive: true, mode: 0o700 })
    const home = await realpath(spec.home)
    const authHome = resolvePiPath(spec.cwd, spec.options.auth_home ?? process.env.PI_CODING_AGENT_DIR ?? join(homedir(), '.pi', 'agent'))
    const configFile = (name: string) => existsSync(join(home, name)) ? join(home, name) : join(authHome, name)
    const authStorage = sdk.AuthStorage.create(configFile('auth.json'))
    const modelRegistry = sdk.ModelRegistry.create(authStorage, configFile('models.json'))
    configureRegistry?.(modelRegistry)
    const discovered = await registerOpenAICompatibleModels(modelRegistry, spec.options)
    const requestedModel = spec.model || discovered.ids[0]
    const model = requestedModel ? resolveModel(modelRegistry, requestedModel) : undefined
    const sessionManager = await openSession(sdk, spec, home)
    // 项目设置可改变 shell 前缀，从而使实际执行与已批准命令不同。设置只从实例目录加载。
    const defaults = sdk.SettingsManager.create(home, home)
    // Pi 切换模型时会保存默认值。让 SDK 在会话内读写，避免影响复用此 home 的下一次分派。
    const contents = {
      global: JSON.stringify(defaults.getGlobalSettings()),
      project: JSON.stringify(defaults.getProjectSettings()),
    }
    const settings = sdk.SettingsManager.fromStorage({
      withLock(scope, update) {
        const changed = update(contents[scope])
        if (changed !== undefined) contents[scope] = changed
      },
    })
    let controller: PiSession | undefined
    const tools = new ToolBridge(spec, permissions, peer, () => controller?.turn, model => {
      if (controller && !controller.explicitSettings) peer.update({ type: 'settings_changed', model })
    })
    const dirs = spec.add_dirs.map(dir => `- ${dir.path}（${dir.writable ? '可写' : '只读'}）`)
    const resourceLoader = new sdk.DefaultResourceLoader({
      cwd: spec.cwd, agentDir: home, settingsManager: settings,
      noExtensions: true, noSkills: true, noPromptTemplates: true, noThemes: true,
      noContextFiles: spec.options.no_context_files, additionalSkillPaths: spec.skill_dirs,
      extensionFactories: [tools.factory],
      systemPrompt: '', appendSystemPrompt: [],
      appendSystemPromptOverride: () => [
        spec.system_prompt, ...(dirs.length ? ['附加工作目录：\n' + dirs.join('\n')] : []),
      ].filter(Boolean),
    })
    await resourceLoader.reload()
    settings.applyOverrides({ shellCommandPrefix: '' })
    const { session } = await sdk.createAgentSession({
      cwd: spec.cwd, agentDir: home, authStorage, modelRegistry, settingsManager: settings,
      sessionManager, resourceLoader, noTools: 'builtin', model, thinkingLevel: spec.thinking,
    })
    try {
      controller = new PiSession(spec, peer, session, settings, tools, discovered.metadata)
      await session.bindExtensions({ onError: fault => console.error('Pi 内联扩展出错：', fault.error) })
      tools.bind(session)
      controller.applySettings()
      session.subscribe(event => controller?.onEvent(event))
      return controller
    } catch (error) {
      session.dispose()
      throw error
    }
  }

  get id() { return this.session.sessionManager.getSessionId() }

  initialSettings(): SettingResult | undefined {
    const actual = this.session.model && registryName(this.session.model)
    const model = actual !== this.spec.model ? actual : undefined
    const thinking = this.session.thinkingLevel !== this.spec.thinking ? this.session.thinkingLevel : undefined
    return model || thinking ? { model, thinking } : undefined
  }

  async control(method: string, value: unknown): Promise<SettingResult | void> {
    const input = requireRecord(value, `${method} 参数`)
    if (method === 'session/set_tools') this.tools.applyTools(parseTools(input.tools))
    if (method === 'session/set_mode') this.tools.setMode(mode(input.mode))
    if (method === 'session/set_model' || method === 'session/set_thinking') {
      this.explicitSettings++
      try {
        if (method === 'session/set_model') {
          const requested = stringField(input.model, 'model')
          await this.session.setModel(resolveModel(this.session.modelRegistry, requested))
          const canonical = this.session.model && registryName(this.session.model)
          // Pi 在换模型时会按新模型的 reasoning 能力回退 thinkingLevel。
          // 无论是否发生变化都返回最终值，让 daemon 保存同一份状态。
          const thinking = this.session.model && !this.session.model.reasoning
            ? null
            : this.session.thinkingLevel
          return { model: canonical, thinking }
        } else {
          const requested = thinking(input.thinking)
          this.session.setThinkingLevel(requested)
          return { thinking: this.session.thinkingLevel }
        }
      } finally {
        // Pi 写入默认模型或思考深度时会按文件设置重新计算有效值。
        this.applySettings()
        this.explicitSettings--
      }
    }
  }

  async prompt(blocks: PromptBlock[]): Promise<PromptResult> {
    if (this.turn) throw new RpcError(codes.state, '上一轮尚未结束')
    const turn: Turn = { controller: new AbortController(), calls: new Map(), cancelled: false, count: 0, limited: false }
    this.turn = turn
    try {
      const { text, images } = await buildPrompt(blocks, this.spec.cwd, turn.controller.signal)
      if (!turn.controller.signal.aborted) {
        await this.session.prompt(text, {
          images, expandPromptTemplates: false, source: 'rpc',
          preflightResult: () => turn.controller.signal.throwIfAborted(),
        })
      }
      if (turn.cancelled) return { stop_reason: 'cancelled', cost_usd: turn.usage?.cost_usd }
      if (turn.limited) return { stop_reason: 'max_turns', cost_usd: turn.usage?.cost_usd }
      if (turn.assistant?.stopReason === 'aborted') return { stop_reason: 'cancelled', cost_usd: turn.usage?.cost_usd }
      if (turn.assistant?.stopReason === 'error') {
        throw new RpcError(codes.internal, turn.assistant.errorMessage || 'Pi 模型未能完成本轮')
      }
      return { stop_reason: 'end_turn', cost_usd: turn.usage?.cost_usd }
    } catch (error) {
      if (turn.cancelled) return { stop_reason: 'cancelled', cost_usd: turn.usage?.cost_usd }
      if (turn.limited) return { stop_reason: 'max_turns', cost_usd: turn.usage?.cost_usd }
      throw error
    } finally {
      turn.controller.abort()
      this.turn = undefined
    }
  }

  cancel() {
    const turn = this.turn
    if (!turn) return Promise.resolve()
    turn.cancelled = true
    turn.controller.abort()
    return this.session.abort()
  }

  async close() {
    this.session.dispose()
    await this.settings.flush()
  }

  private onEvent(event: AgentSessionEvent) {
    if (event.type === 'thinking_level_changed' && !this.explicitSettings) {
      this.peer.update({ type: 'settings_changed', thinking: event.level })
    }
    if (event.type === 'auto_retry_start') console.error(`Pi 模型请求重试 ${event.attempt}/${event.maxAttempts}`)
    if (event.type === 'compaction_start') console.error(`Pi 上下文压缩：${event.reason}`)
    const turn = this.turn
    if (!turn) return
    const outgoing = translate(event, turn, this.spec.cwd, name => this.tools.isInBand(name))
    if (outgoing) this.peer.update(outgoing)
    if (event.type === 'turn_end' && event.message.role === 'assistant') {
      const message = event.message
      turn.assistant = message
      // 没有 usage 帧时 SDK 也会填充全零结构，不能据此认定模型免费。
      const current = message.usage
      if (current.input || current.output || current.cacheRead || current.cacheWrite || current.cost.total) {
        const model = this.session.modelRegistry.find(message.provider, message.model)
        const knownCost = current.cost.total > 0 || !!model && Object.values(model.cost).some(price => price > 0)
        const stats = this.session.getSessionStats()
        const metadata = this.discovered.get(message.provider + '/' + message.model)
        if (metadata && !metadata.context_window) stats.contextUsage = undefined
        const update = usage(current, stats, knownCost, turn.usage)
        turn.usage = update.turn
        this.peer.update(update)
      }
      if (++turn.count >= (this.spec.max_turns ?? Infinity) && !turn.cancelled
        && message.stopReason !== 'error' && message.stopReason !== 'aborted') {
        turn.limited = true
        turn.controller.abort()
        void this.session.abort().catch(error => console.error('无法停止达到轮次上限的 Pi 会话：', error))
      }
    }
  }
}
