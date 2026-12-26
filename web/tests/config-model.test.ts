import { changeSkills, conflictingSkill, replaceSkill, modelQuery, newMember, projectRoles } from '../src/config/roles'
import assert from 'node:assert/strict'
import test from 'node:test'
import {
  configFile, configId, loadMemoryMounts,
  worktreePolicy, setPolicyChecked, POLICY_CATEGORIES,
  applyDraftBatch,
  copiedMemoryChanges,
  applyDraftEdit,
  fileLabel,
  tomlLiteral,
  typeOfFile,
} from '../src/config/model'

test('tomlLiteral serializes primitives, arrays, and nested tables', () => {
  assert.equal(tomlLiteral('hello'), '"hello"')
  assert.equal(tomlLiteral(42), '42')
  assert.equal(tomlLiteral(true), 'true')
  assert.equal(tomlLiteral(['a', 'b']), '["a", "b"]')
  assert.equal(
    tomlLiteral({ adapter: 'pi', args: ['--no-permissions'] }),
    '{"adapter" = "pi", "args" = ["--no-permissions"]}',
  )
  assert.throws(() => tomlLiteral(null))
  assert.throws(() => tomlLiteral(undefined))
  assert.throws(() => tomlLiteral(Number.NaN))
})

test('applyDraftEdit immutably updates nested paths and coalesces consecutive edits', () => {
  const initial = { engines: { pi: { adapter: 'pi' } } }
  const first = applyDraftEdit(initial, [], {
    path: ['engines', 'pi', 'version'],
    value: '0.7',
    literal: '"0.7"',
  })
  assert.equal((initial.engines.pi as Record<string, unknown>).version, undefined)
  const second = applyDraftEdit(first.data, first.changes, {
    path: ['engines', 'pi', 'version'],
    value: '0.76.0',
    literal: '"0.76.0"',
  })
  assert.equal(second.changes.length, 1)
  assert.equal(second.changes[0].literal, '"0.76.0"')

  const removed = applyDraftEdit(second.data, second.changes, {
    path: ['engines', 'pi', 'version'],
    value: undefined,
    literal: null,
  })
  assert.equal(removed.changes.length, 2)
  assert.equal(removed.changes[1].literal, null)
  assert.equal(
    Object.hasOwn((removed.data.engines as Record<string, Record<string, unknown>>).pi, 'version'),
    false,
  )
})

test('applyDraftBatch handles array push and splice in order', () => {
  const res = applyDraftBatch({}, [], [
    { path: ['members', 0], value: { id: 'a' }, literal: '{"id" = "a"}' },
    { path: ['members', 1], value: { id: 'b' }, literal: '{"id" = "b"}' },
    { path: ['members', 0], value: undefined, literal: null },
  ])
  assert.deepEqual(res.data.members, [{ id: 'b' }])
  assert.equal(res.changes.length, 3)
})

test('file classification and labels stay consistent', () => {
  assert.equal(typeOfFile('config.toml'), 'global')
  assert.equal(typeOfFile('teams/demo.toml'), 'team')
  assert.equal(typeOfFile('team-templates/base.toml'), 'blueprint')
  assert.equal(typeOfFile('teams/demo.templates.d/release.toml'), 'template')
  assert.equal(fileLabel('config.toml'), 'config.toml')
  assert.equal(fileLabel('teams/demo.toml'), 'demo')
  assert.equal(fileLabel('teams/demo.templates.d/release.toml'), 'demo / release')
})

test('项目组复制仅改写本组记忆与任务记录，保留顺序和显式空挂载', () => {
  const blocks = ['tasks:old', 'global', 'shared', 'team:old', 'team:other']
  assert.deepEqual(copiedMemoryChanges({ name: 'old', memory: { blocks } }, 'new'), [
    { path: ['memory', 'blocks', 0], literal: '"tasks:new"' },
    { path: ['memory', 'blocks', 3], literal: '"team:new"' },
  ])
  assert.deepEqual(copiedMemoryChanges({ name: 'old', memory: { blocks: [] } }, 'new'), [])
  assert.deepEqual(copiedMemoryChanges({ name: 'old' }, 'new'), [])
})

test('项目按位置定义角色，只有已保存且匹配的角色可传模型查询上下文', () => {
  const team = { name: 't', superagent: { engine: 'x' }, members: [{ id: 'dev', engine: 'p', options: { auth_home: '/local' } }], memory_curator: { engine: 'y' } }
  assert.deepEqual(projectRoles(team).map(r => r.id), ['superagent', 'dev', 'memory_curator'])
  assert.deepEqual(modelQuery('p', team, 'dev'), { engine_name: 'p', team: 't', member: 'dev' })
  assert.deepEqual(modelQuery('x', team, 'dev'), { engine_name: 'x' })
  assert.deepEqual(modelQuery('p', team, 'new'), { engine_name: 'p' })
  assert.deepEqual(modelQuery('p', {}, 'dev'), { engine_name: 'p' })
})

