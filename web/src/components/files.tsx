import { ArrowLeft, ChevronRight, Copy, Eye, File, FileCode2, FileText, Folder, FolderOpen, KeyRound, Link2, LockKeyhole, RefreshCw, WrapText } from 'lucide-react'
import { useEffect, useId, useRef, useState } from 'react'
import { RpcError } from '../protocol/connection'
import type { Directory, FilePage } from '../protocol/types'
import type { WorkspaceRoot } from '../protocol/workspace'
import { readRemote, useData } from '../store'
import { basename, RichText, SourceCode } from './content'
import { Blank, Button, bytes, copy, explain, IconButton, Picker, Problem } from './ui'

interface Selection { path: string; size?: number }
const accessLabels = { read: '只读', write: '可授权读写' }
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
      error => { if (!control.signal.aborted) update(prev => ({ key, data: undefined, error: explain(error) })) },
    )
    return () => control.abort()
  }, [path, revision, phase])
  return state
}

function revealSelection(node: HTMLButtonElement | null) {
  node?.scrollIntoView({ block: 'nearest' })
}

function DirectoryTree({ path, revision, hidden, current, select, nested = false, navigate }: {
  path: string; revision: number; hidden: boolean; current?: string; select: (entry: Selection) => void
  nested?: boolean; navigate: (path: string) => void
}) {
  const { data, error } = useDirectory(path, revision)
  const [open, setOpen] = useState<Record<string, boolean>>({})
  const [links, setLinks] = useState<Record<string, boolean>>({})
  const [pendingLink, setPendingLink] = useState<string>()
  const ready = useData(s => s.connection.phase === 'ready')
  const knownEntries = data?.entries ?? []
  const entries = knownEntries.filter(entry => hidden || !entry.name.startsWith('.'))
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
      const expanded = open[entry.path] ?? current?.startsWith(entry.path + '/')
      const directory = entry.directory || links[entry.path]
      return <div key={entry.path}>
        <div className="directory-row"><button type="button" className="file-entry" disabled={entry.symlink && !ready}
          aria-expanded={entry.directory ? !!expanded : undefined}
          ref={current === entry.path ? revealSelection : undefined}
          aria-current={current === entry.path ? 'true' : undefined}
          onClick={() => entry.directory ? setOpen(prev => ({ ...prev, [entry.path]: !expanded }))
            : entry.symlink ? void openLink(entry) : select(entry)}>
          {directory ? <ChevronRight className={expanded ? 'turned' : ''} size={13} aria-hidden /> : <span className="tree-indent" />}
          {directory ? expanded ? <FolderOpen size={16} aria-hidden /> : <Folder size={16} aria-hidden /> : <File size={16} aria-hidden />}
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

export function FileReader({ file, revision = 0, openFile }: {
  file: Selection; revision?: number; openFile?: (path: string) => void
}) {
  const [page, setPage] = useState<FilePage>()
  const [content, setContent] = useState('')
  const [error, setError] = useState<string>()
  const [binary, setBinary] = useState(false)
  const [size, setSize] = useState(file.size)
  const [wrap, setWrap] = useState(false)
  const markdown = /\.(md|markdown)$/i.test(file.path)
  const [preview, setPreview] = useState(markdown)
  const [busy, setBusy] = useState(false)
  const [refresh, setRefresh] = useState(0)
  const [directory, setDirectory] = useState(false)
  const loaded = useRef<string | undefined>(undefined)
  const ready = useData(s => s.connection.phase === 'ready')
  const base = file.path.slice(0, file.path.lastIndexOf('/')) || '/'

  useEffect(() => {
    const key = JSON.stringify([file.path, revision, refresh])
    if (!ready || loaded.current === key) return
    const control = new AbortController()
    void readRemote<FilePage>('files/read', { path: file.path, limit: binaryExtension.test(file.path) ? 4 : undefined }, control.signal).then(result => {
      if (control.signal.aborted) return
      loaded.current = key
      setDirectory(false)
      setPage(result)
      setContent(result.content)
      setBinary(binaryExtension.test(file.path))
      setSize(result.size)
      setError(undefined)
    }, reason => {
      if (control.signal.aborted) return
      if (reason instanceof RpcError && reason.code === -32602 && reason.message.includes('需要普通文件') && openFile) {
        setDirectory(true)
        setError(undefined)
        loaded.current = key
      } else if (reason instanceof RpcError && reason.code === -32602 && reason.message.includes('UTF-8')) {
        setPage(undefined)
        setBinary(true)
        if (file.size === undefined || refresh || revision) {
          void readRemote<Directory>('workspace/browse', { path: base }, control.signal).then(data => {
            if (!control.signal.aborted) setSize(data.entries.find(entry => entry.name === basename(file.path))?.size)
          }).catch(() => { /* 父目录可能不在允许范围内，此时仅显示路径。 */ })
        }
        setError(undefined)
        loaded.current = key
      } else {
        setPage(undefined)
        setContent('')
        setBinary(false)
        setDirectory(false)
        setError(explain(reason))
      }
    })
    return () => control.abort()
  }, [file.path, file.size, base, revision, refresh, ready, openFile])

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

  if (directory && openFile) return <WorkspaceFiles roots={[{ name: basename(file.path), path: file.path }]} openFile={openFile} />

  return <div className="reader">
    <div className="reader-head row spread wrap">
      <span className="row min-zero"><FileCode2 size={17} /><strong className="mono ellipsis" title={file.path}>{basename(file.path)}</strong></span>
      <div className="row wrap">
        {page && markdown && <Button onClick={() => setPreview(!preview)}>
          {preview ? <FileCode2 size={15} aria-hidden /> : <FileText size={15} aria-hidden />}{preview ? '源码' : '预览'}
        </Button>}
        {page && !binary && (!markdown || !preview) && <Button aria-pressed={wrap} onClick={() => setWrap(!wrap)}><WrapText size={15} aria-hidden />软换行</Button>}
        {!error && (page || binary) && <IconButton label="复制文件路径" onClick={() => copy(file.path)}><Copy size={15} /></IconButton>}
        <IconButton label="刷新文件" disabled={!ready || busy} onClick={() => setRefresh(current => current + 1)}><RefreshCw size={15} /></IconButton>
      </div>
    </div>
    <div className="reader-body">
      <Problem message={error} />
      {error && !page ? null : binary ? <Blank><File size={24} /><strong>非文本文件暂不支持在线预览</strong>
        <code>{file.path}</code>{size !== undefined && <span>{bytes(size)}</span>}
        <Button onClick={() => copy(file.path)}>复制文件路径</Button>
      </Blank> : page ? <>
        {preview ? <RichText text={content} cwd={base} open={openFile} /> : <SourceCode text={content} path={file.path} wrap={wrap} />}
        <div className="reader-foot row spread wrap">
          <span className="muted small">{page.truncated ? `已显示 ${bytes(page.next_offset)} / 共 ${bytes(page.size)}` : bytes(page.size)}</span>
          <div className="row wrap">
            <Button onClick={() => copy(content)}>{page.truncated ? '复制已加载内容' : '复制文件内容'}</Button>
            {page.truncated && <Button variant="primary" disabled={!ready || busy} onClick={() => void loadMore()}>加载下一段</Button>}
          </div>
        </div>
      </> : !error && <Blank>{ready ? '正在读取文件…' : '连接恢复后读取文件。'}</Blank>}
    </div>
  </div>
}

export function WorkspaceFiles({ roots, openFile, divider, tools, initial, selected }: { selected?: (key: string, relative?: string) => void; initial?: {root: WorkspaceRoot; path?: string}; roots: WorkspaceRoot[]; openFile: (path: string) => void; divider?: React.ReactNode; tools?: React.ReactNode | ((root: WorkspaceRoot) => React.ReactNode) }) {
  const [rootPath, setRootPath] = useState(initial?.root.path ?? roots[0]?.path ?? '')
  const accessId = useId()
  const root = roots.find(item => item.path === rootPath) ?? roots[0]
  const [folder, setFolder] = useState<string>()
  const [file, setFile] = useState<Selection | undefined>(initial?.path ? {path:initial.path} : undefined)
  const [reading, setReading] = useState(!!initial?.path)
  const [hidden, setHidden] = useState(initial?.root.key === 'task' || !!initial?.path?.includes('/.'))
  const [revision, setRevision] = useState(0)
  const ready = useData(s => s.connection.phase === 'ready')
  useEffect(() => {
    if (!selected || !initial) return
    if (initial.root.path !== rootPath) {
      setRootPath(initial.root.path)
      setFolder(undefined)
    }
    if (initial.path !== file?.path) {
      setFile(initial.path ? { path: initial.path } : undefined)
      setReading(!!initial.path)
      if (initial.path?.includes('/.')) setHidden(true)
    }
  }, [initial?.root.path, initial?.path])
  if (!root) return <Blank>请在配置中修复项目组的受管仓库设置，再重载配置。</Blank>
  const path = folder ?? root.path
  const fromRoot = path.startsWith(root.path + '/') ? path.slice(root.path.length).split('/').filter(Boolean) : []
  const select = (item: Selection) => {
    setFile(item)
    setReading(true)
    if (root.key) selected?.(root.key, item.path.slice(root.path.length).replace(/^\//, ''))
  }

  return <div className={`card workspace ${divider ? "split-files" : ""} ${reading ? 'reading' : ''}`}>
    <div className="workspace-toolbar row wrap">
      <div className="workspace-root row">
        <Picker label="切换根目录" value={root.path} describedBy={root.max_access ? accessId : undefined}
          options={roots.map(item => ({
            value: item.path, label: item.name, badge: item.max_access && accessLabels[item.max_access],
          }))} change={value => {
            setRootPath(value); setFolder(undefined); setFile(undefined); setReading(false)
            const key = roots.find(item => item.path === value)?.key
            if (key) selected?.(key)
          }} />
        {root.max_access && <span className="badge" id={accessId}>
          {root.max_access === 'read' ? <LockKeyhole size={13} aria-hidden /> : <KeyRound size={13} aria-hidden />}
          {accessLabels[root.max_access]}
        </span>}
      </div>
      <nav className="breadcrumbs row" aria-label="目录面包屑">
        <FolderOpen size={16} aria-hidden />
        <button onClick={() => setFolder(undefined)} type="button" aria-current={path === root.path ? 'location' : undefined}>{basename(root.path)}</button>
        {fromRoot.map((part, index) => <span className="row" key={index}><ChevronRight size={13} aria-hidden />
          <button type="button" aria-current={index === fromRoot.length - 1 ? 'location' : undefined} onClick={() => setFolder(`${root.path}/${fromRoot.slice(0, index + 1).join('/')}`)}>{part}</button>
        </span>)}
        {path !== root.path && !fromRoot.length && <span className="mono ellipsis">{path}</span>}
      </nav>
      <div className="row right">
        {typeof tools === "function" ? tools(root) : tools}
        <IconButton label={hidden ? '隐藏隐藏文件' : '显示隐藏文件'} aria-pressed={hidden} onClick={() => setHidden(!hidden)}><Eye size={16} /></IconButton>
        <IconButton label="复制目录路径" onClick={() => copy(path)}><Copy size={15} /></IconButton>
        <IconButton label="刷新目录" disabled={!ready} onClick={() => setRevision(current => current + 1)}><RefreshCw size={15} /></IconButton>
      </div>
    </div>
    <div className="workspace-grid">
      <div className="file-tree-panel">
        <DirectoryTree key={path} path={path} revision={revision} hidden={hidden} current={file?.path} select={select} navigate={setFolder} />
      </div>
      {divider}
      <div className="file-reader-panel">
        <Button className="back-to-files" variant="ghost" onClick={() => setReading(false)}><ArrowLeft size={16} />返回目录</Button>
        {file ? <FileReader key={file.path} file={file} revision={revision} openFile={openFile} /> : <Blank>
          <FileText size={32} aria-hidden />选择文件以查看内容。
        </Blank>}
      </div>
    </div>
  </div>
}
