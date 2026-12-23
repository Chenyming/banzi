import type { ModelInfo } from '../protocol/types'

export type PathPart = string | number

export interface ConfigChange {
  path: PathPart[]
  literal: string | null
}

export type FileKind = 'global' | 'team' | 'blueprint' | 'template'

export interface Catalog {
  version: string
  directory: string
  files: string[]
  team_files: Record<string, string>
}

export interface CheckResult {
  ok: boolean
  errors: string[]
}

export interface ModelCacheEntry {
  status: 'idle' | 'loading' | 'ready' | 'error'
  supported: boolean
  models: ModelInfo[]
  error?: string
}

export function modelCacheKey(engine: Record<string, unknown>, authHome?: string): string {
  return JSON.stringify({
    adapter: typeof engine.adapter === 'string' ? engine.adapter : '',
    command: typeof engine.command === 'string' ? engine.command : null,
    args: Array.isArray(engine.args) ? engine.args : [],
    version: typeof engine.version === 'string' ? engine.version : null,
    authHome: authHome?.trim() || null,
  })
}

export const ADAPTERS_WITH_MODEL_QUERY = new Set([
  'pi',
  'codex-app-server',
  'agy-headless',
  'external',
])

export interface DocResponse {
  text: string
  data?: Record<string, unknown>
  error?: string
  exists?: boolean
  check?: CheckResult
}

export const FILE_TYPE_NAMES: Record<FileKind, string> = {
  global: '全局配置',
  team: '项目组',
  blueprint: '项目组模板',
  template: '任务模板',
}

export const ADAPTER_OPTIONS = [
  { value: 'pi', label: '内置 Pi 运行环境' },
  { value: 'codex-app-server', label: 'Codex' },
  { value: 'agy-headless', label: 'Antigravity CLI' },
  { value: 'fake', label: '内置演示/测试引擎' },
  { value: 'external', label: '自定义外置适配器' },
  { value: 'claude-headless', label: 'Claude（预留）' },
]

export const MODE_SUGGESTIONS: Record<string, string[]> = {
  pi: ['full-access', 'default', 'strict', 'read-only'],
  'agy-headless': ['full-access', 'accept-edits', 'auto', 'plan'],
  'codex-app-server': ['full-access', 'workspace-write', 'read-only'],
}

export const PI_BUILTIN_TOOLS = ['read', 'bash', 'edit', 'write', 'grep', 'find', 'ls']

export const POLICY_LABELS = {
  read: '读取文件',
  search: '搜索与列出目录',
  edit: '编辑工作目录内的文件',
  registered_commands: '执行已登记的命令',
  'git push': '推送 Git 提交',
  network_write: '网络写入',
  delete_outside_workdir: '写入或删除工作目录外的文件',
  other: '其他操作',
}
export const POLICY_CATEGORIES = Object.keys(POLICY_LABELS)

export const DEFAULT_WORKTREE_POLICY = {
  allow: ['read', 'search', 'edit', 'registered_commands'],
  ask: ['git push', 'network_write', 'delete_outside_workdir'],
}

// 仅在整张策略表缺省时应用默认值。显式表内缺少的数组为空，保留手写类别。
export function worktreePolicy(value: unknown) {
  if (!isRecord(value)) return DEFAULT_WORKTREE_POLICY
  return { allow: asStringArray(value.allow), ask: asStringArray(value.ask) }
}

export function setPolicyChecked(values: string[], category: string, checked: boolean) {
  if (!checked) return values.filter(value => value !== category)
  return values.includes(category) ? values : [...values, category]
}

export const DEFAULT_BREAKERS = {
  member_crash: { count: 3, window_minutes: 10 },
  tool_failures: { count: 3, window_minutes: 30 },
}

export const DEFAULT_LIMITS = {
  idle_timeout_minutes: 30,
  max_turns: 50,
  max_cards: 20,
  hint_dispatch: false,
}

export function typeOfFile(file: string): FileKind {
  if (file === 'config.toml') return 'global'
  if (file.startsWith('team-templates/')) return 'blueprint'
  if (file.includes('.templates.d/')) return 'template'
  return 'team'
}

export function fileStem(file: string): string {
  const name = file.split('/').at(-1) ?? file
  return name.endsWith('.toml') ? name.slice(0, -5) : name
}

