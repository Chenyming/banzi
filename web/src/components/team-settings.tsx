import { RefreshCw } from 'lucide-react'
import { useEffect, useState } from 'react'
import type { ReloadOutcome } from '../config/App'
import { Instances, useInstances } from './role-instances'
import { refreshTeams, rpc, useData } from '../store'
import { Button, Modal, Problem, explain } from './ui'

export function ReloadConfig({ onReload, feedback }: { onReload?: () => void; feedback?: (message:string)=>void } = {}) {
  const ready = useData(s => s.connection.phase === 'ready')
  const [busy, setBusy] = useState(false)
  const [message, localMessage] = useState('')
  const setMessage = feedback ?? localMessage
  async function reload() {
    setBusy(true)
    setMessage('')
    try {
      const result = await rpc<{ ok: boolean; generation: number; error?: string; broken_teams: { team: string; errors: string[] }[] }>('daemon/reload')
      const broken = result.broken_teams.map(item => item.team + '：' + item.errors.join('、'))
      if (!result.ok) {
        setMessage(`重载失败，继续使用第 ${result.generation} 版。${result.error ?? ''}`)
        return
      }
      onReload?.()
      setMessage([`已加载配置，第 ${result.generation} 版`, ...broken].join('。'))
      await refreshTeams()
    } catch (error) { setMessage(explain(error)) }
    finally { setBusy(false) }
  }
  const button = <Button className="reload-config" disabled={!ready || busy} onClick={reload} title="重读配置" aria-label={busy ? '正在重读' : '重读配置'}>
    <RefreshCw size={15} /><span>{busy ? '正在重读…' : '重读配置'}</span>
  </Button>
  return feedback ? button : <div className="row wrap">{button}{message && <span role="status">{message}</span>}</div>
}

function RuleImpact({ team, member }: { team: string; member: string }) {
  const listing = useInstances(team, member, true)
  if (listing.error) return <Problem message={listing.error} retry={listing.refresh} />
  if (!listing.rows?.length) return null
  return <div className="stack role-line"><strong>{member}</strong><Instances listing={listing} /></div>
}

export function ProjectRules({ team, close }: {
  team: string; close: () => void
}) {
  const ready = useData(s => s.connection.phase === 'ready')
  const group = useData(s => s.teams.find(t => t.name === team))
  const [previous, remember] = useState<string>()
  const [content, edit] = useState('')
  const [error, fail] = useState<string>()
  const [message, report] = useState<string>()
  const [busy, run] = useState(false)
  const [written, mark] = useState(false)
  const [loaded, stamp] = useState<number>()
  const [revision, refresh] = useState(0)
  const dirty = previous !== undefined && content !== previous
  const canClose = () => !busy && (!dirty || window.confirm('放弃未保存的项目规则？'))
  useEffect(() => {
    let current = true
    fail(undefined)
    void rpc<string>('prompts/get', { scope: 'team', target: team }).then(value => {
      if (current) { remember(value); edit(value) }
    }).catch(err => { if (current) fail(explain(err)) })
    return () => { current = false }
  }, [team, revision])
  useEffect(() => {
    const leave = (event: Event) => { if (!canClose()) event.preventDefault() }
    const unload = (event: BeforeUnloadEvent) => { if (dirty || busy) { event.preventDefault(); event.returnValue = '' } }
    const shortcut = (event: KeyboardEvent) => {
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 's') {
        event.preventDefault()
        event.stopPropagation()
        if (!event.repeat && ready && dirty && !busy) void save()
      }
    }
    window.addEventListener('beforeunload', unload)
    window.addEventListener('banzi:leave-config', leave)
    window.addEventListener('keydown', shortcut, true)
    return () => {
      window.removeEventListener('beforeunload', unload)
      window.removeEventListener('banzi:leave-config', leave)
      window.removeEventListener('keydown', shortcut, true)
    }
  })
  async function save() {
    run(true)
    fail(undefined)
    stamp(undefined)
    let wrote = !dirty
    try {
      if (dirty) {
        await rpc('prompts/save', { scope: 'team', target: team, previous, content })
        wrote = true
        remember(content)
        mark(true)
      }
      report('已写入 meta/rules.md，正在重读配置…')
      const result = await rpc<ReloadOutcome>('daemon/reload')
      const broken = result.broken_teams.find(item => item.team === team)
      if (!result.ok || broken) {
        report('规则已写盘。' + (broken ? '本组配置异常。' : '服务仍在使用重读前的配置。'))
        fail(broken?.errors.join('、') || result.error)
      } else {
        stamp(result.generation)
        report('规则已写盘，配置已重读。新会话将使用最新配置，运行实例需单独重载。')
      }
    } catch (err) {
      report(wrote ? '规则已写盘，服务重读结果未确认。' : '未确认写盘，请核对文件。草稿已保留。')
      fail(explain(err))
    } finally { run(false) }
  }
  return <Modal title={team + ' · 项目规则'} close={() => { if (!busy) close() }} wide>
    <div className="stack">
      <p className="muted small">规则由本组带队人和执行成员共享。单独保存到 meta/rules.md，提交 Git 请前往资料工作树。</p>
      <textarea className="mono" rows={12} aria-label="项目规则" disabled={previous === undefined || busy}
        value={content} onChange={e => { edit(e.target.value); report(undefined) }} />
      <div className="row wrap">
        <Button disabled={busy || !ready} onClick={() => { if (canClose()) { refresh(n => n + 1); report(undefined); mark(false); stamp(undefined) } }}>重读文件</Button>
        <Button className="right" variant="primary" onClick={save} disabled={busy || !ready || (!dirty && (!written || !!loaded))}>
          {busy ? '正在保存…' : written && !dirty && !loaded ? '重新读取配置' : '保存规则并生效'}</Button>
      </div>
      {message && <p role="status">{message}</p>}
      <Problem message={error}/>
      {loaded && group?.ok && ['superagent', ...group.members.map(m => m.id)].map(member =>
        <RuleImpact key={member + '-' + loaded} team={team} member={member} />)}
    </div>
  </Modal>
}

export function EngineCheck() {
  const ready = useData(s => s.connection.phase === 'ready')
  const [busy, run] = useState(false)
  const [error, fail] = useState<string>()
  const [engines, list] = useState<Record<string, import('../protocol/types').EngineHealth>>()
  async function check() {
    run(true)
    fail(undefined)
    list(undefined)
    try {
      const result = await rpc<{ engines: Record<string, import('../protocol/types').EngineHealth> }>('teams/check')
      list(result.engines)
    } catch (err) { fail(explain(err)) }
    finally { run(false) }
  }
  return <section className="card padded stack engine-check">
    <div className="row wrap spread">
      <p className="muted small">检查服务已加载的引擎，草稿中的改动需先保存并生效。</p>
      <Button disabled={busy || !ready} onClick={check}>{busy ? '正在检查…' : '检查引擎'}</Button>
    </div>
    <Problem message={error} />
    {engines && Object.entries(engines).map(([name, health]) =>
      <div key={name} className="row wrap" role="status"><strong>{name}</strong>
        <span className={'badge ' + (health.ok ? 'success' : 'danger')}>{health.ok ? '可用' : '不可用'}</span>
        <small>{health.version} {health.problems.join('、')}</small>
      </div>)}
  </section>
}
