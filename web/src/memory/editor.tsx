import { useState } from 'react'
import { ArrowLeft, LockKeyhole, Save } from 'lucide-react'
import { toast } from 'sonner'
import { Button, IconButton, Modal, Picker, Problem } from '../components/ui'
import { rpc } from '../store'
import { MergeEditor, Patch, SensitiveNote } from './compare'
import { useDesk, useAction, type Edit } from './hooks'
import { blockName, operations, refOf, version, type Candidate, type Comparison, type Document, type Draft, type Operation } from './model'

export function BlockPicker({ value, change, disabled }: { value: string; change: (value: string) => void; disabled?: boolean }) {
  const { catalog } = useDesk()
  const choices = catalog?.blocks.filter(b => b.writable).map(b => b.block) ?? []
  if (value && !choices.includes(value)) choices.push(value)
  return <Picker label="目标记忆块" value={value} change={change} disabled={disabled}
    options={choices.map(value => ({ value, label: blockName(value) }))} />
}

export function DraftEditor({ initial, cancel, save, hide }: {
  initial: Edit; cancel: () => void; save: (id: string) => void; hide: () => void
}) {
  const { team, catalog, manage } = useDesk()
  const { document: doc, draft: original, messages, sources } = initial
  const existing = original?.candidate
  const action = useAction()
  const [operation, setOperation] = useState<Operation>(existing?.operation ?? initial.operation ?? 'create')
  const [block, setBlock] = useState(existing?.block ?? doc?.block ?? initial.block ?? catalog?.blocks.find(b => b.writable)?.block ?? '')
  const [key, setKey] = useState(existing?.key ?? existing?.from_key ?? doc?.key ?? '')
  const [name, rename] = useState(existing?.to_key ?? '')
  const [text, change] = useState(existing?.content ?? doc?.content ?? '')
  const [scope, setScope] = useState(existing?.scope ?? undefined)
  const [tags, setTags] = useState(existing?.tags?.join('，') ?? '')
  const [tagChanged, touch] = useState(!!existing?.tags)
  const [evidence, record] = useState(existing?.evidence ?? '')
  const [publicEvidence, publish] = useState(existing?.public_evidence ?? undefined)
  const [questions, ask] = useState(existing?.uncertainties?.join('\n') ?? '')
  const [confirm, setConfirm] = useState(false)
  const [collision, review] = useState<Document>()
  const bound = catalog?.blocks.find(b => b.block === block)
  const baseline = collision || doc
  const source = original?.entry_version ?? baseline?.entry_version
  const entryKey = original || doc ? key : key.trim()
  const options: Operation[] = original || collision || !doc || doc.banzi_archived ? [operation] : ['revise', 'rename', 'deprecate']
  const bodySize = new TextEncoder().encode(text).length
  const valid = !!block && !!key.trim() && (operation !== 'rename' || !!name.trim()) && !!text.trim() && !!evidence.trim()
    && bodySize <= 65536 && (original || bound?.writable)
  function submit() {
    if (!valid) return
    void action.run(async () => {
      const candidate: Candidate = {
        operation, block, entry_version: source,
        ...(operation === 'rename' ? { from_key: entryKey, to_key: original ? name : name.trim() } : { key: entryKey }),
        content: text, scope: scope?.trim(), evidence, public_evidence: publicEvidence?.trim(),
        tags: tagChanged ? [...new Set(tags.split(/[,，]/).map(t => t.trim()).filter(Boolean))] : undefined,
        uncertainties: questions.split('\n').map(t => t.trim()).filter(Boolean),
        ...(messages && { session: messages.session, messages: messages.messages }),
      }
      const result = await rpc<{ proposal_id: string }>('memory/inbox_save',
        { team: team.name, candidate, ...(original && refOf(original)), sources })
      save(result.proposal_id)
    })
  }
  return <article className="mem-read mem-editor">
    <header className="mem-crumb row"><IconButton label="返回，保留编辑" onClick={hide}><ArrowLeft size={16} /></IconButton>
      <strong>{original ? '编辑草稿' : '写草稿'}</strong><span className="mem-pill right"><LockKeyhole size={13} />{team.name} · 本组私有</span></header>
    <form className="mem-scroll mem-form stack" id="mem-write" onSubmit={e => { e.preventDefault(); submit() }}>
      <p>先存入本组草稿箱。审核并确认归档后，正式内容才会写入目标块。</p>
      <label>目标记忆块<BlockPicker value={block} change={setBlock} disabled={!!original || !!baseline} /></label>
      {!bound?.writable && !original && <Button onClick={() => manage()}>管理记忆块</Button>}
      {bound && <small>归档后可见　{bound.shared.join('、') || team.name}{bound.branch && ` · ${bound.branch}`}</small>}
      <label>操作<Picker label="草稿操作" value={operation} change={op => setOperation(op as Operation)} disabled={options.length === 1}
        options={options.map(value => ({ value, label: operations[value] }))} /></label>
      <label>条目键<input required value={key} onChange={e => setKey(e.target.value)} readOnly={!!baseline || !!original} placeholder="例如 bluetooth/reconnect.md" /></label>
      {operation === 'rename' && <label>新条目键<input required value={name} readOnly={!!original} onChange={e => rename(e.target.value)} /></label>}
      {source && <small>正式基线　{version(source)}</small>}
      {collision && <div className="mem-note stack">已读回同键条目，核对后以{operations[operation]}保存。
        <pre className="mem-text">{collision.content}</pre>
        <Button onClick={() => { review(undefined); setOperation('create') }}>返回新建</Button></div>}
      <label>完整候选正文 · Markdown<textarea rows={12} required value={text} onChange={e => change(e.target.value)} placeholder="# 标题&#10;&#10;写下完整内容…" /></label>
      <small className={bodySize > 65536 ? 'warning' : 'muted'}>{bodySize.toLocaleString()} / 65,536 字节</small>
      <details className="mem-details"><summary>与基线比较</summary><Patch before={original?.previous ?? baseline?.content} after={text} /></details>
      <label>适用范围<input value={scope ?? ''} onChange={e => setScope(e.target.value)} placeholder="可选，未填写时沿用正文" /></label>
      <label>标签<input value={tags} onChange={e => { setTags(e.target.value); touch(true) }} placeholder="用逗号分隔，未修改时保留原标签" /></label>
      <label>可公开依据<textarea rows={2} value={publicEvidence ?? ''} onChange={e => publish(e.target.value)} placeholder="仅填写可以随正式条目公开的摘要" /></label>
      <SensitiveNote text={[entryKey, name, text, scope, tags, publicEvidence].join('\n')} />
      <section className="mem-box stack"><strong className="row"><LockKeyhole size={14} />仅本组可见</strong>
        {messages && <small>来自 {messages.session} · {messages.messages.length} 条消息{messages.cycle && ` · 第 ${messages.cycle} 轮`}</small>}
        {!!sources?.length && <small>来源草稿　{sources.map(s => s.proposal_id).join('、')}</small>}
        <label>私有依据<textarea required rows={3} value={evidence} onChange={e => record(e.target.value)} placeholder="记录结论来自哪里、为何这样修改" /></label>
        <label>待核实事项<textarea rows={2} value={questions} onChange={e => ask(e.target.value)} placeholder="每行一项" /></label>
        <SensitiveNote text={evidence + '\n' + questions} />
      </section>
      <Problem message={action.error} />
      {action.error && operation === 'create' && !original && <Button disabled={action.busy} onClick={() => void action.run(async () => {
        const doc = await rpc<Document>('memory/read', { team: team.name, block, key: entryKey })
        review(doc)
        setOperation(doc.banzi_archived ? 'restore' : 'revise')
      })}>读回同键条目，转为修订或恢复</Button>}
    </form>
    <footer className="row spread">
      <Button variant="ghost" onClick={() => setConfirm(true)} disabled={action.busy}>取消</Button>
      <Button variant="primary" disabled={!valid || action.busy} onClick={submit}><Save size={15} />保存草稿</Button>
    </footer>
    {confirm && <Modal title="放弃未保存的编辑？" close={() => setConfirm(false)}>
      <p>已保存的草稿和正式内容都会保留。</p>
      <div className="row actions"><Button onClick={() => setConfirm(false)}>继续编辑</Button><Button onClick={cancel} variant="danger">放弃编辑</Button></div>
    </Modal>}
  </article>
}

