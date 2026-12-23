import { Cable, ShieldCheck } from 'lucide-react'
import { useState } from 'react'
import { parseDeviceLink, PROTOCOL, socketUrl } from '../protocol/connection'
import { connect, useData } from '../store'
import { Brand, Button, explain, Problem } from '../components/ui'

export { Brand }

export function Login({ embedded = false }: { embedded?: boolean }) {
  const status = useData(s => s.connection)
  const [link, setLink] = useState('')
  const [token, setToken] = useState('')
  const [manual, setManual] = useState(false)
  const [sessionOnly, setSessionOnly] = useState(false)
  const [error, setError] = useState<string>()
  const busy = status.phase === 'connecting' || status.phase === 'retrying'
  const statusError = status.phase === 'auth' ? '设备令牌无效或已吊销。请换用有效令牌。'
    : status.phase === 'version' ? `协议版本不匹配。 ${status.error ?? ''}`
      : status.phase === 'network' || status.phase === 'login' ? status.error : undefined

  const form = <form className="stack" onSubmit={event => {
    event.preventDefault()
    try {
      const key = manual ? token.trim() : parseDeviceLink(link, location.origin)
      if (!key) throw new Error('请输入设备令牌')
      setError(undefined)
      connect({ token: key, sessionOnly })
    } catch (error) { setError(explain(error)) }
  }}>
    {!manual
      ? <label>设备连接链接<input type="password" aria-invalid={!!(error || statusError)} aria-describedby="connection-error" value={link} onChange={e => setLink(e.target.value)} placeholder="banzi://add?url=…&token=…" autoComplete="off" spellCheck={false} required /></label>
      : <>
        <label>连接地址<input className="mono" value={socketUrl(location.origin)} readOnly /></label>
        <label>设备令牌<input type="password" aria-invalid={!!(error || statusError)} aria-describedby="connection-error" value={token} onChange={e => setToken(e.target.value)} placeholder="粘贴设备令牌" autoComplete="off" spellCheck={false} required /></label>
      </>}
    <Button className="login-switch" variant="ghost" onClick={() => { setManual(!manual); setError(undefined) }}>{manual ? '使用设备连接链接' : '手动输入令牌'}</Button>
    <label className="check-line"><input type="checkbox" checked={sessionOnly} onChange={e => setSessionOnly(e.target.checked)} />仅在当前浏览器会话记住</label>
    <div id="connection-error"><Problem message={error ?? statusError} /></div>
    {status.phase === 'retrying' && <p className="notice warning" role="status">连接中断，正在重试。</p>}
    <Button className="connect-button" variant="primary" type="submit" disabled={busy || !(manual ? token.trim() : link.trim())}>
      <Cable size={16} />{busy ? '正在连接…' : '连接工作台'}
    </Button>
  </form>

  if (embedded) return <><p>{manual ? '核对当前地址并输入设备令牌。' : '粘贴设备连接链接以重新连接。'}</p>{form}</>
  return <div className="login-screen">
    <div className="login-top"><Brand /><span className="mono badge muted">协议 v{PROTOCOL}</span></div>
    <main className="login-card card stack">
      <div className="login-heading">
        <span className="login-icon"><Cable size={24} strokeWidth={1.7} /></span>
        <h1>连接 Banzi</h1><p className="muted">{manual ? '核对当前连接地址并输入设备令牌。' : '粘贴设备连接链接，进入团队指挥台。'}</p>
      </div>
      {form}
      <div className="login-endpoint row min-zero"><ShieldCheck size={16} /><code className="ellipsis" title={socketUrl(location.origin)}>{socketUrl(location.origin)}</code></div>
    </main>
  </div>
}
