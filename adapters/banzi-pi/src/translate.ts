import type { AgentSessionEvent, SessionStats } from '@earendil-works/pi-coding-agent'
import { actionFor, titleFor, toolKind } from './normalize.js'
import { isRecord } from './types.js'
import type { SessionEvent, ToolStatus, Usage } from './types.js'

const TEXT_LIMIT = 512 * 1024

export function limitText(text: string, limit = TEXT_LIMIT): string {
  if (text.length <= limit) return text
  // 保持 UTF-16 代理对完整，避免生成 Rust JSON 无法读取的单独代理字符。
  const end = /[\uD800-\uDBFF]/.test(text.charAt(limit - 1)) ? limit - 1 : limit
  return text.slice(0, end) + '\n[输出已截断]'
}

export function outputDelta(previous: string, next: string): string | undefined {
  if (!next || previous === next) return
  if (next.startsWith(previous)) return limitText(next.slice(previous.length))
  return '\n[输出窗口已更新]\n' + limitText(next)
}

interface ToolCall { name: string; input: unknown; output: string; declined: boolean }
export interface TurnEvents {
  calls: Map<string, ToolCall>
  cancelled: boolean
}

function textOutput(input: unknown) {
  if (!isRecord(input) || !Array.isArray(input.content)) return ''
  return input.content.flatMap(item => isRecord(item) && item.type === 'text' && typeof item.text === 'string' ? [item.text] : []).join('\n')
}

export function translate(
  event: AgentSessionEvent, turn: TurnEvents, cwd: string, inBand: (name: string) => boolean,
): SessionEvent | undefined {
  switch (event.type) {
    case 'message_update': {
      const block = event.assistantMessageEvent
      if (block.type === 'text_delta' || block.type === 'thinking_delta') {
        if (!block.delta) return
        return { type: block.type === 'text_delta' ? 'assistant_delta' : 'thought_delta', text: limitText(block.delta) }
      }
      return
    }
    case 'tool_execution_start': {
      const { toolCallId: id, toolName: name, args } = event
      turn.calls.set(id, { name, input: args, output: '', declined: false })
      // JSON 转义可将一个字符扩至六字节，预留协议封装空间。
      const input = args !== undefined && JSON.stringify(args).length <= TEXT_LIMIT ? args : undefined
      return { type: 'tool_call_started', call_id: id, name, title: titleFor(name, args), kind: toolKind(name, inBand(name)), input }
    }
    case 'tool_execution_update':
    case 'tool_execution_end': {
      const call = turn.calls.get(event.toolCallId)
      const result = event.type === 'tool_execution_update' ? event.partialResult : event.result
      const next = textOutput(result)
      const delta = outputDelta(call?.output ?? '', next)
      const details: unknown = isRecord(result) ? result.details : undefined
      const log_path = isRecord(details) && typeof details.fullOutputPath === 'string' ? limitText(details.fullOutputPath, 4096) : undefined
      if (event.type === 'tool_execution_update') {
        if (call) call.output = next
        return delta || log_path ? { type: 'tool_call_updated', call_id: event.toolCallId, status: 'running', output_delta: delta, log_path } : undefined
      }
      turn.calls.delete(event.toolCallId)
      const status: ToolStatus = call?.declined ? 'declined' : turn.cancelled ? 'cancelled' : event.isError ? 'failed' : 'completed'
      const action = call && isRecord(call.input) ? actionFor(call.name, call.input, cwd) : undefined
      const diff = action?.kind === 'edit' && isRecord(details) && typeof details.patch === 'string'
        ? [{ path: action.paths[0], patch: limitText(details.patch) }] : undefined
      const exit_code = isRecord(details) && typeof details.exitCode === 'number' && Number.isInteger(details.exitCode) ? details.exitCode : undefined
      return { type: 'tool_call_updated', call_id: event.toolCallId, status, output_delta: delta,
        diff, log_path, exit_code, result_summary: next ? limitText(next, 500) : undefined }
    }
  }
}

export function usage(
  current: { input: number; output: number; cacheRead: number; cacheWrite?: number; cost: { total: number } },
  stats: SessionStats, costKnown: boolean, previous?: Usage,
): Extract<SessionEvent, { type: 'usage_updated' }> {
  const totals: Usage = {
    input_tokens: stats.tokens.input, output_tokens: stats.tokens.output, cache_read_tokens: stats.tokens.cacheRead, cache_write_tokens: stats.tokens.cacheWrite,
    context_used: stats.contextUsage?.tokens ?? undefined, context_window: stats.contextUsage?.contextWindow,
    cost_usd: costKnown || stats.cost > 0 ? stats.cost : undefined,
  }
  return { type: 'usage_updated',
    // 一个 prompt 可含多次工具往返。用量累加，窗口占用仅取最近一次快照。
    turn: {
      input_tokens: (previous?.input_tokens ?? 0) + current.input,
      output_tokens: (previous?.output_tokens ?? 0) + current.output,
      cache_read_tokens: (previous?.cache_read_tokens ?? 0) + current.cacheRead,
      cache_write_tokens: (previous?.cache_write_tokens ?? 0) + (current.cacheWrite ?? 0),
      context_used: totals.context_used, context_window: totals.context_window,
      cost_usd: costKnown ? (previous?.cost_usd ?? 0) + current.cost.total : previous?.cost_usd,
    },
    total: totals,
  }
}
