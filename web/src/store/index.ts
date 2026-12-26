import { mergeTaskAttention } from '../protocol/attention'
export { pendingPermission } from '../protocol/attention'
import { create } from 'zustand'
import { Connection, RpcError, initialCredentials, saveCredentials, socketUrl } from '../protocol/connection'
import type { ConnectionStatus, Credentials } from '../protocol/connection'
import { applyFrames, emptyTranscript, prependHistory } from '../protocol/transcript'
import type { Transcript } from '../protocol/transcript'
import type { Attention, Board, History, Session, SessionEvent, Settings, TaskTree, Team, TurnNotice } from '../protocol/types'

interface SessionView {
  info?: Session
  stream: Transcript
  before: number | null
  turnNotice?: TurnNotice
  loaded?: boolean
}

interface RemoteData {
  connection: ConnectionStatus
  generation: number
  configGeneration: number
  pendingConfigFiles: string[]
  board?: Board
  boardSyncedAt?: number
  teams: Team[]
  attention: Record<string, Attention>
  visibleAttention: Attention[]
  attentionLoaded: boolean
  tasks: Record<string, TaskTree>
  sessions: Record<string, SessionView>
  direct: Record<string, Session>
  moreDirect: boolean
  errors: Record<string, string>
}

const emptyData = {
  board: undefined, boardSyncedAt: undefined, teams: [], attention: {}, visibleAttention: [], attentionLoaded: false, tasks: {}, sessions: {}, configGeneration: 0, pendingConfigFiles: [],
  direct: {}, moreDirect: false, errors: {},
}
export const useData = create<RemoteData>(() => ({ ...emptyData, generation: 0, configGeneration: 0, connection: { phase: 'login' } }))
const set = useData.setState
const get = useData.getState

// 「仅保存」跨页面保留提示。全局重读失败时，运行配置没有变化。
export function configWritten(file: string) {
  set(state => ({ pendingConfigFiles: [...new Set([...state.pendingConfigFiles, file])] }))
}

interface Subscription {
  version: number
  readers: number
  syncing: boolean
  changed: boolean
  attentionQueue: (Attention & { cursor: number })[]
  sessionQueue: SessionEvent[]
  turn?: TurnNotice
  frame?: number
}

const subscriptions = new Map<string, Subscription>()
let attentionCursor: number | undefined
let attentionTimer: ReturnType<typeof setTimeout> | undefined
const ATTENTION_RETENTION = 120_000
let lastServer: string | undefined
let epoch = 0
let pageVersion = 0
let directBefore: string | undefined

function setError(key: string, error?: unknown) {
  set(s => ({ errors: { ...s.errors, [key]: error instanceof Error ? error.message : '' } }))
}

const connection = new Connection(
  socketUrl(location.origin),
  (status) => {
    set({ connection: status })
    if (status.phase !== 'ready') {
      epoch++
      return
    }
    const server = status.hello!.server_id
    if (lastServer !== server) {
      lastServer = server
      attentionCursor = undefined
      clearTimeout(attentionTimer)
      directBefore = undefined
      set(s => ({ ...emptyData, generation: s.generation + 1 }))
    }
    for (const [key, sub] of subscriptions) void synchronize(key, sub)
    void refreshTeams()
    void loadDirect()
  },
  notice,
)

export function startConnection() {
  const { credentials, error } = initialCredentials()
  openResource('board')
  openResource('attention')
  if (credentials) connection.connect(credentials)
  else if (error) set({ connection: { phase: 'login', error } })

  window.addEventListener('online', () => connection.retryAfterNetworkChange())
  document.addEventListener('visibilitychange', () => { if (!document.hidden) connection.retryAfterNetworkChange() })
}

export function connect(credentials: Credentials) {
  connection.connect(credentials)
}

export function retry() { connection.retry(true) }

export function signOut() {
  connection.disconnect()
  saveCredentials()
  lastServer = undefined
  attentionCursor = undefined
  clearTimeout(attentionTimer)
  directBefore = undefined
  set(s => ({ ...emptyData, generation: s.generation + 1 }))
}

export function rpc<T>(method: string, params?: object) {
  return connection.call<T>(method, params)
}

// 网关按连接顺序处理请求。限制大读取的并发，给审批和消息留出响应空间。
const readQueue: (() => void)[] = []
let activeReads = 0

function drainReads() {
  while (activeReads < 3 && readQueue.length) readQueue.shift()!()
}

