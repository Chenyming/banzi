import type { Attention, TaskTree } from './types'

export function pendingPermission(item: Attention) {
  return item.kind === 'permission' && !item.resolution
}

// 同一待办可能出现在多个快照中。保留实时更新，已解决记录不能被迟到的快照重新打开。
export function mergeTaskAttention(live: Record<string, Attention>, trees: Pick<TaskTree, 'attention' | 'approvals'>[]) {
  const merged = { ...live }
  for (const tree of trees) {
    for (const item of [...tree.attention, ...tree.approvals]) {
      if (!merged[item.id] || (item.resolution && !merged[item.id].resolution)) merged[item.id] = item
    }
  }
  return merged
}
