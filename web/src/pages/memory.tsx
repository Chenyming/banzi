import {
  ArrowLeft, ChevronLeft, CircleHelp, Ellipsis, Layers, ListChecks, PanelRightOpen,
  RefreshCw, Sparkles, SquarePen,
} from 'lucide-react'
import { Activity, useCallback, useEffect, useRef, useState, type ReactNode } from 'react'
import { toast } from 'sonner'
import { Blank, Button, IconButton, Modal, PageHeader, TeamPicker, Problem } from '../components/ui'
import type { Team } from '../protocol/types'
import { useData } from '../store'
import { CuratorPanel } from '../memory/curator'
import { ArchiveDialog, DraftReader } from '../memory/drafts'
import { DraftEditor } from '../memory/editor'
import { DeskContext, useDebounced, useDeskSize, useQuery, type Assistance, type Desk, type Edit, type Focus } from '../memory/hooks'
import { Listing } from '../memory/list'
import { Manage } from '../memory/manage'
import { browseParams, identity, readingKey, targetOf, type Catalog, type DraftRef, type Filters, type Handoff, type Hit, type Page, type Summary, type Target } from '../memory/model'
import { Reader } from '../memory/reader'
import { Scope } from '../memory/scope'

type Panel = 'scope' | 'list' | 'read' | 'chat'
type Mode = 'side' | 'expanded' | 'folded'
type Props = {
  nav: ReactNode; active: boolean; teams: Team[]; current?: string; tab?: string; handoff?: Handoff
  choose: (team: string, transfer?: Handoff) => void; home: () => void; tasks: (team: string) => void
  task: (id: string) => void; settings: (team: string) => void
  origin?: { team: string; label: string; back: () => void }
}

export function MemoryPage(props: Props) {
  const { teams, active, current: name, nav } = props
  const [visited, set] = useState<string[]>([])
  const team = teams.find(t => t.name === name)
  useEffect(() => {
    if (!active || !name) return
    set(old => old.includes(name) ? old : [...old, name])
  }, [active, name])
  if (!active && !visited.length) return null
  return <>
    {active && !team?.ok && <>
      <PageHeader><div className="row">{nav}<IconButton label="返回总览" onClick={props.home}><ArrowLeft size={16} /></IconButton><h1>记忆工作台</h1></div></PageHeader>
      <div className="page-body stack">
        <Problem message={team?.errors?.join('、')} />
        <Blank>{teams.length ? '请选择配置正常的项目组' : '等待加载可用项目组…'}</Blank>
        {teams.filter(t => t.ok).map(t => <Button key={t.name} onClick={() => props.choose(t.name)}>{t.name}</Button>)}
      </div>
    </>}
    {teams.filter(t => t.ok && (visited.includes(t.name) || active && t.name === name)).map(t =>
      <Activity mode={active && t.name === name ? 'visible' : 'hidden'} key={t.name}>
        <Workspace {...props} team={t} active={active && t.name === name}
          handoff={active && t.name === name ? props.handoff : undefined} tab={t.name === name ? props.tab : undefined} />
      </Activity>)}
  </>
}

