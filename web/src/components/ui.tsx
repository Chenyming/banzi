import * as Dialog from '@radix-ui/react-dialog'
import * as Select from '@radix-ui/react-select'
import { Check, ChevronDown, PanelsTopLeft, X } from 'lucide-react'
import { createContext, useContext, useEffect, useRef, useState, type ButtonHTMLAttributes, type ReactNode } from 'react'
import { toast } from 'sonner'

export const HeaderActions = createContext<ReactNode>(null)

export function PageHeader({ className = '', children }: { className?: string; children: ReactNode }) {
  const actions = useContext(HeaderActions)
  return <header className={'page-header ' + className}>{children}{actions}</header>
}

export function Brand() {
  return <span className="brand-lockup"><span className="brand-mark"><PanelsTopLeft size={19} strokeWidth={1.8} /></span><strong>banzi</strong></span>
}

export function Button({ variant = 'outline', className = '', ...props }: ButtonHTMLAttributes<HTMLButtonElement> & {
  variant?: 'outline' | 'primary' | 'ghost' | 'danger'
}) {
  return <button type="button" {...props} className={`button button-${variant} ${className}`} />
}

export function IconButton({ label, ...props }: Omit<Parameters<typeof Button>[0], 'title'> & { label: string }) {
  return <Button {...props} variant={props.variant ?? 'ghost'} aria-label={label} title={label} className={`icon-button ${props.className ?? ''}`} />
}

export function namedOptions(names: string[]) {
  return names.map(value => ({ value, label: value }))
}

export function Picker({ label, value, options, change, disabled, placeholder, describedBy }: {
  describedBy?: string
  placeholder?: string
  label: string; value: string; options: { value: string; label: string; disabled?: boolean }[]
  change: (value: string) => void; disabled?: boolean
}) {
  const trigger = useRef<HTMLButtonElement>(null)
  const popup = useRef<HTMLDivElement>(null)
  const [open, setOpen] = useState(false)
  useEffect(() => {
    if (!open) return
    // 弹窗中的选择器也需要识别传送到当前浮层以外的点击。
    function dismiss(event: PointerEvent) {
      if (event.target instanceof Node && !trigger.current?.contains(event.target) && !popup.current?.contains(event.target)) {
        setOpen(false)
      }
    }
    document.addEventListener('pointerdown', dismiss, true)
    return () => document.removeEventListener('pointerdown', dismiss, true)
  }, [open])
  // Radix 保留空字符串作为占位态，给可选值加前缀以支持显式的「不限」选项。
  const selected = value || options.some(option => !option.value) ? ':' + value : ''
  return <Select.Root value={selected} onValueChange={next => change(next.slice(1))} disabled={disabled} open={open} onOpenChange={setOpen}>
    <Select.Trigger aria-describedby={describedBy} ref={trigger} className="button button-outline select-trigger" aria-label={label}>
      <Select.Value placeholder={placeholder ?? label} /><Select.Icon asChild><ChevronDown size={15} /></Select.Icon>
    </Select.Trigger>
    <Select.Portal><Select.Content ref={popup} position="popper" sideOffset={5} className="select-content">
      <Select.Viewport>
        {options.map(option => <Select.Item key={option.value} value={':' + option.value} disabled={option.disabled} className="select-item">
          <Select.ItemText>{option.label}</Select.ItemText>
          <Select.ItemIndicator><Check size={15} /></Select.ItemIndicator>
        </Select.Item>)}
      </Select.Viewport>
    </Select.Content></Select.Portal>
  </Select.Root>
}

export function Modal({ title, description, close, children, sheet = false, wide = false }: {
  title: string; description?: string; close: () => void; children: ReactNode; sheet?: boolean; wide?: boolean
}) {
  const [trigger] = useState(() => document.activeElement instanceof HTMLElement ? document.activeElement : null)
  return <Dialog.Root open onOpenChange={open => { if (!open) close() }}>
    <Dialog.Portal>
      <Dialog.Overlay className="overlay" />
      <Dialog.Content onCloseAutoFocus={event => {
        if (trigger?.isConnected && trigger !== document.body) { event.preventDefault(); trigger.focus({preventScroll:true}) }
      }} onOpenAutoFocus={event => {
        const target = (event.target as HTMLElement).querySelector<HTMLElement>('[data-return=true]')
        if (target) { event.preventDefault(); target.focus() }
      }} className={sheet ? 'dialog sheet' : wide ? 'dialog wide' : 'dialog'} {...(!description && { 'aria-describedby': undefined })}>
        <div className="dialog-head"><Dialog.Title>{title}</Dialog.Title>
          <Dialog.Close asChild><IconButton label="关闭"><X size={17} /></IconButton></Dialog.Close>
        </div>
        {description && <Dialog.Description className="muted">{description}</Dialog.Description>}
        {children}
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>
}

