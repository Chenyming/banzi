import { BookOpen, ChevronRight, FileText, History } from 'lucide-react'
import type { MemoryReference } from '../protocol/types'
import { blockName, referenceGroups, version, type Target } from './model'

const origins: Record<string, string> = {
  user_message: '用户指定', user_selection: '用户选择', system_prompt: '系统提示', project_rule: '项目规则',
  template: '模板', task: '任务引用', assignment: '分派', delegation: '委派', pinned: '固定参考',
  index: '索引', auto_match: '自动匹配', tool: '主动查阅', link: '关联查阅', dreaming: 'Dreaming',
}
const reasons: Record<string, string> = {
  archived: '条目已废弃', too_large: '正文过大', budget: '超出本轮预算', invalid: '引用格式无效',
  uncertain: '送达不确定', delivery_uncertain: '送达不确定', unavailable: '不可用',
}
function coverage(ref: MemoryReference) {
  const state = { matched: '仅候选', injected: '已投递', read: '已读取', unavailable: '不可用' }[ref.action]
  const extent = { none: '未提供正文', full: '全文', summary: '摘要', excerpt: `摘录 ${ref.start_char + 1}–${ref.start_char + ref.chars} 字` }[ref.coverage]
  return [(ref.reason && reasons[ref.reason]) || state, extent].join(' · ')
}

export function MemoryReferences({ entries, open }: { entries: MemoryReference[]; open: (target: Target) => void }) {
  const groups = referenceGroups(entries)
  if (!entries.length) return null
  return <details className="mem-refs">
    <summary><BookOpen size={14} />记忆参考 · {groups.entries} 条 · {groups.blocks} 个块
      {!!groups.unavailable && <span className="mem-warn"> · 异常 {groups.unavailable}</span>}</summary>
    {groups.rows.map((group, index) => {
      const ref = group[0]
      const sources = [...new Set(group.flatMap(g => g.origins.map(s => origins[s] ?? s)))]
      const merged = group.reduce((n, g) => n + g.deduplicated, 0)
      return <div key={index} className="mem-ref-row">
        {ref.block ? <button type="button" className="mem-nav" onClick={() => open({ block: ref.block!, key: ref.key, entry_version: ref.entry_version })}>
          <FileText size={14} /><span>{blockName(ref.block)}{ref.key && ' / ' + ref.key}</span><ChevronRight className="right" size={13} />
        </button> : <strong>不可用</strong>}
        <small>{sources.join('、')}{merged > 0 && ` · 合并 ${merged} 次`}</small>
        {group.length === 1 ? <small>{coverage(ref)}</small> : <details>
          <summary>{group.length} 次记录 · {coverage(group.at(-1)!)}</summary>
          {group.map((r, i) => <small key={i}>{r.origins.map(s => origins[s] ?? s).join('、')} · {coverage(r)} {r.call_id || r.delivery_id}</small>)}
        </details>}
        {ref.entry_version && <div className="row wrap"><code title={ref.entry_version}>{version(ref.entry_version)}</code>
          {ref.commit && ref.block && <button type="button" className="mem-link" onClick={() => open({
            block: ref.block!, key: ref.key, entry_version: ref.entry_version, commit: ref.commit,
          })}><History size={12} />查看当时版本</button>}</div>}
      </div>
    })}
    {groups.unexpanded > 0 && <small>受本轮预算限制，尚未展开 {groups.unexpanded} 条。点击条目可查阅，或请 Agent 用 memory_read 每批读取 1–5 条。</small>}
    {groups.navigation > 0 && <small>{groups.navigation} 项块或目录导航，未展开子条目。点击查看列表，按需继续读取。</small>}
  </details>
}
