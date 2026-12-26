// 工作台验收只使用隔离配置、本地 Git 和 fake 引擎。
import assert from 'node:assert/strict'
import { execFileSync, spawn } from 'node:child_process'
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { createServer } from 'node:net'
import { join, resolve } from 'node:path'
import { setTimeout as wait } from 'node:timers/promises'
import { chromium } from 'playwright'

const root = resolve(import.meta.dirname, '../..')
await mkdir(join(root, 'tmp'), { recursive: true })
const temp = await mkdtemp(join(root, 'tmp/memory-e2e-'))
const shots = process.env.BANZI_WEB_SCREENSHOTS && join(process.env.BANZI_WEB_SCREENSHOTS, 'memory')
if (shots) await mkdir(shots, { recursive:true })
const binary = resolve(process.env.BANZI_WEB_TEST_BIN || join(root, 'target/debug/banzi'))
const config = join(temp, 'config')
const data = join(temp, 'data')
const repo = join(temp, 'repo')
const docs = join(temp, 'docs')
const args = ['--config-dir', config, '--data-dir', data]
const cli = (...cmd) => JSON.parse(execFileSync(binary, [...args, '--json', ...cmd], { encoding: 'utf8' }))
const mem = (...cmd) => cli('memory', ...cmd)
const git = (...cmd) => execFileSync('git', cmd, { cwd: repo, encoding:'utf8', stdio:['ignore','pipe','pipe'] }).trim()
const children = []
let logs = ''
let browser, page
const errors = []
const calls = []
function run(cmd, params, options) {
  const child = spawn(cmd, params, options)
  child.stdout.on('data', d => { logs += d })
  child.stderr.on('data', d => { logs += d })
  children.push(child)
}
async function freePort() {
  const socket = createServer()
  await new Promise((ok, fail) => socket.on('error', fail).listen(0, '127.0.0.1', ok))
  const port = socket.address().port
  await new Promise(ok => socket.close(ok))
  return port
}
async function until(check, label) {
  for (let i = 0; i < 120; i++) {
    if (await check()) return
    await wait(100)
  }
  throw new Error('等待超时 ' + label)
}
async function shot(name, current = page) {
  if (!shots) return
  await current.locator('[data-sonner-toast]:visible').first().waitFor({ state: 'hidden', timeout: 6000 }).catch(() => {})
  await current.evaluate(() => new Promise(ok => requestAnimationFrame(() => requestAnimationFrame(ok))))
  await current.screenshot({ path: join(shots, name + '.png') })
}
const button = (name, scope = page) => scope.getByRole('button', { name, exact: typeof name === 'string' })
const dialog = () => page.getByRole('dialog')
const choose = async (label, name) => {
  await page.getByRole('combobox', { name:label, exact:true }).click()
  await page.getByRole('option', {name, exact:true}).click()
}
const active = () => page.locator('.mem:visible')
const list = () => active().locator('.mem-list:visible')
const article = () => active().locator('.mem-read:visible')
const candidate = (key, text, extra = {}) => ({ operation: 'create', block:'global', key, content:text, evidence:'保持组内的依据', ...extra })
const publish = item => {
  const preview = mem('preview', 'alpha', JSON.stringify([{ candidate:item }]))
  assert(preview.preview_token, JSON.stringify(preview))
  const result = mem('archive', 'alpha', preview.preview_token)
  assert(result.items[0].archived, JSON.stringify(result))
  return result.items[0]
}
async function verifyLayout(width) {
  const over = await page.evaluate(() => {
    return [...document.querySelectorAll('.mem,.mem-grid,.mem-top,.mem-heading,.team-picker,.mem-list,.mem-scope,.mem-read,.mem-crumb,.mem-main footer,.mem-chat,.mem-chat header,.mem-composer,.mem-scroll,.dialog')].filter(el =>
      el.clientWidth && el.scrollWidth > el.clientWidth + 1).map(el => [el.className, el.scrollWidth, el.clientWidth])
  })
  assert.deepEqual(over, [], `${width}px 水平溢出 ${JSON.stringify(over)}`)
}

