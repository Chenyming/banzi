import type { MemoryReference, TurnState } from '../protocol/types'

export type Target = { block: string; key?: string; entry_version?: string; commit?: string }
export type Binding = { url: string; branch: string }
export interface Sync {
  local?: string; remote?: string; synced?: string; error?: string; sync_state: string; failed: string[]
}
export interface Block {
  block: string; description: string; layer?: 'global' | 'team'; backend: 'directory' | 'git' | 'sqlite'
  readable: boolean; writable: boolean; propose: boolean; missing_rules: boolean; error?: string
  inject: 'index' | 'search_only'; shared: string[]; authority?: string; path?: string
  branch?: string; commit?: string; binding?: Binding; can_initialize?: boolean; sync?: Sync; pending?: string[]
  rules?: string; match_enabled?: boolean; match_version?: string; match_error?: string
}
export interface Catalog {
  blocks: Block[]; available: string[]; mounted: string[]
  matrix: { team: string; blocks: string[]; read_blocks?: string[]; propose_blocks?: string[] }[]
  registry: Pick<Block, 'block' | 'description' | 'backend' | 'writable'>[]
  curator?: { id: 'memory_curator'; engine: string; model: string | null; memory_blocks?: string[] | null } | null
  drafts: number; unresolved: string[]; revision: string; global_revision: string
}
export type Page<T> = { items: T[]; total: number; next_cursor: number | null; counts?: Record<string, number>; incomplete?: string[] }
export type Link = { block: string; key: string; title: string; banzi_archived: boolean }
export interface Entry extends Link {
  path: string; branch?: string; commit?: string; entry_version?: string; links?: Link[]; backlinks?: Link[]
}
export interface Hit extends Entry {
  scope?: string; tags: string[]; updated_at: string; snippet: string; too_large: boolean
}
export interface Document extends Entry {
  content: string; body: string; metadata?: { tags?: string[]; scope?: string }; shared: string[]
  history: string[]; writable: boolean
}
export type Review = { key: string; entry_version: string; checked?: string; verified?: string; reason?: string }
export type DraftRef = { proposal_id: string; expected_revision: number }
export type Operation = 'create' | 'revise' | 'deprecate' | 'rename' | 'restore'
export const operations: Record<Operation, string> = {
  create: '新建', revise: '修订', deprecate: '废弃', rename: '重命名', restore: '恢复',
}
export interface Candidate {
  operation: Operation; block: string; key?: string; from_key?: string; to_key?: string
  entry_version?: string; content?: string; scope?: string; tags?: string[]; uncertainties?: string[]
  evidence: string; public_evidence?: string; session?: string; messages?: number[]
}
export type Origin = {
  member?: string; task?: string; cycle?: number; session?: string; assignment?: string
  messages?: number[]; excerpts?: string[]
}
interface Manifest {
  proposal_id: string; revision: number; title: string; source: Origin; sources: DraftRef[]
  created_at: string; updated_at: string; status: 'pending' | 'closed' | 'discarded'
  entry_version?: string; writable?: boolean; sensitive?: boolean
}
export interface Summary extends Manifest {
  block: string; key: string; from_key?: string; operation: Operation; tags?: string[]; scope?: string
  uncertainties: number; evidence_chars: number; accepted_count?: number; conflict?: boolean
}
export interface Draft extends Manifest {
  candidate: Candidate; previous?: string; binding?: Binding; commit?: string; sync_error?: string
  original?: Draft; accepted: {
    revision: number; block: string; key: string; entry_version: string; commit: string
    at: string; candidate: string; push_state: string
  }[]
}
export type Range = { start: number; end: number }
export interface Comparison {
  previous?: string; latest?: string; draft: string; entry_version?: string; merged?: string
  conflicts: Range[]; changed: boolean
}
export interface Publication {
  block: string; branch: string; binding?: Binding; shared: string[]; parents: string[]
  files: { path: string; before?: string; after?: string; sensitive: boolean }[]; remote?: string
  message: string; author: string; committer: string; external: boolean
}
export type PrivateRecord = Pick<Draft, 'source' | 'revision' | 'created_at'> & {
  candidate: Pick<Candidate, 'evidence' | 'uncertainties'>
}
export interface PreviewItem {
  retained?: PrivateRecord
  proposal_id: string; revision: number; block: string; key: string; from_key?: string
  operation?: Operation; entry_version?: string; group?: string; sources?: DraftRef[]
  shared?: string[]; content?: string; previous?: string; diff?: string; publication?: Publication
  link_warnings?: { target: Target; unavailable_in: string[] }[]; reason?: string; message?: string
}
export interface Receipt {
  proposal_id: string; revision: number; block: string; key?: string; archived: boolean; commit?: string
  reason?: string; push_state: string; result: string
}
export type ArchivePreview = { items: PreviewItem[]; preview_token?: string }
export type Messages = { kind: 'messages'; session: string; messages: number[]; task?: string; cycle?: number }
export type Material = Messages
  | { kind: 'git_conflict'; block: string; local: string; remote: string; path: string; index: number }
  | { kind: 'summary'; task: string; cycle: number }
  | { kind: 'report'; task: string; cycle: number; assignment: string }
  | ({ kind: 'draft' | 'conflict'; task?: string; cycle?: number } & DraftRef)
