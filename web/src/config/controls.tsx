import { Plus, RotateCcw, Trash2, X } from 'lucide-react'
import { useEffect, useId, useRef, useState } from 'react'
import type { ReactNode } from 'react'
import { Button, IconButton, Picker } from '../components/ui'
import { tomlLiteral } from './model'

const UNSET = '__unset__'

export function SectionCard({
  title,
  subtitle,
  badge,
  actions,
  items,
  itemNames,
  setCollapsed,
  children,
}: {
  title: string
  subtitle?: string
  badge?: ReactNode
  actions?: ReactNode
  items?: string[]
  itemNames?: string[]
  setCollapsed?: React.Dispatch<React.SetStateAction<Record<string, boolean>>>
  children: ReactNode
}) {
  const section = useRef<HTMLElement>(null)
  return (
    <section ref={section} className="card padded stack config-card">
      <div className="row spread wrap config-card-head">
        <div className="stack config-card-title">
          <div className="row wrap">
            <h2>{title}</h2>
            {badge}
          </div>
          {subtitle && <p className="muted small">{subtitle}</p>}
        </div>
        {!!items?.length && setCollapsed && <div className="row wrap">
          <Picker label={title+' · 按名称跳转'} value="" placeholder="按名称跳转"
            options={items.map((key,index) => ({value:String(index),label:itemNames?.[index] || key.slice(key.indexOf(':')+1)}))}
            change={value => {
              const index = Number(value)
              setCollapsed(prev => ({...prev,[items[index]]:false}))
              requestAnimationFrame(() => {
                const target = [...section.current?.querySelectorAll<HTMLButtonElement>('.config-item-summary') ?? []]
                  .filter(button => button.closest('.config-card') === section.current)[index]
                target?.focus()
                target?.scrollIntoView({block:'start'})
              })
            }}/>
          {[false, true].map(collapse => <Button key={String(collapse)} variant="ghost" data-collapse-all={collapse}
            onClick={() => setCollapsed(prev => ({
              ...prev, ...Object.fromEntries(items.map(key => [key, collapse])),
            }))}>{collapse ? '全部收起' : '全部展开'}</Button>)}
        </div>}
        {actions && <div className="row wrap">{actions}</div>}
      </div>
      {children}
    </section>
  )
}

export function TextField({
  label,
  value,
  onChange,
  placeholder,
  help,
  required = false,
  optional = true,
  monospace = false,
  suggestions,
  disabled,
}: {
  label: string
  value: string | undefined
  onChange: (next: string | undefined) => void
  placeholder?: string
  help?: string
  required?: boolean
  optional?: boolean
  monospace?: boolean
  suggestions?: string[]
  disabled?: boolean
}) {
  const inputId = useId()
  return (
    <div className="field">
      <label htmlFor={inputId}>
        <span className={`field-label ${required ? 'required' : ''}`}>{label}</span>
      </label>
      <input
        id={inputId}
        aria-describedby={help ? inputId+"-help" : undefined}
        className={monospace ? 'mono' : undefined}
        value={value ?? ''}
        required={required}
        disabled={disabled}
        placeholder={placeholder}
        onChange={(e) => {
          const next = e.target.value
          if (optional && !required && next === '') onChange(undefined)
          else onChange(next)
        }}
      />
      {suggestions && suggestions.length > 0 && (
        <div className="row wrap chip-list" role="group" aria-label={`${label} 候选项`}>
          {suggestions.map((item) => {
            const active = value === item
            return (
              <button
                key={item}
                type="button"
                className={`chip-toggle mono ${active ? 'active' : ''}`}
                aria-pressed={active}
                onClick={() => {
                  if (active && optional && !required) onChange(undefined)
                  else onChange(item)
                }}
              >
                {item}
              </button>
            )
          })}
        </div>
      )}
      {help && <small id={inputId+"-help"} className="field-help">{help}</small>}
    </div>
  )
}

