import { useCallback, useEffect, useRef, useState } from 'react'
import {
  ArrowLeft, ArrowUp, Inbox, ListChecks, LockKeyhole, Maximize2, Minimize2, MoonStar, MoreHorizontal,
  PanelRightClose, Plus, SlidersHorizontal, Sparkles, Square, X,
} from 'lucide-react'
import { toast } from 'sonner'
import { SessionReload } from '../components/role-instances'
import { rpc } from '../store'
import { Button, IconButton, Modal, Problem } from '../components/ui'
import { ChatStream, DraftCard, DreamProgress, TaskSuggestion } from './chat'
import { useAction, useDesk, useQuery, type Assistance } from './hooks'
import {
  blockName, combine, identity, literal, targetOf, version, type Curator, type Material, type Picked, type SendPreview,
} from './model'

type Permission = { read_blocks: string[]; propose_blocks: string[] }
function TurnScope({ initial, close, apply }: { initial?: Permission; close: () => void; apply: (value?: Permission) => void }) {
  const { team, catalog } = useDesk()
  const group = catalog?.matrix.find(r => r.team === team.name)
  const names = group?.read_blocks ?? []
  const targets = group?.propose_blocks ?? []
  const [readable, read] = useState(initial?.read_blocks ?? names)
  const [editable, edit] = useState(initial?.propose_blocks ?? targets)
  return <Modal title="本轮管理员范围" close={close}>
    <div className="mem-form stack">
      <p>可以让管理员查阅多个块，只对选定的块提交草稿。本轮发送后恢复本组设置。</p>
      {!names.length && <p>本组管理员没有获准读取的记忆块。</p>}
      {names.map(block => <div className="row wrap mem-box" key={block}>
        <strong>{blockName(block)}</strong>
        <label className="row right">
          <input type="checkbox" aria-label={block + ' 可读'} checked={readable.includes(block)} onChange={e => {
            if (e.target.checked) read([...readable, block])
            else {
              read(readable.filter(b => b !== block))
              edit(editable.filter(b => b !== block))
            }
          }} />可读
        </label>
        <label className="row">
          <input type="checkbox" aria-label={block + ' 可提议'} checked={editable.includes(block) && targets.includes(block) && readable.includes(block)}
            disabled={!targets.includes(block) || !readable.includes(block)}
            onChange={e => edit(e.target.checked ? [...editable, block] : editable.filter(b => b !== block))} />可提议
        </label>
      </div>)}
      <small>缩小后续工具范围无法撤回同一会话已接收的内容。需要空白上下文时，请新建会话。</small>
      <div className="row actions wrap">
        <Button onClick={() => apply()}>恢复本组设置</Button>
        <Button onClick={close}>取消</Button>
        <Button variant="primary" onClick={() => apply({
          read_blocks: names.filter(b => readable.includes(b)),
          propose_blocks: targets.filter(b => readable.includes(b) && editable.includes(b)),
        })}>应用到本轮</Button>
      </div>
    </div>
  </Modal>
}

