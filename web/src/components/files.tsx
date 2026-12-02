import { ArrowLeft, ChevronRight, Copy, Eye, File, FileCode2, Folder, FolderOpen, Link2, RefreshCw } from 'lucide-react'
import { useEffect, useRef, useState } from 'react'
import { toast } from 'sonner'
import { RpcError } from '../protocol/connection'
import type { Directory, FilePage, Root, Task } from '../protocol/types'
import { readRemote, reloadResource, rpc, useData } from '../store'
import { basename, RichText, SourceCode } from './content'
import { Blank, Button, bytes, copy, explain, IconButton, Picker, Problem } from './ui'

interface Selection { path: string; size?: number }
type WorkspaceRoot = Root & { branch?: string }
const binaryExtension = /\.(?:avif|bmp|gif|ico|jpe?g|png|svg|webp|pdf|mp[34]|mov|wasm|zip|gz|zst|exe|woff2?|sqlite)$/i

function useDirectory(path: string, revision: number) {
  const phase = useData(s => s.connection.phase)
  const [state, update] = useState<{ data?: Directory; error?: string; key?: string }>({})
  useEffect(() => {
    if (!path || phase !== 'ready') return
    const control = new AbortController()
    const key = `${path}:${revision}`
    void readRemote<Directory>('workspace/browse', { path }, control.signal).then(
      data => { if (!control.signal.aborted) update({ key, data }) },
      error => { if (!control.signal.aborted) update(prev => ({ key, data: prev.key === key ? prev.data : undefined, error: explain(error) })) },
    )
    return () => control.abort()
  }, [path, revision, phase])
  return state
}

function DirectoryTree({ path, revision, hidden, current, select, nested = false, navigate, exclude }: {
  path: string; revision: number; hidden: boolean; current?: string; select: (entry: Selection) => void
  nested?: boolean; navigate: (path: string) => void; exclude?: string
}) {
  const { data, error } = useDirectory(path, revision)
  const [open, setOpen] = useState<Record<string, boolean>>({})
  const [links, setLinks] = useState<Record<string, boolean>>({})
  const [pendingLink, setPendingLink] = useState<string>()
  const ready = useData(s => s.connection.phase === 'ready')
  const knownEntries = data?.entries ?? []
  const entries = knownEntries.filter(entry => entry.path !== exclude && (hidden || !entry.name.startsWith('.')))
    .sort((a, b) => Number(b.directory) - Number(a.directory) || a.name.localeCompare(b.name, 'zh-CN'))

  async function openLink(entry: Directory['entries'][number]) {
    if (pendingLink) return
    setPendingLink(entry.path)
    try {
      const directory = await readRemote<Directory>('workspace/browse', { path: entry.path })
      setLinks(previous => ({ ...previous, [entry.path]: true }))
      // 使用服务端返回的规范路径，阻止递归进入祖先目录。
      navigate(directory.path)
    } catch {
      select(entry)
    } finally {
      setPendingLink(undefined)
    }
  }

  return <div className={`directory-tree ${nested ? 'nested' : ''}`}>
    <Problem message={error} />
    {!data && !error && <div className="muted small">正在读取目录…</div>}
    {data && entries.length === 0 && <div className="muted small">没有可显示的条目。</div>}
    {entries.map(entry => {
      const expanded = open[entry.path]
      const directory = entry.directory || links[entry.path]
      return <div key={entry.path}>
        <div className="directory-row"><button type="button" className="file-entry" disabled={entry.symlink && !ready}
          aria-expanded={entry.directory ? !!expanded : undefined}
          aria-current={current === entry.path ? 'true' : undefined}
          onClick={() => entry.directory ? setOpen(prev => ({ ...prev, [entry.path]: !expanded }))
            : entry.symlink ? void openLink(entry) : select(entry)}>
          {directory ? <ChevronRight className={expanded ? 'turned' : ''} size={13} /> : <span className="tree-indent" />}
          {directory ? expanded ? <FolderOpen size={16} /> : <Folder size={16} /> : <File size={16} />}
          <span className="ellipsis mono" title={entry.name}>{entry.name}</span>
          {entry.symlink && <Link2 size={14} aria-label="符号链接" />}
          {entry.size !== undefined && <small className="file-size muted">{bytes(entry.size)}</small>}
        </button>
        {entry.directory && expanded && <IconButton label={`进入目录 ${entry.name}`} onClick={() => navigate(entry.path)}><ChevronRight size={15} /></IconButton>}
        </div>
        {entry.directory && expanded && <DirectoryTree path={entry.path} revision={revision} hidden={hidden} current={current} select={select} navigate={navigate} nested />}
      </div>
    })}
    {data?.truncated && <p className="notice warning small">目录条目过多，本次最多显示 2000 项。</p>}
  </div>
}