export function TextareaField({
  label,
  value,
  onChange,
  placeholder,
  help,
  rows = 3,
  required = false,
  optional = true,
  monospace = false,
}: {
  label: string
  value: string | undefined
  onChange: (next: string | undefined) => void
  placeholder?: string
  help?: string
  rows?: number
  required?: boolean
  optional?: boolean
  monospace?: boolean
}) {
  const inputId = useId()
  return (
    <div className="field">
      <label htmlFor={inputId}>
        <span className={`field-label ${required ? 'required' : ''}`}>{label}</span>
      </label>
      <textarea
        id={inputId}
        aria-describedby={help ? inputId+"-help" : undefined}
        className={monospace ? 'mono' : undefined}
        rows={rows}
        value={value ?? ''}
        required={required}
        placeholder={placeholder}
        spellCheck={monospace ? false : undefined}
        onChange={(e) => {
          const next = e.target.value
          if (optional && !required && next === '') onChange(undefined)
          else onChange(next)
        }}
      />
      {help && <small id={inputId+"-help"} className="field-help">{help}</small>}
    </div>
  )
}

export function NumberField({
  label,
  value,
  onChange,
  integer = true,
  min,
  placeholder,
  help,
  required = false,
}: {
  label: string
  value: number | undefined
  onChange: (next: number | undefined, raw: string | null) => void
  integer?: boolean
  min?: number
  placeholder?: string
  help?: string
  required?: boolean
}) {
  const inputId = useId()
  const [text, setText] = useState(value === undefined ? '' : String(value))
  const [error, setError] = useState('')

  useEffect(() => {
    setText(value === undefined ? '' : String(value))
    setError('')
  }, [value])

  return (
    <div className="field">
      <label htmlFor={inputId}>
        <span className={`field-label ${required ? 'required' : ''}`}>{label}</span>
      </label>
      <input
        id={inputId}
        aria-describedby={error ? inputId+"-error" : help ? inputId+"-help" : undefined}
        className="mono"
        inputMode={integer ? 'numeric' : 'decimal'}
        value={text}
        required={required}
        placeholder={placeholder}
        aria-invalid={error ? 'true' : undefined}
        onChange={(e) => {
          const raw = e.target.value
          setText(raw)
          const trimmed = raw.trim()
          if (trimmed === '') {
            if (required) {
              setError('请输入有效数字')
              e.target.setCustomValidity('请输入有效数字')
            } else {
              setError('')
              e.target.setCustomValidity('')
              onChange(undefined, null)
            }
            return
          }
          const pattern = integer
            ? /^-?(0|[1-9]\d*)$/
            : /^-?(0|[1-9]\d*)(\.\d+)?([eE][+-]?\d+)?$/
          const parsed = Number(trimmed)
          if (!pattern.test(trimmed) || !Number.isFinite(parsed) || (min !== undefined && parsed < min)) {
            const msg = min !== undefined ? `请输入不小于 ${min} 的有效数字` : '请输入有效数字'
            setError(msg)
            e.target.setCustomValidity(msg)
            return
          }
          setError('')
          e.target.setCustomValidity('')
          onChange(parsed, trimmed)
        }}
      />
      {error && <small id={inputId+"-error"} className="field-error" role="alert">{error}</small>}
      {help && <small id={inputId+"-help"} className="field-help">{help}</small>}
    </div>
  )
}

export function SelectField({
  label,
  value,
  options,
  onChange,
  unsetLabel,
  disabled,
  help,
  required = false,
}: {
  label: string
  value: string | undefined
  options: { value: string; label: string }[]
  onChange: (next: string | undefined) => void
  unsetLabel?: string
  disabled?: boolean
  help?: string
  required?: boolean
}) {
  const description = useId()
  const allOptions = [
    ...(unsetLabel ? [{ value: UNSET, label: unsetLabel }] : []),
    ...options,
    ...(value && !options.some((o) => o.value === value) ? [{ value, label: `${value}（当前已存）` }] : []),
  ]
  const current = value ?? (unsetLabel ? UNSET : '')
  return (
    <div className="field">
      <span className={`field-label ${required ? 'required' : ''}`}>{label}</span>
      <Picker
        label={label}
        disabled={disabled}
        describedBy={help ? description : undefined}
        value={current}
        options={allOptions}
        change={(next) => onChange(next === UNSET ? undefined : next)}
      />
      {help && <small id={description} className="field-help">{help}</small>}
    </div>
  )
}