export type Evidence = Target | Material
export type Picked = { value: Evidence; title: string }
export interface Handoff {
  target?: Target; scrollTop?: number; inbox?: { task: string; cycle: number }; materials?: Picked[]; draft?: Messages
}
export interface DreamItem extends Target {
  title: string; state: string; reason?: string; investigate?: boolean; insufficient?: boolean
}
export type Suggestion = { title: string; prompt: string; deliverables: string; refs: Target[] }
export interface Curator {
  session: string | null; configured: boolean; turn: TurnState; turn_id?: string; request_id?: string
  last_seq: number; stopping?: boolean; archive_error?: string; drafts?: DraftRef[]; suggestion?: Suggestion; suggestion_id?: string
  progress?: {
    total: number; checked: number; unchecked: number; changed_skipped: number
    insufficient: number; investigate: number; items: DreamItem[]
  }
}
export interface SendPreview {
  included: (Target & { title: string })[]; refs: Target[]; content: { type: 'text'; text: string }[]
  materials: Material[]; excluded: { source: string; index: number; reason: string }[]
  read_blocks: string[]; propose_blocks: string[]; authority: boolean; preview_token?: string
}
export type Filters = {
  query?: string; member?: string; task?: string; cycle?: number; prefix?: string
  key?: string; block?: string; after?: string; before?: string; status?: 'closed' | 'discarded'
  banzi_archived?: boolean
}

export function blockName(block: string) {
  return block.startsWith('team:') ? '项目记忆' : block.startsWith('tasks:') ? '任务记录' : block === 'global' ? '全局记忆' : block
}
export function version(value?: string) {
  return value?.replace(/^sha256:/, '').slice(0, 9) ?? '—'
}
export function refOf({ proposal_id, revision }: Pick<Manifest, 'proposal_id' | 'revision'>): DraftRef {
  return { proposal_id, expected_revision: revision }
}
export function targetOf({ block, key, entry_version }: Target): Target {
  return { block, key, entry_version }
}
export function readingKey({ block, key, commit }: Target) {
  return JSON.stringify([block, key, commit])
}
export function identity(value: Evidence) {
  if (!('kind' in value)) return JSON.stringify([value.block, value.key || ''])
  if ('proposal_id' in value) return JSON.stringify([value.kind, value.proposal_id])
  return JSON.stringify(value)
}
export function combine(current: Picked[], next: Picked[]) {
  // 追加跨页选择时锁定第一次选取的版本。要更新旧版本，须先移除再选择。
  const map = new Map(current.map(item => [identity(item.value), item]))
  for (const item of next) {
    const id = identity(item.value)
    if (!map.has(id)) map.set(id, item)
  }
  return [...map.values()]
}
export function selectRow(row: Summary | Hit): Picked {
  const value: Evidence = 'proposal_id' in row
    ? { kind: 'draft', ...refOf(row), task: row.source.task, cycle: row.source.cycle }
    : targetOf(row)
  return { value, title: row.title || row.key || row.block }
}
export function literal(target: Target) {
  const value = target.block + (target.key ? '/' + target.key : '')
  return '@memory:' + (/^[\p{L}\p{N}_.:/-]+$/u.test(value) ? value : '{' + value.replace(/[\\}]/g, '\\$&') + '}')
}
export function parseTarget(line: string): { block: string; key: string } {
  const value = line.startsWith('@memory:{') && line.endsWith('}')
    ? line.slice(9, -1).replace(/\\([\\}])/g, '$1') : line.replace(/^@memory:/, '')
  const [block, ...path] = value.split('/')
  return { block, key: path.join('/') }
}
export function parseRefs(text: string) {
  return text.split('\n').map(line => line.trim()).filter(Boolean).map(parseTarget)
}

// 相同条目的不同版本不能合并，不可用的匿名记录也不能据此推断是同一个目标。
export function referenceGroups(rows: MemoryReference[]) {
  const groups = new Map<string, MemoryReference[]>()
  rows.forEach((row, i) => {
    const id = row.block && (row.entry_version || row.kind !== 'entry')
      ? JSON.stringify([row.block, row.key, row.entry_version]) : String(i)
    const group = groups.get(id)
    if (group) group.push(row)
    else groups.set(id, [row])
  })
  return {
    rows: [...groups.values()],
    entries: [...groups.values()].filter(g => g[0].kind === 'entry' && g[0].block).length,
    blocks: new Set(rows.map(r => r.block).filter(Boolean)).size,
    unavailable: rows.filter(r => r.action === 'unavailable' || r.reason === 'delivery_uncertain' || r.reason === 'uncertain').length,
    unexpanded: [...groups.values()].filter(g => g.some(r => r.kind === 'entry' && r.reason === 'budget')
      && !g.some(r => r.coverage === 'excerpt' || r.coverage === 'full')).length,
    navigation: [...groups.values()].filter(g => g[0].kind !== 'entry' && g[0].block).length,
  }
}

export function browseParams(team: string, inbox: boolean, filters: Filters, cursor = 0) {
  const { query, block, member, task, cycle, status, key, after, before, prefix, banzi_archived } = filters
  const common = { team, block: block || undefined, member: member || undefined, task: task || undefined, cursor, limit: 30 }
  if (inbox) return {
    ...common, inspect: true, query: query?.trim() || undefined, cycle, status,
    block: status === 'discarded' ? undefined : common.block,
    key: status === 'discarded' ? undefined : key || undefined,
    after: after ? new Date(after).toISOString() : undefined, before: before ? new Date(before).toISOString() : undefined,
  }
  return { ...common, prefix: prefix?.trim() || undefined, query: query?.trim() ?? '', banzi_archived: !!banzi_archived }
}
export function relativeTime(value?: string) {
  if (!value) return ''
  const then = new Date(value)
  const minutes = Math.floor((Date.now() - then.getTime()) / 60000)
  if (!Number.isFinite(minutes)) return value
  if (minutes < 1) return '刚刚'
  if (minutes < 60) return minutes + ' 分钟前'
  if (minutes < 1440) return Math.floor(minutes / 60) + ' 小时前'
  if (minutes < 10080) return Math.floor(minutes / 1440) + ' 天前'
  return then.toLocaleDateString('zh-CN')
}
