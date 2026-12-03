import type { Readable } from 'node:stream'
import { codes, isRecord, MAX_FRAME, RpcError } from './types.js'
import type { Id, SessionEvent } from './types.js'

type Write = (frame: string, callback?: (error?: Error | null) => void) => boolean
interface Pending {
  resolve: (value: unknown) => void
  reject: (error: unknown) => void
  signal?: AbortSignal
  abort: () => void
}

export async function* frames(input: Readable, limit = MAX_FRAME): AsyncGenerator<unknown> {
  const decoder = new TextDecoder('utf-8', { fatal: true })
  let pending = Buffer.alloc(0)
  let size = 0
  for await (const chunk of input as AsyncIterable<Buffer>) {
    let start = 0
    while (start < chunk.length) {
      const newline = chunk.indexOf(10, start)
      const part = chunk.subarray(start, newline < 0 ? chunk.length : newline)
      const length = size + part.length
      if (length > limit) throw new Error('输入帧超过长度上限')
      if (size || newline === -1) {
        if (length > pending.length) {
          const expanded = Buffer.allocUnsafe(Math.min(limit, Math.max(length, pending.length * 2, 8192)))
          pending.copy(expanded, 0, 0, size)
          pending = expanded
        }
        part.copy(pending, size)
      }
      if (newline === -1) {
        size = length
        break
      }
      if (length) {
        const text = decoder.decode(size ? pending.subarray(0, length) : part)
        if (text.trim()) yield JSON.parse(text)
      }
      size = 0
      start = newline + 1
    }
  }
  if (size) throw new Error('stdin 关闭时仍有未结束的协议帧')
}

export class Peer {
  private readonly pending = new Map<string, Pending>()
  private counter = 0
  private closed = false

  constructor(private readonly write: Write) {}

  async read(input: Readable, handle: (id: Id, method: string, params: unknown) => void) {
    for await (const frame of frames(input)) {
      if (this.closed) return
      if (!isRecord(frame) || frame.jsonrpc !== '2.0') throw new Error('无效的 JSON-RPC 2.0 帧')
      const { id, method } = frame
      if (typeof method === 'string') {
        if (typeof id === 'string' || typeof id === 'number') handle(id, method, frame.params)
      } else if (typeof id === 'string') {
        const pending = this.take(id)
        if (!pending) continue
        if (isRecord(frame.error) && typeof frame.error.code === 'number' && typeof frame.error.message === 'string') {
          pending.reject(new RpcError(frame.error.code, frame.error.message, frame.error.data))
        } else if ('result' in frame) pending.resolve(frame.result)
        else pending.reject(new RpcError(codes.internal, '无效的 banzi 应答'))
      }
    }
  }

  result(id: Id, result: unknown) { this.send({ id, result }) }

  error(id: Id, error: unknown) {
    const failure = error instanceof RpcError ? error : new RpcError(
      codes.internal, error instanceof Error ? error.message : String(error),
    )
    this.send({ id, error: { code: failure.code, message: failure.message.slice(0, 8192), data: failure.data } })
  }

  update(event: SessionEvent) { this.send({ method: 'session/update', params: { event } }) }

  request(method: string, params: unknown, signal?: AbortSignal): Promise<unknown> {
    if (this.closed || signal?.aborted) return Promise.reject(new RpcError(codes.cancelled, '本轮已取消'))
    const id = `pi-${++this.counter}`
    return new Promise((resolve, reject) => {
      const abort = () => this.take(id)?.reject(new RpcError(codes.cancelled, '本轮已取消'))
      this.pending.set(id, { resolve, reject, signal, abort })
      signal?.addEventListener('abort', abort, { once: true })
      try {
        this.send({ id, method, params })
      } catch (error) {
        this.take(id)?.reject(error)
      }
    })
  }

  close() {
    this.closed = true
    for (const id of this.pending.keys()) this.take(id)?.reject(new RpcError(codes.cancelled, '连接已关闭'))
  }

  flush() {
    return new Promise<void>((resolve, reject) => this.write('', error => error ? reject(error) : resolve()))
  }

  private take(id: string) {
    const request = this.pending.get(id)
    if (!request) return
    this.pending.delete(id)
    request.signal?.removeEventListener('abort', request.abort)
    return request
  }

  private send(fields: object) {
    if (this.closed) return
    const frame = JSON.stringify({ jsonrpc: '2.0', ...fields })
    if (Buffer.byteLength(frame) > MAX_FRAME) throw new RpcError(codes.invalid, '输出帧超过 16 MiB')
    this.write(frame + '\n')
  }
}
