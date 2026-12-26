import { useState } from 'react'
import {
  ArrowRight, Bot, Boxes, ChevronDown, ChevronRight, Circle, CircleCheck, CircleDot,
  Columns3, Crown, Users,
} from 'lucide-react'
import { Blank, Button, Status, statusLabel } from '../components/ui'
import type { TaskTree, Team } from '../protocol/types'
import { useData } from '../store'
import { columns, columnOf, formatCardTime, type Row } from '../protocol/task-desk'

export function Parties({ row }: { row: Row }) {
  return <span className="row wrap flow">
    <span>来源 {row.origin}</span><ArrowRight size={14} aria-hidden />
    <span>执行者 <span className={row.member ? 'executor' : 'unassigned'}>{row.member ?? '待选择'}</span></span>
  </span>
}

export function Times({ row, full = false }: { row: Row; full?: boolean }) {
  return <small className="muted card-times">
    <span>开始 {formatCardTime(row.start, full)}</span>
    <span>{row.state === 'done' ? '完成' : '结束'} {formatCardTime(row.end, full)}</span>
  </small>
}

export function CardTitle({ row, select }: { row: Row; select: (id: string) => void }) {
  const [expanded, expand] = useState(false)
  return <>
    <button className="desk-title" aria-label={row.summary + " " + statusLabel(row.state)} onClick={() => select(row.id)}>{row.summary}</button>
    {row.brief !== row.summary && <button className="row brief-toggle muted" aria-expanded={expanded} onClick={() => expand(!expanded)}>
      <ChevronDown className={expanded ? 'rotate-180' : ''} size={14} aria-hidden />{expanded ? '收起' : '展开完整说明'}
    </button>}
    {expanded && <p className="full-brief">{row.brief}</p>}
  </>
}

export function AgentOverview({ tree, team, open, start }: { tree: TaskTree; team?: Team; open: (id: string) => void; start?: (member: string) => void }) {
  const [all, expand] = useState(false)
  const [filter, setFilter] = useState('')
  const views = useData((s) => s.sessions)
  const names = new Set([
    'superagent',
    ...tree.eligible_members,
    ...(team?.members.map((m) => m.id) ?? []),
  ])
  const agents = [...names].map((name) => {
    const base = tree.sessions.findLast((s) => s.member === name && s.cycle === tree.task.cycle)
    const session = base && (views[base.id]?.info ?? base)
    const active = tree.assignments.find(
      (a) => a.member === name && a.cycle === tree.task.cycle && ['waiting', 'running', 'blocked'].includes(a.state),
    )
    const approval = session && tree.approvals.some((a) => !a.resolution && a.session === session.id)
    const state = approval
      ? 'approval'
      : !session
        ? 'unstarted'
        : session.status !== 'active'
          ? session.status
          : session.turn !== 'idle'
            ? session.turn
            : active?.unreported
              ? 'unreported'
              : (active?.state ?? 'idle')
    const description =
      session?.activity ||
      active?.brief ||
      team?.members.find((m) => m.id === name)?.description ||
      (name === 'superagent' ? '带队人' : '可发起对话或分派任务')
    return { name, session, state, description }
  })
  const rank = (s: string) => (s === 'approval' ? 0 : s === 'running' ? 1 : 2)
  agents.sort((a, b) => rank(a.state) - rank(b.state))
  const states = [...new Set(agents.map((a) => a.state))]
  const active = states.includes(filter) ? filter : ''
  const visible = agents.filter((a) => !active || a.state === active)
  return (
    <section className="stack">
      <div className="row wrap desk-filters">
        <h2 className="section-title"><Users size={17} aria-hidden />Agent 状态</h2>
        {['', ...states].map((s) => (
          <button
            key={s}
            aria-pressed={active === s}
            onClick={() => {
              setFilter(s)
              expand(false)
            }}
          >
            {s ? statusLabel(s) : '全部'} {s ? agents.filter((a) => a.state === s).length : agents.length}
          </button>
        ))}
      </div>
      <div className="agent-cards">
        {visible.slice(0, all ? undefined : 6).map((a) => (
          <button
            key={a.name}
            className="card"
            disabled={!a.session && !start}
            title={a.session ? a.description : '本次工作尚未开始对话'}
            onClick={() => a.session ? open(a.session.id) : start?.(a.name)}
          >
            <span className="row wrap">
              {a.name === 'superagent' ? <Crown size={16} aria-hidden /> : <Bot size={16} aria-hidden />}
              <strong>{a.name}</strong>
              <Status state={a.state}/>
            </span>
            <small className="muted ellipsis">{a.description}</small>
          </button>
        ))}
      </div>
      {visible.length > 6 && (
        <Button variant="ghost" aria-expanded={all} onClick={() => expand(!all)}>
          {all ? '收起' : '展开其余 ' + (visible.length - 6) + ' 人'}
        </Button>
      )}
    </section>
  )
}