export function fileLabel(file: string): string {
  const kind = typeOfFile(file)
  if (kind === 'global') return 'config.toml'
  if (kind === 'template') return `${file.split('/')[1].slice(0, -12)} / ${fileStem(file)}`
  return fileStem(file)
}

export function templateOwner(file: string): string {
  return file.split('/')[1]?.slice(0, -12) ?? ''
}

export function tomlLiteral(value: unknown): string {
  if (value === null || value === undefined) {
    throw new Error('TOML 值不能为空，可移除字段以使用默认值')
  }
  if (typeof value === 'number' && !Number.isFinite(value)) {
    throw new Error('TOML 数字必须是有限数值')
  }
  if (Array.isArray(value)) {
    return `[${value.map(tomlLiteral).join(', ')}]`
  }
  if (typeof value === 'object') {
    const entries = Object.entries(value as Record<string, unknown>).map(
      ([k, v]) => `${JSON.stringify(k)} = ${tomlLiteral(v)}`,
    )
    return `{${entries.join(', ')}}`
  }
  return JSON.stringify(value)
}

export function isRecord(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}

export function asRecord(value: unknown): Record<string, unknown> {
  return isRecord(value) ? value : {}
}

export function asString(value: unknown): string {
  return typeof value === 'string' ? value : ''
}

export function asStringArray(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((item): item is string => typeof item === 'string') : []
}

export function hasOwnPath(root: unknown, path: PathPart[]): boolean {
  let cursor: unknown = root
  for (const part of path) {
    if (typeof part === 'number') {
      if (!Array.isArray(cursor) || part < 0 || part >= cursor.length) return false
      cursor = cursor[part]
    } else {
      if (!isRecord(cursor) || !Object.hasOwn(cursor, part)) return false
      cursor = cursor[part]
    }
  }
  return true
}

export function getAtPath(root: unknown, path: PathPart[]): unknown {
  let cursor: unknown = root
  for (const part of path) {
    if (typeof part === 'number') {
      if (!Array.isArray(cursor)) return undefined
      cursor = cursor[part]
    } else {
      if (!isRecord(cursor) || !Object.hasOwn(cursor, part)) return undefined
      cursor = cursor[part]
    }
  }
  return cursor
}

function samePath(a: PathPart[], b: PathPart[]): boolean {
  return a.length === b.length && a.every((part, i) => part === b[i])
}

export function setAtPath(
  root: Record<string, unknown>,
  path: PathPart[],
  value: unknown,
  remove: boolean,
): Record<string, unknown> {
  if (!path.length) return root
  const update = (node: unknown, depth: number): unknown => {
    const part = path[depth]
    const last = depth === path.length - 1
    if (typeof part === 'number') {
      const next = Array.isArray(node) ? [...node] : []
      if (last) {
        if (remove) next.splice(part, 1)
        else next[part] = value
      } else {
        next[part] = update(next[part], depth + 1)
      }
      return next
    }
    const next: Record<string, unknown> = isRecord(node) ? { ...node } : {}
    if (last) {
      if (remove) delete next[part]
      else next[part] = value
    } else {
      const child = Object.hasOwn(next, part) ? next[part] : undefined
      next[part] = update(child, depth + 1)
    }
    return next
  }
  return update(root, 0) as Record<string, unknown>
}

export interface DraftEdit {
  path: PathPart[]
  value: unknown
  literal: string | null
}

export function applyDraftEdit(
  data: Record<string, unknown>,
  changes: ConfigChange[],
  edit: DraftEdit,
): { data: Record<string, unknown>; changes: ConfigChange[] } {
  const nextData = setAtPath(data, edit.path, edit.value, edit.literal === null)
  const nextChanges = [...changes]
  const last = nextChanges.at(-1)
  if (edit.literal !== null && last && last.literal !== null && samePath(last.path, edit.path)) {
    nextChanges[nextChanges.length - 1] = { path: [...edit.path], literal: edit.literal }
  } else {
    nextChanges.push({ path: [...edit.path], literal: edit.literal })
  }
  return { data: nextData, changes: nextChanges }
}

export function applyDraftBatch(
  data: Record<string, unknown>,
  changes: ConfigChange[],
  edits: DraftEdit[],
): { data: Record<string, unknown>; changes: ConfigChange[] } {
  return edits.reduce((acc, edit) => applyDraftEdit(acc.data, acc.changes, edit), { data, changes })
}

