import {
  AlertTriangle,
  CheckCircle2,
  FileCode,
  FileText,
  FolderKanban,
  Menu,
  Monitor,
  Plus,
  RefreshCw,
  Save,
  ShieldCheck,
  SlidersHorizontal,
  X,
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import type { FormEvent } from 'react'
import { Toaster, toast } from 'sonner'
import { Brand, Button, IconButton, Modal, Picker, Problem } from '../components/ui'
import { GlobalForm } from './global-form'
import type { GlobalTab } from './global-form'
import {
  ADAPTERS_WITH_MODEL_QUERY,
  applyDraftBatch,
  applyDraftEdit,
  asRecord,
  copiedMemoryChanges,
  FILE_TYPE_NAMES,
  fileLabel,
  fileStem,
  modelCacheKey,
  templateOwner,
  tomlLiteral,
  typeOfFile,
} from './model'
import type {
  Catalog,
  CheckResult,
  ConfigChange,
  DocResponse,
  DraftEdit,
  FileKind,
  ModelCacheEntry,
  PathPart,
} from './model'
import { TeamForm } from './team-form'
import type { TeamTab } from './team-form'
import { TemplateForm } from './template-form'
import type { ModelInfo } from '../protocol/types'
import { useData } from '../store'

type Theme = 'system' | 'light' | 'dark'
const THEMES = [
  { value: 'system', label: '跟随系统' },
  { value: 'light', label: 'One Light' },
  { value: 'dark', label: 'One Dark' },
]

function stableJson(value: unknown): string {
  if (Array.isArray(value)) return `[${value.map(stableJson).join(',')}]`
  if (value && typeof value === 'object') {
    return `{${Object.keys(value as Record<string, unknown>).sort().map((key) => `${JSON.stringify(key)}:${stableJson((value as Record<string, unknown>)[key])}`).join(',')}}`
  }
  return JSON.stringify(value)
}

function initialTheme(): Theme {
  try {
    const saved = localStorage.getItem('banzi.theme')
    if (saved === 'light' || saved === 'dark') return saved
  } catch {
    /* 浏览器禁用存储时跟随系统。 */
  }
  return 'system'
}

function useTheme(enabled = true) {
  const [theme, setTheme] = useState<Theme>(initialTheme)
  const [resolved, setResolved] = useState<'light' | 'dark'>('dark')
  useEffect(() => {
    if (!enabled) return
    const media = matchMedia('(prefers-color-scheme: dark)')
    const apply = () => {
      const mode = theme === 'system' ? (media.matches ? 'dark' : 'light') : theme
      document.documentElement.dataset.theme = mode
      document
        .querySelector('meta[name="theme-color"]')
        ?.setAttribute('content', mode === 'dark' ? '#21252b' : '#f3f4f6')
      setResolved(mode)
    }
    apply()
    media.addEventListener('change', apply)
    try {
      localStorage.setItem('banzi.theme', theme)
    } catch {
      /* 仅当前页生效。 */
    }
    return () => media.removeEventListener('change', apply)
  }, [enabled, theme])
  return { theme, setTheme, resolved }
}

const token = location.hash.slice(1)

async function api<T>(op: string, params: Record<string, unknown> = {}): Promise<T> {
  const res = await fetch('/api', {
    method: 'POST',
    headers: {
      'Content-Type': 'application/json',
      Authorization: `Bearer ${token}`,
    },
    body: JSON.stringify({ op, ...params }),
  })
  if (res.status === 403) {
    throw new Error('请使用终端打印的完整地址重新打开配置编辑器。')
  }
  const value = (await res.json()) as T & { error?: string }
  if (!res.ok) {
    throw new Error(value.error ?? '请求失败')
  }
  return value
}

interface EditorDoc {
  file: string
  previous: string | null
  text: string
  data: Record<string, unknown>
  changes: ConfigChange[]
  raw: boolean
  dirty: boolean
}

export interface ReloadOutcome {
  generation: number
  ok: boolean
  broken_teams: { team: string; errors: string[] }[]
  error?: string
  restart_required?: string[]
}

function FileIcon({ kind }: { kind: FileKind }) {
  if (kind === 'global') return <SlidersHorizontal size={15} />
  if (kind === 'team') return <FolderKanban size={15} />
  if (kind === 'blueprint') return <FileCode size={15} />
  return <FileText size={15} />
}

export interface ConfigTransport {
  request<T>(operation: string, params?: Record<string, unknown>): Promise<T>
  reload(): Promise<ReloadOutcome>
}

interface ConfigAppProps {
  embedded?: boolean
  initialFile?: string
  transport?: ConfigTransport
}

export default function ConfigApp({ embedded = false, initialFile, transport }: ConfigAppProps = {}) {
  const { theme, setTheme, resolved } = useTheme(!embedded)
  const request = transport?.request ?? api
  const reload = transport?.reload ?? (() => api<ReloadOutcome>('daemon/reload'))
  const configGeneration = useData((state) => state.configGeneration)
  const [showNav, setShowNav] = useState(false)
  const [busy, setBusy] = useState(false)
  const [pending, setPending] = useState(false)
  const [readVersion, setReadVersion] = useState(0)
  const [catalog, setCatalog] = useState<Catalog>({ version: '', directory: '', files: ['config.toml'], team_files: {} })
  const [globalSnapshot, setGlobalSnapshot] = useState<Record<string, unknown>>({})
  const [parentTeamSnapshot, setParentTeamSnapshot] = useState<Record<string, unknown>>({})
  const [doc, setDoc] = useState<EditorDoc>({
    file: 'config.toml',
    previous: null,
    text: '',
    data: {},
    changes: [],
    raw: false,
    dirty: false,
  })
  const [globalTab, setGlobalTab] = useState<GlobalTab>('basic')
  const [teamTab, setTeamTab] = useState<TeamTab>('basic')
  const [error, setError] = useState<string>()
  const [checkResult, setCheckResult] = useState<CheckResult | null>(null)
  const [reloadOutcome, setReloadOutcome] = useState<ReloadOutcome | null>(null)
  const [modelCache, setModelCache] = useState<Record<string, ModelCacheEntry>>({})
  const inFlightModels = useRef<Set<string>>(new Set())

  const fetchEngineModels = useCallback(
    (engine: Record<string, unknown>, engineName?: string, authHome?: string, force = false) => {
      const adapter = typeof engine.adapter === 'string' ? engine.adapter : ''
      if (!ADAPTERS_WITH_MODEL_QUERY.has(adapter)) return
      if (adapter === 'external' && !(typeof engine.command === 'string' && engine.command.trim())) {
        return
      }
      const savedEngines = asRecord(globalSnapshot.engines)
      const savedEngine = engineName ? asRecord(savedEngines[engineName]) : {}
      // UX 备忘：当前 doc.dirty 会让仅修改 Agent 字段时也要求先保存，暂按安全优先处理。
      // 若后续觉得碍事，可只比较 stableJson(savedEngine) 和 global.auth。
      const saved = !!engineName && !doc.dirty && Object.keys(savedEngine).length > 0 && stableJson(savedEngine) === stableJson(engine)
      const key = modelCacheKey(engine, authHome)
      if (embedded && !saved) {
        setModelCache((prev) => ({
          ...prev,
          [key]: {
            status: 'error',
            supported: true,
            models: prev[key]?.models ?? [],
            error: '先保存 config.toml 后再查询模型',
          },
        }))
        return
      }
      if (!force && inFlightModels.current.has(key)) return
      inFlightModels.current.add(key)
      setModelCache((prev) => ({
        ...prev,
        [key]: {
          status: 'loading',
          supported: true,
          models: prev[key]?.models ?? [],
        },
      }))
      const params = embedded
        ? { engine_name: engineName, auth_home: authHome?.trim() || null }
        : { engine, engine_name: engineName, auth_home: authHome?.trim() || null }
      void request<{ supported: boolean; models: ModelInfo[] }>(embedded ? 'models' : 'models', params)
        .then((res) => {
          setModelCache((prev) => ({
            ...prev,
            [key]: {
              status: 'ready',
              supported: !!res.supported,
              models: Array.isArray(res.models) ? res.models : [],
            },
          }))
        })
        .catch((err) => {
          const msg = err instanceof Error ? err.message : String(err)
          setModelCache((prev) => ({
            ...prev,
            [key]: {
              status: 'error',
              supported: true,
              models: prev[key]?.models ?? [],
              error: msg,
            },
          }))
        })
        .finally(() => {
          inFlightModels.current.delete(key)
        })
    },
    [doc.dirty, embedded, globalSnapshot, request],
  )

  const [newOpen, setNewOpen] = useState(false)
  const [newKind, setNewKind] = useState<'team' | 'blueprint' | 'template'>('team')
  const [newParent, setNewParent] = useState('')
  const [newSource, setNewSource] = useState('__blank__')
  const [newName, setNewName] = useState('')
  const [newTitle, setNewTitle] = useState('')
  const [newError, setNewError] = useState<string>()

  const formRef = useRef<HTMLDivElement>(null)
  const bodyRef = useRef<HTMLDivElement>(null)
  const openNavRef = useRef<HTMLButtonElement>(null)

  const teams = useMemo(() => Object.keys(catalog.team_files), [catalog.team_files])
  const kind = typeOfFile(doc.file)

  useEffect(() => {
    bodyRef.current?.scrollTo(0, 0)
  }, [doc.file, doc.raw, globalTab, teamTab])

  useEffect(() => {
    if (error || (checkResult && !checkResult.ok)) bodyRef.current?.scrollTo(0, 0)
  }, [error, checkResult])

  const run = useCallback(async (fn: () => Promise<void>, inDialog = false) => {
    setBusy(true)
    if (!inDialog) setError(undefined)
    try {
      await fn()
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err)
      if (inDialog) setNewError(msg)
      else setError(msg)
    } finally {
      setBusy(false)
    }
  }, [])

  const loadIndex = useCallback(async () => {
    const nextCatalog = await request<Catalog>('index')
    setCatalog(nextCatalog)
    const globalDoc = await request<DocResponse>('read', { file: 'config.toml' })
    setGlobalSnapshot(asRecord(globalDoc.data))
    return nextCatalog
  }, [request])

  const installDoc = useCallback(
    (file: string, previous: string | null, res: DocResponse, dirty: boolean) => {
      setReadVersion(version => version + 1)
      setDoc({
        file,
        previous,
        text: res.text,
        data: asRecord(res.data),
        changes: [],
        raw: !!res.error,
        dirty,
      })
      setError(res.error || undefined)
      setCheckResult(null)
    },
    [],
  )

  const openFile = useCallback(
    async (file: string, latestCatalog?: Catalog) => {
      const res = await request<DocResponse>('read', { file })
      const cat = latestCatalog ?? catalog
      if (typeOfFile(file) === 'template') {
        const owner = templateOwner(file)
        const teamFile = cat.team_files[owner]
        if (teamFile) {
          const teamDoc = await request<DocResponse>('read', { file: teamFile })
          setParentTeamSnapshot(asRecord(teamDoc.data))
        } else {
          setParentTeamSnapshot({})
        }
      }
      installDoc(file, res.exists ? res.text : null, res, false)
    },
    [catalog, installDoc, request],
  )

  useEffect(() => {
    void run(async () => {
      const cat = await loadIndex()
      const preferred = initialFile && cat.files.includes(initialFile) ? initialFile : 'config.toml'
      await openFile(preferred, cat)
    })
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [initialFile])

  useEffect(() => {
    if (!embedded || configGeneration === 0 || doc.dirty || pendingField()) return
    void (async () => {
      const cat = await loadIndex()
      await openFile(doc.file, cat)
    })()
  }, [configGeneration, embedded, doc.dirty, doc.file, loadIndex, openFile])

  // “添加”输入框与无效的数字、JSON 暂时只存在于控件中，不能当成已经保存。
  function pendingField() {
    return formRef.current?.querySelector<HTMLInputElement | HTMLTextAreaElement>(
      '[data-pending], [aria-invalid="true"]',
    )
  }
  useEffect(() => {
    setPending(!!pendingField())
  }, [doc, globalTab, teamTab])

  useEffect(() => {
    const onBeforeUnload = (e: BeforeUnloadEvent) => {
      if (doc.dirty || pendingField()) {
        e.preventDefault()
        e.returnValue = ''
      }
    }
    window.addEventListener('beforeunload', onBeforeUnload)
    return () => window.removeEventListener('beforeunload', onBeforeUnload)
  }, [doc.dirty])

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 's') {
        e.preventDefault()
        if (!newOpen && !showNav && !e.repeat) document.getElementById('save-file')?.click()
      }
      if (e.key === 'Escape' && !newOpen && showNav) {
        setShowNav(false)
        requestAnimationFrame(() => openNavRef.current?.focus())
      }
    }
    document.addEventListener('keydown', onKeyDown)
    return () => document.removeEventListener('keydown', onKeyDown)
  }, [newOpen, showNav])

  function canLeave(): boolean {
    return (!doc.dirty && !pendingField()) || window.confirm('放弃当前文件未保存的修改？')
  }

  function formInputsValid(): boolean {
    const bad = formRef.current?.querySelector<HTMLInputElement | HTMLTextAreaElement>(':invalid')
    if (bad) {
      bad.closest('details')?.setAttribute('open', '')
      bad.reportValidity()
      return false
    }
    const unfinished = pendingField()
    if (unfinished) {
      unfinished.closest('details')?.setAttribute('open', '')
      unfinished.focus()
      toast.warning('还有未添加的内容，请先点击添加或清空输入框。')
      return false
    }
    return true
  }

  const handleChange = useCallback((path: PathPart[], value: unknown, rawLiteral: string | null) => {
    setCheckResult(null)
    setError(undefined)
    setDoc((current) => {
      const { data, changes } = applyDraftEdit(current.data, current.changes, {
        path,
        value,
        literal: rawLiteral,
      })
      return { ...current, data, changes, dirty: true }
    })
  }, [])

  const handleBatchChange = useCallback((edits: DraftEdit[]) => {
    setCheckResult(null)
    setError(undefined)
    setDoc((current) => {
      const { data, changes } = applyDraftBatch(current.data, current.changes, edits)
      return { ...current, data, changes, dirty: true }
    })
  }, [])

  function switchToRaw() {
    if (doc.raw || !formInputsValid()) return
    void run(async () => {
      const res = await request<DocResponse>('render', { text: doc.text, changes: doc.changes })
      if (res.error) throw new Error(res.error)
      setDoc((cur) => ({ ...cur, text: res.text, changes: [], raw: true }))
      setError(undefined)
    })
  }

  function switchToForm() {
    if (!doc.raw) return
    void run(async () => {
      const res = await request<DocResponse>('render', { text: doc.text, changes: [] })
      if (res.error) throw new Error(res.error)
      setDoc((cur) => ({
        ...cur,
        text: res.text,
        data: asRecord(res.data),
        changes: [],
        raw: false,
      }))
      setError(undefined)
    })
  }

  async function saveCurrentFile(): Promise<boolean> {
    if (!doc.raw && !formInputsValid()) return false
    if (!doc.raw && (kind === 'team' || kind === 'blueprint') && !String(asRecord(doc.data.repo).url ?? '').trim()) {
      setTeamTab('roots')
      setError('请先填写受管仓库地址。')
      requestAnimationFrame(() => formRef.current?.querySelector<HTMLInputElement>('input')?.focus())
      return false
    }
    const res = await request<DocResponse>('save', {
      file: doc.file,
      previous: doc.previous,
      text: doc.text,
      changes: doc.changes,
    })
    const keepRaw = doc.raw
    setDoc({
      file: doc.file,
      previous: res.text,
      text: res.text,
      data: asRecord(res.data),
      changes: [],
      raw: keepRaw,
      dirty: false,
    })
    setError(undefined)
    setCheckResult(res.check ?? null)
    if (res.check && !res.check.ok) toast.warning('文件已写入，磁盘配置仍有错误')
    else toast.success(`已保存 ${doc.file}`)
    await loadIndex()
    return true
  }

  function handleSave() {
    void run(async () => { await saveCurrentFile() })
  }

  async function reloadSaved() {
    const result = await reload()
    setReloadOutcome(result)
    await loadIndex()
    if (result.ok) toast.success(`已重载配置 v${result.generation}`)
    else toast.error(result.error ?? '配置重载失败')
  }

  function handleReload() {
    if (doc.dirty || pending || pendingField()) {
      toast.warning('请先保存当前文件，再重载已保存配置。')
      return
    }
    void run(reloadSaved)
  }

  function handleSaveAndReload() {
    void run(async () => {
      if (await saveCurrentFile()) await reloadSaved()
    })
  }

  function handleReread() {
    if (!canLeave()) return
    void run(async () => {
      const cat = await loadIndex()
      await openFile(doc.file, cat)
      toast.success('已从磁盘重新读取')
    })
  }

  function handleCheck() {
    void run(async () => {
      setError(undefined)
      const res = await request<CheckResult>('check')
      setCheckResult(res)
      bodyRef.current?.scrollTo(0, 0)
    })
  }

  function openNewModal() {
    setNewKind('team')
    setNewParent(teams[0] ?? '')
    setNewSource('__blank__')
    setNewName('')
    setNewTitle('')
    setNewError(undefined)
    setNewOpen(true)
  }

  function handleCreateSubmit(event: FormEvent) {
    event.preventDefault()
    const name = newName.trim()
    if (!/^[\p{L}\p{N}_-]+$/u.test(name)) {
      setNewError('标识只能包含字母、数字、下划线或短横线。')
      return
    }
    const parent = newParent || teams[0] || ''
    if (newKind === 'template' && !parent) {
      setNewError('先创建并保存一个项目组，再为它创建任务模板。')
      return
    }
    const file =
      newKind === 'template'
        ? `teams/${parent}.templates.d/${name}.toml`
        : `${newKind === 'team' ? 'teams/' : 'team-templates/'}${name}.toml`
    if (catalog.files.includes(file) || (newKind === 'team' && teams.includes(name))) {
      setNewError('该标识已存在。')
      return
    }
    if (!canLeave()) return
    void run(async () => {
      let base = ''
      const changes: ConfigChange[] = []
      if (newKind === 'template') {
        base = `id = ${tomlLiteral(name)}\ntitle = ${tomlLiteral(newTitle.trim() || name)}\nprompt = ""\n`
        const teamFile = catalog.team_files[parent]
        if (teamFile) {
          const teamDoc = await request<DocResponse>('read', { file: teamFile })
          setParentTeamSnapshot(asRecord(teamDoc.data))
        } else {
          setParentTeamSnapshot({})
        }
      } else {
        const source = newSource === '__blank__' ? '' : newSource
        if (source) {
          const srcDoc = await request<DocResponse>('read', { file: source })
          if (!srcDoc.exists || srcDoc.error) throw new Error(srcDoc.error ?? '来源文件已被移除')
          base = srcDoc.text
          changes.push(...copiedMemoryChanges(asRecord(srcDoc.data), name))
          if (typeOfFile(source) === 'team' && srcDoc.data && typeof srcDoc.data.name === 'string') {
            const prefix = `teams/${srcDoc.data.name}.templates.d/`
            let i = Array.isArray(srcDoc.data.templates) ? srcDoc.data.templates.length : 0
            for (const f of catalog.files.filter((item) => item.startsWith(prefix))) {
              const tpl = await request<DocResponse>('read', { file: f })
              if (!tpl.exists || tpl.error) throw new Error(tpl.error ?? '任务模板已被移除')
              changes.push({ path: ['templates', i++], literal: tomlLiteral(tpl.data) })
            }
          }
        }
        changes.push({ path: ['name'], literal: tomlLiteral(name) })
      }
      const rendered = await request<DocResponse>('render', { text: base, changes })
      if (rendered.error) throw new Error(rendered.error)
      setNewOpen(false)
      installDoc(file, null, rendered, true)
      if (newKind === 'team' || newKind === 'blueprint') setTeamTab('basic')
      setShowNav(false)
    }, true)
  }

  const allFiles = useMemo(() => [...new Set([...catalog.files, doc.file])], [catalog.files, doc.file])
  const copySources = useMemo(
    () => [
      { value: '__blank__', label: '空白配置' },
      ...catalog.files
        .filter((f) => ['team', 'blueprint'].includes(typeOfFile(f)))
        .map((f) => ({ value: f, label: `${FILE_TYPE_NAMES[typeOfFile(f)]} · ${fileStem(f)}` })),
    ],
    [catalog.files],
  )

  const globalTabItems: { id: GlobalTab; label: string; count?: number }[] = [
    { id: 'basic', label: '基础与服务' },
    { id: 'engines', label: '引擎', count: Object.keys(asRecord(doc.data.engines)).length },
    { id: 'agents', label: 'Agent 与带队人', count: Object.keys(asRecord(doc.data.agents)).length },
    {
      id: 'services',
      label: 'MCP 与记忆',
      count:
        Object.keys(asRecord(doc.data.mcp)).length +
        Object.keys(asRecord(asRecord(doc.data.memory).blocks)).length,
    },
    { id: 'limits', label: '限额与策略' },
  ]

  const teamTabItems: { id: TeamTab; label: string; count?: number }[] = [
    { id: 'basic', label: '基本与角色' },
    { id: 'roots', label: '仓库与外部目录', count: Object.keys(asRecord(doc.data.roots)).length },
    { id: 'members', label: '成员', count: Array.isArray(doc.data.members) ? doc.data.members.length : 0 },
    {
      id: 'tools',
      label: '命令工具',
      count: Array.isArray(doc.data.tools) ? doc.data.tools.length : 0,
    },
    {
      id: 'templates',
      label: '内嵌模板',
      count: Array.isArray(doc.data.templates) ? doc.data.templates.length : 0,
    },
  ]

  const statusText = pending ? '输入未完成' : doc.dirty ? '有未保存修改' : doc.previous === null ? '新文件' : '已保存'
  const statusTone = pending || doc.dirty ? 'warning' : doc.previous === null ? 'brand' : 'success'
  const pageTitle = kind === 'global' ? '全局配置' : `${FILE_TYPE_NAMES[kind]} · ${fileStem(doc.file)}`

  return (
    <div className="config-workspace">
      <div className={`config-shell ${showNav ? 'show-nav' : ''}`}>
        <aside id="file-nav" className="sidebar" aria-label="配置导航">
        <div className="sidebar-brand row spread">
          {!embedded && <Brand />}
          <Button variant="outline" onClick={openNewModal} disabled={busy}>
            <Plus size={15} /> 新建
          </Button>
        </div>
        <nav id="files" className="sidebar-scroll stack" aria-label="配置文件">
          {(['global', 'team', 'blueprint', 'template'] as const).map((groupKind) => {
            const files = allFiles.filter((f) => typeOfFile(f) === groupKind)
            if (!files.length) return null
            return (
              <div key={groupKind} className="sidebar-section stack">
                <h2>{FILE_TYPE_NAMES[groupKind]}</h2>
                {files.map((file) => (
                  <button
                    key={file}
                    type="button"
                    className="nav-row"
                    title={file}
                    aria-current={file === doc.file ? 'page' : undefined}
                    disabled={busy}
                    onClick={() => {
                      if (file === doc.file) {
                        setShowNav(false)
                      } else if (canLeave()) {
                        void run(async () => {
                          await openFile(file)
                          setShowNav(false)
                        })
                      }
                    }}
                  >
                    <FileIcon kind={groupKind} />
                    <span className="file-label">{fileLabel(file)}</span>
                    {file === doc.file && (doc.dirty || pending) && <span className="right dirty-dot" aria-label="未保存" />}
                  </button>
                ))}
              </div>
            )
          })}
        </nav>
        <footer className="sidebar-foot stack">
          <div className="config-directory stack">
            <small className="muted">配置目录</small>
            <code id="directory">{catalog.directory}</code>
          </div>
          {!embedded && <div className="theme-picker row">
            <Monitor size={15} aria-hidden />
            <Picker
              label="主题"
              value={theme}
              options={THEMES}
              change={(v) => setTheme(v as Theme)}
            />
          </div>}
        </footer>
      </aside>

      <section className="stage">
        <div className="stage-toolbar row spread">
          <div className="row min-zero">
            <IconButton
              label="打开导航"
              className="mobile-nav"
              aria-controls="file-nav"
              aria-expanded={showNav}
              onClick={() => setShowNav(true)}
            >
              <Menu size={19} />
            </IconButton>
            <span className="stage-context muted">配置编辑器</span>
            {catalog.version && <span className="mono muted small">banzi {catalog.version}</span>}
          </div>
          <Button variant="ghost" onClick={handleCheck} disabled={busy}>
            <ShieldCheck size={15} /> 检查磁盘配置
          </Button>
        </div>

        <header className="page-header config-header">
          <div className="stack config-page-heading">
            <div className="row wrap">
              <h1 id="title">{pageTitle}</h1>
              <span id="status" className={`badge ${statusTone}`} role="status">
                {statusText}
              </span>
            </div>
            <code id="path" className="small muted">
              {doc.file}
            </code>
          </div>
          <div className="row wrap">
            <Button variant="outline" aria-label="从磁盘重读" title="从磁盘重读" onClick={handleReread} disabled={busy}>
              <RefreshCw size={15} /> <span>从磁盘重读</span>
            </Button>
            <Button
              id="save-file"
              variant="primary"
              aria-label="保存文件"
              aria-keyshortcuts="Control+S Meta+S"
              title="保存文件（⌘S / Ctrl+S）"
              onClick={handleSave}
              disabled={busy || (!doc.dirty && !pending && doc.previous !== null)}
            >
              <Save size={15} /> <span>保存文件</span>
            </Button>
            {embedded && <Button variant="outline" onClick={handleReload} disabled={busy || doc.dirty || pending}>
              <RefreshCw size={15} /> <span>重载已保存配置</span>
            </Button>}
            {embedded && <Button variant="primary" onClick={handleSaveAndReload} disabled={busy || (!doc.dirty && !pending && doc.previous !== null)}>
              <Save size={15} /> <span>保存并热加载</span>
            </Button>}
          </div>
        </header>

        {embedded && reloadOutcome && <div className="page-body config-reload-state">
          <div className={`notice validation-banner ${reloadOutcome.ok ? '' : 'failed'}`} role="status">
            <div className="min-zero">
              <strong>{reloadOutcome.ok ? `已加载配置 v${reloadOutcome.generation}` : '配置重载失败'}</strong>
              {reloadOutcome.error && <p>{reloadOutcome.error}</p>}
              {!!reloadOutcome.broken_teams.length && <div className="stack config-broken-teams">
                <p>有 {reloadOutcome.broken_teams.length} 个项目组配置需要修复。</p>
                <ul>
                  {reloadOutcome.broken_teams.map((item) => (
                    <li key={item.team}>
                      <strong>{item.team}</strong>
                      <ul>{item.errors.map((message, index) => <li key={`${item.team}-${index}`}>{message}</li>)}</ul>
                    </li>
                  ))}
                </ul>
              </div>}
              {!!reloadOutcome.restart_required?.length && <p>修改了 {reloadOutcome.restart_required.join('、')}，需要重启 daemon。</p>}
            </div>
          </div>
        </div>}

        <div className="tabs-bar row spread wrap config-tabs-bar">
          {!doc.raw && kind === 'global' && (
            <div className="tabs-list" role="tablist" aria-label="全局配置分组">
              {globalTabItems.map((item) => (
                <button
                  key={item.id}
                  type="button"
                  role="tab"
                  disabled={busy}
                  aria-selected={globalTab === item.id}
                  data-state={globalTab === item.id ? 'active' : 'inactive'}
                  onClick={() => {
                    if (formInputsValid()) setGlobalTab(item.id)
                  }}
                >
                  {item.label}
                  {item.count !== undefined && <span className="tab-count">{item.count}</span>}
                </button>
              ))}
            </div>
          )}
          {!doc.raw && (kind === 'team' || kind === 'blueprint') && (
            <div className="tabs-list" role="tablist" aria-label="项目组配置分组">
              {teamTabItems.map((item) => (
                <button
                  key={item.id}
                  type="button"
                  role="tab"
                  disabled={busy}
                  aria-selected={teamTab === item.id}
                  data-state={teamTab === item.id ? 'active' : 'inactive'}
                  onClick={() => {
                    if (formInputsValid()) setTeamTab(item.id)
                  }}
                >
                  {item.label}
                  {item.count !== undefined && <span className="tab-count">{item.count}</span>}
                </button>
              ))}
            </div>
          )}
          {!doc.raw && kind === 'template' && (
            <span className="muted small">独立任务模板表单</span>
          )}
          {doc.raw && <span className="muted small">直接编辑 TOML 源码（保留注释与格式）</span>}

          <div className="segmented right" role="group" aria-label="编辑方式">
            <button type="button" aria-pressed={!doc.raw} disabled={busy} onClick={switchToForm}>
              表单编辑
            </button>
            <button type="button" aria-pressed={doc.raw} disabled={busy} onClick={switchToRaw}>
              TOML 源码
            </button>
          </div>
        </div>

        <div className="page-body stack" ref={bodyRef}>
          <div className="stack config-body">
            <Problem message={error} />
            {checkResult && (
              <section
                id="validation"
                className={`notice validation-banner ${checkResult.ok ? '' : 'failed'}`}
                aria-live="polite"
              >
                {checkResult.ok ? <CheckCircle2 size={17} /> : <AlertTriangle size={17} />}
                <div className="min-zero">
                  <strong>{checkResult.ok ? '磁盘配置检查通过' : `磁盘配置有 ${checkResult.errors.length} 项问题`}</strong>
                  {(doc.dirty || pending) && <p>本次检查不包含未保存的草稿。</p>}
                  {checkResult.errors.map((message, i) => <p key={i}>{message}</p>)}
                  {checkResult.ok && !doc.dirty && !pending && kind !== 'blueprint' &&
                    <p>运行中的服务需在 Web 点击「重载配置」或执行 <code>banzi reload</code>。修改监听地址或套接字后请重启服务。</p>}
                  {checkResult.ok && !doc.dirty && !pending && kind === 'blueprint' &&
                    <p>项目组模板仅用于新建项目组，不会改变正在运行的项目组。</p>}
                </div>
                <IconButton label="关闭检查结果" onClick={() => setCheckResult(null)}><X size={15} /></IconButton>
              </section>
            )}
            {doc.raw ? (
              <textarea
                id="raw"
                className="mono raw-editor"
                aria-label="TOML 源码"
                readOnly={busy}
                spellCheck={false}
                value={doc.text}
                onChange={(e) => {
                  setCheckResult(null)
                  const nextText = e.target.value
                  setDoc((cur) => ({ ...cur, text: nextText, dirty: true }))
                }}
              />
            ) : (
              <div id="fields" ref={formRef} key={readVersion} inert={busy}
                onInput={() => { setCheckResult(null); queueMicrotask(() => setPending(!!pendingField())) }}
                onClickCapture={event => {
                  if ((event.target as Element).closest('.config-item-summary[aria-expanded=true]') && pendingField() && !formInputsValid()) {
                    event.stopPropagation()
                  }
                }}>
                {kind === 'global' && globalTab === 'basic' && (!Object.keys(asRecord(doc.data.engines)).length || !Object.keys(asRecord(doc.data.agents)).length) && (
                  <div className="card setup-guide row wrap">
                    <div className="min-zero">
                      <strong>配置第一个项目组</strong>
                      <p className="muted small">先登记引擎，再定义 Agent。保存全局配置后，从左侧「新建」创建项目组。</p>
                    </div>
                    <div className="row wrap">
                      <Button onClick={() => formInputsValid() && setGlobalTab('engines')}>登记引擎</Button>
                      <Button onClick={() => formInputsValid() && setGlobalTab('agents')}>定义 Agent</Button>
                    </div>
                  </div>
                )}
                {kind === 'global' && (
                  <GlobalForm
                    tab={globalTab}
                    data={doc.data}
                    modelCache={modelCache}
                    onFetchModels={fetchEngineModels}
                    onChange={handleChange}
                    onBatchChange={handleBatchChange}
                  />
                )}
                {(kind === 'team' || kind === 'blueprint') && (
                  <TeamForm
                    tab={teamTab}
                    navigate={(tab) => { if (formInputsValid()) setTeamTab(tab) }}
                    data={doc.data}
                    global={globalSnapshot}
                    onChange={handleChange}
                    onBatchChange={handleBatchChange}
                  />
                )}
                {kind === 'template' && (
                  <TemplateForm
                    data={doc.data}
                    team={parentTeamSnapshot}
                    onChange={handleChange}
                  />
                )}
              </div>
            )}
          </div>
        </div>
      </section>

      {showNav && (
        <div className="mobile-nav-footer">
          <Button variant="outline" onClick={() => setShowNav(false)}>
            关闭导航
          </Button>
        </div>
      )}

      {newOpen && (
        <Modal title="新建配置" close={() => !busy && setNewOpen(false)}>
          <form className="form stack" onSubmit={handleCreateSubmit}>
            <div className="field">
              <span className="field-label">类型</span>
              <Picker
                label="类型"
                value={newKind}
                options={[
                  { value: 'team', label: '项目组' },
                  { value: 'blueprint', label: '项目组模板' },
                  { value: 'template', label: '任务模板' },
                ]}
                change={(v) => {
                  const next = v as 'team' | 'blueprint' | 'template'
                  setNewKind(next)
                  setNewError(
                    next === 'template' && !teams.length
                      ? '先创建并保存一个项目组，再为它创建任务模板。'
                      : undefined,
                  )
                }}
              />
            </div>

            {newKind === 'template' && (
              <div className="field">
                <span className="field-label">所属项目组</span>
                <Picker
                  label="所属项目组"
                  value={newParent || teams[0] || ''}
                  options={teams.map((t) => ({ value: t, label: t }))}
                  change={setNewParent}
                  disabled={!teams.length}
                />
              </div>
            )}

            {newKind !== 'template' && (
              <div className="field">
                <span className="field-label">复制配置自</span>
                <Picker
                  label="复制配置自"
                  value={newSource}
                  options={copySources}
                  change={setNewSource}
                />
                {newSource !== '__blank__' && <small className="field-help">将复制仓库地址、目录授权和模板。项目记忆与任务记录会指向新组，请核对路径后保存。</small>}
              </div>
            )}

            <label>
              <span className="field-label">标识</span>
              <input
                value={newName}
                required
                autoComplete="off"
                placeholder="例如 release-team"
                onChange={(e) => {
                  setNewName(e.target.value)
                  setNewError(undefined)
                }}
              />
            </label>

            {newKind === 'template' && (
              <label>
                <span className="field-label">模板标题</span>
                <input
                  value={newTitle}
                  placeholder="可选，默认使用标识"
                  onChange={(e) => setNewTitle(e.target.value)}
                />
              </label>
            )}

            <Problem message={newError} />

            <div className="actions row wrap">
              <Button variant="outline" disabled={busy} onClick={() => setNewOpen(false)}>
                取消
              </Button>
              <Button
                type="submit"
                variant="primary"
                disabled={busy || (newKind === 'template' && !teams.length)}
              >
                创建草稿
              </Button>
            </div>
          </form>
        </Modal>
      )}
    </div>
    {!embedded && <Toaster position="bottom-right" theme={resolved} closeButton />}
    </div>
  )
}
