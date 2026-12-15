import type { Driver } from '../protocol/types'

export const drivers = [
  { value: 'me', label: '手动 (me)', help: '由你分派，带队人仅响应你的消息。' },
  { value: 'collab', label: '协作 (collab)', help: '带队人可自动派发，同时看到你的手动派发记录。' },
  { value: 'superagent', label: '托管 (superagent)', help: '由带队人派发当前可执行的卡片，你仍可随时接管。' },
] as const satisfies readonly { value: Driver; label: string; help: string }[]
