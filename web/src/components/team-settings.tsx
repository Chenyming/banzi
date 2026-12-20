import { useEffect, useState } from 'react'
import type { Team } from '../protocol/types'
import { refreshTeams, rpc, useData } from '../store'
import { Button, explain } from './ui'

export function ReloadConfig({ onReload }: { onReload?: () => void } = {}) {
  const ready = useData(s => s.connection.phase === 'ready')
  const [busy, setBusy] = useState(false)
  const [message, setMessage] = useState('')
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
  return <div className="row wrap"><Button disabled={!ready || busy} onClick={reload}>{busy ? '正在重载…' : '重载配置'}</Button>
    {message && <span role="status">{message}</span>}</div>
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
  return <details className="card padded stack"><summary>编辑提示词与项目规则</summary>
    <div className="row wrap"><Button disabled={!ready || busy || !!dirty} onClick={() => open('team', team.name)}>项目组规则</Button>
      {agents.map(agent => <Button key={agent} disabled={!ready || busy || !!dirty} onClick={() => open('agent', agent)}>{agent}</Button>)}</div>
    {file && <label className="stack">{file.target}<textarea rows={10} readOnly={busy} value={text} onChange={e => { setText(e.target.value); setStatus('') }} /></label>}
    {file && <div className="row"><Button disabled={!ready || busy || !dirty} onClick={save}>保存规则</Button>
      {dirty && <small className="muted">有未保存修改</small>}
      {dirty && <Button disabled={busy} onClick={() => setText(file.previous)}>撤销编辑</Button>}</div>}
    <div className="row wrap"><label>分派角色 <select value={member} disabled={busy} onChange={e => { setMember(e.target.value); setSnapshot(undefined) }}>
      {['superagent', ...team.members.map(m => m.id)].map(id => <option key={id}>{id}</option>)}</select></label>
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
  inherited: string[]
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
  const names = [...new Set([...items.keys(), ...(catalog?.inherited ?? []), ...(catalog?.selected ?? []), ...selected])]
  const saved = new Set(catalog?.selected)
  const changed = new Set(selected).size !== saved.size || selected.some(name => !saved.has(name))
  const filtered = names.filter(name => [name, items.get(name)?.description ?? '', ...(items.get(name)?.tags ?? [])]
    .some(v => v.toLowerCase().includes(query.trim().toLowerCase())))
  return <details className="card padded stack"><summary>选配成员技能</summary>
    <div className="row wrap"><label>成员 <select value={member} disabled={!ready || busy} onChange={e => void load(e.target.value)}>
      {['superagent', ...team.members.map(m => m.id)].map(id => <option key={id}>{id}</option>)}</select></label>
      <Button disabled={!ready || busy} onClick={() => load(member)}>读取技能清单</Button></div>
    {catalog && <><label>筛选技能 <input value={query} onChange={e => setQuery(e.target.value)} placeholder="名称、简介或标签" /></label>
      <div className="row wrap">
        <span className="muted small">角色自带 {catalog.inherited.length} 项 · 项目组选配 {selected.length} 项</span>
        {changed && <span className="badge warning">未保存</span>}
      </div>
      {!filtered.length && <p className="muted">{query ? '没有匹配的技能。' : '当前没有可选技能。'}</p>}
      {filtered.map(name =>
        <label className="row check-line" key={name}><input type="checkbox" checked={selected.includes(name) || catalog.inherited.includes(name)}
          disabled={busy || catalog.inherited.includes(name)} onChange={e => {
            setMessage('')
            setSelected(e.target.checked ? [...selected, name] : selected.filter(s => s !== name))
          }} />
          <span className="min-zero">
            <strong>{name}</strong>{catalog.inherited.includes(name) ? '（角色自带）' : ''}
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

interface Draft { target?: { block: string; scope: string; shared: string[]; commit?: string; binding?: { branch: string } }; id: string; task?: string; assignment?: string; diff?: string; evidence: string; layer: string; path: string }
interface DraftRead { proposal: Draft; content: string; tags: string[]; sync_error?: string }
interface DecisionResult { decided: boolean; archived: boolean; pushed: boolean; push_error?: string }

export function MemoryInbox({ team, ready, standalone, changed }: { team: string; ready: boolean; standalone?: boolean; changed?: () => void }) {
  const [drafts, setDrafts] = useState<Draft[]>()
  const [item, setItem] = useState<Draft>()
  const [layer, setLayer] = useState('team')
  const [path, setPath] = useState('')
  const [body, setBody] = useState('')
  const [tags, setTags] = useState('')
  const [syncError, setSyncError] = useState<string>()
  const [message, setMessage] = useState('')
  const [busy, setBusy] = useState(false)
  async function load() {
    setBusy(true)
    try { setDrafts(await rpc<Draft[]>('memory/inbox_list', { team })) }
    catch (error) { setMessage(explain(error)) } finally { setBusy(false) }
  }
  async function open(id: string) {
    setBusy(true)
    try {
      const draft = await rpc<DraftRead>('memory/inbox_read', { proposal: id })
      setItem(draft.proposal); setPath(draft.proposal.path); setLayer(draft.proposal.layer); setBody(draft.content); setTags(draft.tags.join('，')); setSyncError(draft.sync_error); setMessage('')
    } catch (error) { setMessage(explain(error)) } finally { setBusy(false) }
  }
  async function decide(accept: boolean) {
    if (!item || (!accept && !window.confirm(`丢弃草稿 ${item.path}？此操作不能撤销。`))) return
    setBusy(true)
    try {
      let resultMessage = '草稿已丢弃'
      if (accept) {
        const result = await rpc<DecisionResult>('memory/inbox_archive', { proposal: item.id, content: body, ...(!item.target && item.path === item.id + '.md' && { layer, path: path.trim() }), tags: [...new Set(tags.split(/[,，]/).map(t => t.trim()).filter(Boolean))] })
        resultMessage = result.push_error
          ? `草稿已归档，但推送失败：${result.push_error}`
          : result.archived && !result.pushed && item.target?.binding
            ? '草稿已归档（未推送）'
            : '草稿已归档'
      } else await rpc<DecisionResult>('memory/inbox_discard', { proposal: item.id })
      setItem(undefined); setMessage(resultMessage); await load(); changed?.()
    } catch (error) { setMessage(explain(error)) } finally { setBusy(false) }
  }
  const [expanded, setExpanded] = useState(!!standalone)
  useEffect(() => {
    if (expanded && ready && !drafts) void load()
  }, [expanded, ready])
  return <details className="card padded stack memory-inbox" open={expanded} onToggle={e => setExpanded(e.currentTarget.open)}>
    <summary>{standalone ? team : '记忆草稿箱'}{standalone && drafts && ` · ${drafts.length} 项待审`}</summary>
    <Button disabled={!ready || busy} onClick={load}>刷新草稿</Button>
    {drafts?.length === 0 && <p>没有待审核的草稿。</p>}
    {drafts?.map(d => <Button key={d.id} disabled={!ready || busy} onClick={() => open(d.id)}>{d.task ?? d.id} · {d.evidence}</Button>)}
    {item && <><div className="stack">
      <strong>{item.target?.block ?? item.layer} / {item.path}</strong>
      {item.target && <small>适用范围 · {item.target.scope}　共享 · {item.target.shared.join('、')}　{item.target.binding?.branch} {item.target.commit?.slice(0, 10)}</small>}
      <small>来源 · {[team, item.task, item.assignment].filter(Boolean).join(' / ')}</small>
      <p>{item.evidence}</p>
      {syncError && <p role="alert">上次远端同步失败，归档前会重新核对。{syncError}</p>}
      {item.diff && <details><summary>查看提议差异</summary><pre className="payload">{item.diff}</pre></details>}
    </div><label className="stack">记忆正文<textarea rows={8} value={body} onChange={e => setBody(e.target.value)} /></label>
      <label className="stack">标签（逗号分隔）<input value={tags} onChange={e => setTags(e.target.value)} /></label>
      {!item.target && <><label>归档位置 <select value={layer} disabled={busy || item.path !== item.id + '.md'} onChange={e => setLayer(e.target.value)}>
        <option value="team">项目组记忆</option><option value="global">全局记忆</option></select></label>
      <label className="stack">归档路径<input value={path} disabled={busy || item.path !== item.id + '.md'} placeholder="auth/login.md" onChange={e => setPath(e.target.value)} /></label></>}
      <div className="row"><Button disabled={!ready || busy || !body.trim()} onClick={() => decide(true)}>审核并归档</Button>
        <Button disabled={!ready || busy} onClick={() => decide(false)}>丢弃草稿</Button></div></>}
    {message && <p role="status">{message}</p>}
  </details>
}