interface Review {
  result: SendPreview; expected: string | null; dream: boolean; request?: string
}
function materialLabel(value: Material) {
  if (value.kind === 'git_conflict') {
    return `Git 冲突 · ${value.block}/${value.path} · 第 ${value.index + 1} 段 · ${version(value.local)} 与 ${version(value.remote)}`
  }
  const kind = { summary: '摘要', messages: '消息', report: '报告', draft: '草稿', conflict: '冲突' }[value.kind]
  const source = 'proposal_id' in value ? value.proposal_id + ' · 修订 ' + value.expected_revision
    : value.kind === 'messages' ? value.session + ' · ' + value.messages.length + ' 条'
    : value.kind === 'report' ? value.assignment : ''
  return [kind, source, value.task, value.cycle && `第 ${value.cycle} 轮`].filter(Boolean).join(' · ')
}
function ConfirmSend({ preview, close, send, error, busy }: {
  preview: Review; close: () => void; send: () => void; error?: string; busy: boolean
}) {
  const { result, dream } = preview
  const raw = result.content.map(block => block.text).join('')
  return <Modal title={dream ? '确认 Dreaming 范围' : '核对待发材料'} close={close}>
    <div className="mem-form stack">
      <p>可读　{result.read_blocks.map(blockName).join('、') || '无'}</p>
      <p>可提议　{result.propose_blocks.map(blockName).join('、') || '无'}</p>
      {result.authority && <p>将请求核对权威快照，来源变化只生成建议或草稿。</p>}
      {!!result.excluded.length && <div className="mem-note warning stack"><strong>已排除 {result.excluded.length} 项</strong>
        {result.excluded.map((item, i) => <span key={i}>
          {item.source === 'content' ? '文字引用' : item.source === 'materials' ? '工作材料' : '所选引用'} {item.index + 1} · 不可用
        </span>)}
        <small>原稿仍在编辑区，管理员只收到下方核准内容。</small>
      </div>}
      {raw && <><strong>待发文字</strong><pre className="mem-text">{raw}</pre></>}
      {!!result.refs.length && !dream && <section className="mem-box stack">
        <strong>导航与引用</strong>
        {result.refs.map((r, index) => <code key={index}>{literal(r)}</code>)}
        <small>块和目录仅提供导航，子条目按需读取。</small>
      </section>}
      {!!result.materials.length && <div className="mem-box stack"><strong>工作材料</strong>
        {result.materials.map((item, i) => <span key={i}>{materialLabel(item)}</span>)}</div>}
      {(dream || result.included.length > 0) && <div className="stack"><strong>固定条目与版本 · {result.included.length} 条</strong>
        {result.included.map(item => <div className="mem-box" key={identity(item)}>
          <strong>{item.title}</strong><small className="mem-sub">{literal(item)} · <code title={item.entry_version}>{version(item.entry_version)}</code></small>
        </div>)}</div>}
      {!result.preview_token && <p role="alert">没有可发送的条目或材料，请返回修改。</p>}
      <Problem message={error} />
      <div className="mem-dialog-footer row actions">
        <Button onClick={close} disabled={busy}>取消</Button>
        <Button variant="primary" disabled={busy || !result.preview_token} onClick={send}>{dream ? '确认开始检查' : '确认发送'}</Button>
      </div>
    </div>
  </Modal>
}

