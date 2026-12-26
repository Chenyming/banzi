import { useEffect, useState } from 'react'
import { Copy, RefreshCw } from 'lucide-react'
import { toast } from 'sonner'
import { Button, explain, Modal, Picker, Problem } from '../components/ui'
import { rpc, useData } from '../store'
import type { Task, TaskTree } from '../protocol/types'
import { scenarios, type EditorRequest, type RoleEntry, type RolePreview, type Scenario } from './roles'

export interface PreviewContext {
  team: string
  role: RoleEntry
  request: EditorRequest
  online: boolean
  draft: () => Promise<string>
  dirty: boolean
  pendingReload: boolean
  rules?: () => void
}

export function usePreview({ team, role, request, draft }: PreviewContext,
  scenario: Scenario, task?: string, assignment?: string, effective = false, enabled = true) {
  const generation = useData(s => s.configGeneration)
  const [value, setValue] = useState<RolePreview>()
  const [error, fail] = useState<string>()
  const [revision, refresh] = useState(0)
  useEffect(() => {
    let current = true
    setValue(undefined)
    fail(undefined)
    if (!enabled || !team || !role.id) return
    const timer = setTimeout(async () => {
      try {
        const text = effective ? undefined : await draft()
        if (!current) return
        const result = await request<RolePreview>('preview', { request: {
          team, member: role.id, scenario, task: task || undefined, assignment: assignment || undefined,
          draft: text == null ? undefined : { text },
        } })
        if (current) setValue(result)
      } catch (err) {
        if (current) fail(explain(err))
      }
    }, 300)
    return () => { current = false; clearTimeout(timer) }
  }, [generation, request, draft, team, role.id, scenario, task, assignment, effective, enabled, revision])
  return { value, error, refresh: () => refresh(n => n + 1) }
}

function CopyText({ text, label }: { text: string; label: string }) {
  return <Button onClick={async () => {
    try { await navigator.clipboard.writeText(text); toast.success('已复制') }
    catch { toast.error('无法使用剪贴板，请选中正文复制。') }
  }}><Copy size={14} />{label}</Button>
}

const channels: Record<string, string> = { skill_dirs: '原生目录', skill_read: '按需读取', preload: '预加载正文' }
const sections: Record<string, string> = {
  system_prompt: '角色提示词', platform: '平台约束', description: '角色职责', 'meta/rules.md': '项目规则',
  memory: '记忆约定', task: '任务背景', roots: '登记目录', members: '执行成员', workspace: '工作区', add_dirs: '附加目录', 'AGENTS.md': '工作区规则',
}

function Capabilities({ value: caps }: { value: RolePreview['capabilities'] }) {
  const entries: [string, string][] = [
    ['引擎', caps.engine], ['模型', caps.model || '引擎默认'], ['权限模式', caps.mode || '引擎默认'],
    ['思考强度', caps.thinking || '引擎默认'], ['引擎参数（已脱敏）', JSON.stringify(caps.options, null, 2)],
    ['角色环境变量名', caps.env_keys.join('、')], ['分派钩子', caps.hooks.join(' → ')],
    ['工具', caps.tools.join('、')], ['强制禁止', caps.deny_actions.join('、')], ['外部 MCP', caps.mcp.join('、')],
    ['外部及共享目录', caps.add_dirs.map(row => (row.access === 'read' ? '只读' : '读写') + ' · ' + row.path).join('\n')],
    ['记忆范围', caps.memory_blocks.join('、')],
    ['技能及内容版本', caps.skills.map(item => [item.skill, item.digest || '缺失',
      item.channels.map(name => channels[name] ?? name).join('、') || '此场景不可用'].join(' · ')).join('\n')],
  ]
  return <dl className="stack role-summary">{entries.map(([title, text]) => <div key={title}>
    <dt className="muted small">{title}</dt><dd>{text || '无'}</dd></div>)}</dl>
}

