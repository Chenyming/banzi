import { useLayoutEffect, useState } from 'react'

export type Theme = 'system' | 'light' | 'dark'
export const themes = [{ value: 'system', label: '跟随系统' }, { value: 'light', label: 'One Light' }, { value: 'dark', label: 'One Dark' }]

function initialTheme(): Theme {
  try {
    const preference = localStorage.getItem('banzi.theme')
    if (preference === 'light' || preference === 'dark') return preference
  } catch { /* 跟随系统。 */ }
  return 'system'
}

export function useTheme(enabled = true) {
  const [theme, setTheme] = useState(initialTheme)
  const [resolved, setResolved] = useState<'light' | 'dark'>('dark')
  useLayoutEffect(() => {
    if (!enabled) return
    const media = matchMedia('(prefers-color-scheme: dark)')
    const apply = () => {
      const mode = theme === 'system' ? media.matches ? 'dark' : 'light' : theme
      document.documentElement.dataset.theme = mode
      document.querySelector('meta[name="theme-color"]')?.setAttribute('content', getComputedStyle(document.documentElement).getPropertyValue('--canvas').trim())
      setResolved(mode)
    }
    apply()
    media.addEventListener('change', apply)
    try { localStorage.setItem('banzi.theme', theme) } catch { /* 当前页仍可切换。 */ }
    return () => media.removeEventListener('change', apply)
  }, [enabled, theme])
  return { theme, setTheme, resolved }
}
