import { useState } from 'react'
import {
  ArrowLeft, BookMarked, ChevronRight, Clock3, Copy, FileText, History, Link2, LockKeyhole,
  MessageSquare, MoonStar, PencilLine, Users, Waypoints,
} from 'lucide-react'
import { RichText } from '../components/content'
import { Blank, Button, copy, IconButton, Modal, Problem } from '../components/ui'
import { useDesk, useQuery, useReadingPosition } from './hooks'
import { BlockIcon, AccessMatrix } from './scope'
import { blockName, literal, readingKey, relativeTime, targetOf, version, type Document, type Hit, type Link, type Page, type Review, type Target } from './model'

export function Source({ doc }: { doc: Document }) {
  const { team, draft, tick } = useDesk()
  const [opened, set] = useState(false)
  const base = { team: team.name, block: doc.block, key: doc.key }
  const sources = useQuery<Page<{ proposal_id: string; revision: number }>>('memory/inbox_list',
    opened ? { ...base, entry_version: doc.entry_version } : undefined, tick)
  const reviews = useQuery<(Review & { evidence?: string })[]>('memory/reviews', opened ? base : undefined, tick)
  const review = reviews.data?.[0]
  return <details className="mem-details" onToggle={e => set(e.currentTarget.open)}>
    <summary><BookMarked size={14} />查看来源与核实记录</summary>
    <div className="stack">
      <Problem message={sources.error || reviews.error} retry={() => { sources.retry(); reviews.retry() }} />
      {sources.data?.items.map(item => <Button key={item.proposal_id + ':' + item.revision}
        onClick={() => draft(item.proposal_id, item.revision)}>本组原稿 · {item.proposal_id} · 修订 {item.revision}</Button>)}
      {sources.data?.total === 0 && <span>本组没有此版本的归档来源。</span>}
      {review ? <>
        <span>上次检查　{review.checked ? new Date(review.checked).toLocaleString() : '—'} · {review.reason}</span>
        <span>上次核实　{review.verified ? new Date(review.verified).toLocaleString() : '尚未核实'}</span>
        {review.entry_version !== doc.entry_version && <span className="warning">上次检查后条目已变更</span>}
        {review.evidence && <p>上次有效依据　{review.evidence}</p>}
      </> : reviews.data && <span>暂无权威快照核实记录，可通过 Dreaming 发起检查。</span>}
    </div>
  </details>
}
function Related({ links, reverse = false }: { links?: Link[]; reverse?: boolean }) {
  const { read } = useDesk()
  if (!links?.length) return null
  return <details className="mem-details" open={!reverse}>
    <summary>{reverse ? <Waypoints size={15} /> : <Link2 size={15} />}{reverse ? '反向引用' : '关联记忆'} · {links.length}</summary>
    {links.map(link => <button type="button" className="mem-nav" key={literal(link)} onClick={() => read(targetOf(link))}>
      <FileText size={14} /><span className="ellipsis">{link.banzi_archived && '已废弃 · '}{link.title}</span>
      <small className="right">{blockName(link.block)}</small><ChevronRight size={14} />
    </button>)}
  </details>
}

function Historical({ target }: { target: Target }) {
  const { team, read } = useDesk()
  const past = useQuery<Document>('memory/read', { team: team.name, block: target.block, key: target.key, commit: target.commit })
  const unavailable = !!past.error || (target.entry_version && past.data && past.data.entry_version !== target.entry_version)
  return <div className="stack">
    <h2>历史版本 · {version(target.commit)}</h2>
    <code>{literal(target)} · {target.entry_version || target.commit}</code>
    {unavailable ? <p role="alert">无法还原当时的正文，仅保留此定位信息。</p> : past.data
      ? <pre className="mem-text">{past.data.content}</pre> : <Blank>正在读取…</Blank>}
    <Button onClick={() => read({ block: target.block, key: target.key })}>打开当前条目</Button>
  </div>
}

