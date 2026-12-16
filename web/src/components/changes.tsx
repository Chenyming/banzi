import { ArrowDown, ArrowUp, FileDiff, GitBranch, GitMerge, MessageSquare, RefreshCw } from 'lucide-react'
import { useEffect, useMemo, useState } from 'react'
import { toast } from 'sonner'
import { assignmentDiffSelection, diffGroups, parseDiff } from '../protocol/diff'
import type { DiffFile, DiffLine } from '../protocol/diff'
import type { Assignment, TaskTree } from '../protocol/types'
import { readRemote, reloadResource, rpc, useData } from '../store'
import { InlineCode } from './content'
import { Blank, Button, explain, IconButton, Modal, Problem, Status, terminalAssignment } from './ui'

function DiffLineView({ line, path, compact, pick }: { line?: DiffLine; path: string; compact?: 'old' | 'new'; pick?: (line: DiffLine) => void }) {
  if (!line) return <div className="diff-line gap-line" aria-hidden />
  const label = `${line.kind === 'remove' ? '旧行' : '新行'} ${line.after ?? line.before}`
  const canComment = (line.kind === 'add' || line.kind === 'remove') && pick
  return <div className={`diff-line ${line.kind}`}>
    {compact !== 'new' && <span className="line-number">{line.before ?? ''}</span>}
    {compact !== 'old' && <span className="line-number">{line.after ?? ''}</span>}
    <span className="diff-marker" aria-hidden>{line.kind === 'add' ? '+' : line.kind === 'remove' ? '-' : ''}</span>
    {canComment ? <button type="button" className="diff-code" title={`批注${label}`} aria-label={`批注${label} ${line.text}`} onClick={() => pick(line)}>
      <InlineCode text={line.text} path={path} /><MessageSquare className="diff-comment" size={13} />
    </button> : <div className="diff-code"><InlineCode text={line.text} path={path} /></div>}
  </div>
}

export function DiffView({ file, split = false, comment, continues = false, target }: {
  file: DiffFile; target?: string; split?: boolean; continues?: boolean; comment?: (path: string, line: DiffLine, text: string) => Promise<void>
}) {
  const [selection, setSelection] = useState<DiffLine>()
  const [draft, setDraft] = useState('')
  const [busy, setBusy] = useState(false)
  const ready = useData(s => s.connection.phase === 'ready')
  const pick = comment ? (line: DiffLine) => { setSelection(line); setDraft('') } : undefined
  const groups = useMemo(() => diffGroups(file.lines), [file.lines])
  const [wide, setWide] = useState(() => matchMedia('(min-width: 600px)').matches)
  useEffect(() => {
    if (!split) return
    const media = matchMedia('(min-width: 600px)')
    const update = () => setWide(media.matches)
    update()
    media.addEventListener('change', update)
    return () => media.removeEventListener('change', update)
  }, [split])

  async function send() {
    if (!comment || !selection || !draft.trim() || busy) return
    setBusy(true)
    try {
      await comment(file.path, selection, draft.trim())
      setSelection(undefined)
      toast.success('批注已发送给成员')
    } catch (error) { toast.error(explain(error)) } finally { setBusy(false) }
  }

  const draftForm = selection && <form className="diff-compose stack" onSubmit={e => { e.preventDefault(); void send() }}>
    {target && <small>发送对象 · {target}</small>}
    <label>批注 <code>{file.path}:{selection.after ?? selection.before}</code>
      <textarea value={draft} onChange={e => setDraft(e.target.value)} rows={3} required autoFocus /></label>
    {continues && <p className="muted">发送批注会续接该成员的分派。</p>}
    <div className="row actions">
      <Button onClick={() => setSelection(undefined)}>取消</Button>
      <Button type="submit" variant="primary" disabled={!ready || busy || !draft.trim()}>发送给成员</Button>
    </div>
  </form>
  const renderLines = (lines: DiffLine[]) => lines.map(line => <div key={line.key}>
    <DiffLineView line={line} path={file.path} pick={pick} />{selection?.key === line.key && draftForm}
  </div>)

  return <div className="diff-file" aria-label={file.path}>
    <div className="diff-file-head row spread"><code>{file.path}</code><span className="mono row"><span className="text-success">+{file.added}</span><span className="text-danger">−{file.removed}</span></span></div>
    <div className="diff-lines mono">
      {groups.map(group => {
        const key = group[0].key
        if (group[0].kind === 'context' && group.length > 6) {
          return <details className="diff-context" key={key}><summary>展开 {group.length} 行未改动内容</summary>{renderLines(group)}</details>
        }
        if (!split || !wide || group[0].kind === 'meta') return <div key={key}>{renderLines(group)}</div>
        const left = group.filter(line => line.kind !== 'add')
        const right = group.filter(line => line.kind !== 'remove')
        return <div key={key}>{Array.from({ length: Math.max(left.length, right.length) }, (_, index) => {
          const oldLine = left[index]
          const newLine = right[index]
          return <div key={index}>
            <div className="diff-split-row">
              <DiffLineView path={file.path} line={oldLine} compact="old" pick={pick} />
              <DiffLineView path={file.path} line={newLine} compact="new" pick={pick} />
            </div>
            {selection && (selection.key === oldLine?.key || selection.key === newLine?.key) && draftForm}
          </div>
        })}</div>
      })}
    </div>
  </div>
}

