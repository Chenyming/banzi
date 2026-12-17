import { useEffect, useState } from 'react'
import { Blank, Button, Modal, Status, statusLabel } from '../components/ui'
import type { TaskTree, Team } from '../protocol/types'
import { useData } from '../store'
import { segments, type Row, type Segment } from '../protocol/task-desk'

export function Parties({ row }: { row: Row }) {
  return (
    <>
      <span className="party" title={row.origin} aria-label={'来源 ' + row.origin}>
        {row.origin}
      </span>
      <span className={'party ' + (row.member ? 'executor' : 'unassigned')} title={row.member ?? '待选择'}>
        {row.member ?? '待选择'}
      </span>
    </>
  )
}

export function AgentOverview({ tree, team, open }: { tree: TaskTree; team?: Team; open: (id: string) => void }) {
  const [all, expand] = useState(false)
  const [filter, setFilter] = useState('')
  const views = useData((s) => s.sessions)
  const names = new Set([
    'superagent',
    ...tree.sessions.map((s) => s.member),
    ...tree.assignments.map((a) => a.member),
    ...(team?.members.filter((m) => !m.role).map((m) => m.id) ?? []),
  ])
  const agents = [...names].map((name) => {
    const base = tree.sessions.find((s) => s.member === name)
    const session = base && (views[base.id]?.info ?? base)
    const active = tree.assignments.find(
      (a) => a.member === name && ['waiting', 'running', 'blocked'].includes(a.state),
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
      (name === 'superagent' ? '带队人' : '首次派发后可对话')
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
        <h2>Agent 状态</h2>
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
            disabled={!a.session}
            title={a.session ? a.description : '首次派发任务后可对话'}
            onClick={() => a.session && open(a.session.id)}
          >
            <span className="row spread">
              <strong className="ellipsis">{a.name}</strong>
              <Status state={a.state} />
            </span>
            <small className="muted ellipsis">{a.description}</small>
          </button>
        ))}
      </div>
      {visible.length > 6 && (
        <Button variant="ghost" onClick={() => expand(!all)}>
          {all ? '收起' : '展开其余 ' + (visible.length - 6) + ' 人'}
        </Button>
      )}
    </section>
  )
}

const order = [
  'running',
  'approval',
  'blocked',
  'waiting',
  'unreported',
  'preparing',
  'paused',
  'queued',
  'awaiting_dispatch',
  'declined',
  'failed',
  'interrupted',
  'cancelled',
  'done',
]
type Cards = { tree: TaskTree; rows: Row[]; select: (id: string) => void }
export function CardOverview({ tree, rows, select }: Cards) {
  const [chart, setChart] = useState(false)
  const [chosen, choose] = useState('')
  const [expanded, expand] = useState<Record<string, boolean>>({})
  const states = [...new Set(rows.map((r) => r.state))].sort((a, b) => order.indexOf(a) - order.indexOf(b))
  const current = states.includes(chosen) ? chosen : states[0]
  return (
    <section className="stack desk-overview">
      <div className="row spread wrap">
        <h2>
          任务状态 <small className="muted">{rows.length}</small>
        </h2>
        <div className="row desk-filters">
          {['纵排', '甘特图'].map((label, i) => (
            <button key={label} aria-pressed={chart === !!i} onClick={() => setChart(!!i)}>
              {label}
            </button>
          ))}
        </div>
      </div>
      {!rows.length ? (
        <Blank>暂无任务卡</Blank>
      ) : chart ? (
        <Gantt tree={tree} rows={rows} select={select} />
      ) : (
        <>
          <div className="row wrap desk-filters compact-states">
            {states.map((state) => (
              <button key={state} aria-pressed={current === state} onClick={() => choose(state)}>
                {statusLabel(state)} {rows.filter((r) => r.state === state).length}
              </button>
            ))}
          </div>
          <div className="desk-columns">
            {states.map((state) => {
              const group = rows
                .filter((r) => r.state === state)
                .sort((a, b) => (b.changed ?? '').localeCompare(a.changed ?? ''))
              return (
                <div key={state} className="stack desk-column" data-selected={current === state}>
                  <div className="row spread">
                    <Status state={state} />
                    <span className="count">{group.length}</span>
                  </div>
                  {group.slice(0, expanded[state] ? undefined : 4).map((row) => (
                    <button
                      className="card desk-tile"
                      key={row.id}
                      title={row.brief}
                      onClick={() => select(row.id)}
                    >
                      <strong>{row.summary}</strong>
                      <span className="row">
                        <Parties row={row} />
                      </span>
                    </button>
                  ))}
                  {group.length > 4 && (
                    <Button variant="ghost" onClick={() => expand({ ...expanded, [state]: !expanded[state] })}>
                      {expanded[state] ? '收起' : '另 ' + (group.length - 4) + ' 张'}
                    </Button>
                  )}
                </div>
              )
            })}
          </div>
        </>
      )}
    </section>
  )
}

function Gantt({ tree, rows, select }: Cards) {
  const [now, setNow] = useState(Date.now)
  const [detail, show] = useState<{ title: string; segment: Segment }>()
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), 1000)
    return () => clearInterval(timer)
  }, [])
  const data = rows
    .map((row) => ({ row, parts: segments(tree, row, now) }))
    .sort((a, b) => (a.parts[0]?.start ?? Infinity) - (b.parts[0]?.start ?? Infinity))
  const start = Math.min(now, ...data.map((d) => d.parts[0]?.start ?? now))
  const span = Math.max(1, now - start)
  const time = (t: number) => new Date(t).toLocaleTimeString()
  return (
    <div className="gantt card">
      <div className="gantt-row muted">
        <small>任务 · 来源 / 执行者</small>
        <div className="row spread">
          <small>{time(start)}</small>
          <small>现在 {time(now)}</small>
        </div>
      </div>
      {data.map(({ row, parts }) => (
        <div className="gantt-row" key={row.id}>
          <button className="desk-title stack" onClick={() => select(row.id)}>
            <strong>{row.summary}</strong>
            <span className="row">
              <Parties row={row} />
              <Status state={row.state} />
            </span>
          </button>
          <div className="gantt-track">
            {!parts.length && <small className="muted">暂无时间记录</small>}
            {parts.map((segment, i) => {
              const label = statusLabel(segment.state) + ' ' + time(segment.start) + ' – ' + time(segment.end)
              return (
                <button
                  key={i}
                  aria-label={label}
                  title={label}
                  data-state={segment.state}
                  data-done={row.state === 'done'}
                  onClick={() => show({ title: row.summary, segment })}
                  style={{
                    left: ((segment.start - start) / span) * 100 + '%',
                    width: ((segment.end - segment.start) / span) * 100 + '%',
                  }}
                />
              )
            })}
          </div>
        </div>
      ))}
      {detail && (
        <Modal title={detail.title} close={() => show(undefined)}>
          <Status state={detail.segment.state} />
          <p>
            {new Date(detail.segment.start).toLocaleString()} – {new Date(detail.segment.end).toLocaleString()}
          </p>
          <p>耗时 {((detail.segment.end - detail.segment.start) / 1000).toFixed(1)} 秒</p>
        </Modal>
      )}
    </div>
  )
}
