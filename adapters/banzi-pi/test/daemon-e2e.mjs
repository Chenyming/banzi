import assert from 'node:assert/strict'
import { spawn, execFileSync } from 'node:child_process'
import { access, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { createConnection } from 'node:net'
import { join, resolve } from 'node:path'
import { createInterface } from 'node:readline'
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
async function until(label, callback) {
  for (let n = 0; n < 240; n++) {
    const found = await callback()
    if (found) return found
    await new Promise(resolve => setTimeout(resolve, 35))
  }
  throw new Error(`等待真实 daemon 超时：${label}`)
}
try {
  await Promise.all([root, auth, join(config, 'teams')].map(path => mkdir(path, { recursive: true })))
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
adapter = "external"
command = ${q(process.execPath)}
args = [${q(join(repo, 'adapters/banzi-pi/test/mock-agent.mjs'))}]
version = "0.76.0"
[agents.manager]
engine = "pi"
model = "offline/local"
options = { auth_home = ${q(auth)} }
[agents.developer]
engine = "pi"
description = "测试工作树"
model = "offline/local"
mode = "default"
options = { auth_home = ${q(auth)} }
[superagent]
agent = "manager"
`)
  await writeFile(join(config, 'teams/demo.toml'), `
name = "demo"
[roots.src]
path = ${q(root)}
max_access = "write"
[[members]]
id = "dev"
agent = "developer"
workdir = "src"
mode = "worktree"
`)
  const base = ['--config-dir', config, '--data-dir', join(tmp, 'data')]
  const checked = JSON.parse(execFileSync(bin, [...base, '--json', 'teams', 'check'], { encoding: 'utf8' }))
  assert(checked.ok, q(checked))
  daemon = spawn(bin, [...base, 'serve'], { stdio: ['ignore', 'pipe', 'pipe'] })
  daemon.stdout.on('data', chunk => { log += chunk })
  daemon.stderr.on('data', chunk => { log += chunk })
  await until('本机 socket', () => access(socket).then(() => true, () => false))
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
  link.setTimeout(10_000, () => link.destroy(new Error('daemon socket 响应超时')))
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
  await rpc('hello', { protocol: 11, client: { name: 'pi-daemon-test', version: '1' } })
  const direct = await rpc('sessions/create', { team: 'demo', member: 'dev' })
  assert(direct.capabilities.permission_requests)
  const settings = async () => (await rpc('sessions/get', { session: direct.id })).settings
  await rpc('sessions/set_model', { session: direct.id, model: 'plain' })
  await until('Pi 模型全名', async () => (await settings()).model === 'offline/plain')
  await rpc('sessions/set_thinking', { session: direct.id, thinking: 'high' })
  await until('Pi 模型实际思考强度', async () => (await settings()).thinking === 'off')
  await prompt(direct.id, 'permission')
  const ask = await until('直接对话请求', async () => (await rpc('attention/list')).find(item => item.kind === 'permission' && item.session === direct.id))
  await rpc('attention/answer', { id: ask.id, option: 'allow' })
  await until('直接对话回显', async () => (await history(direct.id)).some(event => event.type === 'assistant_delta' && event.text.includes('pi_perm_probe')))
  const task = await rpc('tasks/create', { team: 'demo', prompt: 'offline Pi verification', plan_approval: false })
  const lead = await until('superagent 会话', async () => (await rpc('tasks/get', { task: task.id })).task.superagent_session)
  await prompt(lead, 'tools')
  const tools = await until('superagent 工具表', async () => (await history(lead)).find(event => event.type === 'assistant_delta' && event.text.includes('assign')))
  for (const name of ['bash', 'edit', 'write']) assert(!tools.text.split(',').includes(name))
  await prompt(lead, 'tool:assign {"member":"dev","brief":"准备工作树"}')
  const member = await until('工作树会话', async () => (await rpc('tasks/get', { task: task.id })).assignments.find(row => row.member === 'dev' && row.session))
  const { id: session, cwd } = await rpc('sessions/get', { session: member.session })
  await until('成员首轮', async () => (await history(session)).some(event => event.type === 'assistant_delta'))
  await prompt(session, 'tool:write {"path":"result.txt","content":"Pi worktree"}')
  await until('工作树写入', async () => (await history(session)).some(event => event.type === 'tool_call_updated' && event.status === 'completed'))
  assert.equal(await readFile(join(cwd, 'result.txt'), 'utf8'), 'Pi worktree')
  await prompt(session, 'tool:write {"path":"@AGENTS.md","content":"replace"}')
  await until('规则保护', async () => (await history(session)).some(event => event.type === 'tool_call_updated' && event.status === 'declined'))
  assert.equal(await readFile(join(cwd, 'AGENTS.md'), 'utf8'), '保留规则\n')
  await prompt(session, 'tool:report {"status":"done","summary":"Pi 工作区已验证"}')
  await until('成员上报', async () => (await rpc('tasks/get', { task: task.id })).assignments.some(row => row.id === member.id && row.state === 'done'))
  console.log('真实 daemon 验证通过：直接对话审批、superagent 工具限制与分派、工作树写入、规则保护、成员上报')
} catch (error) {
  console.error(log.slice(-6000))
  throw error
} finally {
  link?.destroy()
  if (daemon && daemon.exitCode === null) {
    const event = new Promise(resolve => daemon.once('close', resolve))
    daemon.kill('SIGTERM')
    await event
  }
  await rm(tmp, { recursive: true, force: true })
}