function Workspace({ team, nav, choose, teams, tasks, task, home, settings, origin, tab, handoff, active }: Props & { team: Team }) {
  const ready = useData(s => s.connection.phase === 'ready')
  const [tick, reload] = useState(0)
  const refresh = useCallback(() => reload(n => n + 1), [])
  const catalog = useQuery<Catalog>('memory/blocks', { team: team.name }, tick)
  const data = catalog.data
  const { container, size } = useDeskSize()
  const narrow = size === 'single'
  const [more, showMore] = useState(false)
  const back = origin?.team === team.name ? origin : undefined
  const [preferredMode, display] = useState<Mode>()
  const mode = preferredMode === 'expanded' ? 'expanded'
    : size === 'single' || size === 'compact' ? 'folded' : preferredMode ?? (size === 'wide' ? 'side' : 'folded')
  const [panel, show] = useState<Panel>(tab === 'inbox' ? 'list' : 'scope')
  const [previous, remember] = useState<Panel>('list')
  const [restoreChat, restore] = useState(false)
  const [inbox, switchInbox] = useState(tab === 'inbox')
  const [search, filter] = useState<Filters>({})
  const [privateFilters, privateFilter] = useState<Filters>({})
  const [page, jump] = useState(0)
  const [draftPage, jumpDraft] = useState(0)
  const [selected, select] = useState<Target>()
  const [proposal, review] = useState<{ id: string; revision?: number }>()
  const [offer, append] = useState<Assistance>()
  const [editor, write] = useState<Edit>()
  const [editing, openEditor] = useState(false)
  const [manager, manage] = useState<{ block?: string }>()
  const [archive, preview] = useState<{ items: DraftRef[]; unselected?: number }>()
  const [listRevision, resetSelection] = useState(0)
  const [help, helpOpen] = useState(false)
  const [handoffIndex, move] = useState(0)
  const [positions] = useState(() => new Map<string, number>())
  const [mergeEdits] = useState<Desk['mergeEdits']>(() => new Map())
  const processed = useRef<Handoff | undefined>(undefined)
  const originalMode = useRef<Mode>('side')
  const focusBefore = useRef<HTMLElement | null>(null)
  const query = useDebounced(search.query)
  const draftQuery = useDebounced(privateFilters.query)
  const entryParams = browseParams(team.name, false, { ...search, query }, page)
  const draftParams = browseParams(team.name, true, { ...privateFilters, query: draftQuery }, draftPage)
  const entries = useQuery<Page<Hit>>('memory/browse', data && entryParams, tick)
  const drafts = useQuery<Page<Summary>>('memory/inbox_list', data && inbox ? draftParams : undefined, tick)
  const block = data?.blocks.find(b => b.block === search.block)
  // 按实际查询和页码保留浏览位置。只恢复仍在新结果中的定位，不复用旧正文或上一版草稿。
  const [visited, mark] = useState<Record<string, string>>({})
  const entryList = JSON.stringify(['entries', entryParams])
  const draftList = JSON.stringify(['drafts', draftParams])
  const first = entries.data?.items.find(row => identity(row) === visited[entryList]) ?? entries.data?.items[0]
  const firstDraft = drafts.data?.items.find(row => row.proposal_id === visited[draftList]) ?? drafts.data?.items[0]
  const current = selected ?? (first && targetOf(first))
  const pending = proposal ?? (firstDraft && privateFilters.status !== 'discarded' ? { id: firstDraft.proposal_id } : undefined)
  const chat = narrow ? panel === 'chat' : mode !== 'folded'
  const article: Focus | undefined = current && { kind: 'entry', target: current }
  const draftFocus: Focus | undefined = pending && { kind: 'draft', ...pending }

  function goPanel(next: Panel) {
    if (mode === 'expanded' && next !== 'chat') { display('folded'); restore(true) }
    if (narrow && panel === 'chat' && next !== 'chat') restore(true)
    show(next)
  }
  function chatOpen() {
    if (panel !== 'chat') remember(panel)
    if (!narrow) display(restoreChat || size === 'compact' ? 'expanded' : 'side')
    restore(false)
    show('chat')
  }
  function chatBack() {
    show(previous)
    display('folded')
  }
  function expand() {
    if (mode === 'expanded') {
      display(size === 'compact' ? 'folded' : originalMode.current)
      const focus = focusBefore.current
      requestAnimationFrame(() => focus?.focus({ preventScroll: true }))
    } else {
      focusBefore.current = document.activeElement as HTMLElement
      originalMode.current = mode
      display('expanded')
    }
  }
  function scope(privateList: boolean, name?: string) {
    switchInbox(privateList)
    if (!privateList && (name !== search.block || search.prefix)) {
      filter({ block: name })
      jump(0)
      select(undefined)
    }
    openEditor(false)
    goPanel('list')
  }
  function read(target: Target) {
    openEditor(false)
    switchInbox(false)
    if (!target.key || target.key.endsWith('/')) {
      filter({ block: target.block, prefix: target.key })
      jump(0)
      select(undefined)
      goPanel('list')
    } else {
      select(target)
      goPanel('read')
    }
  }
  function draft(id: string, revision?: number) {
    switchInbox(true)
    review({ id, revision })
    openEditor(false)
    goPanel('read')
  }
  function edit(initial: Edit) {
    if (editor) toast.info('先继续或放弃本组尚未保存的编辑')
    else write(initial)
    openEditor(true)
    goPanel('read')
  }
  const desk: Desk = {
    team, catalog: data, ready, refresh, mergeEdits, config: () => settings(team.name), tick, task, draft, read, edit,
    manage: block => manage({ block }), archive: (items, unselected) => preview({ items, unselected }),
    assist(items, dream = false, text) { append({ items, dream, text }); chatOpen() },
  }
  useEffect(() => {
    if (!active) return
    if (tab === 'inbox') { switchInbox(true); goPanel('list'); openEditor(false) }
    if (tab === 'curator') chatOpen()
    if (!handoff || processed.current === handoff) return
    processed.current = handoff
    if (handoff.target) {
      if (handoff.scrollTop != null) {
        positions.set(readingKey(handoff.target), handoff.scrollTop)
        move(n => n + 1)
      }
      read(handoff.target)
    }
    if (handoff.inbox) {
      privateFilter(handoff.inbox)
      review(undefined)
      jumpDraft(0)
      scope(true)
    }
    if (handoff.draft) edit({ messages: handoff.draft })
    if (handoff.materials?.length) desk.assist(handoff.materials)
  }, [active, tab, handoff])
  useEffect(() => {
    if (!data || !search.block || block) return
    filter({})
    jump(0)
    select(undefined)
  }, [data, block, search.block])
  useEffect(() => {
    if (!active) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || e.defaultPrevented || document.querySelector('[role="dialog"],[role="listbox"]')) return
      if (mode === 'expanded') expand()
      else if (narrow && panel === 'chat') chatBack()
      else if (editing) openEditor(false)
      else if (narrow && panel === 'read') show('list')
      else if (narrow && panel === 'list') show('scope')
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  })
  const reading = current && entries.data?.items.find(row => row.block === current.block && row.key === current.key)
  function switchTeam(name: string) {
    const keep = !inbox && !editing && current && !current.commit && !current.block.includes(':')
      && data?.blocks.find(b => b.block === current.block)?.readable
      && data.matrix.find(r => r.team === name)?.blocks.includes(current.block)
    choose(name, keep ? { target: targetOf(current), scrollTop: positions.get(readingKey(current)) ?? 0 } : undefined)
  }
  function leaveEditor() { write(undefined); openEditor(false); show('list') }
  return <DeskContext.Provider value={desk}>
    <div className="mem" ref={container} data-page={panel} data-mode={mode} data-inbox={inbox} data-edit={editing}>
      <PageHeader className="mem-top">
        <div className="row mem-heading">
          {nav}
          {back ? <Button className="mem-return" variant="ghost" onClick={back.back}><ArrowLeft size={16} />{back.label}</Button>
            : <IconButton className="mem-home" label="返回总览" onClick={home}><ArrowLeft size={16} /></IconButton>}
          <h1>记忆工作台</h1>
          <TeamPicker label="切换项目组" value={team.name} change={switchTeam}
            options={teams.map(t => ({ value: t.name, label: t.name, disabled: !t.ok }))} />
        </div>
        <div className="row mem-actions">
          {restoreChat && !chat && <Button aria-label="返回管理员" className="mem-tiny" onClick={chatOpen}><ChevronLeft size={15} /><span>返回管理员</span></Button>}
          {editor && !editing && <IconButton label="继续编辑草稿" onClick={() => { openEditor(true); goPanel('read') }}><SquarePen size={16} /></IconButton>}
          {narrow ? <IconButton label="更多记忆操作" onClick={() => showMore(true)}><Ellipsis size={17} /></IconButton> : <>
            <IconButton label="工作台帮助" onClick={() => helpOpen(true)}><CircleHelp size={16} /></IconButton>
            <IconButton label="刷新记忆" onClick={refresh}><RefreshCw size={15} /></IconButton>
            <Button aria-label="返回项目组任务" variant="ghost" onClick={() => tasks(team.name)}><ListChecks size={16} /><span>项目组任务</span></Button>
          </>}
          <IconButton label={chat ? '收起管理员' : '打开管理员'} aria-pressed={chat} onClick={chat ? chatBack : chatOpen}>
            {narrow ? <Sparkles size={18} /> : <PanelRightOpen size={17} />}</IconButton>
        </div>
      </PageHeader>
      {active && more && <Modal title="记忆工作台" close={() => showMore(false)}>
        {back && <Button onClick={() => { showMore(false); back.back() }}><ArrowLeft size={16} />{back.label}</Button>}
        <Button onClick={() => { showMore(false); tasks(team.name) }}><ListChecks size={16} />返回项目组任务</Button>
        <Button onClick={() => { showMore(false); refresh() }}><RefreshCw size={16} />刷新记忆</Button>
        <Button onClick={() => { showMore(false); helpOpen(true) }}><CircleHelp size={16} />工作台帮助</Button>
      </Modal>}
      <div className="mem-grid">
        <Scope inbox={inbox} block={search.block} counts={!search.member && !search.task ? entries.data?.counts : undefined}
          incomplete={entries.data?.incomplete} error={catalog.error} choose={scope} back={() => show('list')} />
        <Activity mode={inbox ? 'hidden' : 'visible'}>
          <Listing viewKey={entryList} inbox={false} focus={article} page={entries.data} loading={entries.loading} error={entries.error}
            filters={search} change={next => { filter(next); jump(0); select(undefined) }} cursor={page} jump={next => { jump(next); select(undefined) }}
            back={() => show('scope')} select={row => {
              if ('proposal_id' in row) return
              mark(old => ({ ...old, [entryList]: identity(row) }))
              read(targetOf(row))
            }}
            retry={entries.retry} />
        </Activity>
        <Activity mode={inbox ? 'visible' : 'hidden'}>
          <Listing key={listRevision} viewKey={draftList} inbox focus={draftFocus} page={drafts.data} loading={drafts.loading} error={drafts.error}
            filters={privateFilters} change={next => { privateFilter(next); jumpDraft(0); review(undefined) }}
            cursor={draftPage} jump={next => { jumpDraft(next); review(undefined) }} back={() => show('scope')}
            select={row => {
              if (!('proposal_id' in row)) return
              mark(old => ({ ...old, [draftList]: row.proposal_id }))
              draft(row.proposal_id)
            }} retry={drafts.retry} />
        </Activity>
        <div className="mem-main">
          {editor && <Activity mode={editing ? 'visible' : 'hidden'}>
            <DraftEditor initial={editor} cancel={leaveEditor} hide={() => { openEditor(false); show('list') }} save={id => {
              leaveEditor(); privateFilter({}); jumpDraft(0); refresh(); draft(id)
            }} />
          </Activity>}
          {!editing && (inbox ? pending ? <DraftReader key={pending.id + pending.revision} {...pending} positions={positions}
            back={() => show('list')} removed={() => { review(undefined); show('list'); resetSelection(n => n + 1) }} /> : null
            : current ? <Reader key={handoffIndex + readingKey(current)} positions={positions}
              target={current} hit={reading} back={() => show('list')} /> : null)}
          {!editing && !(inbox ? pending : current) && <div className="mem-empty stack">
            <IconButton label="返回列表" className="mem-back" onClick={() => show('list')}><ArrowLeft size={17} /></IconButton>
            <Layers size={30} />
            <h2>{inbox ? '审阅本组草稿' : '查阅项目记忆'}</h2>
            <Problem message={catalog.error || (inbox ? drafts.error : entries.error)} retry={refresh} />
            <span>从列表选择{inbox ? '草稿' : '条目'}查看详情</span>
            {data?.blocks.some(b => b.writable) && (inbox || !block || block.writable) &&
              <Button onClick={() => edit({ block: inbox ? undefined : block?.block })}><SquarePen size={15} />写草稿</Button>}
          </div>}
        </div>
        <CuratorPanel offer={offer} visible={chat} expanded={mode === 'expanded'} expand={expand} collapse={chatBack} back={chatBack} narrow={narrow} />
      </div>
      {active && manager && <Manage initial={manager.block} close={() => manage(undefined)} />}
      {active && archive && <ArchiveDialog {...archive} close={() => preview(undefined)} done={() => {
        preview(undefined); refresh(); resetSelection(n => n + 1)
      }} />}
      {active && help && <Modal title="使用记忆工作台" close={() => helpOpen(false)}>
        <p>草稿、对话和依据按项目组隔离。正式内容按记忆块的挂载范围共享。</p>
        <p>用 <code>@memory:global</code> 指向整块，用 <code>@memory:research/notes/</code> 指向目录。带空格的路径写作 <code>{'@memory:{research/蓝牙 回连.md}'}</code>。</p>
        <p>整块和目录只提供导航。用 Dreaming 明确选择一批条目，先核对版本和可读范围，再开始检查。</p>
        <div className="row wrap"><Button onClick={refresh}>刷新记忆</Button>
          <Button onClick={() => { helpOpen(false); manage({}) }}>管理记忆块</Button></div>
      </Modal>}
    </div>
  </DeskContext.Provider>
}
