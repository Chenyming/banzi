import { useCallback, useEffect, useEffectEvent, useRef } from 'react'

const indexOfEntry = () => Number.isSafeInteger(history.state?.banziIndex)
  ? history.state.banziIndex as number : undefined

// 浏览器触发 popstate 时已经移动到目标条目。取消时沿历史栈回到原位置，保留两侧记录。
export function useGuardedHistory(enabled: boolean, accept: () => boolean) {
  const index = useRef(indexOfEntry() ?? 0)
  const restoring = useRef(false)
  const acceptEntry = useEffectEvent(accept)
  const write = useCallback((url: string | URL, replace = false) => {
    if (!replace) index.current++
    history[replace ? 'replaceState' : 'pushState']({ ...history.state, banziIndex: index.current }, '', url)
  }, [])

  useEffect(() => {
    if (!enabled) return
    if (indexOfEntry() === undefined) write(location.href, true)
    function sync() {
      const target = indexOfEntry()
      if (restoring.current) {
        if (target === index.current) restoring.current = false
        return
      }
      // 同一次跳转的 hashchange 会紧跟 popstate，不能重复触发确认。
      if (target === index.current) return
      // 手动修改地址栏 hash 会产生一个没有索引的新条目。
      const next = target ?? index.current + 1
      if (target === undefined) history.replaceState({ ...history.state, banziIndex: next }, '')
      if (acceptEntry()) {
        index.current = next
      } else {
        restoring.current = true
        history.go(index.current - next)
      }
    }
    window.addEventListener('popstate', sync)
    window.addEventListener('hashchange', sync)
    return () => {
      window.removeEventListener('popstate', sync)
      window.removeEventListener('hashchange', sync)
    }
  }, [enabled, write])
  return write
}