interface BranchDiff { raw?: string; error?: string }

interface WorktreeView {
  preview: string
  head: string
  tree: string
  files: { path: string; index: string; worktree: string }[]
  paths: string[]
  diff: string
}

function FileChoices({ view, paths, disabled, change }: {
  view: WorktreeView; paths: string[]; disabled: boolean; change: (paths: string[]) => void
}) {
  const selected = new Set(paths)
  return view.files.map(file => <label className="check-line" key={file.path}>
    <input type="checkbox" checked={selected.has(file.path)} disabled={disabled}
      onChange={e => change(e.target.checked ? [...paths, file.path] : paths.filter(path => path !== file.path))} />
    <code>{file.path}</code><small className="muted">{file.index === '?' ? '未跟踪' : [
      file.index.trim() && `暂存 ${file.index}`, file.worktree.trim() && `工作区 ${file.worktree}`,
    ].filter(Boolean).join(' · ')}</small>
  </label>)
}

function WorktreeCommit({ tree, selected, close, saved }: { tree: TaskTree; selected: Assignment; close: () => void; saved: () => void }) {
  const [view, setView] = useState<WorktreeView>()
  const [preview, setPreview] = useState<WorktreeView>()
  const [paths, setPaths] = useState<string[]>([])
  const [message, setMessage] = useState('')
  const [error, setError] = useState<string>()
  const [busy, setBusy] = useState(false)
  const ready = useData(s => s.connection.phase === 'ready')
  async function read() {
    setView(await rpc<WorktreeView>('tasks/worktree_changes', { assignment: selected.id }))
  }
  useEffect(() => { void read().catch(e => setError(explain(e))) }, [selected.id])
  const busyMember = tree.assignments.some(a => a.member === selected.member &&
    ['running', 'waiting', 'blocked', 'interrupted'].includes(a.state)) ||
    tree.sessions.some(s => s.member === selected.member && s.status === 'active' && s.turn !== 'idle')
  async function run(action: 'preview' | 'commit') {
    setBusy(true)
    setError(undefined)
    try {
      const selection = { assignment: selected.id, paths }
      if (action === 'preview') setPreview(await rpc<WorktreeView>('tasks/worktree_changes', selection))
      if (action === 'commit' && preview) {
        const result = await rpc<{ commit: string }>('tasks/commit_worktree', {
          ...selection, message, preview: preview.preview,
        })
        toast.success(`已提交 ${result.commit.slice(0, 12)}`)
        saved()
      }
    } catch (error) { setError(explain(error)) } finally { setBusy(false) }
  }
  return <Modal sheet title="查看改动并提交" close={() => { if (!busy) close() }}>
    <div className="stack">
      <p>{selected.member} · <code>{selected.branch}</code></p>
      {busyMember && <p role="status">成员工作树仍在使用。</p>}
      <Problem message={error} />
      {view && <FileChoices view={view} paths={paths} disabled={busy} change={next => {
        setPaths(next)
        setPreview(undefined)
      }} />}
      {view && !view.files.length && <Blank>工作树没有可提交的改动。</Blank>}
      <div className="row wrap">
        <Button disabled={!ready || busy || !paths.length} onClick={() => void run('preview')}>预览所选文件</Button>
      </div>
      {preview && <>
        <small>基准 <code>{preview.head.slice(0, 12)}</code> · 源码树 <code>{preview.tree.slice(0, 12)}</code></small>
        {parseDiff(preview.diff).map((file, i) => <DiffView key={i} file={file} />)}
        <label>提交信息<textarea value={message} onChange={e => setMessage(e.target.value)} /></label>
        <Button variant="primary" disabled={!ready || busy || busyMember || !message.trim() || !preview.diff}
          onClick={() => void run('commit')}>确认提交</Button>
      </>}
    </div>
  </Modal>
}

