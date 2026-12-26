import { RefreshCw } from 'lucide-react'
import { useEffect, useState } from 'react'
import type { Team } from '../protocol/types'
import { refreshTeams, rpc, useData } from '../store'
import { Button, Picker, namedOptions, explain } from './ui'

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
  const button = <Button className="reload-config" disabled={!ready || busy} onClick={reload} title="重载配置" aria-label={busy ? '正在重载' : '重载配置'}>
    <RefreshCw size={15} /><span>{busy ? '正在重载…' : '重载配置'}</span>
  </Button>
  return feedback ? button : <div className="row wrap">{button}{message && <span role="status">{message}</span>}</div>
}

export function PromptFiles({ team, ready, revision }: { team: Team; ready: boolean; revision: number }) {
  const [snapshot, setSnapshot] = useState<{ revision: number; text: string }>()
  const preview = snapshot?.revision === revision ? snapshot.text : ''
  const [member, setMember] = useState('superagent')
  async function showPreview() {
    setBusy(true)
    try { setSnapshot({ revision, text: await rpc<string>('prompts/preview', { team: team.name, member }) }) }
    catch (error) { setStatus(explain(error)) } finally { setBusy(false) }
  }
  const [file, setFile] = useState<{ scope: string; target: string; previous: string }>()
  const [text, setText] = useState('')
  const [status, setStatus] = useState('')
  const [busy, setBusy] = useState(false)
  useEffect(() => { setStatus('') }, [revision])
  async function open(scope: string, target: string) {
    setBusy(true)
    setStatus('')
    try {
      const previous = await rpc<string>('prompts/get', { scope, target })
      setFile({ scope, target, previous })
      setText(previous)
    } catch (error) { setStatus(explain(error)) } finally { setBusy(false) }
  }
  async function save() {
    if (!file) return
    setBusy(true)
    try {
      await rpc('prompts/save', { ...file, content: text })
      setFile({ ...file, previous: text })
      setSnapshot(undefined)
      setStatus('已保存。重载配置后，新会话将使用更新后的规则。')
    } catch (error) { setStatus(explain(error)) } finally { setBusy(false) }
  }
  const agents = [...new Set([...team.members.map(m => m.agent), ...(team.superagent ? [team.superagent] : [])])]
  const dirty = file && text !== file.previous
  return <details className="stack"><summary>编辑提示词与项目规则{dirty && <span className="badge warning">未保存</span>}</summary>
    <div className="row wrap"><Button disabled={!ready || busy || !!dirty} onClick={() => open('team', team.name)}>项目组规则</Button>
      {agents.map(agent => <Button key={agent} disabled={!ready || busy || !!dirty} onClick={() => open('agent', agent)}>{agent}</Button>)}</div>
    {file && <label className="stack">{file.target}<textarea rows={10} readOnly={busy} value={text} onChange={e => { setText(e.target.value); setStatus('') }} /></label>}
    {file && <div className="row"><Button disabled={!ready || busy || !dirty} onClick={save}>保存规则</Button>
      {dirty && <small className="muted">有未保存修改</small>}
      {dirty && <Button disabled={busy} onClick={() => setText(file.previous)}>撤销编辑</Button>}</div>}
    <div className="row wrap operation-field"><label>分派角色 <Picker label="分派角色" value={member} disabled={busy} change={value => { setMember(value); setSnapshot(undefined) }}
      options={namedOptions(['superagent', ...team.members.map(m => m.id)])} /></label>
      <Button disabled={!ready || busy} onClick={showPreview}>预览生效提示词</Button></div>
    <small className="muted">预览使用服务当前加载的规则。保存后需重载配置，新会话才会使用修改。</small>
    {preview && <div><p>{Array.from(preview).length} 个字符，约 {Math.ceil(new TextEncoder().encode(preview).length / 3)} 个 token（粗估）
      {member === 'superagent' && '。带队人按职责为任务看板上的卡片选择执行成员。'}</p><pre aria-label="分派提示词预览">{preview}</pre></div>}
    {status && <p role="status">{status}</p>}
  </details>
}

interface Catalog {
  items: { name: string; description: string; tags: string[] }[]
  selected: string[]
  skill_sources: string[]
  source_errors: { source: string; message: string }[]
}

