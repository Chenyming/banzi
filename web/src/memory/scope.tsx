import { useState } from 'react'
import {
  ArrowLeft, BookOpen, ChevronRight, CircleAlert, FolderLock, GitBranch, Globe2, Inbox,
  Info, Layers, ListChecks, LockKeyhole, Network, Settings2, Users,
} from 'lucide-react'
import { Blank, Button, IconButton, Modal, Problem } from '../components/ui'
import { useDesk } from './hooks'
import { blockName, type Block, type Catalog } from './model'

export function BlockIcon({ block, size = 16 }: { block: Block; size?: number }) {
  const Icon = block.block === 'global' ? Globe2 : block.layer === 'team' ? FolderLock :
    block.backend === 'sqlite' ? ListChecks : block.binding ? GitBranch : BookOpen
  return <Icon size={size} />
}
export function AccessMatrix({ data, team, only }: { data: Catalog; team: string; only?: string }) {
  const names = only ? [only] : data.available.filter(b => !b.includes(':'))
  const current = data.matrix.find(row => row.team === team)
  return <div className="stack mem-access">
    <div className="mem-table-wrap"><table><thead><tr><th>记忆块</th>
      {data.matrix.map(row => <th key={row.team}>{row.team}{row.team === team && ' · 当前'}</th>)}
    </tr></thead><tbody>
      {names.map(name => {
        const b = data.blocks.find(b => b.block === name)
        const write = b ? b.writable : name === 'global' || data.registry.find(r => r.block === name)?.writable
        return <tr key={name}><th>{blockName(name)}</th>{data.matrix.map(row => {
          const mounted = row.blocks.includes(name)
          return <td key={row.team} className={!mounted ? 'muted' : write ? 'success' : ''}>
            {!mounted ? '未挂载' : b?.error ? '暂不可用' : write ? '可提议' : '只读'}
          </td>
        })}</tr>
      })}
    </tbody></table></div>
    <section className="mem-box stack">
      <strong>{team} · 记忆管理员{data.curator ? ' · ' + data.curator.engine : '未设置'}</strong>
      {current?.read_blocks && <>
        <span>可读　{current.read_blocks.map(blockName).join('、') || '无'}</span>
        <span>可提议　{current.propose_blocks?.map(blockName).join('、') || '无'}</span>
      </>}
      <small>本组的草稿、依据与管理员对话仅本组可见。归档后，其他挂载组也能读到正式内容。</small>
    </section>
  </div>
}

export function Scope({ inbox, block, counts, incomplete, error, choose, back }: {
  inbox: boolean; block?: string; counts?: Record<string, number>; incomplete?: string[]; error?: string
  choose: (inbox: boolean, block?: string) => void; back?: () => void
}) {
  const { catalog, team, manage, refresh } = useDesk()
  const [matrix, show] = useState(false)
  const total = counts ? Object.values(counts).reduce((a, b) => a + b, 0) : undefined
  function row(b: Block) {
    return <div key={b.block} className="mem-scope-row" data-current={!inbox && block === b.block}>
      <button className="mem-nav" type="button" aria-current={!inbox && block === b.block} onClick={() => choose(false, b.block)}
        title={b.error || b.description || b.block}>
        <BlockIcon block={b} /><span className="ellipsis">{blockName(b.block)}</span>
        {b.error ? <CircleAlert size={15} className="warning" /> : b.missing_rules && !b.layer
          ? <span title="待补充说明"><Info size={14} /></span> : null}
        {counts && !b.error && <small className="right">
          {incomplete?.includes(b.block) ? <span title="部分资料未能读取">≥ {counts[b.block] ?? 0}</span> : counts[b.block] ?? 0}
        </small>}
      </button>
      <IconButton label={blockName(b.block) + ' 详情与操作'} onClick={() => manage(b.block)}><Info size={15} /></IconButton>
    </div>
  }
  return <aside className="mem-scope" aria-label="记忆范围">
    <div className="mem-scroll">
      {back && <Button variant="ghost" onClick={back} className="mem-scope-back"><ArrowLeft size={15} />返回</Button>}
      <h3>工作台</h3>
      <button className="mem-nav" type="button" aria-current={!inbox && !block} onClick={() => choose(false)}>
        <Layers size={16} />全部记忆<small className="right">{total != null && incomplete?.length ? `≥ ${total}` : total}</small>
      </button>
      <button className="mem-nav" type="button" aria-current={inbox} onClick={() => choose(true)}>
        <Inbox size={16} />草稿收件箱{catalog && <small className="right mem-count">{catalog.drafts}</small>}
      </button>
      <Problem message={error} retry={refresh} />
      {!catalog && !error && <Blank>正在读取挂载…</Blank>}
      {catalog && <>
        <h3><LockKeyhole size={13} />本组私有</h3>
        {catalog.blocks.filter(b => b.block.includes(':')).map(row)}
        {!catalog.blocks.some(b => b.block.includes(':')) && <p className="muted small">暂无挂载</p>}
        <h3><Users size={14} />共享记忆块</h3>
        {catalog.blocks.filter(b => !b.block.includes(':')).map(row)}
        {!catalog.blocks.some(b => !b.block.includes(':')) && <p className="muted small">暂无共享块</p>}
      </>}
    </div>
    <div className="mem-scope-base">
      <button type="button" className="mem-nav" onClick={() => manage()}><Settings2 size={16} />管理记忆块</button>
      <button type="button" className="mem-nav" onClick={() => show(true)} disabled={!catalog}>
        <Network size={16} />共享范围<ChevronRight className="right" size={15} /></button>
    </div>
    {matrix && catalog && <Modal title="挂载与访问范围" wide close={() => show(false)}>
      <AccessMatrix data={catalog} team={team.name} />
    </Modal>}
  </aside>
}
