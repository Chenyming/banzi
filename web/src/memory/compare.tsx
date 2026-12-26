import { useMemo } from 'react'
import { AlertTriangle, GitBranch, Users } from 'lucide-react'
import { Button } from '../components/ui'
import { version, type Publication } from './model'

// 在两处相隔较远的修改间保留公共行。短段求最长公共子序列，长段按相同的行拆分，
// 限制矩阵大小和递归层数，避免大量短行在编辑时分配平方级空间。
export function diffLines(before: string, after: string) {
  if (before === after) return []
  const a = before ? before.split('\n') : []
  const b = after ? after.split('\n') : []
  const changes: string[] = []
  let budget = 1_000_000
  function compare(i: number, end: number, j: number, last: number, depth = 0) {
    while (i < end && j < last && a[i] === b[j]) {
      changes.push(' ' + a[i++])
      j++
    }
    const tail = end
    while (i < end && j < last && a[end - 1] === b[last - 1]) { end--; last-- }
    const width = last - j + 1
    const size = (end - i + 1) * width
    if (i < end && j < last && size <= budget) {
      budget -= size
      const table = new Uint16Array(size)
      const offset = i * width + j
      for (let x = end - 1; x >= i; x--) {
        for (let y = last - 1; y >= j; y--) {
          const k = x * width + y - offset
          table[k] = a[x] === b[y] ? 1 + table[k + width + 1] : Math.max(table[k + 1], table[k + width])
        }
      }
      while (i < end && j < last) {
        const k = i * width + j - offset
        if (a[i] === b[j]) { changes.push(' ' + a[i++]); j++ }
        else if (table[k + width] >= table[k + 1]) changes.push('-' + a[i++])
        else changes.push('+' + b[j++])
      }
    } else if (i < end && j < last && depth < 12) {
      const mid = Math.floor((j + last) / 2)
      const centers = new Map<string, number>()
      for (let y = j; y < last; y++) {
        const old = centers.get(b[y])
        if (old == null || Math.abs(y - mid) < Math.abs(old - mid)) centers.set(b[y], y)
      }
      let anchor: [number, number] | undefined
      let distance = Infinity
      for (let x = i; x < end; x++) {
        const y = centers.get(a[x])
        if (y === undefined) continue
        const d = Math.abs(x - (i + end) / 2) + Math.abs(y - mid)
        if (d < distance) { anchor = [x, y]; distance = d }
      }
      if (anchor) {
        const [x, y] = anchor
        compare(i, x, j, y, depth + 1)
        changes.push(' ' + a[x])
        compare(x + 1, end, y + 1, last, depth + 1)
        i = end
        j = last
      }
    }
    while (i < end) changes.push('-' + a[i++])
    while (j < last) changes.push('+' + b[j++])
    while (end < tail) changes.push(' ' + a[end++])
  }
  compare(0, a.length, 0, b.length)
  const lines: string[] = []
  for (let i = 0; i < changes.length;) {
    if (!changes[i].startsWith(' ')) { lines.push(changes[i++]); continue }
    const start = i
    while (changes[i]?.startsWith(' ')) i++
    const from = start === 0 ? Math.max(0, i - 2) : start
    const to = i === changes.length ? Math.min(start + 2, i) : i
    if (to - from <= 4) lines.push(...changes.slice(from, to))
    else lines.push(...changes.slice(from, from + 2), `… 省略 ${to - from - 4} 行未修改内容 …`, ...changes.slice(to - 2, to))
  }
  return lines
}
export function Patch({ diff, before, after }: { diff?: string; before?: string; after?: string }) {
  const chunks = useMemo(() => {
    const lines = diff ? diff.split('\n') : diffLines(before || '', after || '')
    const chunks: { kind: string; text: string }[] = []
    for (const line of lines) {
      const kind = line.startsWith('+') ? 'mem-add' : line.startsWith('-') ? 'mem-cut' : ''
      const last = chunks.at(-1)
      if (last && last.kind === kind) last.text += line + '\n'
      else chunks.push({ kind, text: line + '\n' })
    }
    return chunks
  }, [diff, before, after])
  if (!chunks.length) return <small>正文没有变化，归档时仍会核对元数据和目标路径。</small>
  return <pre className="mem-text mem-patch">{chunks.map(({ kind, text }, i) => <span key={i} className={kind}>{text}</span>)}</pre>
}