export function CuratorPanel({ offer, expanded, expand, collapse, back, narrow, visible }: {
  offer?: Assistance; expanded: boolean; expand: () => void; collapse: () => void; back: () => void
  narrow: boolean; visible: boolean
}) {
  const { team, catalog, tick, ready, refresh, config } = useDesk()
  const [nonce, setNonce] = useState(0)
  const [poll, advance] = useState(0)
  const update = useCallback(() => advance(n => n + 1), [])
  const state = useQuery<Curator>('memory/curator_get', { team: team.name }, tick + poll)
  const status = state.data
  const session = status?.session
  const running = !!status && status.turn !== 'idle'
  const wasRunning = useRef(false)
  const [input, change] = useState('')
  const [partial, retained] = useState(false)
  const [items, set] = useState<Picked[]>([])
  const [expected, bind] = useState<string | null>()
  const [dream, dreaming] = useState(false)
  const [authority, verify] = useState(false)
  const [permission, restrict] = useState<Permission>()
  const [scope, setScope] = useState(false)
  const [preview, review] = useState<Review>()
  const [reset, ask] = useState<'new' | 'close' | 'menu'>()
  const [switchFrom, setSwitchFrom] = useState<string | null>(null)
  const action = useAction()
  const editor = useRef<HTMLTextAreaElement>(null)
  const messages = useRef<HTMLDivElement>(null)
  const pinned = useRef(true)
  const pending = useRef<Assistance | undefined>(undefined)
  const stale = expected !== undefined && session !== undefined && session !== expected
    && !(expected === null && action.busy)
  const configured = status?.configured ?? !!catalog?.curator
  const busy = action.busy || !status || stale || !!status.archive_error
  useEffect(() => {
    if (!ready || !configured || state.error) return
    const timer = setInterval(update, running ? 1200 : 5000)
    window.addEventListener('focus', update)
    return () => { clearInterval(timer); window.removeEventListener('focus', update) }
  }, [ready, configured, running, state.error, update])
  useEffect(() => {
    if (!status) return
    if (wasRunning.current && !running) refresh()
    wasRunning.current = running
  }, [running, status, refresh])
  useEffect(() => {
    if (!offer || pending.current === offer || session === undefined || stale) return
    pending.current = offer
    bind(session)
    set(old => combine(old, offer.items))
    if (offer.text) change(old => [old, offer.text].filter(Boolean).join('\n'))
    if (offer.dream) dreaming(true)
    requestAnimationFrame(() => editor.current?.focus())
  }, [offer, session, stale])
  useEffect(() => {
    if (expected === undefined && (input || items.length || permission || scope) && session !== undefined) bind(session)
    if (!input && !items.length && !preview && !permission && !scope) bind(undefined)
  }, [expected, session, input, items, preview, permission, scope])
  useEffect(() => {
    if (stale) { review(undefined); setScope(false) }
  }, [stale])
  useEffect(() => {
    const el = messages.current
    if (!visible || !el) return
    const observer = new ResizeObserver(() => {
      if (pinned.current) el.scrollTop = el.scrollHeight
    })
    if (el.firstElementChild) observer.observe(el.firstElementChild)
    return () => observer.disconnect()
  }, [visible, session])
  function clear() {
    retained(false)
    change('')
    set([])
    bind(undefined)
    dreaming(false)
    verify(false)
    restrict(undefined)
    setScope(false)
    review(undefined)
    action.setError(undefined)
  }
  function usePrompt(value: string) {
    change(old => [old, value].filter(Boolean).join('\n'))
    editor.current?.focus()
  }
  function openReset(kind: 'new' | 'close' | 'menu') {
    setSwitchFrom(session ?? null)
    ask(kind)
    action.setError(undefined)
  }
  function switchSession() {
    void action.run(async () => {
      await rpc('memory/curator_' + reset, { team: team.name, expected_session: switchFrom })
      clear()
      ask(undefined)
      update()
    })
  }
  async function send(expected_session: string | null, confirmed?: Review) {
    const content = confirmed?.result.content ?? [{ type: 'text', text: input }]
    try {
      const sent = await rpc<{ session: string }>(confirmed?.dream ? 'memory/dreaming' : 'memory/curator_send', {
        team: team.name, expected_session, content, preview_token: confirmed?.result.preview_token, request_id: confirmed?.request,
      })
      pinned.current = true
      // 首次发送会创建会话。发起前的空状态不能再用于判定跨窗口切换。
      if (expected_session === null) state.retry()
      if (confirmed?.result.excluded.length) {
        // 只清除已消费的本轮权限和预览。原稿留在发起发送的窗口，绑定实际接收会话。
        review(undefined)
        restrict(undefined)
        retained(true)
        bind(sent.session)
      } else clear()
    } finally { update() }
  }
  function submit() {
    if (busy || running || session === undefined || !(input.trim() || items.length)) return
    void action.run(async () => {
      if (!permission && !dream && !items.length && !input.includes('@memory:')) return send(session)
      const content = [{ type: 'text', text: input }]
      const result = await rpc<SendPreview>('memory/curator_preview', {
        team: team.name, expected_session: session, action: dream ? 'dreaming' : 'send', content, ...permission,
        refs: items.flatMap(({ value }) => 'kind' in value ? [] : [targetOf(value)]),
        materials: items.flatMap(({ value }) => 'kind' in value ? [value] : []), authority: dream && authority,
      })
      review({ result, expected: session, dream, request: dream ? crypto.getRandomValues(new Uint32Array(4)).join('-') : undefined })
    })
  }
  function stop() {
    if (!status) return
    void action.run(async () => {
      await rpc('memory/curator_stop', { team: team.name, expected_session: session,
        ...(status.request_id ? { request_id: status.request_id } : { expected_turn_id: status.turn_id }) })
      update()
      toast.info('已请求停止，已入箱草稿保留')
    })
  }
  const request = status?.suggestion_id
  return <aside className="mem-chat" aria-label="记忆管理员">
    <header className="row">
      {narrow && <IconButton label="返回" onClick={back}><ArrowLeft size={18} /></IconButton>}
      <span className="mem-orb"><Sparkles size={18} /></span>
      <div className="min-zero"><h2>记忆管理员</h2>
        <small className="row" title={session || '首次发送时启动'}><LockKeyhole size={12} />
          <span className="ellipsis">{team.name} · 本组私有{session && ' · ' + session}</span></small></div>
      <div className="right row">
        <Button className="mem-tiny" disabled={!configured || !status || !!status.archive_error || action.busy || running} onClick={() => openReset('new')}>
          <Plus size={14} />新会话</Button>
        {!narrow && <IconButton label={expanded ? '还原管理员' : '最大化管理员'} onClick={expand}>
          {expanded ? <Minimize2 size={15} /> : <Maximize2 size={15} />}</IconButton>}
        {!narrow && !expanded && <IconButton label="折叠管理员" onClick={collapse}><PanelRightClose size={16} /></IconButton>}
        <IconButton label="管理员会话操作" onClick={() => openReset('menu')}><MoreHorizontal size={16} /></IconButton>
      </div>
    </header>
    <div className="mem-chat-body mem-scroll" ref={messages} onScroll={event => {
      const el = event.currentTarget
      pinned.current = el.scrollHeight - el.clientHeight - el.scrollTop < 72
    }}>
      <div className="mem-chat-inner">
        <Problem message={state.error} retry={state.retry} />
        {status?.archive_error && <div className="mem-note stack">
          <Problem message={'写档待核对 · ' + status.archive_error} />
          <small>请先核对本组管理员档案。修复原文件后重新核对，不会重发消息。</small>
          <Button disabled={action.busy || running} onClick={() => void action.run(async () => {
            await rpc('memory/reconcile', { team: team.name })
            refresh()
            update()
          })}>重新核对档案</Button>
        </div>}
        {status && !configured && <section className="mem-intro stack">
          <Sparkles size={24} /><h3>本组尚未设置管理员</h3>
          <p>可以继续查阅记忆、撰写和审核草稿，或请普通成员按要求投稿。</p>
          <Button onClick={config}>设置记忆管理员</Button>
        </section>}
        {configured && status && !session && <section className="mem-intro stack">
          <span className="mem-orb"><Sparkles size={22} /></span><h3>一起整理 {team.name} 的记忆</h3>
          <p>选择条目或草稿加入对话，或用 @memory: 指定内容。确认发送后启动当前会话。</p>
          <small>管理员可协助核对和投稿，归档由你确认。</small>
        </section>}
        {configured && session && <ChatStream session={session} key={session} retry={nonce} update={update} />}
        {status?.progress && <DreamProgress progress={status.progress} running={running} />}
        {status?.drafts?.map(item => <DraftCard key={item.proposal_id + item.expected_revision} proposal={item} />)}
        {request && status?.suggestion && <TaskSuggestion key={request} request={request} suggestion={status.suggestion} />}
        {running && <p className="mem-running" role="status">{status?.stopping ? '正在停止…' : '管理员正在处理…'}</p>}
      </div>
    </div>
    <div className="mem-composer">
      <div className="mem-chat-inner">
        {stale && <div className="mem-note warning stack">
          <span>管理员会话已在其他窗口切换。旧输入和引用不会发送到新会话。</span>
          <Button onClick={clear}>放弃旧输入并连接当前会话</Button>
        </div>}
        {!preview && !reset && <Problem message={action.error} />}
        {!stale && partial && <div className="mem-note row wrap">
          <small>已发送核准部分，编辑区仍保留原稿。</small>
          <Button className="mem-tiny" disabled={action.busy} onClick={clear}>清空原稿</Button>
        </div>}
        {configured && <>
          <div className="row wrap mem-presets">
            <Button disabled={stale || action.busy} onClick={() => usePrompt('请梳理本组待审草稿，列出可合并的内容、冲突和待核实事项。')}>
              <Inbox size={14} />整理草稿</Button>
            <Button disabled={stale || action.busy} onClick={() => usePrompt('请把待调查的问题整理成一个普通任务，给出标题、目标、引用和交付要求，供我核对。')}>
              <ListChecks size={14} />创建任务</Button>
            <IconButton label="本轮管理员范围" aria-pressed={!!permission} disabled={stale || action.busy || !status || !catalog}
              onClick={() => setScope(true)}><SlidersHorizontal size={15} /></IconButton>
          </div>
          {permission && <button type="button" className="mem-link" disabled={stale || action.busy}
            onClick={() => setScope(true)}>本轮可读 {permission.read_blocks.length} 块 · 可提议 {permission.propose_blocks.length} 块</button>}
          <div className="mem-input">
            {!!items.length && <div className="row wrap mem-attachments">
              {items.map(item => <button key={identity(item.value)} className="mem-chip" type="button"
                title={'kind' in item.value ? materialLabel(item.value) : literal(item.value)} disabled={stale || action.busy}
                onClick={() => set(old => old.filter(s => s !== item))}>
                <span className="ellipsis">{item.title}</span><X size={12} /></button>)}
            </div>}
            <textarea ref={editor} value={input} aria-label="发给记忆管理员" rows={3}
              placeholder={dream ? '补充检查要求，或用 @memory: 指定检查范围…' : '输入消息，使用 @memory: 引用记忆…'}
              disabled={stale || action.busy || (!status && !expected)} onChange={e => { retained(false); change(e.target.value) }}
              onKeyDown={event => {
                if (event.key === 'Enter' && !event.shiftKey && !event.nativeEvent.isComposing) {
                  event.preventDefault()
                  submit()
                }
              }} />
            {dream && <label className="row small"><input type="checkbox" checked={authority}
              onChange={event => verify(event.target.checked)} />一并核对权威快照</label>}
            <div className="row spread">
              <Button variant="ghost" className="mem-tiny" aria-pressed={dream} disabled={stale || action.busy}
                onClick={() => dreaming(!dream)}><MoonStar size={14} />Dreaming</Button>
              {running ? <Button disabled={action.busy || !!status?.stopping || !(status?.request_id || status?.turn_id)}
                onClick={stop}><Square size={13} />停止</Button> : <div className="row">
                <small>{dream ? '核对范围' : '↵ 发送'}</small>
                <IconButton label={dream ? '预览 Dreaming' : '发送给管理员'} variant="primary"
                  disabled={busy || !(input.trim() || items.length)} onClick={submit}><ArrowUp size={17} /></IconButton>
              </div>}
            </div>
          </div>
          <small className="mem-reminder">{running ? '当前会话忙，输入暂存，不会自动排队' : '草稿仅本组可见 · 仅你可以确认归档'}</small>
        </>}
      </div>
    </div>
    {scope && <TurnScope initial={permission} close={() => setScope(false)}
      apply={value => { restrict(value); setScope(false); editor.current?.focus() }} />}
    {preview && <ConfirmSend preview={preview} busy={action.busy || running || stale} error={action.error}
      close={() => { review(undefined); action.setError(undefined) }}
      send={() => void action.run(() => send(preview.expected, preview))} />}
    {reset && <Modal title={reset === 'menu' ? '当前管理员会话' : reset === 'new' ? '新建管理员会话？' : '结束管理员会话？'}
      close={() => ask(undefined)}>
      {reset === 'menu' ? <>
        <p>{team.name} · {catalog?.curator?.engine ?? '未配置'} · {session || '未启动'}</p>
        <Button onClick={() => { ask(undefined); setNonce(n => n + 1); update() }}>重新连接当前会话</Button>
        {session && <SessionReload key={session} team={team.name} member="memory_curator" session={session} turn={status?.turn}
          beforeOpen={() => ask(undefined)} changed={update} replaced={() => { clear(); ask(undefined); setNonce(n => n + 1) }} />}
        <Button onClick={config}>管理员设置</Button>
        <Button disabled={running || !session} onClick={() => openReset('close')}>结束会话</Button>
      </> : <>
        <p>旧会话将写入本组的脱敏档案，结束后无法恢复上下文。未保存的整理结果可先存入草稿箱。</p>
        <p>未发文字和引用会被清空，已保存草稿不受影响。</p>
        <Problem message={action.error} />
        <div className="row actions">
          <Button disabled={action.busy} onClick={() => ask(undefined)}>取消</Button>
          <Button variant="primary" disabled={running || action.busy || switchFrom !== session} onClick={switchSession}>
            {reset === 'new' ? '确认新建' : '确认结束会话'}</Button>
        </div>
      </>}
    </Modal>}
  </aside>
}
