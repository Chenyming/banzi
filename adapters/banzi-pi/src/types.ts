export type RecordValue = Record<string, unknown>
export type Id = number | string
export const PROTOCOL = 4
export const MAX_FRAME = 16 * 1024 * 1024

export const codes = {
  method: -32601, invalid: -32602, internal: -32603, version: -32001,
  missing: -32003, state: -32004, cancelled: -32009,
} as const

export class RpcError extends Error {
  constructor(readonly code: number, message: string, readonly data?: unknown) {
    super(message)
  }
}

export function isRecord(value: unknown): value is RecordValue {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}

export function requireRecord(value: unknown, field: string): RecordValue {
  if (!isRecord(value)) throw new RpcError(codes.invalid, `${field} 必须是对象`)
  return value
}

export type ToolAction =
  | { kind: 'read' | 'edit'; paths: string[] }
  | { kind: 'execute'; command: string }
  | { kind: 'search' | 'banzi_tool' | 'other' }

export type Mode = 'full-access' | 'default' | 'strict' | 'read-only'
export type Thinking = 'off' | 'minimal' | 'low' | 'medium' | 'high' | 'xhigh'
export type ToolStatus = 'running' | 'completed' | 'failed' | 'declined' | 'cancelled'
export type ToolKind = 'read' | 'edit' | 'command' | 'search' | 'banzi_tool' | 'other'
export interface ToolSpec { name: string; description: string; input_schema: RecordValue }
export interface Usage {
  input_tokens: number
  output_tokens: number
  cache_read_tokens?: number
  cache_write_tokens?: number
  context_used?: number
  context_window?: number
  cost_usd?: number
}
export type SessionEvent =
  | { type: 'assistant_delta' | 'thought_delta'; text: string }
  | { type: 'tool_call_started'; call_id: string; name: string; title: string; kind: ToolKind; input?: unknown }
  | { type: 'tool_call_updated'; call_id: string; status: ToolStatus; title?: string; output_delta?: string;
      diff?: { path: string; patch: string }[]; result_summary?: string; log_path?: string; exit_code?: number }
  | { type: 'usage_updated'; turn: Usage; total: Usage }
  | { type: 'settings_changed'; model?: string; thinking?: Thinking | null }

export interface StartSpec {
  cwd: string
  home: string
  add_dirs: { path: string; writable: boolean }[]
  system_prompt: string
  allow_tools: string[]
  deny_tools: string[]
  deny_actions: string[]
  permission_mode: Mode
  model?: string
  thinking?: Thinking
  options: Options
  max_turns?: number
  skill_dirs: string[]
  tools: ToolSpec[]
  resume?: { session_id: string; fork: boolean }
}

export interface Options {
  auth_home?: string
  openai_compatible_base_url?: string
  openai_compatible_api_key_env?: string
  openai_compatible_provider?: string
  auto_compaction: boolean
  auto_retry: boolean
  no_context_files: boolean
  builtin_tools: string[]
}

export type PromptBlock =
  | { type: 'text'; text: string }
  | { type: 'attachment'; kind: string; name: string; path?: string; mime_type?: string }

export interface PromptResult {
  stop_reason: 'end_turn' | 'max_turns' | 'cancelled'
  cost_usd?: number
}