export function SkillPicker({ team, ready, revision }: { team: Team; ready: boolean; revision: number }) {
  const [member, setMember] = useState('superagent')
  const [catalog, setCatalog] = useState<Catalog>()
  const [selected, setSelected] = useState<string[]>([])
  const [query, setQuery] = useState('')
  const [busy, setBusy] = useState(false)
  const [message, setMessage] = useState('')
  useEffect(() => { setMessage('') }, [revision])
  async function load(target: string) {
    if (changed && !window.confirm('放弃未保存的技能选择并重新读取？')) return
    setMember(target)
    setCatalog(undefined)
    setSelected([])
    setQuery('')
    setMessage('')
    setBusy(true)
    try {
      const result = await rpc<Catalog>('skills/catalog', { team: team.name, member: target })
      setCatalog(result)
      setSelected(result.selected)
    } catch (error) { setMessage(explain(error)) } finally { setBusy(false) }
  }
  async function save() {
    if (!catalog) return
    setBusy(true)
    try {
      await rpc('skills/save', { team: team.name, member, previous: catalog.selected, selected })
      setCatalog({ ...catalog, selected })
      setMessage('已保存技能选择。重载配置后，点击「同步技能」更新成员副本。')
    } catch (error) { setMessage(explain(error)) } finally { setBusy(false) }
  }
  const items = new Map(catalog?.items.map(item => [item.name, item]))
  const names = [...new Set([...items.keys(), ...(catalog?.selected ?? []), ...selected])]
  const failed = new Set(catalog?.source_errors.map(error => error.source))
  const unavailable = (name: string) => failed.has(name.split('/')[0])
  const allFailed = !!catalog?.skill_sources.length && catalog.skill_sources.every(source => failed.has(source))
  const saved = new Set(catalog?.selected)
  const changed = new Set(selected).size !== saved.size || selected.some(name => !saved.has(name))
  const filtered = names.filter(name => [name, items.get(name)?.description ?? '', ...(items.get(name)?.tags ?? [])]
    .some(v => v.toLowerCase().includes(query.trim().toLowerCase())))
  return <details className="stack"><summary>选配成员技能{changed && <span className="badge warning">未保存</span>}</summary>
    <div className="row wrap operation-field"><label>成员 <Picker label="成员" value={member} disabled={!ready || busy} change={value => void load(value)}
      options={namedOptions(['superagent', ...team.members.map(m => m.id)])} /></label>
      <Button disabled={!ready || busy} onClick={() => load(member)}>读取技能清单</Button></div>
    {catalog && <>
      {!!failed.size && <div className="notice warning" role="status">
        <strong>{allFailed ? '所有技能源加载失败' : '部分技能源加载失败'}，保留这些来源的原有选择。</strong>
        {catalog.source_errors.map(({source,message}) => <p key={source}>{source} · {message}</p>)}
      </div>}
      <label>筛选技能 <input value={query} onChange={e => setQuery(e.target.value)} placeholder="名称、简介或标签" /></label>
      <div className="row wrap">
        <span className="muted small">授权技能源 {catalog.skill_sources.join('、') || '无'} · 已保存 {saved.size} 项 · 当前选择 {selected.length} 项</span>
        {changed && <span className="badge warning">未保存</span>}
      </div>
      {!allFailed && !filtered.length && <p className="muted">{query ? '没有匹配的技能。' : '当前没有可选技能。'}</p>}
      {filtered.map(name =>
        <label className="row check-line" key={name}><input type="checkbox" checked={selected.includes(name)}
          disabled={busy || unavailable(name)} onChange={e => {
            setMessage('')
            setSelected(e.target.checked ? [...selected, name] : selected.filter(s => s !== name))
          }} />
          <span className="min-zero">
            <strong>{name}</strong>{saved.has(name) ? '（已保存）' : ''}{unavailable(name) && '（来源不可用）'}
            <small className="muted"> {[items.get(name)?.description, ...(items.get(name)?.tags ?? [])].filter(Boolean).join(' · ')}</small>
          </span>
        </label>)}
      <div className="row wrap">
        <Button disabled={!ready || busy || !changed} onClick={save}>保存技能选择</Button>
        {changed && <Button disabled={busy} onClick={() => setSelected(catalog.selected)}>撤销选择</Button>}
      </div></>}
    {message && <p role="status">{message}</p>}
  </details>
}

