import { pageFor, type GlobalTab } from './model'
import type { TeamTab } from './team-form'

interface ErrorTarget<T> {
  page: T
  name?: string
  index?: number
  program?: string
  label?: string
}

const basicFields = new Map([
  ['gateway.listen', '监听地址'], ['gateway.socket', '本机套接字'], ['gateway.public_url', '对外地址'],
  ['auth.codex_home', 'Codex 凭据目录'], ['auth.claude_home', 'Claude 凭据目录'],
  ['notify.ntfy_url', '通知地址'], ['records.raw_retention_days', '原始记录保留天数'],
])

// 从表名后读取一个完整的键，支持点分路径和带引号的表名。
function pathKey(rest: string) {
  const key = rest.match(/^(?:\.|\[)(?:"([^"]+)"|'([^']+)'|([A-Za-z0-9_-]+))/)
  return key?.[1] ?? key?.[2] ?? key?.[3]
}

// 检查接口返回文本。页签计数和定位必须使用同一套映射。
export function globalErrorTarget(message: string): ErrorTarget<GlobalTab> {
  // 引用错误里可能同时出现多个名称，优先识别发出引用的配置项。
  const source = message.match(/技能来源(?:名称无效[:：])?\s+([^\s:：]+)/)
  if (source) return { page: 'skills', name: source[1] }
  const block = message.match(/(?:记忆块(?:名称无效[:：])?|Git 记忆源)\s+([^\s:：，]+)/)
  if (block) return { page: 'memory', name: block[1] }
  if (message.includes('对外地址')) return { page: 'basic', label: '对外地址' }

  const path = /(?:^|[^\w./-])(memory\.blocks|gateway|auth|notify|records|engines|skill_sources|skills|mcp|memory|limits|policies|breakers|max_turns|max_cards)(?![\w-])/.exec(message)
  if (!path) return { page: 'basic' }
  const section = path[1]
  const key = pathKey(message.slice(path.index + path[0].length))
  if (section === 'memory.blocks') return { page: 'memory', name: key }
  if (section === 'max_turns' || section === 'max_cards') return { page: 'limits' }
  const page = pageFor(section)
  if (['engines', 'skill_sources', 'mcp'].includes(section)) return { page, name: key }
  return { page, label: basicFields.get(section + '.' + key) }
}

const itemFields = new Map([
  ['members.id', '成员 ID'], ['members.engine', '引擎'],
  ['members.description', '职责说明'], ['tools.name', '工具名'], ['tools.program', '执行程序'], ['hooks.program', '执行程序'], ['hooks.name', '钩子名'],
  ['hooks.trigger', '触发时机'], ['hooks.workdir', '命令工作目录'],
  ['tools.workdir', '命令工作目录'], ['tools.description', '用途说明'], ['tools.input_schema', '参数 Schema（JSON）'],
  ['templates.id', '模板标识'], ['templates.title', '模板标题'], ['templates.prompt', '任务提示词'],
])

export function teamErrorTarget(message: string): ErrorTarget<TeamTab> | undefined {
  // 无效 ID 本身可能为空或包含空格、冒号和配置路径，保留冒号后的原始值。
  const invalid = message.match(/成员\s+ID\s+无效\s*[:：]([^\r\n]*)/)
  if (invalid) return { page: 'members', name: invalid[1], label: '成员 ID' }
  if (/memory_curator|记忆管理员/.test(message)) return { page: 'members', name: 'memory_curator' }
  if (/superagent|带队人/.test(message)) return { page: 'members', name: 'superagent' }
  const directory = message.match(/(?:工具|钩子)\s+(\S+)\s+的 workdir/)
  if (directory) return { page: 'tools', name: directory[1], label: '命令工作目录' }
  const path = /(?:^|[^\w./-])(members|tools|hooks|roots|templates)(?![\w-])/.exec(message)
  if (path) {
    const page = (path[1] === 'hooks' ? 'tools' : path[1]) as TeamTab
    const rest = message.slice(path.index + path[0].length)
    // roots 是按名称索引的表。其余三组的 [0] 是数组下标，["0"] 仍是名称。
    const indexed = page !== 'roots' && rest.match(/^\[(\d+)\](?:\.(\w+))?/)
    if (indexed) {
      const index = Number(indexed[1])
      if (!Number.isSafeInteger(index)) return { page }
      return { page, index, ...(path[1] === 'hooks' ? { program: 'hooks' } : {}), label: itemFields.get(path[1] + '.' + indexed[2]) }
    }
    return { page, name: pathKey(rest) }
  }
  const labels = { 角色: 'members', 成员: 'members', 工具: 'tools', 钩子: 'tools', 外部目录: 'roots', 模板: 'templates' } as const
  const subject = message.match(/(角色|成员|工具|钩子|外部目录|模板)\s+([^\s:：]+)/)
  if (subject) return { page: labels[subject[1] as keyof typeof labels], name: subject[2] }
}
