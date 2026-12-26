import { useEffect, useState } from 'react'
import { RefreshCw, Trash2 } from 'lucide-react'
import { Button, namedOptions } from '../components/ui'
import { JsonField, SelectField, StringListField, TextField, ToggleField } from './controls'
import { asRecord, asString, asStringArray, MODE_SUGGESTIONS, PI_BUILTIN_TOOLS, tomlLiteral, type ChangeFn, type PathPart } from './model'
import type { ModelInfo } from '../protocol/types'
import { modelQuery, type RoleEntry, type EditorRequest } from './roles'

export function RoleOptions({
  prefix,
  adapter,
  options,
  onChange,
}: {
  prefix: PathPart[]
  adapter?: string
  options: Record<string, unknown>
  onChange: ChangeFn
}) {
  const [newKey, setNewKey] = useState('')
  const [newValue, setNewValue] = useState('')
  const [addError, setAddError] = useState('')

  const isPi = adapter === 'pi'
  const piKeys = new Set(['auth_home', 'auto_compaction', 'auto_retry', 'no_context_files', 'builtin_tools'])
  const extraKeys = Object.keys(options).filter((k) => !isPi || !piKeys.has(k))

  function addCustomOption() {
    const key = newKey.trim()
    if (!key) {
      setAddError('请输入选项键名')
      return
    }
    if (Object.hasOwn(options, key)) {
      setAddError(`选项 ${key} 已存在`)
      return
    }
    try {
      const parsed: unknown = JSON.parse(newValue)
      const raw = tomlLiteral(parsed)
      onChange([...prefix, key], parsed, raw)
      setNewKey('')
      setNewValue('')
      setAddError('')
    } catch (err) {
      setAddError(err instanceof Error ? err.message : '请输入合法的 JSON 值')
    }
  }

  return (
    <div className="stack">
      {isPi && (
        <div className="stack sub-card">
          <h3>Pi 适配器选项</h3>
          <div className="form-grid">
            <TextField
              label="凭据与模型目录"
              value={typeof options.auth_home === 'string' ? options.auth_home : undefined}
              monospace
              placeholder="默认 PI_CODING_AGENT_DIR 或 ~/.pi/agent"
              onChange={(v) => onChange([...prefix, 'auth_home'], v, v === undefined ? null : tomlLiteral(v))}
            />
            <div className="stack">
              <ToggleField
                label="上下文自动压缩"
                checked={typeof options.auto_compaction === 'boolean' ? options.auto_compaction : true}
                explicit={Object.hasOwn(options, 'auto_compaction')}
                onChange={(v) => onChange([...prefix, 'auto_compaction'], v, tomlLiteral(v))}
                onReset={() => onChange([...prefix, 'auto_compaction'], undefined, null)}
              />
              <ToggleField
                label="模型请求自动重试"
                checked={typeof options.auto_retry === 'boolean' ? options.auto_retry : false}
                explicit={Object.hasOwn(options, 'auto_retry')}
                onChange={(v) => onChange([...prefix, 'auto_retry'], v, tomlLiteral(v))}
                onReset={() => onChange([...prefix, 'auto_retry'], undefined, null)}
              />
              <ToggleField
                label="禁用目录上下文文件"
                checked={typeof options.no_context_files === 'boolean' ? options.no_context_files : false}
                explicit={Object.hasOwn(options, 'no_context_files')}
                onChange={(v) => onChange([...prefix, 'no_context_files'], v, tomlLiteral(v))}
                onReset={() => onChange([...prefix, 'no_context_files'], undefined, null)}
              />
            </div>
          </div>
          <StringListField
            label="启用的内置工具集"
            values={asStringArray(options.builtin_tools)}
            suggestions={PI_BUILTIN_TOOLS}
            allowCustom={false}
            help="留空表示使用全部默认内置工具（read、bash、edit、write、grep、find、ls）。"
            onChange={(next, remove) =>
              onChange([...prefix, 'builtin_tools'], remove ? undefined : next, remove ? null : tomlLiteral(next))
            }
          />
        </div>
      )}

      {(!isPi || extraKeys.length > 0) && (
        <div className="stack sub-card">
          <h3>{isPi ? '其他扩展选项' : '适配器专属选项'}</h3>
          {extraKeys.map((key) => (
            <div key={key} className="stack">
              <div className="row spread">
                <code className="kv-key">{key}</code>
                <Button
                  variant="ghost"
                  className="reset-inline"
                  onClick={() => onChange([...prefix, key], undefined, null)}
                >
                  <Trash2 size={13} /> 删除选项
                </Button>
              </div>
              <JsonField
                label={`options.${key}`}
                value={options[key]}
                rows={2}
                required
                onChange={(parsed, raw) => onChange([...prefix, key], parsed, raw)}
              />
            </div>
          ))}
          {!isPi && (
            <div className="stack">
              <div className="kv-add">
                <input
                  className="mono"
                  aria-label="新增选项键名"
                  placeholder="选项键，如 modelProvider"
                  value={newKey}
                  data-pending={newKey.trim() ? true : undefined}
                  onChange={(e) => {
                    setNewKey(e.target.value)
                    setAddError('')
                  }}
                />
                <input
                  className="mono"
                  aria-label="新增选项 JSON 值"
                  placeholder='JSON 值，如 "gemini" 或 true'
                  value={newValue}
                  data-pending={newValue.trim() ? true : undefined}
                  onChange={(e) => {
                    setNewValue(e.target.value)
                    setAddError('')
                  }}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter' && !e.nativeEvent.isComposing) {
                      e.preventDefault()
                      addCustomOption()
                    }
                  }}
                />
                <Button variant="outline" onClick={addCustomOption}>
                  添加选项
                </Button>
              </div>
              {addError && (
                <small className="field-error" role="alert">
                  {addError}
                </small>
              )}
            </div>
          )}
        </div>
      )}
    </div>
  )
}


