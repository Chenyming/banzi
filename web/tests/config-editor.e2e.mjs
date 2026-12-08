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
  browser = await chromium.launch({ executablePath: process.env.BANZI_WEB_CHROMIUM || undefined })
  const page = await browser.newPage()
  page.setDefaultTimeout(7000)
  const errors = []
  page.on('pageerror', (e) => errors.push(e.message))
  await page.goto(url)
  const selectField = (n, key) => page.locator('#fields .selectors select').nth(n).selectOption(key)
  const save = async () => {
    await page.getByRole('button', { name: '保存文件', exact: true }).click()
    await page.waitForFunction(() => document.querySelector('#status').textContent === '已保存')
  }
  await selectField(0, 'engines')
  await page.getByLabel('新条目的名称').fill('test')
  await page.getByRole('button', { name: '添加名称' }).click()
  await selectField(2, 'adapter')
  await page.getByLabel('适配器 · adapter', { exact: true }).selectOption('fake')
  await selectField(0, 'agents')
  await page.getByLabel('新条目的名称').fill('lead')
  await page.getByRole('button', { name: '添加名称' }).click()
  await selectField(2, 'engine')
  await page.getByLabel('引擎 · engine', { exact: true }).fill('test')
  await selectField(0, 'superagent')
  await selectField(1, 'agent')
  await page.getByLabel('Agent · agent', { exact: true }).fill('lead')
  await save()
  const newDoc = async (kind, id, source) => {
    await page.getByRole('button', { name: '＋ 新建' }).click()
    await page.selectOption('#kind', kind)
    if (source) await page.selectOption('#source', source)
    await page.fill('#name', id)
    await page.getByRole('button', { name: '创建草稿' }).click()
    await page.waitForFunction(() => !document.querySelector('dialog').open)
  }
  await newDoc('team', 'first')
  await selectField(0, 'aliases')
  await page.getByRole('button', { name: '添加条目' }).click()
  await page.getByLabel('条目值', { exact: true }).fill('alpha')
  await save()
  await newDoc('template', 'deploy')
  await selectField(0, 'driver')
  await page.getByLabel('驱动方 · driver', { exact: true }).selectOption('collab')
  await selectField(0, 'prompt')
  await page.getByLabel('提示词 · prompt', { exact: true }).fill('检查发布结果')
  await save()
  await newDoc('blueprint', 'standard', 'teams/first.toml')
  await save()
  await newDoc('team', 'second', 'team-templates/standard.toml')
  await save()
  const copied = await readFile(join(config, 'teams/second.toml'), 'utf8')
  assert.match(copied, /检查发布结果/)
  assert.match(copied, /alpha/)
  const report = JSON.parse(execFileSync(binary, [...flags, '--json', 'config', 'check']))
  assert.equal(report.ok, true)
  assert.equal(report.teams.length, 2)
  assert.equal(report.teams.find((t) => t.name === 'second').templates, 1)
  const file = join(config, 'config.toml'),
    original = await readFile(file, 'utf8')
  await page.locator('nav button', { hasText: 'config.toml' }).click()
  await selectField(0, 'limits')
  await selectField(1, 'max_agents_total')
  await page.getByLabel('实例总数上限 · max_agents_total', { exact: true }).fill('12')
  await writeFile(file, '# 外部修改\n' + original)
  await page.getByRole('button', { name: '保存文件', exact: true }).click()
  await page.getByRole('alert').filter({ hasText: '已被修改' }).waitFor()
  assert.equal(await readFile(file, 'utf8'), '# 外部修改\n' + original)
  await writeFile(file, '[broken')
  page.once('dialog', (d) => d.accept())
  await page.getByRole('button', { name: '从磁盘重读' }).click()
  await page.locator('#raw').waitFor()
  await page.fill('#raw', '# 保留注释\n' + original)
  await save()
  await page.getByRole('button', { name: '字段编辑' }).click()
  await selectField(0, 'records')
  await selectField(1, 'raw_retention_days')
  await page.getByLabel('原始记录保留天数 · raw_retention_days', { exact: true }).fill('17')
  await save()
  assert.match(await readFile(file, 'utf8'), /^# 保留注释/)
  const theme = page.getByRole('combobox', { name: '主题', exact: true })
  const expectTheme = (mode) =>
    page.waitForFunction((value) => document.documentElement.dataset.theme === value, mode)
  await page.emulateMedia({ colorScheme: 'dark' })
  await expectTheme('dark')
  await theme.selectOption('light')
  await page.reload()
  await expectTheme('light')
  await theme.selectOption('system')
  await expectTheme('dark')
  await page.emulateMedia({ colorScheme: 'light' })
  await expectTheme('light')

  await page.setViewportSize({ width: 390, height: 844 })
  const menu = page.getByRole('button', { name: '打开导航' })
  await menu.click()
  await page.locator('#files button', { hasText: 'second' }).click()
  await page.getByRole('heading', { name: '项目组 · second' }).waitFor()
  await menu.click()
  await page.getByRole('button', { name: '关闭导航' }).click()
  assert.equal(await menu.getAttribute('aria-expanded'), 'false')
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth))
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
    '独立配置页验证通过：空目录、字段下拉、项目组与两种模板、外部修改冲突、TOML 修复和配置校验。',
  )
} finally {
  await browser?.close()
  child.kill()
  await rm(folder, { recursive: true, force: true })
}
