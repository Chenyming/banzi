export interface Hello {
  server_id: string
  version: string
  protocol: number
  device: string
  capabilities: string[]
}

export interface Root {
  name: string
  path: string
}

export type SessionPolicy = 'persistent' | 'per_assignment'

export interface Member {
  id: string
  session_policy: SessionPolicy
  description: string
  display_name: string | null
  model: string | null
  engine: string
  add_dirs: Record<string, 'read' | 'write'>
  tools: string[]
  hooks: string[]
  allow_delegate: boolean
}

export interface EngineHealth {
  ok: boolean
  version: string | null
  problems: string[]
}

export interface Team {
  name: string
  ok: boolean
  errors: string[]
  superagent: { id: 'superagent'; engine: string; model: string | null } | null
  members: Member[]
  templates: string[]
  repo?: { path: string; url: string; branch: string; meta_branch: string } | null
  roots: (Root & { max_access: 'read' | 'write' })[]
}

export type Driver = 'me' | 'collab' | 'superagent'

export interface Quota { used: number; limit: number; remaining: number }
export interface ArchiveStatus { pending: boolean; warning: string | null; error: string | null }

export interface Task {
  cycle: number
  cycle_started_at: string
  workspace_mode: 'legacy' | 'independent'
  archive: ArchiveStatus
  memory?: { blocks?: string[] | null; refs: { block: string; key: string }[] } | null
  max_turns: number
  max_cards: number
  card_count: number
  hint_dispatch: boolean
  id: string
  team: string
  title: string
  driver: Driver
  state: string
  wait_reason: string | null
  recovery_pending?: boolean
  recovery_available?: boolean
  superagent_session: string | null
  task_dir: string
  cost_usd: number | null
  usage: TokenUsage | null
  created_at: string
  updated_at: string
  ended_at: string | null
  summary: string | null
}

export interface ToolRequest {
  trigger: import('./programs').HookTrigger | null
  program: string | null
  program_sha256: string | null
  error: string | null
  result: { message?: string; artifacts?: string[]; data?: unknown } | null
  id: string
  tool: string
  args: unknown
  state: string
  exit_code: number | null
  log_path: string | null
  started_at: string | null
  ended_at: string | null
}

export interface Report {
  status: string
  summary: string
  result?: unknown
  artifacts?: string[]
}

export interface Assignment {
  cycle: number
  unreported: boolean
  id: string
  member: string
  cwd: string | null
  session: string | null
  request: string | null
  state: string
  wait_reason: string | null
  brief: string
  done_criteria: string | null
  branch: string | null
  activity: string | null
  report: Report | null
  dispatch_method?: 'explicit' | 'target_hint'
  created_by?: string
  created_at: string
  started_at: string | null
  ended_at: string | null
  tool_requests: ToolRequest[]
}

export interface Delegation {
  cycle: number
  delivered: boolean
  envelope: { summary: string; brief: string; done_criteria?: string | null; refs: string[]; target_hint?: string; mode: 'assist' | 'handoff' }
  id: string
  requester: string
  created_at: string
  assignment: string | null
  state: string
  report: Report | null
  reason: string | null
}

export interface AttentionOption { id: string; label: string; desc?: string }
export interface Answer { option?: string; text?: string; updated_input?: unknown }

export interface Attention {
  id: string
  team: string | null
  task: string | null
  session: string | null
  assignment: string | null
  kind: string
  title: string
  payload: Record<string, unknown>
  options: AttentionOption[]
  created_at: string
  resolution?: { by: string; at: string; answer: Answer; reason?: 'resolved' | 'task_ended' | 'superseded' | 'session_ended' }
}

export interface Delivery {
  delivery_id: string
  session_id: string
  assignment_id?: string
  generation: number
  turn_id?: string
  state: 'pending' | 'queued' | 'in_flight' | 'acknowledged' | 'uncertain' | 'fenced'
  reason?: string
  preview: string
  retry_allowed: boolean
}

export interface BoardCard {
  continue_of?: string | null
  max_turns?: number | null
  key: string
  brief: string
  done_criteria: string
  member?: string | null
  request_id?: string | null
}

export interface TaskTree {
  requirements: { cycle: number; created_at: string; text: string; done_criteria: string | null }[]
  completion_history: { cycle: number; started_at: string; ended_at: string | null; summary: string | null; event_seq: number | null; deliverables: string[] }[]
  reopen_preview?: { blocked: string | null; cards: Quota; tools: Record<string, Quota>; uncertain: number } | null
  eligible_members: string[]
  approvals: Attention[]
  board: {
    paused: boolean
    preparing: string[]
    controls: {card:string; paused:boolean; released:boolean; brief:string|null; done_criteria:string|null; changed_at:string}[]
    phases: {card:string; state:string; at:string}[]
    revision: number
    published: {cycle: number; card: BoardCard; version: number; assignment?: string; issue?: string; basis?: string}[]
    history: {cycle: number; card: BoardCard; version: number; assignment?: string}[]
    hold?: string
    reason?: string
    edit_blocked?: string | null
  }
  deliveries: Delivery[]
  task: Task
  assignments: Assignment[]
  sessions: Session[]
  delegations: Delegation[]
  attention: Attention[]
  cursor: number
}

