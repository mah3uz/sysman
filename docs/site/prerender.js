import { readFileSync, rmSync, writeFileSync } from 'node:fs'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { build } from 'vite'

const here = (p) => fileURLToPath(new URL(p, import.meta.url))
const ssrDir = here('./dist-ssr/')
const slot = '<!--app-html-->'

await build({
  logLevel: 'warn',
  build: { ssr: here('./src/entry-server.js'), outDir: ssrDir, emptyOutDir: true },
})

const { pages, render } = await import(pathToFileURL(`${ssrDir}entry-server.js`).href)
for (const [name, page] of Object.entries(pages)) {
  const file = here(`./dist/${name}`)
  const html = readFileSync(file, 'utf8')
  if (!html.includes(slot)) throw new Error(`${file} has no ${slot} to fill`)
  const app = await render(page)
  // a function replacer, so a "$" in the page is never read as a replacement pattern
  writeFileSync(file, html.replace(slot, () => app))
  console.log(`pre-rendered dist/${name}`)
}
rmSync(ssrDir, { recursive: true })