const columnIcons = [Circle, CircleDot, CircleCheck]

export function CardOverview({ rows, select, approvals }: {
  rows: Row[]; select: (id: string) => void; approvals: (assignment?: string) => void
}) {
  const [chosen, choose] = useState(() => Math.max(0, columns.findIndex((_, i) =>
    rows.some(row => columnOf(row.state) === i))))
  const [expanded, expand] = useState<Record<number, boolean>>({})
  const groups = columns.map(({title, states}, index) => ({
    title, Icon: columnIcons[index], cards: rows.filter(r => columnOf(r.state) === index)
      .sort((a,b) => states.indexOf(a.state) - states.indexOf(b.state) || (b.changed ?? '').localeCompare(a.changed ?? ''))
  }))
  const unknown = rows.filter(row => columnOf(row.state) < 0)
  return <section className="stack desk-overview">
    <h2 className="section-title"><Columns3 size={17} aria-hidden />任务进度 · {rows.length}</h2>
    {!!unknown.length && <div className="notice warning">待核对 {unknown.length}
      {unknown.map(r => <Button key={r.id} onClick={() => select(r.id)}>{r.summary} · {r.state}</Button>)}</div>}
    <div className="row wrap desk-filters compact-states">
      {groups.map(({title,cards}, i) => <button key={title} aria-pressed={chosen === i} onClick={() => choose(i)}>{title} {cards.length}</button>)}
    </div>
    <div className="desk-columns">
      {groups.map(({title, Icon, cards}, i) => <section key={title} className="stack desk-column" data-selected={chosen === i}>
        <h3 className="row wrap"><Icon size={15} aria-hidden />{title} <span className="count">{cards.length}</span>
          {i === 2 && columns[2].states.slice(1).map(state => {
            const count = cards.filter(r => r.state === state).length
            return count ? <small key={state} className="badge danger">{statusLabel(state)} {count}</small> : null
          })}
        </h3>
        {!cards.length && <Blank>暂无任务卡</Blank>}
        {cards.slice(0, expanded[i] ? undefined : 4).map(row => <article className="card desk-tile" key={row.id}>
          <CardTitle row={row} select={select}/>
          <Parties row={row}/>
          <div className="row wrap"><Status state={row.state}/><Times row={row}/></div>
          {row.reason && <small>{row.reason}</small>}
          {i === 0 && (row.assignment || row.request) && <small className="muted">等待自 {formatCardTime((row.assignment ?? row.request)!.created_at)}</small>}
          <div className="row spread wrap"><small className="row muted"><Boxes size={14} aria-hidden />产物 {(row.assignment?.report ?? row.request?.report)?.artifacts?.length ?? 0} 份</small>
            {row.state === 'approval' ? <Button onClick={() => approvals(row.assignment?.id)}>处理审批</Button>
              : <Button variant="ghost" onClick={() => select(row.id)}>查看详情<ChevronRight size={14} aria-hidden /></Button>}</div>
        </article>)}
        {cards.length > 4 && <Button variant="ghost" aria-expanded={!!expanded[i]} onClick={() => expand({...expanded,[i]:!expanded[i]})}>{expanded[i] ? '收起' : '另 ' + (cards.length-4) + ' 张'}</Button>}
      </section>)}
    </div>
  </section>
}
