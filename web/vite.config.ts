import { resolve } from 'node:path'
import tailwindcss from '@tailwindcss/vite'
import { defineConfig } from 'vite'

const proxy = {
  '/ws': { target: process.env.BANZI_WS_TARGET ?? 'ws://127.0.0.1:8765', ws: true },
}

export default defineConfig({
  plugins: [tailwindcss()],
  server: { host: '127.0.0.1', proxy },
  preview: { host: '127.0.0.1', proxy },
  build: {
    rollupOptions: {
      input: {
        main: resolve(import.meta.dirname, 'index.html'),
        config: resolve(import.meta.dirname, 'config.html'),
      },
      output: {
        manualChunks(id) {
          if (id.includes('/node_modules/highlight.js/')) return 'syntax'
          if (/\/node_modules\/(?:react|react-dom|scheduler)\//.test(id)) return 'react'
        },
      },
    },
  },
})
