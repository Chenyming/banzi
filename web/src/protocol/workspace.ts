import type { Root, Session, TaskTree, Team } from './types'

export type WorkspaceRoot = Root & { branch?: string; key?: string }
export function teamRoots(team?: Team, tree?: TaskTree, direct?: Session): WorkspaceRoot[] {
  const roots: WorkspaceRoot[] = []
  if (direct?.role === 'direct' && direct.team === team?.name && direct.cwd) {
    roots.push({name:'直接对话 · '+direct.member, key:'direct:'+direct.id, path:direct.cwd})
  }
  if (tree) {
    for (const { id, member, cwd, branch } of tree.assignments) {
      if (cwd && branch) roots.push({ name: member + ' · ' + branch, path: cwd, branch, key: `member:${id}` })
    }
  }
  if (team?.repo) {
    const { path, branch } = team.repo
    roots.push({ name: '@repo · ' + branch + (tree ? '（基准只读）' : '（受管仓库 · 只读）'), path, key: '@repo' })
  }
  if (tree) roots.push({ name: '任务共享与产物', path: tree.task.task_dir, key: "task" })
  for (const { name, path, max_access } of team?.roots ?? []) {
    roots.push({ name: name + (max_access === 'write' ? '（可授权读写）' : '（只读）'), path, key: `root:${name}` })
  }
  return roots.filter((root, index) => roots.findIndex(item => item.path === root.path) === index)
}

export function locateFile(roots: WorkspaceRoot[], path: string) {
  const root = roots.filter(r => path === r.path || path.startsWith(r.path.replace(/\/$/, '') + '/'))
    .sort((a,b) => b.path.length - a.path.length)[0]
  if (!root) return
  const relative = path.slice(root.path.length).replace(/^\//, '')
  if (relative.split('/').some(part => part === '..' || part === '.')) return
  return { root, relative }
}

export function resolveFile(roots: WorkspaceRoot[], key: string, relative: string) {
  const root = roots.find(r => r.key === key)
  if (!root || relative.startsWith('/') || relative.split('/').some(part => part === '..' || part === '.')) return
  return { root, path: relative ? root.path.replace(/\/$/, '') + '/' + relative : undefined }
}
