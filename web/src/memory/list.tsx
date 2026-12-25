import { useState } from 'react'
import {
  ArrowLeft, CheckSquare, ChevronLeft, ChevronRight, CircleAlert, Info, ListFilter,
  MoonStar, Plus, Search, SquarePen, X,
} from 'lucide-react'
import { toast } from 'sonner'
import { Blank, Button, IconButton, Modal, namedOptions, Picker, Problem } from '../components/ui'
import { rpc } from '../store'
import { useAction, useDesk, useQuery, useReadingPosition, type Focus } from './hooks'
import {
  blockName, browseParams, combine, identity, operations, relativeTime, selectRow,
  type DraftRef, type Filters, type Hit, type Page, type Picked, type Summary,
} from './model'

type Item = Hit | Summary

function FilterForm({ inbox, filters, change, close }: {
  inbox: boolean; filters: Filters; change: (filters: Filters) => void; close: () => void
}) {
  const { team, catalog } = useDesk()
  const [next, set] = useState(filters)
  const tasks = useQuery<{ id: string; title: string }[]>('tasks/list', { team: team.name, all: true, limit: 100 })
  const members = [...(team.superagent ? ['superagent'] : []), ...team.members.map(m => m.id)]
  const blocks = inbox ? catalog?.available : catalog?.mounted
  const discarded = inbox && next.status === 'discarded'
  return <Modal title={inbox ? '筛选本组草稿' : '筛选记忆'} close={close}>
    <form className="mem-form stack" onSubmit={event => { event.preventDefault(); change(next); close() }}>
      {!discarded && <label>记忆块<Picker label="按记忆块筛选" value={next.block ?? ''} change={block => set({ ...next, block: block || undefined })}
        options={[{ value: '', label: '全部' }, ...(blocks ?? []).map(value => ({ value, label: blockName(value) }))]} /></label>}
      {inbox ? <>
        <label>状态<Picker label="草稿状态" value={next.status ?? ''} change={value => set({ ...next, status: value as Filters['status'] || undefined,
          ...(value === 'discarded' && { block: undefined, key: undefined }) })}
          options={[{ value: '', label: '待审' }, { value: 'closed', label: '已归档' }, { value: 'discarded', label: '已丢弃的操作记录' }]} /></label>
        {discarded ? <small>丢弃时已清除正文和目标。可按草稿编号、来源或丢弃时间筛选。</small>
          : <label>条目键<input value={next.key ?? ''} onChange={e => set({ ...next, key: e.target.value })} placeholder="例如 bluetooth/reconnect.md" /></label>}
        <label>工作轮次<input type="number" min={1} value={next.cycle ?? ''} onChange={e => set({ ...next, cycle: Number(e.target.value) || undefined })} /></label>
        <label>{discarded ? '丢弃时间从' : '更新时间从'}<input type="datetime-local" value={next.after ?? ''} onChange={e => set({ ...next, after: e.target.value })} /></label>
        <label>至<input type="datetime-local" value={next.before ?? ''} onChange={e => set({ ...next, before: e.target.value })} /></label>
      </> : <>
        <label>目录或路径前缀<input value={next.prefix ?? ''} onChange={e => set({ ...next, prefix: e.target.value })} placeholder="例如 bluetooth/" /></label>
        <label className="row"><input type="checkbox" checked={!!next.banzi_archived} onChange={e => set({ ...next, banzi_archived: e.target.checked })} />仅查看已废弃</label>
      </>}
      <label>{inbox ? '投稿成员' : '成员可见范围'}<Picker label="按成员筛选" value={next.member ?? ''} change={member => set({ ...next, member })}
        options={[{ value: '', label: '全组' }, ...namedOptions(members)]} /></label>
      <label>{inbox ? '来源任务' : '任务可见范围'}<input list="mem-task-options" value={next.task ?? ''} placeholder="任务编号，可输入或选择"
        onChange={e => set({ ...next, task: e.target.value })} /></label>
      <datalist id="mem-task-options">{tasks.data?.map(t => <option key={t.id} value={t.id}>{t.title}</option>)}</datalist>
      <Problem message={tasks.error} retry={tasks.retry} />
      <div className="row spread">
        <Button variant="ghost" onClick={() => set({})}>清除条件</Button>
        <div className="row"><Button onClick={close}>取消</Button><Button type="submit" variant="primary">应用筛选</Button></div>
      </div>
    </form>
  </Modal>
}

function matches(focus: Focus | undefined, item: Item) {
  if ('proposal_id' in item) return focus?.kind === 'draft' && focus.id === item.proposal_id
  return focus?.kind === 'entry' && focus.target.block === item.block && focus.target.key === item.key
}

