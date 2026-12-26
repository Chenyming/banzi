import assert from 'node:assert/strict'
import { spawn, execFileSync } from 'node:child_process'
import { access, mkdir, mkdtemp, readdir, readFile, rm, writeFile } from 'node:fs/promises'
import { createConnection } from 'node:net'
import { createServer } from 'node:http'
import { join, resolve } from 'node:path'
import { createInterface } from 'node:readline'
import { DatabaseSync } from 'node:sqlite'
import { fileURLToPath } from 'node:url'

const repo = fileURLToPath(new URL('../../../', import.meta.url))
const tempRoot = join(repo, 'tmp')
await mkdir(tempRoot, { recursive: true })
const tmp = await mkdtemp(join(tempRoot, 'pi-d.'))
const root = join(tmp, 'work')
const auth = join(tmp, 'auth')
const config = join(tmp, 'cfg')
const socket = join(tmp, 's')
const bin = process.env.BANZI_PI_TEST_BIN ? resolve(process.env.BANZI_PI_TEST_BIN) : join(repo, 'target/debug/banzi')
const q = JSON.stringify
let daemon, link
let log = ''
let servedModel, searchResults
const provider = createServer(async (request, response) => {
  let body = ''
  for await (const chunk of request) body += chunk
  const { model, messages } = JSON.parse(body)
  servedModel = model
  const results = messages.filter(message => message.role === 'tool')
  const calls = [
    ['find', { pattern: 'AGENTS.md', path: root }],
    ['grep', { pattern: '保留规则', path: root, glob: 'AGENTS.md' }],
    ['memory_read', { block: 'team:demo', key: 'pi/guide' }],
    ['memory_propose', { block: 'team:demo', key: 'pi/result', operation: 'create',
      content: '# Pi 工具回显\n仅提交草稿', evidence: '本机离线联调的私有依据' }],
  ].map(([name, args], index) => ({ index, id: `search_${index}`, type: 'function',
    function: { name, arguments: q(args) } }))
  const answer = results.length ? { content: 'bundled-pi-ok' } : { tool_calls: calls }
  if (results.length) searchResults = results.map(message => message.content)
  response.writeHead(200, { 'content-type': 'text/event-stream' })
  for (const [delta, reason] of [[{ role: 'assistant', ...answer }, null], [{}, results.length ? 'stop' : 'tool_calls']]) {
    const chunk = { id: 'offline', object: 'chat.completion.chunk', created: 1, model: servedModel,
      choices: [{ index: 0, delta, finish_reason: reason }] }
    response.write(`data: ${q(chunk)}\n\n`)
  }
  // 常见的流式用量帧没有 choices。该轮两次请求共计非缓存输入 300、输出 30、缓存读取 15。
  const n = results.length ? 2 : 1
  const usage = { prompt_tokens: 105 * n, completion_tokens: 10 * n, total_tokens: 115 * n,
    prompt_tokens_details: { cached_tokens: 5 * n } }
  response.write('data: ' + q({ id: 'offline', object: 'chat.completion.chunk', created: 1, model, choices: [], usage }) + '\n\n')
  response.end('data: [DONE]\n\n')
})
async function until(label, callback, timeoutMs = 8_400) {
  const deadline = performance.now() + timeoutMs
  while (performance.now() < deadline) {
    const found = await callback()
    if (found) return found
    await new Promise(resolve => setTimeout(resolve, 35))
  }
  throw new Error(`等待真实 daemon 超时：${label}`)
}
try {
  await Promise.all([root, auth, join(config, 'teams')].map(path => mkdir(path, { recursive: true })))
  await new Promise(resolve => provider.listen(0, '127.0.0.1', resolve))
  await writeFile(join(auth, 'models.json'), q({ providers: { localtest: {
    baseUrl: `http://127.0.0.1:${provider.address().port}/v1`, api: 'openai-completions',
    apiKey: 'localtest', models: [{ id: 'packaged', contextWindow: 131072,
      cost: { input: 1, output: 2, cacheRead: 0.5, cacheWrite: 1 } }],
  } } }))
  const git = (...args) => execFileSync('git', args, { cwd: root, stdio: 'ignore' })
  git('init', '-b', 'main')
  git('config', 'user.name', 'Banzi Pi Test')
  git('config', 'user.email', 'banzi-pi@example.invalid')
  await writeFile(join(root, 'AGENTS.md'), '保留规则\n')
  git('add', 'AGENTS.md')
  git('commit', '-m', 'Initialize Pi verification repository')
  await writeFile(join(config, 'config.toml'), `
[gateway]
listen = "127.0.0.1:0"
socket = ${q(socket)}
[engines.pi]
adapter = "pi"
version = "0.76.0"
[engines.mock]
adapter = "external"
command = ${q(process.execPath)}
args = [${q(join(repo, 'adapters/banzi-pi/test/mock-agent.mjs'))}]
version = "0.76.0"
`)
  await writeFile(join(config, 'teams/demo.toml'), `
name = "demo"
repo.url = ${q(root)}
[superagent]
engine = "mock"
model = "offline/local"
options = { auth_home = ${q(auth)} }
[roots.src]
path = ${q(root)}
max_access = "read"
[[members]]
id = "dev"
engine = "mock"
description = "测试工作树"
env = { CHECK_OWNER = "dev-{ctx.member}" }
tools = ["deliver"]
hooks = ["verify"]
model = "offline/local"
mode = "default"
options = { auth_home = ${q(auth)} }
[[members]]
id = "packaged"
engine = "pi"
description = "验证内置运行环境"
session_policy = "per_assignment"
model = "localtest/packaged"
options = { auth_home = ${q(auth)} }
add_dirs = { src = "read" }
[[tools]]
name = "deliver"
description = "写入本次分派的交付文件"
program = "pi-delivery"
args = ["{args.value}"]
input_schema = { type = "object", properties = { value = { type = "string" } }, required = ["value"] }
workdir = "shared"
[[hooks]]
name = "verify"
trigger = "before_assignment_done"
program = "pi-delivery"
workdir = "shared"
output_format = "json"
`)
  const base = ['--config-dir', config, '--data-dir', join(tmp, 'data')]
  const checked = JSON.parse(execFileSync(bin, [...base, '--json', 'teams', 'check'], { encoding: 'utf8' }))
  assert(checked.ok, q(checked))
  await assert.rejects(access(join(tmp, 'data', 'runtime', 'pi')), { code: 'ENOENT' })
  const coldStart = performance.now()
  daemon = spawn(bin, [...base, 'serve'], {
    stdio: ['ignore', 'pipe', 'pipe'], env: { ...process.env, BANZI_LOG: 'info', PI_OFFLINE: '1', PI_CODING_AGENT_DIR: auth },
  })
  daemon.stdout.on('data', chunk => { log += chunk })
  daemon.stderr.on('data', chunk => { log += chunk })
  await until('冷缓存 daemon 本机 socket', () => {
    assert.equal(daemon.exitCode ?? daemon.signalCode, null, 'daemon 在开始监听前退出')
    return access(socket).then(() => true, () => false)
  }, 16 * 60_000)
  console.log(`真实 daemon 冷缓存启动 ${((performance.now() - coldStart) / 1000).toFixed(2)} 秒`)
  assert.match(log, /正在解包内置 Pi 运行包[\s\S]*内置 Pi 运行包已校验并发布[\s\S]*正在启动适配器/)
  link = createConnection(socket)
  const pending = new Map()
  let id = 0
  link.on('error', error => {
    for (const waiter of pending.values()) waiter.reject(error)
    pending.clear()
  })
  link.on('close', () => {
    for (const waiter of pending.values()) waiter.reject(new Error('daemon socket 已关闭'))
    pending.clear()
  })
  link.setTimeout(30_000, () => link.destroy(new Error('daemon socket 响应超时')))
  createInterface({ input: link }).on('line', line => {
    const frame = JSON.parse(line)
    const waiter = pending.get(frame.id)
    if (!waiter) return
    pending.delete(frame.id)
    if (frame.error) waiter.reject(new Error(q(frame.error)))
    else waiter.resolve(frame.result)
  })
  function rpc(method, params = {}) {
    const current = ++id
    return new Promise((resolve, reject) => {
      pending.set(current, { resolve, reject })
      link.write(q({ jsonrpc: '2.0', id: current, method, params }) + '\n')
    })
  }
  const prompt = (session, text) => rpc('sessions/prompt', { session, content: [{ type: 'text', text }] })
  const history = async session => (await rpc('sessions/history', { session })).entries.map(item => item.event)
  await rpc('hello', { protocol: 44, client: { name: 'pi-daemon-test', version: '1' } })
  const health = await rpc('teams/check')
  assert.deepEqual(health.teams[0].members.map(m => [m.id, m.session_policy]),
    [['dev', 'persistent'], ['packaged', 'per_assignment']])
  assert.equal(health.engines.pi.version, '0.76.0')
  assert.equal(health.engines.pi.ok, true)
  await access(join(tmp, 'data', 'runtime', 'pi', 'install.lock'))
  const preview = await rpc('memory/inbox_preview', { team: 'demo', items: [{ candidate: {
    block: 'team:demo', key: 'pi/guide', operation: 'create', content: '# Pi 操作说明\n本地验证正文', evidence: '用户维护',
  } }] })
  const published = await rpc('memory/inbox_archive', { team: 'demo', preview_token: preview.preview_token })
  assert(published.items[0].archived)
  const packaged = await rpc('sessions/create', { team: 'demo', member: 'packaged' })
  await prompt(packaged.id, '验证随 banzi 发布的 Pi，读取 @memory:team:demo/pi/guide ，将结果记入 pi/result 草稿。')
  await until('内置 Pi SDK 本地模型回显', async () => (await history(packaged.id))
    .some(event => event.type === 'assistant_delta' && event.text.includes('bundled-pi-ok')))
  const completion = await until('内置 Pi 本轮费用', async () => (await history(packaged.id))
    .find(event => event.type === 'turn_completed'))
  const usage = (await history(packaged.id)).find(event => event.type === 'usage_updated')
  for (const stats of [usage?.turn, usage?.total]) {
    assert.deepEqual([stats?.input_tokens, stats?.output_tokens, stats?.cache_read_tokens], [300, 30, 15])
    assert.equal(stats.context_window, 131072)
    assert(Math.abs(stats.cost_usd - 0.0003675) < 1e-12, q(stats))
    assert.equal(stats.reference_cost_usd, 0.0004515)
  }
  assert.equal(completion.cost_usd, usage.turn.cost_usd)
  assert.equal(completion.session_cost_usd, completion.cost_usd)
  assert.equal(completion.usage.reference_cost_usd, 0.0004515)
  assert.deepEqual(completion.session_usage, completion.usage)
  assert.equal(servedModel, 'packaged')
  assert.match(q(searchResults[0]), /AGENTS\.md/)
  assert.match(q(searchResults[1]), /保留规则/)
  assert.match(q(searchResults[2]), /本地验证正文/)
  assert.match(q(searchResults[3]), /proposal_id/)
  const refs = (await history(packaged.id)).filter(e => e.type === 'memory_reference' && e.key === 'pi/guide.md')
  for (const action of ['injected', 'read']) {
    assert(refs.some(row => row.action === action && row.coverage === 'full'
      && row.entry_version === published.items[0].entry_version), q(refs))
  }
  assert.equal((await rpc('memory/inbox_list', { team: 'demo' })).total, 1)
  await assert.rejects(rpc('memory/read', { team: 'demo', block: 'team:demo', key: 'pi/result' }))
  const direct = await rpc('sessions/create', { team: 'demo', member: 'dev' })
  assert(direct.capabilities.permission_requests)
  assert.equal(direct.settings.thinking, 'medium')
  assert.deepEqual(await readdir(direct.cwd), [])
  const settings = async () => (await rpc('sessions/get', { session: direct.id })).settings
  const db = new DatabaseSync(join(tmp, 'data', 'state.sqlite'), { readOnly: true })
  try {
    const query = db.prepare('SELECT setting_overrides FROM sessions WHERE id=?')
    const overrides = () => JSON.parse(query.get(Number(direct.id.slice(2))).setting_overrides)
    const set = (method, changes) => rpc(method, { session: direct.id, ...changes })
    assert.deepEqual(overrides(), {})
    await set('sessions/set_model', { model: 'plain' })
    assert.equal((await settings()).model, 'offline/plain')
    // 当前快照省略未设置项，用户覆盖记录保留显式清除。
    assert.equal((await settings()).thinking, undefined)
    assert.deepEqual(overrides(), { model: 'offline/plain', thinking: null })
    await set('sessions/set_thinking', { thinking: 'high' })
    assert.equal((await settings()).thinking, 'off')
    assert.equal(overrides().thinking, 'off')
    await set('sessions/set_model', { model: 'local' })
    await Promise.all([
      set('sessions/set_model', { model: 'plain' }),
      set('sessions/set_model', { model: 'offline/local' }),
    ])
    const actual = await settings()
    assert.equal(actual.model, 'offline/local')
    assert.deepEqual(overrides(), { model: actual.model, thinking: actual.thinking })
    await assert.rejects(set('sessions/set_model', { model: 'nonexistent' }))
    assert.deepEqual(await settings(), actual)
    assert.equal(overrides().model, 'offline/local')
  } finally {
    db.close()
  }
  await prompt(direct.id, 'permission')
  const ask = await until('直接对话请求', async () => (await rpc('attention/list')).find(item => item.kind === 'permission' && item.session === direct.id))
  await rpc('attention/answer', { id: ask.id, option: 'allow' })
  await until('直接对话回显', async () => (await history(direct.id)).some(event => event.type === 'assistant_delta' && event.text.includes('pi_perm_probe')))
  await rpc('sessions/close', { session: direct.id })
  const task = await rpc('tasks/create', { team: 'demo', prompt: 'offline Pi verification' })
  const lead = await until('superagent 会话', async () => (await rpc('tasks/get', { task: task.id })).task.superagent_session)
  await prompt(lead, 'tools')
  const tools = await until('superagent 工具表', async () => (await history(lead)).find(event => event.type === 'assistant_delta' && event.text.includes('assign_card')))
  for (const name of ['bash', 'edit', 'write', 'read', 'grep', 'find', 'ls']) assert(!tools.text.split(',').includes(name))
  for (const name of ['workspace_list', 'workspace_read']) assert(tools.text.split(',').includes(name))
  assert.equal(task.cycle, 1)
  assert(!tools.text.split(',').includes('deliver'))
  // 通过 Pi 的工具表显式调用项目程序，完成上报由编排器调用同一个入口验收。
  await rpc('teams/tool_write', { team: 'demo', path: 'pi-delivery', previous: '', executable: true, text: `#!/bin/sh
set -eu
test "$CHECK_OWNER" = dev-dev
test "$PWD" = "$BANZI_SHARED"
case "$BANZI_TRIGGER" in
  tool)
    test "$#" -eq 1
    printf %s "$1" > "$BANZI_ASSIGNMENT_ID.txt"
    echo pi_delivery_ok ;;
  before_assignment_done)
    test -s "$BANZI_ASSIGNMENT_ID.txt"
    printf '{"artifacts":["shared/%s.txt"]}' "$BANZI_ASSIGNMENT_ID" ;;
  *) exit 1 ;;
esac
` })
  const entry = join(task.task_dir, 'AGENTS.md')
  await rpc('tasks/assign', { task: task.id, expected_cycle: task.cycle, member: 'dev', brief: '准备工作目录' })
  const member = await until('工作树会话', async () => (await rpc('tasks/get', { task: task.id })).assignments.find(row => row.member === 'dev' && row.session))
  const { id: session, cwd } = await rpc('sessions/get', { session: member.session })
  assert.equal(cwd, join(task.task_dir, 'homes', 'dev'))
  await assert.rejects(access(join(cwd, 'AGENTS.md')), { code: 'ENOENT' })
  const rules = await readFile(entry, 'utf8')
  assert.match(rules, /main\/public\//)
  await until('成员首轮', async () => (await history(session)).some(event => event.type === 'assistant_delta'))
  await prompt(session, 'tool:write {"path":"result.txt","content":"Pi worktree"}')
  await until('工作树写入', async () => (await history(session)).some(event => event.type === 'tool_call_updated' && event.status === 'completed'))
  assert.equal(await readFile(join(cwd, 'result.txt'), 'utf8'), 'Pi worktree')
  await prompt(session, 'tool:write {"path":"@../../AGENTS.md","content":"replace"}')
  await until('规则保护', async () => (await history(session)).some(event => event.type === 'tool_call_updated' && event.status === 'declined'))
  assert.equal(await readFile(entry, 'utf8'), rules)
  assert.equal(await readFile(join(root, 'AGENTS.md'), 'utf8'), '保留规则\n')
  await prompt(session, 'tool:deliver ' + q({ value: 'Pi 交付 {ctx.member}' }))
  await until('项目工具结果送回原会话', async () => (await history(session))
    .some(event => event.type === 'user_message' && event.text.includes('pi_delivery_ok')))
  await until('工具结果轮次结束', async () => (await rpc('sessions/get', { session })).turn === 'idle')
  const artifact = 'shared/' + member.id + '.txt'
  assert.equal(await readFile(join(task.task_dir, artifact), 'utf8'), 'Pi 交付 {ctx.member}')
  await prompt(session, 'tool:report_task {"status":"done","summary":"Pi 工作区已验证"}')
  const reported = await until('成员上报', async () => (await rpc('tasks/get', { task: task.id })).assignments.find(row => row.id === member.id && row.state === 'done'))
  assert.deepEqual(reported.report.artifacts, [artifact])
  assert.deepEqual(reported.tool_requests.map(r => [r.tool, r.trigger, r.state]),
    [['deliver', null, 'done'], ['verify', 'before_assignment_done', 'done']])
  await until('成员结束轮次', async () => (await rpc('sessions/get', { session })).turn === 'idle')
  const ref = { task: task.id, expected_cycle: task.cycle }
  await rpc('tasks/finish', { ...ref, summary: '第一轮通过' })
  const done = await rpc('tasks/check_archive', { task: task.id })
  assert.equal(done.archive.error, null)
  const reopened = await rpc('tasks/reopen', ref)
  assert.equal(reopened.cycle, 2)
  assert.equal(reopened.superagent_session, null)
  const again = await rpc('tasks/prompt_member', { task: task.id, expected_cycle: 2, member: 'dev',
    idempotency_key: 'pi-cycle-2', content: [{type: 'text', text: 'history'}] })
  assert.notEqual(again.session, session)
  const fresh = await until('新会话上下文', async () => (await history(again.session))
    .find(event => event.type === 'assistant_delta' && event.text.includes('history')))
  assert.match(fresh.text, /【任务内用户对话】/)
  assert.doesNotMatch(fresh.text, /tool:write|准备工作目录|tool:report_task/)
  assert.equal((await rpc('sessions/get', {session: again.session})).cwd, cwd)
  assert.equal(await readFile(join(cwd, 'result.txt'), 'utf8'), 'Pi worktree')
  await until('第二轮次结束', async () => (await rpc('sessions/get', { session: again.session })).turn === 'idle')
  await rpc('tasks/finish', { task: task.id, expected_cycle: 2, summary: '第二轮通过' })
  const archived = await rpc('tasks/check_archive', {task: task.id})
  assert(!archived.archive.pending && !archived.archive.error)
  console.log('真实 daemon 验证通过，覆盖内置 Pi 本地对话、记忆注入与读取、按要求投稿、审批、带队人工具、分派、规则保护、项目工具、钩子验收、成员上报、两次工作和档案核对')
} catch (error) {
  console.error(log.slice(-6000))
  throw error
} finally {
  link?.destroy()
  if (daemon && daemon.exitCode === null && daemon.signalCode === null) {
    const event = new Promise(resolve => daemon.once('close', resolve))
    daemon.kill('SIGTERM')
    await event
  }
  await new Promise(resolve => provider.close(resolve))
  await rm(tmp, { recursive: true, force: true })
}
