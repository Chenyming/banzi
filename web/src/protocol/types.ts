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

export interface Member {
  id: string
  description: string
  agent: string
  engine: string
  add_dirs: Record<string, 'read' | 'write'>
  role: 'memory_curator' | null
  tools: string[]
  capabilities: string[]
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
  superagent: string | null
  members: Member[]
  templates: string[]
  repo?: { url: string; branch: string; meta_branch: string; setup_hook?: string; commands: Record<string,string> } | null
  roots: Root[]
}

export type Driver = 'me' | 'collab' | 'superagent'

export interface Task {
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
  cost_usd: number
  created_at: string
  updated_at: string
  ended_at: string | null
  summary: string | null
}

export interface ToolRequest {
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
  mode: string | null
  workdir: string | null
  activity: string | null
  report: Report | null
  merged: boolean
  created_by?: string
  created_at: string
  started_at: string | null
  ended_at: string | null
  tool_requests: ToolRequest[]
}

export interface CapabilityRequest {
  envelope:{ summary:string; brief:string; done_criteria:string; result_format?:string; refs:string[]; target_hint?:string; kind?:string; source_snapshot?:string }
  id: string
  requester: string
  assignment: string | null
  capability: string
  args: unknown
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
  source_snapshot?: string | null
  result_format?: string | null
  continue_of?: string | null
  max_turns?: number | null
  max_minutes?: number | null
  key: string
  brief: string
  done_criteria: string
  member?: string | null
  request_id?: string | null
}

export interface TaskTree {
  board: {
    revision: number
    published: {card: BoardCard; version: number; curation_state?: string | null; curation_session?: string | null; assignment?: string; issue?: string; basis?: string}[]
    history: {card: BoardCard; version: number; curation_state?: string | null; curation_session?: string | null; assignment?: string}[]
    hold?: string
    reason?: string
    edit_blocked?: string | null
    session_policy?: "reuse" | "new"
  }
  deliveries: Delivery[]
  task: Task
  assignments: Assignment[]
  sessions: Session[]
  capability_requests: CapabilityRequest[]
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

export interface Settings { model?: string; mode?: string; thinking?: string }

export interface Session {
  id: string
  team: string
  member: string
  task: string | null
  assignment: string | null
  role: 'direct' | 'superagent' | 'member'
  status: 'active' | 'closed'
  reopen_blocked: boolean
  mode_reason?: string | null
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

export interface Usage {
  context_window?: number
  context_used?: number
  input_tokens: number
  output_tokens: number
  cost_usd?: number
}
export interface FileDiff { path: string; old_path?: string; patch?: string }
export interface ToolOrigin { kind: string; name: string; input?: unknown }
export type EventData =
  | { type: 'user_message'; text: string; attachments?: { name: string; path?: string }[] }
  | { type: 'assistant_delta' | 'thought_delta'; text: string }
  | ({ type: 'turn_started' | 'settings_changed' } & Settings)
  | { type: 'turn_completed'; reason: string; error?: string }
  | ({ type: 'tool_call_started'; call_id: string; title: string } & ToolOrigin)
  | {
    type: 'tool_call_updated'; call_id: string; status: string; origin?: ToolOrigin
    title?: string; output_delta?: string; diff?: FileDiff[]; result_summary?: string
    log_path?: string; exit_code?: number
  }
  | { type: 'usage_updated'; turn?: Usage; total?: Usage }
  | { type: 'plan_updated'; entries: { id: string; title: string; status: string }[] }
  | { type: 'attention_ref'; attention_id: string; kind: string; summary: string; status: string; resolution?: { by: string; at: string; choice: string } }
  | { type: 'assignment_brief'; assignment_id: string; brief: string; criteria?: string; result_format?: string; workdir: string; continue_of?: string }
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
  entries: { seq: number; ts: string; kind: string; actor: string; title: string; assignment: string | null; data?: unknown }[]
  turns: number
  tool_calls: number
  cost_usd: number | null
}

export interface SourceSnapshot {
  id: string
  source: string
  head: string
  tree: string
  paths: string[]
  verified_by: string[]
}
