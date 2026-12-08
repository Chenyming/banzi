import assert from 'node:assert/strict'
import test from 'node:test'
import {
  applyDraftBatch,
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
