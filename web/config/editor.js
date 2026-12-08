import { element, showFields, literal } from './fields.js'

const $ = (id) => document.getElementById(id)
const theme = $('theme')
const systemDark = matchMedia('(prefers-color-scheme: dark)')
try {
  const saved = localStorage.getItem('banzi.theme')
  if (saved === 'light' || saved === 'dark') theme.value = saved
} catch {
  /* 浏览器关闭存储时仍可在本页切换主题。 */
}
function applyTheme() {
  const selected = theme.value
  document.documentElement.dataset.theme =
    selected === 'system' ? (systemDark.matches ? 'dark' : 'light') : selected
  const canvas = getComputedStyle(document.documentElement).getPropertyValue('--canvas').trim()
  document.querySelector('meta[name="theme-color"]').content = canvas
}
applyTheme()
theme.onchange = () => {
  applyTheme()
  try {
    localStorage.setItem('banzi.theme', theme.value)
  } catch {
    /* 仅当前页生效。 */
  }
}
systemDark.addEventListener('change', applyTheme)

function showNavigation(open) {
  $('shell').classList.toggle('show-nav', open)
  $('open-nav').setAttribute('aria-expanded', String(open))
  requestAnimationFrame(() =>
    (open ? $('files').querySelector('[aria-current]') : $('open-nav'))?.focus(),
  )
}
$('open-nav').onclick = () => showNavigation(true)
$('close-nav').onclick = () => showNavigation(false)
function closeNavigation() {
  if ($('shell').classList.contains('show-nav')) showNavigation(false)
}
document.addEventListener('keydown', (event) => {
  if (event.key === 'Escape' && !$('new-dialog').open) closeNavigation()
})
const token = location.hash.slice(1)
const state = {
  file: 'config.toml',
  previous: null,
  text: '',
  data: {},
  changes: [],
  path: [],
  raw: false,
  dirty: false,
  index: { files: [], teams: [] },
  schemas: {},
  global: {},
  team: {},
  busy: false,
}
const typeOf = (file) =>
  file === 'config.toml'
    ? 'global'
    : file.startsWith('team-templates/')
      ? 'blueprint'
      : file.includes('.templates.d/')
        ? 'template'
        : 'team'
const typeNames = { global: '全局配置', team: '项目组', blueprint: '项目组模板', template: '任务模板' }
const stem = (file) => file.split('/').at(-1).slice(0, -5)
const fileLabel = (file) =>
  typeOf(file) === 'global'
    ? 'config.toml'
    : typeOf(file) === 'template'
      ? file.split('/')[1].slice(0, -12) + ' / ' + stem(file)
      : stem(file)