export function FileReader({ file, task, revision = 0, openFile }: {
  file: Selection; task?: Task; revision?: number; openFile?: (path: string) => void
}) {
  const [page, setPage] = useState<FilePage>()
  const [content, setContent] = useState('')
  const [error, setError] = useState<string>()
  const [binary, setBinary] = useState(binaryExtension.test(file.path))
  const [wrap, setWrap] = useState(false)
  const markdown = /\.(md|markdown)$/i.test(file.path)
  const [preview, setPreview] = useState(markdown)
  const [draft, setDraft] = useState<string>()
  const [busy, setBusy] = useState(false)
  const [refresh, setRefresh] = useState(0)
  const [directory, setDirectory] = useState(false)
  const loaded = useRef<string | undefined>(undefined)
  const ready = useData(s => s.connection.phase === 'ready')
  const editable = task?.plan_path === file.path && ['planning', 'running'].includes(task.state)
  const base = file.path.slice(0, file.path.lastIndexOf('/')) || '/'

  useEffect(() => {
    const key = JSON.stringify([file.path, revision, refresh])
    if (!ready || binaryExtension.test(file.path) || loaded.current === key) return
    const control = new AbortController()
    void readRemote<FilePage>('files/read', { path: file.path }, control.signal).then(result => {
      if (control.signal.aborted) return
      loaded.current = key
      setDirectory(false)
      setPage(result)
      setContent(result.content)
      setBinary(false)
      setError(undefined)
    }, reason => {
      if (control.signal.aborted) return
      if (reason instanceof RpcError && reason.code === -32602 && reason.message.includes('需要普通文件') && openFile) {
        setDirectory(true)
        setError(undefined)
        loaded.current = key
      } else if (reason instanceof RpcError && reason.code === -32602 && reason.message.includes('UTF-8')) {
        setBinary(true)
        setError(undefined)
        loaded.current = key
      } else setError(explain(reason))
    })
    return () => control.abort()
  }, [file.path, revision, refresh, ready, openFile])

  async function loadMore() {
    if (!page?.truncated || busy) return
    setBusy(true)
    try {
      const result = await readRemote<FilePage>('files/read', { path: file.path, offset: page.next_offset })
      if (result.size !== page.size) throw new Error('文件大小已变化，请刷新后重新读取')
      setPage(result)
      setContent(previous => previous + result.content)
      setError(undefined)
    } catch (reason) {
      setError(explain(reason))
    } finally {
      setBusy(false)
    }
  }

  async function save() {
    if (!task || draft === undefined || !editable || busy) return
    setBusy(true)
    try {
      await rpc('tasks/shared_write', { task: task.id, content: draft })
      setDraft(undefined)
      setRefresh(current => current + 1)
      reloadResource(`task:${task.id}`)
      toast.success('PLAN.md 已保存')
    } catch (error) {
      toast.error(explain(error))
    } finally {
      setBusy(false)
    }
  }

  if (directory && openFile) return <WorkspaceFiles roots={[{ name: basename(file.path), path: file.path }]} openFile={openFile} />

  return <div className="reader">
    <div className="reader-head row spread wrap">
      <span className="row min-zero"><FileCode2 size={17} /><strong className="mono ellipsis" title={file.path}>{basename(file.path)}</strong></span>
      <div className="row wrap">
        {page && draft === undefined && markdown && <Button aria-pressed={preview} onClick={() => setPreview(!preview)}>{preview ? '源码' : '预览'}</Button>}
        {page && draft === undefined && (!markdown || !preview) && <Button aria-pressed={wrap} onClick={() => setWrap(!wrap)}>软换行</Button>}
        {editable && draft === undefined && !page?.truncated && !binary && page &&
          <Button onClick={() => setDraft(content)} disabled={!ready}>编辑 PLAN.md</Button>}
        <IconButton label="复制完整路径" onClick={() => copy(file.path)}><Copy size={15} /></IconButton>
        {!binary && <IconButton label="刷新文件" disabled={!ready || busy || draft !== undefined} onClick={() => setRefresh(current => current + 1)}><RefreshCw size={15} /></IconButton>}
      </div>
    </div>
    <div className="reader-body">
      <Problem message={draft === undefined ? error : undefined} />
      {draft !== undefined ? <div className="stack">
        <textarea className="mono plan-editor" value={draft} aria-label="编辑 PLAN.md" onChange={e => setDraft(e.target.value)} />
        {!editable && <Problem message="任务状态已变化，当前只允许审阅计划。" />}
        <div className="row actions">
          <Button onClick={() => setDraft(undefined)}>取消编辑</Button>
          <Button variant="primary" disabled={!editable || busy || !ready} onClick={() => void save()}>保存计划</Button>
        </div>
      </div> : binary ? <Blank><File size={24} /><strong>非文本文件暂不支持在线预览</strong>
        <code>{file.path}</code>{file.size !== undefined && <span>{bytes(file.size)}</span>}
        <Button onClick={() => copy(file.path)}>复制完整路径</Button>
      </Blank> : page ? <>
        {preview ? <RichText text={content} cwd={base} open={openFile} /> : <SourceCode text={content} path={file.path} wrap={wrap} />}
        <div className="reader-foot row spread wrap">
          <span className="muted small">{page.truncated ? `已显示 ${bytes(page.next_offset)} / 共 ${bytes(page.size)}` : bytes(page.size)}</span>
          <div className="row wrap">
            <Button onClick={() => copy(content)}>复制{page.truncated ? '已加载内容' : '内容'}</Button>
            {page.truncated && <Button variant="primary" disabled={!ready || busy} onClick={() => void loadMore()}>加载下一段</Button>}
          </div>
        </div>
      </> : !error && <Blank>{ready ? '正在读取文件…' : '连接恢复后读取文件。'}</Blank>}
    </div>
  </div>
}