export type ChangeFn = (path: PathPart[], value: unknown, rawLiteral: string | null) => void
export type BatchChangeFn = (edits: DraftEdit[]) => void

// 只替换原组专属的挂载名。省略、显式空列表和自定义块各有不同含义。
export function copiedMemoryChanges(source: Record<string, unknown>, name: string): ConfigChange[] {
  const owner = asString(source.name)
  const blocks = asRecord(source.memory).blocks
  if (!owner || !Array.isArray(blocks)) return []
  return blocks.flatMap((block, index) => {
    if (block !== `team:${owner}` && block !== `tasks:${owner}`) return []
    return [{ path: ['memory', 'blocks', index], literal: tomlLiteral(block.split(':')[0] + ':' + name) }]
  })
}

export function teamRoles(team: Record<string, unknown>, global: Record<string, unknown>) {
  const defaultLead = asString(asRecord(global.superagent).agent)
  const lead = asString(asRecord(team.superagent).agent) || defaultLead
  return { defaultLead, lead }
}

export function skillChoices(position: Record<string, unknown>) {
  return [...new Set(asStringArray(position.skills))]
}

export function configFile(id?: string) {
  return id && id !== '@global' ? `teams/${id}.toml` : 'config.toml'
}

export const globalPages = {
  basic: '基础与服务', engines: '引擎', agents: 'Agent',
  skills: '技能', mcp: 'MCP', memory: '记忆', limits: '限额与策略',
}
export type GlobalTab = keyof typeof globalPages
export function pageFor(section: string): GlobalTab {
  if (['agents','superagent'].includes(section)) return 'agents'
  if (['skills','skill_sources'].includes(section)) return 'skills'
  if (['limits','policies','breakers'].includes(section)) return 'limits'
  if (section === 'engines' || section === 'mcp' || section === 'memory') return section
  return 'basic'
}

export type CuratorGroup = { name: string; members: {id: string; role?: string | null}[] }
export function sharedCurators(groups: CuratorGroup[]) {
  const lists = groups.map(g => new Set(g.members.filter(m => m.role === 'memory_curator').map(m => m.id)))
  return [...lists[0] ?? []].filter(id => lists.every(ids => ids.has(id)))
}

export interface MemoryMounts {
  blocks: Record<string, CuratorGroup[]>
  errors: { file: string; message: string }[]
}

export async function loadMemoryMounts(catalog: Catalog, read: (file: string) => Promise<DocResponse>): Promise<MemoryMounts> {
  const blocks: MemoryMounts['blocks'] = Object.create(null)
  const errors: MemoryMounts['errors'] = []
  const files = Object.entries(catalog.team_files)
  const indexed = new Set(Object.values(catalog.team_files))
  for (const file of catalog.files) {
    if (typeOfFile(file) === 'team' && !indexed.has(file)) {
      errors.push({ file, message: '未能建立项目组索引，请检查文件内容和项目组名称' })
    }
  }
  const results = await Promise.allSettled(files.map(async ([name, file]) => {
    const { data, error, exists } = await read(file)
    if (error || !data || exists === false || data.name !== name) throw new Error('无法读取项目组或名称已变更')
    const entries = data.members ?? []
    if (!Array.isArray(entries)) throw new Error('成员列表格式错误')
    const members = entries.map(entry => {
      const { id, role } = asRecord(entry)
      if (typeof id !== 'string' || !id.trim() || (role != null && typeof role !== 'string')) {
        throw new Error('成员 ID 或岗位格式错误')
      }
      return { id, role: asString(role) }
    })
    const memory = data.memory ?? {}
    if (!isRecord(memory)) throw new Error('记忆挂载格式错误')
    const mounted = memory.blocks ?? []
    if (!Array.isArray(mounted) || mounted.some(id => typeof id !== 'string')) throw new Error('记忆块列表格式错误')
    return { group: { name, members }, mounted: new Set(asStringArray(mounted)) }
  }))
  results.forEach((result, i) => {
    if (result.status === 'rejected') {
      errors.push({ file: files[i][1], message: result.reason instanceof Error ? result.reason.message : '读取失败' })
      return
    }
    for (const block of result.value.mounted) (blocks[block] ??= []).push(result.value.group)
  })
  return { blocks, errors }
}
