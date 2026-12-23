import { drivers } from '../components/drivers'
import { ChevronDown, ChevronRight, Plus, Trash2 } from 'lucide-react'
import { useState } from 'react'
import { Blank, Button, IconButton } from '../components/ui'
import {
  NumberField,
  ToggleField,
  SectionCard,
  SelectField,
  StringListField,
  TextareaField,
  TextField,
} from './controls'
import {
  asRecord,
  asString,
  asStringArray,
  isRecord,
  tomlLiteral,
} from './model'
import type { ChangeFn, PathPart } from './model'

export function TemplateForm({
  data,
  prefix = [],
  team,
  onChange,
}: {
  data: Record<string, unknown>
  prefix?: PathPart[]
  team: Record<string, unknown>
  onChange: ChangeFn
}) {
  const [collapsedSteps, setCollapsedSteps] = useState<Record<string, boolean>>({})
  const memberIds = Array.isArray(team.members)
    ? team.members.map((m) => (isRecord(m) && !m.role && typeof m.id === 'string' ? m.id : '')).filter(Boolean)
    : []
  const steps = Array.isArray(data.reference_flow) ? data.reference_flow : []

  function setField(key: string, value: unknown, remove = false) {
    if (remove || value === undefined) onChange([...prefix, key], undefined, null)
    else onChange([...prefix, key], value, tomlLiteral(value))
  }

  function addStep() {
    const initial = { member: memberIds[0] ?? '', brief: '' }
    onChange([...prefix, 'reference_flow', steps.length], initial, tomlLiteral(initial))
    setCollapsedSteps((prev) => ({ ...prev, [steps.length]: false }))
  }

  function removeStep(idx: number) {
    onChange([...prefix, 'reference_flow', idx], undefined, null)
  }

  return (
    <div className="stack">
      <SectionCard
        title="模板基本信息"
        subtitle="id 用于 CLI --template 引用，prompt 支持 {参数名} 占位替换。"
      >
        <div className="form-grid-3">
          <TextField
            label="模板标识"
            value={asString(data.id)}
            required
            optional={false}
            monospace
            placeholder="例如 release-check"
            onChange={(v) => setField('id', v ?? '')}
          />
          <TextField
            label="模板标题"
            value={asString(data.title)}
            required
            optional={false}
            placeholder="展示用名称"
            onChange={(v) => setField('title', v ?? '')}
          />
          {(['max_turns', 'max_cards'] as const).map(key => <NumberField key={key}
            label={`${key === 'max_turns' ? '每次分派轮数上限' : '任务卡上限'}`}
            value={typeof data[key] === 'number' ? data[key] : undefined}
            min={1} placeholder="沿用全局设置" onChange={v => setField(key, v)} />)}
          <ToggleField label="按来源建议自动派发"
            checked={data.hint_dispatch === true} explicit={Object.hasOwn(data, 'hint_dispatch')}
            help="未设置时沿用全局设置。开启后也适用于手动驱动的任务。"
            onChange={v => setField('hint_dispatch', v)} onReset={() => setField('hint_dispatch', undefined)} />
          <SelectField
            label="默认驱动方"
            value={typeof data.driver === 'string' ? data.driver : undefined}
            unsetLabel="使用默认（me）"
            options={[...drivers]}
            onChange={(v) => setField('driver', v, v === undefined)}
          />
        </div>
        <StringListField
          label="限定参与成员"
          values={asStringArray(data.members)}
          suggestions={memberIds}
          placeholder="留空表示可使用项目组全部成员"
          onChange={(next, remove) => setField('members', next, remove)}
        />
        <StringListField label="模板记忆块" values={asStringArray(asRecord(data.memory).blocks)}
          suggestions={asStringArray(asRecord(team.memory).blocks)}
          onChange={(v, remove) => onChange([...prefix, 'memory', 'blocks'], remove ? undefined : v, remove ? null : tomlLiteral(v))} />
        <StringListField label="模板记忆引用" placeholder="块名/条目键"
          values={Array.isArray(asRecord(data.memory).refs) ? (asRecord(data.memory).refs as Record<string, string>[]).map(r => `${r.block}/${r.key}`) : []}
          onChange={(values, remove) => {
            const refs = values.map(v => { const [block, ...key] = v.split('/'); return { block, key: key.join('/') } })
            onChange([...prefix, 'memory', 'refs'], remove ? undefined : refs, remove ? null : tomlLiteral(refs))
          }} />
        <TextareaField
          label="任务提示词"
          value={asString(data.prompt)}
          required
          optional={false}
          rows={5}
          placeholder="描述任务目标、范围与完成标准，可用 {参数名} 占位"
          onChange={(v) => setField('prompt', v ?? '')}
        />
      </SectionCard>

      <SectionCard
        title="分工示例"
        items={steps.map((_, index) => String(index))} setCollapsed={setCollapsedSteps}
        itemNames={steps.map((item, i) => `示例 #${i} ${asString(asRecord(item).member)}`)}
        subtitle="保存供编辑模板时参考的成员与说明。创建任务时仅使用上方的提示词、成员范围、驱动方式和任务设置。"
        badge={<span className="badge muted mono">{steps.length} 项</span>}
        actions={
          <Button variant="primary" onClick={addStep}>
            <Plus size={15} /> 添加示例
          </Button>
        }
      >
        {!steps.length && <Blank>暂未配置分工示例。</Blank>}
        {steps.map((rawStep, idx) => {
          const step = asRecord(rawStep)
          const stepPrefix: PathPart[] = [...prefix, 'reference_flow', idx]
          const collapsed = !!collapsedSteps[idx]
          return (
            <div key={idx} className={`config-item-card ${collapsed ? 'collapsed' : ''}`}>
              <div className="row spread config-item-head">
                <button
                  type="button"
                  className="config-item-summary"
                  aria-expanded={!collapsed}
                  onClick={() => setCollapsedSteps((prev) => ({ ...prev, [idx]: !collapsed }))}
                >
                  {collapsed ? <ChevronRight size={16} /> : <ChevronDown size={16} />}
                  <strong className="mono">示例 #{idx}</strong>
                  {typeof step.member === 'string' && step.member && (
                    <span className="badge brand mono">{step.member}</span>
                  )}
                </button>
                <IconButton label={`删除示例 #${idx}`} variant="danger" onClick={() => removeStep(idx)}>
                  <Trash2 size={15} />
                </IconButton>
              </div>
              {!collapsed && (
                <div className="stack config-item-body">
                  <div className="form-grid-2">
                    {memberIds.length > 0 ? (
                      <SelectField
                        label="执行成员"
                        value={asString(step.member) || undefined}
                        required
                        options={memberIds.map((m) => ({ value: m, label: m }))}
                        onChange={(v) => onChange([...stepPrefix, 'member'], v ?? '', tomlLiteral(v ?? ''))}
                      />
                    ) : (
                      <TextField
                        label="执行成员"
                        value={asString(step.member)}
                        required
                        optional={false}
                        monospace
                        placeholder="成员 ID"
                        onChange={(v) => onChange([...stepPrefix, 'member'], v ?? '', tomlLiteral(v ?? ''))}
                      />
                    )}
                  </div>
                  <TextareaField
                    label="分派说明"
                    value={asString(step.brief)}
                    required
                    optional={false}
                    rows={3}
                    placeholder="填写给该成员的分派任务说明"
                    onChange={(v) => onChange([...stepPrefix, 'brief'], v ?? '', tomlLiteral(v ?? ''))}
                  />
                </div>
              )}
            </div>
          )
        })}
      </SectionCard>
    </div>
  )
}
