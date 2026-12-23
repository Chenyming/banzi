import { useId } from 'react'
import { sharedCurators, type CuratorGroup } from '../config/model'
import { Button, Picker, namedOptions } from './ui'

export function CuratorPicker({groups, value, change, configure}: {
  groups?: CuratorGroup[]; value: string; change: (value: string) => void; configure: (name: string) => void
}) {
  const id = useId()
  const choices = sharedCurators(groups ?? [])
  const invalid = !!value && !choices.includes(value)
  const reason = !groups ? '挂载范围尚未加载，请检查项目组配置。'
    : !groups.length ? '请先在项目组中挂载此记忆块，再指定管理员。'
    : !choices.length ? '挂载组没有共同的记忆管理员成员 ID，请先配置成员。' : ''
  return <div className="field">
    <span>记忆管理员</span>
    <Picker label="记忆管理员" value={value} change={change} describedBy={id}
      disabled={!choices.length && !value} options={[
        {value:'', label:'未指定（默认使用挂载组首位记忆管理员）'}, ...namedOptions(choices),
        ...invalid ? [{value, label:value+'（当前已存）', disabled:true}] : [],
      ]}/>
    <small id={id} className={invalid ? 'field-error' : 'muted'}>
      {invalid && '当前值不在共同候选中，请改选或清空。'}{reason || '挂载组 · '+groups?.map(g => g.name).join('、')}
    </small>
    {(invalid || reason) && groups?.map(g => <Button key={g.name} onClick={() => configure(g.name)}>配置 {g.name} 成员</Button>)}
  </div>
}
