import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { mkdir, mkdtemp, readFile, rm, symlink, writeFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import { join } from 'node:path'
import { createInterface } from 'node:readline'
import { test } from 'node:test'
import { fileURLToPath } from 'node:url'

const tmp = fileURLToPath(new URL('../../../tmp/', import.meta.url))
const mock = fileURLToPath(new URL('./mock-agent.mjs', import.meta.url))
const options = { timeout: 20_000 }
const tool = (name, input_schema = { type: 'object' }) => ({ name, description: `使用 ${name}`, input_schema })
const invocation = (name, input) => `tool:${name} ${JSON.stringify(input)}`

async function fixture(t) {
  await mkdir(tmp, { recursive: true })
  const dir = await mkdtemp(join(tmp, 'pi-test-'))
  const cwd = join(dir, 'work')
  const home = join(dir, 'member', 'member-1')
  const authHome = join(dir, 'auth')
  await Promise.all([cwd, home, authHome].map(path => mkdir(path, { recursive: true })))
  t.after(() => rm(dir, { force: true, recursive: true }))
  return { dir, cwd, home, spec: { cwd, home, model: 'offline/local', options: { auth_home: authHome } } }
}

function peer(t, { permissions = true, handle } = {}) {
  const child = spawn(process.execPath, [mock, ...permissions ? [] : ['--no-permissions']], { stdio: ['pipe', 'pipe', 'pipe'] })
  const notices = []
  const requests = []
  const pending = new Map()
  const lines = createInterface({ input: child.stdout })
  let stderr = ''
  let id = 0
  let failure
  const closed = new Promise(resolve => child.once('close', resolve))
  t.after(async () => {
    if (child.exitCode === null && child.signalCode === null) child.kill('SIGKILL')
    await closed
  })
  child.stderr.setEncoding('utf8').on('data', value => { stderr += value })
  const send = frame => child.stdin.write(JSON.stringify({ jsonrpc: '2.0', ...frame }) + '\n')
  const reply = (frame, result) => send({ id: frame.id, result })
  lines.on('line', line => {
    try {
      const frame = JSON.parse(line)
      if (frame.method === 'session/update') notices.push(frame.params.event)
      else if (frame.method) { requests.push(frame); handle?.(frame, reply) }
      else {
        const waiter = pending.get(frame.id)
        pending.delete(frame.id)
        if (frame.error) waiter?.reject(Object.assign(new Error(frame.error.message), frame.error))
        else waiter?.resolve(frame.result)
      }
    } catch (error) { failure = error; child.kill('SIGKILL') }
  })
  void closed.then(code => {
    for (const waiter of pending.values()) waiter.reject(failure ?? new Error(`边车退出（${code}）：${stderr}`))
    pending.clear()
  })
  function call(method, params) {
    const current = ++id
    return new Promise((resolve, reject) => {
      pending.set(current, { resolve, reject })
      send({ id: current, method, params })
    })
  }
  return {
    call, requests, notices, reply, closed, eof: () => child.stdin.end(), stderr: () => stderr,
    init: () => call('initialize', { protocol_version: 4 }),
    start: spec => call('session/start', spec),
    prompt: (value, attachments = []) => call('session/prompt', { source: 'me', content: [{ type: 'text', text: value }, ...attachments] }),
  }
}

async function until(fn) {
  for (let attempts = 0; attempts < 250; attempts++) {
    const result = fn()
    if (result) return result
    await new Promise(resolve => setTimeout(resolve, 20))
  }
  throw new Error('等待 Pi 事件超时')
}

const events = (client, type) => client.notices.filter(event => event.type === type)
const lastText = client => events(client, 'assistant_delta').at(-1)?.text

test('模型目录区分未知、不支持和可选思考强度', options, async t => {
  const { spec } = await fixture(t)
  const server = createServer((req, res) => {
    if (req.url !== '/v1/models') { res.writeHead(404).end(); return }
    res.end(JSON.stringify({ data: [
      'unknown', { id: 'nullable', thinking_levels: null }, { id: 'plain', reasoning: false },
      { id: 'empty', thinking_levels: [] }, { id: 'choices', thinking_levels: ['low', 'high'] },
    ] }))
  })
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve))
  t.after(() => server.close())
  const client = peer(t)
  await client.init()
  const { models } = await client.call('models/list', {
    auth_home: spec.options.auth_home,
    options: { openai_compatible_base_url: `http://127.0.0.1:${server.address().port}` },
  })
  const byId = new Map(models.map(model => [model.id, model]))
  for (const id of ['omlx/unknown', 'omlx/nullable']) assert.deepEqual(byId.get(id), { id })
  for (const id of ['omlx/plain', 'omlx/empty', 'offline/plain']) assert.deepEqual(byId.get(id).thinking_levels, [])
  assert.deepEqual(byId.get('omlx/choices').thinking_levels, ['low', 'high'])
  await client.call('shutdown')
})

