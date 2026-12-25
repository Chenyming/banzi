import { useState } from 'react'
import { ArrowLeft, Archive, ArrowUpRight, CircleAlert, GitMerge, Inbox, LockKeyhole, PencilLine, Sparkles, Trash2 } from 'lucide-react'
import { Blank, Button, IconButton, Modal, Problem } from '../components/ui'
import { rpc } from '../store'
import { Patch, PublishFiles, SensitiveNote } from './compare'
import { RebaseDraft } from './editor'
import { useAction, useDesk, useQuery, useReadingPosition } from './hooks'
import { blockName, literal, operations, refOf, version, type ArchivePreview, type Comparison, type Draft,
  type DraftRef, type PrivateRecord, type Receipt } from './model'

const pushStates: Record<string, string> = { pushed: '已推送', pending: '待手动推送', failed: '推送失败，本地提交仍保留', not_applicable: '本地归档' }
const outcomes: Record<string, string> = { applied: '已归档', failed: '失败', skipped: '未执行', conflict: '冲突', not_executed: '未执行' }

function PrivateNotes({ item }: { item: PrivateRecord }) {
  const { team } = useDesk()
  const { source, candidate } = item
  return <section className="mem-box stack mem-private">
    <strong className="row"><LockKeyhole size={14} />仅 {team.name} 可见</strong>
    <small>来源　{source.member || '手写'} {source.task} {source.cycle && `第 ${source.cycle} 轮`} {source.assignment} {source.session}</small>
    <small>提交于 {new Date(item.created_at).toLocaleString()} · 修订 {item.revision}</small>
    <p>{candidate.evidence}</p>
    {!!source.excerpts?.length && <details className="mem-details"><summary>选取的消息 · {source.excerpts.length}</summary>
      {source.excerpts.map((text, i) => <pre className="mem-text" key={i}>{text}</pre>)}</details>}
    {!!candidate.uncertainties?.length && <><strong>待核实事项</strong><ul>
      {candidate.uncertainties.map((value, i) => <li key={i}>{value}</li>)}</ul></>}
    <small>原稿、私有依据、来源和审阅记录留在本组。</small>
  </section>
}

function Decisions({ item }: { item: Draft }) {
  const { read, draft } = useDesk()
  return <>
    {item.original && <details className="mem-details"><summary>查看最初的原稿和依据</summary>
      <pre className="mem-text">{item.original.candidate.content}</pre>
      <PrivateNotes item={item.original} />
      {item.original.previous && <pre className="mem-text">{item.original.previous}</pre>}
    </details>}
    {!!item.sources?.length && <div className="stack"><strong className="row"><GitMerge size={16} />来源草稿 · {item.sources.length}</strong>
      {item.sources.map(s => <Button key={s.proposal_id} onClick={() => draft(s.proposal_id)}>{s.proposal_id} · 修订 {s.expected_revision}</Button>)}</div>}
    {!!item.accepted?.length && <section className="mem-box stack">
      <strong>采纳记录 · {item.accepted.length}</strong>
      {item.accepted.map((receipt, index) => <div className="stack" key={index}>
        <button type="button" className="mem-link" onClick={() => read({ block: receipt.block, key: receipt.key, entry_version: receipt.entry_version })}>
          {receipt.block} / {receipt.key}<ArrowUpRight size={14} /></button>
        <small>{receipt.candidate} · 修订 {receipt.revision} · {new Date(receipt.at).toLocaleString()}</small>
        <small>提交 {version(receipt.commit)} · {pushStates[receipt.push_state] || receipt.push_state}</small>
      </div>)}
    </section>}
  </>
}

