import { Copy, FileCode2 } from 'lucide-react'
import { toast } from 'sonner'
import { memo, useEffect, useMemo, useState } from 'react'
import Markdown from 'react-markdown'
import { remarkMemory } from '../memory/markdown'
import { parseTarget, type Target } from '../memory/model'
import remarkGfm from 'remark-gfm'
import highlight from 'highlight.js/lib/core'
import bash from 'highlight.js/lib/languages/bash'
import javascript from 'highlight.js/lib/languages/javascript'
import json from 'highlight.js/lib/languages/json'
import python from 'highlight.js/lib/languages/python'
import rust from 'highlight.js/lib/languages/rust'
import typescript from 'highlight.js/lib/languages/typescript'
import yaml from 'highlight.js/lib/languages/yaml'
import { IconButton, copy } from './ui'

for (const [name, language] of Object.entries({ bash, javascript, json, python, rust, typescript, yaml })) {
  highlight.registerLanguage(name, language)
}
const extensionLanguages: Record<string, string> = {
  rs: 'rust', ts: 'typescript', tsx: 'typescript', js: 'javascript', jsx: 'javascript',
  mjs: 'javascript', json: 'json', sh: 'bash', bash: 'bash', py: 'python', yml: 'yaml', yaml: 'yaml',
}

export function display(value: unknown): string {
  return typeof value === 'string' ? value : JSON.stringify(value, null, 2) ?? ''
}

export function basename(path: string) { return path.split('/').filter(Boolean).at(-1) ?? '/' }

export function pathFrom(path: string, base?: string): string | undefined {
  if (!path || /[\u0000-\u001f]/.test(path) || /^[a-z][a-z0-9+.-]*:/i.test(path)) return undefined
  if (!path.startsWith('/') && !base?.startsWith('/')) return undefined
  const parts: string[] = []
  for (const part of (path.startsWith('/') ? path : `${base}/${path}`).split('/')) {
    if (part === '..') parts.pop()
    else if (part && part !== '.') parts.push(part)
  }
  return '/' + parts.join('/')
}

export function PathChip({ path, open, label, resolve }: {
  path: string; open: (path: string) => void; label?: React.ReactNode
  resolve?: (path: string) => Promise<string>
}) {
  const [result, setResult] = useState<{ path: string; manual?: string }>()
  const current = result?.path === path ? result : undefined
  useEffect(() => {
    if (!current || current.manual) return
    const timer = window.setTimeout(() => setResult(undefined), 2000)
    return () => window.clearTimeout(timer)
  }, [current])
  async function act(copyOnly: boolean) {
    try {
      const absolute = resolve ? await resolve(path) : path
      if (!absolute.startsWith('/')) throw new Error('无法定位该文件的根目录')
      if (!copyOnly) return open(absolute)
      try {
        await navigator.clipboard.writeText(absolute)
        setResult({ path })
      } catch {
        setResult({ path, manual: absolute })
      }
    } catch (error) { toast.error(String(error)) }
  }
  const parent = path.slice(0, path.lastIndexOf('/')).split('/').slice(-2).join('/')
  return <span className="file-reference">
    <button type="button" className="path-chip mono" title={path} onClick={() => void act(false)}>
      <FileCode2 size={14} /><span>{label ?? basename(path)} {parent && <small className="muted">（{parent}/）</small>}</span>
    </button>
    <button type="button" className="path-chip" aria-label="复制绝对路径" onClick={() => void act(true)}>
      <span aria-live="polite">{current && !current.manual ? '路径已复制' : '复制绝对路径'}</span>
    </button>
    {current?.manual && <input readOnly aria-label="手动复制绝对路径" value={current.manual} autoFocus onFocus={e => e.target.select()} />}
  </span>
}

function markdownPath(href: string, cwd?: string) {
  try { return pathFrom(decodeURIComponent(href.split(/[?#]/)[0]), cwd) } catch { return undefined }
}

export const RichText = memo(function RichText({ text, cwd, open, memory }: { text: string; cwd?: string; open?: (path: string) => void; memory?: (target: Target) => void }) {
  return <div className="markdown"><Markdown
    remarkPlugins={memory ? [remarkGfm, remarkMemory] : [remarkGfm]}
    skipHtml
    components={{
      img: ({ alt }) => <span>{alt}</span>,
      a: ({ href, children, node }) => {
        const target = node?.properties['data-memory'] ?? node?.properties.dataMemory
        if (memory && typeof target === 'string') return <button type="button" className="mem-link"
          onClick={() => memory(parseTarget(target))}>{children}</button>
        const path = href && !href.startsWith('#') ? markdownPath(href, cwd) : undefined
        return path && open
          ? <PathChip open={open} path={path} label={children}/>
          : <a href={href} target={href?.startsWith('#') ? undefined : '_blank'} rel="noreferrer">{children}</a>
      },
      pre: ({ children, node }) => {
        const code = node?.children[0]
        const text = code?.type === 'element' ? code.children.map(item => item.type === 'text' ? item.value : '').join('') : ''
        const className = code?.type === 'element' ? code.properties.className : undefined
        const language = Array.isArray(className) ? String(className[0]).replace(/^language-/, '') : undefined
        return <div className="code-block"><CodeText text={text} language={language} fallback={children} />
          <IconButton label="复制代码" onClick={() => copy(text)}><Copy size={14} /></IconButton>
        </div>
      },
    }}
  >{text}</Markdown></div>
})

function highlighted(text: string, language?: string) {
  if (!language || !highlight.getLanguage(language)) return undefined
  // highlight.js 输出转义后的文本与语法着色 span。
  return highlight.highlight(text, { language, ignoreIllegals: true }).value
}

function CodeText({ text, language, fallback }: { text: string; language?: string; fallback?: React.ReactNode }) {
  const html = useMemo(() => highlighted(text, language), [text, language])
  return <pre>{html === undefined ? (fallback ?? <code>{text}</code>) : <code dangerouslySetInnerHTML={{ __html: html }} />}</pre>
}

export const SourceCode = memo(function SourceCode({ text, path, wrap }: { text: string; path: string; wrap: boolean }) {
  const language = extensionLanguages[path.split('.').at(-1) ?? ''] ?? ''
  const lines = useMemo(() => {
    const html = highlighted(text, language)
    if (html === undefined) return text.split('\n').map(line => <code>{line || ' '}</code>)
    const openSpans: string[] = []
    return html.split('\n').map(line => {
      // highlight.js 转义源码，只生成用于着色的 span。跨行 span 在每一行重新打开。
      const prefix = openSpans.join('')
      for (const [tag] of line.matchAll(/<\/span>|<span class="[^"]+">/g)) {
        if (tag === '</span>') openSpans.pop()
        else openSpans.push(tag)
      }
      const row = prefix + (line || ' ') + '</span>'.repeat(openSpans.length)
      return <code dangerouslySetInnerHTML={{ __html: row }} />
    })
  }, [text, language])
  return <div className={`source-code mono ${wrap ? 'wrap' : ''}`} tabIndex={0} aria-label="文件源码">
    {lines.map((line, i) => <div className="source-line" key={i}><span className="line-number" aria-hidden>{i + 1}</span>{line}</div>)}
  </div>
})

export function InlineCode({ text, path }: { text: string; path: string }) {
  const html = highlighted(text, extensionLanguages[path.split('.').at(-1) ?? ''])
  return html === undefined ? <code>{text || ' '}</code> : <code dangerouslySetInnerHTML={{ __html: html || ' ' }} />
}