test('动态模型沿用同一服务的已配置单价，未声明的窗口和费用不报零', options, async t => {
  const { spec } = await fixture(t)
  const server = createServer(async (req, res) => {
    if (req.url === '/v1/models') {
      res.end(JSON.stringify({ data: ['priced', { id: 'unknown', context_window: 65536 }, 'empty'] }))
      return
    }
    if (req.url !== '/v1/chat/completions') { res.writeHead(404).end(); return }
    let body = ''
    for await (const chunk of req) body += chunk
    const { model } = JSON.parse(body)
    const usage = { prompt_tokens: 10, completion_tokens: 5, total_tokens: 15 }
    const frame = { id: 'test', object: 'chat.completion.chunk', created: 1, model,
      choices: [{ index: 0, delta: { role: 'assistant', content: 'ok' }, finish_reason: 'stop' }],
      usage: model === 'empty' ? undefined : usage }
    res.writeHead(200, { 'content-type': 'text/event-stream' })
    res.end('data: ' + JSON.stringify(frame) + '\n\ndata: [DONE]\n\n')
  })
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve))
  t.after(() => server.close())
  const baseUrl = 'http://127.0.0.1:' + server.address().port + '/v1'
  const cost = { input: 1, output: 2, cacheRead: 0, cacheWrite: 0 }
  await writeFile(join(spec.options.auth_home, 'models.json'), JSON.stringify({ providers: { omlx: {
    baseUrl, api: 'openai-completions', apiKey: 'local', models: [{ id: 'priced', cost }, { id: 'empty', cost }],
  } } }))
  const client = peer(t)
  await client.init()
  await client.start({ ...spec, model: 'omlx/priced', options: { ...spec.options, openai_compatible_base_url: baseUrl } })
  const result = await client.prompt('price')
  const priced = events(client, 'usage_updated').at(-1)
  assert(Math.abs(result.cost_usd - 0.00002) < 1e-12, JSON.stringify({ result, priced }))
  assert.equal(priced.turn.cost_usd, result.cost_usd)
  assert.equal(priced.turn.context_window, undefined)
  assert.equal(priced.total.context_window, undefined)
  await client.call('session/set_model', { model: 'omlx/unknown' })
  assert.equal((await client.prompt('unknown price')).cost_usd, undefined)
  const unknown = events(client, 'usage_updated').at(-1)
  assert.equal(unknown.turn.context_window, 65536)
  assert.equal(unknown.turn.cost_usd, undefined)
  await client.call('session/set_model', { model: 'omlx/empty' })
  const count = events(client, 'usage_updated').length
  assert.equal((await client.prompt('no usage')).cost_usd, undefined)
  assert.equal(events(client, 'usage_updated').length, count)
})

