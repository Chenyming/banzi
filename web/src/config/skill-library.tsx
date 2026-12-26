import { useEffect, useRef, useState } from 'react'
import Markdown from 'react-markdown'
import remarkGfm from 'remark-gfm'
import { BookOpen, RefreshCw, Search } from 'lucide-react'
import { Blank, Button, bytes, explain, Modal, Picker, Problem } from '../components/ui'
import { useData } from '../store'
import { SectionCard } from './controls'
import { asStringArray, type BatchChangeFn } from './model'
import { changeSkills, conflictingSkill, replaceSkill, type EditorRequest, type RoleEntry, type RolePreview } from './roles'

interface Skill { skill: string; description: string; digest: string }
interface Usage { team: string; member: string }
interface Source {
  source: string; branch: string; commit: string | null; updated_at: string | null
  error?: { code: string; message: string }
  skills: Skill[]
}
interface Publication extends Omit<Source, 'skills'> { added: string[]; updated: string[]; removed: string[]; affected: Usage[] }
interface SkillFile {
  skill: string; path: string; content: string; next_offset: number; truncated: boolean; size: number
  digest: string; commit: string; updated_at: string; used_by: Usage[]
  files: { path: string; size: number }[]
}
export interface SkillEditor {
  request: EditorRequest
  online: boolean
  showRole: (team: string, id: string) => void
}
export function useLibrary(request: EditorRequest) {
  const version = useData(s => s.configGeneration)
  const [revision, refresh] = useState(0)
  const [sources, setSources] = useState<Source[]>()
  const [error, fail] = useState<string>()
  useEffect(() => {
    let current = true
    fail(undefined)
    setSources(undefined)
    request<{ sources: Source[] }>('skills_catalog')
      .then(result => { if (current) setSources(result.sources) })
      .catch(err => { if (current) fail(explain(err)) })
    return () => { current = false }
  }, [request, version, revision])
  return { sources, error, refresh: () => refresh(n => n + 1) }
}

function Version({ source }: { source: Pick<Source, 'commit' | 'updated_at'> }) {
  return <small className="muted">{source.commit ? <>
    <code title={source.commit}>{source.commit.slice(0, 10)}</code> · {source.updated_at && new Date(source.updated_at).toLocaleString()}
  </> : '未导入'}</small>
}

function SkillDetail({ id, close, request, showRole }: SkillEditor & { id: string; close: () => void }) {
  const [file, setFile] = useState<SkillFile>()
  const [raw, setRaw] = useState(false)
  const [busy, loading] = useState(false)
  const [error, fail] = useState<string>()
  const sequence = useRef(0)
  async function open(path: string, next?: SkillFile) {
    const revision = ++sequence.current
    loading(true)
    fail(undefined)
    try {
      const value = await request<SkillFile>('skills_read', { request: { skill: id, path, offset: next?.next_offset ?? 0 } })
      if (revision !== sequence.current) return
      if (next && value.digest !== next.digest) {
        setFile(undefined)
        throw new Error('技能版本已变更，请重新读取。')
      }
      setFile({ ...value, content: (next?.content ?? '') + value.content })
      if (!next) setRaw(value.path !== 'SKILL.md')
    } catch (err) {
      if (revision === sequence.current) fail(explain(err))
    } finally {
      if (revision === sequence.current) loading(false)
    }
  }
  useEffect(() => {
    void open('SKILL.md')
    return () => { sequence.current++ }
  }, [id, request])
  return <Modal title={id} wide close={close}>
    <Problem message={error} retry={() => void open('SKILL.md')} />
    {busy && <p role="status">正在读取技能文件…</p>}
    {file && <div className="stack skill-detail">
      <div className="row wrap"><Version source={file} /><small className="mono muted" title={file.digest}>内容 {file.digest.replace(/^sha256:/, '').slice(0, 12)}</small></div>
      <div className="row wrap"><strong>选用角色</strong>
        {file.used_by.map(item => <Button key={item.team + '/' + item.member} onClick={() => {
          close()
          showRole(item.team, item.member)
        }}>{item.team} / {item.member}</Button>)}
        {!file.used_by.length && <small className="muted">暂无</small>}
      </div>
      <div className="field"><span className="field-label">包内文件 · 只读</span>
        <Picker label="包内文件" value={file.path} disabled={busy} change={path => void open(path)}
          options={file.files.map(f => ({ value: f.path, label: f.path, badge: bytes(f.size) }))} /></div>
      <div className="row wrap spread"><code>{file.path}</code>
        {file.path.endsWith('.md') && <div className="segmented">
          <button type="button" aria-pressed={!raw} onClick={() => setRaw(false)}>阅读</button>
          <button type="button" aria-pressed={raw} onClick={() => setRaw(true)}>原文</button>
        </div>}
      </div>
      {raw ? <pre className="role-text">{file.content}</pre> : <div className="markdown role-text">
        <Markdown skipHtml remarkPlugins={[remarkGfm]} components={{
          a: ({ children }) => <span>{children}</span>, img: ({ alt }) => <span>{alt}</span>,
        }}>{file.content}</Markdown>
      </div>}
      {file.truncated && <Button disabled={busy} onClick={() => void open(file.path, file)}>
        继续读取 · {bytes(file.next_offset)} / {bytes(file.size)}</Button>}
    </div>}
  </Modal>
}

