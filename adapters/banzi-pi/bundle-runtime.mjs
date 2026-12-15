// 只合并 Pi SDK 以标准包入口加载的依赖。SDK 自身的动态模块和资源继续按原路径打包。
import { readFile } from 'node:fs/promises'
import { resolve } from 'node:path'
import { build } from 'esbuild'

const root = resolve(process.argv[2])
const out = resolve(process.argv[3])
const { packages } = JSON.parse(await readFile(new URL('./package-lock.json', import.meta.url)))
const packagesToBundle = []
for (const [dir, meta] of Object.entries(packages)) {
  if (!dir || meta.dev || meta.optional) continue
  const name = dir.split('node_modules/').at(-1)
  const source = resolve(root, dir)
  const destination = resolve(out, dir)
  if (name === 'typebox' || name === '@mistralai/mistralai') {
    const { exports } = JSON.parse(await readFile(resolve(source, 'package.json')))
    const extension = name === 'typebox' ? '.mjs' : '.js'
    const entryPoints = Object.entries(exports)
      .filter(([key, target]) => !key.includes('*') && typeof target === 'object')
      .map(([, target]) => target.import ?? target.default)
    await build({
      absWorkingDir: source, entryPoints, outdir: destination, outbase: source,
      outExtension: { '.js': extension }, platform: 'node', target: 'node22',
      format: 'esm', bundle: true, packages: 'external', splitting: true,
      chunkNames: 'chunks/[name]-[hash]',
    })
  } else if (name === 'openai' || name === '@anthropic-ai/sdk') {
    for (const [entry, format] of [['index.mjs', 'esm'], ['index.js', 'cjs']]) {
      await build({
        absWorkingDir: source, entryPoints: [entry], outfile: resolve(destination, entry),
        platform: 'node', target: 'node22', format, bundle: true, packages: 'external',
      })
    }
  } else {
    continue
  }
  packagesToBundle.push(dir)
}

process.stdout.write(JSON.stringify(packagesToBundle))