export function Changes({ tree, initialAssignment }: { tree: TaskTree; initialAssignment?: string }) {
  const [current, setCurrent] = useState(initialAssignment)
  const { eligible, selected } = assignmentDiffSelection(tree.assignments, current)
  const [diffs, setDiffs] = useState<Record<string, BranchDiff>>({})
  const [version, setVersion] = useState(0)
  const [split, setSplit] = useState(false)
  const [order, setOrder] = useState<string[]>([])
  const [confirm, setConfirm] = useState(false)
  const [batch, setBatch] = useState(false)
  const [commit, setCommit] = useState(false)
  const [busy, setBusy] = useState(false)
  const [mergeError, setMergeError] = useState<string>()
  const ready = useData(s => s.connection.phase === 'ready')
  const diff = selected && diffs[selected.id]
  const files = useMemo(() => diff?.raw ? parseDiff(diff.raw) : [], [diff?.raw])
  const selectedId = selected?.id
  const selectedState = selected?.state
  const selectedMerged = selected?.merged

  useEffect(() => { if (initialAssignment) setCurrent(initialAssignment) }, [initialAssignment])
  useEffect(() => {
    if (!ready || !selectedId) return
    const control = new AbortController()
    void readRemote<string>('tasks/diff', { assignment: selectedId }, control.signal).then(
      raw => { if (!control.signal.aborted) setDiffs(previous => ({ ...previous, [selectedId]: { raw } })) },
      error => { if (!control.signal.aborted) setDiffs(previous => ({ ...previous, [selectedId]: { ...previous[selectedId], error: explain(error) } })) },
    )
    return () => control.abort()
  }, [selectedId, ready, version, selectedState, selectedMerged])

  const mergeable = (item: Assignment) => !tree.assignments.some(a => a.member === item.member && ['queued','running','waiting','blocked'].includes(a.state)) && !!item.branch && item.mode === 'worktree' && !item.merged && ['running','done','failed','cancelled'].includes(tree.task.state)
  const ordered = order.filter(id => eligible.some(item => item.id === id && mergeable(item)))
  const activeBranch = (id: string) => eligible.find(item => item.id === id)
  const toggle = (id: string) => setOrder(previous => previous.includes(id) ? previous.filter(item => item !== id) : [...previous, id])
  function move(index: number, offset: number) {
    const next = [...ordered]
    ;[next[index], next[index + offset]] = [next[index + offset], next[index]]
    setOrder(next)
  }

  async function merge() {
    if (!ordered.length || busy) return
    setBusy(true)
    setMergeError(undefined)
    try {
      await rpc('tasks/merge', { task: tree.task.id, members: ordered.map(id => activeBranch(id)?.member) })
      const updated = await rpc<TaskTree>('tasks/get', { task: tree.task.id })
      const unfinished = ordered.filter(id => !updated.assignments.some(item => item.id === id && item.merged))
      setOrder(unfinished)
      if (unfinished.length) {
        const stopped = updated.attention.find(item => item.kind === 'task_waiting' && item.payload.assignment === unfinished[0])
        const outcome = stopped?.payload.outcome as { outcome?: string; reason?: string; files?: string[]; exit_code?: number; tail?: string } | undefined
        const reason = outcome?.reason ?? (outcome?.outcome === 'conflict' ? `冲突文件 ${outcome.files?.join('、') ?? ''}`
          : outcome?.outcome === 'check_failed' ? `检查失败（exit ${outcome.exit_code}） ${outcome.tail ?? ''}` : updated.task.wait_reason ?? '未完成')
        const names = (ids: string[]) => ids.map(id => activeBranch(id)?.branch ?? id).join('、') || '无'
        setMergeError(`已合并：${names(ordered.filter(id => !unfinished.includes(id)))}。停在 ${names([unfinished[0]])}，${reason}。尚未执行：${names(unfinished.slice(1))}。`)
      } else toast.success('已按顺序合并')
    } catch (error) {
      setMergeError(explain(error))
    } finally {
      setBusy(false)
      setConfirm(false)
      reloadResource(`task:${tree.task.id}`)
      setVersion(value => value + 1)
    }
  }

  const recipient = selected?.session ? selected : undefined
  const continues = !!recipient && !tree.board.edit_blocked && recipient?.mode === 'worktree' && ['done', 'failed', 'cancelled'].includes(recipient.state)
  const canComment = recipient && (continues || !terminalAssignment(recipient.state)) && tree.task.state === 'running'

  async function sendComment(path: string, line: DiffLine, text: string) {
    if (!recipient) return
    const content = `${path}:${line.after ?? line.before}${line.kind === 'remove' ? '（旧版本）' : ''}\n\n${text}`
    if (continues) {
      await rpc('tasks/assign', { task: tree.task.id, member: recipient.member, continue_of: recipient.id,
        brief: content, done_criteria: '处理并答复批注' })
      reloadResource(`task:${tree.task.id}`)
    } else await rpc('tasks/send_message', { assignment: recipient.id, content })
  }

  if (!eligible.length) return <Blank><FileDiff size={21} />当前还没有成员分支或直接写入的改动。</Blank>
  return <div className="stack">
    <Problem message={mergeError ?? (tree.task.state === 'waiting_for_me' ? tree.task.wait_reason ?? undefined : undefined)} />
    <div className="card change-layout">
      <div className="branch-list stack">
        <strong>成员分支</strong>
        <Button disabled={!ready} onClick={() => setBatch(true)}>提交全部</Button>
        {eligible.map(item => {
          const stats = item.id === selectedId ? files : undefined
          return <div className="branch-entry" key={item.id}>
            {mergeable(item) && <input type="checkbox" aria-label={`选择合并 ${item.branch}`} checked={ordered.includes(item.id)} onChange={() => toggle(item.id)} />}
            <button type="button" aria-current={item.id === selected?.id} onClick={() => setCurrent(item.id)}>
              <span className="row"><GitBranch size={16} /><strong>{item.member}</strong></span>
              <code>{item.branch ?? item.id}</code>
              {item.merged ? <span className="badge success">✓ 已合并</span> : <Status state={item.state} />}
              {stats && <small className="muted mono">{stats.length} 文件 · +{stats.reduce((n, f) => n + f.added, 0)} −{stats.reduce((n, f) => n + f.removed, 0)}</small>}
            </button>
          </div>
        })}
      </div>
      <div className="change-reader stack">
        <div className="row spread wrap">
          <span className="mono muted">{selected?.branch ?? selected?.id}</span>
          <div className="row diff-view-actions">
            {selected?.branch && <Button disabled={!ready} onClick={() => setCommit(true)}>查看改动并提交</Button>}
            <div className="segmented"><Button variant="ghost" aria-pressed={!split} onClick={() => setSplit(false)}>Unified</Button>
              <Button variant="ghost" aria-pressed={split} onClick={() => setSplit(true)}>Split</Button></div>
            <IconButton label="刷新改动" disabled={!ready} onClick={() => setVersion(value => value + 1)}><RefreshCw size={15} /></IconButton>
          </div>
        </div>
        <Problem message={diff?.error} />
        {files.map((file, index) => <DiffView key={`${selectedId}:${file.path}:${index}`} file={file} split={split}
          target={recipient && `${recipient.member} · ${recipient.id}`}
          comment={canComment ? sendComment : undefined} continues={continues} />)}
        {!files.length && !diff?.error && <Blank>{diff?.raw === undefined ? '正在读取改动…' : '此分支没有改动。'}</Blank>}
      </div>
    </div>
    {ordered.length > 0 && <section className="card stack padded">
      <div className="row spread wrap"><h2>合并顺序</h2><Button variant="primary" disabled={!ready || busy} onClick={() => setConfirm(true)}><GitMerge size={16} />发起合并</Button></div>
      <ol className="merge-order">{ordered.map((id, index) => <li key={id}><div className="row spread wrap">
        <code>{activeBranch(id)?.branch}</code><div className="row">
          <IconButton label="上移分支" disabled={index === 0} onClick={() => move(index, -1)}><ArrowUp size={15} /></IconButton>
          <IconButton label="下移分支" disabled={index === ordered.length - 1} onClick={() => move(index, 1)}><ArrowDown size={15} /></IconButton>
        </div>
      </div></li>)}</ol>
    </section>}
    {batch && <BatchCommit task={tree.task.id} close={() => setBatch(false)}
      saved={() => { setVersion(value => value + 1); reloadResource(`task:${tree.task.id}`) }} />}
    {commit && selected && <WorktreeCommit key={selected.id} tree={tree} selected={selected} close={() => setCommit(false)}
      saved={() => { setCommit(false); setVersion(value => value + 1); reloadResource(`task:${tree.task.id}`) }} />}
    {confirm && <Modal title="确认按序合并" description="合并遇到冲突或检查失败时会停在当前分支，已完成的合并会保留。" close={() => { if (!busy) setConfirm(false) }}>
      <p>合并到 {tree.task.team} 受管仓库 · 任务 {tree.task.id}</p>
      <ol className="merge-order">{ordered.map(id => <li key={id}><code>{activeBranch(id)?.branch}</code></li>)}</ol>
      <div className="row actions"><Button disabled={busy} onClick={() => setConfirm(false)}>返回</Button>
        <Button variant="danger" disabled={busy || !ready || !ordered.length} onClick={() => void merge()}>{busy ? '合并中…' : '确认合并'}</Button></div>
    </Modal>}
  </div>
}