interface ModelList { models: ModelInfo[]; supported: boolean }

export function RoleEngine({ role, saved, global, request, onChange }: {
  role: RoleEntry; saved: Record<string, unknown>; global: Record<string, unknown>
  request: EditorRequest; onChange: ChangeFn
}) {
  const { data, path } = role
  const engines = asRecord(global.engines)
  const name = asString(data.engine)
  const adapter = asString(asRecord(engines[name]).adapter)
  const model = asString(data.model)
  const mode = asString(data.mode)
  const thinking = asString(data.thinking)
  const [revision, refresh] = useState(0)
  const [result, setResult] = useState<{ key: string; value?: ModelList; error?: string }>()
  const params = modelQuery(name, saved, role.id)
  const key = JSON.stringify([params, revision])
  const listed = result?.key === key ? result : undefined
  useEffect(() => {
    if (!name || !adapter) return
    let active = true
    request<ModelList>('models', params)
      .then(value => { if (active) setResult({ key, value }) })
      .catch(error => { if (active) setResult({ key, error: String(error) }) })
    return () => { active = false }
  }, [request, key, name, adapter, saved, global])
  const models = listed?.value?.models ?? []
  const selected = models.find(item => item.id === model)
  const levels = selected?.thinking_levels
  const modes = MODE_SUGGESTIONS[adapter] ?? []
  const set = (field: string, next?: string) => onChange([...path, field], next, next ? tomlLiteral(next) : null)
  const changed = !!saved.name && !('team' in params)
  return <>
    <SelectField label="引擎" value={name || undefined} required
      help={name && !adapter ? '请先保存新引擎，再查询模型。' : changed ? '新角色或切换引擎后仅查询已登记引擎的默认模型。请复核参数、模式、工具和技能。' : undefined}
      options={namedOptions(Object.keys(engines))} onChange={value => set('engine', value)} />
    <div className="stack">
      <SelectField label="模型" unsetLabel="使用引擎默认" value={model || undefined}
        options={models.map(m => ({ value: m.id, label: m.label && m.label !== m.id ? m.id + ' · ' + m.label : m.id }))}
        onChange={value => set('model', value)} />
      <div className="row wrap">
        <Button variant="ghost" disabled={!adapter || !listed} onClick={() => refresh(n => n + 1)}>
          <RefreshCw size={14} /> 刷新模型
        </Button>
        {adapter && !listed && <small role="status">正在查询模型…</small>}
        {listed?.error && <small className="field-error" role="alert">查询失败，仍可手动输入。{listed.error}</small>}
        {listed?.value && !models.length && <small className="muted">{listed.value.supported ? '未找到可用模型' : '引擎未提供模型查询'}，可手动输入。</small>}
        {!!models.length && model && !selected && <small className="field-error">已存模型在当前列表不可用，请核对。</small>}
      </div>
      <TextField label="自定义模型 ID" monospace value={model || undefined} placeholder="省略时使用引擎默认"
        onChange={value => set('model', value)} />
    </div>
    <SelectField label="思考强度" unsetLabel="使用引擎默认" value={thinking || undefined} disabled={levels?.length === 0}
      options={namedOptions(levels ?? ['off','minimal','low','medium','high','xhigh','max'])}
      help={levels?.length === 0 ? '所选模型不支持思考强度。' : !levels ? '引擎未提供档位列表，仅展示常用档位。'
        : thinking && !levels.includes(thinking) ? '当前值不在所选模型的档位中，请改选或清空。' : undefined}
      onChange={value => set('thinking', value)} />
    {levels?.length === 0 && thinking && <Button onClick={() => set('thinking')}>清空不支持的思考强度</Button>}
    <SelectField label="权限模式" value={mode || undefined}
      unsetLabel={role.position === 'member' ? '默认 · full-access' : '使用引擎默认'}
      options={namedOptions(modes)} onChange={value => set('mode', value)}
      help={mode && !modes.includes(mode) ? '无法确认已存模式，请核对引擎支持的权限。'
        : role.position !== 'member' ? '任何模式均不能解除此位置的原生读写、执行及委派限制。'
        : '默认直接执行原生工具。只读附加目录不会自动收紧全权限模式。'} />
    <details className="detail">
      <summary>引擎高级参数</summary>
      <RoleOptions prefix={[...path, 'options']} adapter={adapter} options={asRecord(data.options)} onChange={onChange} />
    </details>
  </>
}