export function readRemote<T>(method: 'workspace/browse' | 'files/read' | 'tasks/worktree_changes' | 'tasks/worktree_status' | 'teams/worktrees' | 'teams/tools', params: object, signal?: AbortSignal) {
  const current = epoch
  return new Promise<T>((resolve, reject) => {
    readQueue.push(() => {
      if (signal?.aborted || current !== epoch) {
        reject(new Error('读取已中止'))
        return
      }
      activeReads++
      void rpc<T>(method, params).then(resolve, reject).finally(() => {
        activeReads--
        drainReads()
      })
    })
    drainReads()
  })
}

export async function refreshTeams() {
  const current = epoch
  try {
    const teams = await rpc<Team[]>('teams/list')
    if (current === epoch) {
      set({ teams })
      setError('teams')
    }
  } catch (error) {
    if (current === epoch) setError('teams', error)
  }
}

export async function loadDirect(older = false) {
  const current = epoch
  const version = ++pageVersion
  try {
    // sessions/list 的 task 缺省会返回全部会话，按原始页末 ID 向前翻页。
    const result = await rpc<Session[]>('sessions/list', { limit: 100, before: older ? directBefore : undefined })
    if (current !== epoch || pageVersion !== version) return
    directBefore = result.at(-1)?.id
    set(s => ({
      direct: {
        ...s.direct,
        ...Object.fromEntries(result.filter(item => item.role === 'direct' && (s.direct[item.id]?.updated_at ?? '') <= item.updated_at).map(item => [item.id, item])),
      },
      moreDirect: result.length === 100,
    }))
    setError('direct')
  } catch (error) {
    if (current === epoch && pageVersion === version) setError('direct', error)
  }
}

export function openResource(key: string) {
  let sub = subscriptions.get(key)
  if (!sub) {
    sub = { version: 0, readers: 0, syncing: false, changed: false, attentionQueue: [], sessionQueue: [] }
    subscriptions.set(key, sub)
    if (get().connection.phase === 'ready') void synchronize(key, sub)
  }
  sub.readers++
  return () => {
    if (--sub.readers > 0) return
    subscriptions.delete(key)
    if (sub.frame !== undefined) cancelAnimationFrame(sub.frame)
    if (get().connection.phase === 'ready') void rpc('unsubscribe', { resource: key }).catch(() => {})
  }
}

export function reloadResource(key: string) {
  const sub = subscriptions.get(key)
  if (sub && get().connection.phase === 'ready') void synchronize(key, sub)
}

function sessionState(id: string): SessionView {
  return get().sessions[id] ?? { stream: emptyTranscript, before: null }
}

function updateSession(id: string, view: SessionView) {
  set(s => ({ sessions: { ...s.sessions, [id]: view } }))
}

function cursorFor(key: string, id: string) {
  if (key === 'attention') return attentionCursor
  if (key === 'board') return get().board?.cursor
  if (key.startsWith('task:')) return get().tasks[id]?.cursor
  const view = get().sessions[id]
  return view?.loaded ? view.stream.cursor : undefined
}

async function synchronize(key: string, sub: Subscription) {
  const version = ++sub.version
  const current = epoch
  const valid = () => current === epoch && subscriptions.get(key) === sub && sub.version === version
  const [kind, id] = key.split(':')
  sub.syncing = true
  sub.changed = false
  sub.attentionQueue = []
  sub.sessionQueue = []
  sub.turn = undefined
  if (sub.frame !== undefined) cancelAnimationFrame(sub.frame)
  sub.frame = undefined
  let cursor = cursorFor(key, id)
  try {
    const subscribe = () => rpc<{ cursor: number }>('subscribe', { resource: key, cursor })
    let result
    try {
      result = await subscribe()
    } catch (error) {
      if (!valid()) return
      if (cursor === undefined || !(error instanceof RpcError) || error.code !== -32602) throw error
      cursor = undefined
      if (kind === 'attention') attentionCursor = undefined
      result = await subscribe()
    }
    if (!valid()) return
    if (kind === 'attention') {
      const snapshot = await rpc<Attention[]>('attention/list')
      if (!valid()) return
      const retained = Object.values(get().attention).filter(item => item.resolution)
      const attention = Object.fromEntries([...snapshot, ...retained].map(item => [item.id, item]))
      set({ attention, visibleAttention: visibleAttention(attention), attentionLoaded: true })
      attentionCursor = cursor ?? result.cursor
      for (const item of sub.attentionQueue) receiveAttention(item)
    } else if (kind === 'board' || kind === 'task') {
      await refreshSummary(key, sub, valid)
      if (!valid()) return
    } else {
      const info = await rpc<Session>('sessions/get', { session: id })
      if (!valid()) return
      let view = sessionState(id)
      if (cursor === undefined || !view.info) {
        const page = await rpc<History>('sessions/history', { session: id, limit: 50 })
        if (!valid()) return
        const stream = applyFrames(emptyTranscript, page.entries, true)
        // 历史是已合并快照，重新应用其中已覆盖的增量会重复追加文本。
        view = { stream: { ...stream, cursor: Math.max(info.last_seq, stream.cursor) }, before: page.before }
      }
      const latestInfo = sessionState(id).info
      const session = { ...info, ...(latestInfo && latestInfo.updated_at > info.updated_at ? latestInfo : {}) }
      const settings = sub.sessionQueue.filter(f => f.seq > info.last_seq).reduce(mergeSettings, session.settings)
      const turn = sub.turn as TurnNotice | undefined
      updateSession(id, {
        ...view, loaded: true, info: { ...session, settings, turn: turn?.state ?? session.turn },
        turnNotice: turn,
        stream: applyFrames(view.stream, sub.sessionQueue),
      })
    }
    setError(key)
  } catch (error) {
    if (valid()) setError(key, error)
  } finally {
    if (valid()) {
      sub.syncing = false
      sub.sessionQueue = []
      sub.attentionQueue = []
      if (sub.changed) queueSummary(key, sub)
    }
  }
}

