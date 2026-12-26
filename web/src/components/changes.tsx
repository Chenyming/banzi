import { FileDiff, GitBranch, GitCommitHorizontal, MessageSquare, RefreshCw, Upload } from 'lucide-react'
import { useEffect, useMemo, useRef, useState } from 'react'
import { toast } from 'sonner'
import { diffGroups, parseDiff } from '../protocol/diff'
import type { DiffFile, DiffLine } from '../protocol/diff'
import type { ArchiveStatus, TaskTree } from '../protocol/types'
import { readRemote, reloadResource, rpc, useData } from '../store'
import { InlineCode } from './content'
import { Blank, Button, explain, IconButton, Modal, Picker, Problem, terminalAssignment } from './ui'

function DiffLineView({ line, path, compact, pick }: { line?: DiffLine; path: string; compact?: 'old' | 'new'; pick?: (line: DiffLine) => void }) {
  if (!line) return <div className="diff-line gap-line" aria-hidden />
  const label = `${line.kind === 'remove' ? '旧行' : '新行'} ${line.after ?? line.before}`
  const canComment = (line.kind === 'add' || line.kind === 'remove') && pick
  return <div className={`diff-line ${line.kind}`}>
    {compact !== 'new' && <span className="line-number">{line.before ?? ''}</span>}
    {compact !== 'old' && <span className="line-number">{line.after ?? ''}</span>}
    <span className="diff-marker" aria-hidden>{line.kind === 'add' ? '+' : line.kind === 'remove' ? '-' : ''}</span>
    {canComment && <button type="button" className="comment-trigger" title={`批注${label}`} aria-label={`批注${label} ${line.text}`} onClick={() => pick(line)}>
      <MessageSquare size={14} />
    </button>}
    <div className="diff-code"><InlineCode text={line.text} path={path} /></div>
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

interface WorktreeView {
  archive?: ArchiveStatus
  branch: string
  message?: string
  blocked?: string
  truncated: boolean
  ignored: string[]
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

interface TaskView extends WorktreeView {
  cycle: number
  history: { commit: string; time: string; message: string }[]
  public_changes?: { path: string; index: string; worktree: string }[]
  public_error?: string
  publications: Outcome[]
}

interface Outcome {
  source: string
  target: string
  sha256: string
  size: number
  overwrite: boolean
  previous_sha256?: string
  cycle: number
  preview: string
  content?: string
  truncated?: boolean
}

function PreviewNotices({ view }: { view: WorktreeView }) {
  return <>
    <Problem message={view.blocked} />
    {view.archive?.error ? <Problem message={`档案待核对 · ${view.archive.error}`} />
      : view.archive?.pending && <p className="notice warning">仍有记录等待写入档案，本次预览仅包含已写入的内容。</p>}
    {view.archive?.warning && <p className="notice warning">{view.archive.warning}</p>}
    {view.truncated && <p className="notice warning">差异过长，预览已截断。请分批选择文件或在本地核对完整内容。</p>}
  </>
}

// 任务、项目资料和项目工具各自仅有一个提交目标。重新勾选或刷新后，旧的确认指纹立即失效。
export function CommitDialog({ scope, close, saved }: {
  scope: { team: string; tools?: boolean } | { task: string; expected_cycle: number }; close: () => void; saved?: () => void
}) {
  const project = 'team' in scope
  const tools = project && scope.tools
  const key = project ? scope.team : scope.task
  const [view, setView] = useState<WorktreeView>()
  const [preview, setPreview] = useState<WorktreeView>()
  const [paths, setPaths] = useState<string[]>([])
  const [message, setMessage] = useState('')
  const [error, setError] = useState<string>()
  const [commit, setCommit] = useState<string>()
  const [busy, setBusy] = useState(true)
  const ready = useData(s => s.connection.phase === 'ready')
  function load(paths?: string[]) {
    return project ? rpc<WorktreeView>(tools ? 'teams/tool_changes' : 'teams/meta_changes', { team: key, paths })
      : rpc<WorktreeView>('tasks/worktree_changes', { task: key, paths })
  }
  useEffect(() => {
    let active = true
    load().then(data => {
      if (!active) return
      setView(data)
      if (project) {
        setPaths(data.paths)
        setPreview(data)
        setMessage(data.message ?? '')
      }
    }).catch(e => { if (active) setError(explain(e)) }).finally(() => { if (active) setBusy(false) })
    return () => { active = false }
  }, [key, project, tools])

  async function run(action: 'preview' | 'commit') {
    if (!paths.length || busy) return
    setBusy(true)
    setError(undefined)
    try {
      if (action === 'preview') {
        setPreview(undefined)
        setPreview(await load(paths))
      } else if (preview?.preview) {
        const result = await rpc<{ commit: string }>(tools ? 'teams/commit_tools' : project ? 'teams/commit_meta' : 'tasks/commit_worktree',
          { ...(project ? { team:key } : scope), paths, preview: preview.preview, message: message.trim() })
        setCommit(result.commit)
        saved?.()
      }
    } catch (e) {
      setError(explain(e))
      setPreview(undefined)
    } finally { setBusy(false) }
  }

  return <Modal wide title={tools ? '提交项目工具' : project ? '提交项目资料' : '查看改动并提交'} close={() => { if (!busy) close() }}
    description={tools ? '只提交主工作树 tools/ 下选中的文件。保留其他暂存内容，不推送远端。' : project ? '仅提交资料分支的所选文件。记忆使用独立审核流程。' : '所选文件会一起提交到本地任务分支。不会发布成果、推送或修改外部代码仓库。'}>
    <div className="stack form commit-form">
      <Problem message={error} />
      {view && <div className="row wrap"><code>{view.branch}</code>
        <small>{view.head ? '基准 ' + view.head.slice(0, 12) : '首次提交 · 无父提交'}</small></div>}
      {commit ? <p role="status">已提交 <code>{commit.slice(0, 12)}</code></p>
        : !view || !view.files.length ? !error && <Blank>{busy ? '正在读取改动…' : '没有可提交的改动'}</Blank> : <>
          <div className="row spread wrap"><strong>选择文件（{paths.length} / {view.files.length}）</strong>
            <Button disabled={busy} onClick={() => {
              setPaths(paths.length === view.paths.length ? [] : view.paths)
              setPreview(undefined)
            }}>{paths.length === view.paths.length ? '清空选择' : '全选'}</Button>
          </div>
          <div className="stack file-choices"><FileChoices view={view} paths={paths} disabled={busy} change={next => {
            setPaths(next)
            setPreview(undefined)
          }} /></div>
          <Button disabled={!ready || busy || !paths.length} onClick={() => void run('preview')}>预览所选文件</Button>
          {preview && <>
            <PreviewNotices view={preview} />
            {preview.preview && <>
              <small>预览对象 <code>{preview.tree.slice(0, 12)}</code> · {preview.paths.length} 个文件</small>
              {parseDiff(preview.diff).map((file, i) => <DiffView key={i} file={file} />)}
              <label>提交说明<textarea rows={3} value={message} disabled={busy} onChange={e => setMessage(e.target.value)} /></label>
            </>}
          </>}
        </>}
      <div className="row actions wrap"><Button disabled={busy} onClick={close}>{commit ? '完成' : '关闭'}</Button>
        {!commit && <Button variant="primary" disabled={!!preview?.archive?.error || !preview?.preview || !preview.diff || !message.trim() || busy || !ready}
          onClick={() => void run('commit')}>{tools ? '确认提交工具' : project ? '确认提交资料' : '确认提交'}</Button>}
      </div>
    </div>
  </Modal>
}

function PublishDialog({ tree, close, saved }: { tree: TaskTree; close: () => void; saved: () => void }) {
  const { task } = tree
  const [cycle] = useState(task.cycle)
  const [source, setSource] = useState('shared/')
  const [target, setTarget] = useState('')
  const [preview, setPreview] = useState<Outcome>()
  const [error, setError] = useState<string>()
  const [busy, setBusy] = useState(false)
  const inFlight = useRef(false)
  const ready = useData(s => s.connection.phase === 'ready')
  const deliveries = [...new Set(tree.assignments.flatMap(a => a.report?.artifacts ?? []))]
  async function publish() {
    // 同一轮事件中按钮还未重新渲染，先同步锁定本次请求。
    if (inFlight.current) return
    inFlight.current = true
    setBusy(true)
    setError(undefined)
    const params = { task: task.id, expected_cycle: cycle, source, target }
    try {
      if (!preview) {
        const result = await rpc<Outcome>('tasks/publish_preview', params)
        setTarget(result.target)
        setPreview(result)
      } else {
        await rpc('tasks/publish', { ...params, preview: preview.preview })
        toast.success('已发布到 main/public/' + preview.target)
        saved()
        close()
      }
    } catch (e) {
      setPreview(undefined)
      setError(explain(e))
    } finally {
      inFlight.current = false
      setBusy(false)
    }
  }
  return <Modal wide title="发布成果" description="复制共享区文件的当前内容到项目公共区。所有有权访问公共区的成员都可读取，不会提交 Git。"
    close={() => { if (!busy) close() }}>
    <div className="stack form">
      <label>任务内源路径<input value={source} placeholder="shared/report.md" list="delivered-files" disabled={busy}
        onChange={e => { setSource(e.target.value); setPreview(undefined) }} /></label>
      <datalist id="delivered-files">{deliveries.map(path => <option key={path} value={path} />)}</datalist>
      <label>公共区目标路径（相对 main/public/）<input value={target} placeholder="reports/report.md" disabled={busy}
        onChange={e => { setTarget(e.target.value); setPreview(undefined) }} /></label>
      {preview && <>
        <strong>{preview.source} → main/public/{preview.target}</strong>
        <small>大小 {preview.size} 字节 · SHA-256 <code>{preview.sha256}</code></small>
        {preview.overwrite && <p className="notice warning">将覆盖现有文件，原 SHA-256 为 <code>{preview.previous_sha256}</code></p>}
        {preview.content !== undefined ? <pre className="payload">{preview.content}</pre> : <p>二进制文件，请在本地核对内容。</p>}
        {preview.truncated && <small>仅显示文件开头。</small>}
      </>}
      <Problem message={error} />
      <div className="row actions">
        <Button disabled={busy} onClick={close}>返回</Button>
        <Button variant={preview?.overwrite ? 'danger' : 'primary'} disabled={busy || !ready || !target || !source.startsWith('shared/') || source === 'shared/'}
          onClick={() => void publish()}>{!preview ? '预览发布' : preview.overwrite ? '确认覆盖并发布' : '确认发布'}</Button>
      </div>
    </div>
  </Modal>
}

export function Changes({ tree, saved }: { tree: TaskTree; saved: () => void }) {
  const { task } = tree
  const [view, setView] = useState<TaskView>()
  const [version, setVersion] = useState(0)
  const [split, setSplit] = useState(false)
  const [commit, setCommit] = useState(false)
  const [publish, setPublish] = useState(false)
  const [recipient, setRecipient] = useState('')
  const [error, setError] = useState<string>()
  const ready = useData(s => s.connection.phase === 'ready')
  const files = useMemo(() => parseDiff(view?.diff ?? ''), [view?.diff])
  const refresh = () => setVersion(value => value + 1)
  function changed() { reloadResource(`task:${task.id}`); refresh(); saved() }
  useEffect(() => {
    if (!ready || task.workspace_mode !== 'independent') return
    const control = new AbortController()
    const timer = setTimeout(() => {
      void readRemote<TaskView>('tasks/worktree_changes', { task: task.id }, control.signal).then(data => {
        if (!control.signal.aborted) { setView(data); setError(undefined) }
      }, e => { if (!control.signal.aborted) { setError(explain(e)); setView(undefined) } })
    }, 150)
    return () => { clearTimeout(timer); control.abort() }
  }, [task.id, task.state, task.cycle, task.archive.pending, task.archive.error, task.updated_at, tree.cursor, ready, version])

  const byMember = new Map(tree.assignments.filter(a => a.cycle === task.cycle && a.session).map(a => [a.member, a]))
  const selected = byMember.get(recipient)
  const continues = !!selected && terminalAssignment(selected.state)
  const canComment = selected && task.state === 'running' && !(continues && tree.board.edit_blocked)
  async function sendComment(path: string, line: DiffLine, text: string) {
    if (!selected) return
    const content = `${path}:${line.after ?? line.before}${line.kind === 'remove' ? '（旧版本）' : ''}\n\n${text}`
    if (continues) {
      await rpc('tasks/assign', { task: task.id, expected_cycle: task.cycle, member: selected.member,
        continue_of: selected.id, brief: content, done_criteria: '处理并答复批注' })
      reloadResource(`task:${task.id}`)
    } else await rpc('tasks/send_message', { assignment: selected.id, content })
  }
  if (task.workspace_mode !== 'independent') return <Blank>旧版任务保留历史记录。请先核对原工作区。</Blank>
  if (!view) return error ? <Problem message={error} retry={refresh} /> : <Blank>正在读取任务改动…</Blank>
  return <div className="stack">
    <section className="branch-summary card padded stack">
      <div className="row spread wrap">
        <h2 className="section-title"><GitBranch size={17} aria-hidden /><code>{view.branch}</code></h2>
        <div className="row wrap">
          <Button variant={view.files.length ? 'primary' : 'outline'} disabled={!ready || !!task.archive.error || !view.files.length} onClick={() => setCommit(true)}>
            <GitCommitHorizontal size={16} aria-hidden />查看改动并提交
          </Button>
          <Button disabled={!ready || !!task.archive.error || !!view.public_error} onClick={() => setPublish(true)}><Upload size={15} aria-hidden />发布成果</Button>
          <IconButton label="刷新改动" disabled={!ready} onClick={refresh}><RefreshCw size={15} /></IconButton>
        </div>
      </div>
      <div className="row wrap">
        <span className={`badge ${view.files.length ? 'warning' : 'muted'}`}>{view.files.length ? '未提交 ' + view.files.length + ' 项' : view.ignored.length ? '仅有被忽略的文件' : '工作区干净'}</span>
        <span className="badge muted">{view.head ? '最近提交 ' + view.head.slice(0, 12) : '尚无提交'}</span>
        <span className="badge muted">{view.publications.length ? '已有发布记录' : '尚未发布'}</span>
      </div>
      <details><summary>本地任务分支 · 最近提交</summary>
        {!view.history.length ? <p>首次提交将独立开始历史。</p> : view.history.map(row => <div key={row.commit} className="row wrap">
          <code>{row.commit.slice(0, 12)}</code><span>{row.message}</span><small>{new Date(row.time).toLocaleString()}</small>
        </div>)}
      </details>
      <details><summary>公共区 · {view.public_changes?.length ?? 0} 项未提交改动</summary>
        <Problem message={view.public_error} />
        {view.public_changes?.map(file => <div key={file.path}><code>{file.index}{file.worktree} {file.path}</code></div>)}
        {view.publications.map((item, i) => <p key={i}>第 {item.cycle} 次工作 · 发布 {item.source} → main/public/{item.target} <code>{item.sha256.slice(0, 12)}</code></p>)}
        <p className="muted">公共区与外部仓库的改动需单独提交。</p>
      </details>
      {!!view.ignored.length && <details><summary>Git 已忽略 {view.ignored.length} 项，仍保存在本机</summary>{view.ignored.map(path => <p key={path}><code>{path}</code></p>)}</details>}
    </section>
    <div className="row spread wrap">
      <h2 className="section-title wrap"><FileDiff size={17} aria-hidden />任务改动 · {files.length} 文件
        <span className="mono text-success">+{files.reduce((n, f) => n + f.added, 0)}</span>
        <span className="mono text-danger">−{files.reduce((n, f) => n + f.removed, 0)}</span>
      </h2>
      {task.state === 'running' && !!byMember.size && <Picker label="批注接收人" value={selected?.member ?? ''} change={setRecipient}
        options={[{ value: '', label: '选择批注接收人' }, ...[...byMember.keys()].map(name => ({value: name, label: name}))]} />}
      <div className="segmented diff-toggle"><Button variant="ghost" aria-pressed={!split} onClick={() => setSplit(false)}>统一视图</Button>
        <Button variant="ghost" aria-pressed={split} onClick={() => setSplit(true)}>双栏对比</Button></div>
    </div>
    <PreviewNotices view={view} />
    {files.map((file, i) => <DiffView key={`${file.path}:${i}:${selected?.id ?? ''}`} file={file} split={split}
      target={selected && `${selected.member} · ${selected.id}`} comment={canComment ? sendComment : undefined} continues={continues} />)}
    {!view.files.length && <Blank>{view.ignored.length ? "忽略的文件不会随任务提交，请另行保留。" : "任务分支没有未提交改动。"}</Blank>}
    {commit && <CommitDialog scope={{task: task.id, expected_cycle: view.cycle}} close={() => setCommit(false)} saved={changed} />}
    {publish && <PublishDialog tree={tree} close={() => setPublish(false)} saved={changed} />}
  </div>
}
