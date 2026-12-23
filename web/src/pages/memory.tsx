import { CuratorPicker } from '../components/curator'
import { ArrowLeft, ArrowUp, BookOpen, GitBranch, Plus, RefreshCw, Search, X } from 'lucide-react'
import { useEffect, useState } from 'react'
import ReactMarkdown from 'react-markdown'
import remarkGfm from 'remark-gfm'
import { toast } from 'sonner'
import { MemoryInbox } from '../components/team-settings'
import { Blank, Button, IconButton, Modal, PageHeader, Picker, namedOptions, Problem, explain } from '../components/ui'
import type { History, Session, Team } from '../protocol/types'
import { rpc, useData } from '../store'
import '../styles/memory.css'

interface Block {
  block: string; backend: string; description: string; writable: boolean; shared: string[]
  binding?: { url: string; branch: string }; branch?: string; commit?: string; pending?: string[]
  error?: string; sync?: { remote?: string; error?: string; synced?: string }; rules?: string
  curator?: string; review_hours?: number; sync_fields?: string[]; authority?: string
}
interface Catalog {
  blocks: Block[]; mounted: string[]; available: string[]; revision: string; global_revision: string; drafts: number
}
interface Entry { tags: string[]; scope?: string; commit?: string; block: string; key: string; branch?: string; title: string; snippet: string; updated_at: string }
interface Doc extends Pick<Entry, 'block' | 'key' | 'branch' | 'commit'> {
  version: string; content: string; metadata?: Record<string, unknown>; history: string[]; writable: boolean
}
interface Review { block: string; key: string; status: string; reason: string; checked: string; verified?: string; before?: object; after?: object; proposal?: string }
type Action = (method: string, args: object, message: string) => Promise<void>
const tabs = [['browse', '全部记忆', '浏览'], ['inbox', '草稿收件箱', '草稿'], ['review', '来源复核', '复核'], ['manage', '管理记忆块', '管理']]
const split = (text: string) => text.split(/[,，\s]+/).filter(Boolean)

// 只展示与当前查询匹配的响应，切换项目组、范围或条目时立即隐藏上一次的正文。
function useQuery<T>(method: string, params: object | undefined, revision: number): { data?: T; error?: string } {
  const ready = useData(s => s.connection.phase === 'ready')
  const key = ready && params ? JSON.stringify([method, params, revision]) : ''
  const [state, set] = useState<{ key: string; data?: T; error?: string }>()
  useEffect(() => {
    let stale = false
    if (key) void rpc<T>(method, params!).then(data => {
      if (!stale) set({ key, data })
    }).catch(e => { if (!stale) set({ key, error: explain(e) }) })
    return () => { stale = true }
  }, [key])
  return state?.key === key ? state : {}
}

export function MemoryPage({ nav, teams, current, tab, choose }: {
  nav: React.ReactNode; teams: Team[]; current?: string; tab?: string; choose: (id: string, tab?: string) => void
}) {
  const team = current ? teams.find(t => t.name === current) : teams.find(t => t.ok)
  const [query, search] = useState('')
  return <>
    <PageHeader><div className="row">{nav}<BookOpen size={19} /><h1>记忆工作台</h1></div>
      {!!teams.length && <Picker label="按项目组筛选" value={team?.name ?? ''} options={teams.map(t => ({ value: t.name, label: t.name }))} change={name => choose(name, tab)} />}</PageHeader>
    {team ? <Desk key={team.name} team={team} tab={tab ?? 'browse'} navigate={id => choose(team.name, id)} query={query} search={search} />
      : <Blank>请选择可用的项目组。</Blank>}
  </>
}