interface PreviewRow {
  assignment: string
  member: string
  branch: string
  error?: string
  message?: string
  external?: boolean
  view?: WorktreeView
}
interface CommitResult { assignment: string; error?: string; commit?: string }
type Selection = PreviewRow & { selected: boolean; paths: string[]; preview?: WorktreeView }

export function BatchCommit({ task, team, close, saved }: {
  task?: string; team?: string; close: () => void; saved?: () => void
}) {
  const [rows, setRows] = useState<Selection[]>([])
  const [error, setError] = useState<string>()
  const [results, setResults] = useState<CommitResult[]>()
  const [busy, setBusy] = useState(true)
  const ready = useData(s => s.connection.phase === 'ready')
  useEffect(() => {
    let current = true
    async function load(): Promise<PreviewRow[]> {
      if (!team) return rpc('tasks/commit_preview_all', { task })
      const view = await rpc<WorktreeView & { branch: string; message: string }>('teams/meta_changes', { team })
      return view.paths.length ? [{ assignment: 'meta', member: team, branch: view.branch, view, message: view.message }] : []
    }
    load().then(data => {
      if (current) setRows(data.map(row => ({ ...row, selected: !!row.view, paths: row.view?.paths ?? [], preview: row.view })))
    }).catch(e => { if (current) setError(explain(e)) }).finally(() => { if (current) setBusy(false) })
    return () => { current = false }
  }, [team, task])
  function patch(row: Selection, changes: Partial<Selection>) {
    setRows(old => old.map(item => item.assignment === row.assignment ? { ...item, ...changes } : item))
  }
  async function choose(row: Selection, paths: string[]) {
    patch(row, { paths, preview: undefined })
    if (!paths.length) return
    setBusy(true)
    setError(undefined)
    try {
      const preview = team
        ? await rpc<WorktreeView>('teams/meta_changes', { team, paths })
        : await rpc<WorktreeView>('tasks/worktree_changes', { assignment: row.assignment, paths })
      patch(row, { preview })
    } catch (e) { setError(explain(e)) } finally { setBusy(false) }
  }
  const selected = rows.filter(row => row.selected)
  const valid = selected.length > 0 && selected.every(row => row.preview?.diff && row.message?.trim())
  async function commit() {
    if (!valid || busy || results) return
    setBusy(true)
    setError(undefined)
    try {
      const items = selected.map(row => ({ assignment: row.assignment, paths: row.paths, preview: row.preview?.preview, message: row.message?.trim() }))
      if (team) {
        const { paths, preview, message } = items[0]
        const result = await rpc<{ commit: string }>('teams/commit_meta', { team, paths, preview, message })
        setResults([{ assignment: 'meta', ...result }])
      } else {
        setResults(await rpc<CommitResult[]>('tasks/commit_all', { task, items }))
      }
      saved?.()
    } catch (e) { setError(explain(e)) } finally { setBusy(false) }
  }
  return <Modal wide title={team ? '提交项目资料' : '提交全部'} close={() => { if (!busy) close() }}
    description={team ? '仅提交资料分支的所选文件。记忆使用独立审核流程。' : '每个选中的成员分支各产生一次本地提交。提交不会合并或推送。'}>
    <div className="stack form">
      <Problem message={error} />
      {!rows.length && !error && <Blank>{busy ? '正在读取改动…' : '没有可提交的改动'}</Blank>}
      {rows.map(row => {
        const result = results?.find(r => r.assignment === row.assignment)
        const files = parseDiff(row.preview?.diff ?? '')
        return <section key={row.assignment} className="card stack padded">
          <div className="row wrap">
            {!team && row.view && !results && <input type="checkbox" aria-label={`提交 ${row.member}`} disabled={busy}
              checked={row.selected} onChange={e => patch(row, { selected: e.target.checked })} />}
            <strong>{row.member}</strong><code>{row.branch}</code>
            {row.preview && <small>{row.paths.length} 文件 · +{files.reduce((n, f) => n + f.added, 0)} −{files.reduce((n, f) => n + f.removed, 0)}</small>}
            {result?.commit && <code>已提交 {result.commit.slice(0, 12)}</code>}
          </div>
          <Problem message={row.error ?? result?.error} />
          {row.external && <p className="warning">分支含看板外提交，请核对历史和提交说明。</p>}
          {row.view && row.selected && !results && <>
            <label>提交说明<textarea rows={3} value={row.message ?? ''} disabled={busy} onChange={e => patch(row, { message: e.target.value })} /></label>
            <details open={rows.length === 1}>
              <summary>选择文件（{row.paths.length} / {row.view.files.length}）</summary>
              <div className="stack">
                <FileChoices view={row.view} paths={row.paths} disabled={busy} change={paths => void choose(row, paths)} />
              </div>
            </details>
            {!!files.length && <details><summary>查看所选改动</summary>
              {files.map((file, i) => <DiffView key={i} file={file} />)}
            </details>}
          </>}
        </section>
      })}
      <div className="row wrap">
        <Button disabled={busy} onClick={close}>{results ? '完成' : '关闭'}</Button>
        {!results && !!rows.length && <Button variant="primary" disabled={!valid || busy || !ready} onClick={() => void commit()}>
          {team ? '确认提交资料' : `确认提交 ${selected.length} 个分支`}
        </Button>}
      </div>
    </div>
  </Modal>
}