test('跨项目复制显式清除授权，副本不共享原定义', () => {
  const source = { id: 'dev', engine: 'p', description: '开发', system_prompt: 'hello', tools: ['build'],
    allow_delegate: true, skills: ['main/review'], add_dirs: { src: 'write' }, mcp: ['remote'],
    memory_blocks: ['team:other'], options: { auth_home: '/local' }, cache_env: { HOME: 'tmp' } }
  const role = projectRoles({ members: [source] })[1]
  const same = newMember('test', 'x', role)
  assert.deepEqual(same.add_dirs, { src: 'write' })
  assert.notEqual(same.add_dirs, source.add_dirs)
  assert.deepEqual(newMember('test', 'x', role, true), { id: 'test', display_name: 'test', engine: 'p',
    description: '开发', system_prompt: 'hello', memory_blocks: [], allow_delegate: false })
})

test('撤销启用同时移除预加载，不能为未启用技能启用预加载', () => {
  const role = projectRoles({ superagent: { skills: ['a/tool'], preload: ['a/tool'] } })[0]
  assert.deepEqual(changeSkills(role, 'a/tool', 'skills', false).map(edit => edit.value), [[], []])
  assert.deepEqual(changeSkills(role, 'b/tool', 'preload', true), [])
  assert.equal(conflictingSkill(['a/tool'], 'b/tool'), 'a/tool')
  assert.equal(conflictingSkill(['a/tool'], 'a/tool'), undefined)
  assert.deepEqual(replaceSkill(role, 'a/tool', 'b/tool').map(e => e.value), [['b/tool'], []])
  assert.deepEqual(replaceSkill(role, 'a/tool', 'a/tool'), [])
  assert.deepEqual(replaceSkill(role, 'other/name', 'b/tool'), [])
})

test('未索引、读取失败和损坏的项目组不影响其他组的挂载和独立管理员', async () => {
  const names = ['one', 'two', 'offline', 'invalid', 'changed']
  const team_files = Object.fromEntries(names.map(name => [name, `teams/${name}.toml`]))
  const files = [...Object.values(team_files), 'teams/broken.toml', 'teams/one.templates.d/demo.toml']
  const { blocks, errors } = await loadMemoryMounts({ team_files, files, version: '', directory: '' }, async file => {
    const name = fileLabel(file)
    if (name === 'offline') throw new Error('连接已断开')
    if (name === 'changed') return { text: '', error: 'TOML 无效' }
    return { text: '', data: { name, memory_curator: { agent: name }, memory: { blocks: name === 'invalid' ? 'bad' : ['work'] } } }
  })
  assert.deepEqual(blocks.work, ['one', 'two'])
  assert.deepEqual(errors.map(error => fileLabel(error.file)), ['broken', 'offline', 'invalid', 'changed'])
})

test('挂载统计区分内置默认、显式空数组和自定义块', async () => {
  const team_files = { one: 'teams/one.toml', two: 'teams/two.toml', three: 'teams/three.toml' }
  const { blocks, errors } = await loadMemoryMounts({ team_files, files: Object.values(team_files), version: '', directory: '' }, async file => {
    const name = fileLabel(file)
    return { text: '', data: { name, memory: name === 'one' ? {} : { blocks: name === 'two' ? [] : ['global', 'docs'] } } }
  })
  assert.deepEqual(errors, [])
  assert.deepEqual({ ...blocks }, { 'team:one': ['one'], 'tasks:one': ['one'], global: ['one', 'three'], docs: ['three'] })
})

test('工作树授权只在省略整张表时使用默认类别', () => {
  assert.equal(new Set(POLICY_CATEGORIES).size, 8)
  assert.deepEqual(worktreePolicy(undefined), {
    allow: ['read', 'search', 'edit', 'registered_commands'],
    ask: ['git push', 'network_write', 'delete_outside_workdir'],
  })
  assert.deepEqual(worktreePolicy({}), { allow: [], ask: [] })
  assert.deepEqual(worktreePolicy({ ask: ['read'] }), { allow: [], ask: ['read'] })
})

test('勾选授权分类不丢手写值，不联动另一组或修改默认数组', () => {
  const custom = worktreePolicy({ allow: ['custom', 'edit'], ask: ['edit'] })
  assert.deepEqual(setPolicyChecked(custom.allow, 'read', true), ['custom', 'edit', 'read'])
  assert.deepEqual(setPolicyChecked(custom.allow, 'edit', true), ['custom', 'edit'])
  assert.deepEqual(setPolicyChecked(custom.allow, 'edit', false), ['custom'])
  assert.deepEqual(setPolicyChecked(custom.ask, 'edit', false), [])
  assert.deepEqual(custom, { allow: ['custom', 'edit'], ask: ['edit'] })
})

test('配置导航按登记的项目名返回同一文件，只允许打开目录清单内的独立模板', () => {
  const template = 'teams/demo.templates.d/inspect.toml'
  const catalog = { team_files: { demo: 'teams/different.toml' }, files: ['config.toml', 'teams/different.toml', template, 'teams/damaged.toml'] }
  for (const file of catalog.files) {
    assert.equal(configFile(configId(file,catalog),catalog), file)
  }
  assert.equal(configId('teams/different.toml',catalog),'demo')
  assert.equal(configFile('@global',catalog),'config.toml')
  assert.equal(configFile('@file:unknown.toml',catalog),'')
  assert.equal(configFile('@file:../invalid.toml',catalog),'')
})