// 服务端 git merge-file 使用 diff3 标签，选取一处后只替换这一段。
export function conflicts(text: string) {
  return [...text.matchAll(/^<<<<<<< [^\n]*\n([\s\S]*?)^\|{7} [^\n]*\n([\s\S]*?)^=======\r?\n([\s\S]*?)^>>>>>>> [^\n]*(?:\n|$)/gm)]
}
export function MergeEditor({ text, change, left = '最新正式正文', right = '草稿正文' }: {
  text: string; change: (text: string) => void; left?: string; right?: string
}) {
  const parts = conflicts(text)
  return <div className="stack">
    {parts.map(([range, latest, base, draft], i) => {
      const start = parts[i].index!
      const update = (v: string) => change(text.slice(0, start) + v + text.slice(start + range.length))
      return <section className="mem-box stack" key={i}>
        <strong>冲突 {i + 1} · 第 {text.slice(0, start).split('\n').length} 行</strong>
        <div className="mem-triple">
          <section><small>共同基线</small><pre>{base}</pre></section>
          <section><small>{left}</small><pre>{latest}</pre></section>
          <section><small>{right}</small><pre>{draft}</pre></section>
        </div>
        <div className="row wrap">
          <Button onClick={() => update(latest)}>采用{left}</Button>
          <Button onClick={() => update(draft)}>采用{right}</Button>
          <Button onClick={() => update(latest + draft)}>保留双方</Button>
        </div>
      </section>
    })}
    <label>合并候选 · 可逐行修改<textarea rows={12} value={text} onChange={e => change(e.target.value)} /></label>
  </div>
}

export function SensitiveNote({ text = '', detected }: { text?: string; detected?: boolean }) {
  if (!detected && !/(?:password|passwd|secret(?:[_-]?(?:access[_-]?)?key)?|authorization|token|密钥|密码|(?:api|private)[_-]?key)["']?\s*[:=：]|-----BEGIN [A-Z0-9 -]*PRIVATE KEY|\b(?:Bearer|Basic)\s+\S+|xox[bpas]-|sk-(?:proj|ant)-|ghp_|github_pat_|AKIA/i.test(text)) return null
  return <div className="mem-note warning row"><AlertTriangle size={16} />可能包含敏感内容，请核对要保存或公开的文字。</div>
}

export function PublishFiles({ plan, diff }: { plan: Publication; diff?: string }) {
  return <section className="mem-public stack">
    <div className="row wrap"><GitBranch size={16} /><strong>{plan.block}</strong>
      <code>{plan.branch}</code>{plan.parents.map(sha => <code key={sha} title={sha}>{version(sha)}</code>)}</div>
    {plan.binding && <code>{plan.binding.url}</code>}
    <div className="row wrap"><Users size={15} />本机可见组　{plan.shared.join('、') || '本组'}</div>
    <div className="mem-note">{plan.block.startsWith('team:') ? '正式内容保存在本组数据分支。' : '后续挂载该块的项目组也可读取正式内容。'}
      {plan.external && ' 本次仅在本机提交，另行推送后外部 Git 读者也可见。'}</div>
    {diff && <details open className="mem-details"><summary>正式版本差异</summary><Patch diff={diff} /></details>}
    {plan.files.map(file => <details key={file.path} open className="mem-details">
      <summary>{file.after == null ? '删除' : file.before == null ? '新增' : '更新'} · <code>{file.path}</code></summary>
      <SensitiveNote detected={file.sensitive} />
      {file.after == null ? <span>归档后移除此路径。</span> : <>
        <pre className="mem-text">{file.after}</pre>
      </>}
    </details>)}
    <dl className="mem-fields">
      <dt>提交说明</dt><dd>{plan.message}</dd>
      <dt>作者</dt><dd>{plan.author}</dd>
      <dt>提交者</dt><dd>{plan.committer}</dd>
    </dl>
  </section>
}
