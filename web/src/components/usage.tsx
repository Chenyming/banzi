import { useState } from 'react'
import type { Transcript } from '../protocol/transcript'
import { contextUsage, dollars, referenceRates } from '../protocol/usage'
import { Button, Modal } from './ui'

const exact = Intl.NumberFormat('zh-CN')
const counts = [
  ['input_tokens', '输入'], ['output_tokens', '输出'],
  ['cache_read_tokens', '缓存读取'], ['cache_write_tokens', '缓存写入'], ['reasoning_tokens', '推理'],
] as const

function tokens(value?: number) {
  return value == null ? '未上报' : exact.format(value)
}

export function UsageIndicator({ stream }: { stream?: Transcript }) {
  const [open, setOpen] = useState(false)
  const { turnUsage: turn, totalUsage: total, turnReference, sessionUsage, turnCost, sessionCost } = stream ?? {}
  const context = contextUsage(turn, total)
  const cumulative = sessionUsage?.reference_cost_usd ?? total?.reference_cost_usd
  const amount = turnReference ?? cumulative
  const scope = turnReference != null ? '本轮' : sessionUsage ? '会话' : '累计'
  const summary = amount == null ? '用量' : scope + '折算 ' + dollars(amount)
  const label = context ? `上下文窗口占用 ${context.percent}%` : '暂无上下文统计'
  return <>
    <Button variant="ghost" className="usage-button" onClick={() => setOpen(true)}
      aria-label={`查看 Token 与折算费用，${summary}`} aria-haspopup="dialog" title={label}>
      <span className="usage-ring" role="img" aria-label={label}
        style={{ '--usage-share': `${Math.min(context?.percent ?? 0, 100)}%` } as React.CSSProperties} />
      {summary}
    </Button>
    {open && <Modal title="Token 与折算费用" close={() => setOpen(false)}>
      {cumulative != null && <div className="stack usage-summary">
        <div className="row spread wrap">
          <strong>{sessionUsage ? '本会话累计折算' : '引擎累计折算'}</strong>
          <strong className="mono">{dollars(cumulative)}</strong>
        </div>
        {sessionUsage && <small className="muted">已结束轮次 · 非缓存输入 {tokens(sessionUsage.uncached_input_tokens)} · 输出 {tokens(sessionUsage.output_tokens)} · 缓存读取 {tokens(sessionUsage.cache_read_tokens)}</small>}
      </div>}
      <table className="usage-table">
        <thead><tr><th scope="col">用量</th><th scope="col">本轮</th><th scope="col">引擎累计</th></tr></thead>
        <tbody>
          <tr><th scope="row">折算费用</th><td>{dollars(turnReference)}</td><td>{dollars(total?.reference_cost_usd)}</td></tr>
          {counts.map(([key, name]) => (turn?.[key] != null || total?.[key] != null) && <tr key={key}>
            <th scope="row">{name}</th><td>{tokens(turn?.[key])}</td><td>{tokens(total?.[key])}</td>
          </tr>)}
        </tbody>
      </table>
      <div className="row spread wrap"><span>上下文窗口</span>
        <span className="mono">{context ? `${tokens(context.used)} / ${tokens(context.size)} · ${context.percent}%` : '未上报'}</span>
      </div>
      <small className="muted">{referenceRates}{(turn ?? total)?.input_includes_cache_read && '表中输入已含缓存读取。'}折算值仅用于比较用量。</small>
      {(turnCost != null || total?.cost_usd != null || sessionCost != null) && <details className="detail">
        <summary>引擎上报费用</summary>
        <p className="muted">本轮 {dollars(turnCost)} · 引擎累计 {dollars(total?.cost_usd)} · 会话小计 {dollars(sessionCost)}</p>
      </details>}
    </Modal>}
  </>
}