export function RebaseDraft({ item, diff, close }: { item: Draft; diff?: Comparison; close: () => void }) {
  const { team, refresh, catalog } = useDesk()
  const { candidate: c } = item
  const [other, redirect] = useState(!diff || !item.writable || (c.operation === 'create' && !!diff.latest))
  const [block, setBlock] = useState(item.writable ? c.block : catalog?.blocks.find(b => b.writable)?.block ?? '')
  const [key, setKey] = useState(c.to_key ?? c.key ?? '')
  const [target, setTarget] = useState<Document>()
  const [body, edit] = useState(diff?.merged ?? c.content ?? '')
  const action = useAction()
  const op = other ? target ? target.banzi_archived ? 'restore' : 'revise' : 'create' : c.operation
  const base = other ? target?.entry_version : diff?.entry_version
  const blocked = /^(<<<<<<< |>>>>>>> |\|{7} )/m.test(body) || !body.trim() || (op !== 'create' && !base)
  const same = !other && diff?.entry_version === c.entry_version
  return <Modal title="核对目标与更新基线" close={close} wide>
    <section className="mem-form stack">
      <p>本次确认只更新私有草稿。正式条目保持不变，归档前还需重新预览。</p>
      <label className="row"><input type="checkbox" checked={other} disabled={!diff || !item.writable}
        onChange={event => { redirect(event.target.checked); setTarget(undefined) }} />另选目标或转换操作</label>
      {other && <>
        <label>可写目标<BlockPicker value={block} change={value => { setBlock(value); setTarget(undefined) }} /></label>
        <label>目标键<input value={key} onChange={event => { setKey(event.target.value); setTarget(undefined) }} /></label>
        <Button disabled={!key || !block || action.busy} onClick={() => void action.run(async () => {
          setTarget(await rpc<Document>('memory/read', { team: team.name, block, key }))
        })}>读回同键条目，转为修订或恢复</Button>
        {target && <div className="mem-note">{target.banzi_archived ? '条目已废弃，将按原键恢复' : '将以此条目为基线修订'}<pre className="mem-text">{target.content}</pre></div>}
        <small>可见范围　{catalog?.blocks.find(b => b.block === block)?.shared.join('、') ?? '不可用'}</small>
      </>}
      <div className="mem-triple">
        <section><strong>原基线 · {version(item.entry_version)}</strong><pre>{item.previous || '无'}</pre></section>
        <section><strong>最新正式正文</strong><pre>{(other ? target?.content : diff?.latest) || '无'}</pre></section>
        <section><strong>原草稿</strong><pre>{c.content}</pre></section>
      </div>
      <MergeEditor text={body} change={edit} />
      <small>{operations[op]} · 基线 {version(base)}{same && ' · 当前已是此基线'}</small>
      <Problem message={action.error} />
      <div className="row actions wrap"><Button disabled={action.busy} onClick={close}>取消</Button>
        <Button variant="primary" disabled={action.busy || blocked || same || (other && (!block || !key.trim()))}
          onClick={() => void action.run(async () => {
            await rpc('memory/refresh_baseline', { team: team.name, ...refOf(item), entry_version: base ?? null, content: body,
              ...(other && { target: { block, key: key.trim() }, operation: op }) })
            toast.success('草稿基线已更新，请重新审阅')
            refresh()
            close()
          })}>确认更新基线</Button></div>
    </section>
  </Modal>
}