const statuses: Record<string, [string, string, string]> = {
  starting: ['◌','启动中','brand'], paused: ['Ⅱ','已暂停','warning'], preparing: ['◌','启动中','brand'], dormant: ['◯','休眠','muted'],
  unstarted: ['○','未启动','muted'], approval: ['◷','待审批','warning'],
  running: ['●', '执行中', 'brand'], closed: ['○', '已关闭', 'muted'],
  waiting: ['◐', '等待中', 'muted'], waiting_for_input: ['⚠', '等待应答', 'warning'],
  blocked: ['?', '受阻', 'warning'], waiting_for_me: ['⏸', '等待处理', 'warning'],
  awaiting_dispatch: ['◐', '待分派', 'warning'],
  new: ['○', '新建', 'muted'], queued: ['○', '排队中', 'muted'], pending: ['○', '待处理', 'warning'],
  idle: ['◐', '空闲', 'muted'], accepted: ['◐', '已受理', 'muted'], assigned: ['●', '已分派', 'brand'],
  dispatched: ['●', '已分派', 'brand'], in_progress: ['●', '进行中', 'brand'], progress: ['●', '进展', 'brand'],
  done: ['✓', '已完成', 'success'], completed: ['✓', '已完成', 'success'],
  failed: ['✕', '失败', 'danger'], error: ['✕', '异常', 'danger'],
  cancelled: ['✕', '已取消', 'danger'], interrupted: ['✕', '已中断', 'danger'],
  unreported: ['?', '未上报', 'warning'],
  unconfirmed: ['?', '结果未确认', 'muted'],
  declined: ['✕', '已拒绝', 'muted'], timeout: ['✕', '已超时', 'danger'], timed_out: ['✕', '已超时', 'danger'],
  permission: ['⚠', '等待授权', 'danger'], breaker_opened: ['⛔', '熔断中', 'danger'],
  connected: ['●', '已连接', 'success'], disconnected: ['○', '已断开', 'muted'],
  in_flight: ['↗', '投递中', 'accent'], acknowledged: ['✓','已确认','success'],
  uncertain: ['?', '待核查','warning'], fenced: ['×','已失效','muted'],
  online: ['●', '在线待命', 'success'], ok: ['✓', '配置正常', 'success'],
}

export function statusLabel(state: string) { return statuses[state]?.[1] ?? state }

export function Status({ state, compact = false }: { state: string; compact?: boolean }) {
  const [symbol, label, tone] = statuses[state] ?? ['◦', state, 'muted']
  return <span className={`badge state ${tone} ${state === 'running' ? 'running' : ''}`} title={label}>
    <span className="state-symbol" aria-hidden>{symbol}</span><span className={compact ? 'sr-only' : undefined}>{label}</span>
  </span>
}

export function Blank({ children }: { children: ReactNode }) { return <div className="blank">{children}</div> }

export function Problem({ message, retry }: { message?: string; retry?: () => void }) {
  if (!message) return null
  return <div className="problem row spread" role="alert"><span>{message}</span>{retry && <Button onClick={retry}>重试</Button>}</div>
}

export function explain(error: unknown) {
  return error instanceof Error ? error.message : String(error)
}

export async function copy(value: string) {
  try {
    await navigator.clipboard.writeText(value)
    toast.success('已复制')
  } catch (error) {
    toast.error('复制失败，请手动复制。' + explain(error))
  }
}

export function bytes(value: number) {
  return value >= 1024 * 1024 ? `${(value / (1024 * 1024)).toFixed(1)} MB` : value >= 1024 ? `${(value / 1024).toFixed(value % 1024 ? 1 : 0)} KB` : `${value} B`
}

export function clock(value: string) {
  return new Date(value).toLocaleTimeString('zh-CN', { hour: '2-digit', minute: '2-digit' })
}

export function elapsed(start: string, end?: string | null, now = Date.now()) {
  const seconds = Math.max(0, Math.floor(((end ? Date.parse(end) : now) - Date.parse(start)) / 1000))
  if (seconds < 60) return `${seconds}s`
  if (seconds < 3600) return `${Math.floor(seconds / 60)}m`
  return `${Math.floor(seconds / 3600)}h ${Math.floor(seconds / 60) % 60}m`
}

export function dollars(value: number) { return `$${value.toFixed(2)}` }

export const terminalTask = (state: string) => ['done', 'failed', 'cancelled'].includes(state)
export const terminalAssignment = (state: string) => ['done', 'failed', 'cancelled', 'interrupted'].includes(state)
