import { readFileSync } from 'node:fs'
import { PERMISSION_MODES, parseOptions, parsePrompt, parseStart, stringField } from './normalize.js'
import { Peer } from './protocol.js'
import { listPiModels, PiSession } from './session.js'
import type { ConfigureRegistry } from './session.js'
import { codes, requireRecord, PROTOCOL, RpcError } from './types.js'
import type { Id } from './types.js'

function sdkVersion() {
  const entry = import.meta.resolve('@earendil-works/pi-coding-agent')
  return JSON.parse(readFileSync(new URL('../package.json', entry), 'utf8')).version as string
}

export async function serve(permissions: boolean, configureRegistry?: ConfigureRegistry) {
  const rawWrite = process.stdout.write.bind(process.stdout)
  process.stdout.write = process.stderr.write.bind(process.stderr) as typeof process.stdout.write
  // console 的 stdout 流沿用同一个对象，以上替换也覆盖 console.log/info/debug。
  const peer = new Peer((frame, callback) => rawWrite(frame, callback))
  const version = sdkVersion()
  let initialized = false
  let session: PiSession | undefined
  let opening: Promise<PiSession> | undefined
  let closing: Promise<void> | undefined
  let settings = Promise.resolve()

  const stop = (code: number, id?: Id): Promise<void> => {
    if (closing) return closing
    closing = (async () => {
      const deadline = setTimeout(() => process.exit(code || 1), 4000)
      if (id === undefined) peer.close()
      // 立即解除正在等待 banzi 裁决的工具，避免 shutdown 等待 tool_call 应答。
      const current = session ?? await opening?.catch(() => undefined)
      await Promise.allSettled([settings, current?.cancel()])
      await current?.close()
      if (id !== undefined) {
        peer.result(id, {})
        peer.close()
        await peer.flush()
      }
      clearTimeout(deadline)
      process.exit(code)
    })().catch(error => {
      console.error('Pi 边车关闭失败：', error instanceof Error ? error.message : String(error))
      process.exit(code || 1)
    })
    return closing
  }

  process.once('SIGTERM', () => void stop(0))
  process.once('SIGINT', () => void stop(0))
  process.stdout.once('error', () => void stop(1))

  async function dispatch(id: Id, method: string, params: unknown) {
    if (closing) return
    if (method === 'shutdown') return stop(0, id)
    if (method === 'initialize') {
      const requested = requireRecord(params, 'initialize 参数').protocol_version
      if (requested !== PROTOCOL) {
        throw new RpcError(codes.version, `Pi 边车需要外置适配器协议 v${PROTOCOL}`, { agent_protocol_version: PROTOCOL })
      }
      initialized = true
      peer.result(id, { protocol_version: PROTOCOL, agent: { name: 'banzi-pi', version }, capabilities: {
        permission_requests: permissions, questions: false, cancel: true,
        set_model: true, set_mode: true, set_thinking: true, resume: true, fork: true,
        external_mcp: false, native_skills: true, banzi_tools: 'in_band', live_tool_update: true, reports_cost: true,
        list_models: true,
      } })
      return
    }
    if (!initialized) throw new RpcError(codes.state, '请先 initialize')
    if (method === 'models/list') {
      const input = params == null ? {} : requireRecord(params, 'models/list 参数')
      const authHome = input.auth_home == null ? undefined : stringField(input.auth_home, 'auth_home')
      const options = parseOptions(input.options ?? {})
      const models = await listPiModels(authHome, options, configureRegistry)
      peer.result(id, { models })
      return
    }
    if (method === 'session/start') {
      if (opening || session) throw new RpcError(codes.state, '此进程已有 Pi 会话')
      opening = PiSession.start(parseStart(params), peer, permissions, configureRegistry)
      try { session = await opening }
      finally { opening = undefined }
      if (closing) return
      peer.result(id, { session_id: session.id, permission_modes: PERMISSION_MODES })
      const actual = session.initialSettings()
      if (actual) peer.update(actual)
      return
    }
    if (method === 'session/cancel') {
      peer.result(id, {})
      void session?.cancel().catch(error => console.error('Pi 取消失败：', error))
      return
    }
    switch (method) {
      case 'session/prompt':
      case 'session/set_model':
      case 'session/set_mode':
      case 'session/set_thinking':
      case 'session/set_tools': {
        const current = session
        if (!current) throw new RpcError(codes.state, 'Pi 会话尚未启动')
        if (method === 'session/prompt') {
          const blocks = parsePrompt(params)
          // prompt 同步登记 activeTurn，之后才让出事件循环，使紧接的 cancel 生效。
          peer.result(id, await current.prompt(blocks))
          return
        }
        const job = settings.then(() => current.control(method, params))
        settings = job.then(() => undefined, () => undefined)
        const actual = await job
        peer.result(id, actual ?? {})
        return
      }
      default: throw new RpcError(codes.method, `不支持的方法：${method}`)
    }
  }

  try {
    await peer.read(process.stdin, (id, method, params) => {
      void dispatch(id, method, params).catch(error => peer.error(id, error))
    })
    await stop(0)
  } catch (error) {
    console.error('Pi 适配器协议连接终止：', error instanceof Error ? error.message : String(error))
    await stop(1)
  }
}