export function ToggleField({
  label,
  checked,
  explicit,
  onChange,
  onReset,
  help,
}: {
  label: string
  checked: boolean
  explicit?: boolean
  onChange: (next: boolean) => void
  onReset?: () => void
  help?: string
}) {
  return (
    <div className="field">
      <div className="row spread wrap">
        <label className="toggle-label">
          <input
            type="checkbox"
            checked={checked}
            onChange={(e) => onChange(e.target.checked)}
          />
          <span>{label}</span>
        </label>
        {explicit && onReset && (
          <Button variant="ghost" className="reset-inline" onClick={onReset} title="移除显式配置，恢复默认">
            <RotateCcw size={13} /> 恢复默认
          </Button>
        )}
      </div>
      {help && <small className="field-help">{help}</small>}
    </div>
  )
}

export function StringListField({
  label,
  values,
  onChange,
  suggestions,
  placeholder = '输入后按回车或点添加',
  help,
  allowCustom = true,
  keepEmpty = false,
}: {
  label: string
  values: string[]
  onChange: (next: string[], removeKey?: boolean) => void
  suggestions?: string[]
  placeholder?: string
  help?: string
  allowCustom?: boolean
  keepEmpty?: boolean
}) {
  const [draft, setDraft] = useState('')
  const inputId = useId()

  function commit(next: string[]) {
    onChange(next, !keepEmpty && next.length === 0)
  }

  function addItem() {
    const item = draft.trim()
    if (!item) return
    if (!values.includes(item)) commit([...values, item])
    setDraft('')
  }

  function toggleSuggestion(item: string) {
    if (values.includes(item)) commit(values.filter((v) => v !== item))
    else commit([...values, item])
  }

  return (
    <div className="field">
      <label htmlFor={inputId}>
        <span className="field-label">{label}</span>
      </label>
      {suggestions && suggestions.length > 0 && (
        <div className="row wrap chip-list" role="group" aria-label={`${label} 候选项`}>
          {suggestions.map((item) => {
            const active = values.includes(item)
            return (
              <button
                key={item}
                type="button"
                className={`chip-toggle mono ${active ? 'active' : ''}`}
                aria-pressed={active}
                onClick={() => toggleSuggestion(item)}
              >
                {active ? '✓ ' : '+ '}
                {item}
              </button>
            )
          })}
        </div>
      )}
      {values.length > 0 && (
        <div className="row wrap chip-list">
          {values.map((item, idx) => (
            <span key={`${item}-${idx}`} className="badge mono chip-value">
              <span>{item}</span>
              <button
                type="button"
                className="chip-remove"
                aria-label={`移除 ${item}`}
                onClick={() => commit(values.filter((_, i) => i !== idx))}
              >
                <X size={12} />
              </button>
            </span>
          ))}
        </div>
      )}
      {allowCustom && (
        <div className="row inline-add">
          <input
            id={inputId}
            value={draft}
            data-pending={draft.trim() ? true : undefined}
            placeholder={placeholder}
            onChange={(e) => setDraft(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && !e.nativeEvent.isComposing) {
                e.preventDefault()
                addItem()
              }
            }}
          />
          <Button variant="outline" onClick={addItem} disabled={!draft.trim()}>
            <Plus size={14} /> 添加
          </Button>
        </div>
      )}
      {help && <small className="field-help">{help}</small>}
    </div>
  )
}

export function KeyValueField({
  label,
  entries,
  onSet,
  onRemove,
  keyPlaceholder = '键名',
  valuePlaceholder = '值',
  help,
}: {
  label: string
  entries: Record<string, string>
  onSet: (key: string, value: string) => void
  onRemove: (key: string) => void
  keyPlaceholder?: string
  valuePlaceholder?: string
  help?: string
}) {
  const [newKey, setNewKey] = useState('')
  const [newVal, setNewVal] = useState('')
  const [error, setError] = useState('')
  const keys = Object.keys(entries)

  function add() {
    const k = newKey.trim()
    if (!k) {
      setError('请输入键名')
      return
    }
    if (Object.hasOwn(entries, k)) {
      setError(`键 ${k} 已存在`)
      return
    }
    setError('')
    onSet(k, newVal)
    setNewKey('')
    setNewVal('')
  }

  return (
    <div className="field">
      <span className="field-label">{label}</span>
      <div className="stack kv-list">
        {keys.map((key) => (
          <div key={key} className="kv-row">
            <code className="kv-key" title={key}>
              {key}
            </code>
            <input
              className="mono"
              aria-label={`${label} · ${key}`}
              value={entries[key]}
              onChange={(e) => onSet(key, e.target.value)}
            />
            <IconButton label={`删除 ${key}`} variant="ghost" onClick={() => onRemove(key)}>
              <Trash2 size={15} />
            </IconButton>
          </div>
        ))}
        <div className="kv-add">
          <input
            className="mono"
            aria-label={`${label} 新键名`}
            placeholder={keyPlaceholder}
            value={newKey}
            data-pending={newKey.trim() ? true : undefined}
            onChange={(e) => {
              setNewKey(e.target.value)
              setError('')
            }}
          />
          <input
            className="mono"
            aria-label={`${label} 新值`}
            placeholder={valuePlaceholder}
            value={newVal}
            data-pending={newVal.trim() ? true : undefined}
            onChange={(e) => setNewVal(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && !e.nativeEvent.isComposing) {
                e.preventDefault()
                add()
              }
            }}
          />
          <Button variant="outline" onClick={add}>
            <Plus size={14} /> 添加
          </Button>
        </div>
        {error && <small className="field-error" role="alert">{error}</small>}
      </div>
      {help && <small className="field-help">{help}</small>}
    </div>
  )
}

