import { useState } from 'react'
import { ArrowDown, ArrowLeft, ArrowUp, Copy, MessageSquare, MoonStar, Plus, X } from 'lucide-react'
import { toast } from 'sonner'
import { Button, copy, IconButton, Modal, namedOptions, Picker, Problem } from '../components/ui'
import { RichText } from '../components/content'
import { rpc } from '../store'
import { GitSource } from './git'
import { useAction, useDesk, useQuery } from './hooks'
import { AccessMatrix, BlockIcon } from './scope'
import { blockName, literal, type Block, type Catalog } from './model'

function Register({ saved }: { saved: (block: string) => void }) {
  const { team, catalog } = useDesk()
  const [source, setSource] = useState('directory')
  const [access, setAccess] = useState('read_only')
  const [inject, setInject] = useState('search_only')
  const [url, setUrl] = useState('')
  const [lookup, load] = useState('')
  const branches = useQuery<string[]>('memory/branches', lookup ? { team: team.name, url: lookup } : undefined)
  const action = useAction()
  return <form className="stack mem-form" onSubmit={event => {
    event.preventDefault()
    const values = new FormData(event.currentTarget)
    void action.run(async () => {
      const block = String(values.get('block')).trim()
      await rpc('memory/register', {
        team: team.name, revision: catalog?.global_revision, block, source, description: values.get('description'), inject,
        ...(source === 'git' ? { url, branch: values.get('branch'), access } : { path: values.get('path'), access: 'read_only' }),
      })
      saved(block)
    })
  }}>
    <label>来源<Picker label="记忆块来源" value={source} change={setSource}
      options={[{ value: 'directory', label: '只读目录' }, { value: 'git', label: 'Git 仓库' }]} /></label>
    {source === 'directory' ? <label>目录路径<input name="path" required placeholder="服务器上的绝对路径，只读" /></label>
      : <>
        <label>仓库地址<input required value={url} placeholder="Git URL 或绝对路径，请勿包含凭据"
          onChange={event => { setUrl(event.target.value); load('') }} /></label>
        <label>分支<input name="branch" list="memory-branches" required placeholder="例如 main" /></label>
        <datalist id="memory-branches">{branches.data?.map(name => <option key={name} value={name} />)}</datalist>
        <Button disabled={!url || branches.loading} onClick={() => lookup === url ? branches.retry() : load(url)}>读取远端分支</Button>
        <Problem message={branches.error} />
        <label>访问方式<Picker label="访问方式" value={access} change={setAccess} options={[
          { value: 'read_only', label: '只读' }, { value: 'propose', label: '允许提议' },
        ]} /></label>
      </>}
    <label>块名<input name="block" required placeholder="例如 research" /></label>
    <label>简介<textarea rows={2} name="description" required placeholder="何时查阅这个记忆块" /></label>
    <label>注入方式<Picker label="注入方式" value={inject} change={setInject} options={[
      { value: 'search_only', label: '仅列简介，按需检索' }, { value: 'index', label: '注入索引' },
    ]} /></label>
    <p className="mem-note">全局登记和项目组挂载分别保存。登记后可在下一步调整 {team.name} 的挂载顺序。
      {source === 'git' && (access === 'propose'
        ? ' 挂载后可以获取已有分支，或预览新分支的初始化内容。推送另行确认。'
        : ' 挂载后请获取已有分支。只读来源不能初始化分支。')}
    </p>
    <Problem message={action.error} />
    <Button variant="primary" type="submit" disabled={action.busy || !catalog?.global_revision}>保存全局登记</Button>
  </form>
}
function Mounts({ data, added, describe, register }: {
  data: Catalog; added?: string; describe: (id: string) => void; register: () => void
}) {
  const { team, refresh, config } = useDesk()
  const [order, set] = useState(() => added && !data.mounted.includes(added) ? [...data.mounted, added] : data.mounted)
  const [revision] = useState(data.revision)
  const [newBlock, select] = useState('')
  const action = useAction()
  const options = data.available.filter(name => !order.includes(name))
  const removed = data.mounted.filter(name => !order.includes(name))
  const modified = JSON.stringify(order) !== JSON.stringify(data.mounted)
  function move(index: number, by: number) {
    const next = [...order]
    next.splice(index + by, 0, ...next.splice(index, 1))
    set(next)
  }
  return <div className="mem-form stack">
    <div className="row spread wrap"><h3>{team.name} · 挂载顺序</h3>
      <Button onClick={register}><Plus size={15} />登记自定义 Block</Button></div>
    {added && modified && <p role="status" className="mem-note">{added} 已全局登记，保存下方顺序后在本组生效。</p>}
    {order.map((name, index) => {
      const block = data.blocks.find(b => b.block === name)
      return <div key={name} className="mem-box row">
        <span className="muted">{index + 1}</span>
        <div className="min-zero">
          {block ? <button type="button" className="mem-link" onClick={() => describe(name)}>
            <BlockIcon block={block} />{blockName(name)}</button> : <strong>{blockName(name)}</strong>}
          <small className="mem-sub">{block ? [block.backend === 'git' ? 'Git' : block.backend === 'sqlite' ? '任务摘要' : '目录',
            block.error || (block.writable ? '可提议' : '只读'), block.missing_rules && !block.layer && '待补充说明'].filter(Boolean).join(' · ') : '待挂载'}</small>
        </div>
        <div className="row right">
          <IconButton label={'上移 ' + name} disabled={!index} onClick={() => move(index, -1)}><ArrowUp size={15} /></IconButton>
          <IconButton label={'下移 ' + name} disabled={index + 1 === order.length} onClick={() => move(index, 1)}><ArrowDown size={15} /></IconButton>
          <IconButton label={'卸载 ' + name} onClick={() => set(order.filter(b => b !== name))}><X size={15} /></IconButton>
        </div>
      </div>
    })}
    {!order.length && <small>当前未挂载记忆块</small>}
    {options.length > 0 && <div className="row">
      <Picker label="选择待挂载块" value={newBlock} change={select} options={[{ value: '', label: '选择待挂载块' }, ...namedOptions(options)]} />
      <Button disabled={!newBlock} onClick={() => { set([...order, newBlock]); select('') }}>加入顺序</Button>
    </div>}
    {removed.length > 0 && <p className="mem-note warning">卸载 {removed.join('、')} 将立即限制后续读取和归档，保留本组草稿。已投递的上下文无法撤回，可新建管理员会话。</p>}
    <Problem message={action.error} />
    <div className="row spread wrap">
      <Button onClick={config}>设置本组管理员</Button>
      <Button variant="primary" disabled={action.busy || !modified || !revision || !!added && !data.available.includes(added)} onClick={() => void action.run(async () => {
        await rpc('memory/mounts', { team: team.name, blocks: order, revision })
        refresh()
        toast.success('已更新本组挂载')
        if (added && order.includes(added) && data.registry.some(row => row.block === added && row.backend === 'git')) {
          describe(added)
        }
      })}>保存本组挂载</Button>
    </div>
    <h3>挂载矩阵</h3>
    <AccessMatrix data={data} team={team.name} />
    {!!data.unresolved.length && <section className="mem-box stack">
      <strong className="warning">待核对的归档 · {data.unresolved.length}</strong>
      <p>待核对的记忆块　{data.unresolved.join('、')}</p>
      <p>检查分支、工作树和暂存区，仅补齐已落地的归档记录。内容不一致时保留现场，请先备份其他改动，核对提示的路径后再检查。</p>
      <Button disabled={action.busy} onClick={() => void action.run(async () => {
        const result = await rpc<{ unresolved: string[] }>('memory/reconcile', { team: team.name })
        toast.info(result.unresolved.length ? `仍需核对 ${result.unresolved.length} 项` : '核对完成')
        refresh()
      })}>核对归档</Button>
    </section>}
  </div>
}