function SearchSkills({ value, change }: { value: string; change: (value: string) => void }) {
  return <label className="search-field"><Search size={16} />
    <input type="search" aria-label="搜索技能" placeholder="按来源、名称或简介搜索" value={value} onChange={e => change(e.target.value)} />
  </label>
}
function matches(item: Skill, needle: string) {
  return (item.skill + ' ' + item.description).toLowerCase().includes(needle)
}

export function SkillLibrary({ locked, ...editor }: SkillEditor & { locked: boolean }) {
  const library = useLibrary(editor.request)
  const [busy, setBusy] = useState<string>()
  const [query, filter] = useState('')
  const needle = query.trim().toLowerCase()
  const [detail, show] = useState<string>()
  const [results, report] = useState<Record<string, Publication>>({})
  const [error, fail] = useState<string>()
  async function update(source: string) {
    if (busy) return
    setBusy(source)
    fail(undefined)
    try {
      const result = await editor.request<Publication>('skills_refresh', { source })
      report(current => ({ ...current, [source]: result }))
      library.refresh()
    } catch (err) { fail(explain(err)) }
    finally { setBusy(undefined) }
  }
  return <SectionCard title="只读技能库" actions={<Button onClick={library.refresh} disabled={!!busy}>
    <RefreshCw size={14} />重读目录</Button>}
    subtitle={editor.online ? '在源仓库维护技能。保存并生效后，可在这里导入或更新。来源绑定改变时需要重新导入。'
      : '这里只读取已导入的技能。请在在线工作台更新来源。'}>
    {locked && editor.online && <p className="notice warning">来源配置还未生效。目录显示服务当前读取的版本。</p>}
    <Problem message={library.error ?? error} />
    <SearchSkills value={query} change={filter} />
    {library.sources?.length === 0 && <Blank>尚未登记来源。请在下方添加 Git 仓库。</Blank>}
    {library.sources?.map(source => {
      const items = source.skills.filter(skill => matches(skill, needle))
      if (needle && !items.length && !source.source.toLowerCase().includes(needle)) return null
      const result = results[source.source]
      return <section key={source.source} className="stack sub-card">
        <div className="row spread wrap">
          <div className="row wrap"><strong>{source.source}</strong><span className="badge muted">{source.branch}</span>
            <Version source={source} /></div>
          {editor.online && <Button disabled={locked || !!busy} onClick={() => void update(source.source)}>
            {busy === source.source ? '正在导入…' : source.commit ? '更新来源' : '导入'}</Button>}
        </div>
        {source.error && <div className="notice warning" role="alert">{source.error.code} · {source.error.message}
          {source.commit && '。保留上次成功的版本。'}</div>}
        {result && result.commit === source.commit && !result.error && <div className="stack small" role="status">
          <p>已更新 · 新增 {result.added.length} · 变更 {result.updated.length} · 移除 {result.removed.length}</p>
          {([['新增', result.added], ['变更', result.updated], ['移除', result.removed]] as const).map(([label, list]) =>
            list.length ? <p key={label}>{label}　{list.join('、')}</p> : null)}
          {!!result.affected.length && <div className="row wrap">涉及角色
            {result.affected.map(row => <Button key={row.team + '/' + row.member} onClick={() => editor.showRole(row.team, row.member)}>
              {row.team} / {row.member}</Button>)}</div>}
        </div>}
        {items.map(item => <div className="role-line row wrap" key={item.skill}>
          <Button onClick={() => show(item.skill)}><BookOpen size={14} />{item.skill}</Button>
          <span className="muted small">{item.description}</span></div>)}
      </section>
    })}
    {detail && <SkillDetail {...editor} id={detail} close={() => show(undefined)} />}
  </SectionCard>
}

