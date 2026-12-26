// 在独立配置目录内驱动真实浏览器，全程只启动 banzi config。
import assert from 'node:assert/strict'
import { spawn, execFileSync } from 'node:child_process'
import { once } from 'node:events'
import { mkdir, mkdtemp, readFile, rm, writeFile, access } from 'node:fs/promises'
import { resolve, join } from 'node:path'
import { createInterface } from 'node:readline'
import { chromium } from 'playwright'

const repo = resolve(import.meta.dirname, '../..')
const binary = resolve(process.env.BANZI_WEB_TEST_BIN || join(repo, 'target/debug/banzi'))
const temp = join(repo, 'tmp')
await mkdir(temp, { recursive: true })
const folder = await mkdtemp(join(temp, 'editor-e2e-'))
const config = join(folder, 'config'),
  data = join(folder, 'data')
const flags = ['--config-dir', config, '--data-dir', data]
const child = spawn(binary, [...flags, 'config', '--no-open'], { stdio: ['ignore', 'pipe', 'inherit'] })
let browser
try {
  const lines = createInterface({ input: child.stdout })
  const [url] = await once(lines, 'line')
  const address = new URL(url)
  const api = (op, params = {}, extra = {}) =>
    fetch(address.origin + '/api', {
      method: 'POST',
      headers: {
        Authorization: 'Bearer ' + address.hash.slice(1),
        'Content-Type': 'application/json',
        ...extra,
      },
      body: JSON.stringify({ op, ...params }),
    })
  assert.equal((await api('index', {}, { Authorization: '' })).status, 403)
  assert.equal((await api('index', {}, { Origin: 'https://unrelated.example' })).status, 403)
  assert.equal((await api('read', { file: '../config.toml' })).status, 400)
  const listed = await (
    await api('models', {
      engine: { adapter: 'external', command: binary, args: ['fake-agent'] },
    })
  ).json()
  assert.equal(listed.supported, true)
  assert.deepEqual(
    listed.models.map((m) => m.id).sort(),
    ['fake-large', 'fake-plain', 'fake-small', 'fake-unknown'],
  )
  assert.deepEqual(listed.models.find(m => m.id === 'fake-plain').thinking_levels, [])
  assert.equal(listed.models.find(m => m.id === 'fake-unknown').thinking_levels, undefined)

  browser = await chromium.launch({ executablePath: process.env.BANZI_WEB_CHROMIUM || undefined })
  const page = await browser.newPage()
  page.setDefaultTimeout(7000)
  const errors = []
  page.on('pageerror', (e) => errors.push(e.message))
  await page.goto(url)
  await page.locator('.sidebar-foot').getByText(execFileSync(binary, ['--version'], { encoding: 'utf8' }).trim(), { exact: true }).waitFor()

  // 0. 桌面布局断言：侧栏居左、主舞台居右且占据剩余宽度
  const layout = await page.evaluate(() => {
    const sidebar = document.querySelector('#file-nav')?.getBoundingClientRect()
    const stage = document.querySelector('.config-shell .stage')?.getBoundingClientRect()
    return { sidebar, stage }
  })
  assert.ok(layout.sidebar && layout.stage)
  assert.ok(layout.sidebar.left <= 1 && layout.sidebar.width >= 200 && layout.sidebar.width <= 260)
  assert.ok(layout.stage.left >= layout.sidebar.right - 1 && layout.stage.top <= 1 && layout.stage.width >= 800)

  const pickOption = async (comboboxName, optionText) => {
    await page.getByRole('combobox', { name: comboboxName, exact: true }).click()
    await page.getByRole('option', { name: optionText }).click()
  }
  const save = async () => {
    await page.getByRole('button', { name: '保存', exact: true }).click()
    await page.waitForFunction(() => document.querySelector('#status')?.textContent === '已保存')
    // 磁盘保存后还会异步载入目录索引。键盘导航要等按钮解除禁用。
    await page.getByRole('button', { name: '重读', disabled: false }).waitFor()
  }

  // 1. 全局配置表单：新增引擎 test(fake) + ext(fake-agent 外置适配器)、Agent lead/worker、默认带队人 lead
  await page.getByRole('button', { name: '登记引擎', exact: true }).click()
  await page.getByPlaceholder('新引擎名称（如 pi、codex、demo）').fill('test')
  await page.getByRole('button', { name: '添加引擎' }).click()
  await pickOption('适配器', /内置演示/)

  await page.getByPlaceholder('新引擎名称（如 pi、codex、demo）').fill('ext')
  await page.getByRole('button', { name: '添加引擎' }).click()
  await page.getByRole('combobox', { name: '适配器', exact: true }).last().click()
  await page.getByRole('option', { name: /自定义外置适配器/ }).click()
  await page.getByLabel('可执行命令', { exact: true }).last().fill(binary)
  const extArgs = page.getByLabel('启动参数', { exact: true }).last()
  await extArgs.fill('fake-agent')
  await extArgs.press('Enter')

  await page.getByRole('tab', { name: /^Agent/ }).click()
  await page.getByPlaceholder('新 Agent 定义名称（如 lead、coder、reviewer）').fill('lead')
  await page.getByRole('button', { name: '添加 Agent' }).click()
  await page.getByPlaceholder('新 Agent 定义名称（如 lead、coder、reviewer）').fill('worker')
  await page.getByRole('button', { name: '添加 Agent' }).click()
  // 切换 worker 引擎为 ext，确认自动从适配器拉取模型并可下拉选择 fake-large
  await page.getByRole('combobox', { name: '引擎', exact: true }).last().click()
  await page.getByRole('option', { name: /ext/ }).click()
  await page.getByRole('combobox', { name: '选择模型', exact: true }).waitFor()
  const thinking = page.getByLabel('思考强度', { exact: true }).last()
  await pickOption('选择模型', /fake-plain/)
  assert(await thinking.isDisabled())
  await pickOption('选择模型', /fake-unknown/)
  assert(await thinking.isEnabled())
  await page.getByText(/适配器未提供档位列表/).last().waitFor()
  await pickOption('选择模型', /fake-large/)
  await thinking.click()
  await page.getByRole('option',{name:'high',exact:true}).click()
  assert.equal(await thinking.innerText(),'high')
  assert.equal(await page.getByLabel('模型', { exact: true }).last().inputValue(), 'fake-large')
  await pickOption('默认带队人 Agent', 'lead')
  // 再次点开带队人下拉框，确认所有已定义 Agent（lead、worker）均完整显示而非被当前值过滤
  await page.getByRole('combobox', { name: '默认带队人 Agent', exact: true }).click()
  await page.getByRole('option', { name: 'lead', exact: true }).waitFor()
  await page.getByRole('option', { name: 'worker', exact: true }).waitFor()
  await page.getByRole('option', { name: 'lead', exact: true }).click()
  await page.getByRole('tab', { name: /^技能/ }).click()
  await page.getByPlaceholder('技能源名称（如 common）').fill('common')
  await page.getByRole('button', { name: '添加技能源' }).click()
  await page.getByLabel('仓库地址', { exact: true }).fill(repo)
  await page.getByLabel('单文件最大字节数').fill('4096')
  const sections = page.getByRole('tablist', { name: '全局配置分组' })
  assert.equal(await sections.getByRole('tab').count(), 7)
  for (const label of [/^MCP/, /^记忆/, /^技能/]) {
    const button = sections.getByRole('tab', { name: label })
    await button.click()
    assert.equal(await button.getAttribute('aria-selected'), 'true')
  }
  const pendingSource = page.getByPlaceholder('技能源名称（如 common）')
  await pendingSource.fill('pending')
  const skillsUrl = page.url()
  await page.goBack()
  await page.getByText('还有未添加的内容，请先点击添加或清空输入框。').waitFor()
  await page.waitForURL(skillsUrl)
  assert.equal(await pendingSource.inputValue(), 'pending')
  await pendingSource.clear()
  await page.goBack()
  await sections.locator('[aria-selected=true]').filter({hasText:'记忆'}).waitFor()
  await page.goForward()
  await sections.locator('[aria-selected=true]').filter({hasText:'技能'}).waitFor()
  assert.equal(await page.getByLabel('单文件最大字节数').inputValue(), '4096')
  await save()

  // 切换记忆来源时，表单及最终 TOML 都不能留下另一种来源的字段。
  await sections.getByRole('tab', { name: /^记忆/ }).click()
  const wiki = join(folder, 'wiki')
  await mkdir(wiki)
  await page.getByPlaceholder(/^新记忆块名称/).fill('wiki')
  await page.getByRole('button', { name: '添加记忆块', exact: true }).click()
  await page.getByPlaceholder('例如 已确认的发布约定').fill('只读的接口约定')
  const directory = page.getByLabel('目录路径', { exact: true })
  await directory.fill(wiki)
  await pickOption('存储来源', /独立 Git 分支/)
  assert.equal(await directory.count(), 0)
  await page.getByLabel('仓库地址', { exact: true }).fill('https://example.invalid/notes.git')
  await page.getByLabel('分支', { exact: true }).fill('v1')
  await pickOption('记忆访问', /允许提议/)
  await pickOption('存储来源', /只读目录/)
  assert.equal(await directory.inputValue(), '')
  await directory.fill(wiki)
  await save()
  const savedWiki = await readFile(join(config, 'config.toml'), 'utf8')
  assert.match(savedWiki, /只读的接口约定/)
  assert.ok(savedWiki.includes(wiki))
  assert.doesNotMatch(savedWiki, /example\.invalid\/notes\.git|propose|branch\s*=\s*"v1"/)

  // 2. 新建项目组 first，在表单中直接填写别名
  const newDoc = async (kindLabel, id, sourcePattern) => {
    await page.getByRole('button', { name: '新建', exact: true }).click()
    await pickOption('类型', new RegExp(`^${kindLabel}$`))
    if (sourcePattern) await pickOption('复制配置自', sourcePattern)
    await page.getByLabel('标识', { exact: true }).fill(id)
    await page.getByRole('button', { name: '创建草稿', exact: true }).click()
    await page.getByRole('dialog').waitFor({ state: 'detached' })
  }

  await newDoc('项目组', 'first')
  await page.getByRole('button', { name: '+ common', exact: true }).click()
  const skill = page.getByLabel('启用技能', { exact: true })
  await skill.fill('common/guide')
  await skill.press('Enter')
  await page.getByRole('button', { name: '+ common/guide', exact: true }).click()
  await page.getByRole('button', { name: '上移 tasks:first' }).click()
  await page.getByRole('button', { name: '检查配置' }).click()
  await page.getByText('本次检查不包含未保存的草稿。').waitFor()
  const aliasInput = page.getByLabel('展示别名', { exact: true })
  await aliasInput.fill('alpha')
  await page.getByRole('tab', { name: /外部目录/ }).click()
  await page.getByText('还有未添加的内容，请先点击添加或清空输入框。').waitFor()
  assert.equal(await aliasInput.inputValue(), 'alpha')
  await aliasInput.press('Enter')
  await page.getByRole('button', { name: /填写仓库地址/ }).click()
  await page.getByLabel('仓库地址', { exact: true }).fill(repo)
  await page.keyboard.press('Control+s')
  await page.getByText('已保存', { exact: true }).waitFor()
  await page.locator('#validation').filter({ hasText: 'banzi reload' }).waitFor()

  // 成员页列出全部登记目录，旧引用转换后可保存各目录权限。
  const teamFile = join(config, 'teams/first.toml')
  const first = await readFile(teamFile, 'utf8')
  assert.match(first, /skill_sources = \["common"\]/)
  assert.match(first, /preload = \["common\/guide"\]/)
  assert.match(first, /"tasks:first".*"team:first"/)
  await mkdir(join(folder, "notes"))
  await mkdir(join(folder, "spec"))
  await writeFile(teamFile, first + `
[roots.spec]
path = ${JSON.stringify(join(folder, "spec"))}
max_access = "read"

[roots.notes]
path = ${JSON.stringify(join(folder, "notes"))}
max_access = "write"

[[members]]
id = "reviewer"
agent = "worker"
description = "审查"
mode = "read"
workdir = "spec"
`)
  await page.getByRole('button', { name: '重读' }).click()
  await page.getByRole('tab', { name: /^成员/ }).click()
  const spec = page.getByRole('checkbox', { name: /^spec/ })
  const notes = page.getByRole('checkbox', { name: /^notes/ })
  const specAccess = page.getByRole('combobox', { name: 'spec 权限' })
  const notesAccess = page.getByRole('combobox', { name: 'notes 权限' })
  await page.getByRole('button', { name: '全部展开' }).click()
  await spec.waitFor()
  assert.equal(await spec.isChecked(), true)
  assert.equal(await specAccess.innerText(), '只读')
  await specAccess.click()
  assert.equal(await page.getByRole('option', { name: '读写' }).isDisabled(), true)
  await page.keyboard.press('Escape')
  assert.equal(await notes.isChecked(), false)
  assert.equal(await notesAccess.isDisabled(), true)
  const checkboxBox = await notes.boundingBox()
  const permissionsBox = await notesAccess.boundingBox()
  assert.ok(checkboxBox && permissionsBox && permissionsBox.y > checkboxBox.y + checkboxBox.height)
  assert.equal(await page.getByText('写入模式', { exact: false }).count(), 0)
  await notes.check()
  assert.equal(await notesAccess.innerText(), '只读')
  await pickOption('notes 权限', '读写')
  const allowDelegate = page.getByRole('checkbox', { name: /允许投递任务/ })
  assert.ok(await allowDelegate.isChecked())
  await allowDelegate.uncheck()
  await spec.uncheck()
  await save()
  const updated = await readFile(teamFile, 'utf8')
  assert.match(updated, /allow_delegate = false/)
  assert.match(updated, /\[members\.add_dirs\]\n"?notes"? = "write"/)
  assert.doesNotMatch(updated, /^(mode|workdir) =/m)
  await page.getByRole('button', { name: '重读' }).click()
  await page.getByRole('button', { name: '全部展开' }).click()
  await notes.waitFor()
  assert.equal(await notesAccess.innerText(), '读写')
  assert.equal(await spec.isChecked(), false)

  // 3. 新建独立任务模板 deploy，在表单中设置 driver 与 prompt
  await newDoc('任务模板', 'deploy')
  await pickOption('默认驱动方', /collab/)
  await page.getByLabel('任务提示词', { exact: true }).fill('检查发布结果')
  await save()

  // 4. 从项目组 first 创建项目组模板 standard，再基于 standard 创建项目组 second
  await newDoc('项目组模板', 'standard', /项目组 · first/)
  await save()
  await newDoc('项目组', 'second', /项目组模板 · standard/)
  await save()

  const copied = await readFile(join(config, 'teams/second.toml'), 'utf8')
  assert.match(copied, /检查发布结果/)
  assert.match(copied, /alpha/)
  assert.match(copied, /"tasks:second".*"team:second"/)
  assert.doesNotMatch(copied, /(?:tasks|team):(?:first|standard)/)
  assert.match(await readFile(teamFile, 'utf8'), /"tasks:first".*"team:first"/)
  const check = await (await api('check')).json()
  assert.equal(check.ok, true, JSON.stringify(check))
  const report = JSON.parse(execFileSync(binary, [...flags, '--json', 'config', 'check']))
  assert.equal(report.teams.length, 2)
  assert.equal(report.teams.find((t) => t.name === 'second').templates, 1)

  // 管理员独立于执行成员，选用同一个 Agent 不会改变成员的授权。
  await pickOption('管理员 Agent', 'lead')
  await page.getByLabel('管理员记忆范围', { exact:true }).waitFor()
  await save()
  const updatedTeam = await readFile(join(config, 'teams/second.toml'), 'utf8')
  assert.match(updatedTeam, /\[memory_curator\]\s*agent = "lead"/)
  assert.match(updatedTeam, /add_dirs/)
  assert.doesNotMatch(updatedTeam, /role = "memory_curator"/)
  await pickOption('管理员 Agent', '不启用')
  await save()
  assert.doesNotMatch(await readFile(join(config, 'teams/second.toml'), 'utf8'), /memory_curator/)
  await page.getByRole('button', { name: /项目组成员/ }).click()
  await page.getByRole('button', { name: '全部展开' }).click()
  await page.getByRole('button', { name: '添加成员' }).click()
  await page.waitForFunction(() => document.activeElement === document.querySelector('#member-1 input'))
  await page.getByLabel('成员 ID', { exact: true }).last().fill('superagent')
  await page.getByText(/成员 ID 为系统保留名/).waitFor()
  await page.getByRole('button', { name: 'TOML 源码' }).click()
  assert.match(await page.locator('#raw').inputValue(), /add_dirs/)
  page.once('dialog', (d) => d.accept())
  await page.getByRole('button', { name: '重读' }).click()
  await page.getByRole('button', { name: '全部展开' }).click()
  await notes.waitFor()
  assert.equal(await notesAccess.innerText(), '读写')
  // 5. 外部修改冲突保护、破损 TOML 自动切源码修复与注释保留
  const file = join(config, 'config.toml'),
    original = await readFile(file, 'utf8')
  await page.locator('nav button', { hasText: 'config.toml' }).click()
  await page.getByRole('tab', { name: '限额与策略' }).click()
  const policy = page.locator('.policy-list')
  assert.equal(await policy.count(), 2)
  const allow = page.getByRole('group', { name: '自动放行类别' })
  const ask = page.getByRole('group', { name: '需审批类别' })
  assert.equal(await allow.getByRole('checkbox').count(), 8)
  assert.equal(await ask.getByRole('checkbox').count(), 8)
  const readCheck = allow.getByRole('checkbox', { name: /读取文件/ })
  assert.ok(await readCheck.isChecked())
  assert.ok(await ask.getByRole('checkbox', { name: /推送 Git/ }).isChecked())
  await ask.getByRole('checkbox', { name: /读取文件/ }).check()
  const conflict = page.getByRole('status').filter({ hasText: '自动放行优先' })
  await conflict.waitFor()
  await readCheck.uncheck()
  await conflict.waitFor({state:'hidden'})
  await save()
  await page.getByRole('button', { name: '重读' }).click()
  await page.locator('#status').filter({ hasText: '已保存' }).waitFor()
  assert.ok(!await readCheck.isChecked())
  assert.ok(await ask.getByRole('checkbox', { name: /读取文件/ }).isChecked())
  await page.locator('.config-card').filter({hasText:'工作树授权策略'}).getByRole('button',{name:'恢复默认'}).click()
  assert.ok(await readCheck.isChecked())
  await save()
  await sections.getByRole('tab', { name: '限额与策略' }).press('Home')
  await sections.getByRole('tab', { name: '基础与服务', selected: true }).waitFor()
  await sections.getByRole('tab', { name: /^Agent/ }).click()
  const definitions = page.locator('.config-item-summary')
  assert.equal(await definitions.count(), 2)
  assert.deepEqual(await definitions.evaluateAll(items => items.map(e => e.ariaExpanded)), ['false', 'false'])
  await definitions.first().click()
  assert.equal(await definitions.first().getAttribute('aria-expanded'), 'true')
  await page.getByRole('button', {name:'全部收起'}).click()
  await sections.getByRole('tab', { name: '限额与策略' }).click()
  for (const width of [1920, 1024, 375, 320, 1280]) {
    await page.setViewportSize({width, height: 800})
    assert.ok(await sections.evaluate(el => el.scrollWidth <= el.clientWidth))
    assert.ok(await policy.evaluateAll(groups => groups.every(group => {
      const labels = [...group.querySelectorAll('label')].map(label => label.getBoundingClientRect())
      return group.scrollWidth <= group.clientWidth && labels.every((rect, i) => !i || rect.top >= labels[i - 1].bottom)
    })), `策略列表溢出或并排 ${width}`)
  }
  await page.getByLabel('空闲回收超时（分钟）', { exact: true }).fill('12')
  await writeFile(file, '# 外部修改\n' + original)
  await page.getByRole('button', { name: '保存', exact: true }).click()
  await page.getByRole('alert').filter({ hasText: '已被修改' }).waitFor()
  assert.equal(await readFile(file, 'utf8'), '# 外部修改\n' + original)

  await writeFile(file, '[broken')
  page.once('dialog', (d) => d.accept())
  await page.getByRole('button', { name: '重读' }).click()
  await page.locator('#raw').waitFor()
  await page.fill('#raw', '# 保留注释\n' + original)
  await save()

  await page.getByRole('button', { name: '表单编辑' }).click()
  await page.getByRole('tab', { name: '基础与服务' }).click()
  await page.getByLabel('原始记录保留天数', { exact: true }).fill('17')
  await save()
  assert.match(await readFile(file, 'utf8'), /^# 保留注释/)

  // 确认重读时，同一文件中只存在于控件里的非法输入也要清掉。
  const days = page.getByLabel('原始记录保留天数', { exact: true })
  await days.fill('0')
  await page.locator('#status').filter({ hasText: '输入未完成' }).waitFor()
  page.once('dialog', dialog => dialog.accept())
  await page.getByRole('button', { name: '重读' }).click()
  await page.locator('#status').filter({ hasText: '已保存' }).waitFor()
  assert.equal(await days.inputValue(), '17')

  // 真实磁盘校验。短名称 a 也出现在 agent 一词中，只应展开实际报错的 reviewer。
  const validGlobal = await readFile(file, 'utf8')
  const checkDisk = page.getByRole('button', { name: '检查配置', exact: true })
  const locate = page.getByRole('button', { name: '定位错误', exact: true })
  await sections.getByRole('tab', { name: /^引擎/ }).click()
  await writeFile(file, '[gateway]\npublic_url = "invalid"\n')
  await checkDisk.click()
  await sections.getByRole('tab', { name: /基础与服务.*1 错误/ }).waitFor()
  await locate.click()
  await sections.getByRole('tab', { name: /基础与服务/, selected: true }).waitFor()
  await page.waitForFunction(() => document.activeElement?.labels?.[0]?.textContent === '对外地址')

  await writeFile(file, validGlobal + '\n[agents.a]\nengine = "test"\n[agents.reviewer]\nengine = "missing"\n')
  await page.getByRole('button', { name: '重读' }).click()
  await sections.locator('#global-tab-agents .tab-count').filter({ hasText: '4' }).waitFor()
  await checkDisk.click()
  await sections.getByRole('tab', { name: /^Agent.*1 错误/ }).waitFor()
  await locate.click()
  await sections.getByRole('tab', { name: /^Agent/, selected: true }).waitFor()
  await page.locator('.config-item-summary[aria-expanded=true] strong').filter({ hasText: 'reviewer' }).waitFor()
  assert.deepEqual(await page.locator('.config-item-summary[aria-expanded=true] strong').allTextContents(), ['reviewer'])
  await writeFile(file, validGlobal)
  await page.getByRole('button', { name: '重读' }).click()
  await sections.locator('#global-tab-agents .tab-count').filter({ hasText: '2' }).waitFor()
  await sections.getByRole('tab', { name: '基础与服务' }).click()

  // 6. 主题切换与持久化（复用主界面 Radix Picker 与 banzi.theme）
  const expectTheme = (mode) =>
    page.waitForFunction((value) => document.documentElement.dataset.theme === value, mode)
  await page.emulateMedia({ colorScheme: 'dark' })
  await expectTheme('dark')
  await pickOption('主题', 'One Light')
  await page.reload()
  await expectTheme('light')
  await pickOption('主题', '跟随系统')
  await expectTheme('dark')
  await page.emulateMedia({ colorScheme: 'light' })
  await expectTheme('light')

  // 7. 移动端导航抽屉与零横向溢出
  await page.setViewportSize({ width: 390, height: 844 })
  const menu = page.getByRole('button', { name: '打开导航' })
  await menu.click()
  const filter = page.getByLabel('筛选配置文件')
  const globalFile = page.locator('#files button', { hasText: 'config.toml' })
  await globalFile.waitFor()
  await filter.fill('second')
  await globalFile.waitFor({state: 'hidden'})
  await filter.press('Escape')
  await globalFile.waitFor()
  await page.locator('#files button', { hasText: 'second' }).click()
  await page.getByRole('heading', { name: '项目组 · second' }).waitFor()
  await menu.click()
  await page.getByRole('button', { name: '关闭导航' }).click()
  assert.equal(await menu.getAttribute('aria-expanded'), 'false')
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth))

  for (const name of [/基本与角色/, /仓库与外部目录/, /^成员/, /^命令工具/, /^内嵌模板/]) {
    await page.getByRole('tab', { name }).click()
    assert.ok(await page.locator('.page-body').evaluate(el => el.scrollWidth <= el.clientWidth), String(name))
  }

  // 停用的命令不被默默迁移。只有可写的外部目录能成为命令工作目录。
  await page.setViewportSize({width: 1280, height: 840})
  const secondPath = join(config, 'teams/second.toml')
  const reload = () => page.getByRole('button', { name: '重读' }).click()
  await writeFile(secondPath, `
name = "second"
[repo]
url = ${JSON.stringify(repo)}
setup_hook = "echo old"
commands.build = "echo build"
[roots.notes]
path = ${JSON.stringify(join(folder, 'notes'))}
max_access = "write"
commands = { legacy = "echo old" }
[roots.spec]
path = ${JSON.stringify(join(folder, 'spec'))}
max_access = "read"
[[members]]
id = "reviewer"
agent = "worker"
description = "复核"
add_dirs = { notes = "write" }
tools = ["compile"]
[[tools]]
name = "compile"
command = "build"
description = "构建"
`)
  await reload()
  await page.getByRole('tab', { name: /仓库与外部目录/ }).click()
  await page.getByRole('button', { name: '全部展开' }).click()
  await page.getByRole('button', { name: '移除 setup_hook' }).click()
  await page.getByRole('button', { name: '移除 notes 旧命令' }).click()
  await page.getByRole('tab', { name: /^命令工具/ }).click()
  await page.getByRole('button', { name: '全部展开' }).click()
  const workdir = page.getByRole('combobox', { name: '命令工作目录' })
  assert.equal(await workdir.innerText(), '成员私有目录（默认）')
  await workdir.click()
  assert.equal(await page.getByRole('option', { name: '外部目录 · spec' }).count(), 0)
  await page.getByRole('option', { name: '任务共享目录' }).click()
  await save()
  const migrated = await readFile(secondPath, 'utf8')
  assert.doesNotMatch(migrated, /setup_hook|legacy/)
  assert.match(migrated, /workdir = "shared"/)
  assert.match(migrated, /echo build/)
  await pickOption('命令工作目录', '外部目录 · notes')
  await save()
  const external = await readFile(secondPath, 'utf8')
  assert.match(external, /workdir = "root:notes"/)
  assert.equal((await (await api('check')).json()).ok, true)
  await writeFile(secondPath, external.replace('"root:notes"', '"root:spec"'))
  await reload()
  await page.getByRole('button', { name: '全部展开' }).click()
  await page.getByText(/已保存的命令工作目录无效/).waitFor()
  assert.equal(await workdir.innerText(), 'root:spec（当前已存）')

  // 校验项目组路径。第二个成员名为 0，不能把 members[0] 定位到该成员。
  const invalidTeam = [
    'name = "second"', 'repo.url = ' + JSON.stringify(repo),
    'repo.commands.build = "echo build"',
    ...['reviewer', '0', 'bad id'].map(id =>
      '[[members]]\nid = ' + JSON.stringify(id) + '\nagent = "worker"\ndescription = "检查"'),
    '[[tools]]\nname = "compile"\ncommand = "build"\ndescription = "构建"',
    '[[templates]]\nid = "review"\ntitle = "复核"\nprompt = "检查材料"',
  ].join('\n')
  await writeFile(secondPath, invalidTeam)
  await page.getByRole('button', { name: '重读' }).click()
  await page.getByRole('tab', { name: /^成员/ }).locator('.tab-count').filter({ hasText: '3' }).waitFor()
  await checkDisk.click()
  const locateIssue = async (text, index, label) => {
    await page.locator('#validation p').filter({hasText: text}).getByRole('button', { name: '定位错误' }).click()
    await page.waitForFunction(([index, label]) => {
      const active = document.activeElement
      return active?.closest('[data-config-index]')?.dataset.configIndex === String(index)
        && active.closest('.field')?.querySelector('.field-label')?.textContent === label
    }, [index, label])
  }
  await locateIssue('成员 ID 无效:bad id', 2, '成员 ID')
  // 不同 TOML 解析器的诊断格式不同，固定三组带下标的路径检验定位和聚焦。
  const paths = ['members[0].agent', 'tools[0].command', 'templates[0].title', 'tools[0].workdir']
  const checkPaths = route => route.request().postDataJSON().op === 'check'
    ? route.fulfill({ json: { ok: false, errors: paths } }) : route.continue()
  await page.route('**/api', checkPaths)
  await checkDisk.click()
  await locateIssue(paths[0], 0, 'Agent 定义')
  await locateIssue(paths[1], 0, '引用命令键')
  await locateIssue(paths[2], 0, '模板标题')
  await locateIssue(paths[3], 0, '命令工作目录')
  await page.unroute('**/api', checkPaths)
  // 空 ID 展开后会触发必填校验，单独重读并验证回退标题对应的原始 ID。
  await writeFile(secondPath, invalidTeam.replace('id = "bad id"', 'id = ""'))
  await page.getByRole('button', { name: '重读' }).click()
  await page.locator('#validation').waitFor({ state: 'hidden' })
  await checkDisk.click()
  await locateIssue(/成员 ID 无效:\s*定位错误/, 2, '成员 ID')
  await writeFile(secondPath, copied)

  // 8. 破损项目组模板校验与零写入 data 目录
  await writeFile(join(config, 'team-templates/bad.toml'), 'name = [')
  const diskCheck = await (await api('check')).json()
  assert.equal(diskCheck.ok, false)
  assert.match(diskCheck.errors.join('\n'), /bad\.toml/)
  assert.throws(
    () => execFileSync(binary, [...flags, '--json', 'config', 'check'], { stdio: 'pipe' }),
    (e) =>
      e.status === 1 &&
      JSON.parse(e.stdout).blueprint_errors.some((error) => error.includes('bad.toml')),
  )
  assert.deepEqual(errors, [])
  await assert.rejects(access(data))
  console.log(
    '独立配置页验证通过：表单编辑（全局/项目组/模板）、旧命令迁移与目录选择、项目组模板复制、外部修改冲突、TOML 修复与注释保留、主题同步和移动适配。',
  )
} finally {
  await browser?.close()
  child.kill()
  await rm(folder, { recursive: true, force: true })
}