function Policy({ block }: { block: Block }) {
  const { team, catalog, refresh } = useDesk()
  const [path, edit] = useState(block.authority || '')
  const action = useAction()
  function save(change: object) {
    void action.run(async () => {
      await rpc('memory/configure', { team: team.name, revision: catalog?.global_revision, block: block.block, ...change })
      refresh()
      toast.success('已更新全局记忆块设置')
    })
  }
  return <section className="mem-box stack">
    <h3>全局来源设置</h3>
    {block.match_version && <>
      <span>受限匹配声明 · {block.match_enabled ? '已启用' : '待确认或已变更'}</span>
      <code>{block.match_version}</code>
      <Button disabled={action.busy} onClick={() => save({ match_version: block.match_enabled ? null : block.match_version })}>
        {block.match_enabled ? '停用匹配' : '确认并启用此版本'}</Button>
    </>}
    {block.match_error && <p className="warning">{block.match_error} · 仍可按键和全文查阅</p>}
    <label>权威快照目录<input value={path} onChange={e => edit(e.target.value)} placeholder="绝对路径，留空停用" /></label>
    <small>仅在手动 Dreaming 选择核对来源时读取，不自动写回。</small>
    <Button disabled={action.busy || path === (block.authority || '')} onClick={() => save({ authority: path || null })}>保存权威来源</Button>
    <Problem message={action.error} />
  </section>
}