async function refreshSummary(key: string, sub: Subscription, valid: () => boolean) {
  const id = key.slice(5)
  sub.changed = false
  if (key === 'board') {
    const board = await rpc<Board>('board/get')
    if (valid()) {
      const previous = get().board
      set({ board, boardSyncedAt: Date.now(), ...mergeTrees(board.running) })
      if (previous && previous.teams.join('\0') !== board.teams.join('\0')) void refreshTeams()
    }
  } else {
    const task = await rpc<TaskTree>('tasks/get', { task: id })
    if (valid()) set(s => ({ tasks: { ...s.tasks, [id]: task }, ...mergeTrees([task]) }))
  }
}

function queueSummary(key: string, sub: Subscription) {
  sub.changed = true
  if (sub.syncing || sub.frame !== undefined) return
  const current = epoch
  const version = sub.version
  const valid = () => current === epoch && sub.version === version && subscriptions.get(key) === sub
  sub.frame = requestAnimationFrame(async () => {
    sub.frame = undefined
    if (!valid()) return
    sub.syncing = true
    try {
      await refreshSummary(key, sub, valid)
      if (valid()) setError(key)
    } catch (error) {
      if (valid()) setError(key, error)
    } finally {
      if (valid()) {
        sub.syncing = false
        if (sub.changed) queueSummary(key, sub)
      }
    }
  })
}

function mergeTrees(trees: TaskTree[]) {
  const attention = mergeTaskAttention(get().attention, trees)
  return { attention, visibleAttention: visibleAttention(attention) }
}

function visibleAttention(attention: Record<string, Attention>) {
  clearTimeout(attentionTimer)
  const now = Date.now()
  let nextExpiry = Infinity
  const items = Object.values(attention).filter(item => {
    if (!item.resolution) return true
    const expiry = Date.parse(item.resolution.at) + ATTENTION_RETENTION
    if (!(expiry > now)) return false
    nextExpiry = Math.min(nextExpiry, expiry)
    return true
  })
  if (Number.isFinite(nextExpiry)) {
    attentionTimer = setTimeout(() => {
      set({ visibleAttention: visibleAttention(get().attention) })
    }, Math.min(nextExpiry - now, ATTENTION_RETENTION))
  }
  return items
}

export function rememberAttention(item: Attention) {
  const previous = get().attention
  if (previous[item.id]?.resolution && !item.resolution) return
  const attention = { ...previous, [item.id]: item }
  set({ attention, visibleAttention: visibleAttention(attention) })
}

function receiveAttention(item: Attention & { cursor: number }) {
  if (item.cursor <= (attentionCursor ?? -1)) return
  attentionCursor = item.cursor
  rememberAttention(item)
}

function mergeSettings(settings: Settings, { event }: SessionEvent): Settings {
  if (event.type !== 'settings_changed') return settings
  const { type: _, ...changes } = event
  return { ...settings, ...changes }
}

function updateSessionMetadata(info: Session, frames: SessionEvent[], turn?: TurnNotice) {
  const settings = frames.reduce(mergeSettings, info.settings)
  if (!turn && settings === info.settings) return info
  return { ...info, turn: turn?.state ?? info.turn, settings }
}