function Heading({ item }: { item: Item }) {
  if ('proposal_id' in item) {
    if (item.status === 'discarded') return <>
      <strong>已丢弃 · {item.proposal_id}</strong>
      <small>{item.source.member ?? '手写'} · {relativeTime((item as Summary & { at?: string }).at)}</small>
    </>
    return <>
      <strong><span className="mem-pill amber">{operations[item.operation]}</span> {item.title || item.key}</strong>
      <span className="mem-snippet">{blockName(item.block)} / {item.key}</span>
      {item.sensitive && <small className="warning">可能包含敏感内容</small>}
      <small>{item.source.member || '手写'}{item.source.task ? ` · ${item.source.task} 第 ${item.source.cycle} 轮` : ''}
        {item.accepted_count ? ' · 部分采纳' : ''}{item.sources?.length ? ` · 来源 ${item.sources.length} 稿` : ''}</small>
      <small className="row spread">{item.status === 'closed' ? '已归档' : !item.writable || item.conflict
        ? <span className="mem-warn"><CircleAlert size={13} />{item.writable ? '基线冲突' : '目标不可用'}</span>
        : item.uncertainties ? `待核实 ${item.uncertainties} 项` : `修订 ${item.revision}`}<time>{relativeTime(item.updated_at)}</time></small>
    </>
  }
  return <>
    <strong>{item.banzi_archived && '已废弃 · '}{item.title || item.key}</strong>
    <span className="mem-snippet">{item.too_large ? '正文过大，请在来源中查阅' : item.snippet || item.key}</span>
    <small className="row spread">
      <span className="ellipsis">{item.tags[0] ? '# ' + item.tags[0] : blockName(item.block)}</span>
      <time title={item.updated_at}>{relativeTime(item.updated_at)}</time>
    </small>
  </>
}