function ProposalDiff({ text }: { text: string }) {
  return <pre className="payload">{text.split('\n').map((line, index) =>
        <span key={index} className={line.startsWith('+') ? 'text-success' : line.startsWith('-') ? 'text-danger' : ''}>{line}{'\n'}</span>)}</pre>
}

interface SkillProposal {
  id: string; member: string; skill: string; target: string; kind: 'create' | 'update' | 'delete' | 'rename'
  status: 'pending' | 'approved' | 'rejected'; pushed?: boolean; push_error?: string
  baseline?: { commit: string; digest: string }; bundle_digest?: string; commit?: string; reason?: string
}

export function SkillProposals({ team, ready }: { team: string; ready: boolean }) {
  const [records, setRecords] = useState<SkillProposal[]>([])
  const [preview, setPreview] = useState<{ id: string; diff: string; truncated: boolean }>()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  async function inspect({ id, member }: SkillProposal) {
    setBusy(true)
    setError('')
    setPreview(undefined)
    try {
      const result = await rpc<{ diff: string; truncated: boolean }>('skills/proposals', { team, member, id })
      setPreview({ id, ...result })
    } catch (e) { setError(explain(e)) }
    finally { setBusy(false) }
  }
  async function refresh(proposal?: SkillProposal, accept?: boolean) {
    setBusy(true)
    setPreview(undefined)
    setError('')
    try {
      if (proposal) {
        const target = { team, member: proposal.member, id: proposal.id }
        if (accept === undefined) await rpc('skills/push', target)
        else await rpc('skills/decide', { ...target, accept, push: false })
      }
      setRecords(await rpc<SkillProposal[]>('skills/proposals', { team }))
    } catch (e) { setError(explain(e)) }
    finally { setBusy(false) }
  }
  useEffect(() => { if (ready) void refresh() }, [ready, team])
  return <details className="stack">
    <summary>技能提议 · 待审 {records.filter(p => p.status === 'pending').length}</summary>
    <Button disabled={!ready || busy} onClick={() => refresh()}>刷新提议</Button>
    {error && <p role="alert">{error}</p>}
    {!records.length && !busy && !error && <p className="muted">暂无技能提议</p>}
    {records.map(p => <section key={p.id} className="stack config-entry">
      <div className="row wrap"><strong>{p.member}</strong>
        <span className={'badge '+(['delete','rename'].includes(p.kind) ? 'danger' : 'muted')}>{{ create: '新建', update: '更新', delete: '删除', rename: '重命名' }[p.kind]}</span>
        <code>{p.skill}{p.target !== p.skill && ' → ' + p.target}</code>
        <span className="badge muted">{{ pending: '待审核', approved: p.pushed ? '已推送' : '已批准', rejected: '已驳回' }[p.status]}</span>
      </div>
      {p.status === 'pending' && ['delete','rename'].includes(p.kind) && <p className="danger">提交后 {p.skill} 将不再以原名提供，请核对仍在使用它的成员。</p>}
      {p.baseline && <small>原始提交 {p.baseline.commit} · 原包摘要 {p.baseline.digest}</small>}
      {p.bundle_digest && <small>提议包摘要 {p.bundle_digest}</small>}
      {p.reason && <p>{p.reason}</p>}
      {p.commit && <code>{p.commit}</code>}
      {p.push_error && <p role="alert">{p.push_error}</p>}
      {p.status === 'pending' && preview?.id === p.id && <>
        {preview.diff ? <ProposalDiff text={preview.diff} /> : <small>文件内容无变化</small>}
        {preview.truncated && <p role="alert">差异超过 256 KiB，仅显示开头部分。</p>}
      </>}
      {p.status === 'pending' && <div className="row wrap">
        <Button disabled={!ready || busy} onClick={() => preview?.id === p.id ? setPreview(undefined) : inspect(p)}>
          {preview?.id === p.id ? '收起差异' : '查看包差异'}
        </Button>
        <Button disabled={!ready || busy} onClick={() => refresh(p, true)}>批准并本地提交</Button>
        <Button disabled={!ready || busy} onClick={() => refresh(p, false)}>驳回</Button>
      </div>}
      {p.status === 'approved' && !p.pushed && <Button disabled={!ready || busy}
        onClick={() => { if (window.confirm(`将 ${p.skill} 的提交 ${p.commit} 推送到远端？`)) void refresh(p) }}>推送到远端</Button>}
    </section>)}
  </details>
}
