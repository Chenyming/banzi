import { useGuardedHistory } from '../history'
import {
  AlertTriangle,
  BookOpen,
  CheckCircle2,
  FileCode,
  FileText,
  FolderKanban,
  Menu,
  Monitor,
  Plus,
  RefreshCw,
  Save,
  Search,
  ShieldCheck,
  SlidersHorizontal,
  X,
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import type { FormEvent } from 'react'
import { Toaster, toast } from 'sonner'
import { Brand, Button, IconButton, Modal, PageHeader, Picker, Problem } from '../components/ui'
import { GlobalForm } from './global-form'
import { configFile, configId, globalPages, pageFor, loadMemoryMounts, type GlobalTab, type MemoryMounts } from './model'
import {
  applyDraftBatch,
  applyDraftEdit,
  asRecord,
  copiedMemoryChanges,
  FILE_TYPE_NAMES,
  fileLabel,
  fileStem,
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
  PathPart,
} from './model'
import { TeamForm } from './team-form'
import type { TeamTab } from './team-form'
import { TemplateForm } from './template-form'
import { globalErrorTarget, teamErrorTarget } from './error-target'
import { RoleForm } from './role-form'
import { SkillLibrary } from './skill-library'
import { EngineCheck } from '../components/team-settings'
import { asString, asStringArray } from './model'
import { projectRoles, type Instance } from './roles'
import { RpcError } from '../protocol/connection'
import { configWritten, useData } from '../store'
import { themes, useTheme, type Theme } from '../theme'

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

function emptyDoc(file: string): EditorDoc {
  return { file, previous: null, text: '', data: {}, changes: [], raw: false, dirty: false }
}

export interface ReloadOutcome {
  generation: number
  ok: boolean
  broken_teams: { team: string; errors: string[] }[]
  error?: string
  restart_required?: string[]
}

function FileIcon({ kind }: { kind: FileKind }) {
  const Icon = { global: SlidersHorizontal, team: FolderKanban, blueprint: FileCode, template: FileText }[kind]
  return <Icon size={17} aria-hidden />
}

export interface ConfigTransport {
  request<T>(operation: string, params?: Record<string, unknown>): Promise<T>
  reload(): Promise<ReloadOutcome>
}

interface ConfigAppProps {
  embedded?: boolean
  nav?: React.ReactNode
  memory?: (team?: string) => void
  rules?: (id: string) => void
  rulesOpen?: boolean
  compact?: boolean
  hidden?: boolean
  route?: { id?: string; detail?: string; role?: string }
  project?: (team: string, member?: string) => void
  navigate?: (id: string, section: string, replace?: boolean) => boolean
  transport?: ConfigTransport
}

interface ConfigTab<Key extends string> {
  id: Key
  label: string
  count?: number
  changed?: boolean
  errors?: number
}

function ConfigTabs<Key extends string>({ scope, items, selected, disabled, select }: {
  scope: 'global' | 'team'
  items: ConfigTab<Key>[]
  selected: Key
  disabled: boolean
  select: (tab: Key) => boolean
}) {
  return <div className="tabs-list" role="tablist" data-scope={scope} aria-label={scope === 'global' ? '全局配置分组' : '项目组配置分组'}>
    {items.map((item, index) => (
      <button key={item.id} type="button" role="tab" id={`${scope}-tab-${item.id}`}
        aria-controls="fields" tabIndex={selected === item.id ? 0 : -1} disabled={disabled}
        aria-selected={selected === item.id} data-state={selected === item.id ? 'active' : 'inactive'}
        onClick={() => select(item.id)}
        onKeyDown={event => {
          const count = items.length
          const next = { ArrowLeft: (index + count - 1) % count, ArrowRight: (index + 1) % count,
            Home: 0, End: count - 1 }[event.key]
          if (next === undefined) return
          event.preventDefault()
          const tab = items[next].id
          if (select(tab)) document.getElementById(`${scope}-tab-${tab}`)?.focus()
        }}>
        {item.label}
        {item.count !== undefined && <span className="tab-count">{item.count}</span>}
        {item.changed && <span className="dirty-dot"><span className="sr-only">已修改</span></span>}
        {!!item.errors && <span className="text-danger"> {item.errors} 错误</span>}
      </button>
    ))}
  </div>
}

export default function ConfigApp({ nav, memory, embedded = false, route, transport, navigate, compact, hidden, project, rules, rulesOpen }: ConfigAppProps = {}) {
  const { theme, setTheme, resolved } = useTheme(!embedded)
  const request = transport?.request ?? api
  const reload = transport?.reload ?? (() => api<ReloadOutcome>('daemon/reload'))
  const configGeneration = useData((state) => state.configGeneration)
  const [showNav, setShowNav] = useState(false)
  const [fileQuery, setFileQuery] = useState('')
  const [busy, setBusy] = useState(false)
  const [pending, setPending] = useState(false)
  const [readVersion, setReadVersion] = useState(0)
  const [catalog, setCatalog] = useState<Catalog>({ version: '', directory: '', files: ['config.toml'], team_files: {} })
  const [globalSnapshot, setGlobalSnapshot] = useState<Record<string, unknown>>({})
  const [parentTeamSnapshot, setParentTeamSnapshot] = useState<Record<string, unknown>>({})
  const [doc, setDoc] = useState<EditorDoc>(() => emptyDoc('config.toml'))
  const [retryOpen, setRetryOpen] = useState(0)
  const section = route?.detail
  const readSection = () => {
    const value = section ?? new URLSearchParams(location.search).get('section')
    return value && Object.hasOwn(globalPages, value) ? value as GlobalTab : 'basic'
  }
  const [globalTab, selectGlobal] = useState<GlobalTab>(readSection)
  const [mounts, setMounts] = useState<MemoryMounts>()
  function setGlobalTab(tab: GlobalTab) {
    selectGlobal(tab)
    if (navigate) navigate('@global', tab)
    else {
      const url = new URL(location.href)
      url.searchParams.set('section',tab)
      if (url.href !== location.href) writeHistory(url)
    }
  }
  const [teamTab, setTeamTab] = useState<TeamTab>('basic')
  const [error, setError] = useState<string>()
  const [checkResult, setCheckResult] = useState<CheckResult | null>(null)
  const awaitingReload = useData(s => embedded && s.pendingConfigFiles.includes(doc.file))
  const seenGeneration = useRef(configGeneration)
  const [reloadOutcome, setReloadOutcome] = useState<ReloadOutcome | null>(null)
  const [saved, setSaved] = useState<Record<string, unknown>>({})
  const [collapsed, setCollapsed] = useState<Record<string, boolean>>({})
  const [focus, setFocus] = useState<string>()
  const [applied, setApplied] = useState<string>()
  const draft = useMemo(() => {
    let rendered: Promise<string> | undefined
    return () => {
      if (!doc.changes.length) return Promise.resolve(doc.text)
      rendered ??= request<DocResponse>('render', { text: doc.text, changes: doc.changes }).then(value => {
        if (value.error) throw new Error(value.error)
        return value.text
      }).catch(error => { rendered = undefined; throw error })
      return rendered
    }
  }, [request, doc.text, doc.changes])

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
  const fileNavRef = useRef<HTMLElement>(null)
  const closeNav = useCallback(() => {
    setShowNav(false)
    requestAnimationFrame(() => openNavRef.current?.focus())
  }, [])
  useEffect(() => {
    if (!showNav) return
    const nav = fileNavRef.current
    const target = nav?.querySelector<HTMLButtonElement>('[aria-current="page"]') ?? nav?.querySelector('input')
    target?.focus()
  }, [showNav])

  const teams = useMemo(() => Object.keys(catalog.team_files), [catalog.team_files])
  const kind = typeOfFile(doc.file)
  useEffect(() => {
    if (kind !== 'global' || globalTab !== 'memory') return
    let active = true
    setMounts(undefined)
    void loadMemoryMounts(catalog, file => request<DocResponse>('read', { file }))
      .then(result => { if (active) setMounts(result) })
    return () => { active = false }
  },[catalog,kind,globalTab,request,configGeneration])
  const writeHistory = useGuardedHistory(!embedded, () => {
    if (!formInputsValid()) return false
    selectGlobal(readSection())
    return true
  })
  useEffect(() => {
    if (embedded) selectGlobal(readSection())
  }, [section, embedded])
  useEffect(() => {
    function guard(event: Event) {
      const next = (event as CustomEvent<string | null>).detail
      const sameFile = typeof next === 'string' && configFile(next, catalog) === doc.file
      if (sameFile ? !formInputsValid() : !canLeave()) event.preventDefault()
    }
    window.addEventListener('banzi:leave-config',guard)
    return () => window.removeEventListener('banzi:leave-config',guard)
  })


  const scrollToTop = useCallback(() => {
    // 矮视口下滚动容器移到配置舞台，以便同时滚走页签。
    bodyRef.current?.closest('.stage')?.scrollTo(0, 0)
    bodyRef.current?.scrollTo(0, 0)
  }, [])

  useEffect(scrollToTop, [doc.file, doc.raw, globalTab, teamTab, scrollToTop])

  useEffect(() => {
    if (error || (checkResult && !checkResult.ok)) scrollToTop()
  }, [error, checkResult, scrollToTop])

  const operation = useRef(0)
  const run = useCallback(async (fn: () => Promise<void>, inDialog = false) => {
    const ticket = ++operation.current
    setBusy(true)
    if (!inDialog) setError(undefined)
    try {
      await fn()
    } catch (err) {
      if (ticket !== operation.current) return
      const msg = err instanceof Error ? err.message : String(err)
      if (inDialog) setNewError(msg)
      else {
        const blockers = err instanceof RpcError ? asStringArray(asRecord(err.data).blockers) : []
        setError([msg, ...blockers].join('。'))
      }
    } finally {
      if (ticket === operation.current) setBusy(false)
    }
  }, [])

  const loadIndex = useCallback(async () => {
    const ticket = operation.current
    const nextCatalog = await request<Catalog>('index')
    const globalDoc = await request<DocResponse>('read', { file: 'config.toml' })
    if (ticket !== operation.current) return nextCatalog
    setCatalog(nextCatalog)
    setGlobalSnapshot(asRecord(globalDoc.data))
    return nextCatalog
  }, [request])

  const installDoc = useCallback(
    (file: string, previous: string | null, res: DocResponse, dirty: boolean) => {
      setReadVersion(version => version + 1)
      setSaved(previous === null ? {} : asRecord(res.data))
      setApplied(undefined)
      setFocus(undefined)
      setCollapsed({})
      setReloadOutcome(null)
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
      const ticket = operation.current
      const res = await request<DocResponse>('read', { file })
      if (ticket !== operation.current) return
      const cat = latestCatalog ?? catalog
      if (typeOfFile(file) === 'template') {
        const owner = templateOwner(file)
        const teamFile = cat.team_files[owner]
        if (teamFile) {
          const teamDoc = await request<DocResponse>('read', { file: teamFile })
          if (ticket !== operation.current) return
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
    let current = true
    const fileFor = (cat: Catalog) => configFile(route?.id, cat)
    function activate() {
      if (compact || section === 'members') setTeamTab('members')
      else if (section === 'basic' || section === 'roots' || section === 'templates' || section === 'tools') setTeamTab(section)
      setFocus(route?.role)
    }
    if (readVersion && fileFor(catalog) === doc.file) {
      activate()
      return
    }
    // 跨文件切换已确认放弃旧草稿。读取失败时也不能操作上一份文件。
    setReadVersion(0)
    setDoc(emptyDoc(fileFor(catalog)))
    setCheckResult(null)
    setReloadOutcome(null)
    setApplied(undefined)
    void run(async () => {
      const cat = await loadIndex()
      if (!current) return
      const initial = fileFor(cat)
      if (initial !== 'config.toml' && !cat.files.includes(initial)) throw new Error('无法找到指定配置，请核对目录中的文件。')
      await openFile(initial, cat)
      if (current) activate()
    })
    return () => { current = false }
  }, [route?.id, section, route?.role, compact, retryOpen])

  useEffect(() => {
    if (!embedded || seenGeneration.current === configGeneration) return
    seenGeneration.current = configGeneration
    if (!readVersion || busy || doc.dirty || pendingField() || rulesOpen) return
    setReloadOutcome(null)
    void run(async () => {
      const cat = await loadIndex()
      await openFile(doc.file, cat)
    })
  }, [configGeneration, embedded, busy, doc.dirty, doc.file, loadIndex, openFile, run])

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
      if (hidden) return
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 's') {
        e.preventDefault()
        if (!newOpen && !showNav && !e.repeat) document.getElementById('save-file')?.click()
      }
      if (e.key === 'Escape' && !e.defaultPrevented && !newOpen && showNav) closeNav()
    }
    document.addEventListener('keydown', onKeyDown)
    return () => document.removeEventListener('keydown', onKeyDown)
  }, [closeNav, newOpen, showNav, hidden])

  function locateError(message: string) {
    if (!formInputsValid()) return
    if (doc.raw) {
      bodyRef.current?.querySelector('textarea')?.focus()
      return
    }
    const global = kind === 'global' ? globalErrorTarget(message) : undefined
    const team = kind === 'team' || kind === 'blueprint' ? teamErrorTarget(message) : undefined
    if (global) setGlobalTab(global.page)
    if (team && (!compact || team.page === 'members')) setTeamTab(team.page)
    const name = global?.name ?? team?.name ?? (kind === 'template' ? message.match(/示例 #\d+/)?.[0] : undefined)
    const index = team?.index
    const targetLabel = global?.label ?? team?.label
    requestAnimationFrame(() => {
      const cards = [...formRef.current?.querySelectorAll<HTMLElement>('.config-item-card') ?? []]
      const card = cards.find(c => {
        if (team?.program && c.dataset.programKind !== team.program) return false
        if (index !== undefined) return c.dataset.configIndex === String(index)
        const id = c.dataset.configName ?? c.querySelector('.config-item-summary strong')?.textContent
        return name !== undefined && id === name
      })
      if ((index !== undefined || name !== undefined) && !card) {
        // 磁盘校验结果可能来自不同版本的草稿。目标已不存在时回到对应页签。
        const tab = formRef.current?.getAttribute('aria-labelledby')
        if (tab) document.getElementById(tab)?.focus()
        return
      }
      const summary = card?.querySelector<HTMLButtonElement>('.config-item-summary')
      if (summary?.getAttribute('aria-expanded') === 'false') summary.click()
      requestAnimationFrame(() => {
        const container = card ?? formRef.current
        const field = [...container?.querySelectorAll<HTMLElement>('.field') ?? []].find(field => {
          const label = field.querySelector('.field-label')?.textContent
          return label && (targetLabel ? label === targetLabel : message.includes(label))
        })
        const input = (field ?? container)?.querySelector<HTMLElement>('input:enabled,textarea:enabled,[role=combobox]:enabled')
        input?.closest('details')?.setAttribute('open', '')
        input?.focus()
      })
    })
  }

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

  async function saveCurrentFile(): Promise<EditorDoc['data'] | undefined> {
    if (!doc.raw && !formInputsValid()) return
    if (!doc.raw && (kind === 'team' || kind === 'blueprint') && !String(asRecord(doc.data.repo).url ?? '').trim()) {
      if (!compact) setTeamTab('roots')
      setError('请在项目设置中填写受管仓库地址。')
      requestAnimationFrame(() => formRef.current?.querySelector<HTMLInputElement>('input')?.focus())
      return
    }
    const res = await request<DocResponse>('save', {
      file: doc.file,
      previous: doc.previous,
      text: doc.text,
      changes: doc.changes,
    })
    const savedData = asRecord(res.data)
    setSaved(savedData)
    setApplied(undefined)
    const keepRaw = doc.raw
    setDoc({
      file: doc.file,
      previous: res.text,
      text: res.text,
      data: savedData,
      changes: [],
      raw: keepRaw,
      dirty: false,
    })
    setError(undefined)
    setCheckResult(rolePage && res.check?.ok ? null : res.check ?? null)
    if (embedded) configWritten(doc.file)
    setReloadOutcome(null)
    if (res.check && !res.check.ok) toast.warning('文件已写入，磁盘配置仍有错误')
    else if (!rolePage) toast.success('已保存 ' + doc.file)
    await loadIndex()
    return savedData
  }

  function handleSave() {
    void run(async () => { await saveCurrentFile() })
  }

  async function reloadSaved(data: EditorDoc['data']) {
    const result = await reload()
    setReloadOutcome(result)
    await loadIndex()
    const name = kind === 'team' ? asString(data.name) : ''
    const broken = result.broken_teams.find(item => item.team === name)
    if (!result.ok || broken) {
      toast.error(broken ? '文件已保存，本组配置异常' : result.error ?? '配置重载失败')
      return
    }
    if (name && teamTab === 'members') {
      const results = await Promise.allSettled(projectRoles(data).map(role =>
        request<Instance[]>('instances', { team: name, member: role.id })))
      const pending = results.reduce((n, item) => n + (item.status === 'fulfilled' ? item.value.filter(row => row.needs_reload).length : 0), 0)
      setApplied('已写盘并重读，新会话将使用最新配置。' + pending + ' 个实例待重载。' +
        (results.some(item => item.status === 'rejected') ? '部分实例状态未确认，请刷新核对。' : ''))
    }
    if (!rolePage) toast.success('已重载配置 v' + result.generation)
  }

  function handleReload() {
    if (doc.dirty || pending || pendingField()) {
      toast.warning('请先保存当前文件，再重载已保存配置。')
      return
    }
    void run(() => reloadSaved(doc.data))
  }

  function handleSaveAndReload() {
    if (rolePage && doc.dirty) {
      const other = [...new Set(doc.changes.map(change => String(change.path[0]))
        .filter(field => !['members', 'superagent', 'memory_curator'].includes(field)))]
      if (other.length && !window.confirm('还会一并保存以下项目设置，是否继续？\n' + other.join('、'))) return
      if (!doc.changes.length && !window.confirm('本次将保存包含源码编辑的完整项目文件，是否继续？')) return
    }
    void run(async () => {
      const savedData = await saveCurrentFile()
      if (savedData) {
        try { await reloadSaved(savedData) }
        catch (err) { setError('文件已写盘，未能确认服务重读结果。' + String(err)) }
      }
    })
  }

  function handleReread() {
    if (!readVersion) {
      setRetryOpen(n => n + 1)
      return
    }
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
      scrollToTop()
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
      const ticket = operation.current
      let base = ''
      const changes: ConfigChange[] = []
      if (newKind === 'template') {
        base = `id = ${tomlLiteral(name)}\ntitle = ${tomlLiteral(newTitle.trim() || name)}\nprompt = ""\n`
        const teamFile = catalog.team_files[parent]
        if (teamFile) {
          const teamDoc = await request<DocResponse>('read', { file: teamFile })
          if (ticket !== operation.current) return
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
        if (!source) changes.push({ path: ['superagent'], literal: tomlLiteral({ engine: Object.keys(asRecord(globalSnapshot.engines))[0] || '' }) })
        changes.push({ path: ['name'], literal: tomlLiteral(name) })
      }
      const rendered = await request<DocResponse>('render', { text: base, changes })
      if (rendered.error) throw new Error(rendered.error)
      setNewOpen(false)
      if (ticket !== operation.current) return
      installDoc(file, null, rendered, true)
      if (newKind === 'team' || newKind === 'blueprint') setTeamTab('basic')
      setFileQuery('')
      if (showNav) closeNav()
    }, true)
  }

  const allFiles = useMemo(() => readVersion ? [...new Set([...catalog.files, doc.file])] : catalog.files, [catalog.files, doc.file, readVersion])
  const query = fileQuery.trim().toLowerCase()
  const visibleFiles = query ? allFiles.filter(file => file.toLowerCase().includes(query)) : allFiles
  const copySources = useMemo(
    () => [
      { value: '__blank__', label: '空白配置' },
      ...catalog.files
        .filter((f) => ['team', 'blueprint'].includes(typeOfFile(f)))
        .map((f) => ({ value: f, label: `${FILE_TYPE_NAMES[typeOfFile(f)]} · ${fileStem(f)}` })),
    ],
    [catalog.files],
  )

  const counts: Partial<Record<GlobalTab, number>> = {
    engines: Object.keys(asRecord(doc.data.engines)).length,
    skills: Object.keys(asRecord(doc.data.skill_sources)).length,
    mcp: Object.keys(asRecord(doc.data.mcp)).length,
    memory: Object.keys(asRecord(asRecord(doc.data.memory).blocks)).length,
  }
  const errorTabs = checkResult?.errors.map(message => globalErrorTarget(message).page)
  const globalTabItems = (Object.keys(globalPages) as GlobalTab[]).map(id => ({
    id, label: globalPages[id], count: counts[id],
    changed: doc.changes.some(change => pageFor(String(change.path[0])) === id),
    errors: errorTabs?.filter(page => page === id).length,
  }))
  const teamTabItems: ConfigTab<TeamTab>[] = [
    { id: 'basic', label: '基本与记忆' },
    { id: 'roots', label: '仓库与外部目录', count: Object.keys(asRecord(doc.data.roots)).length },
    { id: 'members', label: '角色管理', count: projectRoles(doc.data).length },
    {
      id: 'tools',
      label: '命令工具与钩子',
      count: (Array.isArray(doc.data.tools) ? doc.data.tools.length : 0) + (Array.isArray(doc.data.hooks) ? doc.data.hooks.length : 0),
    },
    {
      id: 'templates',
      label: '内嵌模板',
      count: Array.isArray(doc.data.templates) ? doc.data.templates.length : 0,
    },
  ]

  // 使用已登记的文件归属，避免将未保存的标识带入工作台。
  const owner = teams.find(name => catalog.team_files[name] === doc.file)
  const rolePage = embedded && !doc.raw && kind === 'team' && teamTab === 'members'
  function selectFile(file: string) {
    if (file === doc.file) {
      if (!readVersion) setRetryOpen(n => n + 1)
      if (showNav) closeNav()
      return
    }
    if (navigate) {
      // 路由统一执行放弃草稿确认，返回项目规则时仍能恢复同一份文件和页签。
      if (navigate(configId(file, catalog), file === 'config.toml' ? globalTab : 'basic') && showNav) closeNav()
    } else if (canLeave()) {
      void run(async () => {
        await openFile(file)
        if (typeOfFile(file) === 'team' || typeOfFile(file) === 'blueprint') setTeamTab('basic')
        if (showNav) closeNav()
      })
    }
  }

  function chooseTeamTab(tab: TeamTab) {
    if (!formInputsValid()) return false
    if (!compact && navigate && catalog.files.includes(doc.file)) {
      return navigate(configId(doc.file, catalog), tab, true)
    }
    setTeamTab(tab)
    return true
  }

  function showRole(team: string, member: string) {
    if (team === owner) {
      if (formInputsValid()) { setTeamTab('members'); setFocus(member) }
    } else if (project) project(team, member)
    else if (canLeave() && catalog.team_files[team]) void run(async () => {
      await openFile(catalog.team_files[team])
      setTeamTab('members')
      setFocus(member)
    })
  }
  const memoryLink = memory && (kind === 'global' || owner) && (
    <Button disabled={busy} onClick={() => memory(owner)}>
      <BookOpen size={16} aria-hidden />{owner ? '打开本组记忆工作台' : '打开记忆工作台'}
    </Button>
  )
  const modified = !!readVersion && (doc.dirty || pending || doc.previous === null)
  const activeVersion = reloadOutcome?.ok ? reloadOutcome.generation : configGeneration
  const broken = useData(s => s.teams.find(t => t.name === owner)?.ok === false) ||
    reloadOutcome?.broken_teams.some(item => item.team === owner)
  const statusText = !readVersion ? busy ? '正在读取' : '未读取' : pending ? '输入未完成' : doc.dirty ? '有未保存修改' : doc.previous === null ? '新文件'
    : awaitingReload ? '已保存 · 服务尚未读取' : broken ? '配置异常' : embedded && reloadOutcome?.ok && activeVersion ? `已生效 · v${activeVersion}` : '已保存'
  const statusTone = pending || doc.dirty || awaitingReload || broken ? 'warning' : doc.previous === null ? 'brand' : 'success'
  const pageTitle = !readVersion ? '配置文件' : kind === 'global' ? '全局配置' : `${FILE_TYPE_NAMES[kind]} · ${fileStem(doc.file)}`

  return (
    <div className="config-workspace" data-embedded={embedded} data-compact={compact} hidden={hidden}
      role={compact ? 'tabpanel' : undefined} id={compact ? 'roles-panel' : undefined} aria-labelledby={compact ? 'roles-tab' : undefined}>
      <div className={`config-shell ${showNav ? 'show-nav' : ''}`}>
        {!compact && <aside id="file-nav" ref={fileNavRef} className="sidebar" aria-label="配置导航">
        <div className="sidebar-brand row spread">
          {embedded ? <h2>配置文件</h2> : <Brand />}
          <Button variant="outline" onClick={openNewModal} disabled={busy}>
            <Plus size={15} /> 新建
          </Button>
        </div>
        <div className="config-search">
          <Search size={16} aria-hidden />
          <input type="search" aria-controls="files" aria-label="筛选配置文件" placeholder="筛选配置文件" value={fileQuery}
            onChange={e => setFileQuery(e.target.value)}
            onKeyDown={e => {
              if (e.key === 'Escape' && fileQuery) {
                e.preventDefault()
                setFileQuery('')
              }
            }} />
        </div>
        <nav id="files" className="sidebar-scroll stack" aria-label="配置文件">
          {!visibleFiles.length && <small className="muted" role="status">没有匹配的配置文件</small>}
          {(['global', 'team', 'blueprint', 'template'] as const).map((groupKind) => {
            const files = visibleFiles.filter((f) => typeOfFile(f) === groupKind)
            if (!files.length) return null
            return (
              <div key={groupKind} className="sidebar-section stack" data-kind={groupKind}>
                <h2 className="row spread">{FILE_TYPE_NAMES[groupKind]}<span>{files.length}</span></h2>
                {files.map((file) => (
                  <button
                    key={file}
                    type="button"
                    className="nav-row"
                    title={file}
                    aria-current={file === doc.file ? 'page' : undefined}
                    disabled={busy}
                    onClick={() => selectFile(file)}
                  >
                    <FileIcon kind={groupKind} />
                    <span className="file-label">{fileLabel(file)}</span>
                    {file === doc.file && (doc.dirty || pending) && <span className="right dirty-dot"><span className="sr-only">未保存</span></span>}
                  </button>
                ))}
              </div>
            )
          })}
        </nav>
        <footer className="sidebar-foot stack">
          <div className="config-directory stack">
            <small className="muted">配置目录</small>
            {!embedded && catalog.version && <small className="muted">banzi {catalog.version}</small>}
            <code id="directory">{catalog.directory}</code>
          </div>
          {!embedded && <div className="theme-picker row">
            <Monitor size={15} aria-hidden />
            <Picker
              label="主题"
              value={theme}
              options={themes}
              change={(v) => setTheme(v as Theme)}
            />
          </div>}
        </footer>
      </aside>}

      <section className="stage">
        {compact && !doc.raw ? <div className="row spread wrap role-actions">
          <span className={'badge ' + statusTone} role="status">{statusText}</span>
          <div className="row wrap">
            <Button onClick={handleReread} disabled={busy}>重读文件</Button>
            <Button id="save-file" variant="primary" disabled={busy || !modified || !readVersion} onClick={handleSaveAndReload}>
              <Save size={15} />保存角色</Button>
          </div>
        </div> : <PageHeader className="config-header">
          {nav}
          <IconButton ref={openNavRef} label={embedded ? '打开配置导航' : '打开导航'} className="config-nav-toggle"
            aria-controls="file-nav" aria-expanded={showNav} onClick={() => setShowNav(true)}>
            {embedded ? <FolderKanban size={19} /> : <Menu size={19} />}
          </IconButton>
          <div className="stack config-page-heading">
            <div className="row wrap">
              <h1 id="title" title={doc.file}>{pageTitle}</h1>
              <span id="status" className={`badge ${statusTone}`} role="status">
                {statusText}
              </span>
            </div>
          </div>
          <div className="row config-actions">
            {!!readVersion && rules && owner && <Button disabled={busy} onClick={() => rules(owner)}>项目规则</Button>}
            <Button variant="ghost" aria-label="重读文件" title="从磁盘重读" onClick={handleReread} disabled={busy}>
              <RefreshCw size={15} /> <span>重读文件</span>
            </Button>
            <Button variant="ghost" aria-label="检查配置" title="检查磁盘配置" onClick={handleCheck} disabled={busy || !readVersion}>
              <ShieldCheck size={15} /> <span>检查配置</span>
            </Button>
            {(!embedded || (modified && !rolePage)) && <Button id="save-file" variant={embedded ? 'outline' : 'primary'}
              aria-keyshortcuts="Control+S Meta+S" title="保存文件（⌘S / Ctrl+S）"
              onClick={handleSave} disabled={busy || !modified}>
              <Save size={15} />{embedded ? '仅保存' : '保存'}
            </Button>}
            {embedded && (modified ?
              <Button id={rolePage ? 'save-file' : undefined} variant="primary" onClick={handleSaveAndReload} disabled={busy}>{rolePage ? '保存角色' : '保存并生效'}</Button> :
              <Button onClick={handleReload} disabled={busy || !readVersion}>重读配置</Button>)}
          </div>
        </PageHeader>}

        {embedded && reloadOutcome && (!reloadOutcome.ok || reloadOutcome.broken_teams.length > 0 ||
          !!reloadOutcome.restart_required?.length) && <div className="config-reload-state">
          <div className={`notice validation-banner ${reloadOutcome.ok ? '' : 'failed'}`} role="status">
            <AlertTriangle size={17} aria-hidden />
            <div className="min-zero">
              <strong>{reloadOutcome.ok ? `已加载配置 v${reloadOutcome.generation}` : '配置重载失败，服务仍使用重载前的配置'}</strong>
              {reloadOutcome.error && <p>{reloadOutcome.error}</p>}
              {!!reloadOutcome.broken_teams.length && <div className="stack config-broken-teams">
                <p>有 {reloadOutcome.broken_teams.length} 个项目组配置需要修复。</p>
                <ul>
                  {reloadOutcome.broken_teams.map((item) => (
                    <li key={item.team}>
                      <strong>{item.team}</strong>
                      <Button onClick={() => {
                        if (item.team === owner) locateError(item.errors[0] ?? '')
                        else selectFile(configFile(item.team, catalog))
                      }}>修复配置</Button>
                      <ul>{item.errors.map((message, index) => <li key={`${item.team}-${index}`}>{message}</li>)}</ul>
                    </li>
                  ))}
                </ul>
              </div>}
              {!!reloadOutcome.restart_required?.length && <p>修改了 {reloadOutcome.restart_required.join('、')}，需要重启 daemon。</p>}
            </div>
          </div>
        </div>}

        {!!readVersion && (!compact || doc.raw) && <div className="tabs-bar row spread wrap config-tabs-bar">
          {!doc.raw && kind === 'global' && (
            <ConfigTabs scope="global" items={globalTabItems} selected={globalTab} disabled={busy}
              select={tab => {
                if (!formInputsValid()) return false
                setGlobalTab(tab)
                return true
              }} />
          )}
          {!doc.raw && (kind === 'team' || kind === 'blueprint') && (
            <ConfigTabs scope="team" items={teamTabItems} selected={teamTab} disabled={busy}
              select={chooseTeamTab} />
          )}
          {!doc.raw && kind === 'template' && (
            <span className="muted small">独立任务模板表单</span>
          )}
          {doc.raw && <span className="muted small">直接编辑 TOML 源码（保留注释与格式）</span>}

          {(pending || error || !!checkResult?.errors.length) && <Button onClick={() => locateError(error || checkResult?.errors[0] || '')}>定位首个错误</Button>}
          <div className="segmented right" role="group" aria-label="编辑方式">
            <button type="button" aria-pressed={!doc.raw} disabled={busy} onClick={switchToForm}>
              表单编辑
            </button>
            <button type="button" aria-pressed={doc.raw} disabled={busy} onClick={switchToRaw}>
              TOML 源码
            </button>
          </div>
        </div>}

        <div className="page-body stack" ref={bodyRef}>
          <div className="stack config-body">
            <Problem message={error} />
            {applied && !doc.dirty && !broken && !awaitingReload && <p className="notice validation-banner" role="status">{applied}</p>}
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
                  {checkResult.errors.map((message, i) => <p key={i}>{message}
                    <Button disabled={busy} onClick={() => locateError(message)}>定位错误</Button>
                  </p>)}
                  {checkResult.ok && !doc.dirty && !pending && kind !== 'blueprint' && !embedded &&
                    <p>在运行中的服务上执行 <code>banzi reload</code>。修改监听地址或套接字后请重启服务。</p>}
                  {checkResult.ok && !doc.dirty && !pending && kind === 'blueprint' &&
                    <p>项目组模板仅用于新建项目组，不会改变正在运行的项目组。</p>}
                </div>
                <IconButton label="关闭检查结果" onClick={() => setCheckResult(null)}><X size={15} /></IconButton>
              </section>
            )}
            {!readVersion ? (busy && <p role="status">正在读取配置…</p>) : doc.raw ? (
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
                role={kind === 'template' || compact ? undefined : 'tabpanel'}
                aria-labelledby={compact ? undefined : kind === 'global' ? `global-tab-${globalTab}` : kind === 'template' ? undefined : `team-tab-${teamTab}`}
                onInput={() => { setCheckResult(null); queueMicrotask(() => setPending(!!pendingField())) }}
                onClickCapture={event => {
                  if ((event.target as Element).closest('.config-item-summary[aria-expanded=true], [data-collapse-all=true]') && pendingField() && !formInputsValid()) {
                    event.stopPropagation()
                  }
                }}>
                {kind === 'global' && globalTab === 'basic' && !Object.keys(asRecord(doc.data.engines)).length && (
                  <div className="card setup-guide row wrap">
                    <div className="min-zero">
                      <strong>配置第一个项目组</strong>
                      <p className="muted small">登记引擎并保存全局配置，在配置文件目录中点击「新建」，为项目配置角色。</p>
                    </div>
                    <div className="row wrap">
                      <Button onClick={() => formInputsValid() && setGlobalTab('engines')}>登记引擎</Button>
                    </div>
                  </div>
                )}
                {embedded && kind === 'global' && globalTab === 'engines' && <EngineCheck />}
                {kind === 'global' && globalTab === 'memory' && !!mounts?.errors.length &&
                  <section className="notice warning stack" role="status">
                    <strong>部分项目组挂载读取失败</strong>
                    <p>共享块可能还有其他挂载组，请修复后再核对。</p>
                    {mounts.errors.map(({file, message}) => <div className="row wrap" key={file}>
                      <code>{file}</code><span>{message}</span>
                      <Button disabled={busy} onClick={() => selectFile(file)}>查看配置</Button>
                    </div>)}
                    <Button disabled={busy} onClick={() => void run(async () => { await loadIndex() })}>重新读取挂载</Button>
                  </section>}
                {kind === 'global' && (
                  <GlobalForm
                    memoryLink={memoryLink}
                    mounts={mounts?.blocks}
                    configure={name => selectFile(catalog.team_files[name])}
                    tab={globalTab}
                    data={doc.data}
                    library={<SkillLibrary locked={modified || awaitingReload} request={request} online={embedded} showRole={showRole} />}
                    onChange={handleChange}
                    onBatchChange={handleBatchChange}
                  />
                )}
                {(kind === 'team' || kind === 'blueprint') && (
                  <TeamForm
                    roles={<RoleForm saved={saved} team={owner ?? ''} data={doc.data} global={globalSnapshot}
                      files={catalog.team_files} dirty={doc.dirty} pendingReload={awaitingReload} draft={draft} request={request}
                      online={embedded} showRole={showRole} rules={rules && owner ? () => rules(owner) : undefined}
                      collapsed={collapsed} setCollapsed={setCollapsed} focus={focus}
                      onChange={handleChange} onBatchChange={handleBatchChange} />}
                    memoryLink={memoryLink}
                    tab={teamTab}
                    navigate={chooseTeamTab}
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
          <Button variant="outline" onClick={closeNav}>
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