export interface Board {
  agents_running: number
  running: TaskTree[]
  queued: Task[]
  recent: Task[]
  teams: string[]
  direct_sessions: number
  cursor: number
}

export interface ModelInfo {
  id: string
  label?: string
  thinking_levels?: string[] | null
  context_window?: number
  max_output_tokens?: number
}

export interface Settings { model?: string; mode?: string; thinking?: string | null }

export interface Session {
  cycle: number | null
  id: string
  team: string
  member: string
  task: string | null
  assignment: string | null
  role: 'direct' | 'superagent' | 'member'
  input_blocked?: string | null
  status: 'active' | 'dormant' | 'closed'
  reopen_blocked: boolean
  mode_reason?: string | null
  permission_modes?: string[]
  driver: Driver | null
  taken_over: boolean
  title: string
  cwd: string
  settings: Settings
  capabilities?: {
    set_model: boolean
    set_mode: boolean
    set_thinking: boolean
    cancel: boolean
    resume: boolean
    fork: boolean
  }
  activity: string | null
  turn: TurnState
  last_seq: number
  updated_at: string
}

export type TurnState = 'idle' | 'running' | 'waiting_for_input'
export interface TurnNotice { session: string; state: TurnState; stop_reason?: string; error?: string }

export interface TokenUsage {
  uncached_input_tokens: number
  output_tokens: number
  cache_read_tokens: number
  reference_cost_usd: number
}

export interface Usage {
  context_window?: number
  context_used?: number
  input_tokens: number
  output_tokens: number
  cache_read_tokens?: number
  input_includes_cache_read?: boolean
  cache_write_tokens?: number
  reference_cost_usd?: number
  reasoning_tokens?: number
  cost_usd?: number
}
export interface FileDiff { path: string; old_path?: string; patch?: string }
export interface ToolOrigin { kind: string; name: string; input?: unknown }
export interface MemoryReference {
  type: 'memory_reference'; kind: string; block?: string; key?: string; entry_version?: string
  delivery_id?: string; call_id?: string; commit?: string; origins: string[]; deduplicated: number
  action: 'matched' | 'injected' | 'read' | 'unavailable'; reason?: string
  coverage: 'none' | 'summary' | 'excerpt' | 'full'; start_char: number; chars: number
}

export type EventData =
  | MemoryReference
  | { type: 'user_message'; text: string; attachments?: { name: string; path?: string }[] }
  | { type: 'assistant_delta' | 'thought_delta'; text: string }
  | ({ type: 'turn_started' | 'settings_changed' } & Settings)
  | { type: 'turn_completed'; reason: string; error?: string; cost_usd?: number; session_cost_usd?: number; usage?: TokenUsage; session_usage?: TokenUsage }
  | ({ type: 'tool_call_started'; call_id: string; title: string } & ToolOrigin)
  | {
    type: 'tool_call_updated'; call_id: string; status: string; origin?: ToolOrigin
    title?: string; output_delta?: string; diff?: FileDiff[]; result_summary?: string
    log_path?: string; exit_code?: number
  }
  | { type: 'usage_updated'; turn?: Usage; total?: Usage }
  | { type: 'plan_updated'; entries: { id: string; title: string; status: string }[] }
  | { type: 'attention_ref'; attention_id: string; kind: string; summary: string; status: string; resolution?: { by: string; at: string; choice: string } }
  | { type: 'assignment_brief'; assignment_id: string; brief: string; criteria?: string; workdir: string; continue_of?: string }
  | ({ type: 'member_report'; assignment_id: string } & Report)
  | { type: 'delegate_envelope_updated'; request_id: string; kind?: string; from_member:string; from_assignment:string; refs:string[]; artifacts:string[]; status: string; executor_member?: string; executor_assignment?: string; summary?: string; log_path?: string }
  | ({ type: 'delivery_state_changed' } & Delivery)
  | { type: 'unknown' }

export interface SessionEvent {
  session: string
  seq: number
  ts: string
  source: 'me' | 'superagent' | 'system' | 'agent'
  assignment?: string
  turn_id?: string
  event: EventData
}

export interface History { entries: SessionEvent[]; before: number | null }
export interface Directory {
  path: string
  entries: { name: string; path: string; directory: boolean; symlink: boolean; size?: number }[]
  truncated: boolean
}
export interface FilePage { path: string; content: string; offset: number; next_offset: number; size: number; truncated: boolean }
export interface Trace {
  entries: { cycle: number; seq: number; ts: string; kind: string; actor: string; title: string; assignment: string | null; data?: unknown }[]
  turns: number
  tool_calls: number
  cost_usd: number | null
  usage: TokenUsage | null
}