export function PreviewDialog({ context, close }: { context: PreviewContext; close: () => void }) {
  const { team, role, online, dirty, rules } = context
  const [scenario, choose] = useState<Scenario>(role.position)
  const [task, setTask] = useState('')
  const [assignment, select] = useState('')
  const [tasks, list] = useState<Task[]>([])
  const [before, setBefore] = useState<string>()
  const [more, setMore] = useState(false)
  const [loading, setLoading] = useState(false)
  const [tree, detail] = useState<TaskTree>()
  const [listError, failList] = useState<string>()
  const [detailError, failDetail] = useState<string>()
  const [tab, open] = useState('完整 System Prompt')
  const [parts, split] = useState(false)
  const [effective, useEffective] = useState(online && !dirty && !context.pendingReload)
  const contextual = scenario === 'member' || scenario === 'superagent'
  useEffect(() => {
    failList(undefined)
    if (!before) { list([]); setMore(false) }
    if (!online || !contextual) { setLoading(false); return }
    let active = true
    setLoading(true)
    void rpc<Task[]>('tasks/list', { team, all: true, limit: 100, before })
      .then(items => {
        if (!active) return
        list(prev => before ? [...prev, ...items] : items)
        setMore(items.length === 100)
      })
      .catch(err => { if (active) failList(explain(err)) })
      .finally(() => { if (active) setLoading(false) })
    return () => { active = false }
  }, [contextual, scenario, online, team, before])
  useEffect(() => {
    detail(undefined)
    failDetail(undefined)
    if (!online || !task || scenario !== 'member') return
    let active = true
    void rpc<TaskTree>('tasks/get', { task }).then(result => { if (active) detail(result) })
      .catch(err => { if (active) failDetail(explain(err)) })
    return () => { active = false }
  }, [online, team, task, scenario])
  const { value, error, refresh } = usePreview(context, scenario, task, assignment, effective)
  const views = ['完整 System Prompt', '首次任务消息', '有效能力']
  return <Modal title={team + ' / ' + role.label + ' · ' + (effective ? '已生效配置' : dirty ? '未保存草稿' : '磁盘草稿')} close={close} wide>
    <div className="stack">
      <p className="muted small">仅展示 banzi 交付的内容，不含引擎私有指令、运行时动态记忆与未投递消息。</p>
      <div className="row wrap">
        <Picker label="预览场景" value={scenario} change={s => { choose(s as Scenario); setTask(''); select(''); setBefore(undefined) }}
          options={([role.position, ...(role.position === 'member' ? ['direct' as const] : [])]).map(value => ({ value, label: scenarios[value] }))} />
        {online && <Picker label="预览版本" value={effective ? 'live' : 'draft'} options={[
          { value: 'draft', label: dirty ? '未保存草稿' : '磁盘草稿' }, { value: 'live', label: '已生效配置' },
        ]} change={next => useEffective(next === 'live')} />}
        <Button onClick={refresh}><RefreshCw size={14} />刷新预览</Button>
      </div>
      {contextual && (online ? <>
        <Picker label="预览任务" value={task} options={[{ value: '', label: '使用占位任务' },
          ...tasks.map(item => ({ value: item.id, label: item.title + ' · ' + item.id }))]}
          change={id => { setTask(id); select('') }} />
        {(loading || more) && <Button disabled={loading} onClick={() => setBefore(tasks.at(-1)?.id)}>
          {loading ? '正在读取任务…' : '加载更早的任务'}</Button>}
        {task && tree?.task.id === task && scenario === 'member' && <Picker label="预览分派" value={assignment} change={select}
          options={[{ value: '', label: '使用占位分派' }, ...tree.assignments.filter(a => a.member === role.id && a.cycle === tree.task.cycle)
            .map(a => ({ value: a.id, label: a.brief + ' · ' + a.id }))]} />}
      </> : <p className="muted">独立编辑器使用占位任务。请在在线工作台选择真实任务和分派。</p>)}
      <Problem message={detailError ?? listError ?? error} />
      <div className="segmented row wrap">{views.map(view =>
        <button type="button" key={view} aria-pressed={tab === view} onClick={() => open(view)}>{view}</button>)}</div>
      {!value && !error && <p role="status">正在组装预览…</p>}
      {value && <>
        {!!value.placeholders.length && <p className="notice small">占位内容　{value.placeholders.map(p => p.token).join('、')}</p>}
        {value.issues.map((issue, i) => <p className="notice warning" key={i}>{issue.message}</p>)}
        {tab === views[0] && <>
          <div className="row wrap spread"><Button onClick={() => split(!parts)}>{parts ? '查看全文' : '按来源分段'}</Button>
            <CopyText label="复制全文" text={value.system_prompt} /></div>
          {parts ? value.sections.map((part, i) => <div key={i}>
            <div className="row wrap spread"><strong>{sections[part.source] ?? part.source}</strong>
              {part.source === 'meta/rules.md' && rules && <Button onClick={rules}>项目规则</Button>}
            </div>
            <pre className="role-text">{part.text}</pre>
          </div>) : <pre className="role-text">{value.system_prompt}</pre>}
        </>}
        {tab === views[1] && (value.first_message ? <>
          <CopyText label="复制首次消息" text={value.first_message.text} />
          <pre className="role-text">{value.first_message.text}</pre>
        </> : <p>{scenario === 'direct' ? '直接对话没有任务消息，预加载正文在系统提示词中。' : '管理员没有任务消息。'}</p>)}
        {tab === views[2] && <Capabilities value={value.capabilities} />}
      </>}
    </div>
  </Modal>
}