export function DraftReader({ id, revision, back, removed, positions }: {
  positions: Map<string, number>; id: string; revision?: number; back: () => void; removed: () => void
}) {
  const { team, tick, refresh, catalog, read, assist, edit, archive } = useDesk()
  const query = useQuery<Draft>('memory/inbox_read', { team: team.name, proposal_id: id, accepted_revision: revision }, tick)
  const item = query.data
  const scroll = useReadingPosition(positions, `draft:${id}:${revision ?? 'pending'}`, !!item)
  const pending = !revision && item?.status === 'pending'
  const compare = useQuery<Comparison>('memory/inbox_diff', pending && item?.writable ? { team: team.name, ...refOf(item) } : undefined, tick)
  const [confirm, discard] = useState<Draft>()
  const [baseline, setBaseline] = useState<{ item: Draft; diff?: Comparison }>()
  const action = useAction()
  const diff = compare.data
  const c = item?.candidate
  const affected = catalog?.blocks.find(b => b.block === c?.block)
  const stale = !item?.writable || !!diff?.changed || !!compare.error
  const partial = !!confirm?.accepted?.length
  return <article className="mem-read mem-draft" aria-label="草稿审阅">
    <header className="mem-crumb row">
      <IconButton label="返回列表" className="mem-back" onClick={back}><ArrowLeft size={17} /></IconButton>
      <Inbox size={16} /><code className="ellipsis">{c ? c.block + '/' + (c.to_key || c.key) : id}</code>
      <span className="mem-pill right"><LockKeyhole size={13} />本组私有</span>
    </header>
    <div className="mem-scroll mem-book" ref={scroll}>
      <Problem message={query.error} retry={query.retry} />
      {!query.error && !item && <Blank>正在读取草稿…</Blank>}
      {item?.status === 'discarded' && <Blank>该草稿已丢弃，仅保留操作记录。</Blank>}
      {item && c && <>
        <div className="row spread wrap">
          <span className="mem-pill amber">{pending ? '待审' : '已采纳'} · {operations[c.operation]}</span>
          {c.operation !== 'create' && <Button variant="ghost" onClick={() => read({ block: c.block, key: c.from_key ?? c.key, entry_version: c.entry_version })}>
            查看正式条目<ArrowUpRight size={15} /></Button>}
        </div>
        <h1>{item.title || c.key || c.to_key}</h1>
        <small>{id} · 修订 {item.revision} · 基线 {version(item.entry_version)}</small>
        {pending && (stale || item.sync_error) && <div className="mem-note warning stack">
          <strong className="row"><CircleAlert size={15} />{!item.writable ? '目标不可用，草稿已保留' : diff?.changed ? '正式条目已变化，请更新基线' : '需要核对目标'}</strong>
          {compare.error || item.sync_error}
        </div>}
        <div className="mem-note stack">
          <strong>{blockName(c.block)} · {c.from_key && c.from_key + ' → '}{c.to_key || c.key}</strong>
          <span>归档后可见　{affected?.shared.join('、') || '请核对当前挂载'}</span>
          {c.scope && <span>适用范围　{c.scope}</span>}
          {!!c.tags?.length && <span>标签　{c.tags.join('、')}</span>}
          {c.public_evidence && <span>公开依据　{c.public_evidence}</span>}
        </div>
        <details open className="mem-details"><summary>正文差异</summary><Patch before={item.previous} after={c.content} /></details>
        <details className="mem-details" open><summary>完整候选正文</summary><pre className="mem-text">{c.content}</pre></details>
        {item.previous && <details className="mem-details"><summary>原基线 · previous.md</summary><pre className="mem-text">{item.previous}</pre></details>}
        {diff?.changed && <details className="mem-details"><summary>最新正式正文</summary><pre className="mem-text">{diff.latest ?? '当前无正文'}</pre></details>}
        <SensitiveNote text={(c.content || '') + '\n' + (c.public_evidence || '')} />
        <PrivateNotes item={item} />
        <Decisions item={item} />
        {pending && <div className="row wrap mem-draft-tools">
          <Button onClick={() => edit({ draft: item })}><PencilLine size={15} />编辑草稿</Button>
          <Button onClick={() => setBaseline({ item, diff })}>{diff?.changed ? '更新基线' : '核对或另选目标'}</Button>
          <Button onClick={() => edit({ block: c.block, sources: [refOf(item)] })}>拆出新稿</Button>
        </div>}
      </>}
    </div>
    {pending && item && c && <footer className="row spread">
      <IconButton label="丢弃草稿" className="mem-discard" onClick={() => discard(item)}><Trash2 size={16} /></IconButton>
      <div className="row">
        <Button onClick={() => assist([{ value: { kind: stale ? 'conflict' : 'draft', ...refOf(item),
          task: item.source.task, cycle: item.source.cycle }, title: item.title || id }])}>
          <Sparkles size={15} />辅助整理</Button>
        <Button variant="primary" onClick={() => archive([refOf(item)])}><Archive size={15} />审核并归档</Button>
      </div>
    </footer>}
    {baseline && <RebaseDraft {...baseline} close={() => setBaseline(undefined)} />}
    {confirm && <Modal title={partial ? '放弃未采纳的剩余内容？' : '丢弃草稿？'} close={() => discard(undefined)}>
      <p>「{confirm.title}」· 修订 {confirm.revision}</p>
      <p>{partial ? '已采纳的版本、依据与审阅记录继续保留，未处理的部分将关闭。' : '将移除草稿正文和私有依据，只保留操作记录。此操作无法撤销。'}</p>
      <Problem message={action.error} />
      <div className="row actions"><Button onClick={() => discard(undefined)}>取消</Button>
        <Button variant="danger" disabled={action.busy} onClick={() => void action.run(async () => {
          await rpc('memory/inbox_discard', { team: team.name, ...refOf(confirm), remaining_only: partial })
          discard(undefined)
          refresh()
          removed()
        })}>{partial ? '放弃剩余内容' : '确认丢弃'}</Button></div>
    </Modal>}
  </article>
}

