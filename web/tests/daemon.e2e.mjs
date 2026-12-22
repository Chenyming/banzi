import assert from 'node:assert/strict'
import { execFileSync, spawn, spawnSync } from 'node:child_process'
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { createServer } from 'node:net'
import { dirname, join, resolve } from 'node:path'
import { setTimeout as wait } from 'node:timers/promises'
import { fileURLToPath } from 'node:url'
import { chromium } from 'playwright'

const web = resolve(dirname(fileURLToPath(import.meta.url)), '..')
const repo = resolve(web, '..')
const parent = resolve(process.env.BANZI_WEB_TEST_TMP ?? join(repo, 'tmp'))
await mkdir(parent, { recursive: true })
const temp = await mkdtemp(join(parent, 'web-e2e-'))
const children = []
let browser
let logs = ''
const screenshotDir = process.env.BANZI_WEB_SCREENSHOTS

async function freePort() {
  const server = createServer()
  await new Promise((accept, reject) => { server.on('error', reject); server.listen(0, '127.0.0.1', accept) })
  const port = server.address().port
  await new Promise(accept => server.close(accept))
  return port
}
function run(command, args, options) {
  const child = spawn(command, args, options)
  children.push(child)
  child.on('error', error => { logs += error.message })
  child.stdout.on('data', data => { logs += data })
  child.stderr.on('data', data => { logs += data })
  return child
}
async function until(check, label) {
  const start = Date.now()
  while (Date.now() - start < 15_000) {
    try { if (await check()) return } catch { /* 等待进程初始化。 */ }
    await wait(80)
  }
  throw new Error(`等待超时：${label}\n${logs.slice(-4000)}`)
}
async function shot(page, filename) {
  if (!screenshotDir) return
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
  await page.screenshot({ path: join(screenshotDir, filename) })
}

