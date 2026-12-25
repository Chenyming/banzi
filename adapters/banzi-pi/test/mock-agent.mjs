import { randomUUID } from 'node:crypto'
import { createAssistantMessageEventStream } from '@earendil-works/pi-ai'
import { serve } from '../dist/bridge.js'

const zero = { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 }
const model = { id: 'local', name: 'Offline', reasoning: true, input: ['text', 'image'], cost: zero, contextWindow: 16384, maxTokens: 2048 }
const text = message => (Array.isArray(message?.content) ? message.content : []).filter(item => item.type === 'text').map(item => item.text).join('')

function offlineStream(model, context, options) {
  const stream = createAssistantMessageEventStream()
  const last = context.messages.at(-1)
  // 测试命令只取用户给出的指令。保留上下文中的动态记忆参考，供 history 断言核对。
  const instructions = text(last).split('\n\n# 记忆参考（', 1)[0].trimEnd()
  const elapsed = options?.signal
  const call = (name, args) => ({ type: 'toolCall', id: `mock-${randomUUID()}`, name, arguments: args })
  queueMicrotask(() => {
    const message = {
      role: 'assistant', content: [], api: model.api, provider: model.provider, model: model.id,
      usage: { input: 5, output: 3, cacheRead: 0, cacheWrite: 0, totalTokens: 8, cost: { ...zero, total: 0 } },
      stopReason: 'stop', timestamp: Date.now(),
    }
    stream.push({ type: 'start', partial: message })
    if (instructions === 'rate-limit') {
      message.stopReason = 'error'
      message.errorMessage = '429 Too Many Requests'
      stream.push({ type: 'error', reason: 'error', error: message })
      return
    }
    if (instructions === 'stream-wait') {
      const abort = () => {
        message.stopReason = 'aborted'
        stream.push({ type: 'error', reason: 'aborted', error: message })
      }
      if (elapsed?.aborted) abort()
      else elapsed?.addEventListener('abort', abort, { once: true })
      return
    }
    let tool
    if (instructions.startsWith('tool:')) {
      const [name, args] = instructions.slice(5).split(' ', 2)
      tool = call(name, args ? JSON.parse(instructions.slice(6 + name.length)) : {})
    }
    if (instructions === 'permission') tool = call('bash', { command: 'printf pi_perm_probe' })
    if (instructions === 'cancel') tool = call('bash', { command: 'sleep 30' })
    if (instructions === 'probe') tool = call('probe', {})
    if (tool) {
      message.content.push(tool)
      message.stopReason = 'toolUse'
      stream.push({ type: 'toolcall_end', contentIndex: 0, toolCall: tool, partial: message })
    } else {
      message.content.push({ type: 'thinking', thinking: '核对工作区' })
      stream.push({ type: 'thinking_delta', contentIndex: 0, delta: '核对工作区', partial: message })
      const contents = last?.role === 'toolResult' ? `${last.isError ? '错误' : '结果'}:${text(last)}`
        : instructions === 'tools' ? context.tools.map(item => item.name).join(',')
        : instructions === 'system' ? context.systemPrompt
        : instructions.endsWith('history') ? context.messages.filter(item => item.role === 'user').map(text).join('|')
        : instructions === 'images' ? `图片：${last.content.filter(item => item.type === 'image').length}`
        : '42'
      message.content.push({ type: 'text', text: contents })
      stream.push({ type: 'text_delta', contentIndex: 1, delta: contents, partial: message })
    }
    stream.push({ type: 'done', reason: message.stopReason, message })
  })
  return stream
}

await serve(!process.argv.includes('--no-permissions'), registry => {
  // 保证 stdout 重定向也覆盖依赖通过 console 打印的诊断。
  console.log('offline provider loaded')
  registry.registerProvider('offline', {
    baseUrl: 'http://127.0.0.1:1', apiKey: 'offline-only', api: 'banzi-pi-offline', streamSimple: offlineStream,
    models: [model, { ...model, id: 'plain', reasoning: false }],
  })
})
