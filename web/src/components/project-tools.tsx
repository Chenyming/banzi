import { Copy, FileCode2, GitBranch, Plus, RefreshCw, Save, Trash2, Upload } from 'lucide-react'
import { useEffect, useRef, useState } from 'react'
import type { ProjectToolFile, ProjectTools } from '../protocol/programs'
import { readRemote, rpc, useData } from '../store'
import { CommitDialog } from './changes'
import { Blank, Button, bytes, copy, explain, IconButton, Modal, Problem } from './ui'

type Draft = {
  original?: ProjectToolFile
  path: string
  executable: boolean
  text?: string
  upload?: File
}

const maxSize = 1024 * 1024
const loadText = (file: ProjectToolFile): Draft => ({
  original: file, path: file.path, executable: file.executable, text: file.text,
})

async function encode(file: File) {
  const data = new Uint8Array(await file.arrayBuffer())
  let binary = ''
  for (let i = 0; i < data.length; i += 8192) {
    binary += String.fromCharCode(...data.subarray(i, i + 8192))
  }
  return btoa(binary)
}

export function ProjectToolsDialog({ team, close, changed }: {
  team: string; close: () => void; changed: () => void
}) {
  const [listing, setListing] = useState<ProjectTools>()
  const [revision, refresh] = useState(0)
  const [draft, edit] = useState<Draft>()
  const [busy, saving] = useState(false)
  const [notice, notify] = useState<string>()
  const [error, fail] = useState<string>()
  const [listError, failList] = useState<string>()
  const [pending, defer] = useState<() => void>()
  const [removing, remove] = useState(false)
  const [committing, commit] = useState(false)
  const [search, filter] = useState('')
  const fileInput = useRef<HTMLInputElement>(null)
  const inFlight = useRef(false)
  const ready = useData(s => s.connection.phase === 'ready')
  const disabled = busy || !ready
  const dirty = !!draft && (!draft.original || !!draft.upload ||
    draft.text !== draft.original.text || draft.executable !== draft.original.executable)
  const textSize = draft?.text === undefined ? 0 : new TextEncoder().encode(draft.text).length
  const path = draft?.path ?? ''
  const invalid = path.split('/').some(p => !p || p === '.' || p === '..' || p.toLowerCase() === '.git') || path.includes('\\')
  const matches = listing?.files.filter(f => f.path.toLowerCase().includes(search.trim().toLowerCase()))

  useEffect(() => {
    const controller = new AbortController()
    if (ready) {
      failList(undefined)
      readRemote<ProjectTools>('teams/tools', { team }, controller.signal).then(result => {
        if (!controller.signal.aborted) setListing(result)
      }).catch(e => { if (!controller.signal.aborted) failList(explain(e)) })
    }
    return () => controller.abort()
  }, [team, ready, revision])

  function reset(next: Draft | undefined) {
    edit(next)
    fail(undefined)
    notify(undefined)
    remove(false)
  }
  function guard(next: () => void) {
    if (inFlight.current) return
    if (dirty) defer(() => next)
    else next()
  }
  async function run(action: () => Promise<void>) {
    if (inFlight.current) return
    inFlight.current = true
    saving(true)
    fail(undefined)
    notify(undefined)
    try { await action() }
    catch (error) { fail(explain(error)) }
    finally { saving(false); inFlight.current = false }
  }
  async function read(path: string) {
    const file = await rpc<ProjectToolFile>('teams/tool_read', { team, path })
    reset(loadText(file))
  }
  function save(draft: Draft, deleting = false) {
    void run(async () => {
      const body = deleting ? { remove: true } : {
        executable: draft.executable,
        ...draft.upload ? { base64: await encode(draft.upload) }
          : draft.text !== draft.original?.text ? { text: draft.text } : {},
      }
      await rpc('teams/tool_write', { team, path: draft.path, previous: draft.original?.revision ?? '', ...body })
      reset(undefined)
      changed()
      refresh(n => n + 1)
      if (!deleting) await read(draft.path)
      notify(deleting ? '已删除 ' + draft.path : '文件已保存')
    })
  }
  return <Modal wide title="管理工具" close={() => guard(close)}
    description="文件保存在主工作树的 tools/。未提交的改动也会影响本项目后续执行。请只放入信任的程序。">
    <div className="stack project-tools">
      {listing && <div className="row wrap tree-path"><code>{listing.path}</code>
        <Button variant="ghost" onClick={() => copy(listing.path)}><Copy size={14}/>复制路径</Button>
      </div>}
      <div className="row wrap spread">
        <div className="row wrap">
          <Button disabled={disabled || !listing} onClick={() => guard(() => reset({path:'', text:'', executable:true}))}>
            <Plus size={15}/>新建脚本</Button>
          <Button disabled={disabled || !listing} onClick={() => fileInput.current?.click()}><Upload size={15}/>导入文件</Button>
          <input hidden type="file" aria-label="选择本机文件" ref={fileInput} onChange={event => {
            const file = event.target.files?.[0]
            event.target.value = ''
            if (!file) return
            if (file.size > maxSize) { fail('导入文件最大为 1 MiB。较大文件请直接放入本机工具目录。'); return }
            const existing = listing?.files.find(f => f.path === file.name)
            guard(() => {
              if (existing) void run(async () => {
                const original = await rpc<ProjectToolFile>('teams/tool_read', { team, path: existing.path })
                reset({original, path: original.path, upload:file, executable:original.executable})
              })
              else reset({path:file.name, upload:file, executable:false})
            })
          }}/>
          <IconButton label="刷新工具列表" disabled={disabled} onClick={() => refresh(n => n + 1)}><RefreshCw size={15}/></IconButton>
        </div>
        <Button disabled={disabled || dirty || !listing} variant="primary" onClick={() => commit(true)}><GitBranch size={15}/>提交工具</Button>
      </div>
      <Problem message={listError} retry={() => refresh(n => n + 1)}/>
      <Problem message={error}/>
      {listing?.truncated && <p className="notice warning">仅列出前 2000 个文件。其余文件请在本机管理。</p>}
      <div className="project-tools-grid">
        <div className="stack min-zero">
          <input type="search" aria-label="搜索工具文件" placeholder="搜索工具文件" value={search} onChange={e => filter(e.target.value)}/>
          <div className="stack project-tools-list">
            {matches?.map(f => <button type="button" key={f.path} className="stack" aria-pressed={f.path === draft?.original?.path}
              disabled={disabled} onClick={() => guard(() => void run(() => read(f.path)))}>
              <span className="row"><FileCode2 size={15}/><code>{f.path}</code></span>
              <small className="muted">{bytes(f.size)} · {f.executable ? '可执行' : '普通文件'}</small>
              {f.shadows && <small className="warning">与系统命令同名</small>}
            </button>)}
            {!matches?.length && <Blank>{!listing ? listError ? '读取失败' : '正在读取…' : search ? '没有匹配文件' : '工具目录为空'}</Blank>}
          </div>
        </div>
        {draft ? <div className="stack min-zero form tool-draft">
          <label>相对路径<input className="mono" value={path} placeholder="如 verify-downloads"
            readOnly={!!draft.original} disabled={busy} onChange={e => edit({...draft, path:e.target.value})}/></label>
          {path && invalid && <small role="alert" className="warning">请输入 tools/ 下的相对路径，不能包含 .、.. 或 .git 路径段。</small>}
          {draft.upload ? <p className="notice">导入 {draft.upload.name} · {bytes(draft.upload.size)}
            {draft.original && '，保存会替换同名文件的内容。'}</p>
            : draft.text !== undefined ? <label>文件内容<textarea spellCheck={false} value={draft.text} className="mono"
              disabled={busy || removing} rows={12} onChange={e => edit({...draft, text:e.target.value})}/></label>
              : <p className="muted">二进制或大于 1 MiB 的文件仅展示属性。可修改执行权限或删除。</p>}
          {textSize > maxSize && <p className="notice warning">内容超过 1 MiB，请在本机编辑。</p>}
          <div className="row wrap spread">
            <label className="check-line"><input type="checkbox" checked={draft.executable} disabled={busy || removing}
              onChange={e => edit({...draft, executable:e.target.checked})}/>可执行</label>
            <small className="muted" role="status">{dirty ? '有未保存的改动' : notice}</small>
          </div>
          {removing ? <div className="notice warning stack">
            <strong>删除 {draft.path}？{dirty && '未保存的改动也将丢失。'}本项目的工具与钩子可能立即失效。</strong>
            <div className="row wrap"><Button disabled={busy} onClick={() => remove(false)}>取消</Button>
              <Button variant="danger" disabled={disabled} onClick={() => save(draft,true)}>确认删除</Button></div>
          </div> : <div className="row wrap actions">
            {draft.original && <Button variant="danger" disabled={disabled} onClick={() => remove(true)}><Trash2 size={15}/>删除文件</Button>}
            <Button disabled={busy} onClick={() => guard(() => draft.original ? void run(() => read(draft.path)) : reset(undefined))}>
              {draft.original ? '重读文件' : '取消'}</Button>
            <Button variant="primary" disabled={disabled || invalid || !dirty || textSize > maxSize}
              onClick={() => save(draft)}><Save size={15}/>保存文件</Button>
          </div>}
        </div> : <Blank>{notice && <p role="status">{notice}</p>}选择文件查看内容和执行权限。保存后，在「命令工具与钩子」中登记程序，并为成员选择。</Blank>}
      </div>
    </div>
    {pending && <Modal title="放弃未保存的工具改动？" close={() => defer(undefined)}>
      <div className="row wrap actions"><Button onClick={() => defer(undefined)}>继续编辑</Button>
        <Button variant="danger" onClick={() => { defer(undefined); pending() }}>放弃改动</Button></div>
    </Modal>}
    {committing && <CommitDialog scope={{ team, tools:true }} close={() => commit(false)} saved={changed}/>}
  </Modal>
}
