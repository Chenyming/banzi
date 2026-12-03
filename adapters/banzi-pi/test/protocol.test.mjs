import assert from 'node:assert/strict'
import { PassThrough, Readable } from 'node:stream'
import { test } from 'node:test'
import { frames, Peer } from '../dist/protocol.js'
import { MAX_FRAME } from '../dist/types.js'

test('逐字节处理 LF 分帧、拆分的 Unicode 和超限输入', async () => {
  const line = Buffer.from('{"text":"你好\u2028World"}\n')
  const input = Readable.from(Array.from(line, byte => Buffer.from([byte])))
  assert.deepEqual(await Array.fromAsync(frames(input, line.length - 1)), [{ text: '你好\u2028World' }])
  await assert.rejects(Array.fromAsync(frames(Readable.from([Buffer.alloc(MAX_FRAME + 1)]))), /上限/)
  await assert.rejects(Array.fromAsync(frames(Readable.from([Buffer.from([255, 10])]))), /UTF-8|encoded data/)
  await assert.rejects(Array.fromAsync(frames(Readable.from([Buffer.from('{}')]))), /未结束/)
})

test('出站请求并发匹配、取消和连接关闭', async () => {
  const writes = []
  const peer = new Peer(frame => writes.push(JSON.parse(frame)) > 0)
  const stream = new PassThrough()
  const reading = peer.read(stream, () => {})
  const cancel = new AbortController()
  const first = peer.request('session/permission', {}, cancel.signal)
  const second = peer.request('session/tool_call', {})
  const third = peer.request('session/tool_call', {})
  stream.write(JSON.stringify({ jsonrpc: '2.0', id: writes[1].id, result: { text: 'ok', is_error: false } }) + '\n')
  assert.equal((await second).text, 'ok')
  cancel.abort()
  await assert.rejects(first, { code: -32009 })
  peer.close()
  await assert.rejects(third, { code: -32009 })
  stream.end()
  await reading
})
