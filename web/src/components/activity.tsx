import { useLayoutEffect, useRef, useState, type ReactNode } from 'react'
import { ChevronRight, Copy, MessageCircleQuestion, WifiOff } from 'lucide-react'
import { toast } from 'sonner'
import type { Activity } from '../protocol/transcript'
import { Button } from './ui'

export function TurnActivity({ activity, connected, sending, waking }: {waking?:boolean} & { activity?: Activity; connected: boolean; sending: boolean }) {
  if (connected && !activity?.waiting) {
    if (!sending && (!activity || activity.ended)) return null
    return <div className="turn-activity brand" role="status"><i className="agent-wave" aria-hidden /><span>{waking ? '正在恢复会话' : sending ? '发送中' : activity?.title || '等待 Agent 响应'}</span></div>
  }
  const title = connected ? activity?.title : '连接中断，等待同步'
  const Icon = connected ? MessageCircleQuestion : WifiOff
  return <div className="turn-activity warning"> {connected && title==='等待审批' ? <i className="approval-wave" aria-hidden/> : <Icon size={15} aria-hidden />}<span role="status">{title}</span></div>
}

// 虚拟列表可随时卸载行。只记住展开标识，不把思考内容和命令输出写到浏览器存储。
const expanded = new Set<string>()
export function ProcessBlock({ identity, kind, header, children }: {
  identity: string; kind: 'thought' | 'tool'; header: ReactNode; children: ReactNode
}) {
  const [open, setOpen] = useState(() => expanded.has(identity))
  return <div className={`event-detail ${kind}`}>
    <button type="button" className="process-heading" aria-expanded={open} onClick={() => {
      if (open) expanded.delete(identity)
      else expanded.add(identity)
      setOpen(!open)
    }}>
      <ChevronRight size={14} className="disclosure" aria-hidden />{header}
    </button>
    {open && <div className="process-content stack">{children}</div>}
  </div>
}

export function ProcessText({ children }: { children: ReactNode }) {
  const box = useRef<HTMLDivElement>(null)
  const follow = useRef(true)
  const [jump, setJump] = useState(false)
  useLayoutEffect(() => {
    if (follow.current && box.current) box.current.scrollTop = box.current.scrollHeight
  }, [children])
  return <div>
    <div className="process-scroll" ref={box} tabIndex={0} onScroll={({ currentTarget: el }) => {
      follow.current = el.scrollHeight - el.scrollTop - el.clientHeight < 12
      setJump(!follow.current)
    }}>{children}</div>
    {jump && <Button variant="ghost" onClick={() => {
      if (box.current) box.current.scrollTop = box.current.scrollHeight
    }}>回到最新</Button>}
  </div>
}

export function Command({ text }: { text: string }) {
  return <div className="command-line">
    <pre className="payload">{text}</pre>
    <Button variant="ghost" onClick={async () => {
      try { await navigator.clipboard.writeText(text); toast.success('已复制命令') }
      catch { toast.error('复制失败，请手动选择命令') }
    }}><Copy size={13} />复制命令</Button>
  </div>
}
