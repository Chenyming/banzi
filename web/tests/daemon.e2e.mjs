import assert from 'node:assert/strict'
import { execFileSync, spawn, spawnSync } from 'node:child_process'
import { mkdir, mkdtemp, readFile, readdir, rename, rm, writeFile } from 'node:fs/promises'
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
const policyLabel = '每次分派新建会话'
const teamCard = (page, name) => page.locator('.team-card').filter({
  has: page.getByRole('heading', { name, exact: true }),
})
const projectPanel = page => teamCard(page, 'banzi').getByRole('button', { name: '项目组面板' })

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
async function shot(page, filename, target = page) {
  if (!screenshotDir) return
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
  await target.screenshot({ path: join(screenshotDir, filename) })
}

async function exerciseProjectTools(page, area, data, cli) {
  const root = join(data, 'teams', 'banzi', 'main')
  const name = 'verify-downloads'
  const path = join(root, 'tools', name)
  const script = `#!/bin/sh
set -eu
test "$FORMAT" = "pdf"
test "$BANZI_TRIGGER" = "before_assignment_done"
test "$PWD" = "$BANZI_SHARED"
printf '%s\\n' "$BANZI_ASSIGNMENT_ID" > "$BANZI_ASSIGNMENT_ID.txt"
printf '{"message":"已核对交付","artifacts":["shared/%s.txt"]}\\n' "$BANZI_ASSIGNMENT_ID"
`
  await area.getByRole('button', { name: '管理工具' }).click()
  const dialog = page.getByRole('dialog', { name: '管理工具' })
  const button = name => dialog.getByRole('button', { name, exact: true })
  const content = dialog.getByLabel('文件内容')
  const entry = dialog.getByRole('button', { name: /verify-downloads/ })
  const save = async () => {
    await dialog.getByText('有未保存的改动').waitFor()
    await button('保存文件').click()
    await dialog.getByText('文件已保存').waitFor()
    await dialog.getByRole('button', { name: '重读文件', disabled: false }).waitFor()
    assert.ok(await button('保存文件').isDisabled())
  }
  await button('新建脚本').click()
  await dialog.getByLabel('相对路径').fill('../bad')
  assert.ok(await button('保存文件').isDisabled())
  await dialog.getByLabel('相对路径').fill(name)
  await content.fill('#!/bin/sh\nexit 1\n')
  await save()
  await entry.getByText(/可执行/).waitFor()
  await dialog.getByLabel('可执行').uncheck()
  await save()
  await entry.getByText(/普通文件/).waitFor()
  const changed = '#!/bin/sh\nexit 2\n'
  await writeFile(path, changed)
  await content.fill(script)
  await button('保存文件').click()
  await dialog.getByRole('alert').waitFor()
  assert.equal(await content.inputValue(), script)
  assert.equal(await readFile(path, 'utf8'), changed)
  await button('重读文件').click()
  await page.getByRole('button', { name: '放弃改动', exact: true }).click()
  await until(async () => await content.inputValue() === changed, '重读外部修改')
  await content.fill(script)
  await dialog.getByLabel('可执行').check()
  await save()
  await entry.getByText(/可执行/).waitFor()
  await shot(page, 'project-tools.png')
  await page.setViewportSize({ width: 320, height: 740 })
  await content.scrollIntoViewIfNeeded()
  assert.ok(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth), '管理工具窄屏溢出')
  await shot(page, 'project-tools-phone.png')
  await page.setViewportSize({ width: 1440, height: 812 })
  const binary = Buffer.from([0, 255, 42])
  await dialog.locator('input[type=file]').setInputFiles({ name: 'helper.bin', mimeType: 'application/octet-stream', buffer: binary })
  await dialog.getByText(/导入 helper.bin/).waitFor()
  await save()
  assert.deepEqual(await readFile(join(root, 'tools/helper.bin')), binary)
  await button('删除文件').click()
  await button('确认删除').click()
  await dialog.getByRole('button', { name: /helper.bin/ }).waitFor({ state: 'hidden' })
  await button('提交工具').click()
  const commit = page.getByRole('dialog', { name: '提交项目工具' })
  await commit.getByRole('button', { name: '确认提交工具' }).click()
  await commit.getByText(/已提交 [0-9a-f]+/).waitFor()
  await commit.getByRole('button', { name: '完成' }).click()
  await button('关闭').click()
  assert.equal(execFileSync('git', ['show', 'HEAD:tools/' + name], {cwd:root, encoding:'utf8'}), script)
  assert.deepEqual(cli('teams', 'tools', 'banzi').files.map(f => [f.path, f.executable]), [[name, true]])
}