async function api(op, params = {}) {
  const res = await fetch('/api', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', Authorization: 'Bearer ' + token },
    body: JSON.stringify({ op, ...params }),
  })
  if (res.status === 403) throw Error('请使用终端打印的完整地址重新打开配置编辑器。')
  const value = await res.json()
  if (!res.ok) throw Error(value.error ?? '请求失败')
  return value
}
function message(text = '') {
  $('message').textContent = text
  $('message').hidden = !text
}
function validation(result) {
  const el = $('validation')
  el.hidden = !result
  if (result) {
    el.textContent = result.ok ? '磁盘配置检查通过。' : '磁盘配置需要修正\n' + result.errors.join('\n')
    el.classList.toggle('failed', !result.ok)
  }
}
async function work(fn) {
  if (state.busy) return
  state.busy = true
  const regions = document.querySelectorAll('#shell,dialog form')
  regions.forEach((el) => (el.inert = true))
  try {
    await fn()
  } catch (e) {
    if ($('new-dialog').open) $('new-error').textContent = e.message
    else message(e.message)
  } finally {
    state.busy = false
    regions.forEach((el) => (el.inert = false))
  }
}
function status() {
  $('status').textContent = state.dirty ? '有未保存修改' : state.previous === null ? '新文件' : '已保存'
  $('status').className = state.dirty
    ? 'badge warning'
    : state.previous === null
      ? 'badge brand'
      : 'badge success'
  $('save').disabled = !state.dirty && state.previous !== null
}
function dirty() {
  state.dirty = true
  status()
}
function canLeave() {
  return !state.dirty || window.confirm('放弃当前文件未保存的修改？')
}
function inputValid() {
  const bad = $('fields').querySelector(':invalid')
  if (bad) {
    bad.reportValidity()
    return false
  }
  return true
}
function choose(path) {
  if (!inputValid()) return
  state.path = path
  fields()
}
function change(path, value, raw) {
  let obj = state.data
  path.slice(0, -1).forEach((k, i) => {
    if (!Object.hasOwn(obj, k) || obj[k] == null) {
      Object.defineProperty(obj, k, {
        value: typeof path[i + 1] === 'number' ? [] : {},
        enumerable: true,
        writable: true,
        configurable: true,
      })
    }
    obj = obj[k]
  })
  const key = path.at(-1)
  if (raw === null) {
    if (Array.isArray(obj)) obj.splice(key, 1)
    else delete obj[key]
  } else Object.defineProperty(obj, key, { value, enumerable: true, writable: true, configurable: true })
  const last = state.changes.at(-1)
  if (raw !== null && last?.literal != null && JSON.stringify(last.path) === JSON.stringify(path))
    last.literal = raw
  else state.changes.push({ path: [...path], literal: raw })
  dirty()
}
function fields() {
  const type = typeOf(state.file),
    root = state.schemas[type === 'blueprint' ? 'team' : type]
  if (!root) return
  showFields($('fields'), {
    schema: root,
    data: state.data,
    path: state.path,
    choose,
    change,
    global: type === 'global' ? state.data : state.global,
    team: type === 'team' || type === 'blueprint' ? state.data : state.team,
  })
}
function tabs() {
  $('fields').hidden = state.raw
  $('raw').hidden = !state.raw
  $('raw-tab').setAttribute('aria-pressed', String(state.raw))
  $('form-tab').setAttribute('aria-pressed', String(!state.raw))
  if (state.raw) $('raw').value = state.text
  else fields()
}
function install(file, previous, doc, isDirty) {
  Object.assign(state, {
    file,
    previous,
    text: doc.text,
    data: doc.data ?? {},
    changes: [],
    path: [],
    raw: !!doc.error,
    dirty: isDirty,
  })
  $('title').textContent =
    typeOf(file) === 'global' ? '全局配置' : typeNames[typeOf(file)] + ' · ' + stem(file)
  $('path').textContent = file
  message(doc.error ?? '')
  validation(null)
  nav()
  status()
  tabs()
}
async function loadIndex() {
  state.index = await api('index')
  state.index.teams = Object.keys(state.index.team_files)
  $('directory').textContent = state.index.directory
  state.global = (await api('read', { file: 'config.toml' })).data ?? {}
}
async function openFile(file) {
  const doc = await api('read', { file })
  if (typeOf(file) === 'template') {
    const owner = file.split('/')[1].slice(0, -12)
    const teamFile = state.index.team_files?.[owner]
    state.team = teamFile ? ((await api('read', { file: teamFile })).data ?? {}) : {}
  }
  install(file, doc.exists ? doc.text : null, doc, false)
}
function nav() {
  const container = $('files')
  container.replaceChildren()
  const all = [...new Set([...state.index.files, state.file])]
  for (const kind of ['global', 'team', 'blueprint', 'template']) {
    const files = all.filter((f) => typeOf(f) === kind)
    if (!files.length) continue
    const group = element('div')
    group.className = 'sidebar-section stack'
    group.append(element('h2', typeNames[kind]))
    for (const file of files) {
      const b = element('button')
      b.className = 'nav-row'
      const label = element('span', fileLabel(file))
      label.className = 'file-label'
      b.append($('file-icon').content.cloneNode(true), label)
      b.title = file
      if (file === state.file) b.setAttribute('aria-current', 'page')
      b.onclick = () => {
        if (file === state.file) closeNavigation()
        else if (canLeave())
          work(async () => {
            await openFile(file)
            closeNavigation()
          })
      }
      group.append(b)
    }
    container.append(group)
  }
}
$('raw-tab').onclick = () =>
  work(async () => {
    if (state.raw || !inputValid()) return
    const doc = await api('render', { text: state.text, changes: state.changes })
    if (doc.error) throw Error(doc.error)
    state.text = doc.text
    state.changes = []
    state.raw = true
    tabs()
  })
$('form-tab').onclick = () =>
  work(async () => {
    if (!state.raw) return
    const doc = await api('render', { text: $('raw').value, changes: [] })
    if (doc.error) throw Error(doc.error)
    state.text = doc.text
    state.data = doc.data
    state.path = []
    state.raw = false
    message()
    tabs()
  })
