import type { Root, Session, TaskTree, Team } from './types'

// 按任务汇总，切换成员或历史会话不应改变待处理投递的范围。
export function deliveryReviews({ deliveries, sessions }: Pick<TaskTree, 'deliveries' | 'sessions'>) {
  const pending = deliveries.filter(item => item.state === 'uncertain' || item.retry_allowed)
  const byId = new Map(sessions.map(session => [session.id, session]))
  return pending.flatMap(item => {
    const session = byId.get(item.session_id)
    const retry_allowed = item.retry_allowed && !!session && session.status !== 'closed'
    return item.state === 'uncertain' || retry_allowed ? [{ ...item, session, retry_allowed }] : []
  })
}

export type WorkspaceRoot = Root & { key?: string; max_access?: 'read' | 'write' }
export function teamRoots(team?: Team, tree?: TaskTree, direct?: Session): WorkspaceRoot[] {
  const roots: WorkspaceRoot[] = []
  if (direct?.role === 'direct' && !direct.task && direct.team === team?.name && direct.cwd) {
    roots.push({name:'直接对话 · '+direct.member, key:'direct:'+direct.id, path:direct.cwd})
  }
  if (tree?.task.workspace_mode === 'independent' && (!team || tree.task.team === team.name)) {
    roots.push({ name: '任务工作区 · ' + tree.task.id, path: tree.task.task_dir, key: 'task' })
  }
  if (team?.repo) {
    roots.push({ name: '公共资料 · main/public', path: team.repo.path, key: 'public', max_access: 'read' })
  }
  for (const { name, path, max_access } of team?.roots ?? []) {
    roots.push({ name, path, key: `root:${name}`, max_access })
  }
  return roots.filter((root, index) => roots.findIndex(item => item.path === root.path) === index)
}

export function locateFile(roots: WorkspaceRoot[], path: string) {
  const root = roots.filter(r => path === r.path || path.startsWith(r.path.replace(/\/$/, '') + '/'))
    .sort((a,b) => b.path.length - a.path.length)[0]
  if (!root) return
  const relative = path.slice(root.path.length).replace(/^\//, '')
  if (relative.split('/').some(part => part === '..' || part === '.' || part.toLowerCase() === '.git')) return
  return { root, relative }
}

export function resolveFile(roots: WorkspaceRoot[], key: string, relative: string) {
  const root = roots.find(r => r.key === key)
  if (!root || relative.startsWith('/') || relative.split('/').some(part => part === '..' || part === '.' || part.toLowerCase() === '.git')) return
  return { root, path: relative ? root.path.replace(/\/$/, '') + '/' + relative : undefined }
}

export type ProjectTab = 'members' | 'workspace' | 'roles'
export interface ProjectLocation {
  project?: ProjectTab
  view?: 'trees' | 'files'
  task?: string
  root?: string
  detail?: string
}
export interface Worktree {
  kind: 'main' | 'meta' | 'task'
  task?: string
  status?: string
  title?: string
  path?: string
  branch?: string
  head?: string
  committed_at?: string
  unborn?: boolean
  changed?: number
  tools_path?: string
  tools_changed?: number
  tools_error?: string
  error?: { code: string; message: string }
}
export interface WorktreePage { team: string; items: Worktree[]; next_before?: string }

export const finishedTree = (row: Worktree) => row.kind === 'task' && ['done', 'failed', 'cancelled'].includes(row.status ?? '')
export const pendingTree = (row: Worktree) => finishedTree(row) && (row.changed ?? 0) > 0

export function worktreeSummary(items: Worktree[], loaded: boolean) {
  const rows = [...new Map(items.map(item => [item.task ?? item.kind, item])).values()]
  const priority = (item: Worktree) => item.kind === 'main' ? 0 : item.kind === 'meta' ? 1 : pendingTree(item) ? 2 : 3
  rows.sort((a, b) => priority(a) - priority(b) || Number(b.task?.slice(2)) - Number(a.task?.slice(2)))
  const count = rows.filter(pendingTree).length
  const unknown = rows.filter(row => finishedTree(row) && row.changed == null).length
  return { rows, count, unknown, total: loaded && !unknown ? count : null }
}

export function fileLink(team: string, target: ProjectLocation) {
  if (!target.root) return '#/team/' + encodeURIComponent(team) + '/workspace/files'
  return '#/files/' + [team, target.task || '-', target.root, target.detail || '']
    .map(encodeURIComponent).join('/')
}