export function WorkspaceFiles({ roots, task, openFile }: { roots: WorkspaceRoot[]; task?: Task; openFile: (path: string) => void }) {
  const [rootPath, setRootPath] = useState(roots[0]?.path ?? '')
  const root = roots.find(item => item.path === rootPath) ?? roots[0]
  const [folder, setFolder] = useState<string>()
  const [file, setFile] = useState<Selection>()
  const [reading, setReading] = useState(false)
  const [hidden, setHidden] = useState(false)
  const [revision, setRevision] = useState(0)
  const ready = useData(s => s.connection.phase === 'ready')
  if (!root) return <Blank>这个 Team 尚未登记工作区路径。</Blank>
  const path = folder ?? root.path
  const fromRoot = path.startsWith(root.path + '/') ? path.slice(root.path.length).split('/').filter(Boolean) : []
  const select = (item: Selection) => { setFile(item); setReading(true) }

  return <div className={`card workspace ${reading ? 'reading' : ''}`}>
    <div className="workspace-toolbar row wrap">
      <Picker label="切换根目录" value={root.path} options={roots.map(item => ({
        value: item.path, label: item.branch ? `${item.name} · ${item.branch}（只读）` : item.name,
      }))} change={value => { setRootPath(value); setFolder(undefined); setFile(undefined); setReading(false) }} />
      <div className="breadcrumbs row" aria-label="目录面包屑">
        <button onClick={() => setFolder(undefined)} type="button">{basename(root.path)}</button>
        {fromRoot.map((part, index) => <span className="row" key={index}><ChevronRight size={13} />
          <button type="button" onClick={() => setFolder(`${root.path}/${fromRoot.slice(0, index + 1).join('/')}`)}>{part}</button>
        </span>)}
        {path !== root.path && !fromRoot.length && <span className="mono ellipsis">{path}</span>}
      </div>
      <div className="row right">
        <IconButton label={hidden ? '隐藏隐藏文件' : '显示隐藏文件'} aria-pressed={hidden} onClick={() => setHidden(!hidden)}><Eye size={16} /></IconButton>
        <IconButton label="复制目录路径" onClick={() => copy(path)}><Copy size={15} /></IconButton>
        <IconButton label="刷新目录" disabled={!ready} onClick={() => setRevision(current => current + 1)}><RefreshCw size={15} /></IconButton>
      </div>
    </div>
    <div className="workspace-grid">
      <div className="file-tree-panel">
        {task && path === task.task_dir && <Button className="plan-link" onClick={() => select({ path: task.plan_path })}><FileCode2 size={15} /> PLAN.md</Button>}
        <DirectoryTree key={path} path={path} revision={revision} hidden={hidden} current={file?.path} select={select} navigate={setFolder} exclude={path === task?.task_dir ? task.plan_path : undefined} />
      </div>
      <div className="file-reader-panel">
        <Button className="back-to-files" variant="ghost" onClick={() => setReading(false)}><ArrowLeft size={16} />返回目录</Button>
        {file ? <FileReader key={file.path} file={file} task={task} revision={revision} openFile={openFile} /> : <Blank>选择文件以查看内容。</Blank>}
      </div>
    </div>
  </div>
}
