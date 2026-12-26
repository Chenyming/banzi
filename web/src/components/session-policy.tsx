import { useId, useState } from 'react'
import { toast } from 'sonner'
import type { ReloadOutcome } from '../config/App'
import type { Catalog, DocResponse } from '../config/model'
import { sessionPolicyChange } from '../config/roles'
import type { SessionPolicy, Team } from '../protocol/types'
import { configWritten, refreshTeams, rpc, useData } from '../store'
import { explain } from './ui'

export function SessionPolicyToggle({ team, member }: { team: string; member: string }) {
  const policy = (s: { teams: Team[] }) => s.teams.find(t => t.ok && t.name === team)?.members.find(m => m.id === member)?.session_policy
  const current = useData(policy)
  const ready = useData(s => s.connection.phase === 'ready')
  const [busy, setBusy] = useState(false)
  const hint = useId()

  async function save(next: SessionPolicy) {
    if (!ready || !current || busy || next === current) return
    const pending = useData.getState().pendingConfigFiles
    if (pending.length && !window.confirm('将一并重读已保存的配置，是否继续？\n' + pending.join('、'))) return
    setBusy(true)
    let saved = false
    try {
      const { team_files } = await rpc<Catalog>('config/index')
      if (!Object.hasOwn(team_files, team)) throw new Error('未找到项目配置，请重读配置后核对。')
      const file = team_files[team]
      const doc = await rpc<DocResponse>('config/read', { file })
      const change = sessionPolicyChange(doc, team, member, current, next)
      await rpc('config/save', { file, previous: doc.text, text: doc.text, changes: [change] })
      saved = true
      configWritten(file)
      const result = await rpc<ReloadOutcome>('daemon/reload')
      const broken = result.broken_teams.find(item => item.team === team)
      if (!result.ok || broken) throw new Error(broken?.errors.join('、') || result.error || '重读配置失败。')
      await refreshTeams()
      if (policy(useData.getState()) !== next) throw new Error('请重读配置并核对成员设置。')
      toast.success(member + (next === 'per_assignment' ? ' 后续每次分派将新建会话。' : ' 后续分派将复用会话。'))
    } catch (error) {
      toast.error((saved ? '会话策略已写盘，未确认生效。' : '会话策略保存失败。') + explain(error))
    } finally { setBusy(false) }
  }

  if (!current) return null
  return <div className="row wrap session-policy">
    <label className="toggle-label">
      <input type="checkbox" checked={current === 'per_assignment'} disabled={!ready || busy}
        aria-describedby={hint} onChange={e => void save(e.target.checked ? 'per_assignment' : 'persistent')} />
      每次分派新建会话
    </label>
    <span id={hint} className="muted">{busy ? '正在保存并重读…' : '仅影响本项目后续任务分派，当前会话不变'}</span>
  </div>
}
