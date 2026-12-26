import assert from 'node:assert/strict'
import test from 'node:test'
import { globalErrorTarget, teamErrorTarget } from '../src/config/error-target'

test('基础配置按路径定位，无法识别的全局错误仍计入基础与服务', () => {
  for (const [path, label] of [
    ['gateway.listen', '监听地址'], ['auth.claude_home', 'Claude 凭据目录'],
    ['notify.ntfy_url', '通知地址'], ['records.raw_retention_days', '原始记录保留天数'],
  ]) {
    assert.deepEqual(globalErrorTarget(path + ' 格式不正确'), { page: 'basic', label })
  }
  assert.equal(globalErrorTarget('对外地址必须有主机名').label, '对外地址')
  assert.equal(globalErrorTarget('config.toml: 未知配置项').page, 'basic')
  assert.equal(globalErrorTarget('memory_cache').page, 'basic')
})

test('定位使用完整配置键，短名称、字段名和被引用的对象不会抢占目标', () => {
  for (const [path, page, name] of [
    ['[engines.pi-test]', 'engines', 'pi-test'],
    ['memory.blocks.notes.access', 'memory', 'notes'],
    ['[skill_sources.a]', 'skills', 'a'],
    ['mcp."pi.dev".command', 'mcp', 'pi.dev'],
  ]) {
    assert.deepEqual(globalErrorTarget(path + ' 无效'), { page, name })
  }
  assert.equal(globalErrorTarget('policies.worktree.allow').page, 'limits')
  assert.equal(globalErrorTarget('max_turns 和 max_cards 必须大于零').page, 'limits')
})

test('后端中文错误归属到发出引用的条目', () => {
  assert.deepEqual(teamErrorTarget('角色 reviewer 引用了不存在的引擎 pi'), { page: 'members', name: 'reviewer' })
  assert.deepEqual(teamErrorTarget('角色 superagent 引用了不存在的引擎 a'), { page: 'members', name: 'superagent' })
  assert.deepEqual(teamErrorTarget('memory_curator.engine 无效'), { page: 'members', name: 'memory_curator' })
  assert.deepEqual(globalErrorTarget('技能来源 common 缺少 url 或 branch'), { page: 'skills', name: 'common' })
  assert.deepEqual(globalErrorTarget('记忆块 shared: Git 分支名无效'), { page: 'memory', name: 'shared' })
  assert.deepEqual(teamErrorTarget('demo · 成员 reviewer 引用了不存在的 引擎 a'), { page: 'members', name: 'reviewer' })
  assert.deepEqual(teamErrorTarget('roots.project.path'), { page: 'roots', name: 'project' })
})

test('项目组数组用从零开始的下标定位，带引号的数字和目录键仍按名称匹配', () => {
  assert.deepEqual(teamErrorTarget('members[0].engine'), { page: 'members', index: 0, label: '引擎' })
  assert.deepEqual(teamErrorTarget('tools[2].program'), { page: 'tools', index: 2, label: '执行程序' })
  assert.deepEqual(teamErrorTarget('hooks[1].trigger'), { page: 'tools', index: 1, program: 'hooks', label: '触发时机' })
  assert.deepEqual(teamErrorTarget('templates[1].title'), { page: 'templates', index: 1, label: '模板标题' })
  assert.deepEqual(teamErrorTarget('members["0"].engine'), { page: 'members', name: '0' })
  assert.deepEqual(teamErrorTarget('roots[0].path'), { page: 'roots', name: '0' })
  assert.equal(teamErrorTarget('成员 0 引用了不存在的 引擎 a')?.name, '0')
})

test('无效成员 ID 使用原始值定位，不将 ID 或值内的配置路径视为目标', () => {
  for (const id of ['bad id', '', ':', ' tools[0].name ', 'a/b']) {
    assert.deepEqual(teamErrorTarget('demo · 成员 ID 无效:' + id), { page: 'members', name: id, label: '成员 ID' })
  }
})

test('项目配置校验定位外部目录或需要核对工作目录的工具', () => {
  assert.deepEqual(teamErrorTarget('roots.src.max_access'), { page: 'roots', name: 'src' })
  assert.deepEqual(teamErrorTarget('tools[1].workdir'), { page: 'tools', index: 1, label: '命令工作目录' })
  assert.deepEqual(teamErrorTarget('工具 build 的 workdir 必须为 home、shared 或已登记的可写 root:<名>'),
    { page: 'tools', name: 'build', label: '命令工作目录' })
})