function queueSession(id: string, sub: Subscription) {
  if (sub.syncing || sub.frame !== undefined) return
  const current = epoch
  sub.frame = requestAnimationFrame(() => {
    sub.frame = undefined
    if (current !== epoch || subscriptions.get(`session:${id}`) !== sub) return
    const view = sessionState(id)
    const frames = sub.sessionQueue.filter(frame => frame.seq > view.stream.cursor)
    sub.sessionQueue = []
    const turn = sub.turn
    sub.turn = undefined
    const info = view.info
    updateSession(id, {
      ...view,
      info: info && updateSessionMetadata(info, frames, turn),
      stream: frames.length ? applyFrames(view.stream, frames) : view.stream,
      turnNotice: turn ?? view.turnNotice,
    })
  })
}

// 管理员没有通用会话页和历史接口。只在工作台可见时按本组的当前会话续订。
const curatorListeners = new Map<string, (event: SessionEvent | TurnNotice) => void>()
export function watchCurator(team: string, session: string, cursor: number,
  receive: (event: SessionEvent | TurnNotice) => void, failed: (error: unknown, resetCursor: boolean) => void) {
  const resource = `memory_curator:${team}:${session}`
  curatorListeners.set(session, receive)
  const release = () => {
    if (curatorListeners.get(session) !== receive) return
    curatorListeners.delete(session)
    if (get().connection.phase === 'ready') void rpc('unsubscribe', { resource }).catch(() => {})
  }
  void rpc('subscribe', { resource, cursor }).catch(error => {
    if (curatorListeners.get(session) !== receive) return
    release()
    failed(error, cursor > 0 && error instanceof RpcError && error.code === -32602)
  })
  return release
}

function notice(method: string, params: unknown) {
  if (!params || typeof params !== 'object') return
  if (method === 'daemon/config_changed') {
    const { generation, ok } = params as { generation?: unknown; ok?: boolean }
    if (typeof generation === 'number') set({ configGeneration: generation, ...(ok && { pendingConfigFiles: [] }) })
    void refreshTeams()
  } else if (method === 'attention/added' || method === 'attention/resolved') {
    const item = params as Attention & { cursor: number }
    const sub = subscriptions.get('attention')
    if (sub?.syncing) sub.attentionQueue.push(item)
    else receiveAttention(item)
  } else if (method === 'sessions/event' || method === 'sessions/turn_state') {
    const id = (params as SessionEvent | TurnNotice).session
    const curator = curatorListeners.get(id)
    if (curator) return curator(params as SessionEvent | TurnNotice)
    const sub = subscriptions.get(`session:${id}`)
    if (method === 'sessions/turn_state') {
      for (const [task, tree] of Object.entries(get().tasks)) {
        if (tree.sessions.some(s => s.id === id)) {
          const taskSub = subscriptions.get(`task:${task}`)
          if (taskSub) queueSummary(`task:${task}`, taskSub)
        }
      }
    }
    if (!sub) return
    if (method === 'sessions/event') sub.sessionQueue.push(params as SessionEvent)
    else sub.turn = params as TurnNotice
    queueSession(id, sub)
  } else if (method === 'sessions/changed') {
    const info = params as Session
    const taskSub = info.task && subscriptions.get(`task:${info.task}`)
    if (taskSub) queueSummary(`task:${info.task}`, taskSub)
    if (info.role === 'direct') set(s => ({ direct: { ...s.direct, [info.id]: info } }))
    if (get().sessions[info.id] || subscriptions.has(`session:${info.id}`)) {
      const view = sessionState(info.id)
      updateSession(info.id, { ...view, info })
    }
  } else if (method === 'board/updated' || method === 'tasks/updated') {
    const key = method === 'board/updated' ? 'board' : `task:${(params as { task: string }).task}`
    const sub = subscriptions.get(key)
    if (sub) queueSummary(key, sub)
  }
}

export async function olderHistory(id: string) {
  const { before } = sessionState(id)
  if (before === null) return
  const current = epoch
  const page = await rpc<History>('sessions/history', { session: id, before, limit: 50 })
  if (current !== epoch) return
  const view = sessionState(id)
  if (view.before !== before) return
  updateSession(id, { ...view, before: page.before, stream: prependHistory(view.stream, page.entries) })
}

export async function refreshSession(id: string) {
  const current = epoch
  const info = await rpc<Session>('sessions/get', { session: id })
  if (epoch === current) {
    const view = sessionState(id)
    if (!view.info || view.info.updated_at <= info.updated_at) updateSession(id, { ...view, info })
  }
}
