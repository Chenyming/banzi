import assert from 'node:assert/strict'
import { test } from 'node:test'
import { createElement } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { EnvironmentField, ProgramChoices, ProgramForm } from '../src/config/program-form'
import { projectRoles } from '../src/config/roles'
import { hookOptions } from '../src/protocol/programs'

const data = {
  members: [{ id:'worker', tools:['convert'], hooks:['second','first','removed'] }],
  tools: [{ name:'convert', description:'转换资源', program:'convert-file', args:['-i', '{args.source}', ''] }],
  hooks: [
    { name:'first', program:'verify', trigger:'before_assignment_done', output_format:'json', env:{ DEST:'{ctx.shared}' } },
    { name:'second', program:'inspect', trigger:'before_assignment_done' },
  ],
}
const onChange = () => assert.fail('查看表单不能产生配置修改')

test('工具与钩子分开填写，参数保留空项，只有命令工具提供输入 Schema 和调用上限', () => {
  const html = renderToStaticMarkup(createElement(ProgramForm,{data,onChange}))
  assert.equal((html.match(/data-program-kind="hooks"/g) ?? []).length,2)
  assert.equal((html.match(/data-program-kind="tools"/g) ?? []).length,1)
  assert.match(html,/aria-label="参数 3"/)
  assert.match(html,/\{args.source\}/)
  assert.match(html,/程序环境变量 · DEST/)
  assert.match(html,/自动加入交付清单/)
  const [tool, hook] = html.split('添加分派钩子')
  assert.match(tool,/每任务调用上限/)
  assert.match(tool,/参数 Schema/)
  assert.doesNotMatch(hook,/每任务调用上限|参数 Schema/)
  assert.equal(new Set(hookOptions.map(o => o.value)).size,5)
})

test('成员勾选顺序优先并保留已移除的钩子供用户撤销，角色环境表不展示分派变量', () => {
  const role = projectRoles(data)[1]
  const html = renderToStaticMarkup(createElement(ProgramChoices,{kind:'hooks',role,data,onChange}))
  assert.ok(html.indexOf('启用钩子 second') < html.indexOf('启用钩子 first'))
  assert.match(html,/启用钩子 removed/)
  assert.match(html,/未登记，请取消勾选/)
  assert.match(html,/下移钩子 second/)
  assert.doesNotMatch(html,/convert-file/)
  const env = renderToStaticMarkup(createElement(EnvironmentField,{
    role:true, path:role.path, values:{CACHE:'{ctx.cache}'}, onChange,
  }))
  assert.match(env,/角色环境变量 · CACHE/)
  assert.match(env,/\{ctx.session_id\}/)
  assert.doesNotMatch(env,/\{ctx.assignment_id\}|\{ctx.shared\}/)
})