export function Reader({ target, hit, back, positions }: {
  target: Target; hit?: Hit; back: () => void; positions: Map<string, number>
}) {
  const { team, catalog, manage, edit, read, assist, tick } = useDesk()
  const [sharing, show] = useState(false)
  const block = catalog?.blocks.find(b => b.block === target.block)
  const query = useQuery<Document>('memory/read', block?.readable && !target.commit
    ? { team: team.name, block: target.block, key: target.key } : undefined, tick)
  const doc = query.data
  const task = target.block.startsWith('tasks:')
  const scroll = useReadingPosition(positions, readingKey(target), !!doc)
  const picked = doc ? [{ value: targetOf(doc), title: doc.title }] : []
  const tags = Array.isArray(doc?.metadata?.tags) ? doc.metadata.tags.filter(t => typeof t === 'string') : hit?.tags ?? []
  const history = doc?.history?.[0]?.split(' ') ?? []
  const updated = hit?.updated_at || history[1]
  const unavailable = !!catalog && !block?.readable
  return <article className="mem-read" aria-label="记忆正文">
    <header className="mem-crumb row">
      <IconButton label="返回列表" className="mem-back" onClick={back}><ArrowLeft size={17} /></IconButton>
      {block && <button type="button" className="mem-link" onClick={() => manage(block.block)}><BlockIcon block={block} />{blockName(block.block)}</button>}
      {block && <ChevronRight size={14} />}
      <code className="ellipsis" title={target.key}>{target.key}</code>
      {block && <IconButton label="复制引用" className="right" onClick={() => void copy(literal(target))}><Copy size={15} /></IconButton>}
    </header>
    <div className="mem-scroll mem-book" ref={scroll}>
      {unavailable ? <Blank>引用不可用，请返回核对原输入或挂载范围。</Blank>
        : target.commit ? <Historical target={target} /> : query.error
          ? <Problem message={query.error} retry={query.retry} /> : !doc ? <Blank>正在读取条目…</Blank> : <>
        <div className="row spread wrap">
          {doc.block.includes(':') ? <span className="mem-pill"><LockKeyhole size={14} />{team.name} · 本组私有</span>
            : <button type="button" className="mem-pill teal" onClick={() => show(true)}><Users size={15} />
              {doc.shared.length} 个项目组共享<ChevronRight size={13} /></button>}
          <small title={doc.entry_version}>{block?.binding ? '外部 Git' : task ? '任务摘要' : block?.backend === 'directory' ? '只读目录' : 'Git'} · {version(doc.entry_version)}</small>
        </div>
        <h1>{doc.title || doc.key}</h1>
        {doc.banzi_archived && <div className="mem-note warning">条目已废弃，自动匹配与显式引用均不会注入旧结论。</div>}
        {target.entry_version && doc.entry_version !== target.entry_version && <p className="mem-note warning">指定版本 {version(target.entry_version)} 已变化，当前显示最新正文。</p>}
        <div className="mem-meta row wrap">
          {updated && <span title={updated}><Clock3 size={14} />{relativeTime(updated)}更新</span>}
          {doc.branch && <span title={doc.commit}>{doc.branch} · {version(doc.commit)}</span>}
          {!doc.writable && <span>只读</span>}
        </div>
        {!task && tags.length > 0 && <div className="mem-tags row wrap">{tags.map(tag => <span key={tag}># {tag}</span>)}</div>}
        {typeof doc.metadata?.scope === 'string' && doc.metadata.scope && <p className="mem-note">适用范围　{doc.metadata.scope}</p>}
        <RichText text={doc.body.replace(/^\s*#\s+([^\n]+)\n?/, (line, title: string) => title.trim() === doc.title ? '' : line)} memory={read} />
        <Related links={doc.links} /><Related links={doc.backlinks} reverse />
        {!task && <Source doc={doc} />}
        {!!doc.history?.length && <details className="mem-details">
          <summary><History size={14} />版本历史 · {doc.history.length}</summary>
          {doc.history.map(entry => {
            const [sha, date, ...title] = entry.split(' ')
            return <button className="mem-nav" type="button" key={sha} onClick={() => read({ block: doc.block, key: doc.key, commit: sha })}>
              <code>{version(sha)}</code><span className="ellipsis">{title.join(' ')}</span><small className="right">{date?.slice(0, 10)}</small>
            </button>
          })}
        </details>}
        <details className="mem-details"><summary>查看 Markdown 原文</summary><pre className="mem-text">{doc.content}</pre></details>
      </>}
    </div>
    {doc && <footer className="row">
      {!task && doc.writable && <Button variant="ghost" onClick={() => edit({ document: doc, operation: doc.banzi_archived ? 'restore' : 'revise' })}>
        <PencilLine size={16} />{doc.banzi_archived ? '恢复条目' : '写草稿'}</Button>}
      <div className="right row">
        <Button onClick={() => assist(picked)}><MessageSquare size={15} />加入对话</Button>
        {!doc.banzi_archived && <Button className="mem-dream" onClick={() => assist(picked, true)}><MoonStar size={15} />Dreaming</Button>}
      </div>
    </footer>}
    {sharing && catalog && <Modal title="正式条目共享范围" close={() => show(false)} wide>
      <AccessMatrix team={team.name} data={catalog} only={target.block} />
    </Modal>}
  </article>
}
