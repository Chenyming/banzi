import assert from 'node:assert/strict'
import { test } from 'node:test'
import { Compile } from 'typebox/compile'
import { actionFor, activeBuiltins, normalizeSchema, parseStart, parseOptions, resolvePiPath, thinking } from '../dist/normalize.js'

test('工具动作与 Pi 路径语义一致', () => {
  const root = '/work'
  for (const tool of ['grep', 'find', 'ls']) assert.deepEqual(actionFor(tool, {}, root), { kind: 'search' })
  assert.deepEqual(actionFor('read', { path: 'a.txt' }, root), { kind: 'read', paths: ['/work/a.txt'] })
  for (const tool of ['write', 'edit']) {
    assert.deepEqual(actionFor(tool, { path: '@AGENTS.md' }, root), { kind: 'edit', paths: ['/work/AGENTS.md'] })
    assert.deepEqual(actionFor(tool, { path: 'file:///safe/AGENTS.md' }, root), { kind: 'edit', paths: ['/safe/AGENTS.md'] })
  }
  assert.equal(resolvePiPath(root, '~/some\u00a0name', '/home/user'), '/home/user/some name')
  assert.deepEqual(actionFor('bash', { command: 'printf ok' }, root), { kind: 'execute', command: 'printf ok' })
  assert.deepEqual(actionFor('write', {}, root), { kind: 'other' })
  assert.deepEqual(actionFor('probe', {}, root, true), { kind: 'banzi_tool' })
  assert.deepEqual(actionFor('unknown', {}, root), { kind: 'other' })
})

test('会话限制优先于内置工具白名单与权限模式', () => {
  const spec = parseStart({ cwd: '/work', home: '/home', allow_tools: ['bash', 'edit', 'write', 'read', 'grep'],
    deny_tools: ['grep'], deny_actions: ['edit', 'delegate'] })
  assert.deepEqual(activeBuiltins(spec, 'default', true), ['read', 'bash'])
  assert.deepEqual(activeBuiltins(spec, 'read-only', true), ['read', 'bash'])
  assert.deepEqual(activeBuiltins(spec, 'default', false), ['read'])
  assert.deepEqual(activeBuiltins({ ...spec, deny_actions: ['edit', 'execute'] }, 'default', true), ['read'])
})

test('校验 options、thinking 和带局部引用的 JSON Schema', () => {
  assert.throws(() => parseOptions({ unknown: true }), { code: -32602 })
  assert.throws(() => parseOptions({ auto_retry: 'false' }), { code: -32602 })
  assert.throws(() => parseOptions({ builtin_tools: ['unknown'] }), { code: -32602 })
  assert.throws(() => thinking('invalid'), { code: -32602 })
  const schema = normalizeSchema({
    $schema: 'https://json-schema.org/draft/2020-12/schema',
    $defs: { Result: { anyOf: [{ type: 'string' }, { type: 'null' }] } },
    properties: { report: { $ref: '#/$defs/Result' } }, required: ['report'],
  })
  const check = Compile(schema)
  assert(check.Check({ report: 'ok' }))
  assert(check.Check({ report: null }))
  assert(!check.Check({ report: 123 }))
})
