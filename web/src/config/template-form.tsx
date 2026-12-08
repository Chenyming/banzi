import { ChevronDown, ChevronRight, Plus, Trash2 } from 'lucide-react'
import { useState } from 'react'
import { Blank, Button, IconButton } from '../components/ui'
import {
  NumberField,
  SectionCard,
  SelectField,
  StringListField,
  TextareaField,
  TextField,
} from './controls'
import {
  asNumberArray,
  asRecord,
  asString,
  asStringArray,
  isRecord,
  tomlLiteral,
} from './model'
import type { ChangeFn, PathPart } from './model'

const DRIVER_OPTIONS = [
  { value: 'me', label: 'me · 由我手动驱动' },
  { value: 'collab', label: 'collab · 与带队人协作' },
  { value: 'superagent', label: 'superagent · 由带队人自动驱动' },
]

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
  const [collapsedSteps, setCollapsedSteps] = useState<Record<number, boolean>>({})
  const memberIds = Array.isArray(team.members)
    ? team.members.map((m) => (isRecord(m) && typeof m.id === 'string' ? m.id : '')).filter(Boolean)
    : []
  const capabilityIds = Array.isArray(team.capabilities)
    ? team.capabilities.map((c) => (isRecord(c) && typeof c.id === 'string' ? c.id : '')).filter(Boolean)
    : []
  const rootNames = Object.keys(asRecord(team.roots))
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
            label="模板标识 · id"
            value={asString(data.id)}
            required
            optional={false}
            monospace
            placeholder="例如 release-check"
            onChange={(v) => setField('id', v ?? '')}
          />
          <TextField
            label="模板标题 · title"
            value={asString(data.title)}
            required
            optional={false}
            placeholder="展示用名称"
            onChange={(v) => setField('title', v ?? '')}
          />
          <SelectField
            label="默认驱动方 · driver"
            value={typeof data.driver === 'string' ? data.driver : undefined}
            unsetLabel="使用默认（me）"
            options={DRIVER_OPTIONS}
            onChange={(v) => setField('driver', v, v === undefined)}
          />
        </div>
        <StringListField
          label="限定参与成员 · members"
          values={asStringArray(data.members)}
          suggestions={memberIds}
          placeholder="留空表示可使用项目组全部成员"
          onChange={(next, remove) => setField('members', next, remove)}
        />
        <TextareaField
          label="任务提示词 · prompt"
          value={asString(data.prompt)}
          required
          optional={false}
          rows={5}
          placeholder="描述任务目标、范围与完成标准，可用 {参数名} 占位"
          onChange={(v) => setField('prompt', v ?? '')}
        />
      </SectionCard>

      <SectionCard
        title="参考流程 · reference_flow"
        subtitle="给带队人参考的步骤顺序，下标从 0 开始，系统不强制按此执行。"
        badge={<span className="badge muted mono">{steps.length} 步</span>}
        actions={
          <Button variant="primary" onClick={addStep}>
            <Plus size={15} /> 添加步骤
          </Button>
        }
      >
        {!steps.length && <Blank>暂未配置参考流程步骤。</Blank>}
        {steps.map((rawStep, idx) => {
          const step = asRecord(rawStep)
          const stepPrefix: PathPart[] = [...prefix, 'reference_flow', idx]
          const collapsed = !!collapsedSteps[idx]
          const request = isRecord(step.request) ? step.request : undefined
          const afterList = asNumberArray(step.after)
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
                  <strong className="mono">步骤 #{idx}</strong>
                  {typeof step.member === 'string' && step.member && (
                    <span className="badge brand mono">{step.member}</span>
                  )}
                  {afterList.length > 0 && (
                    <span className="badge muted mono">after: [{afterList.join(', ')}]</span>
                  )}
                  {request && <span className="badge warning mono">含能力请求</span>}
                </button>
                <IconButton label={`删除步骤 #${idx}`} variant="danger" onClick={() => removeStep(idx)}>
                  <Trash2 size={15} />
                </IconButton>
              </div>
              {!collapsed && (
                <div className="stack config-item-body">
                  <div className="form-grid-3">
                    {memberIds.length > 0 ? (
                      <SelectField
                        label="执行成员 · member"
                        value={asString(step.member) || undefined}
                        required
                        options={memberIds.map((m) => ({ value: m, label: m }))}
                        onChange={(v) => onChange([...stepPrefix, 'member'], v ?? '', tomlLiteral(v ?? ''))}
                      />
                    ) : (
                      <TextField
                        label="执行成员 · member"
                        value={asString(step.member)}
                        required
                        optional={false}
                        monospace
                        placeholder="成员 ID"
                        onChange={(v) => onChange([...stepPrefix, 'member'], v ?? '', tomlLiteral(v ?? ''))}
                      />
                    )}
                    <StringListField
                      label="依赖步骤下标 · after"
                      values={afterList.map(String)}
                      suggestions={steps
                        .map((_, i) => i)
                        .filter((i) => i < idx)
                        .map(String)}
                      placeholder="输入非负整数下标，如 0"
                      onChange={(next, remove) => {
                        const nums = next
                          .map((s) => Number(s.trim()))
                          .filter((n) => Number.isInteger(n) && n >= 0)
                        if (remove || !nums.length) onChange([...stepPrefix, 'after'], undefined, null)
                        else onChange([...stepPrefix, 'after'], nums, tomlLiteral(nums))
                      }}
                    />
                    <NumberField
                      label="续接步骤下标 · continue_of"
                      value={typeof step.continue_of === 'number' ? step.continue_of : undefined}
                      integer
                      min={0}
                      placeholder="省略表示新分派"
                      onChange={(v, raw) => onChange([...stepPrefix, 'continue_of'], v, raw)}
                    />
                  </div>
                  <TextareaField
                    label="分派说明 · brief"
                    value={asString(step.brief)}
                    required
                    optional={false}
                    rows={3}
                    placeholder="填写给该成员的分派任务说明"
                    onChange={(v) => onChange([...stepPrefix, 'brief'], v ?? '', tomlLiteral(v ?? ''))}
                  />
                  <div className="sub-card stack">
                    <div className="row spread wrap">
                      <h3>关联能力请求 · request</h3>
                      {request ? (
                        <Button
                          variant="danger"
                          onClick={() => onChange([...stepPrefix, 'request'], undefined, null)}
                        >
                          <Trash2 size={14} /> 移除请求
                        </Button>
                      ) : (
                        <Button
                          variant="outline"
                          onClick={() => {
                            const init = {
                              capability: capabilityIds[0] ?? '',
                              requester: memberIds[0] ?? '',
                              args: '{}',
                            }
                            onChange([...stepPrefix, 'request'], init, tomlLiteral(init))
                          }}
                        >
                          <Plus size={14} /> 附加能力请求
                        </Button>
                      )}
                    </div>
                    {request && (
                      <div className="stack">
                        <div className="form-grid-3">
                          {capabilityIds.length > 0 ? (
                            <SelectField
                              label="能力 ID · capability"
                              value={asString(request.capability) || undefined}
                              required
                              options={capabilityIds.map((c) => ({ value: c, label: c }))}
                              onChange={(v) =>
                                onChange([...stepPrefix, 'request', 'capability'], v ?? '', tomlLiteral(v ?? ''))
                              }
                            />
                          ) : (
                            <TextField
                              label="能力 ID · capability"
                              value={asString(request.capability)}
                              required
                              optional={false}
                              monospace
                              onChange={(v) =>
                                onChange([...stepPrefix, 'request', 'capability'], v ?? '', tomlLiteral(v ?? ''))
                              }
                            />
                          )}
                          {memberIds.length > 0 ? (
                            <SelectField
                              label="请求方成员 · requester"
                              value={asString(request.requester) || undefined}
                              required
                              options={memberIds.map((m) => ({ value: m, label: m }))}
                              onChange={(v) =>
                                onChange([...stepPrefix, 'request', 'requester'], v ?? '', tomlLiteral(v ?? ''))
                              }
                            />
                          ) : (
                            <TextField
                              label="请求方成员 · requester"
                              value={asString(request.requester)}
                              required
                              optional={false}
                              monospace
                              onChange={(v) =>
                                onChange([...stepPrefix, 'request', 'requester'], v ?? '', tomlLiteral(v ?? ''))
                              }
                            />
                          )}
                          <SelectField
                            label="执行工作目录 · workdir"
                            value={typeof request.workdir === 'string' ? request.workdir : undefined}
                            unsetLabel="未指定"
                            options={rootNames.map((r) => ({ value: r, label: r }))}
                            onChange={(v) =>
                              onChange(
                                [...stepPrefix, 'request', 'workdir'],
                                v,
                                v === undefined ? null : tomlLiteral(v),
                              )
                            }
                          />
                        </div>
                        <TextareaField
                          label="请求参数（JSON 字符串）· args"
                          value={asString(request.args)}
                          required
                          optional={false}
                          monospace
                          rows={2}
                          placeholder='{"path":"{path}"}'
                          help="作为 TOML 字符串保存的 JSON 对象，支持模板 {参数} 替换。"
                          onChange={(v) =>
                            onChange([...stepPrefix, 'request', 'args'], v ?? '', tomlLiteral(v ?? ''))
                          }
                        />
                      </div>
                    )}
                  </div>
                </div>
              )}
            </div>
          )
        })}
      </SectionCard>
    </div>
  )
}
