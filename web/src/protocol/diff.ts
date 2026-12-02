import type { Assignment } from './types'

export interface DiffLine {
  key: number
  kind: 'add' | 'remove' | 'context' | 'meta'
  text: string
  before?: number
  after?: number
}

export interface DiffFile { path: string; lines: DiffLine[]; added: number; removed: number }

export function assignmentDiffSelection<T extends Pick<Assignment, 'id' | 'branch' | 'mode'>>(assignments: T[], requested?: string) {
  const byBranch = new Map(assignments.filter(item => item.branch || item.mode === 'direct')
    .map(item => [item.branch ?? item.id, item]))
  const eligible = [...byBranch.values()]
  const original = assignments.find(item => item.id === requested)
  const selected = (original && byBranch.get(original.branch ?? original.id)) ?? eligible[0]
  return { eligible, selected }
}

export function gitPath(value: string) {
  if (value.startsWith('"')) {
    const escaped = value.slice(1, value.lastIndexOf('"'))
    const bytes = [...escaped.matchAll(/\\([0-7]{3}|.)|([^\\])/gs)].flatMap(match => {
      if (match[2]) return [...new TextEncoder().encode(match[2])]
      if (match[1].length === 3) return [parseInt(match[1], 8)]
      return Array.from(new TextEncoder().encode(({ n: '\n', t: '\t', r: '\r' } as Record<string, string>)[match[1]] ?? match[1]))
    })
    value = new TextDecoder().decode(Uint8Array.from(bytes))
  }
  return value.replace(/^[ab]\//, '')
}

export function parseDiff(diff: string, fallback = '改动') {
  const files: DiffFile[] = []
  let active: DiffFile | undefined
  let before = 0
  let after = 0
  let inHunk = false
  for (const [index, raw] of diff.split('\n').entries()) {
    if (raw.startsWith('diff --git ')) {
      const paths = raw.slice(11).match(/"(?:[^"\\]|\\.)*"|\S+/g) ?? []
      active = { path: gitPath(paths.at(-1) ?? fallback), lines: [], added: 0, removed: 0 }
      files.push(active)
      inHunk = false
      continue
    }
    if (!active && raw) {
      active = { path: fallback, lines: [], added: 0, removed: 0 }
      files.push(active)
    }
    if (!active || !raw) continue
    const hunk = raw.match(/^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/)
    if (hunk) {
      before = Number(hunk[1])
      after = Number(hunk[2])
      inHunk = true
    }
    if (!inHunk && (raw.startsWith('+++ ') || raw.startsWith('rename to '))) {
      const path = raw.slice(raw.startsWith('+++ ') ? 4 : 10).split('\t')[0]
      if (path !== '/dev/null') active.path = raw.startsWith('+++ ') ? gitPath(path) : path
    }
    const key = index
    if (inHunk && raw[0] === '+') {
      active.lines.push({ key, kind: 'add', text: raw.slice(1), after: after++ })
      active.added++
    } else if (inHunk && raw[0] === '-') {
      active.lines.push({ key, kind: 'remove', text: raw.slice(1), before: before++ })
      active.removed++
    } else if (inHunk && raw[0] === ' ') {
      active.lines.push({ key, kind: 'context', text: raw.slice(1), before: before++, after: after++ })
    } else {
      active.lines.push({ key, kind: 'meta', text: raw })
    }
  }
  return files
}

export function diffGroups(lines: DiffLine[]) {
  const groups: DiffLine[][] = []
  for (const line of lines) {
    const group = groups.at(-1)
    const category = (kind: DiffLine['kind']) => kind === 'add' || kind === 'remove' ? 'change' : kind
    if (group && category(group[0].kind) === category(line.kind)) group.push(line)
    else groups.push([line])
  }
  return groups
}
