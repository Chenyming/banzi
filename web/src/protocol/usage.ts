import type { TokenUsage, Usage } from './types'

const usd = Intl.NumberFormat('en-US', { style: 'currency', currency: 'USD', maximumFractionDigits: 8 })

export function dollars(value?: number | null, missing = '未上报') {
  if (value == null || !Number.isFinite(value) || value < 0) return missing
  if (value > 0 && value < 1e-8) return '<$0.00000001'
  return usd.format(value)
}

export const referenceRates = '每百万 Token 按输入 $1、输出 $5、缓存读取 $0.10 折算。缓存写入按输入计，推理不重复计。'

export function referenceLabel(value?: number) {
  return value == null ? '暂无用量' : '折算 ' + dollars(value)
}

export function referenceSum(items: readonly { usage: TokenUsage | null }[]) {
  let sum: number | undefined
  for (const { usage } of items) {
    if (usage) sum = (sum ?? 0) + usage.reference_cost_usd
  }
  return sum
}

// 窗口大小和占用量必须来自同一次上报，输入输出累计值无法反映窗口占用。
export function contextUsage(turn?: Usage, total?: Usage) {
  for (const stats of [turn, total]) {
    const used = stats?.context_used
    const size = stats?.context_window
    if (used != null && size != null && size > 0) return { used, size, percent: Math.round(100 * used / size) }
  }
}