function Detail({ name, close }: { name: string; close: () => void }) {
  const { team, tick, catalog, read, assist } = useDesk()
  const { data: block, retry, error } = useQuery<Block>('memory/describe', { team: team.name, block: name }, tick)
  if (!block) return error ? <Problem message={error} retry={retry} /> : <p>正在读取记忆块…</p>
  const selected = [{ value: { block: name }, title: blockName(name) }]
  return <div className="mem-form stack">
    <div className="row wrap"><BlockIcon block={block} /><h3>{name}</h3>
      <span className="mem-pill">{block.readable ? block.writable ? '可提议' : '只读' : block.can_initialize ? '可初始化' : '暂不可用'}</span>
      <small>{block.inject === 'index' ? '注入索引' : '仅列简介，按需检索'}</small>
    </div>
    <p>{block.description}</p>
    {block.path && <code>{block.path}</code>}
    {block.error && <p className="warning">{block.error}</p>}
    {block.binding && <GitSource block={block} close={close} />}
    <div className="row wrap">
      <Button onClick={() => void copy(literal({ block: name }))}><Copy size={14} />复制引用</Button>
      <Button disabled={!block.readable} onClick={() => { close(); assist(selected) }}><MessageSquare size={14} />加入对话</Button>
      <Button disabled={!block.readable} className="mem-dream" onClick={() => { close(); assist(selected, true) }}><MoonStar size={14} />Dreaming</Button>
    </div>
    {catalog && <AccessMatrix data={catalog} team={team.name} only={name} />}
    <h3>MEMORY.md {block.missing_rules && '· 待补充说明'}</h3>
    <RichText text={block.rules || block.description} memory={target => { close(); read(target) }} />
    {block.backend !== 'sqlite' && !block.missing_rules && <Button onClick={() => {
      close()
      read({ block: name, key: 'MEMORY.md' })
    }}>打开说明与版本</Button>}
    <small>按块导航 <code>{literal({ block: name })}</code>　按路径查阅 <code>{literal({ block: name, key: 'notes/example.md' })}</code></small>
    {!block.layer && block.backend !== 'sqlite' && <Policy key={catalog?.global_revision} block={block} />}
  </div>
}
export function Manage({ initial, close }: { initial?: string; close: () => void }) {
  const { catalog, refresh } = useDesk()
  const [page, show] = useState<'mounts' | 'register' | 'block'>(initial ? 'block' : 'mounts')
  const [name, select] = useState(initial || '')
  const [added, set] = useState<string>()
  return <Modal title={page === 'register' ? '登记自定义 Block' : page === 'block' ? '记忆块详情' : '管理记忆块'} close={close}>
    {page !== 'mounts' && <div><Button variant="ghost" onClick={() => show('mounts')}><ArrowLeft size={15} />返回管理记忆块</Button></div>}
    {page === 'mounts' && catalog && <Mounts key={catalog.revision} data={catalog} added={added}
      register={() => show('register')} describe={name => { select(name); show('block') }} />}
    {page === 'register' && <Register saved={name => { set(name); show('mounts'); refresh() }} />}
    {page === 'block' && <Detail name={name} close={close} />}
  </Modal>
}
