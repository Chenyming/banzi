import { createContext, useCallback, useContext, useEffect, useLayoutEffect, useRef, useState } from 'react'
import type { Team } from '../protocol/types'
import { rpc, useData } from '../store'
import { explain } from '../components/ui'
import type { Catalog, Draft, DraftRef, Handoff, Messages, Operation, Picked, Target, Document } from './model'

export const MemoryNavigation = createContext<(team: string, handoff: Handoff) => void>(() => {})
export type Edit = {
  document?: Document; operation?: Operation; draft?: Draft; block?: string; messages?: Messages
  sources?: DraftRef[]
}
export type Focus = { kind: 'entry'; target: Target } | { kind: 'draft'; id: string; revision?: number }
export type Assistance = { items: Picked[]; dream: boolean; text?: string }
export interface Desk {
  team: Team; catalog?: Catalog; tick: number; ready: boolean
  refresh: () => void; config: () => void; task: (id: string) => void
  read: (target: Target) => void; draft: (id: string, revision?: number) => void
  edit: (state: Edit) => void; assist: (items: Picked[], dream?: boolean, text?: string) => void
  mergeEdits: Map<string, { versions: string; files: Record<string, string> }>
  manage: (block?: string) => void; archive: (items: DraftRef[], unselected?: number) => void
}
export const DeskContext = createContext<Desk | null>(null)
export function useDesk() {
  const ctx = useContext(DeskContext)
  if (!ctx) throw new Error('未选择项目组')
  return ctx
}

// 键变化时立即隔离旧结果，刷新同一资源时保留滚动位置。过期请求从不更新当前视图。
export function useQuery<T>(method: string, params?: object, tick = 0) {
  const ready = useData(s => s.connection.phase === 'ready')
  const generation = useData(s => s.generation)
  const config = useData(s => s.configGeneration)
  const [attempt, retry] = useState(0)
  // 主动重查立即废弃旧响应，定时刷新仍沿用同一资源的已加载数据。
  const key = params && JSON.stringify([method, params, generation, config, attempt])
  const [state, set] = useState<{ key: string; data?: T; error?: string; loading: boolean }>()
  useEffect(() => {
    if (!ready || !key) return
    let current = true
    set(old => ({ key, data: old?.key === key ? old.data : undefined, loading: true }))
    void rpc<T>(method, JSON.parse(key)[1]).then(data => {
      if (current) set({ key, data, loading: false })
    }, error => {
      if (current) set({ key, error: explain(error), loading: false })
    })
    return () => { current = false }
  }, [method, key, tick, ready])
  const current = state?.key === key ? state : undefined
  return {
    data: current?.data, error: current?.error, loading: !!key && (!current || current.loading),
    retry: useCallback(() => retry(value => value + 1), []),
  }
}

export function useAction() {
  const lock = useRef(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string>()
  const ready = useData(s => s.connection.phase === 'ready')
  async function run(action: () => Promise<void>) {
    if (!ready || lock.current) return
    lock.current = true
    setBusy(true)
    setError(undefined)
    try { await action() } catch (err) { setError(explain(err)) } finally {
      lock.current = false
      setBusy(false)
    }
  }
  return { busy: busy || !ready, error, run, setError }
}

// Activity、手机分页与最大化都可能把正文暂时隐藏。元素重新可见时才恢复阅读位置。
export function useReadingPosition(positions: Map<string, number>, key: string, loaded: boolean) {
  const scroll = useRef<HTMLDivElement>(null)
  useLayoutEffect(() => {
    const el = scroll.current
    if (!el || !loaded) return
    let visible = false
    function restore() {
      if (!el) return
      const now = el.clientHeight !== 0
      if (!visible && now) el.scrollTop = positions.get(key) ?? 0
      visible = now
    }
    function remember() {
      if (el?.clientHeight) positions.set(key, el.scrollTop)
    }
    restore()
    const observer = new ResizeObserver(restore)
    observer.observe(el)
    el.addEventListener('scroll', remember, { passive: true })
    return () => {
      el.removeEventListener('scroll', remember)
      observer.disconnect()
    }
  }, [key, positions, loaded])
  return scroll
}

export function useDebounced<T>(value: T, delay = 240) {
  const [debounced, set] = useState(value)
  useEffect(() => {
    const timer = setTimeout(() => set(value), delay)
    return () => clearTimeout(timer)
  }, [value, delay])
  return debounced
}

// 主导航展开或收起都会改变工作台可用宽度。只在跨过布局断点时更新组件。
export function useDeskSize() {
  const container = useRef<HTMLDivElement>(null)
  const [size, setSize] = useState<'single' | 'compact' | 'medium' | 'wide'>('wide')
  useLayoutEffect(() => {
    const el = container.current
    if (!el) return
    const measure = () => {
      const width = el.clientWidth
      if (width) setSize(width < 600 ? 'single' : width < 960 ? 'compact' : width < 1110 ? 'medium' : 'wide')
    }
    measure()
    const observer = new ResizeObserver(measure)
    observer.observe(el)
    return () => observer.disconnect()
  }, [])
  return { container, size }
}
