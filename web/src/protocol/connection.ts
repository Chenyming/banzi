import type { Hello } from './types'

export const PROTOCOL = 10
const MAX_FRAME = 16 * 1024 * 1024
const HANDSHAKE_TIMEOUT = 9_000
const NETWORK_PROBE_INTERVAL = 60_000
const STORAGE_KEY = 'banzi.connection'

export class RpcError extends Error {
  constructor(public code: number, message: string, public data?: unknown) {
    super(message)
  }
}

export interface Credentials { token: string; sessionOnly: boolean }
export interface ConnectionStatus {
  phase: 'login' | 'connecting' | 'ready' | 'retrying' | 'network' | 'auth' | 'version'
  hello?: Hello
  error?: string
  retryAt?: number
}

export function socketUrl(origin: string): string {
  const url = new URL('/ws', origin)
  url.protocol = url.protocol === 'https:' ? 'wss:' : 'ws:'
  return url.href
}

export function parseDeviceLink(value: string, origin: string): string {
  let link
  try { link = new URL(value.trim()) }
  catch { throw new Error('请输入完整的 banzi://add 设备连接链接') }
  if (link.protocol !== 'banzi:' || link.hostname !== 'add') throw new Error('请输入 banzi://add 设备连接链接')
  let url
  try { url = new URL(link.searchParams.get('url') ?? '') }
  catch { throw new Error('设备链接缺少有效的连接地址') }
  if (url.protocol === 'http:') url.protocol = 'ws:'
  if (url.protocol === 'https:') url.protocol = 'wss:'
  if (url.href !== socketUrl(origin)) throw new Error('设备链接必须指向当前站点的 /ws 地址')
  const token = link.searchParams.get('token')?.trim()
  if (!token) throw new Error('设备链接缺少令牌')
  return token
}

export function initialCredentials(): { credentials?: Credentials; error?: string } {
  const url = new URL(location.href)
  for (const params of [new URLSearchParams(url.hash.slice(1)), url.searchParams]) {
    const link = params.get('link')
    const token = params.get('token')
    const endpoint = params.get('url')
    if (link === null && token === null && endpoint === null) continue
    for (const key of ['token', 'link', 'url']) url.searchParams.delete(key)
    url.hash = ''
    history.replaceState(history.state, '', url)
    try {
      const value = link ?? (endpoint !== null ? `banzi://add?${params}` : null)
      const key = value !== null ? parseDeviceLink(value, location.origin) : token?.trim()
      if (!key) throw new Error('设备令牌为空')
      return { credentials: { token: key, sessionOnly: true } }
    } catch (error) {
      return { error: error instanceof Error ? error.message : '设备连接链接无效' }
    }
  }
  try {
    const session = sessionStorage.getItem(STORAGE_KEY)
    const token = session ?? localStorage.getItem(STORAGE_KEY)
    return { credentials: token ? { token, sessionOnly: session !== null } : undefined }
  } catch {
    return {}
  }
}

export function saveCredentials(credentials?: Credentials) {
  try {
    localStorage.removeItem(STORAGE_KEY)
    sessionStorage.removeItem(STORAGE_KEY)
    if (credentials) {
      const storage = credentials.sessionOnly ? sessionStorage : localStorage
      storage.setItem(STORAGE_KEY, credentials.token)
    }
  } catch {
    // 浏览器拒绝持久化时，凭据保留在当前页面内存。
  }
}

interface Pending {
  resolve: (value: unknown) => void
  reject: (error: Error) => void
  timer: ReturnType<typeof setTimeout>
}

export class Connection {
  private socket?: WebSocket
  private credentials?: Credentials
  private hello?: Hello
  private phase: ConnectionStatus['phase'] = 'login'
  private pending = new Map<number, Pending>()
  private nextId = 0
  private retryTimer?: ReturnType<typeof setTimeout>
  private failures = 0
  private hasConnected = false
  private nextNetworkProbeAt = 0

  constructor(
    private url: string,
    private onStatus: (status: ConnectionStatus) => void,
    private onNotice: (method: string, params: unknown) => void,
  ) {}

  connect(credentials: Credentials) {
    this.stop()
    this.credentials = credentials
    this.open()
  }

  disconnect() {
    this.stop()
    this.credentials = undefined
    this.hello = undefined
    this.status('login')
  }

  retry(manual = false) {
    if (!this.credentials || this.socket) return
    if (this.phase !== 'retrying' && !(manual && this.phase === 'network')) return
    clearTimeout(this.retryTimer)
    if (manual) this.failures = 0
    this.open()
  }