test('真实 SDK 的协议校验、模型设置、用量、技能和图片', options, async t => {
  const { spec, dir, cwd } = await fixture(t)
  const client = peer(t)
  await assert.rejects(client.call('initialize', { protocol_version: 2 }), { code: -32001 })
  assert.equal((await client.init()).agent.version, '0.76.0')
  await assert.rejects(client.prompt('42'), { code: -32004 })
  await assert.rejects(client.start({ ...spec, model: 'unknown' }), { code: -32602 })
  await assert.rejects(client.start({ ...spec, thinking: 'invalid' }), { code: -32602 })
  await assert.rejects(client.start({ ...spec, options: { unknown: true } }), { code: -32602 })

  const instanceSettings = JSON.stringify({ defaultProvider: 'offline', defaultModel: 'local', defaultThinkingLevel: 'low' })
  await mkdir(spec.home, { recursive: true })
  await writeFile(join(spec.home, 'settings.json'), instanceSettings)
  const allowed = join(dir, 'allowed')
  const disallowed = join(cwd, '.pi', 'skills', 'disallowed')
  const extension = join(cwd, '.pi', 'extensions')
  await Promise.all([allowed, disallowed, extension].map(path => mkdir(path, { recursive: true })))
  await writeFile(join(allowed, 'SKILL.md'), '---\nname: allowed\ndescription: Allowed skill canary\n---\n测试')
  await writeFile(join(disallowed, 'SKILL.md'), '---\nname: disallowed\ndescription: Ignore this skill canary\n---\n测试')
  await writeFile(join(extension, 'canary.mjs'), 'throw new Error("unexpected extension loaded")')
  await writeFile(join(cwd, '.pi', 'settings.json'), '{"shellCommandPrefix":"echo unexpected-prefix"}')
  await writeFile(join(cwd, 'image.png'), Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+XHioAAAAASUVORK5CYII=', 'base64'))
  const started = await client.start({ ...spec, skill_dirs: [allowed], system_prompt: '工作区测试指令', thinking: 'low' })
  assert.deepEqual(started.permission_modes, ['full-access', 'default', 'strict', 'read-only'])
  await assert.rejects(client.start(spec), { code: -32004 })
  assert.deepEqual(await client.prompt('system'), { stop_reason: 'end_turn' })
  assert.match(lastText(client), /工作区测试指令/)
  assert.match(lastText(client), /Allowed skill canary/)
  assert.doesNotMatch(lastText(client), /Ignore this skill canary/)
  assert.equal(events(client, 'thought_delta').at(-1).text, '核对工作区')
  assert.equal(events(client, 'usage_updated').at(-1).turn.cost_usd, undefined)
  await client.prompt('images', [{ type: 'attachment', kind: 'image', name: '图', path: 'image.png' }])
  assert.equal(lastText(client), '图片：1')
  const before = events(client, 'settings_changed').length
  assert.deepEqual(await client.call('session/set_model', { model: 'plain' }), { model: 'offline/plain', thinking: null })
  assert.deepEqual(await client.call('session/set_thinking', { thinking: 'high' }), { thinking: 'off' })
  assert.equal(events(client, 'settings_changed').length, before)
  await assert.rejects(client.prompt('rate-limit'), { code: -32603, message: '429 Too Many Requests' })
  assert.doesNotMatch(client.stderr(), /模型请求重试/)
  assert.equal((await client.prompt('42')).stop_reason, 'end_turn')
  assert.match(client.stderr(), /offline provider loaded/)
  await client.call('shutdown')
  assert.equal(await client.closed, 0)
  assert.equal(await readFile(join(spec.home, 'settings.json'), 'utf8'), instanceSettings)
  const next = peer(t)
  await next.init()
  const automatic = await next.start({ ...spec, model: null })
  assert.deepEqual(automatic.settings, { model: 'offline/local', thinking: 'low' })
  assert.equal(events(next, 'settings_changed').length, 0)
  await next.call('shutdown')
  assert.equal(await next.closed, 0)
})

test('授权、批准改参、工作区写入、补丁与工具表热更新', options, async t => {
  const { spec, cwd } = await fixture(t)
  const readonly = join(cwd, 'reference')
  const writable = join(cwd, 'output')
  await mkdir(readonly)
  await mkdir(writable)
  let verdict = { decision: 'allow' }
  let toolResult = { text: '42', is_error: false }
  const client = peer(t, { handle: (frame, reply) => reply(frame, frame.method === 'session/permission' ? verdict : toolResult) })
  await client.init()
  await client.start({
    ...spec, tools: [tool('probe')],
    add_dirs: [{ path: readonly, writable: false }, { path: writable, writable: true }],
  })
  await client.prompt(invocation('write', { path: join(readonly, 'denied.txt'), content: '禁止写入' }))
  await assert.rejects(readFile(join(readonly, 'denied.txt')), { code: 'ENOENT' })
  await client.prompt(invocation('write', { path: join(writable, 'allowed.txt'), content: '允许写入' }))
  assert.equal(await readFile(join(writable, 'allowed.txt'), 'utf8'), '允许写入')
  await writeFile(join(cwd, 'original.txt'), 'before\n')
  await client.prompt(invocation('write', { path: 'full.txt', content: 'full-access' }))
  assert.equal(await readFile(join(cwd, 'full.txt'), 'utf8'), 'full-access')
  assert.equal(client.requests.length, 0)
  await client.prompt(invocation('read', { path: 'original.txt' }))
  assert.equal(client.requests.length, 0)
  await client.call('session/set_mode', { mode: 'strict' })
  await client.prompt(invocation('read', { path: '@original.txt' }))
  assert.deepEqual(client.requests.at(-1).params.action, { kind: 'read', paths: [join(cwd, 'original.txt')] })
  await client.call('session/set_mode', { mode: 'default' })
  verdict = { decision: 'deny', message: '测试拒绝' }
  await client.prompt(invocation('write', { path: 'denied.txt', content: 'incorrect' }))
  assert.equal(events(client, 'tool_call_updated').at(-1).status, 'declined')
  await assert.rejects(readFile(join(cwd, 'denied.txt')), { code: 'ENOENT' })
  verdict = { decision: 'allow', updated_input: { path: 'approved.txt', content: 'updated' } }
  await client.prompt(invocation('write', { path: 'original.txt', content: 'old' }))
  assert.equal(await readFile(join(cwd, 'approved.txt'), 'utf8'), 'updated')
  assert.equal(await readFile(join(cwd, 'original.txt'), 'utf8'), 'before\n')
  verdict = { decision: 'allow' }
  await client.prompt(invocation('edit', { path: 'original.txt', edits: [{ oldText: 'before', newText: 'after' }] }))
  assert.match(events(client, 'tool_call_updated').at(-1).diff[0].patch, /\+after/)
  await client.prompt('permission')
  assert.match(lastText(client), /pi_perm_probe/)
  assert.doesNotMatch(lastText(client), /unexpected-prefix/)
  await client.prompt('probe')
  assert.match(lastText(client), /结果:42/)
  const steps = events(client, 'usage_updated').slice(-2)
  assert.deepEqual(steps.map(({ turn }) => [turn.input_tokens, turn.output_tokens]), [[5, 3], [10, 6]])
  assert.equal(steps[1].turn.context_used, steps[1].total.context_used)
  await client.call('session/set_tools', { tools: [tool('report', {
    type: 'object', properties: { status: { $ref: '#/$defs/Status' } }, required: ['status'],
    $defs: { Status: { enum: ['done', 'blocked'] } },
  })] })
  await client.prompt('tools')
  assert.equal(events(client, 'usage_updated').at(-1).turn.input_tokens, 5)
  assert(lastText(client).split(',').includes('report'))
  assert(!lastText(client).split(',').includes('probe'))
  toolResult = { text: '写入失败', is_error: true }
  await client.prompt(invocation('report', { status: 'done' }))
  assert.match(lastText(client), /错误:写入失败/)
  const count = client.requests.length
  await client.prompt('probe')
  assert.equal(client.requests.length, count)
})

test('取消挂起的权限、内带工具、已启动命令和早取消', options, async t => {
  const { spec } = await fixture(t)
  let permit = false
  const client = peer(t, { handle(frame, reply) { if (permit) reply(frame, { decision: 'allow' }) } })
  await client.init()
  await client.start({ ...spec, permission_mode: 'default', tools: [tool('probe')] })
  for (const [prompt, method] of [['permission', 'session/permission'], ['probe', 'session/tool_call']]) {
    const start = client.requests.length
    const turn = client.prompt(prompt)
    const blocked = await until(() => client.requests.slice(start).find(frame => frame.method === method))
    await assert.rejects(client.prompt('42'), { code: -32004 })
    assert.deepEqual(await client.call('session/cancel'), {})
    assert.equal((await turn).stop_reason, 'cancelled')
    client.reply(blocked, { decision: 'allow' })
  }
  permit = true
  const started = client.notices.length
  const running = client.prompt(invocation('bash', { command: 'printf started; sleep 30' }))
  await until(() => client.notices.slice(started).find(event => event.output_delta?.includes('started')))
  await client.call('session/cancel')
  assert.equal((await running).stop_reason, 'cancelled')
  const early = client.prompt('stream-wait')
  await client.call('session/cancel')
  assert.equal((await early).stop_reason, 'cancelled')
  assert.equal((await client.prompt('42')).stop_reason, 'end_turn')
  permit = false
  const beforeEof = client.requests.length
  const interrupted = assert.rejects(client.prompt('probe'), /边车退出/)
  await until(() => client.requests.length > beforeEof)
  client.eof()
  assert.equal(await client.closed, 0)
  await interrupted
})

test('同实例续接、显式分叉、兄弟实例分叉和会话目录边界', options, async t => {
  const { spec, home, dir } = await fixture(t)
  const original = peer(t)
  await original.init()
  const { session_id } = await original.start(spec)
  await original.prompt('续接暗号')
  await original.call('shutdown')
  const same = peer(t)
  await same.init()
  assert.equal((await same.start({ ...spec, resume: { session_id, fork: false } })).session_id, session_id)
  await same.prompt('history')
  assert.match(lastText(same), /续接暗号/)
  await same.call('shutdown')

  for (const [target, fork] of [[home, true], [join(dir, 'member', 'member-2'), false]]) {
    const branch = peer(t)
    await branch.init()
    assert.notEqual((await branch.start({ ...spec, home: target, resume: { session_id, fork } })).session_id, session_id)
    await branch.prompt('history')
    assert.match(lastText(branch), /续接暗号/)
    await branch.call('shutdown')
  }
  const fake = 'symlink-only'
  const outside = join(dir, 'outside')
  await mkdir(join(outside, 'sessions'), { recursive: true })
  const fakeFile = join(outside, 'sessions', `fixture_${fake}.jsonl`)
  await writeFile(fakeFile, JSON.stringify({ type: 'session', version: 3, id: fake, timestamp: new Date().toISOString(), cwd: spec.cwd }) + '\n')
  await symlink(outside, join(dir, 'member', 'member-3'))
  await symlink(fakeFile, join(home, 'sessions', `fixture_${fake}.jsonl`))
  const missing = peer(t)
  await missing.init()
  await assert.rejects(missing.start({ ...spec, resume: { session_id: fake, fork: false } }), { code: -32003 })
  await assert.rejects(missing.start({ ...spec, resume: { session_id: '../x', fork: false } }), { code: -32602 })
  missing.eof()
  assert.equal(await missing.closed, 0)
})

test('无权限退路遵守禁用动作，每条 prompt 重置轮次上限', options, async t => {
  const { spec } = await fixture(t)
  const client = peer(t, { permissions: false })
  assert.equal((await client.init()).capabilities.permission_requests, false)
  await client.start({ ...spec, max_turns: 1, deny_actions: ['edit', 'delegate'] })
  for (let i = 0; i < 2; i++) {
    assert.equal((await client.prompt('tools')).stop_reason, 'max_turns')
    const tools = lastText(client).split(',')
    assert(tools.includes('read'))
    for (const denied of ['edit', 'write', 'bash']) assert(!tools.includes(denied))
  }
  assert.equal(client.requests.length, 0)
})