async function checkRoleEditing(origin, link, errors) {
  // 记录真实保存请求，控制实例列表的返回时机和预览任务的读取结果。
  const editor = await browser.newPage()
  editor.setDefaultTimeout(8000)
  editor.on('pageerror', error => errors.push(error))
  const queried = []
  let modelCalls = 0
  let holdListing = false
  let releaseListing
  await editor.routeWebSocket('**/ws', route => {
    const server = route.connectToServer()
    route.onMessage(data => {
      const { id, method, params } = JSON.parse(String(data))
      const reject = message => route.send(JSON.stringify({ jsonrpc: '2.0', id, error: { code: -32004, message } }))
      if (method === 'config/models' && params.member === 'developer') modelCalls++
      if (method === 'roles/instances') {
        queried.push(params.member)
        if (holdListing && params.member === 'trial') {
          releaseListing = () => reject('暂时无法核对实例')
          return
        }
      }
      if (method === 'tasks/list' && params.team === 'banzi' && params.all) {
        route.send(JSON.stringify({ jsonrpc: '2.0', id, result: [{ id: 't_999991', title: '预览占位测试' }] }))
      } else if (method === 'tasks/get' && params.task === 't_999991') reject('测试任务详情读取失败')
      else server.send(data)
    })
  })
  await editor.goto(origin + '/#' + new URLSearchParams({ link }))
  await editor.locator('.connection-dot[data-ready=true]').waitFor()
  await editor.goto(origin + '/#/config/banzi/members')
  const developer = editor.locator('[data-config-name="developer"]')
  await developer.locator('.config-item-summary').click()
  const refreshModels = developer.getByRole('button', { name: '刷新模型', disabled: false })
  await refreshModels.waitFor()
  const initialCalls = modelCalls
  assert.ok(initialCalls > 0)
  await developer.getByLabel('角色提示词').fill('修改提示词和分派策略')
  await developer.getByRole('checkbox', { name: policyLabel }).check()
  await editor.getByRole('button', { name: '保存角色', exact: true }).click()
  const appliedRoles = editor.getByText(/已写盘并重读/)
  await appliedRoles.waitFor()
  await refreshModels.click()
  await until(() => modelCalls > initialCalls, '手动刷新模型')
  assert.equal(modelCalls, initialCalls + 1)

  await developer.getByRole('button', { name: '预览', exact: true }).click()
  const previewTask = editor.getByRole('combobox', { name: '预览任务' })
  await previewTask.click()
  await editor.getByRole('option', { name: /预览占位测试/ }).click()
  const detailError = editor.getByText(/测试任务详情读取失败/)
  await detailError.waitFor()
  await previewTask.click()
  await editor.getByRole('option', { name: '使用占位任务' }).click()
  await detailError.waitFor({ state: 'hidden' })
  await editor.getByRole('dialog').getByRole('button', { name: '关闭' }).click()

  const rawButton = editor.getByRole('button', { name: 'TOML 源码' })
  const rawText = editor.locator('#raw')
  const saveRaw = async text => {
    queried.length = 0
    await rawText.fill(text)
    await editor.getByRole('button', { name: '保存并生效' }).click()
    await appliedRoles.waitFor()
    assert.doesNotMatch(await appliedRoles.innerText(), /部分实例状态未确认/)
  }
  await rawButton.click()
  const previous = await rawText.inputValue()
  assert.match(previous, /session_policy\s*=\s*"per_assignment"/)
  await saveRaw(previous + '\n[[members]]\nid="trial"\nengine="worker"\ndescription="测试"\n')
  assert.ok(queried.includes('trial'))
  holdListing = true
  await editor.getByRole('button', { name: '表单编辑' }).click()
  await editor.getByRole('button', { name: '移除角色 trial' }).click()
  const confirmRemoval = editor.getByRole('button', { name: '确认移除' })
  await until(() => releaseListing, '等待实例请求')
  assert.ok(await confirmRemoval.isDisabled())
  holdListing = false
  releaseListing()
  const recheck = editor.getByRole('button', { name: '重新核对实例' })
  await recheck.waitFor()
  assert.ok(await confirmRemoval.isDisabled())
  await recheck.click()
  await until(() => confirmRemoval.isEnabled(), '空列表允许移除')
  await editor.getByRole('dialog').getByRole('button', { name: '取消' }).click()
  await rawButton.click()
  await saveRaw(previous)
  assert.ok(!queried.includes('trial'))
  await editor.close()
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
  function setTestAuthor(cwd) {
    for (const [key, value] of [['user.name', 'Banzi Web Test'], ['user.email', 'banzi-test@example.invalid']]) {
      execFileSync('git', ['config', '--local', key, value], { cwd })
    }
  }
  setTestAuthor(root)
  await mkdir(join(root, 'public'))
  await writeFile(join(root, 'public/README.md'), '# Banzi 实例\n\n项目公共资料。\n')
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
[skill_sources.offline]
url = ${JSON.stringify(join(temp, 'unavailable-repository'))}

[skill_sources.common]
url = ${JSON.stringify(root)}
branch = "banzi/meta"

[engines.manager]
adapter = "fake"

[engines.worker]
adapter = "fake"
script = "worker.json"

[engines.builder]
adapter = "fake"
script = "builder.json"

[engines.curator]
adapter = "fake"
script = "curator.json"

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
    { steps: [{ type: 'tool', name: 'memory_propose', arguments: { block: 'global', operation: 'create', key: 'login', content: '# 自动生成的草稿', evidence: '浏览器验收记录' } }] },
  ] }))
  await writeFile(join(config, 'builder.json'), JSON.stringify({ version: 2, turns: [
    { steps: [{ type: 'message', text: '成员分派已接收。' },
      {type:'permission',action:{kind:'execute',command:'echo demo'},tool_name:'检查构建命令',input:{command:'echo demo'}}] },
    { steps: [usage, { type: 'tool', name: 'report_task', arguments: { status: 'done', summary: '测试改动完成', artifacts:['shared/检查 #100%.md'] } }] },
    { contains: '上报后追问', steps: [
      { type: 'message', text: '已在原工作树核对。' },
      { type: 'update', event: { type: 'usage_updated', turn: {
        input_tokens: 1_500_000, cache_read_tokens: 500_000, input_includes_cache_read: true, output_tokens: 200_000,
      } } },
    ] },
  ] }))
  await writeFile(join(config, 'teams', 'banzi.toml'), `
name = "banzi"
repo.url = ${JSON.stringify(root)}

[superagent]
engine = "manager"

[roots.src]
path = ${JSON.stringify(root)}
max_access = "write"

[[members]]
id = "developer"
engine = "worker"
description = "开发测试"
model = "test-model"
add_dirs = { src = "read" }

[[members]]
id = "builder"
engine = "builder"
description = "构建测试"
allow_delegate = false

[memory_curator]
engine = "curator"
`)
  run(cliPath, [...cliArgs, 'serve'], { cwd: temp })
  await until(async () => (await fetch(`http://127.0.0.1:${port}/health`)).ok, 'daemon')
  const teams = cli('teams', 'list')
  assert(teams[0]?.ok, JSON.stringify(teams))
  setTestAuthor(join(data, 'teams', teams[0].name, 'main'))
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
  const publicationRequests = []
  await page.routeWebSocket('**/ws', route => {
    socketRoute = route
    if (!allowConnection) return void route.close()
    const server = route.connectToServer()
    route.onMessage(data => {
      const { method } = JSON.parse(String(data))
      if (method === 'tasks/publish_preview' || method === 'tasks/publish') publicationRequests.push(method)
      server.send(data)
    })
  })
  await page.goto(origin)
  await shot(page, 'login.png')
  await page.getByLabel('设备连接链接').fill(device.link)
  await page.getByRole('button', { name: '连接工作台' }).click()
  await page.locator('.connection-dot[data-ready=true]').waitFor()
  const pick = async (name, option) => {
    await page.getByRole('combobox', { name, exact: true }).click()
    await page.getByRole('option', { name: option, exact: typeof option === 'string' }).click()
  }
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
  await page.getByRole('button', { name: '重读配置' }).click()
  await page.getByRole('status').filter({ hasText: 'broken' }).waitFor()
  // 重读结果先于项目组列表刷新到达，确认异常项目实际出现、移除后再进入目标项目。
  await teamCard(page, 'broken').waitFor()
  await rm(join(config, 'teams', 'broken.toml'))
  await page.getByRole('button', { name: '重读配置' }).click()
  await page.getByRole('status').filter({ hasText: '第 2 版' }).waitFor()
  await teamCard(page, 'broken').waitFor({ state: 'detached' })
  await projectPanel(page).click()
  for (const width of [1920, 1440, 1024, 375, 320, 1440]) {
    await page.setViewportSize({width, height:940})
    const layout = await page.locator('#members-panel').evaluate(panel => {
      const tasks = panel.querySelector('[aria-labelledby=project-tasks]').getBoundingClientRect()
      const members = panel.querySelector('[aria-labelledby=project-members]').getBoundingClientRect()
      const tabs = document.querySelector('.team-tabs').getBoundingClientRect()
      const buttons = document.querySelector('.team-tabs .tabs-list').getBoundingClientRect()
      return {
        vertical: members.top >= tasks.bottom + 12 && tasks.left === members.left && tasks.width === members.width,
        padded: buttons.top - tabs.top >= 8 && tabs.bottom - buttons.bottom >= 8,
        fits: panel.scrollWidth <= panel.clientWidth && document.querySelector('.team-header').scrollWidth <= document.querySelector('.team-header').clientWidth,
      }
    })
    assert.deepEqual(layout, {vertical:true, padded:true, fits:true}, `项目组布局 ${width}`)
  }
  const mainNav = page.getByRole('complementary', { name: '主导航' })
  const navigate = name => mainNav.getByRole('button', { name, exact: true }).click()
  assert.equal(await mainNav.getByRole('button', { name: '工作区文件' }).count(), 0)
  const tabs = page.getByRole('tablist', { name: '项目组视图' })
  assert.deepEqual(await tabs.getByRole('tab').allTextContents(), ['任务与成员', '工作区', '角色管理'])
  await tabs.getByRole('tab', { name: '工作区' }).click()
  const area = page.getByRole('tabpanel', { name: '工作区' })
  await area.getByText('主工作树', { exact: true }).waitFor()
  await area.getByText('资料工作树', { exact: true }).waitFor()
  await area.getByText('已结束仍有改动 · 0').waitFor()
  assert.equal(await area.getByRole('button', { name: '复制路径' }).count(), 2)
  await shot(page, 'project-worktrees.png')
  for (const width of [1024, 375, 320, 1440]) {
    await page.setViewportSize({ width, height: 812 })
    assert.ok(await area.evaluate(el => el.scrollWidth <= el.clientWidth && [...el.querySelectorAll('.tree-row')].every(row => row.scrollWidth <= row.clientWidth)), '工作树溢出 ' + width)
    if (width === 375) await shot(page, 'project-worktrees-phone.png')
  }
  await exerciseProjectTools(page, area, data, cli)
  await area.getByRole('button', { name: '编辑项目规则' }).click()
  const rules = page.getByRole('dialog', { name: /项目规则/ })
  assert.equal(new URL(page.url()).hash, '#/team/banzi/rules')
  const ruleText = rules.getByRole('textbox', { name: '项目规则' })
  await ruleText.fill('规则二')
  const rulePath = join(data,'teams','banzi','meta','rules.md')
  await writeFile(rulePath, '另一个编辑器')
  await rules.getByRole('button', { name: '保存规则并生效' }).click()
  await rules.getByRole('alert').waitFor()
  assert.equal(await ruleText.inputValue(), '规则二')
  assert.equal(await readFile(rulePath, 'utf8'), '另一个编辑器')
  await writeFile(rulePath, '规则一')
  await rules.getByRole('button', { name: '保存规则并生效' }).click()
  await rules.getByRole('status').filter({ hasText: '配置已重读' }).waitFor()
  assert.equal(await readFile(rulePath, 'utf8'), '规则二')
  await rules.getByRole('button', { name: '关闭' }).click()
  // 刷新时只影响主工作树。重读使项目损坏后，必须丢弃所有行和打开的资料提交预览。
  const publicDir = join(data, 'teams/banzi/main/public')
  const movedPublic = join(temp, 'moved-public')
  await rename(publicDir, movedPublic)
  await area.getByRole('button', { name: '刷新' }).click()
  const mainTree = area.locator('[data-kind="main"]')
  await mainTree.getByText(/public_missing/).waitFor()
  assert.ok(await mainTree.getByRole('button', {name:'查看文件'}).isDisabled())
  const metaCommit = page.getByRole('dialog', { name: '提交项目资料' })
  await area.getByRole('button', { name: '提交项目资料' }).click()
  await metaCommit.getByRole('checkbox', { name: 'rules.md' }).waitFor()
  assert.deepEqual(cli('reload').broken_teams.map(t => t.team), ['banzi'])
  await area.getByRole('button', {name:'修复配置'}).waitFor()
  assert.equal(await area.locator('.tree-row').count(), 0)
  await metaCommit.waitFor({state:'hidden'})
  await rename(movedPublic, publicDir)
  const repaired = cli('reload')
  assert.deepEqual(repaired.broken_teams, [])
  await mainTree.getByRole('button', {name:'查看文件', disabled:false}).waitFor()
  assert.equal(await metaCommit.count(), 0)
  await area.getByRole('button', { name: '提交项目资料' }).click()
  await metaCommit.getByRole('checkbox', { name: 'rules.md' }).waitFor()
  await metaCommit.getByRole('button', { name: '确认提交资料' }).click()
  await metaCommit.getByText(/已提交 [0-9a-f]+/).waitFor()
  await metaCommit.getByRole('button', { name: '完成' }).click()
  await navigate('配置')
  await page.getByRole('tab', { name: /^技能库/ }).click()
  const sources = page.locator('.config-card').filter({ hasText: '只读技能库' })
  const source = name => sources.locator('section').filter({ has: page.getByText(name, { exact: true }) })
  await source('offline').getByRole('button', { name: '导入' }).click()
  await source('offline').getByText(/fetch_failed/).waitFor()
  await source('common').getByRole('button', { name: '导入' }).click()
  await source('common').getByText(/新增 2/).waitFor()
  await sources.getByLabel('搜索技能').fill('  OFFLINE  ')
  await source('offline').getByText(/fetch_failed/).waitFor()
  assert.equal(await source('common').count(), 0)
  await sources.getByLabel('搜索技能').fill('demo')
  await source('common').getByRole('button', { name: 'common/demo-skill' }).click()
  const skill = page.getByRole('dialog', { name: 'common/demo-skill' })
  await skill.getByRole('button', { name: '原文' }).click()
  await skill.locator('pre').filter({ hasText: '测试技能' }).waitFor()
  await skill.getByRole('button', { name: '关闭' }).click()
  await shot(page, 'skill-library.png')
  // 从全局文件列表进入项目，打开规则后返回到同一份角色草稿。
  await page.locator('#files [title="teams/banzi.toml"]').click()
  await page.getByRole('tab', { name: /^角色管理/ }).click()
  assert.equal(new URL(page.url()).hash, '#/config/banzi/members')
  const projectRole = page.locator('[data-config-name="developer"]')
  await projectRole.locator('.config-item-summary').click()
  const prompt = projectRole.getByLabel('角色提示词')
  await prompt.fill('规则窗口返回后保留的草稿')
  await page.getByRole('button', { name: '项目规则', exact: true }).click()
  await rules.getByRole('button', { name: '关闭' }).click()
  await page.waitForURL('**/#/config/banzi/members')
  assert.equal(await prompt.inputValue(), '规则窗口返回后保留的草稿')
  await mainNav.locator('.nav-label[title=banzi]').click()
  await page.getByRole('button', { name: 'developer 角色设置' }).click()
  const rolePage = page.getByRole('tabpanel', { name: '角色管理' })
  const dev = rolePage.locator('[data-config-name="developer"]')
  const selectedSkill = dev.getByRole('checkbox', { name: '启用 common/demo-skill' })
  const preload = dev.getByRole('checkbox', { name: '预加载正文 common/demo-skill' })
  await selectedSkill.waitFor()
  assert.equal(await dev.getByLabel('角色提示词').inputValue(), '规则窗口返回后保留的草稿')
  assert.equal(await rolePage.locator('.config-item-summary[aria-expanded=true]').count(), 1)
  assert.ok(await preload.isDisabled())
  await selectedSkill.check()
  await preload.check()
  await selectedSkill.uncheck()
  assert.equal(await preload.isChecked(), false)
  await selectedSkill.check()
  await preload.check()
  await dev.getByLabel('角色提示词').fill('测试角色草稿')
  await tabs.getByRole('tab', { name: '任务与成员' }).click()
  await tabs.getByRole('tab', { name: '角色管理' }).click()
  assert.equal(await dev.getByLabel('角色提示词').inputValue(), '测试角色草稿')
  await page.getByRole('button', { name: '项目设置', exact: true }).click()
  await page.getByRole('tab', { name: /^角色管理/ }).click()
  assert.equal(await page.getByLabel('角色提示词').inputValue(), '测试角色草稿')
  await page.goBack()
  await dev.getByRole('button', { name: '预览', exact: true }).click()
  const draftPreview = page.getByRole('dialog', { name: /未保存草稿/ })
  await draftPreview.locator('pre').filter({ hasText: '测试角色草稿' }).waitFor()
  await draftPreview.getByRole('button', { name: '首次任务消息' }).click()
  await draftPreview.locator('pre').filter({ hasText: '测试技能' }).waitFor()
  await draftPreview.getByRole('button', { name: '有效能力' }).click()
  await draftPreview.getByText(/common\/demo-skill/).first().waitFor()
  await draftPreview.getByRole('button', { name: '关闭' }).click()
  await rolePage.getByRole('button', { name: '保存角色' }).click()
  await rolePage.getByText(/新会话将使用最新配置/).waitFor()
  await shot(page, 'role-editor.png')
  for (const width of [1024, 375, 320, 1440]) {
    await page.setViewportSize({ width, height: 900 })
    assert.ok(await rolePage.locator('.page-body').evaluate(el => el.scrollWidth <= el.clientWidth), '角色页面溢出 ' + width)
    if (width === 375) await shot(page, 'role-editor-phone.png')
  }
  await page.getByRole('button', { name: '总览', exact: true }).last().click()
  await shot(page, 'board.png')
  await navigate('收起侧边栏')
  await projectPanel(page).click()
  await tabs.getByRole('tab', { name: '工作区' }).click()
  await area.getByRole('button', { name: '查看文件', exact: true }).click()
  const rootPicker = page.getByRole('combobox', { name: '切换根目录' })
  const rootAccess = page.locator('.workspace-root > .badge:visible')
  await rootPicker.filter({ hasText: /^公共资料 · main\/public$/ }).waitFor()
  assert.equal(await rootAccess.innerText(), '只读')
  await page.getByRole('button', { name: /README\.md/ }).click()
  await page.getByRole('heading', { name: 'Banzi 实例' }).waitFor()
  await navigate('记忆工作台')
  await page.getByText('当前范围尚无记忆条目').waitFor()
  assert.equal(await mainNav.getByRole('button', { name: '记忆工作台', exact: true }).getAttribute('aria-current'), 'page')
  assert.equal(Math.round((await mainNav.boundingBox()).width), 52)
  const memoryHeader = page.locator('.mem-top:visible')
  await memoryHeader.getByRole('button', { name: /全局权限审批/ }).click()
  await page.getByRole('dialog').getByText('暂无待审批权限').waitFor()
  await page.keyboard.press('Escape')
  await memoryHeader.getByRole('button', { name: '快速切换' }).click()
  await page.getByRole('dialog', { name: '快速切换' }).waitFor()
  await page.keyboard.press('Escape')
  const memoryUrl = page.url()
  const memoryIndex = await page.evaluate(() => history.state.banziIndex)
  const brokenTeam = join(config, 'teams', 'invalid.toml')
  await writeFile(brokenTeam, '[incomplete')
  await page.locator('.mem-top').getByTitle('返回总览').click()
  await navigate('配置')
  await navigate('展开侧边栏')
  const configPanel = page.locator('.config-shell')
  await configPanel.getByRole('tab', { name: /^记忆/ }).click()
  await configPanel.getByRole('status').filter({ hasText: 'invalid.toml' }).waitFor()
  // 文件列表加载后项目被外部移除。新路由不可继续呈现或保存旧文件，恢复后重读目标。
  await rm(brokenTeam)
  await page.locator('#files [title="teams/invalid.toml"]').click()
  await configPanel.getByText(/无法找到指定配置/).waitFor()
  assert.equal(await configPanel.locator('#fields').count(), 0)
  assert.equal(await configPanel.getByRole('button', { name: /保存/ }).count(), 0)
  await writeFile(brokenTeam, '[incomplete')
  await configPanel.getByRole('button', { name: '重读文件' }).click()
  await configPanel.locator('textarea').filter({ visible:true }).first().waitFor()
  assert.equal(await configPanel.locator('textarea:visible').first().inputValue(), '[incomplete')
  await page.locator('#files [title="config.toml"]').click()
  await configPanel.getByRole('tab', { name: /^记忆/ }).click()
  await configPanel.getByRole('status').filter({ hasText: 'invalid.toml' }).waitFor()
  await rm(brokenTeam)
  await configPanel.getByRole('button', { name: '重新读取挂载' }).click()
  await configPanel.getByText('部分项目组挂载读取失败').waitFor({state:'hidden'})
  assert.equal(await configPanel.getByRole('tab', { name: /^Agent/ }).count(), 0)
  await configPanel.getByRole('tab', { name: '限额与策略' }).click()
  const worktree = configPanel.locator('.config-card').filter({ hasText: '工作树授权策略' })
  assert.equal(await worktree.getByRole('checkbox').count(), 16)
  await shot(page, 'worktree-policy.png', worktree)
  await configPanel.getByRole('tab', { name: /^引擎/ }).click()
  assert.ok(await configPanel.locator('.config-item-summary[aria-expanded=false]').count() > 0)
  assert.equal(await configPanel.locator('.config-item-summary[aria-expanded=true]').count(), 0)
  await configPanel.getByRole('button', { name: '全部展开' }).click()
  await configPanel.getByRole('button', { name: '检查引擎' }).click()
  await configPanel.locator('.engine-check').getByText('manager', { exact: true }).waitFor()
  await shot(page, 'config-engines.png')
  const formBody = configPanel.locator('.page-body')
  assert.ok(await formBody.evaluate(el => {
    el.scrollTop = el.scrollHeight
    return el.scrollTop > 0 && el.scrollWidth <= el.clientWidth &&
      el.querySelector('.config-body').getBoundingClientRect().bottom <= innerHeight
  }))
  await configPanel.getByRole('tab', { name: '基础与服务' }).click()
  const retention = configPanel.getByLabel('原始记录保留天数')
  await retention.fill('21')
  const draftUrl = page.url()
  const draftIndex = await page.evaluate(() => history.state.banziIndex)
  page.once('dialog', dialog => dialog.dismiss())
  await page.evaluate(delta => new Promise((resolve, reject) => {
    const timeout = setTimeout(() => reject(new Error('未恢复原历史条目')), 5000)
    const original = location.href
    function onPop() {
      if (location.href !== original) return
      window.removeEventListener('popstate', onPop)
      clearTimeout(timeout)
      resolve()
    }
    window.addEventListener('popstate', onPop)
    history.go(delta)
  }), memoryIndex - draftIndex)
  assert.equal(page.url(), draftUrl)
  assert.equal(await page.evaluate(() => history.state.banziIndex), draftIndex)
  assert.equal(await retention.inputValue(), '21')
  await page.setViewportSize({ width: 375, height: 812 })
  await page.getByRole('button', { name: '打开导航' }).click()
  page.once('dialog', dialog => dialog.dismiss())
  await navigate('总览')
  await page.getByRole('button', { name: '关闭导航' }).click()
  assert.equal(await retention.inputValue(), '21')
  await page.setViewportSize({ width: 1440, height: 940 })
  page.once('dialog', dialog => dialog.dismiss())
  await navigate('总览')
  assert.equal(await retention.inputValue(), '21')
  for (const width of [1024, 740, 390, 320, 1440]) {
    await page.setViewportSize({ width, height: 840 })
    assert.equal(await retention.inputValue(), '21')
    assert.ok(await formBody.evaluate(el => el.scrollWidth <= el.clientWidth && document.documentElement.scrollWidth <= innerWidth), String(width))
    if (width === 320) await shot(page, 'config-phone.png')
  }
  await page.keyboard.press('Control+s')
  await configPanel.getByText('已保存 · 服务尚未读取').waitFor()
  // 切换文件后仍然需要服务重读，不能把磁盘中的版本当成生效状态。
  await configPanel.getByTitle('teams/banzi.toml', {exact: true}).click()
  await configPanel.getByRole('tab', {name: /^角色管理/}).waitFor()
  await configPanel.getByTitle('config.toml', {exact: true}).click()
  await configPanel.getByText('已保存 · 服务尚未读取').waitFor()
  assert.equal(await retention.inputValue(), '21')
  await configPanel.getByRole('button', { name: '重读配置' }).click()
  await configPanel.getByText('已生效 · v' + (repaired.generation + 2)).waitFor()
  await retention.fill('22')
  await configPanel.getByRole('button', { name: '保存并生效' }).click()
  await configPanel.getByText('已生效 · v' + (repaired.generation + 3)).waitFor()
  assert.match(await readFile(globalPath, 'utf8'), /raw_retention_days = 22/)
  // 取消后退后，原来的记忆工作台仍应保留。
  const savedIndex = await page.evaluate(() => history.state.banziIndex)
  await page.evaluate(index => history.go(index - history.state.banziIndex), memoryIndex)
  await page.waitForURL(memoryUrl)
  await page.getByText('当前范围尚无记忆条目').waitFor()
  await page.evaluate(index => history.go(index - history.state.banziIndex), savedIndex)
  await page.waitForURL(draftUrl)
  await retention.waitFor()
  assert.equal(await retention.inputValue(), '22')
  await navigate('总览')
  await page.setViewportSize({ width: 1440, height: 940 })

  await page.locator('.page-header').getByRole('button', { name: '新建任务' }).click()
  await page.getByLabel('任务标题').fill('任务看板与工作台联调')
  await page.getByLabel('任务目标').fill('验证 Banzi Web 与 daemon 的任务链路')
  await page.getByRole('button', { name: '创建任务' }).click()
  await page.getByRole('heading', { name: '任务看板与工作台联调' }).waitFor()
  await page.getByRole('button', { name: '与 superagent 对话' }).click()
  await page.getByLabel('发消息给 superagent').fill('验证常驻会话')
  assert.equal(await page.getByRole('checkbox', { name: policyLabel }).count(), 0)
  await page.getByRole('button', { name: '发送', exact: true }).click()
  await page.getByText('fake: 验证常驻会话').waitFor()
  await page.getByLabel('发消息给 superagent').fill('折叠屏草稿')
  await page.setViewportSize({ width: 740, height: 850 })
  assert.equal(await page.getByLabel('发消息给 superagent').inputValue(), '折叠屏草稿')
  await shot(page, 'agents-folded-open.png')
  await page.setViewportSize({ width: 320, height: 680 })
  assert.equal(await page.getByLabel('发消息给 superagent').inputValue(), '折叠屏草稿')
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth), 320)
  assert.ok(await page.getByRole('button', { name: '刷新目录' }).evaluate(e => e.getBoundingClientRect().right <= innerWidth))
  await shot(page, 'agents-phone.png')
  for (const [width,height] of [[320,640],[375,812],[812,375],[1024,768],[1440,900],[1920,1080]]) {
    await page.setViewportSize({width,height})
    const input = page.getByLabel('发消息给 superagent')
    await input.fill('多行输入\n'.repeat(7))
    assert.ok(await input.evaluate(field => {
      const panel = field.closest('.session-panel').getBoundingClientRect()
      const button = field.closest('form').querySelector('[type=submit]').getBoundingClientRect()
      return button.left >= panel.left && button.right <= panel.right && button.bottom <= panel.bottom + 1
    }), '发送按钮被裁切 '+width)
  }
  await page.setViewportSize({width:320,height:680})
  await page.getByLabel('发消息给 superagent').fill('折叠屏草稿')
  await pick('切换根目录', /公共资料/)
  assert.equal(await rootPicker.innerText(), '公共资料 · main/public')
  assert.equal(await rootAccess.innerText(), '只读')
  await page.getByRole('button', { name: /README\.md/ }).click()
  await page.getByRole('heading', { name: 'Banzi 实例', exact: true }).waitFor()
  await page.getByRole('button', { name: '返回目录' }).click()
  await page.getByRole('button', { name: /README\.md/ }).waitFor()
  await page.getByRole('button', { name: '会话区全屏' }).click()
  assert.equal(await page.getByLabel('发消息给 superagent').evaluate(element => element.getBoundingClientRect().bottom <= innerHeight), true)
  await page.keyboard.press('Escape')
  await page.getByRole('button', { name: '打开导航' }).click()
  await page.getByRole('button', { name: '关闭导航' }).click()
  assert.equal(await page.getByLabel('发消息给 superagent').inputValue(), '折叠屏草稿')
  await page.setViewportSize({ width: 1440, height: 940 })

  await page.getByRole('tab', { name: '工作台', exact: true }).click()
  await page.getByRole('combobox', { name: '切换根目录' }).click()
  await page.getByRole('option', { name: /公共资料 · main\/public/ }).click()
  await page.getByRole('button', { name: /README\.md/ }).click()
  await page.getByRole('heading', { name: 'Banzi 实例', exact: true }).waitFor()
  await pick('切换根目录', 'src')
  assert.equal(await rootAccess.innerText(), '可授权读写')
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
  assert.equal(Math.round((await page.getByRole('complementary', { name: '主导航' }).boundingBox()).width), 52)
  await page.getByRole('button', { name: '展开侧边栏' }).click()

  await page.getByRole('tab', { name: '任务看板' }).click()
  await page.getByRole('button', { name: '任务操作' }).click()
  await page.getByRole('button', { name: '任务设置' }).click()
  const limits = page.getByRole('dialog', { name: '任务设置' })
  await limits.getByLabel('任务卡上限').fill('25')
  await pick('按来源建议自动派发', '开启')
  await limits.getByRole('button', { name: '保存' }).click()
  await limits.waitFor({state:'hidden'})
  await page.getByText('共 0 张').waitFor()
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
  await dispatch('准备验证任务提交的工作树', '提交验证结果')
  await page.locator('.desk-row').filter({ hasText: '准备验证任务提交' }).getByText('已暂停').waitFor()
  await page.getByRole('button', { name: '仅此卡继续' }).click()
  await page.getByRole('button', { name: '恢复全板' }).click()
  await page.getByRole('button', { name: '暂停全板' }).waitFor()
  await dispatch('等待构建', '检查构建结果')
  await page.getByRole('button', { name: '暂停 等待构建' }).click()
  await page.getByRole('button', { name: '继续', exact: true }).waitFor()
  await page.getByRole('tab', { name: '概览' }).click()
  await page.locator('.desk-tile').filter({ hasText: '等待构建' }).waitFor()
  await page.getByRole('button', { name: '权限审批 1', exact: true }).waitFor()
  await shot(page, 'desk-overview.png')
  await page.setViewportSize({ width: 320, height: 740 })
  await page
    .locator('.compact-states')
    .getByText(/未开始/)
    .click()
  await page.locator('.desk-tile').filter({ hasText: '等待构建' }).waitFor()
  assert.ok(await page.locator('.task-summary').evaluate((e) => e.scrollWidth <= e.clientWidth))
  await page.setViewportSize({ width: 1440, height: 940 })
  assert.equal(await page.locator('.desk-column').count(),3)
  assert.equal(await page.getByRole('button', {name:'甘特图'}).count(),0)
  await page.getByRole('tab', { name: '任务看板' }).click()
  await page.getByRole('button', { name: '处理审批' }).click()
  const approvals = page.getByRole('dialog', { name: '权限审批' })
  await approvals.getByRole('button', { name: /允许 检查构建命令/ }).click()
  await approvals.getByRole('button', { name: '允许执行' }).click()
  await approvals.getByText(/暂无待审批权限/).waitFor()
  await approvals.getByRole('button', { name: '关闭', exact: true }).click()
  await page.getByRole('button', { name: '权限审批 0', exact: true }).waitFor()
  await page.getByRole('button', { name: '继续', exact: true }).click()
  const work = page.locator('.kanban-list')
  // 等待继续操作的新看板版本，避免拿暂停时的旧版本打开编辑器。
  await work.getByRole('button', { name: '暂停 等待构建', exact: true }).waitFor()
  // 用表头文字的实际位置核对各行，避免只比较占满整列的网格单元格。
  const alignment = await work.evaluate(table => {
    const headers = [...table.querySelectorAll('[role="columnheader"]')].map(header => {
      const range = document.createRange()
      range.selectNodeContents(header)
      return range.getBoundingClientRect()
    })
    const center = rect => rect.left + rect.width / 2
    return [...table.querySelectorAll('.desk-row:not(.kanban-heading)')].map(row => {
      const tags = [...row.querySelectorAll('.state, .party')]
      const buttons = row.querySelectorAll('.desk-actions button')
      const actions = (buttons[0].getBoundingClientRect().left + buttons[buttons.length - 1].getBoundingClientRect().right) / 2
      return {
        offsets: [row.querySelector('.desk-title').getBoundingClientRect().left - headers[0].left,
          ...tags.map((tag, i) => center(tag.getBoundingClientRect()) - center(headers[i + 1])), actions - center(headers[4])],
        padded: tags.every(tag => {
          const style = getComputedStyle(tag)
          return parseFloat(style.paddingLeft) > 0 && style.paddingLeft === style.paddingRight
        }),
      }
    })
  })
  assert.ok(alignment.length > 0)
  for (const { offsets, padded } of alignment) {
    assert.equal(offsets.length, 5)
    assert.ok(offsets.every(offset => Math.abs(offset) < 1), JSON.stringify(offsets))
    assert.ok(padded)
  }
  await work.getByRole('button', { name: /^等待构建/ }).click()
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
    .getByTitle('builder', {exact:true})
    .click()
  await page.getByRole('checkbox', { name: policyLabel, checked: false }).waitFor()
  assert.equal(await page.getByRole('button', { name: '新开会话', exact: true }).count(), 0)
  await page.getByRole('button', {name:'builder 成员菜单'}).click()
  const memberActions = page.getByRole('dialog', {name:'banzi / builder'})
  await memberActions.getByRole('button', {name:'重载角色'}).click()
  const memberConfirm = page.getByRole('dialog', {name:'重载角色 · banzi / builder'})
  await memberConfirm.getByText(/当前工作将立即中断/).waitFor()
  await memberConfirm.getByRole('button', {name:'取消', exact:true}).click()
  await memberActions.getByRole('button', {name:'关闭', exact:true}).click()
  assert.equal(member.cwd, join(task.task.task_dir, 'homes/builder'))
  assert.equal(member.branch, 'task/' + task.task.id)
  await writeFile(join(task.task.task_dir, 'shared/检查 #100%.md'), '# 当前报告')
  await writeFile(join(member.cwd, 'README.md'), '# Banzi Web\n\n通过真实 daemon 验证工作区。\n')
  await page.getByLabel('发消息给 builder').fill('请完成并上报')
  await page.getByRole('button', { name: '发送', exact: true }).click()
  await page.getByText('测试改动完成', { exact: true }).waitFor()
  await page.getByText(/可修改当前工作树，不会自动建卡/).waitFor()
  const focusedChat = page.locator('.workspace-chats.focused .workspace-chat:visible')
  assert.equal(await focusedChat.getByRole('log').getByText(/消息送达|delivery_state_changed/).count(), 0)
  assert.equal(await focusedChat.locator(':scope > details').count(), 0)
  await page.getByRole('tab',{name:'任务看板'}).click()
  await work.getByRole('button',{name:/^准备验证任务提交的工作树/}).click()
  assert.equal(await detail.getByText(/消息送达/).count(),0)
  // 只观察应用传给浏览器的值，不读写宿主机剪贴板。
  const copyPath = detail.getByRole('button', { name: '复制绝对路径', exact: true })
  const absoluteReport = join(task.task.task_dir, 'shared/检查 #100%.md')
  await page.evaluate(() => Object.defineProperty(navigator, 'clipboard', {
    configurable: true, value: { writeText: async () => { throw new Error('未授权') } },
  }))
  await copyPath.click()
  const manualCopy = detail.getByLabel('手动复制绝对路径')
  assert.equal(await manualCopy.inputValue(), absoluteReport)
  await page.evaluate(() => {
    navigator.clipboard.writeText = async value => { window.copiedReport = value }
  })
  await copyPath.click()
  await detail.getByText('路径已复制', {exact:true}).waitFor()
  assert.equal(await page.evaluate(() => window.copiedReport), absoluteReport)
  assert.equal(await manualCopy.count(), 0)
  assert.ok(await detail.isVisible())
  await page.evaluate(() => { delete navigator.clipboard; delete window.copiedReport })
  await detail.getByRole('button',{name:/检查 #100%/}).click()
  await page.locator('.files-page').getByRole('heading',{name:'当前报告'}).waitFor()
  assert.equal(await detail.isVisible(),false)
  await page.getByRole('button', { name: /全局权限审批/ }).click()
  const fileApprovals = page.getByRole('dialog', { name: /权限审批/ })
  await fileApprovals.getByText('暂无待审批权限').waitFor()
  await page.keyboard.press('Escape')
  await fileApprovals.waitFor({state:'hidden'})
  await page.goBack()
  await detail.waitFor()
  await page.waitForFunction(() => document.activeElement?.textContent?.includes('检查 #100%'))
  await detail.getByRole('button',{name:'打开工作台会话'}).click()
  const beforeChat = cli('tasks', 'status', 't_1')
  const ask = page.getByLabel('发消息给 builder')
  await ask.fill('上报后追问')
  await ask.press('Enter')
  await page.getByText('已在原工作树核对。', { exact: true }).waitFor()
  // 无分派的追问计入总任务。标题应由推送刷新，不能依赖重进页面。
  await page.locator('.desk-heading').getByText('第 1 次工作 · 折算 $2.05024').waitFor()
  const afterChat = cli('tasks', 'status', 't_1')
  assert.deepEqual(afterChat.task.usage, {
    uncached_input_tokens: 1_000_100, output_tokens: 200_028, cache_read_tokens: 500_000, reference_cost_usd: 2.05024,
  })
  assert.equal(afterChat.task.cost_usd, 0.01)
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
  await page.getByRole('option', { name: /任务工作区/ }).click()
  assert.equal(await rootAccess.count(), 0)
  const files = page.locator('.file-tree-panel')
  await files.getByRole('button', { name: /^homes/ }).click()
  await files.getByRole('button', { name: /^builder/ }).click()
  await page.getByRole('button', { name: /README\.md/ }).click()
  await page.getByRole('heading', { name: 'Banzi Web', exact: true }).waitFor()
  await shot(page, 'workspace-overview.png')
  await page.getByRole('button',{name:'最大化文件区'}).click()
  assert.equal(await page.getByLabel('执行会话').isVisible(),false)
  await page.keyboard.press('Escape')
  await page.getByRole('tab', { name: '改动' }).click()
  await writeFile(join(member.cwd, 'extra.txt'), '选择提交验证')
  const beforeCommit = cli('tasks','worktree-changes','t_1')
  assert.ok(beforeCommit.paths.includes('homes/builder/extra.txt'))
  assert.ok(beforeCommit.unborn)
  await page.getByRole('button',{name:'查看改动并提交',exact:true}).click()
  const committing = page.getByRole('dialog',{name:'查看改动并提交'})
  async function commitFile(name, message) {
    await committing.getByRole('checkbox', {name}).check()
    await committing.getByRole('button',{name:'预览所选文件'}).click()
    await committing.getByLabel('提交说明').fill(message)
    const confirm = committing.getByRole('button',{name:'确认提交'})
    const visible = () => confirm.evaluate(button => {
      const dialog = button.closest('[role="dialog"]')
      const bounds = dialog.getBoundingClientRect()
      const action = button.getBoundingClientRect()
      const input = dialog.querySelector('textarea').getBoundingClientRect()
      return dialog.scrollWidth <= dialog.clientWidth + 1 && input.top >= bounds.top &&
        input.bottom <= action.top && action.bottom <= bounds.bottom
    })
    assert.ok(await visible(), '提交说明和确认按钮应完整可见')
    await shot(page, 'manual-commit.png')
    if (message === 'Update browser fixture') {
      const desktop = page.viewportSize()
      await page.setViewportSize({ width: 390, height: 844 })
      assert.ok(await visible(), '移动端提交说明和操作可见且无横向溢出')
      await shot(page, 'manual-commit-mobile.png')
      await page.setViewportSize(desktop)
    }
    await confirm.click()
    await committing.getByText(/已提交 [0-9a-f]+/).waitFor()
    await committing.getByRole('button',{name:'完成'}).click()
  }
  await commitFile(/extra\.txt/, 'Add extra file')
  const sha = execFileSync('git',['rev-parse','HEAD'],{ cwd:member.cwd,encoding:'utf8' }).trim()
  assert.equal(execFileSync('git',['show','--format=','--name-only',sha],{cwd:member.cwd,encoding:'utf8'}).trim(),'homes/builder/extra.txt')
  assert.equal(cli('tasks','worktree-changes','t_1').history[0].commit, sha)
  await page.getByRole('button',{name:'查看改动并提交',exact:true}).click()
  await commitFile(/README\.md/, 'Update browser fixture')
  assert.equal(execFileSync('git', ['log', '-1', '--format=%s'], { cwd: member.cwd, encoding: 'utf8' }).trim(), 'Update browser fixture')
  await page.getByRole('button', { name: '双栏对比', exact: true }).click()
  await shot(page, 'changes.png')
  cli('tasks', 'finish', 't_1', '--summary', '保留成果，终态手动发布')
  await page.getByRole('button', { name: '重开任务' }).waitFor()
  assert.match(await readFile(join(member.cwd, 'README.md'), 'utf8'), /^# Banzi Web/)
  assert.equal(await page.getByRole('button', { name: '清理工作树' }).count(),0)
  await page.getByRole('button', { name: '发布成果' }).click()
  const publishing = page.getByRole('dialog', {name:'发布成果'})
  await publishing.getByLabel('任务内源路径').fill('shared/检查 #100%.md')
  const target = publishing.getByLabel(/公共区目标路径/)
  // 在 React 刷新 disabled 前同步触发两次，验证每次操作只会发一个 RPC。
  const triggerTwice = name => publishing.getByRole('button', { name, exact: true })
    .evaluate(button => { button.click(); button.click() })
  await target.fill('reports/')
  await triggerTwice('预览发布')
  await publishing.getByRole('alert').filter({hasText:'发布目标必须指定文件名'}).waitFor()
  assert.deepEqual(publicationRequests, ['tasks/publish_preview'])
  await target.fill('reports//./check.md')
  await triggerTwice('预览发布')
  await publishing.getByText('# 当前报告').waitFor()
  assert.equal(await target.inputValue(), 'reports/check.md')
  await triggerTwice('确认发布')
  await publishing.waitFor({state:'hidden'})
  assert.deepEqual(publicationRequests, ['tasks/publish_preview', 'tasks/publish_preview', 'tasks/publish'])
  assert.equal(await readFile(join(data, 'teams/banzi/main/public/reports/check.md'), 'utf8'), '# 当前报告')
  await page.getByText('已有发布记录', {exact:true}).waitFor()
  await page.getByText('公共区 · 1 项未提交改动', {exact:true}).waitFor()
  const completedTree = cli('tasks','status','t_1')
  assert.equal(completedTree.task.state, 'done')
  assert.equal(completedTree.task.cycle, 1)
  assert.match(await readFile(join(root, 'README.md'), 'utf8'), /^# Banzi 实例/)
  await writeFile(join(member.cwd,'untracked.md'), '重开应保留未跟踪文件')
  await page.getByRole('button', { name: '重开任务' }).click()
  const reopening = page.getByRole('dialog', { name: '重开任务' })
  await reopening.getByText('保留成果，终态手动发布').waitFor()
  await reopening.getByText(/已用.*上限.*剩余/).waitFor()
  await reopening.getByLabel(/重开原因/).fill('补充核对')
  await shot(page,'reopen.png')
  await reopening.getByRole('button',{name:'确认重开'}).click()
  await reopening.waitFor({state:'hidden'})
  await page.getByRole('tab', { name: '概览', exact: true }).click()
  await page.getByRole('button', { name: '补充需求' }).click()
  const requirements = page.getByRole('dialog',{name:'补充需求'})
  await requirements.getByLabel('需求内容').fill('请核对本地报告')
  await requirements.getByRole('button',{name:'保存补充需求'}).click()
  await requirements.waitFor({state:'hidden'})
  const reopened = cli('tasks','status','t_1')
  assert.equal(reopened.task.cycle, 2)
  assert.deepEqual(reopened.task.usage, afterChat.task.usage)
  await page.locator('.desk-heading').getByText('第 2 次工作 · 折算 $2.05024').waitFor()
  assert.equal(reopened.task.state, 'running')
  assert.equal(reopened.task.card_count, completedTree.task.card_count)
  assert.equal(reopened.sessions.length, completedTree.sessions.length)
  assert.equal(reopened.requirements[0].text, '请核对本地报告')
  assert.equal(await readFile(join(member.cwd,'untracked.md'),'utf8'),'重开应保留未跟踪文件')
  await page.getByRole('button',{name:'发起对话',exact:true}).click()
  const first = page.getByRole('dialog',{name:'发起对话'})
  await first.getByLabel('消息内容').fill('新工作首次对话')
  await first.getByRole('button',{name:'发送消息'}).click()
  await page.getByText('fake: 新工作首次对话').waitFor()
  const afterFirst = cli('tasks','status','t_1')
  assert.equal(afterFirst.sessions.filter(s => s.cycle === 2).length, 1)
  assert.equal(afterFirst.task.card_count, completedTree.task.card_count)
  await page.getByRole('tab',{name:'任务看板'}).click()
  await page.getByRole('heading',{name:'共 0 张'}).waitFor()
  await pick('选择工作序号', /第 1 次工作/)
  await page.getByRole('button',{name:/^准备验证任务提交/}).waitFor()
  await page.getByRole('button', {name:'任务操作'}).click()
  await page.getByRole('button', {name:'结束任务',exact:true}).click()
  const finishing = page.getByRole('dialog',{name:'结束任务'})
  await finishing.getByLabel('任务总结').fill('第二次核对完成')
  await finishing.getByRole('button',{name:'结束任务'}).click()
  await finishing.waitFor({state:'hidden'})
  assert.equal(cli('tasks','status','t_1').completion_history.length,2)
  await page.getByRole('tab', { name: '时间线' }).click()
  await page.locator('.task-trace').getByText('builder · 折算 $2.05', { exact: true }).waitFor()
  await page.locator('.task-trace').getByText(/工具请求 · 折算 \$2\.05024/).waitFor()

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
  await page.locator('.task-list-button').filter({ hasText: '任务看板与工作台联调' }).getByText(/折算 \$2\.05024/).waitFor()
  await page.locator('.page-header').getByRole('button', { name: '新建任务' }).click()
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
    await pick(`为「${summary}」选择成员`, /^builder/)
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
  await composer.fill('回到原对话后继续编辑')
  await page.getByRole('button', { name: '打开本组记忆工作台' }).click()
  await memoryHeader.getByRole('button', { name: '返回原对话' }).click()
  assert.equal(await composer.inputValue(), '回到原对话后继续编辑')
  await composer.clear()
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
  await page.getByRole('combobox', { name: '权限模式', exact: true }).click()
  await page.getByRole('option', { name: 'strict · 仅当前会话' }).waitFor()
  assert.equal(await page.getByRole('option', { name: /workspace-write/ }).count(), 0)
  await page.getByRole('option', { name: 'strict · 仅当前会话' }).click()
  await page.getByRole('combobox', { name: '权限模式', exact: true }).filter({hasText:'strict'}).waitFor()
  await selectSetting('模型', 'fake-plain')
  await strength.filter({ hasText: '不支持思考强度' }).waitFor()
  assert(await strength.isDisabled())
  await selectSetting('模型', 'fake-unknown')
  await strength.filter({ hasText: '暂未提供列表' }).waitFor()
  assert(await strength.isDisabled())
  await selectSetting('模型', 'fake-reasoning')
  await selectSetting('思考强度', 'high')
  const directSession = cli('sessions','list').find(s => s.title === '协议 v9 交互测试')
  assert.match(directSession.cwd, /\/direct-workspaces\/session-[^/]+$/)
  assert.deepEqual(await readdir(directSession.cwd), [])
  await writeFile(join(directSession.cwd,'README.md'), '# 直接对话专属文件')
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
  const usageButton = page.getByRole('button', { name: /查看 Token 与折算费用/ })
  await usageButton.filter({ hasText: '本轮折算 $0.00024' }).click()
  const usageDialog = page.getByRole('dialog', { name: 'Token 与折算费用' })
  await usageDialog.getByText('128 / 8,192 · 2%').waitFor()
  await usageDialog.getByRole('row', { name: '输入 100 未上报' }).waitFor()
  await usageDialog.getByRole('row', { name: '输出 28 未上报' }).waitFor()
  await usageDialog.getByRole('row', { name: '折算费用 $0.00024 未上报' }).waitFor()
  assert.equal(await usageDialog.getByText('$0.00024', { exact: true }).count(), 2)
  await usageDialog.getByText('本会话累计折算', { exact: true }).waitFor()
  await usageDialog.getByText('引擎上报费用', { exact: true }).click()
  await usageDialog.getByText(/本轮 \$0\.01 .* 会话小计 \$0\.01/).waitFor()
  await usageDialog.getByText('引擎上报费用', { exact: true }).click()
  await shot(page, 'usage.png', usageDialog)
  const usageViewport = page.viewportSize()
  await page.setViewportSize({ width: 320, height: 680 })
  assert(await usageDialog.evaluate(el => el.scrollWidth <= el.clientWidth))
  await shot(page, 'usage-phone.png')
  await usageDialog.getByRole('button', { name: '关闭' }).click()
  await page.setViewportSize(usageViewport)
  assert.equal(await activity.getByText('正在等待 Agent 响应').count(), 0)
  await page.getByText('读取示例文件', { exact: true }).click()
  await page.getByRole('button', { name: /README\.md/ }).click()
  await page.locator('.files-page').getByRole('heading', { name: '直接对话专属文件', exact: true }).waitFor()
  assert.ok(new URL(page.url()).hash.startsWith('#/files/banzi/'))
  assert.ok(!decodeURIComponent(page.url()).includes(temp))
  await page.reload()
  await page.locator('.files-page .file-entry[aria-current=true]').waitFor()
  await page.locator('.files-page').getByRole('heading', {name:'直接对话专属文件'}).waitFor()
  await page.goBack()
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
  await mirror.getByRole('heading', { name: '权限审批', exact: false }).first().waitFor()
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
  await mirror.locator('.toolbar-actions').getByRole('button', { name: /权限审批/ }).click()
  const mirrorInbox = mirror.getByRole('dialog', { name: /^权限审批/ })
  const resolvedPermission = mirrorInbox.getByText('web-e2e-second 已处理', { exact: false })
  assert.equal(await resolvedPermission.count(),0)
  await mirrorInbox.getByText('暂无待审批权限').waitFor()
  await mirrorInbox.getByRole('button', { name: '关闭', exact: true }).click()
  await mirror.getByText('web-e2e-second 已处理', { exact: false }).first().waitFor()
  await mirror.close()
  await page.reload()
  await page.getByText('等待取消。', { exact: true }).waitFor()
  assert.equal(await page.getByText('等待取消。', { exact: true }).count(), 1)

  await page.goto(origin)
  await page.locator('.page-header').getByRole('button', { name: '新建任务' }).click()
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
  await page.getByRole('button', { name: '任务记忆' }).click()
  await page.getByRole('button', { name: /查看本轮草稿/ }).click()
  const workbench = page.locator('.mem:visible')
  await workbench.getByText('没有匹配结果', { exact: false }).first().waitFor()
  await workbench.getByRole('button', { name: '清除条件', exact: true }).click()
  await workbench.getByText('本组无草稿').waitFor()
  const input = workbench.getByLabel('发给记忆管理员')
  await input.fill('返回后保留输入')
  await workbench.getByRole('button', { name: '返回原任务' }).click()
  await page.getByRole('heading', {name: completed.title}).waitFor()
  assert.equal(await page.getByRole('dialog', {name: '选择任务材料'}).count(), 0)
  await navigate('记忆工作台')
  await input.waitFor()
  assert.equal(await input.inputValue(), '返回后保留输入')
  await input.fill('请提交一份完整的全局记忆草稿。')
  await input.press('Enter')
  await workbench.getByRole('button', {name:'查看草稿差异'}).click()
  await workbench.getByText('浏览器验收记录', { exact: true }).waitFor()
  assert.equal(cli('memory', 'list','banzi').total, 1)
  assert.equal(cli('memory', 'search','banzi','自动生成的草稿').total, 0)
  await workbench.getByRole('button', { name:'返回项目组任务' }).click()
  await page.getByRole('main').getByRole('button', { name: '待审 1', exact: true }).waitFor()
  const project = page.getByRole('tabpanel', { name: '任务与成员' })
  await project.getByRole('button', { name: /自动分派流程.*已取消/ }).waitFor()
  await project.getByText('带队人', { exact: true }).waitFor()
  await shot(page, 'project-members.png', page.getByRole('main'))
  await shot(page, 'memory-team.png')
  await page.setViewportSize({width: 375, height: 812})
  assert.ok(await project.evaluate(panel => panel.scrollWidth <= panel.clientWidth))
  await shot(page, 'project-members-phone.png')
  await page.setViewportSize({width: 1440, height: 940})
  await page.getByRole('main').getByRole('button', { name: '待审 1', exact: true }).click()
  await workbench.getByRole('button', { name: '编辑草稿' }).click()
  await workbench.getByLabel('完整候选正文 · Markdown').fill('# 审核后的经验\n\n验证登录状态。')
  await workbench.getByLabel('标签', {exact:true}).fill('后端，登录')
  await workbench.getByRole('button', {name:'保存草稿'}).click()
  await workbench.getByRole('heading', {name:'审核后的经验'}).waitFor()
  await workbench.getByRole('button', {name:'审核并归档'}).click()
  const archive = page.getByRole('dialog')
  await archive.getByText('浏览器验收记录', { exact:true }).waitFor()
  await archive.getByRole('button', {name:'确认共享归档'}).click()
  await archive.getByText('归档结果', {exact:true}).waitFor()
  await archive.getByRole('button', {name:'完成', exact:true}).click()
  assert.equal(cli('memory', 'list','banzi').total, 0)
  assert.equal(cli('memory', 'search','banzi','#登录').total, 1)
  await workbench.getByRole('button', {name:/全部记忆/}).click()
  await workbench.getByLabel('检索记忆').fill('#登录')
  await workbench.locator('.mem-items:visible strong').filter({hasText:'审核后的经验'}).first().click()
  await workbench.locator('.mem-book').getByText('验证登录状态。',{exact:true}).waitFor()
  await shot(page, 'memory-detail.png')
  await page.setViewportSize({width:390,height:844})
  await workbench.getByRole('button',{name:'返回列表'}).click()
  assert.equal(await workbench.getByLabel('检索记忆').inputValue(), '#登录')
  await shot(page, 'memory-list-mobile.png')
  await page.setViewportSize({width:1440,height:940})
  await page.goto(origin + '/#/direct/' + directSession.id)
  await page.getByRole('button', {name:'选取消息作为记忆依据'}).click()
  await page.getByRole('dialog').getByRole('checkbox').first().check()
  await page.getByRole('dialog').getByRole('button', {name:'作为草稿依据'}).click()
  await workbench.getByLabel('条目键', {exact:true}).fill('messages')
  await workbench.getByLabel('完整候选正文 · Markdown').fill('选取原始消息后提炼的结论')
  await workbench.getByLabel('私有依据').fill('用户选取了原始消息')
  await workbench.getByRole('button',{name:'保存草稿'}).click()
  await workbench.getByText('选取的消息 · 1').waitFor()
  assert.equal(cli('memory', 'list', 'banzi').total, 1)
  assert.equal(cli('memory', 'search', 'banzi', '选取原始消息后提炼的结论').total, 0)

  // 已确认的实例与版本绑定。模拟另一窗口在确认期间重读项目，核对旧对话与文件的归属。
  await page.goto(origin + '/#/direct/' + directSession.id)
  await composer.fill('保留在旧会话的草稿')
  const inspectDirect = () => cli('roles', 'instances', 'banzi', 'developer').find(row => row.session === directSession.id)
  const initial = inspectDirect()
  assert.equal(initial.needs_reload, false)
  await page.getByRole('button', { name:'重载角色', exact:true }).click()
  const instance = page.getByRole('dialog', { name:'banzi / developer', exact:true })
  const confirmRole = page.getByRole('dialog', { name:'重载角色 · banzi / developer' })
  await instance.getByRole('button', { name:'重载角色', exact:true }).click()
  await confirmRole.getByText('按当前配置重新开始。').waitFor()
  const cancelRole = confirmRole.getByRole('button', { name:'取消', exact:true })
  assert.ok(await cancelRole.evaluate(el => document.activeElement === el))
  await cancelRole.click()
  assert.deepEqual(inspectDirect(), initial)
  await instance.getByRole('button', { name:'重载角色', exact:true }).click()
  await confirmRole.waitFor()
  const projectFile = join(config, 'teams', 'banzi.toml')
  const projectText = await readFile(projectFile, 'utf8')
  assert.match(projectText, /测试角色草稿/)
  await writeFile(projectFile, projectText.replace('测试角色草稿', '更新后的角色职责'))
  cli('reload')
  const stopRole = confirmRole.getByRole('button', { name:'确认停止并重载' })
  await stopRole.click()
  await instance.getByText(/请重新查看差异并确认/).waitFor()
  assert.equal(inspectDirect().needs_reload, true)
  await instance.getByText('查看差异', {exact:true}).click()
  await instance.getByRole('button', { name:'重载角色', exact:true }).click()
  await confirmRole.getByText('待重载', {exact:true}).waitFor()
  await shot(page, 'role-confirm.png')
  await stopRole.click()
  await until(() => !inspectDirect(), '停止旧实例')
  const replacement = cli('roles', 'instances', 'banzi', 'developer').find(row => row.scenario === 'direct')
  assert.equal(replacement.needs_reload, false)
  assert.notEqual(replacement.session, directSession.id)
  await page.waitForURL(origin + '/#/direct/' + replacement.session)
  await composer.waitFor()
  assert.equal(await composer.inputValue(), '')
  assert.equal(await page.getByText('等待取消。', { exact: true }).count(), 0)
  const latest = cli('sessions', 'list').find(row => row.id === replacement.session)
  assert.equal(latest.cwd, directSession.cwd)
  assert.equal(await readFile(join(latest.cwd, 'README.md'), 'utf8'), '# 直接对话专属文件')

  // 首屏全部排队时没有「展开」按钮。模拟两页数据，确认点击一次就能看到历史任务。
  const pager = await browser.newPage()
  pager.setDefaultTimeout(8000)
  pager.on('pageerror', error => errors.push(error))
  const sample = cli('tasks', 'status', completed.id).task
  const queue = Array.from({ length: 30 }, (_, i) => ({
    ...sample, team: 'banzi', id: 'queued-' + i, title: '排队任务 ' + i,
    state: 'new', wait_reason: 'queued', ended_at: null,
  }))
  const older = { ...sample, team: 'banzi', id: 'older', title: '上一页的历史任务' }
  await pager.routeWebSocket('**/ws', route => {
    const server = route.connectToServer()
    route.onMessage(data => {
      const { id, method, params } = JSON.parse(String(data))
      if (method === 'board/get') {
        route.send(JSON.stringify({ jsonrpc: '2.0', id, result: {
          running: [], queued: queue, recent: [], teams: ['banzi'], agents_running: 0, direct_sessions: 0, cursor: 0,
        }}))
      } else if (method === 'tasks/list' && params?.team === 'banzi') {
        const result = params.before === queue.at(-1).id ? [older] : queue
        route.send(JSON.stringify({ jsonrpc: '2.0', id, result }))
      } else server.send(data)
    })
  })
  await pager.goto(origin + '/#' + new URLSearchParams({ link: secondDevice.link }))
  await projectPanel(pager).click()
  const taskList = pager.getByRole('region', { name: '任务', exact: true })
  await taskList.getByRole('button', { name: '加载更早的任务' }).click()
  const historical = taskList.getByText(older.title, { exact: true })
  await historical.waitFor()
  await taskList.getByRole('button', { name: '收起历史任务' }).click()
  await historical.waitFor({ state: 'hidden' })
  assert.equal(await taskList.locator('.task-list-item').count(), 30)
  await taskList.getByRole('button', { name: '展开其余 1 个任务' }).click()
  await historical.waitFor()
  await pager.close()

  // 在浏览器侧模拟同一成员的新旧会话，不改变 daemon 的真实投递状态。
  const reviews = await browser.newPage()
  reviews.setDefaultTimeout(8000)
  reviews.on('pageerror', error => errors.push(error))
  let dormantId
  await reviews.routeWebSocket('**/ws', route => {
    const server = route.connectToServer()
    server.onMessage(data => {
      const frame = JSON.parse(String(data))
      const tree = frame.result
      if (tree?.task?.id === 't_1' && tree.sessions?.length >= 2) {
        const [old, latest] = [...tree.sessions].sort((a, b) => Number(a.id.slice(2)) - Number(b.id.slice(2)))
        dormantId = old.id
        tree.sessions = [{ ...old, cycle: tree.task.cycle, member: 'builder', status: 'dormant' }, { ...latest, cycle: tree.task.cycle, member: 'builder', status: 'active' }]
        tree.deliveries = [
          { delivery_id: 'old-check', session_id: old.id, state: 'uncertain', retry_allowed: false },
          { delivery_id: 'old-retry', session_id: old.id, state: 'fenced', retry_allowed: true },
        ]
      }
      route.send(JSON.stringify(frame))
    })
  })
  await reviews.goto(origin + '/#' + new URLSearchParams({ link: secondDevice.link }))
  await projectPanel(reviews).waitFor()
  await reviews.goto(origin + '/#/task/t_1/agents')
  const pendingDeliveries = reviews.locator('.workspace-chats > details')
  await pendingDeliveries.getByText(/待处理投递/).waitFor()
  await reviews.getByRole('navigation', { name: 'Agent 列表' }).getByTitle('builder', {exact:true}).click()
  await reviews.getByLabel('builder 会话历史').filter({ hasText: '当前会话' }).waitFor()
  await pendingDeliveries.locator('summary').click()
  await pendingDeliveries.getByRole('button', { name: '人工核查' }).waitFor()
  await pendingDeliveries.getByRole('button', { name: '重新投递' }).waitFor()
  await reviews.getByRole('button', { name: /投递可重发/ }).click()
  await reviews.waitForURL('**/agents/' + dormantId)
  await reviews.waitForFunction(() => document.activeElement?.closest('#review-old-retry'))
  assert.equal(await reviews.locator('.mailbox-entry').count(), 2)
  await reviews.close()

  await checkRoleEditing(origin, secondDevice.link, errors)

  // 从直接对话修改任务分派策略。切换后不丢输入，也不替换直接会话。
  const policy = member => cli('teams', 'list').find(t => t.name === 'banzi').members.find(m => m.id === member).session_policy
  const policySwitch = checked => page.getByRole('checkbox', { name: policyLabel, checked, disabled: false })
  assert.equal(policy('developer'), 'per_assignment')
  await page.goto(origin + '/#/direct/' + replacement.session)
  await composer.fill('保留我的输入')
  await policySwitch(true).click()
  await policySwitch(false).waitFor()
  assert.equal(policy('developer'), 'persistent')
  assert.equal(await composer.inputValue(), '保留我的输入')
  assert.ok(page.url().endsWith('/direct/' + replacement.session))

  // 在尚未启动的成员卡片开启独立会话，核对同一任务内两张卡的历史。
  const downloadProject = (await readFile(projectFile, 'utf8'))
    .replace(/id\s*=\s*"builder"/, '$&\nenv = { FORMAT = "pdf" }\nhooks = ["verify"]')
  await writeFile(projectFile, downloadProject + `
[[hooks]]
name = "verify"
program = "verify-downloads"
workdir = "shared"
trigger = "before_assignment_done"
output_format = "json"
`)
  assert.deepEqual(cli('reload').broken_teams, [])
  await writeFile(join(config, 'builder.json'), JSON.stringify({ version: 2, turns: [
    { steps: [{ type: 'tool', name: 'report_task', arguments: { status: 'done', summary: '下载完成' } }] },
  ] }))
  const downloads = cli('tasks', 'create', '--team', 'banzi', '--driver', 'me', '按链接下载文件')
  const downloadsStatus = () => cli('tasks', 'status', downloads.id)
  await until(() => downloadsStatus().task.state === 'running', '创建下载任务')
  await page.goto(origin + '/#/task/' + downloads.id + '/agents')
  await page.getByRole('navigation', { name: 'Agent 列表' }).getByTitle('builder', { exact: true }).click()
  await page.waitForURL('**/agents/builder')
  await page.setViewportSize({ width: 320, height: 680 })
  await policySwitch(false).waitFor()
  assert.ok(await focusedChat.evaluate(el => el.scrollWidth <= el.clientWidth), '窄屏下成员卡片溢出')
  const original = await readFile(projectFile, 'utf8')
  const conflict = original.replace(/id\s*=\s*"builder"/, '$&\nsession_policy = "per_assignment"')
  assert.notEqual(conflict, original)
  await writeFile(projectFile, conflict)
  await policySwitch(false).click()
  await page.getByText(/成员或会话策略已变化/).waitFor()
  assert.equal(await readFile(projectFile, 'utf8'), conflict)
  assert.equal(policy('builder'), 'persistent')
  await writeFile(projectFile, original)
  await policySwitch(false).click()
  await policySwitch(true).waitFor()
  assert.equal(policy('builder'), 'per_assignment')
  assert.equal(policy('developer'), 'persistent')
  for (const brief of ['下载链接甲', '下载链接乙']) {
    cli('tasks', 'assign', downloads.id, 'builder', '--brief', brief)
    await until(() => {
      const tree = downloadsStatus()
      const done = tree.assignments.find(a => a.brief === brief && a.state === 'done')
      return done && tree.sessions.some(s => s.id === done.session && s.status === 'closed')
    }, '分派完成并封存会话 ' + brief)
  }
  const cards = downloadsStatus().assignments.filter(a => a.member === 'builder')
  assert.equal(new Set(cards.map(a => a.session)).size, 2)
  for (const card of cards) {
    assert.equal(card.tool_requests.length, 1)
    const [check] = card.tool_requests
    assert.equal(check.trigger, 'before_assignment_done')
    assert.equal(check.result.message, '已核对交付')
    assert.match(check.program_sha256, /^[0-9a-f]{64}$/)
    assert.deepEqual(card.report.artifacts, ['shared/' + card.id + '.txt'])
  }
  await focusedChat.getByRole('button', { name: '查看历史会话' }).click()
  await focusedChat.getByText(/历史只读/).waitFor()
  assert.equal(await focusedChat.getByRole('checkbox', { name: policyLabel }).count(), 0)
  await page.getByLabel('builder 会话历史').click()
  await page.getByRole('option', { name: /历史/ }).nth(1).waitFor()
  assert.equal(await page.getByRole('option', { name: /历史/ }).count(), 2)
  await page.keyboard.press('Escape')
  await focusedChat.getByRole('button', { name: '返回当前工作' }).click()
  await focusedChat.getByRole('button', { name: '发起对话' }).waitFor()
  await policySwitch(true).waitFor()
  await page.setViewportSize({ width: 1280, height: 860 })
  await page.getByRole('tab', { name: '任务看板' }).click()
  await page.getByRole('button', { name: /^下载链接乙/ }).click()
  const downloadDetail = page.getByRole('dialog', { name: '任务卡详情' })
  await downloadDetail.getByText('接受完成报告前').waitFor()
  await downloadDetail.getByText('已核对交付').waitFor()
  await downloadDetail.getByText('执行详情', { exact: true }).click()
  await downloadDetail.getByText(/SHA-256/).waitFor()
  await shot(page, 'hook-output.png')
  await downloadDetail.getByRole('button', { name: '关闭' }).click()
  cli('tasks', 'finish', downloads.id, '--summary', '下载完成')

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
