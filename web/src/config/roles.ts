import type { ModelInfo, SessionPolicy } from '../protocol/types'
import { ADAPTER_OPTIONS, asRecord, asString, asStringArray, tomlLiteral, type ConfigChange, type DocResponse, type DraftEdit, type PathPart } from './model'

export type EditorRequest = <T>(operation: string, params?: Record<string, unknown>) => Promise<T>
export type Fields = Record<string, unknown>
export type Position = 'superagent' | 'member' | 'memory_curator'
export interface RoleEntry {
  position: Position
  id: string
  label: string
  path: PathPart[]
  data: Fields
}

export function projectRoles(data: Fields): RoleEntry[] {
  const roles: RoleEntry[] = [{
    position: 'superagent', id: 'superagent', label: '带队人', path: ['superagent'], data: asRecord(data.superagent),
  }]
  if (Array.isArray(data.members)) data.members.forEach((raw, index) => {
    const member = asRecord(raw)
    const id = asString(member.id)
    roles.push({ position: 'member', id, label: asString(member.display_name) || id || '成员 #' + (index + 1),
      path: ['members', index], data: member })
  })
  if (data.memory_curator) roles.push({
    position: 'memory_curator', id: 'memory_curator', label: '记忆管理员', path: ['memory_curator'], data: asRecord(data.memory_curator),
  })
  return roles
}

// 以刚读取的项目文件定位成员，避免按运行时的数组下标误改其他角色。
export function sessionPolicyChange(doc: DocResponse, team: string, member: string, current: SessionPolicy, next: SessionPolicy): ConfigChange {
  if (!doc.exists || doc.error || doc.data?.name !== team) {
    throw new Error(doc.error || '项目配置已变化，请重读配置后核对。')
  }
  const matches = projectRoles(doc.data).filter(role => role.position === 'member' && role.id === member)
  if (matches.length !== 1 || (matches[0].data.session_policy ?? 'persistent') !== current) {
    throw new Error('成员或会话策略已变化，请重读配置后核对。')
  }
  return { path: [...matches[0].path, 'session_policy'], literal: tomlLiteral(next) }
}

export function modelQuery(engine_name: string, saved: Fields, member: string, global: Fields, revision = 0) {
  const team = asString(saved.name)
  const role = projectRoles(saved).find(role => role.id === member)
  const scoped = !!team && !!member && role?.data.engine === engine_name
  const params = scoped ? { engine_name, team, member } : { engine_name }
  const engine = asRecord(asRecord(global.engines)[engine_name])
  const authField = ADAPTER_OPTIONS.find(item => item.value === engine.adapter)?.authField
  const home = authField ? asRecord(global.auth)[authField] : undefined
  // 只在本地比较已保存的查询输入。凭据位置和角色选项不进入 RPC 参数。
  const key = JSON.stringify([params, engine, home, scoped ? role?.data.options : undefined, revision])
  return { params, key }
}

export interface ModelList { models: ModelInfo[]; supported: boolean }

// 同一编辑器中，相同参数的并发查询只启动一次。完成后释放，允许显式刷新。
const pendingModels = new WeakMap<EditorRequest, Map<string, Promise<ModelList>>>()
export function listModels(request: EditorRequest, { params, key }: ReturnType<typeof modelQuery>) {
  const pending = pendingModels.get(request) ?? new Map<string, Promise<ModelList>>()
  pendingModels.set(request, pending)
  const existing = pending.get(key)
  if (existing) return existing
  const query = request<ModelList>('models', params).finally(() => pending.delete(key))
  pending.set(key, query)
  return query
}

export function newMember(id: string, engine: string, from?: RoleEntry, otherProject = false): Fields {
  if (!from) return { id, engine, description: '' }
  // 跨项目只复制通用定义。空列表显式关闭记忆，避免在目标项目继承默认挂载。
  const role = otherProject ? {
    ...Object.fromEntries(Object.entries(from.data).filter(([key]) =>
      ['engine', 'model', 'mode', 'thinking', 'system_prompt', 'description', 'deny_tools', 'session_policy'].includes(key))),
    memory_blocks: [], allow_delegate: false,
  } : structuredClone(from.data)
  return { ...role, id, display_name: id, description: asString(from.data.description) }
}

export function changeSkills(role: RoleEntry, skill: string, kind: 'skills' | 'preload', checked: boolean): DraftEdit[] {
  const selected = asStringArray(role.data.skills)
  const preload = asStringArray(role.data.preload)
  const edit = (field: string, value: string[]) => ({ path: [...role.path, field], value, literal: tomlLiteral(value) })
  if (kind === 'preload' && checked && !selected.includes(skill)) return []
  const list = kind === 'skills' ? selected : preload
  const changes = [edit(kind, checked ? [...new Set([...list, skill])] : list.filter(item => item !== skill))]
  if (kind === 'skills' && !checked && preload.includes(skill)) {
    changes.push(edit('preload', preload.filter(item => item !== skill)))
  }
  return changes
}

// 改选只转移启用状态。新的包必须由用户单独选择是否预加载。
export function replaceSkill(role: RoleEntry, previous: string, next: string): DraftEdit[] {
  const selected = asStringArray(role.data.skills)
  const remaining = selected.filter(id => id !== previous)
  if (!next || next === previous || remaining.includes(next) || conflictingSkill(remaining, next)) return []
  const remove = changeSkills(role, previous, 'skills', false)
  const values = selected.includes(previous) ? selected.map(id => id === previous ? next : id) : [...remaining, next]
  return [{ path: [...role.path, 'skills'], value: values, literal: tomlLiteral(values) }, ...remove.slice(1)]
}

export function conflictingSkill(selected: string[], id: string) {
  return selected.find(item => item !== id && item.split('/').at(-1) === id.split('/').at(-1))
}

export type Scenario = Position | 'direct'
export const scenarios = { superagent: '带队人任务', member: '成员任务', direct: '直接对话', memory_curator: '记忆管理员' }
export interface RoleIssue { code: string; message: string; field?: string }
export interface RolePreview {
  system_prompt: string
  sections: { source: string; text: string }[]
  first_message: { text: string } | null
  capabilities: {
    engine: string; model: string | null; mode: string | null; thinking: string | null
    options: Fields; env_keys: string[]; tools: string[]; hooks: string[]; deny_actions: string[]; mcp: string[]
    skills: { skill: string; digest: string | null; channels: string[] }[]
    add_dirs: { path: string; access: string }[]; memory_blocks: string[]
  }
  issues: RoleIssue[]
  placeholders: { name: string; token: string }[]
}
export interface Instance {
  session: string
  scenario: Scenario
  task: string | null
  cycle: number | null
  turn: string | null
  assignment: string | null
  needs_reload: boolean | null
  changes: { field: string; before: string | null; after: string | null }[]
  issues: RoleIssue[]
  expected: string | null
}
export interface ReloadResult {
  session: string
  status: 'reloaded' | 'rejected' | 'start_failed'
  new_session?: string
  error?: { code: string; message: string }
}