export function JsonField({
  label,
  value,
  onChange,
  placeholder,
  help,
  rows = 4,
  required = false,
}: {
  label: string
  value: unknown
  onChange: (parsed: unknown, rawLiteral: string | null) => void
  placeholder?: string
  help?: string
  rows?: number
  required?: boolean
}) {
  const inputId = useId()
  const serialized = value === undefined ? '' : JSON.stringify(value, null, 2)
  const [text, setText] = useState(serialized)
  const [error, setError] = useState('')

  useEffect(() => {
    setText(serialized)
    setError('')
  }, [serialized])

  return (
    <div className="field">
      <label htmlFor={inputId}>
        <span className={`field-label ${required ? 'required' : ''}`}>{label}</span>
      </label>
      <textarea
        id={inputId}
        aria-describedby={error ? inputId+"-error" : help ? inputId+"-help" : undefined}
        className="mono"
        rows={rows}
        spellCheck={false}
        placeholder={placeholder}
        value={text}
        aria-invalid={error ? 'true' : undefined}
        onChange={(e) => {
          const next = e.target.value
          setText(next)
          if (!next.trim()) {
            if (required) {
              setError('请输入合法的 JSON')
              e.target.setCustomValidity('请输入合法的 JSON')
            } else {
              setError('')
              e.target.setCustomValidity('')
              onChange(undefined, null)
            }
            return
          }
          try {
            const parsed: unknown = JSON.parse(next)
            const raw = tomlLiteral(parsed)
            setError('')
            e.target.setCustomValidity('')
            onChange(parsed, raw)
          } catch (err) {
            const msg = err instanceof Error ? err.message : String(err)
            setError(msg)
            e.target.setCustomValidity(msg)
          }
        }}
      />
      {error && <small id={inputId+"-error"} className="field-error" role="alert">{error}</small>}
      {help && <small id={inputId+"-help"} className="field-help">{help}</small>}
    </div>
  )
}

export function AddNamedBar({
  placeholder,
  buttonLabel,
  existingKeys,
  onAdd,
  validate,
}: {
  placeholder: string
  buttonLabel: string
  existingKeys: string[]
  onAdd: (name: string) => void
  validate?: (name: string) => string | null
}) {
  const [name, setName] = useState('')
  const [error, setError] = useState('')

  function submit() {
    const trimmed = name.trim()
    if (!trimmed) {
      setError('请输入名称')
      return
    }
    if (existingKeys.includes(trimmed)) {
      setError(`名称 ${trimmed} 已存在`)
      return
    }
    const issue = validate?.(trimmed)
    if (issue) {
      setError(issue)
      return
    }
    setError('')
    onAdd(trimmed)
    setName('')
  }

  return (
    <div className="stack add-named-bar">
      <div className="row wrap inline-add">
        <input
          className="mono"
          aria-label={placeholder}
          placeholder={placeholder}
          value={name}
          data-pending={name.trim() ? true : undefined}
          onChange={(e) => {
            setName(e.target.value)
            setError('')
          }}
          onKeyDown={(e) => {
            if (e.key === 'Enter' && !e.nativeEvent.isComposing) {
              e.preventDefault()
              submit()
            }
          }}
        />
        <Button variant="primary" onClick={submit}>
          <Plus size={15} /> {buttonLabel}
        </Button>
      </div>
      {error && <small className="field-error" role="alert">{error}</small>}
    </div>
  )
}