function Desk({ team, tab, navigate, query, search }: {
  team: Team; tab: string; navigate: (id: string) => void; query: string; search: (value: string) => void
}) {
  const ready = useData(s => s.connection.phase === 'ready')
  const [revision, refresh] = useState(0)
  const [busy, working] = useState(false)
  const [error, fail] = useState<string>()
  const [member, setMember] = useState('')
  const [task, setTask] = useState('')
  const [block, filter] = useState('')
  const [reviewBlock, pickReview] = useState('')
  const [selected, select] = useState<Entry>()
  const [edit, setEdit] = useState<{ doc?: Doc; remove?: boolean }>()
  const browse = !['manage', 'review', 'inbox'].includes(tab)
  const scope = { team: team.name, member: browse && member || undefined, task: browse && task || undefined }
  const { data, error: problem } = useQuery<Catalog>('memory/blocks', scope, revision)
  const [term, settle] = useState(query)
  useEffect(() => {
    const timeout = setTimeout(() => settle(query), 220)
    return () => clearTimeout(timeout)
  }, [query])
  const hits = useQuery<Entry[]>('memory/search', browse && query === term ? { ...scope, query: term, block: block || undefined } : undefined, revision)
  const results = hits.data
  const filtered = !!(split(query).length || task || member || block)
  function changeQuery(value: string) {
    search(value)
    select(undefined)
  }
  function toggleTag(tag: string) {
    const terms = split(query)
    const other = terms.filter(word => word !== '#' + tag && word !== 'tag:' + tag)
    if (terms.length === other.length) other.push('#' + tag)
    changeQuery(other.join(' '))
  }
  const item = useQuery<Doc>('memory/read', browse && selected ? { ...scope, block: selected.block, key: selected.key } : undefined, revision)
  const tasks = useQuery<{ id: string; title: string }[]>('tasks/list', browse ? { team: team.name, all: true, limit: 100 } : undefined, 0)
  const reload = () => refresh(v => v + 1)
  const action: Action = async (method, args, message) => {
    if (busy) return
    working(true); fail(undefined)
    try {
      await rpc(method, { team: team.name, ...args })
      toast.success(message)
      setEdit(undefined)
      if (method === 'memory/delete' || method === 'memory/mounts') { select(undefined); filter('') }
      reload()
    } catch (e) { fail(explain(e)); toast.error(explain(e)) }
    finally { working(false) }
  }
  const reset = () => { select(undefined); filter('') }
  const writable = data?.blocks.filter(b => b.writable && !b.sync?.error) ?? []
  return <>
    <div className="memory-tabs row">
      {tabs.map(([id, name, short]) => <button type="button" key={id} aria-current={tab === id ? 'page' : undefined} onClick={() => { fail(undefined); navigate(id) }}>
        <span>{name}</span><span>{short}</span>{id === 'inbox' && !!data?.drafts && <b className="count">{data.drafts}</b>}</button>)}
      <IconButton className="right" label="刷新工作台" disabled={!ready || busy} onClick={reload}><RefreshCw size={15} /></IconButton>
    </div>
    <Problem message={problem || error} />
    {tab === 'inbox' && <MemoryInbox team={team.name} ready={ready} changed={reload} />}
    {data && tab === 'manage' && <Manage {...{ team, data, action, busy, revision }} />}
    {data && tab === 'review' && <Reviews block={reviewBlock || data.blocks[0]?.block || ''} set={pickReview} {...{ team, data, action, busy, revision, navigate }} />}
    {browse && <div className="memory-grid" data-detail={!!selected}>
      <aside className="stack">
        <h2 className="section-title">记忆块</h2>
        {[{ block: '', description: '全部挂载' }, ...data?.blocks ?? []].map(b =>
          <button type="button" className="mem-link" key={b.block} aria-pressed={block === b.block} title={b.description}
            onClick={() => { filter(b.block); select(undefined) }}>{b.block || '全部挂载'}
            {'branch' in b && !!b.branch && <small><GitBranch size={12} /> {String(b.branch)}</small>}
            {'writable' in b && <small>{b.writable ? '可维护' : '只读'}{(b.error || b.sync?.error) && ' · 同步异常'}</small>}</button>)}
        <label>成员范围<Picker label="成员范围" value={member} change={value => { reset(); setMember(value) }}
          options={[{ value: '', label: '整个项目组' }, ...namedOptions([...(team.superagent ? ['superagent'] : []), ...team.members.map(m => m.id)])]} /></label>
        <label>任务范围<Picker label="任务范围" value={task} change={value => { reset(); setTask(value) }}
          options={[{ value: '', label: '不限任务' }, ...(tasks.data ?? []).map(t => ({ value: t.id, label: t.title }))]} /></label>
      </aside>
      <section className="stack memory-results">
        <div className="row"><Search size={16} /><input aria-label="检索记忆" placeholder="关键词、路径或 #标签" value={query} onChange={e => changeQuery(e.target.value)} />
          {query && <IconButton label="清空搜索" onClick={() => changeQuery('')}><X size={15} /></IconButton>}
          <IconButton label="新建记忆" disabled={!writable.some(b => !block || b.block === block)} onClick={() => setEdit({})}><Plus size={17} /></IconButton></div>
        <Problem message={hits.error} />
        {data?.blocks.filter(b => (!block || b.block === block) && (b.error || b.sync?.error)).map(b => <Problem key={b.block} message={`${b.block} · ${b.error || b.sync?.error}`} />)}
        {results?.map(hit => <div key={JSON.stringify([hit.block, hit.key])} className="mem-link stack"
          data-selected={hit.key === selected?.key && hit.block === selected?.block}>
          <button type="button" className="stack" onClick={() => select(hit)}>
          <small>{hit.block} {hit.branch && `· ${hit.branch}`}</small><strong>{hit.title || hit.key}</strong><small>{hit.key}{hit.commit && ` · ${hit.commit.slice(0, 8)}`}</small>
          {hit.scope && <small>适用 · {hit.scope}</small>}
          {hit.snippet !== hit.title && <span>{hit.snippet}</span>}</button>
          <Tags tags={hit.tags} toggle={toggleTag} />
        </div>)}
        {!hits.error && !problem && !results?.length && <Blank>
          {!results || !data ? '正在检索…' : filtered ? <div className="stack">
            没有符合条件的记忆
            <Button onClick={() => { reset(); setMember(''); setTask(''); search('') }}>清除检索条件</Button>
          </div> : <div className="stack">
            <strong>当前范围尚无记忆条目</strong>
            {data.drafts ? <Button onClick={() => navigate('inbox')}>收件箱中有 {data.drafts} 项待审草稿，审核归档后将在此显示</Button>
              : <span>归档后的记忆会按最近更新时间排列。</span>}
            {!!writable.length && <Button onClick={() => setEdit({})}>＋ 新建记忆</Button>}
          </div>}
        </Blank>}
        {hits.data?.length === 50 && <small>仅显示前 50 条，请缩小检索范围。</small>}
      </section>
      <article className="stack">
        {selected ? <><Button className="memory-back" onClick={() => select(undefined)}><ArrowLeft size={15} />返回列表</Button>
          <Problem message={item.error} />
          {item.data && <Detail toggle={toggleTag} key={JSON.stringify(selected)} doc={item.data} scope={scope} edit={setEdit} revision={revision} />}</>
          : <Blank>从列表选择一条记忆，查看正文、来源与历史。</Blank>}
      </article>
    </div>}
    {edit && <Editor {...edit} blocks={writable} initial={block} team={team.name} busy={busy} action={action} close={() => setEdit(undefined)} />}
  </>
}

