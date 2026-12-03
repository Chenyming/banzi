#!/usr/bin/env node
import { serve } from './bridge.js'

const args = process.argv.slice(2)
if (args.length > 1 || (args.length === 1 && args[0] !== '--no-permissions')) {
  console.error('用法：banzi-pi [--no-permissions]')
  process.exitCode = 2
} else {
  await serve(args.length === 0)
}
