import { useState } from 'react'
import { ArrowDownToLine, ArrowUpFromLine, GitMerge, Sparkles } from 'lucide-react'
import { Button, Problem } from '../components/ui'
import { rpc } from '../store'
import { MergeEditor, Patch, PublishFiles, SensitiveNote } from './compare'
import { useAction, useDesk } from './hooks'
import { version, type Binding, type Block, type Publication, type Sync } from './model'

type Operation = 'initialize' | 'merge' | 'push'
interface GitPreview {
  binding?: Binding; base?: string; local?: string; remote?: string; commit?: string; commits?: string[]
  shared?: string[]; content?: string; message?: string; author?: string; committer?: string
  conflicts?: { path: string; base: string; local: string; remote: string; merged: string; ranges: { start: number; end: number }[] }[]
  diff?: string; publication?: Publication; preview_token?: string
  sensitive?: boolean | null
}
const status: Record<string, string> = {
  up_to_date: '与远端一致', ahead: '本地领先', behind: '本地落后', unavailable: '远端不可用', diverged: '分支已分叉',
}
const labels: Record<Operation, string> = { initialize: '初始化分支', merge: '创建合并提交', push: '推送到远端' }

export function GitSource({ block, close }: { block: Block; close: () => void }) {
  const { team, refresh, assist, mergeEdits } = useDesk()
  const action = useAction()
  const [preview, set] = useState<{ kind: Operation; data: GitPreview }>()
  const [edits, change] = useState<Record<string, string>>({})
  const [reply, report] = useState<string>()
  const params = { team: team.name, block: block.block }
  const state = block.sync
  const data = preview?.data
  const pending = block.pending ?? []
  const sync = state?.sync_state === 'up_to_date' && pending.length ? 'ahead' : state?.sync_state
  // 请管理员核对某一段时，只保留本窗口的编辑。返回后先重新预览，两端版本完全一致才可继续。
  function versions(source: GitPreview) {
    return JSON.stringify([block.binding?.url, block.binding?.branch, source.base, source.local, source.remote])
  }
  function request(kind: Operation, resolve = false) {
    void action.run(async () => {
      const args = kind === 'merge' ? {
        local: resolve ? data?.local : block.commit, remote: resolve ? data?.remote : state?.remote,
        resolutions: resolve ? Object.entries(edits).map(([path, content]) => ({ path, content })) : [],
      } : {}
      const result = await rpc<GitPreview>('memory/' + kind + '_preview', { ...params, ...args })
      const prior = kind === 'merge' && !resolve ? mergeEdits.get(block.block) : undefined
      const restore = prior?.versions === versions(result) ? prior.files : undefined
      change(Object.fromEntries((result.conflicts ?? []).map(c => [c.path, restore?.[c.path] ?? c.merged])))
      set({ kind, data: result })
      report(prior && (restore ? '已恢复当前窗口的合并编辑，请继续核对。' : '版本已变化，未套用上次的解决内容。'))
    })
  }
  function confirm(kind: Operation) {
    void action.run(async () => {
      const response = await rpc<{ push_state?: string; error?: string; commit?: string }>('memory/' + kind, {
        ...params, preview_token: data?.preview_token,
      })
      if (kind === 'merge') mergeEdits.delete(block.block)
      set(undefined)
      refresh()
      if (response.push_state === 'failed') {
        throw new Error(response.error || '无法确认推送成功，本地提交保留。请重新获取远端并核对。')
      }
      const message = kind === 'push' ? '已推送到远端' : '已在本机' + labels[kind] + '，尚未推送'
      report(message)
    })
  }
  return <section className="mem-box stack">
    <h3>Git 同步 · {status[sync || ''] || '尚未获取'}</h3>
    <code>{block.binding?.url} · {block.binding?.branch}</code>
    <dl className="mem-fields">
      <dt>本地</dt><dd><code>{block.commit || state?.local || '无'}</code></dd>
      <dt>上次获取</dt><dd><code>{state?.remote || '未找到远端分支'}</code></dd>
      <dt>同步时间</dt><dd>{state?.synced ? new Date(state.synced).toLocaleString() : '—'}</dd>
    </dl>
    {state?.error && <p className="warning">{state.error}</p>}
    {!!state?.failed.length && <p className="warning">上次推送失败 · 本地提交已保留</p>}
    {pending.length > 0 && <details className="mem-details"><summary>待推送 · {pending.length} 个提交</summary>
      {pending.map(line => <code key={line}>{line}</code>)}</details>}
    {!preview && <div className="row wrap">
      <Button disabled={action.busy} onClick={() => void action.run(async () => {
        const result = await rpc<Sync>('memory/fetch', params)
        report(result.error || status[result.sync_state] || result.sync_state)
        refresh()
      })}><ArrowDownToLine size={15} />获取远端更新</Button>
      {block.can_initialize && <Button disabled={action.busy}
        onClick={() => request('initialize')}>预览初始化</Button>}
      {sync === 'diverged' && block.writable && <Button disabled={action.busy} onClick={() => request('merge')}><GitMerge size={15} />预览合并</Button>}
      {block.writable && !!pending.length && sync !== 'diverged' && <Button disabled={action.busy}
        onClick={() => request('push')}><ArrowUpFromLine size={15} />预览推送</Button>}
    </div>}
    {preview && data && <>
      <h3>预览 · {labels[preview.kind]}</h3>
      {data.binding && <code>{data.binding.url} · {data.binding.branch}</code>}
      {data.shared && <small>挂载组　{data.shared.join('、')}</small>}
      {preview.kind === 'initialize' && <>
        <div className="mem-note">将在本机新建独立分支和 MEMORY.md，推送需要另外确认。</div>
        <SensitiveNote detected={data.sensitive === true} />
        <pre className="mem-text">{data.content}</pre>
        <p>{data.message} · 作者 {data.author} · 提交者 {data.committer}</p>
      </>}
      {preview.kind === 'push' && <>
        <div className="mem-note warning">推送后远端读者将能查看以下提交和文件变更。</div>
        {data.sensitive === true && <div className="mem-note warning">待推送的提交可能包含敏感内容。请逐笔核对，后续删除的内容也会保留在 Git 历史中。</div>}
        {data.sensitive === null && <div className="mem-note warning">未能完成敏感内容检查，请自行核对各笔提交。</div>}
        <span>远端 {version(data.remote)} → 本地 {version(data.commit)}</span>
        {data.commits?.map(c => <code key={c}>{c}</code>)}
        <Patch diff={data.diff} />
      </>}
      {!!data.conflicts?.length && <>
        <p>共同基线 {version(data.base)} · 本地 {version(data.local)} · 远端 {version(data.remote)}</p>
        {data.conflicts.map(file => <div key={file.path} className="stack">
          <strong>冲突文件 · {file.path}</strong>
          <MergeEditor text={edits[file.path] ?? file.merged} left="本地版本" right="远端版本"
            change={value => {
              const files = { ...edits, [file.path]: value }
              mergeEdits.set(block.block, { versions: versions(data), files })
              change(files)
            }} />
          <small>管理员只收到选中的原始冲突段。行号按合并前的冲突文件计算。</small>
          {file.ranges.map((range, index) => <Button key={index} onClick={() => {
            if (!data.local || !data.remote) return
            close()
            assist([{ value: { kind: 'git_conflict', block: block.block, path: file.path, local: data.local, remote: data.remote, index },
              title: `${file.path} · 冲突 ${index + 1}` }], false, '请对照共同基线、本地版本和远端版本，说明这段冲突的解决方案。')
          }}><Sparkles size={14} />请管理员协助 · 原始冲突 {index + 1} · 第 {range.start}–{range.end} 行</Button>)}
        </div>)}
        <div className="row wrap">
          <Button disabled={action.busy} onClick={() => request('merge', true)}>重新预览合并结果</Button>
        </div>
      </>}
      {data.publication && <PublishFiles plan={data.publication} diff={data.diff} />}
      <div className="row actions wrap">
        <Button disabled={action.busy} onClick={() => {
          if (preview.kind === 'merge') mergeEdits.delete(block.block)
          set(undefined)
        }}>取消</Button>
        {data.preview_token && <Button variant="primary" disabled={action.busy}
          onClick={() => confirm(preview.kind)}>确认{labels[preview.kind]}</Button>}
      </div>
    </>}
    {reply && <p role="status">{reply}</p>}
    <Problem message={action.error} />
  </section>
}
