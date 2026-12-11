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
  mode: string | null
  tools: string[]
  capabilities: string[]
  max_instances: number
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
  plan_approval: boolean
  plan_approved: boolean
  assignment_replay: boolean
  superagent_session: string | null
  task_dir: string
  plan_path: string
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
  after: string[]
  inputs: {from_assignment:string; artifact:string}[]
  id: string
  member: string
  instance: string | null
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
  created_at: string
  started_at: string | null
  ended_at: string | null
  tool_requests: ToolRequest[]
}

export interface CapabilityRequest {
  envelope:{ summary:string; brief:string; done_criteria:string; result_format?:string; refs:string[]; target_hint?:string; kind?:string }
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
  resolution?: { by: string; at: string; answer: Answer }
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

export interface TaskTree {
  deliveries: Delivery[]
  task: Task
  assignments: Assignment[]
  capability_requests: CapabilityRequest[]
  attention: Attention[]
  cursor: number
}

export interface Board {
  agents_running: number
  agents_max: number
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
  | { type: 'assignment_brief'; assignment_id: string; brief: string; criteria?: string; result_format?: string; workdir: string; plan_path: string; continue_of?: string }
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