  retryAfterNetworkChange() {
    if (this.phase === 'retrying') {
      this.retry()
      return
    }
    if (this.phase !== 'network' || !this.hasConnected || this.socket) return
    const now = Date.now()
    if (now < this.nextNetworkProbeAt) return
    // 探测失败后仍停在 network，避免重新启动整轮自动重试。
    this.nextNetworkProbeAt = now + NETWORK_PROBE_INTERVAL
    this.open()
  }

  call<T>(method: string, params: object = {}): Promise<T> {
    if (!this.socket || this.phase !== 'ready') return Promise.reject(new Error('连接尚未就绪'))
    return this.send(this.socket, method, params, 120_000) as Promise<T>
  }

  private status(phase: ConnectionStatus['phase'], error?: string, retryAt?: number) {
    this.phase = phase
    this.onStatus({ phase, error, retryAt, hello: this.hello })
  }

  private stop() {
    const socket = this.socket
    this.socket = undefined
    socket?.close()
    clearTimeout(this.retryTimer)
    this.rejectPending()
    this.failures = 0
    this.hasConnected = false
    this.nextNetworkProbeAt = 0
  }

  private rejectPending() {
    for (const request of this.pending.values()) {
      clearTimeout(request.timer)
      request.reject(new Error('连接中断，未收到服务器确认'))
    }
    this.pending.clear()
  }

  private open() {
    if (!this.credentials) return
    this.status('connecting')
    const credentials = this.credentials
    const socket = new WebSocket(this.url)
    this.socket = socket
    const deadline = setTimeout(() => socket.close(), HANDSHAKE_TIMEOUT)

    socket.onopen = async () => {
      try {
        const hello = await this.send(socket, 'hello', {
          protocol: PROTOCOL, client: { name: 'banzi-web', version: '0.1.0' }, token: credentials.token,
        }, HANDSHAKE_TIMEOUT) as Hello
        if (this.socket !== socket) return
        if (hello.protocol !== PROTOCOL) {
          throw new RpcError(-32001, `网页协议 v${PROTOCOL}，服务器 v${hello.protocol}`)
        }
        clearTimeout(deadline)
        this.hello = hello
        this.failures = 0
        this.hasConnected = true
        this.nextNetworkProbeAt = 0
        saveCredentials(credentials)
        this.status('ready')
      } catch (error) {
        if (this.socket !== socket) return
        if (error instanceof RpcError && (error.code === -32001 || error.code === -32002)) {
          this.stop()
          this.status(error.code === -32001 ? 'version' : 'auth', error.message)
          return
        }
        socket.close()
      }
    }

    socket.onmessage = ({ data }) => {
      if (this.socket !== socket || typeof data !== 'string') return
      try {
        const message = JSON.parse(data)
        if (message?.jsonrpc !== '2.0') return
        if (typeof message.id === 'number') {
          const request = this.pending.get(message.id)
          if (!request) return
          this.pending.delete(message.id)
          clearTimeout(request.timer)
          if (message.error) request.reject(new RpcError(message.error.code, message.error.message, message.error.data))
          else request.resolve(message.result)
        } else if (typeof message.method === 'string') {
          this.onNotice(message.method, message.params)
        }
      } catch {
        socket.close(1002)
      }
    }

    socket.onclose = () => {
      clearTimeout(deadline)
      if (this.socket !== socket) return
      this.socket = undefined
      this.rejectPending()
      if (this.phase !== 'ready') this.failures++
      // 两次握手失败后停下，避免多标签页反复占用 daemon 的全局失败窗口。
      if (this.failures >= 2) {
        this.status('network', '无法建立 WebSocket 连接。请检查服务、网络与反向代理。')
        return
      }
      const delay = Math.min(30_000, 1000 * 2 ** this.failures * (document.hidden ? 3 : 1) * (0.75 + Math.random() * 0.5))
      this.retryTimer = setTimeout(() => this.retry(), delay)
      this.status('retrying', undefined, Date.now() + delay)
    }
  }

  private send(socket: WebSocket, method: string, params: object, timeout: number) {
    return new Promise<unknown>((resolve, reject) => {
      const id = ++this.nextId
      const frame = JSON.stringify({ jsonrpc: '2.0', id, method, params })
      if (new TextEncoder().encode(frame).length > MAX_FRAME) {
        reject(new Error('请求超过 16 MiB'))
        return
      }
      const timer = setTimeout(() => {
        this.pending.delete(id)
        reject(new Error('服务器响应超时'))
      }, timeout)
      this.pending.set(id, { resolve, reject, timer })
      try {
        socket.send(frame)
      } catch (error) {
        this.pending.delete(id)
        clearTimeout(timer)
        reject(error)
      }
    })
  }
}