try {
  if (screenshotDir) await mkdir(screenshotDir, { recursive: true })
  const port = await freePort()
  const preview = Boolean(process.env.BANZI_WEB_PREVIEW)
  const webPort = preview ? await freePort() : port
  const origin = `http://127.0.0.1:${webPort}`
  const endpoint = `ws://127.0.0.1:${webPort}/ws`
  const config = join(temp, 'config')
  const root = join(temp, 'repo')
  const data = join(temp, 'data')
  const socket = join(temp, 'b.sock')
  const cliPath = resolve(process.env.BANZI_WEB_TEST_BIN ?? join(repo, 'target/debug/banzi'))
  const cliArgs = ['--config-dir', config, '--data-dir', data]
  const cli = (...args) => JSON.parse(execFileSync(cliPath, [...cliArgs, '--json', ...args], { encoding: 'utf8' }))
  await mkdir(join(config, 'teams'), { recursive: true })
  await mkdir(root)
  const git = (...args) => execFileSync('git', args, { cwd: root, stdio: 'ignore' })
  git('init', '-b', 'main')
  git('config', 'user.name', 'Banzi Web Test')
  git('config', 'user.email', 'banzi-test@example.invalid')
  await writeFile(join(root, 'README.md'), '# Banzi 实例\n\n通过真实 daemon 验证工作区。\n')
  await writeFile(join(root, 'large.txt'), 'a'.repeat(65535) + '折叠屏读文件\n结束')
  await writeFile(join(root, 'sample.rs'), '/* 注释开始\nlet sample = 42;\n注释结束 */\n')
  await writeFile(join(root, 'binary.bin'), Buffer.from([0, 1, 3]))
  git('add', '.')
  git('commit', '-m', 'Create web test repository')
  git('switch', '--orphan', 'banzi/meta')
  const library = join(root, 'skills')
  for (const name of ['demo-skill', 'other-skill']) {
    await mkdir(join(library, name), { recursive: true })
    await writeFile(join(library, name, 'SKILL.md'), `---\nname: ${name}\ndescription: 测试技能\n---\n内容`)
  }
  await writeFile(join(root, 'rules.md'), '规则一')
  git('add', 'skills','rules.md')
  git('commit', '-m', 'Add project skills')
  git('switch', 'main')
  await writeFile(join(config, 'config.toml'), `
[engines.manager]
adapter = "fake"

[engines.worker]
adapter = "fake"
script = "worker.json"

[engines.builder]
adapter = "fake"
script = "builder.json"

[agents.manager]
engine = "manager"

[agents.developer]
engine = "worker"
description = "开发测试"
model = "test-model"

[engines.curator]
adapter = "fake"
script = "curator.json"

[agents.curator]
engine = "curator"
description = "整理任务记录"

[agents.builder]
engine = "builder"
description = "构建测试"

[superagent]
agent = "manager"

[gateway]
listen = "127.0.0.1:${port}"
socket = ${JSON.stringify(socket)}
public_url = ${JSON.stringify(endpoint)}
`)
  const worker = JSON.parse(await readFile(join(repo, 'tests/fixtures/fake/session.json'), 'utf8'))
  const demo = worker.turns[0].steps
  demo.find(step => step.event?.type === 'tool_call_started').event.input = { path: 'README.md' }
  demo.unshift({ type: 'delay', ms: 650 })
  demo.splice(2, 0, { type: 'delay', ms: 700 }, { type: 'thought', text: '核对测试结果。' })
  const read = demo.findIndex(step => step.event?.type === 'tool_call_started')
  demo[read + 1].ms = 600
  demo.splice(read + 3, 0, { type: 'delay', ms: 650 })
  const [usage] = demo.splice(demo.findIndex(step => step.event?.type === 'usage_updated'), 1)
  demo.splice(demo.findIndex(step => step.text === '完成。'), 0, usage, { type: 'delay', ms: 80 })
  worker.turns.splice(3, 0, { ...worker.turns[2], contains: '自由回复' })
  worker.turns[1].steps.unshift({
    type: 'update', event: { type: 'tool_call_started', call_id: 'cmd-1', name: 'fake_command',
      kind: 'command', title: '运行示例命令', input: { command: 'echo demo' } },
  })
  worker.turns[1].steps.push({
    type: 'update', event: { type: 'tool_call_updated', call_id: 'cmd-1', status: 'completed', exit_code: 0 },
  })
  await writeFile(join(config, 'worker.json'), JSON.stringify(worker))
  await writeFile(join(config, 'curator.json'), JSON.stringify({ version: 2, turns: [
    { steps: [{ type: 'tool', name: 'memory_propose', arguments: { content: '自动生成的草稿', evidence: '浏览器验收记录' } }] },
  ] }))
  await writeFile(join(config, 'builder.json'), JSON.stringify({ version: 2, turns: [
    { steps: [{ type: 'message', text: '成员分派已接收。' },
      {type:'permission',action:{kind:'execute',command:'echo demo'},tool_name:'检查构建命令',input:{command:'echo demo'}}] },
    { steps: [{ type: 'tool', name: 'report_task', arguments: { status: 'done', summary: '测试改动完成' } }] },
    { contains: '上报后追问', steps: [{ type: 'message', text: '已在原工作树核对。' }] },
  ] }))
  await writeFile(join(config, 'teams', 'banzi.toml'), `
name = "banzi"
repo.url = ${JSON.stringify(root)}
repo.commands.check = "true"

[roots.src]
path = ${JSON.stringify(root)}
max_access = "write"
commands = { check = "true" }

[[members]]
id = "developer"
agent = "developer"
workdir = "src"
mode = "read"

[[members]]
id = "builder"
agent = "builder"
allow_delegate = false
mode = "worktree"

[[members]]
id = "curator"
agent = "curator"
role = "memory_curator"
`)
  run(cliPath, [...cliArgs, 'serve'], { cwd: temp })
  await until(async () => (await fetch(`http://127.0.0.1:${port}/health`)).ok, 'daemon')
  const teams = cli('teams', 'list')
  assert(teams[0]?.ok, JSON.stringify(teams))
  const device = cli('devices', 'add', 'web-e2e', '--url', endpoint)
  const secondDevice = cli('devices', 'add', 'web-e2e-second', '--url', endpoint)
  if (preview) {
    run(process.execPath, [join(web, 'node_modules/vite/bin/vite.js'), 'preview', '--port', String(webPort), '--strictPort'], {
      cwd: web, env: { ...process.env, BANZI_WS_TARGET: `ws://127.0.0.1:${port}` },
    })
    await until(async () => (await fetch(origin)).ok, 'Vite preview')
  }

  browser = await chromium.launch({ executablePath: process.env.BANZI_WEB_CHROMIUM || undefined })
  const page = await browser.newPage({ viewport: { width: 1440, height: 940 }, colorScheme: 'dark' })
  page.setDefaultTimeout(8000)
  const errors = []
  page.on('pageerror', error => errors.push(error))
  let socketRoute
  let allowConnection = true
  await page.routeWebSocket('**/ws', route => {
    socketRoute = route
    if (allowConnection) route.connectToServer()
    else void route.close()
  })
  await page.goto(origin)
  await shot(page, 'login.png')
  await page.getByLabel('设备连接链接').fill(device.link)
  await page.getByRole('button', { name: '连接工作台' }).click()
  await page.locator('.sidebar-foot').getByText(execFileSync(cliPath, ['--version'], { encoding: 'utf8' }).trim(), { exact: true }).waitFor()
  await page.getByRole('heading', { name: '项目组状态' }).waitFor()
  await page.getByRole('heading', { name: 'banzi', exact: true }).waitFor()
  const globalPath = join(config, 'config.toml')
  const savedGlobal = await readFile(globalPath, 'utf8')
  await writeFile(globalPath, '[incomplete')
  const invalidReload = spawnSync(cliPath, [...cliArgs, '--json', 'reload'], { encoding: 'utf8' })
  assert.equal(invalidReload.status, 1)
  assert.equal(JSON.parse(invalidReload.stdout).generation, 0)
  await writeFile(globalPath, savedGlobal.replace(JSON.stringify(socket), JSON.stringify(join(temp, 'next.sock'))))
  assert.ok(cli('teams', 'list').some(team => team.name === 'banzi'))
  await writeFile(join(config, 'teams', 'broken.toml'), "name='broken'\nrules_file='missing.md'")
  await page.getByRole('button', { name: '重载配置' }).click()
  await page.getByRole('status').filter({ hasText: 'broken' }).waitFor()
  await rm(join(config, 'teams', 'broken.toml'))
  await page.getByRole('button', { name: '重载配置' }).click()
  await page.getByRole('status').filter({ hasText: '第 2 版' }).waitFor()
  await page.getByRole('button', { name: '项目组面板' }).click()
  await page.getByRole('button', { name: '项目组配置' }).click()
  await page.getByRole('button', { name: '检查配置与引擎' }).click()
  await page.getByRole('region', { name: '引擎检查结果' }).getByText('manager', { exact: true }).waitFor()
  await page.getByText('编辑提示词与项目规则').click()
  await page.getByRole('button', { name: '项目组规则' }).click()
  await page.getByRole('textbox', { name: 'banzi' }).fill('规则二')
  await page.getByRole('button', { name: '保存规则' }).click()
  await page.getByRole('status').filter({ hasText: '已保存' }).waitFor()
  assert.equal(await readFile(join(data,'teams','banzi','meta','rules.md'), 'utf8'), '规则二')
  await page.getByRole('button', { name: '提交项目资料' }).click()
  const metaCommit = page.getByRole('dialog', { name: '提交项目资料' })
  await metaCommit.getByRole('checkbox', { name: 'rules.md' }).waitFor()
  await metaCommit.getByRole('button', { name: '确认提交资料' }).click()
  await metaCommit.getByText(/已提交 [0-9a-f]+/).waitFor()
  await metaCommit.getByRole('button', { name: '完成' }).click()
  await page.getByText('选配成员技能').click()
  await page.getByRole('button', { name: '读取技能清单' }).click()
  const demoSkill = page.getByRole('checkbox', { name: 'demo-skill' })
  const saveSkills = page.getByRole('button', { name: '保存技能选择' })
  await demoSkill.check()
  await page.getByRole('checkbox', { name: 'other-skill' }).check()
  await saveSkills.click()
  await page.getByRole('status').filter({ hasText: '已保存技能选择' }).waitFor()
  await demoSkill.uncheck()
  assert.ok(await saveSkills.isEnabled())
  page.once('dialog', dialog => dialog.dismiss())
  await page.getByRole('button', { name: '读取技能清单' }).click()
  assert.equal(await demoSkill.isChecked(), false)
  await page.getByRole('button', { name: '撤销选择' }).click()
  assert.equal(await demoSkill.isChecked(), true)
  await demoSkill.check()
  assert.ok(await saveSkills.isDisabled())
  await page.getByRole('button', { name: '重载配置' }).click()
  await page.getByRole('status').filter({ hasText: '第 3 版' }).waitFor()
  await page.getByText(/已保存技能选择/).waitFor({ state: 'detached' })
  await page.getByRole('button', { name: '预览生效提示词' }).click()
  assert.match(await page.getByLabel('分派提示词预览').innerText(), /规则二/)
  await page.getByRole('button', { name: '同步技能' }).click()
  await page.getByRole('status').filter({ hasText: 'superagent：已同步' }).waitFor()
  await page.getByRole('button', { name: '总览', exact: true }).last().click()
  await shot(page, 'board.png')

  await page.getByRole('button', { name: '新建任务' }).click()
  await page.getByLabel('任务标题').fill('任务看板与工作台联调')
  await page.getByLabel('任务目标').fill('验证 Banzi Web 与 daemon 的任务链路')
  await page.getByRole('button', { name: '创建任务' }).click()
  await page.getByRole('heading', { name: '任务看板与工作台联调' }).waitFor()
  await page.getByRole('button', { name: '与 superagent 对话' }).click()
  await page.getByLabel('发消息给 superagent').fill('验证常驻会话')
  await page.getByRole('button', { name: '发送', exact: true }).click()
  await page.getByText('fake: 验证常驻会话').waitFor()
  await page.getByLabel('发消息给 superagent').fill('折叠屏草稿')
  await page.setViewportSize({ width: 740, height: 850 })
  assert.equal(await page.getByLabel('发消息给 superagent').inputValue(), '折叠屏草稿')
  await shot(page, 'agents-folded-open.png')
  await page.setViewportSize({ width: 320, height: 680 })
  assert.equal(await page.getByLabel('发消息给 superagent').inputValue(), '折叠屏草稿')
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth), 320)
  await shot(page, 'agents-phone.png')
  await page.getByRole('button', { name: '会话区全屏' }).click()
  assert.equal(await page.getByLabel('发消息给 superagent').evaluate(element => element.getBoundingClientRect().bottom <= innerHeight), true)
  await page.keyboard.press('Escape')
  await page.getByRole('button', { name: '打开导航' }).click()
  await page.getByRole('button', { name: '关闭导航' }).click()
  assert.equal(await page.getByLabel('发消息给 superagent').inputValue(), '折叠屏草稿')
  await page.setViewportSize({ width: 1440, height: 940 })

  await page.getByRole('tab', { name: '工作台', exact: true }).click()
  await page.getByRole('combobox', { name: '切换根目录' }).click()
  await page.getByRole('option', { name: 'src', exact: true }).click()
  await page.getByRole('button', { name: /large\.txt/ }).click()
  await page.getByRole('button', { name: '加载下一段' }).click()
  await page.getByText('折叠屏读文件', { exact: false }).waitFor()
  await page.getByRole('button', { name: /sample\.rs/ }).click()
  const comment = page.locator('.source-line').nth(1).locator('.hljs-comment')
  assert.equal(await comment.textContent(), 'let sample = 42;')
  await page.getByRole('button', { name: '软换行' }).click()
  assert.equal(await comment.textContent(), 'let sample = 42;')
  await page.getByRole('button', { name: /binary\.bin/ }).click()
  await page.getByText('非文本文件暂不支持在线预览').waitFor()
  await page.getByRole('tab', { name: '时间线' }).click()
  await page.getByText('task_created', { exact: false }).first().waitFor()

  await page.getByRole('button', { name: '任务操作' }).click()
  await page.getByRole('button', { name: '结束任务' }).waitFor()
  await page.getByRole('heading', { name: '任务看板与工作台联调' }).click()
  await page.getByRole('button', { name: '结束任务' }).waitFor({ state: 'hidden' })
  await page.getByRole('button', { name: '任务操作' }).click()
  await page.keyboard.press('Escape')
  await page.getByRole('button', { name: '结束任务' }).waitFor({ state: 'hidden' })
  await page.getByRole('button', { name: '收起侧边栏' }).click()
  assert.equal(Math.round((await page.getByRole('complementary', { name: '主导航' }).boundingBox()).width), 48)
  await page.getByRole('button', { name: '展开侧边栏' }).click()

  await page.getByRole('tab', { name: '任务看板' }).click()
  await page.getByRole('button', { name: '任务操作' }).click()
  await page.getByRole('button', { name: '任务设置' }).click()
  const limits = page.getByRole('dialog', { name: '任务设置' })
  await limits.getByLabel('任务卡上限').fill('25')
  await limits.getByLabel('按来源建议自动派发').selectOption('true')
  await limits.getByRole('button', { name: '保存' }).click()
  await limits.waitFor({state:'hidden'})
  await page.getByText('任务总量 0').waitFor()
  assert.equal(cli('tasks', 'status', 't_1').task.max_cards, 25)
  await page.getByRole('button', { name: '暂停全板' }).click()
  await page.getByRole('button', { name: '恢复全板' }).waitFor()
  const dispatch = async (brief, criteria) => {
    await page.getByRole('button', { name: '分派任务', exact: true }).click()
    const memberPicker = page.getByRole('combobox', { name: '选择成员' })
    const title = await page.getByRole('heading', { name: '分派成员', exact: true }).boundingBox()
    await memberPicker.click()
    await page.getByRole('listbox').waitFor()
    await page.mouse.click(title.x + 5, title.y + 5)
    await page.getByRole('listbox').waitFor({ state: 'hidden' })
    await memberPicker.click()
    await page.getByRole('option', { name: 'builder', exact: true }).click()
    await page.getByLabel('任务说明').fill(brief)
    await page.getByLabel('完成标准').fill(criteria)
    await page.getByRole('button', { name: '确认分派' }).click()
    await page.getByRole('dialog', { name: '分派成员' }).waitFor({ state: 'hidden' })
  }
  await dispatch('准备验证合并的工作树', '提交验证结果')
  await page.locator('.desk-row').filter({ hasText: '准备验证合并' }).getByText('已暂停').waitFor()
  await page.getByRole('button', { name: '仅此卡继续' }).click()
  await page.getByRole('button', { name: '恢复全板' }).click()
  await page.getByRole('button', { name: '暂停全板' }).waitFor()
  await dispatch('等待构建', '检查构建结果')
  await page.getByRole('button', { name: '暂停 等待构建' }).click()
  await page.getByRole('button', { name: '继续', exact: true }).waitFor()
  await page.getByRole('tab', { name: '概览' }).click()
  await page.locator('.desk-tile').filter({ hasText: '等待构建' }).waitFor()
  await page.getByRole('button', { name: '审批 1', exact: true }).waitFor()
  await shot(page, 'desk-overview.png')
  await page.setViewportSize({ width: 320, height: 740 })
  await page
    .locator('.compact-states')
    .getByText(/已暂停/)
    .click()
  await page.locator('.desk-tile').filter({ hasText: '等待构建' }).waitFor()
  assert.ok(await page.locator('.task-summary').evaluate((e) => e.scrollWidth <= e.clientWidth))
  await page.setViewportSize({ width: 1440, height: 940 })
  await page.getByRole('button', { name: '甘特图' }).click()
  await page.locator('.gantt-track').first().waitFor()
  await shot(page, 'desk-gantt.png')
  await page.getByRole('tab', { name: '任务看板' }).click()
  await page.getByRole('button', { name: '处理审批' }).click()
  const approvals = page.getByRole('dialog', { name: '任务审批' })
  await approvals.getByRole('button', { name: /允许 检查构建命令/ }).click()
  await approvals.getByRole('button', { name: '允许执行' }).click()
  await approvals.getByText(/已处理/).waitFor()
  await approvals.getByRole('button', { name: '关闭', exact: true }).click()
  await page.getByRole('button', { name: '审批 0', exact: true }).waitFor()
  await page.getByRole('button', { name: '继续', exact: true }).click()
  const work = page.locator('.kanban-list')
  await work.getByRole('button', { name: /等待构建.*排队中/ }).click()
  const detail = page.getByRole('dialog', { name: '任务卡详情' })
  await detail.getByRole('button', { name: '编辑发给 Agent 的说明' }).click()
  await page.getByLabel('发给 Agent 的说明').fill('更新构建说明')
  await page.getByRole('dialog', { name: '编辑任务卡' }).getByRole('button', { name: '保存' }).click()
  await work.getByRole('button', { name: /^更新构建说明/ }).click()
  await detail.getByText('检查构建结果').waitFor()
  const width = (await detail.boundingBox()).width
  assert.ok(width > 1000 && width <= 1200)
  await page.setViewportSize({ width: 320, height: 700 })
  await shot(page, 'task-card-phone.png')
  assert.equal(await detail.evaluate((el) => el.scrollWidth <= el.clientWidth), true)
  await page.setViewportSize({ width: 1440, height: 940 })
  await detail.getByRole('button', { name: '取消分派' }).click()
  await page.getByRole('dialog', { name: '取消分派' }).getByRole('button', { name: '取消分派' }).click()
  await until(
    () => cli('tasks', 'status', 't_1').assignments.find((a) => a.brief === '更新构建说明')?.state === 'cancelled',
    '取消排队卡',
  )
  await shot(page, 'task-board.png')
  const task = cli('tasks', 'status', 't_1')
  const member = task.assignments.find((item) => item.member === 'builder')
  await page.getByRole('tab', { name: '工作台' }).click()
  await page
    .getByRole('navigation', { name: 'Agent 列表' })
    .getByRole('button', { name: /builder/ })
    .click()
  assert.equal(await page.getByRole('button', { name: '新开会话', exact: true }).count(), 0)
  await writeFile(join(member.cwd, 'README.md'), '# Banzi Web\n\n通过真实 daemon 验证工作区。\n')
  await page.getByLabel('发消息给 builder').fill('请完成并上报')
  await page.getByRole('button', { name: '发送', exact: true }).click()
  await page.getByText('测试改动完成', { exact: true }).waitFor()
  await page.getByText(/可修改当前工作树，不会自动建卡/).waitFor()
  const beforeChat = cli('tasks', 'status', 't_1')
  const ask = page.getByLabel('发消息给 builder')
  await ask.fill('上报后追问')
  await ask.press('Enter')
  await page.getByText('已在原工作树核对。', { exact: true }).waitFor()
  const afterChat = cli('tasks', 'status', 't_1')
  assert.equal(afterChat.task.card_count, beforeChat.task.card_count)
  const previous = (tree) => tree.assignments.find((a) => a.id === member.id)
  assert.equal(previous(afterChat).state, 'done')
  assert.deepEqual(previous(afterChat).report, previous(beforeChat).report)
  assert.equal(previous(afterChat).turns, previous(beforeChat).turns)
  assert.match(await readFile(join(member.cwd, 'README.md'), 'utf8'), /^# Banzi Web/)
  await page.getByRole('navigation', { name: 'Agent 列表' }).getByRole('button', { name: '总览', exact: true }).click()
  const splitter = page.getByRole('separator',{name:'调整文件与会话区高度'})
  await splitter.focus()
  await splitter.press('ArrowUp')
  assert.equal(await splitter.getAttribute('aria-valuenow'),'45')
  await splitter.dblclick()
  assert.equal(await splitter.getAttribute('aria-valuenow'),'50')
  const fileDivider = page.getByRole('separator', { name: '调整文件侧栏宽度' })
  const agentDivider = page.getByRole('separator', { name: '调整 Agent 侧栏宽度' })
  await fileDivider.press('ArrowRight')
  assert.equal(await fileDivider.getAttribute('aria-valuenow'),'26')
  assert.equal(await agentDivider.getAttribute('aria-valuenow'),'22')
  await agentDivider.press('ArrowLeft')
  assert.equal(await agentDivider.getAttribute('aria-valuenow'),'18')
  await fileDivider.press('Home')
  await agentDivider.press('Home')
  await page.getByRole('combobox', { name: '切换根目录' }).click()
  await page.getByRole('option', { name: /builder.*只读/ }).click()
  await page.getByRole('button', { name: /README\.md/ }).click()
  await page.getByRole('heading', { name: 'Banzi Web', exact: true }).waitFor()
  await shot(page, 'workspace-overview.png')
  await page.getByRole('button',{name:'最大化文件区'}).click()
  assert.equal(await page.getByLabel('执行会话').isVisible(),false)
  await page.keyboard.press('Escape')
  await page.getByRole('tab', { name: '改动' }).click()
  await writeFile(join(member.cwd, 'extra.txt'), '批量提交验证')
  const previewRows = cli('tasks','commit-preview-all','t_1')
  assert.ok(previewRows.some(row => row.view?.paths.includes('extra.txt')))
  await page.getByRole('button',{name:'提交全部',exact:true}).click()
  const batchPreview=page.getByRole('dialog',{name:'提交全部'})
  const readme=batchPreview.getByRole('checkbox',{name:/README/}).first()
  await readme.uncheck()
  await batchPreview.getByLabel('提交说明').fill('Add extra file')
  await shot(page, 'batch-commit.png')
  await batchPreview.getByRole('button', {name:'确认提交 1 个分支'}).click()
  await batchPreview.getByText(/已提交 [0-9a-f]+/).waitFor()
  await batchPreview.getByRole('button', {name:'完成'}).click()
  const sha = execFileSync('git',['rev-parse','HEAD'],{ cwd:member.cwd,encoding:'utf8' }).trim()
  assert.equal(execFileSync('git',['show','--format=','--name-only',sha],{cwd:member.cwd,encoding:'utf8'}).trim(),'extra.txt')
  assert.ok(cli('tasks','status','t_1').assignments.some(a=>a.commit_sha===sha))
  await page.getByRole('button',{name:'查看改动并提交',exact:true}).click()
  const committing=page.getByRole('dialog',{name:'查看改动并提交'})
  await committing.getByRole('checkbox',{name:/README/}).check()
  await committing.getByRole('button',{name:'预览所选文件'}).click()
  await committing.getByLabel('提交信息').fill('Update browser fixture')
  await shot(page,'manual-commit.png')
  await committing.getByRole('button',{name:'确认提交'}).click()
  await committing.waitFor({state:'detached'})
  assert.equal(execFileSync('git', ['log', '-1', '--format=%s'], { cwd: member.cwd, encoding: 'utf8' }).trim(), 'Update browser fixture')
  await page.getByRole('button', { name: 'Split', exact: true }).click()
  await shot(page, 'changes.png')
  cli('tasks', 'finish', 't_1', '--summary', '保留成果，终态手动合并')
  await page.getByRole('button', { name: '清理工作树' }).waitFor()
  assert.match(await readFile(join(member.cwd, 'README.md'), 'utf8'), /^# Banzi Web/)
  await page.getByRole('checkbox', { name: /^选择合并/ }).check()
  await page.getByRole('button', { name: '发起合并' }).click()
  await page.getByRole('button', { name: '确认合并' }).click()
  await page.getByText('已合并', { exact: false }).first().waitFor()
  await page.getByRole('button', { name: '清理工作树' }).click()
  const cleanup = page.getByRole('dialog', { name: '清理工作树' })
  await cleanup.getByText('Git 忽略的本地文件', { exact: false }).waitFor()
  await cleanup.getByRole('button', { name: '清理工作树' }).click()
  await cleanup.waitFor({ state: 'detached' })
  await assert.rejects(readFile(join(member.cwd, 'README.md')), { code: 'ENOENT' })
  assert.equal(cli('tasks', 'status', 't_1').task.state, 'done')
  assert.match(await readFile(join(data, 'teams/banzi/repo/README.md'), 'utf8'), /^# Banzi Web/)
  assert.match(await readFile(join(root, 'README.md'), 'utf8'), /^# Banzi 实例/)

  // 用真实看板承接成员的委派，验证选人、回传和单卡展示。
  await writeFile(join(config, 'worker.json'), JSON.stringify({ version: 2, turns: [
    { steps: [{ type: 'tool', name: 'request_delegate', arguments: {
      summary: '验证配方修改', brief: '编译并记录构建结果', done_criteria: '说明构建是否通过',
    } }] },
    { contains: '构建已通过', steps: [
      ...['整理日志', '补充说明'].map(summary => ({ type: 'tool', name: 'request_delegate', arguments: { summary, brief: summary, mode: 'handoff' } })),
      { type: 'tool', name: 'report_task', arguments: { status: 'done', summary: '已核对编译结果' } },
    ] },
  ] }))
  await writeFile(join(config, 'builder.json'), JSON.stringify({ version: 2, turns: [
    { contains: '核对配方并交付日志', steps: [{ type: 'tool', name: 'report_task', arguments: {
      status: 'done', request_id: 'c_1', summary: '构建已通过',
    } }] },
    ...['c_2', 'c_3'].map(request_id => ({ steps: [{ type:'tool', name:'report_task', arguments: { status:'done', request_id, summary:'已移交' } }] })),
  ] }))
  await page.goto(origin)
  await page.getByRole('button', { name: '新建任务' }).click()
  await page.getByLabel('任务标题').fill('配方修改与构建验证')
  await page.getByLabel('任务目标').fill('调整配方并确认构建结果')
  await page.getByRole('button', { name: '创建任务' }).click()
  await page.getByRole('heading', { name: '配方修改与构建验证' }).waitFor()
  const handoff = cli('tasks', 'list').find(task => task.title === '配方修改与构建验证')
  cli('tasks', 'assign', handoff.id, 'developer', '--brief', '修改配方并安排编译验证')
  await page.getByRole('tab', { name: '任务看板' }).click()
  const delegated = work.getByRole('button', { name: /^验证配方修改/ })
  await work.locator('.desk-row').filter({hasText:'验证配方修改'}).getByText('待分派').waitFor()
  await work.getByText('等待中').waitFor()
  await shot(page, 'handoff-pending.png')
  await delegated.click()
  await detail.getByRole('button', { name: '分派成员' }).click()
  const assignDialog = page.getByRole('dialog', { name: '分派任务卡' })
  const choose = assignDialog.getByRole('combobox', { name: '选择成员' })
  await choose.click()
  await page.getByRole('option', { name: 'builder', exact: true }).waitFor()
  assert.equal(await page.getByRole('option').count(), 1)
  await page.keyboard.press('Escape')
  await assignDialog.getByLabel('任务说明').fill('核对配方并交付日志')
  await assignDialog.getByRole('button', { name: '确认分派' }).click()
  await until(() => cli('tasks', 'status', handoff.id).assignments.filter(a => a.state === 'done').length === 2, '构建报告回到来源成员')
  await work.locator('.desk-row').filter({hasText:'验证配方修改'}).getByText('已完成').waitFor()
  for (const summary of ['整理日志', '补充说明']) {
    await work.locator('.desk-row').filter({hasText:summary}).getByText('待分派').waitFor()
  }
  assert.equal(await work.locator('.desk-row:not(.kanban-heading)').count(), 4)
  await delegated.click()
  await detail.getByText('构建已通过').waitFor()
  await detail.getByText('核对配方并交付日志', {exact:true}).waitFor()
  await shot(page, 'handoff-detail.png')
  await detail.getByRole('button', { name: '关闭', exact: true }).click()
  await page.getByRole('button', { name:'批量分派' }).click()
  const batch = page.getByRole('dialog', { name: '批量分派' })
  for (const summary of ['整理日志', '补充说明']) {
    await batch.getByLabel(`为「${summary}」选择成员`).selectOption('builder')
  }
  await batch.getByRole('button', { name: '确认分派 2 张' }).click()
  await until(() => cli('tasks', 'status', handoff.id).assignments.filter(a => a.state === 'done').length === 4, '批量分派独立移交卡')
  const batchResult = cli('tasks', 'status', handoff.id)
  assert.equal(new Set(batchResult.assignments.filter(a => a.member === 'builder').map(a => a.session)).size, 1)
  cli('tasks', 'finish', handoff.id, '--summary', '验证结果已核对')
  await writeFile(join(config, 'worker.json'), JSON.stringify(worker))

  await page.getByRole('button', { name: '新建直接对话', exact: true }).click()
  await page.getByRole('combobox', { name: '选择成员' }).click()
  await page.getByRole('option', { name: 'developer', exact: true }).click()
  await page.getByLabel('标题', { exact: true }).fill('协议 v9 交互测试')
  assert.equal(await page.getByRole('combobox', { name: '选择工作路径' }).count(), 0)
  await page.getByRole('button', { name: '创建对话' }).click()
  const composer = page.getByRole('textbox', { name: '发消息给 协议 v9 交互测试' })
  async function send(text) {
    await composer.fill(text)
    await page.getByRole('button', { name: '发送', exact: true }).click()
  }
  async function selectSetting(field, value) {
    const select = page.getByRole('combobox', { name: field, exact: true })
    await select.click()
    await page.getByRole('option', { name: value, exact: true }).click()
    await select.filter({ hasText: value }).waitFor()
  }
  const strength = page.getByRole('combobox', { name: '思考强度', exact: true })
  await selectSetting('模型', 'fake-plain')
  await strength.filter({ hasText: '不支持思考强度' }).waitFor()
  assert(await strength.isDisabled())
  await selectSetting('模型', 'fake-unknown')
  await strength.filter({ hasText: '暂未提供列表' }).waitFor()
  assert(await strength.isDisabled())
  await selectSetting('模型', 'fake-reasoning')
  await selectSetting('思考强度', 'high')
  await send('演示')
  const activity = page.locator('.turn-activity')
  const thought = page.locator('.event-detail.thought')
  await thought.getByText('思考中').waitFor()
  assert.equal(await thought.locator('button').getAttribute('aria-expanded'), 'false')
  await thought.locator('button').click()
  await thought.getByText('先检查文件，再给出结果。核对测试结果。').waitFor()
  await page.locator('.event-detail.tool').getByText('读取示例文件', { exact: true }).waitFor()
  await shot(page, 'live-process.png')
  assert.equal(await thought.locator('button').getAttribute('aria-expanded'), 'true')
  await page.getByText('检查完成。', { exact: true }).waitFor()
  await page.reload()
  await page.getByText('检查完成。', { exact: true }).waitFor()
  assert.equal(await page.getByLabel(/上下文窗口占用/).count(), 1)
  assert.equal(await activity.getByText('正在等待 Agent 响应').count(), 0)
  await page.getByText('读取示例文件', { exact: true }).click()
  await page.getByRole('button', { name: /README\.md/ }).click()
  await page.getByRole('dialog', { name: '文件预览' }).getByRole('heading', { name: 'Banzi Web', exact: true }).waitFor()
  await page.getByRole('button', { name: '关闭', exact: true }).click()
  await send('权限')
  await page.getByRole('button', { name: '允许执行' }).waitFor()
  const tool = page.locator('.event-detail.tool').filter({ hasText: '运行示例命令' })
  await tool.waitFor()
  assert.equal(await tool.locator('..').getByRole('button', { name: '允许执行' }).count(), 1)
  await shot(page, 'inline-verdict.png')
  const mirror = await browser.newPage({ viewport: { width: 900, height: 800 }, colorScheme: 'light' })
  await mirror.clock.install()
  mirror.setDefaultTimeout(8000)
  mirror.on('pageerror', error => errors.push(error))
  await mirror.goto(`${origin}/#${new URLSearchParams({ link: secondDevice.link })}`)
  await mirror.getByRole('heading', { name: '待处理', exact: false }).first().waitFor()
  assert(!new URL(mirror.url()).hash.includes('link='))
  await mirror.getByRole('button', { name: /允许 fake_command/ }).click()
  await shot(mirror, 'attention-light.png')
  await mirror.getByText('填写拒绝理由（可选）', { exact: true }).click()
  await mirror.getByLabel('回复意见').fill('这段拒绝理由不应随批准送出')
  await mirror.getByRole('button', { name: '允许执行' }).click()
  await page.getByText('web-e2e-second 已处理', { exact: false }).first().waitFor()
  assert.equal(await page.getByText('这段拒绝理由不应随批准送出', { exact: false }).count(), 0)
  await mirror.goto(`${origin}/${new URL(page.url()).hash}`)
  await mirror.getByRole('heading', { name: '协议 v9 交互测试' }).waitFor()
  await page.getByText('已允许（只模拟，不执行命令）。', { exact: true }).waitFor()

  await send('提问')
  await page.getByRole('button', { name: '蓝', exact: true }).click()
  await page.getByText('选择了蓝色。', { exact: true }).waitFor()
  await send('自由回复')
  await page.getByLabel('回答问题').fill('紫色')
  await page.getByRole('button', { name: '回复', exact: true }).click()
  await page.getByText('收到了其他回答。', { exact: true }).waitFor()
  await send('挂起')
  await page.getByText('等待取消。', { exact: true }).waitFor()
  allowConnection = false
  await socketRoute.close()
  await page.getByText('连接已断开', { exact: false }).first().waitFor()
  assert.equal(await page.getByText('等待取消。', { exact: true }).count(), 1)
  await mirror.getByRole('button', { name: '停止当前轮次' }).click()
  await mirror.getByText('轮次结束', { exact: true }).waitFor()
  assert.equal(await page.getByText('轮次结束', { exact: true }).count(), 0)
  await page.getByText('无法建立 WebSocket 连接', { exact: false }).waitFor()
  allowConnection = true
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await page.getByText('轮次结束', { exact: true }).waitFor()
  await mirror.locator('.stage-toolbar').getByRole('button', { name: /^待处理/ }).click()
  const mirrorInbox = mirror.getByRole('dialog', { name: /^待处理/ })
  const resolvedPermission = mirrorInbox.getByText('web-e2e-second 已处理', { exact: false })
  await resolvedPermission.waitFor()
  await mirror.clock.fastForward(121_000)
  await resolvedPermission.waitFor({ state: 'detached' })
  await mirrorInbox.getByRole('button', { name: '关闭', exact: true }).click()
  await mirror.getByText('web-e2e-second 已处理', { exact: false }).first().waitFor()
  await mirror.close()
  await page.reload()
  await page.getByText('等待取消。', { exact: true }).waitFor()
  assert.equal(await page.getByText('等待取消。', { exact: true }).count(), 1)

  await page.goto(origin)
  await page.getByRole('button', { name: '新建任务' }).click()
  await page.getByLabel('任务标题').fill('自动分派流程')
  await page.getByLabel('任务目标').fill('验证自动任务直接进入执行')
  await page.getByRole('radio', { name: /托管/ }).check()
  await page.getByRole('radio', { name: /协作/ }).check()
  await page.getByRole('button', { name: '创建任务' }).click()
  await page.getByRole('heading', { name: '自动分派流程' }).waitFor()
  assert.equal(cli('tasks', 'list').find(t => t.title === '自动分派流程').driver, 'collab')

  const completed = cli('tasks', 'list').find(task => task.title === '自动分派流程')
  assert.equal(completed.driver, 'collab')
  await page.getByRole('button', { name: '切回由我驱动' }).click()
  await page.getByRole('button', { name: '交给带队人' }).click()
  await page.getByText('托管 (superagent)', { exact: true }).waitFor()
  assert.equal(cli('tasks', 'list').find(task => task.id === completed.id).driver, 'superagent')
  cli('tasks', 'cancel', completed.id)
  await page.getByRole('button', { name: '提炼记忆草稿' }).click()
  await until(() => cli('memory', 'list').some(draft => draft.task === completed.id), '只读整理会话生成草稿')
  await page.getByRole('main').getByRole('button', { name: 'banzi', exact: true }).click()
  await page.getByRole('main').getByRole('button', { name: '待审 1', exact: true }).waitFor()
  await shot(page, 'memory-team.png')
  await page.getByRole('main').getByRole('button', { name: '待审 1', exact: true }).click()
  await page.getByRole('heading', { name: '记忆工作台' }).waitFor()
  await page.getByRole('button', { name: /浏览器验收记录/ }).click()
  await page.getByLabel('记忆正文').fill('审核后的经验')
  await page.getByLabel('标签（逗号分隔）').fill('后端，登录')
  await page.getByLabel('归档位置').selectOption('global')
  await page.getByRole('button', { name: '审核并归档' }).click()
  await page.getByText('草稿已归档', { exact: true }).waitFor()
  assert.equal(cli('memory', 'list').length, 0)
  await page.getByRole('button', { name: /全部记忆|^浏览$/ }).first().click()
  await page.getByLabel('检索记忆').fill('审核后的经验')
  await page.locator('.memory-results strong').filter({ hasText: /^审核后的经验$/ }).first().click()
  await page.locator('.memory-grid article').getByText('审核后的经验', { exact: true }).waitFor()
  await page.getByRole('button', { name: '编辑或补充' }).click()
  await page.getByRole('dialog').getByLabel('适用范围').fill('Web 验收')
  await page.getByLabel('来源与依据').fill('界面回归')
  await page.getByLabel('记忆正文').fill('人工维护的经验')
  await page.getByRole('button', { name: '预览变更' }).click()
  await page.getByRole('button', { name: '直接保存' }).click()
  await page.locator('.memory-grid article').getByText('人工维护的经验', { exact: true }).waitFor()
  await shot(page, 'memory-detail.png')
  await page.setViewportSize({ width: 390, height: 844 })
  await page.getByRole('button', { name: '返回列表' }).click()
  assert.equal(await page.getByLabel('检索记忆').inputValue(), '审核后的经验')
  await page.getByLabel('检索记忆').fill('人工维护的经验')
  await page.locator('.memory-results strong').filter({ hasText: /^人工维护的经验$/ }).first().waitFor()
  await shot(page, 'memory-list-mobile.png')
  await page.setViewportSize({ width: 1440, height: 940 })
  await page.getByRole('button', { name: '来源复核' }).click()
  await page.getByLabel('复核记忆块').selectOption('global')
  await page.getByRole('button', { name: '立即复核' }).click()
  await page.getByText('待核实', { exact: true }).first().waitFor()



  await page.getByRole('button', { name: '全部记忆' }).click()
  await page.getByRole('button', { name: '新建记忆' }).click()
  const editor = page.getByRole('dialog')
  await editor.getByLabel('目标记忆块').selectOption('global')
  await editor.getByLabel('条目键').fill('session/qa.md')
  await editor.getByLabel('从会话提炼').selectOption({ label: 'developer · 协议 v9 交互测试' })
  await editor.getByRole('checkbox').first().check()
  await editor.getByLabel('适用范围').fill('验收记录')
  await editor.getByLabel('来源与依据').fill('浏览器选择会话')
  await editor.getByLabel('记忆正文').fill('选取原始消息后提炼的结论')
  await editor.getByRole('button', { name: '预览变更' }).click()
  assert.equal(await editor.getByRole('button', { name: '直接保存' }).count(), 0)
  await editor.getByRole('button', { name: '提交草稿' }).click()
  await editor.waitFor({ state: 'hidden' })
  assert.equal(cli('memory', 'list').length, 1)
  assert.equal(cli('memory', 'search', 'banzi', '选取原始消息后提炼的结论').length, 0)
  await page.getByRole('button', { name: '管理记忆块' }).click()
  await page.getByRole('button', { name: '登记 Git 分支' }).click()
  await editor.getByLabel('仓库 URL').fill(root)
  await editor.getByRole('button', { name: '查询远端分支' }).click()
  await editor.getByText(/已查到 .* 个分支/).waitFor()
  await editor.getByLabel('块名').fill('knowledge')
  await editor.getByLabel('简介').fill('项目经验')
  await editor.getByLabel('分支', { exact: true }).fill('knowledge')
  await editor.getByLabel('访问方式').selectOption('propose')
  await editor.getByRole('button', { name: '全局登记' }).click()
  await page.getByRole('checkbox', { name: 'knowledge', exact: true }).check()
  await page.getByRole('button', { name: '保存挂载' }).click()
  await page.getByText(/待首次推送/).waitFor()
  await shot(page, 'memory-manage.png')
  await page.getByRole('button', { name: '推送分支' }).click()
  await editor.getByText(/将推送此分支的全部 1 个提交/).waitFor()
  await editor.getByRole('button', { name: '确认推送全部提交' }).click()
  await editor.waitFor({ state: 'hidden' })
  git('show-ref', '--verify', 'refs/heads/knowledge')

  const incompatible = await browser.newPage()
  incompatible.setDefaultTimeout(8000)
  let attempted = 0
  await incompatible.routeWebSocket('**/ws', route => {
    attempted++
    const server = route.connectToServer()
    route.onMessage(data => {
      const frame = JSON.parse(String(data))
      if (frame.method === 'hello') frame.params.protocol = 8
      server.send(JSON.stringify(frame))
    })
  })
  await incompatible.goto(`${origin}/#${new URLSearchParams({ link: secondDevice.link })}`)
  await incompatible.getByText('协议版本不匹配', { exact: false }).waitFor()
  assert.equal(attempted, 1)
  await incompatible.close()
  assert.deepEqual(errors, [])
  console.log('浏览器与真实 daemon 联调通过')
} catch (error) {
  if (screenshotDir && browser) {
    const page = browser.contexts().flatMap(context => context.pages()).at(-1)
    if (page) await shot(page, 'failure.png').catch(() => {})
  }
  console.error(logs.slice(-5000))
  throw error
} finally {
  await browser?.close()
  for (const child of children) child.kill('SIGTERM')
  await Promise.all(children.map(child => child.exitCode !== null || child.signalCode
    ? Promise.resolve() : new Promise(accept => child.once('exit', accept))))
  await rm(temp, { recursive: true, force: true })
}
