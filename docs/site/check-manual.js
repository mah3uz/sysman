import { readFileSync } from 'node:fs'

const read = (p) => readFileSync(new URL(p, import.meta.url), 'utf8')
const fail = (what) => {
  console.error(`the manual and dist/sysmanctl.1 differ:\n${what.map((w) => `  ${w}`).join('\n')}`)
  process.exit(1)
}

// words of "sysmanctl assistants" that go with its change to only list and first; then this line goes too
const going = ['connect', 'update', 'check', '--yes']

const man = read('../../dist/sysmanctl.1').replaceAll('\\-', '-')
const commandPart = man.slice(man.indexOf('.SH COMMANDS'), man.indexOf('.SH OPTIONS'))
const entries = [...commandPart.matchAll(/^\.TP\n(.+)$/gm)].map((m) => m[1])
const commands = entries.map((line) => line.match(/^\\fB(\w+)\\fR/)[1])
const words = entries.flatMap((line) => [...line.matchAll(/\\fI([a-z]+)\\fR/g)].map((m) => m[1]))
const options = [...new Set(man.replace(/\\f[BIR]/g, ' ').match(/(?<![\w-])--[a-z][\w-]*/g))]
if (!commands.length || !options.length) fail(['no commands or options found in the man page'])

const page = read('./dist/manual.html')
const text = (html) => html.replace(/<[^>]+>/g, ' ').replaceAll('&quot;', '"').replaceAll('&gt;', '>').replaceAll('&amp;', '&')
const part = page.slice(page.indexOf('id="sysmanctl"'), page.indexOf('id="open-app"'))
const codes = [...part.matchAll(/<code[^>]*>(.*?)<\/code>/gs)].map((m) => text(m[1])).join('\n')
const inManual = (word) => new RegExp(`(?<![\\w-])${word}(?![\\w-])`).test(codes)

const missing = [...commands, ...words, ...options].filter((w) => !going.includes(w) && !inManual(w))
const unknown = (text(part).match(/(?<![\w-])--[a-z][\w-]*/g) ?? []).filter((o) => !options.includes(o))
const found = [...missing.map((w) => `not in the manual: ${w}`), ...unknown.map((o) => `not in the man page: ${o}`)]
if (found.length) fail([...new Set(found)])
console.log(`the manual has all ${commands.length} commands and ${options.length} options of sysmanctl`)
