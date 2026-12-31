// Makes every app picture of the site from a computer that does not exist, off-screen.
// npm run shots [-- name ...]     SYSMAN_APP=<a debug build of sysman>, SHOTS_KEEP=<folder for the PNG files>
import { spawn, spawnSync } from 'node:child_process'
import { chmodSync, copyFileSync, existsSync, globSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { homedir, tmpdir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { bus } from './bus.js'
import { collector } from './collector.js'
import { etc, home, installed, journal, machineId, proc, sys } from './files.js'
import { hours } from './machine.js'

const here = (p) => fileURLToPath(new URL(p, import.meta.url))
const repo = here('../../..').replace(/\/$/, '')
const app = resolve(process.env.SYSMAN_APP ?? `${repo}/target/debug/sysman`)
// a debug build reads its made-up cases from the checkout it was built in
const built = resolve(dirname(app), '../..')
// and its icons from the folders the assets crate was built from
const icons = [`${homedir()}/.cargo/registry/src/*/gpui-kit-assets-*`, `${built}/target/debug/build/gpui-kit-assets-*/out`].flatMap((g) => globSync(g))
const out = here('../public/shots/')

const TREE = { SYSMAN_DEV_TAB: 'Disk Map', SYSMAN_DEV_DISKMAP_ROOT: '/home', SYSMAN_DEV_DISKMAP_TREE: '/home/alex/home.tsv' }
const ASK = { SYSMAN_DEV_ASK: 'no sound since the update', SYSMAN_DEV_CAUSE: 'no_sound_because_the_sound_service_stopped_with_an_error' }
const shots = {
  ask: { env: { ...ASK, SYSMAN_DEV_HELP: 'answer' } },
  assistant: { env: { ...ASK, SYSMAN_DEV_HELP: 'before' } },
  popup: { env: { ...ASK, SYSMAN_DEV_HELP: 'answer' }, args: ['ask'], size: [560, 600] },
  access: { env: { SYSMAN_DEV_TAB: 'Dashboard', SYSMAN_DEV_SETTINGS: 'Access', SYSMAN_DEV_SEES: 'all' }, crop: [284, 17, 714, 604] },
  dashboard: { env: { SYSMAN_DEV_TAB: 'Dashboard' } },
  services: { env: { SYSMAN_DEV_TAB: 'Services', SYSMAN_DEV_SERVICE: 'backup.service' } },
  logs: { env: { SYSMAN_DEV_TAB: 'Logs', SYSMAN_DEV_LOGS_DEMO: '1' } },
  security: { env: { SYSMAN_DEV_TAB: 'Security', SYSMAN_DEV_SECURITY: 'server', SYSMAN_DEV_CHECKS: 'server', SYSMAN_DEV_LOGS_DEMO: '1', SYSMAN_DEV_DRIVE: 'click,979,74' } },
  diskmap: { env: TREE },
  freespace: { env: { SYSMAN_DEV_TAB: 'Free Up Space', SYSMAN_DEV_FREE_SPACE: 'list' } },
  processes: { env: { SYSMAN_DEV_TAB: 'Processes', SYSMAN_DEV_SELECT: 'cupsd' } },
  connections: { env: { SYSMAN_DEV_TAB: 'Connections' } },
  explorer: { env: { SYSMAN_DEV_TAB: 'Explorer', SYSMAN_DEV_EXPLORER_PROC: 'blender' } },
  cases: { env: { SYSMAN_DEV_TAB: 'Cases', SYSMAN_DEV_DRIVE: 'click,160,115' } },
  gpu: { env: { SYSMAN_DEV_TAB: 'GPU' } },
  energy: { env: { SYSMAN_DEV_TAB: 'Energy' } },
  hardware: { env: { SYSMAN_DEV_TAB: 'Hardware' } },
}

const say = (text) => console.error(text)
for (const tool of ['bwrap', 'cage', 'grim', 'magick', 'gcc', 'wayland-scanner', 'pkg-config']) {
  if (spawnSync('sh', ['-c', `command -v ${tool}`]).status !== 0) throw new Error(`${tool} is needed for the pictures`)
}
if (!existsSync(app)) throw new Error(`no app at ${app}; build it with: cargo build -p sysman`)

const work = mkdtempSync(join(tmpdir(), 'sysman-shots-'))
const at = (...p) => join(work, ...p)

/// Sets the size and scale of the headless screen, which cage has no option for.
function buildScale() {
  const xml = globSync(`${homedir()}/.cargo/registry/src/*/wayland-protocols-wlr-*/wlr-protocols/unstable/wlr-output-management-unstable-v1.xml`).at(-1)
  if (!xml) throw new Error('wlr-output-management-unstable-v1.xml is not in the cargo registry; build sysman first')
  const run = (cmd, args) => {
    const done = spawnSync(cmd, args, { encoding: 'utf8' })
    if (done.status !== 0) throw new Error(`${cmd}: ${done.stderr}`)
    return done.stdout.trim().split(/\s+/)
  }
  run('wayland-scanner', ['client-header', xml, at('wlr-output-management-unstable-v1-client-protocol.h')])
  run('wayland-scanner', ['private-code', xml, at('proto.c')])
  run('gcc', ['-O2', '-w', `-I${work}`, '-o', at('scale'), here('./scale.c'), at('proto.c'), ...run('pkg-config', ['--cflags', '--libs', 'wayland-client'])])
}

function sandbox(name, theme, env) {
  const own = at('homes', `${name}-${theme}`)
  mkdirSync(own, { recursive: true })
  spawnSync('cp', ['-a', '--reflink=auto', `${at('home')}/.`, own])
  mkdirSync(join(own, '.config/sysman'), { recursive: true })
  writeFileSync(join(own, '.config/sysman/ui.toml'), `"display.appearance" = "${theme}"\n"app.first_look" = "closed"\n"app.network_owners" = "/home/alex/owners.tsv"\n`)
  const nodes = globSync('/dev/{dri,nvidia*}').flatMap((n) => ['--dev-bind', n, n])
  const set = { HOME: '/home/alex', XDG_CONFIG_HOME: '/home/alex/.config', XDG_DATA_HOME: '/home/alex/.local/share', XDG_CACHE_HOME: '/home/alex/.cache', XDG_STATE_HOME: '/home/alex/.local/state', USER: 'alex', PATH: '/usr/bin', LANG: 'C.UTF-8', TZ: `<LOC>${hours < 0 ? '+' : '-'}${Math.abs(hours)}`, XDG_RUNTIME_DIR: '/run/user/1000', WAYLAND_DISPLAY: 'wayland-0', XDG_CURRENT_DESKTOP: 'GNOME', DBUS_SYSTEM_BUS_ADDRESS: 'unix:path=/run/pictures/system', DBUS_SESSION_BUS_ADDRESS: 'unix:path=/run/pictures/user', ...env }
  return [
    '--unshare-all', '--die-with-parent', '--new-session', '--uid', '1000', '--gid', '1000', '--hostname', 'workstation', '--clearenv',
    '--ro-bind', '/usr', '/usr', '--symlink', 'usr/bin', '/bin', '--symlink', 'usr/bin', '/sbin', '--symlink', 'usr/lib', '/lib', ...(existsSync('/usr/lib64') || existsSync('/lib64') ? ['--symlink', 'usr/lib', '/lib64'] : []),
    '--ro-bind', at('units/system'), '/usr/lib/systemd/system', '--ro-bind', at('units/user'), '/usr/lib/systemd/user', '--ro-bind', at('pacman'), '/var/lib/pacman/local',
    '--ro-bind', at('etc'), '/etc', '--ro-bind', at('units/etc'), '/etc/systemd/system', '--ro-bind', '/etc/fonts', '/etc/fonts', '--ro-bind', '/etc/ld.so.cache', '/etc/ld.so.cache',
    '--proc', '/mnt/proc', '--ro-bind', at('proc'), '/proc', '--ro-bind', '/sys', '/mnt/sys', '--ro-bind', at('sys'), '/sys',
    '--dev', '/dev', ...nodes, '--tmpfs', '/tmp', '--ro-bind', at('journal'), '/var/log/journal', '--dir', '/run/systemd/system',
    '--bind', own, '/home/alex', '--dir', '/run/user/1000', '--ro-bind', at('sockets'), '/run/pictures', '--symlink', '/run/pictures/sysman.sock', '/run/user/1000/sysman.sock',
    '--ro-bind', `${built}/crates/data/src/cause/cases`, `${built}/crates/data/src/cause/cases`, ...icons.flatMap((d) => ['--ro-bind', d, d]), '--ro-bind', app, '/opt/sysman',
    ...Object.entries(set).flatMap(([k, v]) => ['--setenv', k, v]),
  ]
}

const sleep = (ms) => new Promise((done) => setTimeout(done, ms))
const ended = (child) => new Promise((done) => (child.exitCode === null && child.signalCode === null ? child.once('exit', done) : done()))

async function shoot(name, theme) {
  const { env, args = [], size = [1280, 720], crop = [0, 0, ...size], wait = 9 } = shots[name]
  const run = mkdtempSync(at('run-'))
  chmodSync(run, 0o700)
  const png = at(`${name}-${theme}.png`)
  const log = at(`${name}-${theme}.log`)
  const quote = (words) => words.map((w) => `'${String(w).replaceAll("'", `'\\''`)}'`).join(' ')
  const script = `printf %s "$WAYLAND_DISPLAY" > ${quote([join(run, 'display')])}
${quote([at('scale'), size[0] * 2, size[1] * 2, 2])} || exit 1
exec bwrap ${quote(sandbox(name, theme, env))} --ro-bind "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" /run/user/1000/wayland-0 /opt/sysman ${quote(args)} 2> ${quote([log])}`
  const screen = spawn('cage', ['--', 'sh', '-c', script], {
    env: { PATH: process.env.PATH, HOME: work, XDG_CONFIG_HOME: at('config'), XDG_DATA_HOME: at('data'), XDG_CACHE_HOME: at('cache'), XDG_STATE_HOME: at('state'), XDG_RUNTIME_DIR: run, WLR_BACKENDS: 'headless', WLR_LIBINPUT_NO_DEVICES: '1', WLR_HEADLESS_OUTPUTS: '1' }, stdio: 'ignore',
  })
  try {
    for (let i = 0; i < 100 && !existsSync(join(run, 'display')); i++) await sleep(100)
    await sleep(wait * 1000)
    const display = readFileSync(join(run, 'display'), 'utf8')
    const grim = spawn('grim', ['-l', '0', png], { env: { PATH: process.env.PATH, XDG_RUNTIME_DIR: run, WAYLAND_DISPLAY: display }, stdio: 'inherit' })
    await ended(grim)
    if (grim.exitCode !== 0) throw new Error(`${name} (${theme}): no picture; ${existsSync(log) ? readFileSync(log, 'utf8') : ''}`)
  } finally {
    screen.kill()
    await Promise.race([ended(screen), sleep(3000).then(() => screen.kill('SIGKILL'))])
  }
  const file = theme === 'light' ? `${name}-light` : name
  const webp = (to, ...how) => {
    const done = spawnSync('magick', [png, '-strip', '-crop', `${crop[2] * 2}x${crop[3] * 2}+${crop[0] * 2}+${crop[1] * 2}`, '+repage', ...how, '-define', 'webp:method=6', join(out, to)], { encoding: 'utf8' })
    if (done.status !== 0) throw new Error(done.stderr)
  }
  webp(`${file}@2x.webp`, '-quality', '82')
  webp(`${file}.webp`, '-filter', 'Lanczos', '-resize', '50%', '-quality', '86')
  if (crop[2] === 1280) webp(`${file}-640.webp`, '-filter', 'Lanczos', '-resize', '640x', '-quality', '84')
  if (process.env.SHOTS_KEEP) copyFileSync(png, join(process.env.SHOTS_KEEP, `${file}.png`))
  say(`${file}`)
}

const asked = process.argv.slice(2)
const names = asked.length ? asked : Object.keys(shots)
for (const n of names) if (!shots[n]) throw new Error(`no picture ${n}; there are ${Object.keys(shots).join(', ')}`)
const servers = []
try {
  for (const d of ['proc', 'sys', 'etc', 'home', 'journal', 'sockets', 'homes']) mkdirSync(at(d))
  for (const d of ['fonts', 'systemd/system']) mkdirSync(at('etc', d), { recursive: true })
  if (process.env.SHOTS_KEEP) mkdirSync(process.env.SHOTS_KEEP, { recursive: true })
  mkdirSync(out, { recursive: true })
  buildScale()
  proc(at('proc'))
  sys(at('sys'))
  etc(at('etc'))
  installed(at('units'), at('pacman'))
  writeFileSync(at('etc/ld.so.cache'), '')
  home(at('home'), repo)
  journal(at('journal', machineId, 'system.journal'))
  servers.push(collector(at('sockets/sysman.sock')), bus('system', at('sockets/system')), bus('user', at('sockets/user')))
  const queue = names.flatMap((n) => ['dark', 'light'].map((t) => [n, t]))
  // each is a program that draws on the graphics processor, so only a few at a time
  await Promise.all(Array.from({ length: 3 }, async () => {
    for (let next; (next = queue.shift()); ) await shoot(...next)
  }))
} finally {
  servers.forEach((s) => s.close())
  if (process.env.SHOTS_KEEP) for (const f of readdirSync(work).filter((f) => f.endsWith('.log'))) copyFileSync(at(f), join(process.env.SHOTS_KEEP, f))
  rmSync(work, { recursive: true, force: true })
}
process.exit(0)
