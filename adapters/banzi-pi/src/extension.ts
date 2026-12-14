import { realpathSync } from 'node:fs'
import { dirname, isAbsolute, relative, resolve, sep } from 'node:path'
import type { AgentSession, ExtensionAPI, ExtensionFactory, ToolCallEvent, ToolDefinition } from '@earendil-works/pi-coding-agent'
import type { TSchema } from 'typebox'
import { activeBuiltins, actionFor, titleFor } from './normalize.js'
import { Peer } from './protocol.js'
import type { TurnEvents } from './translate.js'
import { codes, isRecord, RpcError } from './types.js'
import type { Mode, StartSpec, ToolSpec } from './types.js'

export interface ToolTurn extends TurnEvents { controller: AbortController }

function insideReadonly(path: string, root: string): boolean {
  function inside(candidate: string) {
    const part = relative(root, candidate)
    return part === '' || (!isAbsolute(part) && part !== '..' && !part.startsWith(`..${sep}`))
  }
  if (inside(path)) return true
  for (let candidate = path; ; candidate = dirname(candidate)) {
    try {
      return inside(realpathSync(candidate))
    } catch {
      if (dirname(candidate) === candidate) return false
    }
  }
}

export class ToolBridge {
  private api?: ExtensionAPI
  private session?: AgentSession
  private readonly registered = new Set<string>()
  private tools = new Map<string, ToolSpec>()
  private currentMode: Mode
  private builtins = new Set<string>()

  constructor(
    private readonly spec: StartSpec, private readonly permissions: boolean, private readonly peer: Peer,
    private readonly getTurn: () => ToolTurn | undefined,
    private readonly onModel: (model: string) => void,
  ) { this.currentMode = spec.permission_mode }

  readonly factory: ExtensionFactory = api => {
    this.api = api
    api.on('tool_call', event => this.beforeTool(event))
    api.on('model_select', event => this.onModel(`${event.model.provider}/${event.model.id}`))
  }

  bind(session: AgentSession) {
    if (!this.api) throw new RpcError(codes.internal, 'Pi 未载入 banzi 内联扩展')
    this.session = session
    this.applyTools(this.spec.tools)
  }

  isInBand(name: string) { return this.registered.has(name) }

  applyTools(specs: ToolSpec[]) {
    if (!this.session || !this.api) throw new RpcError(codes.state, 'Pi 会话尚未绑定')
    this.tools = new Map(specs.map(tool => [tool.name, tool]))
    for (const tool of specs) {
      this.registered.add(tool.name)
      this.api.registerTool(this.definition(tool))
    }
    this.activate()
  }

  setMode(mode: Mode) {
    this.currentMode = mode
    this.activate()
  }

  private activate() {
    this.builtins = new Set(activeBuiltins(this.spec, this.currentMode, this.permissions))
    this.session?.setActiveToolsByName([...this.builtins, ...this.tools.keys()])
  }

  private definition(spec: ToolSpec): ToolDefinition {
    return {
      name: spec.name, label: `banzi:${spec.name}`, description: spec.description,
      promptSnippet: spec.description.split('\n', 1)[0],
      parameters: spec.input_schema as TSchema,
      execute: async (_id, args, signal) => {
        const turn = this.getTurn()
        if (!turn || turn.controller.signal.aborted || signal?.aborted) throw new Error('本轮已取消')
        if (!this.tools.has(spec.name)) throw new Error('工具在当前分派中不可用')
        const cancelSignal = signal ? AbortSignal.any([signal, turn.controller.signal]) : turn.controller.signal
        const result = await this.peer.request('session/tool_call', { name: spec.name, arguments: args ?? {} }, cancelSignal)
        if (!isRecord(result) || typeof result.text !== 'string' || typeof result.is_error !== 'boolean') {
          throw new Error('无效的 banzi 工具应答')
        }
        if (result.is_error) throw new Error(result.text || 'banzi 工具执行失败')
        return { content: [{ type: 'text', text: result.text }], details: {} }
      },
    }
  }

  private editsReadonlyDirectory(action: ReturnType<typeof actionFor>) {
    return action.kind === 'edit' && action.paths.some(path =>
      this.spec.add_dirs.some(dir => !dir.writable
        && insideReadonly(resolve(this.spec.cwd, path), dir.path)),
    )
  }

  private async beforeTool(event: ToolCallEvent) {
    const { toolName: name, toolCallId: id, input } = event
    const turn = this.getTurn()
    if (!turn || turn.controller.signal.aborted) return { block: true, reason: '本轮已取消' }
    if (this.registered.has(name)) {
      return this.tools.has(name) ? undefined : { block: true, reason: '工具在当前分派中不可用' }
    }
    if (!this.builtins.has(name)) return { block: true, reason: '当前会话不允许此工具' }
    const action = actionFor(name, input, this.spec.cwd)
    if (action.kind === 'other') return { block: true, reason: '无法识别内置工具的动作或输入' }
    if (this.editsReadonlyDirectory(action)) return { block: true, reason: '附加目录为只读' }
    const unrestricted = this.currentMode === 'full-access' && !this.spec.deny_actions.includes('edit')
    const readAllowed = this.currentMode !== 'strict' && (action.kind === 'read' || action.kind === 'search')
    if (unrestricted || !this.permissions || readAllowed) return
    const call = turn.calls.get(id)
    try {
      const decision = await this.peer.request('session/permission', {
        tool_call_id: id, tool_name: name, input, action,
      }, turn.controller.signal)
      if (turn.controller.signal.aborted) return { block: true, reason: '本轮已取消' }
      if (!this.builtins.has(name)) return { block: true, reason: '当前会话不允许此工具' }
      if (!isRecord(decision) || decision.decision !== 'allow') {
        if (call) call.declined = true
        return { block: true, reason: isRecord(decision) && typeof decision.message === 'string' ? decision.message : '工具调用未获授权' }
      }
      if (decision.updated_input != null) {
        if (!isRecord(decision.updated_input) || actionFor(name, decision.updated_input, this.spec.cwd).kind !== action.kind) {
          return { block: true, reason: '审批返回了无效的工具输入' }
        }
        if (this.editsReadonlyDirectory(actionFor(name, decision.updated_input, this.spec.cwd))) {
          return { block: true, reason: '附加目录为只读' }
        }
        for (const key of Object.keys(input)) Reflect.deleteProperty(input, key)
        for (const [key, value] of Object.entries(decision.updated_input)) {
          Object.defineProperty(input, key, { value, enumerable: true, writable: true, configurable: true })
        }
        if (call) {
          call.input = input
          this.peer.update({ type: 'tool_call_updated', call_id: id, status: 'running', title: titleFor(name, input) })
        }
      }
    } catch (error) {
      return { block: true, reason: error instanceof RpcError ? error.message : '无法取得 banzi 授权' }
    }
  }
}