function Tags({ tags, toggle }: { tags: string[]; toggle: (tag: string) => void }) {
  return !!tags.length && <div className="row wrap memory-tags">{tags.map(tag =>
    <button type="button" key={tag} onClick={() => toggle(tag)}>#{tag}</button>)}</div>
}

function Detail({ doc, scope, edit, revision, toggle }: { toggle: (tag: string) => void; doc: Doc; scope: object; edit: (v: { doc: Doc; remove?: boolean }) => void; revision: number }) {
  const [commit, set] = useState('')
  const history = useQuery<{ content: string }>('memory/history', commit ? { ...scope, block: doc.block, key: doc.key, commit } : undefined, revision)
  return <>
    <div className="row wrap"><code>{doc.block} / {doc.key}</code>{doc.branch && <span className="badge muted">{doc.branch}</span>}</div>
    <div className="row wrap">{doc.writable ? <>
      <Button onClick={() => edit({ doc })}>编辑或补充</Button><Button variant="ghost" onClick={() => edit({ doc, remove: true })}>废弃</Button></> : <small>只读</small>}
      <Button onClick={() => void navigator.clipboard.writeText(`${doc.block}/${doc.key}`).then(() => toast.success('已复制记忆引用')).catch(() => toast.error('复制失败'))}>复制引用</Button>
    </div>
    {Array.isArray(doc.metadata?.tags) && <Tags tags={doc.metadata.tags.filter(t => typeof t === 'string')} toggle={toggle} />}
    {doc.metadata && <div className="mem-source">
      {typeof doc.metadata.evidence === 'string' && <p>原始依据 · {doc.metadata.evidence}</p>}
      {typeof doc.metadata.scope === 'string' && <p>适用范围 · {doc.metadata.scope}</p>}
      {doc.commit && <p>当前提交 · {doc.commit.slice(0, 10)}</p>}
      <details><summary>查看原始元数据</summary><pre className="payload">{JSON.stringify(doc.metadata, null, 2)}</pre></details></div>}
    {!!doc.history.length && <label>历史版本<Picker label="历史版本" value={commit} change={set}
      options={[{ value: '', label: '当前版本' }, ...doc.history.map(line => ({ value: line.split(' ')[0], label: line.slice(0, 9) + ' · ' + line.slice(41) }))]} /></label>}
    <Problem message={history.error} />
    {commit ? <pre className="payload">{history.data?.content}</pre> : <div className="markdown"><ReactMarkdown remarkPlugins={[remarkGfm]} skipHtml disallowedElements={['img']}>{doc.content}</ReactMarkdown></div>}
  </>
}

function TextChanges({ before, after }: { before: string; after: string }) {
  const a = before.split('\n')
  const b = after.split('\n')
  let start = 0
  let end = 0
  while (start < Math.min(a.length, b.length) && a[start] === b[start]) start++
  while (end + start < Math.min(a.length, b.length) && a.at(-1 - end) === b.at(-1 - end)) end++
  if (before === after) return <p className="muted">正文不变</p>
  return <pre className="payload"><span style={{ color: 'var(--danger)' }}>{a.slice(start, a.length - end).map(line => `− ${line}\n`).join('')}</span>
    <span style={{ color: 'var(--success)' }}>{b.slice(start, b.length - end).map(line => `+ ${line}\n`).join('')}</span></pre>
}

function Editor({ team, blocks, initial, doc, remove, action, busy, close }: {
  team: string; blocks: Block[]; initial: string; doc?: Doc; remove?: boolean; action: Action; busy: boolean; close: () => void
}) {
  const [block, choose] = useState(doc?.block || initial || blocks[0]?.block)
  const [key, path] = useState(doc?.key ?? '')
  const [scope, apply] = useState('')
  const [content, write] = useState(doc?.content ?? '')
  const [evidence, cite] = useState('')
  const [session, set] = useState('')
  const [messages, select] = useState<number[]>([])
  const [preview, show] = useState(false)
  const source = blocks.find(b => b.block === block)
  const sessions = useQuery<Session[]>('sessions/list', !remove ? { team, limit: 100 } : undefined, 0)
  const history = useQuery<History>('sessions/history', session ? { session, limit: 100 } : undefined, 0)
  function save(draft: boolean) {
    void action(remove ? 'memory/delete' : 'memory/write', {
      block, binding: source?.binding, shared: source?.shared, key: key.trim(), content, scope, evidence, create: !doc, version: doc?.version, draft, session: session || undefined, messages,
    }, draft ? '已送至草稿收件箱' : remove ? '已废弃，历史版本仍保留' : '已保存到本地')
  }
  return <Modal wide title={remove ? '废弃记忆' : doc ? '修订记忆' : '新建记忆'} close={close}>
    <div className="stack memory-editor">
      <div className="stack">
        <label>目标记忆块<Picker label="目标记忆块" disabled={!!doc || preview} value={block} change={choose} options={namedOptions(blocks.map(b => b.block))} /></label>
        <label>条目键<input disabled={!!doc || preview} placeholder="auth/login.md" value={key} onChange={e => path(e.target.value)} /></label>
      </div>
      <small>分支 · {source?.branch || '本地'}　{source?.commit?.slice(0, 10)}　共享项目组 · {source?.shared.join('、') || team}</small>
      {!remove && !preview && <>
        <label>从会话提炼<Picker label="从会话提炼" value={session} change={value => { set(value); select([]) }}
          options={[{ value: '', label: '手动维护' }, ...(sessions.data ?? []).filter(s => s.team === team).map(s => ({ value: s.id, label: s.member + ' · ' + (s.title || '未命名对话') }))]} /></label>
        <Problem message={sessions.error || history.error} />
        {session && <div className="stack payload"><small>选择 1 到 20 条消息，提炼结果需审核。</small>
          {history.data?.entries.map(({ seq, event }) => (event.type === 'user_message' || event.type === 'assistant_delta') &&
            <label key={seq}><input type="checkbox" disabled={messages.length >= 20 && !messages.includes(seq)} checked={messages.includes(seq)} onChange={e => select(e.target.checked ? [...messages, seq] : messages.filter(s => s !== seq))} />
              #{seq} {event.type === 'user_message' ? '我' : 'Agent'} · {event.text}</label>)}
          <Button disabled={!messages.length} onClick={() => write(content + '\n\n' + history.data?.entries.filter(e => messages.includes(e.seq)).map(e => 'text' in e.event ? e.event.text : '').join('\n'))}>插入所选原文</Button>
        </div>}
      </>}
      <label>适用范围<input readOnly={preview} value={scope} onChange={e => apply(e.target.value)} /></label>
      <label>来源与依据<input readOnly={preview} value={evidence} onChange={e => cite(e.target.value)} /></label>
      {preview && session && <small>{session} · 消息 {messages.join('、')}</small>}
      {preview && doc && <><strong>原文</strong><pre className="payload">{doc.content}</pre>
        {!remove && <details open><summary>正文差异</summary><TextChanges before={doc.content} after={content} /></details>}</>}
      {preview ? remove ? <p>废弃后将从检索和注入中移除。</p> : <><strong>保存后的正文</strong><pre className="payload">{content}</pre></>
        : !remove && <label>记忆正文<textarea rows={9} value={content} onChange={e => write(e.target.value)} /></label>}
      <div className="row wrap actions">
        {preview ? <><Button onClick={() => show(false)}>返回修改</Button>
          {!remove && <Button disabled={busy} onClick={() => save(true)}>提交草稿</Button>}
          {!session && <Button disabled={busy} variant={remove ? 'danger' : 'primary'} onClick={() => save(false)}>{remove ? '确认废弃' : '直接保存'}</Button>}</>
          : <Button variant="primary" disabled={!source || !key.trim() || !scope.trim() || !evidence.trim() || !content.trim() || !!session && (!messages.length || messages.length > 20)} onClick={() => show(true)}>预览变更</Button>}
      </div>
    </div>
  </Modal>
}

interface Panel { team: Team; data: Catalog; revision: number; busy: boolean; action: Action }
function Manage({ team, data, action, busy, revision }: Panel) {
  const [order, set] = useState(data.mounted)
  const [url, setUrl] = useState('')
  const [lookup, request] = useState('')
  const [attempt, retryList] = useState(0)
  const branches = useQuery<string[]>('memory/branches', lookup ? { team: team.name, url: lookup } : undefined, revision + attempt)
  const [branch, setBranch] = useState('')
  const [access, setAccess] = useState('read_only')
  const [newGit, register] = useState(false)
  return <div className="page-body stack memory-manage">
    <div className="row spread wrap"><h2>{team.name} 的挂载范围</h2><Button onClick={() => { setBranch(''); setAccess('read_only'); register(true) }}><Plus size={15} />登记 Git 分支</Button></div>
    <div className="card padded stack">
      <small>按挂载顺序使用。取消挂载只影响本组，已有草稿保留。</small>
      {[...order, ...data.available.filter(id => !order.includes(id))].map((id, i) =>
        <div className="row" key={id}><label><input type="checkbox" checked={order.includes(id)} onChange={e => set(e.target.checked ? [...order, id] : order.filter(b => b !== id))} /> {id}</label>
          {i > 0 && order.includes(id) && <IconButton label={`上移 ${id}`} onClick={() => { const next = [...order]; next.splice(i, 1); next.splice(i - 1, 0, id); set(next) }}><ArrowUp size={14} /></IconButton>}</div>)}
      <div><Button variant="primary" disabled={busy || !data.revision || JSON.stringify(order) === JSON.stringify(data.mounted)}
        onClick={() => action('memory/mounts', { blocks: order, revision: data.revision }, '已更新本组挂载')}>保存挂载</Button></div>
    </div>
    {data.blocks.map(b => <BlockRow key={b.block} b={b} {...{ team, data, action, busy, revision }} />)}
    {newGit && <Modal title="登记 Git 分支" close={() => register(false)}>
      <form className="stack memory-editor" onSubmit={e => {
        e.preventDefault()
        void action('memory/register', { ...Object.fromEntries(new FormData(e.currentTarget)), access, revision: data.global_revision }, '已全局登记，请勾选并保存本组挂载')
      }}>
        <label>块名<input name="block" required /></label><label>简介<input name="description" required /></label>
        <label>仓库 URL<input name="url" required placeholder="不含凭据的 Git 地址" value={url} onChange={e => { setUrl(e.target.value); request('') }} /></label>
        <Button type="button" disabled={!url || !!lookup && !branches.data && !branches.error} onClick={() => { request(url); retryList(n => n + 1) }}>查询远端分支</Button>
        <Problem message={branches.error} />
        <label>分支<input name="branch" value={branch} onChange={e => setBranch(e.target.value)} required placeholder="选择已有分支或输入新名称" /></label>
        <div className="row wrap candidates">{branches.data?.map(name => <Button key={name} onClick={() => setBranch(name)}>{name}</Button>)}</div>
        {branches.data && <small>已查到 {branches.data.length} 个分支</small>}
        <label>访问方式<Picker label="访问方式" value={access} change={setAccess}
          options={[{ value: 'read_only', label: '只读' }, { value: 'propose', label: '允许提议和用户维护' }]} /></label>
        <small>若确认分支不存在且允许写入，保存后将在本地创建独立分支。推送需另行确认。</small>
        <Button type="submit" disabled={busy || !data.global_revision} variant="primary">全局登记</Button>
      </form>
    </Modal>}
  </div>
}

function BlockRow({ b, team, data, action, busy, revision }: Panel & { b: Block }) {
  const teams = useData(s => s.teams)
  // 重连时同一行可能先收到缓存，再收到新策略。只保留当前配置版本上用户做出的选择。
  const [draft, setDraft] = useState<{ revision: string; curator: string }>()
  const curator = draft && draft.revision === data.global_revision ? draft.curator : b.curator ?? ''
  const [open, toggle] = useState(false)
  const [push, confirm] = useState(false)
  const block = b.block
  const details = useQuery<Block>('memory/describe', open ? { team: team.name, block } : undefined, revision)
  return <section className="stack padded card">
    <div className="row wrap"><h3>{block}</h3><span className="badge muted">{b.backend} · {b.writable ? '可维护' : '只读'}</span>
      <Button variant="ghost" onClick={() => toggle(!open)}>{open ? '收起' : '组织说明与策略'}</Button></div>
    <p>{b.description}</p><small>共享项目组 · {b.shared.join('、') || team.name}</small>
    {b.binding && <><code>{b.binding.url} · {b.branch} @ {b.commit?.slice(0, 10) || '未初始化'}</code>
      <small>最近同步 · {b.sync?.synced || '暂无'}　{b.pending?.length ? b.sync?.remote ? `待推送 ${b.pending.length} 项` : '待首次推送' : ''}</small>
      <div className="row wrap">
        <Button disabled={busy} onClick={() => action('memory/sync', { block }, '已同步分支')}>同步分支</Button>
        <Button disabled={busy || !b.writable || !b.pending?.length || !!b.sync?.error} onClick={() => confirm(true)}>推送分支</Button>
      </div></>}
    <Problem message={b.error || b.sync?.error || details.error} />
    {open && <><pre className="payload">{details.data?.rules}</pre>
      {b.binding && <form key={data.global_revision} className="stack memory-editor" onSubmit={e => {
        e.preventDefault()
        const values = new FormData(e.currentTarget)
        void action('memory/configure', { block, revision: data.global_revision, curator: curator || undefined,
          authority: values.get('authority') || undefined, review_hours: Number(values.get('hours')) || undefined, sync_fields: values.getAll('fields') }, '已更新共享块策略')
      }}>
        <CuratorPicker groups={(b.shared.length ? b.shared : [team.name]).map(name => teams.find(t => t.name === name) ?? {name, members:[]})}
          configure={name => { location.hash = '/config/'+encodeURIComponent(name)+'/members' }} value={curator}
          change={curator => setDraft({ revision: data.global_revision, curator })}/>
        <label>定期复核间隔（小时，留空关闭）<input name="hours" type="number" min={1} defaultValue={b.review_hours ?? ''} /></label>
        <label>权威来源快照目录<input name="authority" placeholder="服务器上的绝对路径" defaultValue={b.authority || ''} /></label>
        <strong>授权自动同步的字段</strong>
        {['status', 'fix_version'].map(field => <label key={field}><input name="fields" type="checkbox" value={field} defaultChecked={b.sync_fields?.includes(field)} /> {field}</label>)}
        <Button type="submit" disabled={busy}>保存共享块策略</Button>
      </form>}</>}
    {push && <Modal title="确认推送分支" close={() => confirm(false)}><div className="stack">
      <code>{b.binding?.url} · {b.branch}</code><p>将推送此分支的全部 {b.pending?.length} 个提交。</p>
      <pre className="payload">{b.pending?.join('\n')}</pre>
      <Button disabled={busy} variant="primary" onClick={() => action('memory/push', { block, binding: b.binding, commit: b.commit, remote: b.sync?.remote }, '已推送分支')}>确认推送全部提交</Button>
    </div></Modal>}
  </section>
}

function Reviews({ team, data, action, busy, revision, navigate, block, set }: Panel & { navigate: (tab: string) => void; block: string; set: (v: string) => void }) {
  const [key, select] = useState('')
  const reviews = useQuery<Review[]>('memory/reviews', block ? { team: team.name, block } : undefined, revision)
  const b = data.blocks.find(b => b.block === block)
  return <div className="page-body stack memory-manage">
    <h2>来源复核</h2>
    <div className="row wrap"><Picker label="复核记忆块" value={block} change={set} options={namedOptions(data.blocks.map(b => b.block))} />
      <input placeholder="条目键，留空复核整块" aria-label="复核条目键" value={key} onChange={e => select(e.target.value)} />
      <Button disabled={busy || !block} variant="primary" onClick={() => action('memory/review', { block, key: key.trim() }, '已完成来源复核')}>立即复核</Button></div>
    <p>权威来源 · {b?.authority || '未配置'}　自动同步 · {b?.sync_fields?.join('、') || '关闭'}　定期复核 · {b?.review_hours ? `每 ${b.review_hours} 小时` : '关闭'}</p>
    <Problem message={reviews.error} />
    {reviews.data?.map(row => <div className="card padded stack" key={row.key}>
      <div className="row wrap"><strong>{row.key}</strong><span className="badge muted">{row.status}</span><small>{row.checked}</small></div>
      <p>{row.reason}</p>
      {row.verified && <small>上次核实 · {row.verified}</small>}
      {row.after && <dl className="properties">{Object.entries(row.after).map(([field, value]) =>
        <div key={field}><dt>{field}</dt><dd>{String((row.before as Record<string, unknown>)?.[field] ?? '—')} → {String(value)}</dd></div>)}</dl>}{row.proposal && <Button onClick={() => navigate('inbox')}>核对草稿 · {row.proposal}</Button>}
    </div>)}
    {!reviews.data?.length && <Blank>暂无复核记录</Blank>}
  </div>
}
