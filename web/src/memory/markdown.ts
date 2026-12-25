import type { Parent, Root, Text, Link } from 'mdast'

// 只对正文文本节点加导航。代码、原有链接保持 Markdown 语义；转义要按原始字节判断。
export function remarkMemory() {
  return (tree: Root, file: { value: unknown }) => {
    const text = String(file.value)
    function visit(parent: Parent) {
      if (parent.type === 'link' || parent.type === 'linkReference') return
      parent.children = parent.children.flatMap(node => {
        if ('children' in node) visit(node)
        if (node.type !== 'text' || !node.value.includes('@memory:')) return [node]
        const raw = text.slice(node.position?.start.offset, node.position?.end.offset)
        const parts: (Text | Link)[] = []
        let start = 0
        let at = 0
        const pattern = /@memory:(?:\{(?:\\[\\}]|[^\\}\r\n])*\}|[\p{L}\p{N}_.:/-]*)/gu
        for (const match of raw.matchAll(pattern)) {
          const index = node.value.indexOf('@memory:', at)
          if (index < 0) break
          at = index + 8
          if (match[0] === '@memory:') continue
          if ((raw.slice(0, match.index).match(/\\+$/)?.[0].length ?? 0) % 2) continue
          const label = match[0].replace(/\\([\\}])/g, '$1')
          if (!node.value.startsWith(label, index)) continue
          if (index > start) parts.push({ type: 'text', value: node.value.slice(start, index) })
          parts.push({ type: 'link', url: '#memory', data: { hProperties: { 'data-memory': match[0] } },
            children: [{ type: 'text', value: label }] })
          start = index + label.length
          at = start
        }
        if (!parts.length) return [node]
        if (start < node.value.length) parts.push({ type: 'text', value: node.value.slice(start) })
        return parts
      })
    }
    visit(tree)
  }
}
