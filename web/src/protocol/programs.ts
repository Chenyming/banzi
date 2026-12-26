export const hookLabels = {
  before_assignment_start: '开始分派前',
  before_assignment_done: '接受完成报告前',
  after_assignment_done: '分派完成后',
  after_assignment_failed: '分派失败后',
  after_assignment_cancelled: '分派取消后',
} as const

export type HookTrigger = keyof typeof hookLabels

export const hookOptions = Object.entries(hookLabels).map(([value, label]) => ({ value, label }))

export interface ProjectTool {
  path: string
  size: number
  executable: boolean
  shadows: boolean
}

export interface ProjectTools {
  path: string
  files: ProjectTool[]
  truncated: boolean
}

export interface ProjectToolFile extends Omit<ProjectTool, 'shadows'> {
  revision: string
  text?: string
}