export function Listing({ viewKey, inbox, page, error, loading, filters, change, cursor, jump, back, select, focus, retry }: {
  viewKey: string; inbox: boolean; page?: Page<Item>; error?: string; loading: boolean; filters: Filters; change: (f: Filters) => void
  cursor: number; jump: (cursor: number) => void; back: () => void; select: (item: Item) => void
  focus?: Focus; retry: () => void
}) {
  const { team, catalog, assist, manage, edit, archive } = useDesk()
  const [filter, showFilter] = useState(false)
  const [selected, set] = useState<Picked[] | null>(null)
  const bulk = useAction()
  const current = catalog?.blocks.find(b => b.block === filters.block)
  const name = inbox ? '草稿收件箱' : filters.block ? blockName(filters.block) : '全部记忆'
  const refined = Object.entries(filters).some(([key, value]) => !!value && key !== 'query' && (inbox || key !== 'block'))
  const available = page?.items.filter(row => 'proposal_id' in row ? row.status === 'pending' : !row.too_large) ?? []
  const [positions] = useState(() => new Map<string, number>())
  const scroll = useReadingPosition(positions, viewKey, !!page)
  const isSelected = (item: Item) => selected?.some(s => identity(s.value) === identity(selectRow(item).value))
  function toggle(item: Item) {
    const next = selectRow(item)
    set(current => isSelected(item) ? (current ?? []).filter(s => identity(s.value) !== identity(next.value)) : combine(current ?? [], [next]))
  }
  function all() {
    void bulk.run(async () => {
      let at: number | null = 0
      const rows: Picked[] = []
      do {
        const next: Page<Item> = await rpc(inbox ? 'memory/inbox_list' : 'memory/browse', browseParams(team.name, inbox, filters, at))
        rows.push(...next.items.filter(row => 'proposal_id' in row ? row.status === 'pending' : !row.too_large).map(selectRow))
        if (next.next_cursor !== null && next.next_cursor <= at) throw new Error('分页位置已变化，请刷新后重选。')
        at = next.next_cursor
      } while (at !== null)
      set(current => current && combine(current, rows))
      if (rows.length !== page?.total) toast.info(`选入 ${rows.length} 项，请核对变更或不可读项`)
    })
  }
  function review() {
    const refs = (selected ?? []).flatMap<DraftRef>(({ value }) => 'proposal_id' in value
      ? [{ proposal_id: value.proposal_id, expected_revision: value.expected_revision }] : [])
    archive(refs, Math.max(0, (page?.total ?? 0) - refs.length))
  }
  const incomplete = page?.incomplete?.filter(name => !filters.block || name === filters.block) ?? []
  const canWrite = current?.writable || (!current && catalog?.blocks.some(b => b.writable))
  const directory = filters.prefix?.endsWith('/') ? filters.prefix : undefined
  return <section className="mem-list" aria-label={inbox ? '草稿列表' : '记忆列表'}>
    <div className="mem-list-top stack">
      <div className="row">
        <IconButton className="mem-back" label="返回范围" onClick={back}><ArrowLeft size={17} /></IconButton>
        <h2 className="ellipsis" title={name}>{name}</h2>
        <div className="row right">
          {!inbox && current && <IconButton label="记忆块详情" onClick={() => manage(current.block)}><Info size={16} /></IconButton>}
          {(!inbox || !filters.status) && <Button variant="ghost" className="mem-tiny" aria-pressed={!!selected}
            onClick={() => set(selected ? null : [])}><CheckSquare size={14} />{selected ? '完成' : '多选'}</Button>}
          {canWrite && <IconButton label="新建草稿" onClick={() => edit({ block: current?.block })}><Plus size={16} /></IconButton>}
        </div>
      </div>
      <div className="mem-search row">
        <Search size={15} />
        <input type="search" aria-label={inbox ? '搜索草稿' : '检索记忆'} placeholder={inbox ? filters.status === 'discarded' ? '搜索草稿编号或来源' : '搜索草稿或 #标签' : '搜索条目或 #标签'}
          value={filters.query ?? ''} onChange={e => change({ ...filters, query: e.target.value })} />
        <IconButton label="筛选" aria-pressed={refined} onClick={() => showFilter(true)}><ListFilter size={16} /></IconButton>
      </div>
      {refined && <button type="button" className="mem-chip" title="清除条件" onClick={() => change({})}>
        <span className="ellipsis">{[filters.task, filters.cycle && `第 ${filters.cycle} 轮`, filters.member, filters.prefix, filters.key,
          filters.banzi_archived && '已废弃', filters.status === 'closed' ? '已归档' : filters.status && '已丢弃', inbox && filters.block].filter(Boolean).join(' · ') || '已筛选'}</span><X size={13} /></button>}
      {selected && <div className="mem-bulk stack">
        <div className="row spread"><strong>已选 {selected.length} 项</strong><Button variant="ghost" onClick={() => set([])}>清空</Button></div>
        <div className="row wrap">
          <Button disabled={!available.length} onClick={() => set(combine(selected, available.map(selectRow)))}>当前页 {available.length}</Button>
          <Button disabled={bulk.busy || !page?.total} onClick={all}>全部结果 {page?.total}</Button>
        </div>
        <div className="row wrap">
          <Button disabled={!selected.length} onClick={() => assist(selected)}>{inbox ? '协助整理' : '加入对话'}</Button>
          {inbox ? <Button variant="primary" disabled={!selected.length} onClick={review}>审核并归档</Button>
            : <Button className="mem-dream" disabled={!selected.length} onClick={() => assist(selected, true)}>Dreaming</Button>}
        </div>
        <Problem message={bulk.error} />
      </div>}
      {current?.error && <Problem message={current.error} />}
      {!current?.error && incomplete.length > 0 && <small className="warning">
        {incomplete.map(blockName).join('、')} 未能完整读取，仅列出可用条目。
      </small>}
      {current?.missing_rules && !current.layer && <small className="warning">待补充说明 · 可按简介和相对路径查找</small>}
    </div>
    <div ref={scroll} className="mem-scroll mem-items" aria-busy={loading}>
      <Problem message={error} retry={retry} />
      {!error && !page && <Blank>正在加载…</Blank>}
      {page && !page.items.length && !current?.error && <Blank>
        {incomplete.length ? <Button onClick={retry}>重新读取</Button> :
          filters.query || refined || cursor ? <>没有匹配结果<Button onClick={() => change({})}>清除条件</Button></>
          : inbox ? '本组无草稿' : '当前范围尚无记忆条目'}
      </Blank>}
      {page?.items.map(item => {
        const discarded = 'proposal_id' in item && item.status === 'discarded'
        return <div className="mem-item" key={'proposal_id' in item ? item.proposal_id : identity(item)}
          data-active={matches(focus, item)}>
          {selected && !discarded && <input type="checkbox" aria-label={`选择 ${item.title || item.key}`} checked={!!isSelected(item)}
            disabled={'too_large' in item && item.too_large} onChange={() => toggle(item)} />}
          <button type="button" disabled={discarded} onClick={() => select(item)} aria-current={matches(focus, item)}><Heading item={item} /></button>
        </div>
      })}
    </div>
    <footer className="row spread">
      {page && <span>{page.total > 30 && `${cursor + 1}–${cursor + page.items.length} / `}共 {page.total} 条{inbox ? '草稿' : '记忆'}</span>}
      {page && (cursor > 0 || page.next_cursor != null) && <div className="row">
        <IconButton label="上一页" disabled={!cursor} onClick={() => jump(Math.max(0, cursor - 30))}><ChevronLeft size={15} /></IconButton>
        <IconButton label="下一页" disabled={page.next_cursor == null} onClick={() => page.next_cursor != null && jump(page.next_cursor)}><ChevronRight size={15} /></IconButton>
      </div>}
      {current && !inbox && <Button variant="ghost" className="mem-tiny" disabled={!current.readable}
        onClick={() => assist([{ value: { block: current.block, key: directory }, title: name + (directory ? '/' + directory : '') }], true)}>
        <MoonStar size={14} />{directory ? '检查目录' : '整块检查'}</Button>}
      {inbox && canWrite && <Button variant="ghost" onClick={() => edit({})}><SquarePen size={14} />写草稿</Button>}
    </footer>
    {filter && <FilterForm filters={filters} inbox={inbox} change={change} close={() => showFilter(false)} />}
  </section>
}