export function ArchiveDialog({ items, unselected, close, done }: {
  items: DraftRef[]; unselected?: number; close: () => void; done: (applied: Receipt[]) => void
}) {
  const { team, refresh, draft } = useDesk()
  const preview = useQuery<ArchivePreview>('memory/inbox_preview', { team: team.name, items })
  const [result, setResult] = useState<Receipt[]>()
  const action = useAction()
  const rows = preview.data?.items ?? []
  const counts = new Map<string, number>()
  for (const row of rows) {
    const label = !row.operation ? '冲突' : (row.sources?.length ?? 0) > 1 ? '合并' : operations[row.operation]
    counts.set(label, (counts.get(label) ?? 0) + 1)
  }
  const plans = [...new Map(rows.filter(r => r.publication).map(r => [r.group, r])).values()]
  const shared = plans.some(p => !p.block.startsWith('team:'))
  const token = preview.data?.preview_token
  const finish = () => result ? done(result) : close()
  return <Modal title={result ? '归档结果' : '确认归档范围'} close={finish} wide>
    <div className="mem-archive stack">
      {result ? <>
        {result.map(item => <section key={item.proposal_id} className="mem-box stack">
          <strong className={item.archived ? 'success' : 'warning'}>{outcomes[item.result] ?? item.result} · {item.block} / {item.key || item.proposal_id}</strong>
          {item.commit && <code>提交 {item.commit}</code>}
          {item.archived && <small>{pushStates[item.push_state] || item.push_state}</small>}
          {item.reason && <p>{item.reason}</p>}
        </section>)}
        <div className="row actions"><Button variant="primary" onClick={finish}>完成</Button></div>
      </> : <>
        <p>已选 {items.length} 稿 · {[...counts].map(([k, v]) => k + ' ' + v).join(' · ')}{unselected != null && ' · 未选 ' + unselected}</p>
        {preview.loading && <Blank>正在核对草稿、目标和共享范围…</Blank>}
        <Problem message={preview.error} retry={preview.retry} />
        {rows.map(row => <div key={row.proposal_id} className="stack">
          <div className="row wrap"><strong>{row.operation && operations[row.operation]} {literal(row)}</strong>
            <small>基线 {version(row.entry_version)} · 修订 {row.revision}</small>
            <Button variant="ghost" onClick={() => { close(); draft(row.proposal_id) }}>返回草稿</Button></div>
          {row.message && <Problem message={row.message} />}
          {row.link_warnings?.map(link => <div key={literal(link.target)} className="mem-note warning">
            {link.unavailable_in.join('、')} 无法查看关联条目 {literal(link.target)}
          </div>)}
        </div>)}
        {plans.map(first => <section className="mem-preview" key={first.group}>
          <div className="stack"><h3>写入正式记忆</h3><PublishFiles plan={first.publication!} diff={first.diff} /></div>
          <div className="stack"><h3>留在本组</h3>
            {rows.filter(row => row.group === first.group).map(row => row.retained && <div key={row.proposal_id}>
              <small>{row.key} · {row.proposal_id}</small>
              <PrivateNotes item={row.retained} />
            </div>)}
          </div>
        </section>)}
        {preview.data && !token && <p className="warning">部分目标需要重新核对，暂未执行任何归档。</p>}
        <Problem message={action.error} />
        <div className="mem-dialog-footer row actions wrap">
          <Button disabled={action.busy} onClick={close}>取消</Button>
          {(!!action.error || !!preview.data && !token) && <Button disabled={action.busy} onClick={() => {
            action.setError(undefined)
            preview.retry()
          }}>重新预览</Button>}
          <Button variant="primary" disabled={!token || preview.loading || action.busy} onClick={() => void action.run(async () => {
            const response = await rpc<{ items: Receipt[] }>('memory/inbox_archive', { team: team.name, preview_token: token })
            setResult(response.items)
            refresh()
          })}><Archive size={15} />{shared ? '确认共享归档' : '确认归档'}</Button>
        </div>
      </>}
    </div>
  </Modal>
}
