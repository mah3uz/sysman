import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'
import tailwindcss from '@tailwindcss/vite'

const here = (p) => fileURLToPath(new URL(p, import.meta.url))
const installScript = here('../../dist/install.sh')
const cargoToml = readFileSync(here('../../Cargo.toml'), 'utf8')
const version = cargoToml.match(/^version = "(.+)"$/m)[1]

// dist/install.sh stays the only copy; the site serves it at /install.sh
function installSh() {
  const serve = (req, res, next) => {
    if (req.url?.split('?')[0] !== '/install.sh') return next()
    res.setHeader('Content-Type', 'text/plain; charset=utf-8')
    res.end(readFileSync(installScript))
  }
  return {
    name: 'install-sh',
    configureServer(server) {
      server.middlewares.use(serve)
    },
    configurePreviewServer(server) {
      server.middlewares.use(serve)
    },
    generateBundle() {
      this.emitFile({ type: 'asset', fileName: 'install.sh', source: readFileSync(installScript) })
    },
  }
}

// the workspace version, so a release deploys the site with its own number
function sysmanVersion() {
  return { name: 'sysman-version', transformIndexHtml: (html) => html.replaceAll('%SYSMAN_VERSION%', version) }
}

// what every page has in its head is written once, in head.html
function sharedHead() {
  const file = here('./head.html')
  return {
    name: 'shared-head',
    transformIndexHtml: { order: 'pre', handler: (html) => html.replace('<!--head-->', () => readFileSync(file, 'utf8')) },
  }
}

export default defineConfig({
  plugins: [vue(), tailwindcss(), installSh(), sharedHead(), sysmanVersion()],
  build: { rolldownOptions: { input: [here('./index.html'), here('./manual.html')] } },
  resolve: {
    alias: { '@repo': here('../..') },
  },
  // the logo and banner are imported from the repository's assets/ directory
  server: { fs: { allow: ['../..'] } },
})