try {
  const port = await freePort()
  const address = 'http://127.0.0.1:' + port
  const preview = !!process.env.BANZI_WEB_PREVIEW
  const ui = preview ? 'http://127.0.0.1:' + await freePort() : address
  const socketUrl = ui.replace('http:', 'ws:') + '/ws'
  await mkdir(join(config, 'teams'), { recursive: true })
  await mkdir(repo)
  git('init', '-b', 'main')
  git('config', 'user.name', 'Banzi Test')
  git('config', 'user.email', 'banzi@example.invalid')
  git('commit', '--allow-empty', '-m', 'Initial')
  git('switch', '-c', 'knowledge')
  await mkdir(join(repo, 'bluetooth'))
  await writeFile(join(repo, 'MEMORY.md'), '# 蓝牙技术库\n\n核对版本与适用范围后提交。')
  await writeFile(join(repo, 'bluetooth/reconnect.md'), `---
tags: [蓝牙, 回连, 固件2.1]
scope: A1 固件 2.1
---
# 出盒回连超时排查

主耳出盒后先恢复配对信息，再向手机发起回连。排查超时前，先确认请求是否已发出。

## 排查步骤

1. 确认开盖事件已送达主耳。
2. 比对主耳发起请求与手机首次响应的时间戳。
3. 如果系统已经连接，继续检查音频通道。

| 阶段 | 样例 |
| --- | --- |
| 主耳唤醒 | 0 ms |
| 首次请求 | 470 ms |

参考 @memory:research/bluetooth/pairing 与 @memory:{research/蓝牙 记录.md}。
`)
  await writeFile(join(repo, 'bluetooth/pairing.md'), '---\ntags: [配对, 蓝牙]\n---\n# 多设备配对信息同步\n\n切换主耳时需要核对配对记录的版本号，避免旧记录覆盖最近一次连接。')
  await writeFile(join(repo, '蓝牙 记录.md'), '---\ntags: [日志, 蓝牙]\n---\n# 蓝牙日志采集清单\n\n样机条件见 @memory:research/bluetooth/reconnect 。')
  const samples = [
    ['功耗', '低功耗模式下的广播策略', '比较广播间隔调整前后的发现时延，分别记录开盖和佩戴两种状态。'],
    ['音频', '音频通道建立时序', '区分设备连接与音频就绪，按各自时间戳核对两段耗时。'],
    ['扫描', '扫描窗口与发现延迟', '记录广播间隔、扫描窗口和首次发现时间，按批次比较。'],
  ]
  for (let i = 0; i < 36; i++) {
    const sample = samples[i]
    const body = sample ? `---\ntags: [${sample[0]}, 蓝牙]\naliases: [连接测试 ${i}]\n---\n# ${sample[1]}\n\n${sample[2]}`
      : `# 连接测试 ${i}\n\n设备回连记录 ${i}。`
    await writeFile(join(repo, 'bluetooth', 'case' + i + '.md'), body)
  }
  git('add', '.')
  git('commit', '-m', 'Document reconnection timing')
  git('switch', 'main')
  await mkdir(docs)
  await writeFile(join(docs, 'foo.md'), '# 产品规格\n\n仅用于本地核对。')
  await writeFile(join(config, 'config.toml'), `[engines.test]
adapter="fake"
script="curator.json"

[gateway]
listen="127.0.0.1:${port}"
socket=${JSON.stringify(join(temp, 'd.sock'))}
public_url=${JSON.stringify(socketUrl)}

[memory.blocks.research]
source="git"
url=${JSON.stringify(repo)}
branch="knowledge"
description="蓝牙技术库"
access="propose"
`)
  for (const name of ['alpha','beta','gamma']) {
    const curator = name === 'gamma' ? '' : `[memory_curator]\nengine="test"\nmemory_blocks=["global","research"]`
    await writeFile(join(config, 'teams', name + '.toml'), `name="${name}"
repo.url=${JSON.stringify(repo)}
memory.blocks=["team:${name}","tasks:${name}","global"${name === 'gamma' ? '' : ',"research"'}]
[superagent]
engine="test"
[[members]]
id="worker"
engine="test"
description="核实问题并记录证据"
${curator}
`)
  }
  await writeFile(join(config, 'curator.json'), JSON.stringify({ version:2, turns:[
    { steps:[{ type:'message', text:'已核对回连说明。请查看 @memory:research/bluetooth/reconnect 与 `' + '@memory:global/sample' + '`。' },
      {type:'tool',name:'memory_propose',arguments:candidate('curated', '# 整理结果\n\n核对请求时间。')},
      {type:'tool',name:'memory_suggest_task',arguments:{ title:'核对回连说明',prompt:'核实请求发出的时间',refs:[{block:'research',key:'bluetooth/reconnect.md'}],deliverables:'提供样例与依据' }},
      { type:'update', event:{ type:'usage_updated', total:{input_tokens:1024, output_tokens:20, cache_read_tokens:512} } },
      { type:'end', cost_usd:0.00025 }] },
    { steps:[{type:'message',text:'开始逐条核对。'}, {type:'wait'}] },
  ] }))
  run(binary, [...args,'serve'], { cwd:temp })
  await until(() => fetch(address + '/health').then(r => r.ok, () => false), 'daemon')
  if (preview) {
    run(process.execPath, [join(root,'web/node_modules/vite/bin/vite.js'),'preview','--port',new URL(ui).port,'--strictPort'], {
      cwd:join(root,'web'), env:{...process.env,BANZI_WS_TARGET:address.replace('http:', 'ws:')},
    })
    await until(() => fetch(ui).then(r => r.ok, () => false), 'Web')
  }
  const teams = cli('teams','list')
  assert(teams.length === 3 && teams.every(t => t.ok),JSON.stringify(teams))
  const sync = mem('fetch','alpha','research')
  assert.equal(sync.sync_state,'up_to_date',JSON.stringify(sync))
  assert.equal(mem('search','alpha','回连').items.some(i => i.key === 'bluetooth/reconnect.md'),true)
  assert.equal(mem('curator','alpha').session,null)
  const link = () => cli('devices','add','memory-' + Date.now(),'--url',socketUrl).link
  browser = await chromium.launch({ executablePath:process.env.BANZI_WEB_CHROMIUM || undefined })
  let holdFirst = false, sentFirst = false, failRefresh, rewind = false
  const cursors = []
  async function connect() {
    const p = await browser.newPage({ viewport: { width:1440, height:940 }, colorScheme:'light' })
    p.setDefaultTimeout(7000)
    p.on('pageerror',e => errors.push(e.message))
    await p.routeWebSocket(socketUrl, ws => {
      const server = ws.connectToServer()
      ws.onMessage(raw => {
        const req = JSON.parse(raw)
        const fail = (code, message) => ws.send(JSON.stringify({ jsonrpc:'2.0', id:req.id, error:{ code, message } }))
        if (req.method?.startsWith('memory/')) calls.push(req)
        if (holdFirst && req.method === 'memory/curator_send') sentFirst = true
        if (holdFirst && sentFirst && req.method === 'memory/curator_get') {
          failRefresh = () => fail(-32004, '模拟状态刷新失败')
          return
        }
        if (req.method === 'subscribe' && req.params.resource.startsWith('memory_curator:')) {
          cursors.push(req.params.cursor)
          if (rewind) return fail(-32602, '游标超过当前末尾')
        }
        server.send(raw)
      })
    })
    await p.goto(ui + '/#' + new URLSearchParams({link:link()}))
    await button('alpha 记忆工作台', p).click()
    await p.locator('.mem-list:visible .mem-item').first().waitFor()
    return p
  }
  page = await connect()
  await button(/^research(?: \d+)?$/, active().locator('.mem-scope')).click()
  await list().getByLabel('检索记忆').fill('出盒回连超时排查')
  await list().getByText('共 1 条记忆', { exact: true }).waitFor()
  await list().getByText('出盒回连超时排查', {exact:true}).click()
  await article().getByRole('heading', {name:'出盒回连超时排查'}).waitFor()
  await shot('01-desktop')
  await verifyLayout(1440)
  // 同一窗口下，折叠主导航后可用宽度才足够并排显示四栏。
  await page.setViewportSize({width:1240,height:940})
  const adminPane = active().locator('.mem-chat')
  await adminPane.waitFor({state:'hidden'})
  await button('收起侧边栏').click()
  await adminPane.waitFor()
  await active().locator('.mem-scope').waitFor()
  await verifyLayout(1240)
  await button('展开侧边栏').click()
  await adminPane.waitFor({state:'hidden'})
  await page.setViewportSize({width:1440,height:940})
  await adminPane.waitFor()
  assert.equal(await list().getByLabel('检索记忆').inputValue(),'出盒回连超时排查')
  assert.equal(await article().locator('.markdown .mem-link').count(), 2)
  await article().getByText('反向引用', {exact:false}).waitFor()
  await button('复制引用', article()).click()
  await article().locator('.markdown .mem-link').first().click()
  await article().getByRole('heading', {name:'多设备配对信息同步'}).waitFor()
  await list().getByText('出盒回连超时排查',{exact:true}).click()
  await button('加入对话',article()).click()
  const input = () => active().getByLabel('发给记忆管理员')
  await input().fill('甲组未发消息')
  await button('最大化管理员').click()
  assert.equal(await active().locator('.mem-scope').isVisible(), false)
  await page.keyboard.press('Escape')
  await article().waitFor()
  assert.equal(await input().inputValue(),'甲组未发消息')
  const articlePosition = () => article().locator('.mem-book').evaluate(el => el.scrollTop)
  await article().locator('.mem-book').evaluate(el => { el.scrollTop = 75 })
  await until(async () => await articlePosition() > 0, '滚动到文章中段')
  const offset = await articlePosition()
  await choose('切换项目组','beta')
  await article().getByRole('heading', {name:'出盒回连超时排查'}).waitFor()
  await until(async () => await articlePosition() === offset, '切组保留共享条目阅读位置')
  assert.equal(await input().inputValue(),'')
  await input().fill('乙组未发消息')
  await choose('切换项目组','gamma')
  await active().getByText('本组尚未设置管理员').waitFor()
  assert.equal(await active().getByText('甲组未发消息').count(),0)
  await choose('切换项目组','alpha')
  assert.equal(await input().inputValue(),'甲组未发消息')
  assert.equal(mem('curator','alpha').session,null)
  assert.equal(await articlePosition(),offset)
  await article().locator('.mem-book').evaluate(el => { el.scrollTop = 0 })
  await shot('02-restored')


  // 同组切换保留未提交的编辑和手机阅读位置，切换项目组隔离草稿。
  await button('写草稿',article()).click()
  const body = () => active().getByLabel('完整候选正文 · Markdown')
  const text = await body().inputValue()
  await body().fill(text + '\n\n本次补充的核对结果')
  await active().getByLabel('私有依据').fill('A1 小组内部测试样本')
  await active().getByLabel('可公开依据').fill('已复核首次请求时间')
  await active().getByLabel('待核实事项').fill('其他固件版本待查')
  await choose('切换项目组','beta')
  assert.equal(await body().isVisible(), false)
  await choose('切换项目组','alpha')
  if (!await body().isVisible()) await button('继续编辑草稿',active()).click()
  assert.match(await body().inputValue(), /本次补充的核对结果/)
  await button('保存草稿',article()).click()
  await article().getByText('A1 小组内部测试样本',{exact:true}).waitFor()
  assert.equal(mem('list','beta').total,0)
  assert.equal(mem('search','beta','本次补充的核对结果').total,0)
  await button('审核并归档',article()).click()
  await dialog().getByText('A1 小组内部测试样本',{exact:true}).waitFor()
  const sharedPreview = dialog().locator('.mem-public')
  assert.match(await sharedPreview.innerText(),/已复核首次请求时间/)
  assert.doesNotMatch(await sharedPreview.innerText(),/A1 小组内部测试样本|其他固件版本待查/)
  await shot('03-archive')
  await page.keyboard.press('Escape')
  await dialog().waitFor({state:'hidden'})
  assert.equal(mem('list','alpha').total,1)
  await button('审核并归档',article()).click()
  const remote = git('rev-parse','knowledge')
  await button('确认共享归档',dialog()).click()
  await dialog().getByText('归档结果',{exact:true}).waitFor()
  await button('完成',dialog()).click()
  assert.equal(git('rev-parse','knowledge'),remote)
  const changed = mem('read','beta','research','bluetooth/reconnect')
  assert.match(changed.content,/本次补充的核对结果/)
  assert.doesNotMatch(changed.content,/A1 小组内部测试样本/)
  await button(/^research(?: \d+)?$/,active()).click()
  await list().getByLabel('检索记忆').fill('本次补充的核对结果')
  await list().getByText('共 1 条记忆', { exact:true }).waitFor()
  await list().getByLabel('检索记忆').fill('#蓝牙')
  await list().getByText('共 6 条记忆', { exact:true }).waitFor()
  await list().getByText('低功耗模式下的广播策略',{exact:true}).waitFor()
  await list().getByText('出盒回连超时排查',{exact:true}).click()
  await article().getByText('本次补充的核对结果',{exact:true}).waitFor()
  await article().getByText('查看来源与核实记录').click()
  await button(/本组原稿/,article()).waitFor()
  await article().getByText(/版本历史/).click()
  await button(/Document reconnection timing/,article()).click()
  await article().getByRole('heading',{name:/历史版本/}).waitFor()
  await article().locator('pre').filter({hasText:'排查步骤'}).waitFor()
  assert.doesNotMatch(await article().innerText(),/本次补充的核对结果/)
  await button('打开当前条目',article()).click()
  await article().getByText('本次补充的核对结果',{exact:true}).waitFor()
  for (const width of [1240,1150,1024,970,860,760,600,599,390,340]) {
    await page.setViewportSize({width,height:844})
    await wait(80)
    await verifyLayout(width)
  }
  await page.setViewportSize({width:390,height:844})
  await article().locator('.mem-book').evaluate(el => { el.scrollTop = 0 })
  await shot('04-mobile')
  await button('返回列表',article()).click()
  await shot('05-list')
  await button('返回范围',list()).click()
  await shot('06-scope')
  await button('打开管理员',active()).click()
  assert.equal(await input().inputValue(),'甲组未发消息')
  await shot('07-mobile-chat')
  await button('返回',active().locator('.mem-chat')).click()
  await page.setViewportSize({width:1440,height:940})
  await button('打开管理员',active()).click()
  await button('本轮管理员范围',active()).click()
  await dialog().getByLabel('research 可提议').uncheck()
  assert.equal(await dialog().getByLabel('research 可读').isChecked(),true)
  await button('应用到本轮',dialog()).click()
  await active().getByText('本轮可读 2 块 · 可提议 1 块').waitFor()
  await input().fill('请核对回连超时的计时起点。\n@memory:research/bluetooth/reconnect\n@memory:team:alpha/private')
  await input().press('Enter')
  await dialog().getByText(/已排除/).waitFor()
  assert.doesNotMatch(await dialog().innerText(),/team:alpha/)
  await dialog().getByText('可提议　全局记忆',{exact:true}).waitFor()
  const previewArgs = calls.filter(c => c.method === 'memory/curator_preview').at(-1).params
  assert.deepEqual(previewArgs.propose_blocks,['global'])
  assert.deepEqual(previewArgs.read_blocks,['global','research'])
  await page.keyboard.press('Escape')
  assert.match(await input().inputValue(),/team:alpha/)
  await input().press('Enter')
  holdFirst = true
  await button('确认发送',dialog()).click()
  await until(() => !!failRefresh, '首次发送后刷新会话')
  const chat = active().locator('.mem-chat')
  await chat.getByText(/已发送核准部分/).waitFor()
  assert.equal(await chat.getByText(/其他窗口切换/).count(), 0)
  assert(await input().isEnabled())
  holdFirst = false
  failRefresh()
  await chat.getByText(/模拟状态刷新失败/).waitFor()
  assert(await input().isEnabled())
  assert.match(await input().inputValue(),/team:alpha/)
  assert(await button('发送给管理员',chat).isDisabled())
  await button('重试',chat).click()
  await active().getByText(/已核对回连说明/).waitFor()
  await active().getByText('普通任务预览').waitFor()
  assert.match(await input().inputValue(),/team:alpha/)
  await button('清空原稿',active()).click()
  assert.equal(await input().inputValue(),'')
  // 游标失效时清空旧片段，手动重试只回放当前会话，不能拼接两次正文。
  rewind = true
  await button('管理员会话操作',active()).click()
  await button('重新连接当前会话',dialog()).click()
  await chat.getByText(/游标超过当前末尾/).waitFor()
  assert(cursors.at(-1) > 0)
  assert.equal(await chat.locator('.mem-answer').count(), 0)
  rewind = false
  await button('重试',chat).click()
  await chat.getByText(/已核对回连说明/).waitFor()
  assert.equal(cursors.at(-1),0)
  assert.equal(await chat.locator('.mem-answer').count(),1)
  await chat.getByRole('button', { name: /查看 Token 与折算费用，累计折算/ }).click()
  await dialog().getByText('引擎累计折算', { exact: true }).waitFor()
  assert.equal(await dialog().getByText('$0.0011752', { exact: true }).count(), 2)
  await dialog().getByRole('row', { name: '缓存读取 未上报 512' }).waitFor()
  await dialog().getByRole('row', { name: '折算费用 未上报 $0.0011752' }).waitFor()
  await dialog().getByRole('button', { name:'关闭' }).click()
  assert.equal(await active().locator('.mem-answer .mem-link').count(),1)
  assert.doesNotMatch(JSON.stringify(calls.filter(c => c.method === 'memory/curator_send')), /team:alpha/)
  await active().getByText(/记忆参考 ·/).first().click()
  await shot('08-session')
  assert.equal(mem('list','alpha').total,1)
  assert.equal(mem('list','beta').total,0)
  await button('最大化管理员',active()).click()
  await button('查看草稿差异',active()).click()
  await article().getByText('保持组内的依据',{exact:true}).waitFor()
  await button('返回管理员',active()).click()
  await button('还原管理员',active()).click()
  await active().getByLabel('任务标题').fill('调查首次请求时间')
  await button('确认创建普通任务',active()).click()
  await button(/已创建 t_/,active()).waitFor()
  assert.equal(cli('tasks','list').filter(t => t.title === '调查首次请求时间').length,1)


  // 固定跨页的选中集合。普通文字含有受限引用时必须先排除，管理员忙时没有排队。
  await button(/^research(?: \d+)?$/,active()).click()
  await list().getByLabel('检索记忆').fill('连接测试')
  await list().getByText('连接测试 10',{exact:true}).first().waitFor()
  const visibleRows = () => list().locator('.mem-item')
  const pageOffset = () => list().locator('.mem-items').evaluate(el => el.scrollTop)
  const ninth = visibleRows().nth(8)
  const heading = await ninth.locator('strong').innerText()
  await ninth.getByRole('button').click()
  await until(async () => await pageOffset() > 0, '第一页面板滚动')
  const savedOffset = await pageOffset()
  await button('下一页',list()).click()
  await list().getByText(/31–36 \/ 共 36 条记忆/).waitFor()
  assert.equal(await pageOffset(), 0)
  await button('上一页',list()).click()
  await list().getByText(/1–30 \/ 共 36 条记忆/).waitFor()
  await until(async () => await pageOffset() === savedOffset, '翻页后恢复滚动')
  assert.equal(await list().locator('.mem-item[data-active=true] strong').innerText(), heading)
  await list().getByLabel('检索记忆').fill('tag:蓝牙 连接测试')
  await list().getByText('共 3 条记忆', {exact:true}).waitFor()
  assert.equal(await pageOffset(), 0)
  await list().getByLabel('检索记忆').fill('连接测试')
  await list().getByText(/1–30 \/ 共 36 条记忆/).waitFor()
  await until(async () => await pageOffset() === savedOffset, '筛选后恢复滚动')
  assert.equal(await list().locator('.mem-item[data-active=true] strong').innerText(), heading)
  await button('多选',list()).click()
  await button('全部结果 36',list()).click()
  await list().getByText('已选 36 项').waitFor()
  await button('Dreaming',list()).click()
  await input().fill('检查本批样例')
  await button('预览 Dreaming',active()).click()
  await dialog().getByText('固定条目与版本 · 36 条').waitFor()
  await button('确认开始检查',dialog()).click()
  await active().getByText('开始逐条核对。').waitFor()
  await active().getByText(/已查 0 · 未查 36/).waitFor()
  assert.equal(await button('新会话',active()).isDisabled(),true)
  assert.equal(calls.filter(c => c.method === 'memory/dreaming').length,1)
  await shot('09-dream')
  await button('停止',active()).click()
  await active().getByText(/Dreaming · 已中断/).waitFor()
  assert.equal(mem('list','alpha').total,1)
  await button('完成',list()).click()
  const sid = mem('curator','alpha').session
  const other = await connect()
  const otherInput = other.locator('.mem:visible').getByLabel('发给记忆管理员')
  await other.locator('.mem-answer').filter({hasText:'已核对回连说明'}).waitFor()
  await otherInput.fill('来自旧窗口的内容不应发送')
  await input().fill('本组要放弃的旧输入')
  await button('新会话',active()).click()
  await dialog().getByText(/结束后无法恢复上下文/).waitFor()
  await button('确认新建',dialog()).click()
  await dialog().waitFor({state:'hidden'})
  const after = mem('curator','alpha').session
  assert(after && after !== sid)
  assert.equal(await input().inputValue(),'')
  await other.bringToFront()
  if (await otherInput.isEnabled()) await otherInput.press('Enter')
  await other.getByText(/旧输入和引用不会发送到新会话/).waitFor()
  assert.equal(await otherInput.isDisabled(),true)
  assert.equal(mem('curator','alpha').last_seq,0)
  assert.doesNotMatch(await readFile(join(data,'teams/alpha/memory/conversations',sid+'.ndjson'),'utf8'),/保持组内的依据|A1 小组内部测试样本/)
  assert(!cli('sessions','list').some(s => s.id === sid || s.id === after))
  await other.close()
  await page.bringToFront()
  await page.reload()
  await input().waitFor()
  assert.equal(mem('curator','alpha').session,after)
  assert.equal(await active().getByText(/已核对回连说明/).count(),0)
  // 主动重载和切换管理员使用独立确认。轮次、上下文及未发草稿都不能转入新实例。
  await input().fill('仅属于当前管理员的草稿')
  await button('管理员会话操作',active()).click()
  await button('重载角色',dialog()).click()
  await dialog().getByText(after, {exact:true}).waitFor()
  await button('重载角色',dialog()).click()
  await dialog().getByText('按当前配置重新开始。').waitFor()
  await button('确认停止并重载',dialog()).click()
  await dialog().waitFor({state:'hidden'})
  await until(() => {
    const latest = mem('curator','alpha')
    return latest.session && latest.session !== after && latest.last_seq === 0
  },'管理员重载为空白会话')
  await until(async () => (await input().inputValue()) === '', '原管理员草稿不转移')
  await button('管理员会话操作',active()).click()
  await button('结束会话',dialog()).click()
  await button('确认结束会话',dialog()).click()
  await active().getByText('一起整理 alpha 的记忆').waitFor()

  // 共享 Git 本地提交与推送分离，远端拒绝或取消预览时不会移动分支。
  await button('research 详情与操作',active()).click()
  await button('预览推送',dialog()).click()
  await dialog().getByText(/推送后远端读者/).waitFor()
  assert.equal(git('rev-parse','knowledge'),remote)
  await button('确认推送到远端',dialog()).click()
  await dialog().getByText('已推送到远端').waitFor()
  assert.notEqual(git('rev-parse','knowledge'),remote)
  assert.doesNotMatch(git('show','knowledge:bluetooth/reconnect.md'),/A1 小组内部测试样本/)
  await page.keyboard.press('Escape')
  await button('管理记忆块',active()).click()
  await button('登记自定义 Block',dialog()).click()
  await dialog().getByLabel('目录路径').fill(docs)
  await dialog().getByLabel('块名',{exact:true}).fill('specs')
  await dialog().getByLabel('简介',{exact:true}).fill('产品规格库')
  await button('保存全局登记',dialog()).click()
  await dialog().getByText(/已全局登记/).waitFor()
  assert(!mem('blocks','alpha').mounted.includes('specs'))
  await button('上移 specs',dialog()).click()
  await button('保存本组挂载',dialog()).click()
  await until(() => mem('blocks','alpha').mounted.includes('specs'),'挂载目录')
  await dialog().getByText(/目录 · 只读 · 待补充说明/).waitFor()
  await shot('10-manage')
  await page.keyboard.press('Escape')
  await button(/^specs(?: \d+)?$/,active()).click()
  await list().getByText('产品规格',{exact:true}).click()
  await article().getByText('仅用于本地核对。',{exact:true}).waitFor()
  assert.equal(await button('写草稿',article()).count(),0)
  await button('Dreaming',article()).click()
  await button('预览 Dreaming',active()).click()
  await dialog().getByText(/没有可发送的条目/).waitFor()
  assert.equal(await button('确认开始检查',dialog()).isDisabled(),true)
  await page.keyboard.press('Escape')
  assert.equal(mem('curator','alpha').session,null)


  // 另一端先保存后，不覆盖用户未发编辑。正式基线再变时，单独确认三方处理结果。
  const old = publish(candidate('timing', '# 首包时间\n\n设为 1 秒\n'))
  const revise = note => candidate('timing', '# 首包时间\n\n' + note + '\n', { operation:'revise', entry_version:old.entry_version })
  const original = mem('save','alpha',JSON.stringify(revise('设为 2 秒')))
  await page.reload()
  await button(/^草稿收件箱/,active()).click()
  await list().locator('.mem-item strong').filter({hasText:'首包时间'}).click()
  await button('编辑草稿',article()).click()
  await body().fill('# 首包时间\n\n未保存的窗口修改')
  const fromCLI = mem('save','alpha',JSON.stringify(revise('设为 3 秒')),'--proposal-id',original.proposal_id,'--expected-revision','1')
  assert.equal(fromCLI.revision,2)
  await button('保存草稿',article()).click()
  await article().getByText(/草稿修订已变化/).waitFor()
  assert.match(await body().inputValue(),/未保存的窗口修改/)
  assert.match(mem('draft','alpha',original.proposal_id).candidate.content,/设为 3 秒/)
  await button('取消',article()).click()
  await button('放弃编辑',dialog()).click()
  publish(revise('设为 4 秒'))
  await button('刷新记忆',active()).click()
  await article().getByText(/正式条目已变化/).waitFor()
  await button('更新基线',article()).click()
  await button('采用草稿正文',dialog()).waitFor()
  assert.equal(await button('确认更新基线',dialog()).isDisabled(),true)
  await shot('11-three-way')
  await button('采用草稿正文',dialog()).click()
  await button('确认更新基线',dialog()).click()
  await article().getByText(/修订 3 · 基线/).waitFor()
  assert.match(mem('read','alpha','global','timing').content,/设为 4 秒/)
  const complete = async () => {
    await button('审核并归档',article()).click()
    await button('确认共享归档',dialog()).click()
    await dialog().getByText('归档结果',{exact:true}).waitFor()
    await button('完成',dialog()).click()
    await dialog().waitFor({state:'hidden'})
  }
  await complete()
  assert.match(mem('read','beta','global','timing').content,/设为 3 秒/)

  // 按原键废弃后，可通过废弃筛选恢复，历史和版本映射仍然有效。
  await button(/^全局记忆/,active().locator('.mem-scope')).first().click()
  await list().locator('.mem-item strong').filter({hasText:'首包时间'}).click()
  await button('写草稿',article()).click()
  await choose('草稿操作','废弃')
  await article().getByLabel('私有依据',{exact:true}).fill('本组确认过时')
  await button('保存草稿',article()).click()
  await article().getByText('待审 · 废弃').waitFor()
  await complete()
  assert.equal(mem('read','alpha','global','timing').banzi_archived,true)
  await button(/^全局记忆/,active().locator('.mem-scope')).first().click()
  await button('筛选',list()).click()
  await dialog().getByLabel('仅查看已废弃').check()
  await button('应用筛选',dialog()).click()
  await list().getByText(/已废弃 · 首包时间/).click()
  await button('恢复条目',article()).click()
  await article().getByLabel('私有依据',{exact:true}).fill('已在新固件复现')
  await button('保存草稿',article()).click()
  await article().getByText('待审 · 恢复').waitFor()
  await complete()
  const restored = mem('read','alpha','global','timing')
  assert.equal(restored.banzi_archived,false)
  assert(restored.history.length >= 5)
  assert.equal(mem('list','alpha').total,1)


  // 在同一仓库另行登记一个可写分支。初始化只改本机工作树，远端必须单独确认。
  await button('管理记忆块',active()).click()
  await button('登记自定义 Block',dialog()).click()
  await choose('记忆块来源','Git 仓库')
  await dialog().getByLabel('仓库地址').fill(repo)
  await button('读取远端分支',dialog()).click()
  await dialog().locator('datalist option[value=knowledge]').waitFor({state:'attached'})
  await dialog().getByLabel('分支',{exact:true}).fill('knowledge-v2')
  await choose('访问方式','允许提议')
  await dialog().getByLabel('块名',{exact:true}).fill('research-v2')
  await dialog().getByLabel('简介',{exact:true}).fill('下一分支的核对记录')
  await button('保存全局登记',dialog()).click()
  await dialog().getByText(/已全局登记/).waitFor()
  await button('保存本组挂载',dialog()).click()
  await until(() => mem('blocks','alpha').mounted.includes('research-v2'),'挂载 Git')
  await dialog().getByRole('heading', {name:'research-v2', exact:true}).waitFor()
  assert.equal(git('branch','--list','knowledge-v2'),'')
  await button('预览初始化',dialog()).click()
  await dialog().getByText(/将在本机新建/).waitFor()
  await button('确认初始化分支',dialog()).click()
  await dialog().getByText(/已在本机初始化分支/).waitFor()
  assert.equal(git('branch','--list','knowledge-v2'),'')
  await button('预览推送',dialog()).click()
  await button('确认推送到远端',dialog()).click()
  await dialog().getByText('已推送到远端').waitFor()
  assert.equal(git('ls-tree','--name-only','knowledge-v2'),'MEMORY.md')
  await page.keyboard.press('Escape')

  // 本地保留标签、远端删除标签，两边还修改同一行。先解决第一处，再请管理员仅核对第二处。
  const localDoc = mem('read','alpha','research','bluetooth/pairing')
  const left = publish(candidate(localDoc.key,'# 多设备配对信息同步\n\n本地记录。\n',{
    operation:'revise',block:'research',entry_version:localDoc.entry_version,tags:['配对','蓝牙','多设备'],
  }))
  git('switch','knowledge')
  await writeFile(join(repo,'bluetooth/pairing.md'),'# 多设备配对信息同步\n\n远端记录。\n')
  git('add','bluetooth/pairing.md')
  git('commit','-m','Update remote pairing note')
  const right = git('rev-parse','HEAD')
  git('switch','main')
  const mergePage = async () => {
    await button('research 详情与操作',active()).click()
    await button('获取远端更新',dialog()).click()
    await button('预览合并',dialog()).click()
    await dialog().getByText(/冲突文件 · bluetooth/).waitFor()
  }
  await mergePage()
  await shot('12-merge')
  assert.equal(await button(/请管理员协助/,dialog()).count(), 2)
  await button('采用本地版本',dialog()).first().click()
  const partiallyResolved = await dialog().getByLabel('合并候选 · 可逐行修改').inputValue()
  assert.match(partiallyResolved,/多设备/)
  assert.equal((partiallyResolved.match(/^<<<<<<< /gm) ?? []).length,1)
  await button(/请管理员协助 · 原始冲突 2/,dialog()).click()
  await button('发送给管理员',active()).click()
  await dialog().getByText(/Git 冲突 · research/).waitFor()
  const material = calls.filter(c => c.method === 'memory/curator_preview').at(-1).params.materials[0]
  assert.deepEqual(material,{kind:'git_conflict',block:'research',path:localDoc.key,local:left.commit,remote:right,index:1})
  await page.keyboard.press('Escape')
  assert.equal(mem('curator','alpha').session,null)
  await mergePage()
  await dialog().getByText(/已恢复当前窗口的合并编辑/).waitFor()
  assert.equal(await dialog().getByLabel('合并候选 · 可逐行修改').inputValue(), partiallyResolved)
  await button('保留双方',dialog()).click()
  await button('重新预览合并结果',dialog()).click()
  await button('确认创建合并提交',dialog()).click()
  await dialog().getByText(/已在本机创建合并提交/).waitFor()
  assert.equal(git('rev-parse','knowledge'),right)
  const merged = mem('read','beta','research','bluetooth/pairing')
  assert.match(merged.content,/本地记录。\n远端记录。/)
  assert.deepEqual(merged.metadata.tags,['配对','蓝牙','多设备'])
  await button('预览推送',dialog()).click()
  await button('确认推送到远端',dialog()).click()
  await dialog().getByText('已推送到远端').waitFor()
  assert.equal(git('rev-list','--parents','-1','knowledge'),[merged.commit,left.commit,right].join(' '))

  // 新建冲突要使用与保存相同的键。保留空格输入，确认能读回实际旧条目。
  await page.keyboard.press('Escape')
  await button(/^全局记忆/,active().locator('.mem-scope')).first().click()
  await button('新建草稿',list()).click()
  await article().getByLabel('条目键',{exact:true}).fill('  timing  ')
  await body().fill('# 首包时间\n新的候选正文')
  const privateEvidence = article().getByRole('textbox',{name:'私有依据',exact:true})
  await privateEvidence.fill('secret_key: 示例占位文字')
  await article().locator('section.mem-box').getByText(/可能包含敏感内容/).waitFor()
  assert.equal(await article().getByText(/可能包含敏感内容/).count(),1)
  await privateEvidence.fill('手工核对')
  await button('保存草稿',article()).click()
  await button('读回同键条目，转为修订或恢复',article()).click()
  await article().getByText(/已读回同键条目/).waitFor()
  assert.equal(calls.filter(c => c.method === 'memory/read').at(-1).params.key, 'timing')
  await article().getByLabel('适用范围').fill('测试范围')
  await article().getByLabel('可公开依据').fill('token: 示例占位文字')
  await article().getByText(/可能包含敏感内容/).waitFor()
  await button('保存草稿',article()).click()
  await article().getByText(/可能包含敏感内容/).waitFor()
  await button('编辑草稿',article()).click()
  await article().getByLabel('适用范围').fill('')
  await article().getByLabel('可公开依据').fill('')
  await button('保存草稿',article()).click()
  await article().getByText(/修订 2 · 基线/).waitFor()
  const saved = calls.filter(c => c.method === 'memory/inbox_save').at(-1).params
  assert.equal(saved.candidate.scope,'')
  assert.equal(saved.candidate.public_evidence,'')
  assert.equal(await article().getByText(/可能包含敏感内容/).count(),0)
  mem('discard','alpha',saved.proposal_id,'2')
  await button(/^草稿收件箱/,active()).click()
  await button('筛选',list()).click()
  await dialog().getByLabel('条目键').fill('timing')
  await choose('草稿状态','已丢弃的操作记录')
  assert.equal(await dialog().getByLabel('条目键').count(),0)
  assert.equal(await dialog().getByLabel('按记忆块筛选').count(),0)
  await dialog().getByLabel('丢弃时间从').fill('2099-01-01T00:00')
  await button('应用筛选',dialog()).click()
  await list().getByText(/没有匹配结果/).waitFor()
  await button('筛选',list()).click()
  await dialog().getByLabel('丢弃时间从').fill('')
  await button('应用筛选',dialog()).click()
  await list().getByText('已丢弃 · ' + saved.proposal_id).waitFor()
  await list().getByLabel('搜索草稿').fill('不在操作记录中')
  await list().getByText(/没有匹配结果/).waitFor()
  await list().getByLabel('搜索草稿').fill(saved.proposal_id)
  await list().getByText('已丢弃 · ' + saved.proposal_id).waitFor()

  assert.deepEqual(errors, [])
  console.log('记忆工作台浏览器联调通过')
} catch (error) {
  if (page) await shot('failure').catch(() => {})
  console.error(logs.slice(-1800))
  throw error
} finally {
  await browser?.close()
  for (const child of children) child.kill('SIGTERM')
  await Promise.all(children.map(child => child.exitCode !== null || child.signalCode
    ? Promise.resolve() : new Promise(ok => child.once('exit',ok))))
  await rm(temp, {recursive:true,force:true})
}