$('raw').oninput = () => {
  state.text = $('raw').value
  dirty()
}
$('reread').onclick = () => {
  if (canLeave())
    work(async () => {
      await loadIndex()
      await openFile(state.file)
    })
}
$('check').onclick = () =>
  work(async () => {
    message()
    validation(await api('check'))
  })
$('save').onclick = () =>
  work(async () => {
    if (!state.raw && !inputValid()) return
    const doc = await api('save', {
      file: state.file,
      previous: state.previous,
      text: state.text,
      changes: state.changes,
    })
    const path = state.path,
      raw = state.raw
    install(state.file, doc.text, doc, false)
    state.path = path
    state.raw = raw
    tabs()
    validation(doc.check)
    await loadIndex()
    nav()
  })
window.addEventListener('beforeunload', (e) => {
  if (state.dirty) {
    e.preventDefault()
    e.returnValue = ''
  }
})
function newOptions() {
  const kind = $('kind').value,
    source = $('source'),
    parent = $('parent-team')
  $('source-label').hidden = kind === 'template'
  $('parent-label').hidden = kind !== 'template'
  $('template-title-label').hidden = kind !== 'template'
  parent.replaceChildren(...state.index.teams.map((n) => new Option(n, n)))
  source.replaceChildren(new Option('空白配置', ''))
  for (const f of state.index.files.filter((f) => ['team', 'blueprint'].includes(typeOf(f)))) {
    source.add(new Option(typeNames[typeOf(f)] + ' · ' + stem(f), f))
  }
  $('new-error').textContent =
    kind === 'template' && !state.index.teams.length
      ? '先创建并保存一个项目组，再为它创建任务模板。'
      : ''
  $('make').disabled = kind === 'template' && !state.index.teams.length
}
$('create').onclick = () => {
  $('new-form').reset()
  newOptions()
  $('new-dialog').showModal()
}
$('dismiss').onclick = () => $('new-dialog').close()
$('kind').onchange = newOptions
$('new-form').onsubmit = (e) => {
  e.preventDefault()
  const name = $('name').value.trim(),
    kind = $('kind').value
  if (!/^[\p{L}\p{N}_-]+$/u.test(name)) {
    $('new-error').textContent = '标识只能包含字母、数字、下划线或短横线。'
    return
  }
  const parent = $('parent-team').value
  const file =
    kind === 'template'
      ? 'teams/' + parent + '.templates.d/' + name + '.toml'
      : (kind === 'team' ? 'teams/' : 'team-templates/') + name + '.toml'
  if (state.index.files.includes(file) || (kind === 'team' && state.index.teams.includes(name))) {
    $('new-error').textContent = '该标识已存在。'
    return
  }
  if (!canLeave()) return
  work(async () => {
    let base = '',
      changes = []
    if (kind === 'template') {
      base =
        'id = ' +
        literal(name) +
        '\ntitle = ' +
        literal($('template-title').value.trim() || name) +
        '\nprompt = ""\n'
      const teamFile = state.index.team_files?.[parent]
      state.team = teamFile ? ((await api('read', { file: teamFile })).data ?? {}) : {}
    } else {
      const source = $('source').value
      if (source) {
        const doc = await api('read', { file: source })
        if (!doc.exists || doc.error) throw Error(doc.error ?? '来源文件已被移除')
        base = doc.text
        if (typeOf(source) === 'team') {
          const prefix = 'teams/' + doc.data.name + '.templates.d/'
          let i = doc.data.templates?.length ?? 0
          for (const f of state.index.files.filter((f) => f.startsWith(prefix))) {
            const tpl = await api('read', { file: f })
            if (!tpl.exists || tpl.error) throw Error(tpl.error ?? '任务模板已被移除')
            changes.push({ path: ['templates', i++], literal: literal(tpl.data) })
          }
        }
      }
      changes.push({ path: ['name'], literal: literal(name) })
    }
    const doc = await api('render', { text: base, changes })
    if (doc.error) throw Error(doc.error)
    $('new-dialog').close()
    install(file, null, doc, true)
    closeNavigation()
  })
}
work(async () => {
  state.schemas = await api('schema')
  await loadIndex()
  await openFile('config.toml')
})