export function SkillChoices({ role, library, change, direct, ...editor }: SkillEditor & {
  role: RoleEntry; library: ReturnType<typeof useLibrary>; change: BatchChangeFn; direct?: RolePreview
}) {
  const [detail, show] = useState<string>()
  const [query, filter] = useState('')
  const needle = query.trim().toLowerCase()
  const [missingId, choose] = useState<string>()
  const selected = asStringArray(role.data.skills)
  const preload = asStringArray(role.data.preload)
  const entries = new Map(library.sources?.flatMap(row => row.skills.map(item => [item.skill, item] as const)))
  const all = [...new Set([...selected, ...preload, ...entries.keys()])]
  return <div className="stack sub-card">
    <div className="row spread wrap"><h3>技能 · 已启用 {selected.length} · 预加载 {preload.length}</h3>
      <Button onClick={library.refresh}>重读技能库</Button></div>
    <p className="muted small">预加载正文会进入首次任务消息或直接对话的系统提示词。取消启用会同时清除预加载。</p>
    <Problem message={library.error} />
    <SearchSkills value={query} change={filter} />
    {library.sources && !all.length && <p className="muted small">没有已导入的技能。请在全局配置的「技能库」登记并导入。</p>}
    {all.map(id => {
      const entry = entries.get(id)
      const missing = library.sources && !entry
      const conflict = conflictingSkill(selected, id)
      const enabled = selected.includes(id)
      const loaded = preload.includes(id)
      if (entry && !matches(entry, needle)) return null
      const access = direct?.capabilities.skills.find(item => item.skill === id)
      return <div className="role-line stack" key={id}>
        <div className="row spread wrap">
          <strong>{id}</strong>
          {entry && <Button variant="ghost" onClick={() => show(id)}>查看</Button>}
          {missing && <><span className="badge warning">缺失</span>
            <Button onClick={() => choose(id)}>改选</Button>
            <Button onClick={() => change(changeSkills(role, id, 'skills', false))}>移除</Button></>}
        </div>
        {entry && <small className="muted">{entry.description}</small>}
        {missing && id === missingId && <div className="stack">
          <p className="muted small">选择替代技能。原预加载将移除，新技能需单独启用预加载。</p>
          <div className="row wrap">
            <Picker label="替代技能" value="" placeholder={entries.size ? '选择已导入的包' : '请先导入技能'}
              disabled={!entries.size}
              options={[...entries.keys()].map(next => ({ value: next, label: next, disabled: !replaceSkill(role, id, next).length }))}
              change={next => { change(replaceSkill(role, id, next)); filter(''); choose(undefined) }} />
            <Button onClick={() => choose(undefined)}>取消改选</Button>
          </div>
        </div>}
        <label className="check-line"><input type="checkbox" aria-label={'启用 ' + id} checked={enabled}
          disabled={!enabled && (!!conflict || !entry)} onChange={e => change(changeSkills(role, id, 'skills', e.target.checked))}/>启用</label>
        <label className="check-line"><input type="checkbox" aria-label={'预加载正文 ' + id} checked={loaded}
          disabled={!loaded && !enabled} onChange={e => change(changeSkills(role, id, 'preload', e.target.checked))}/>预加载正文</label>
        {conflict && <small className="field-error">短名与 {conflict} 冲突，请先取消其中一项。</small>}
        {loaded && !enabled && <small className="field-error">请先启用此技能，或取消预加载。</small>}
        {access && !access.channels.some(name => name === 'skill_dirs' || name === 'skill_read') &&
          <small className="field-error">直接对话仅可预加载正文{!loaded && '，当前不可用'}。</small>}
      </div>
    })}
    {detail && <SkillDetail {...editor} id={detail} close={() => show(undefined)} />}
  </div>
}
