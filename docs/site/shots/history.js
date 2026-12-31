// history.db as a collector of before packed readings wrote it: plain rows, which sysman still reads.
import { readFileSync } from 'node:fs'
import { DatabaseSync } from 'node:sqlite'
import { backups, boot, bootId, hourOf, now, owners, process, processes, sample, uids } from './machine.js'

const HOUR = 3600
const escape = (key) => key.replaceAll('~', '~0').replaceAll('/', '~1')

function flatten(v, path, out) {
  if (typeof v === 'number') out.push([path, v])
  else if (Array.isArray(v)) {
    if (v.every((x) => typeof x === 'number')) v.forEach((x, i) => out.push([`${path}/${i}`, x]))
  } else if (v && typeof v === 'object') for (const [k, x] of Object.entries(v)) flatten(x, `${path}/${escape(k)}`, out)
}

function schema(repo) {
  const text = readFileSync(`${repo}/crates/schema/src/db.rs`, 'utf8')
  const of = (name) => text.match(new RegExp(`pub const ${name}: &str = "([^"]*)"`))[1]
  const added = [...text.match(/ADDED_COLUMNS[^=]*=([^;]*);/)[1].matchAll(/\("(\w+)", "(\w+)", "(\w+)"\)/g)]
  return [of('SCHEMA'), of('PLAIN'), ...added.map(([, t, c, k]) => `ALTER TABLE ${t} ADD COLUMN ${c} ${k};`), of('AFTER_ADDED')].join('\n')
}

const packages = (n, list) => ({ n, data: { changes: list.map(([name, old, fresh]) => ({ action: 'upgraded', name, old, new: fresh })) } })
const events = [
  ...backups.slice(-2).map((t) => [t + 212, 'unit_failed', 'backup.service', 'backup.service failed (exit-code)', { unit: 'backup.service', result: 'exit-code' }]),
  [now - 19 * HOUR, 'alert', 'disk_space:/mnt/backup:1', '/mnt/backup is almost full', { rule: 'disk_space', entity: '/mnt/backup', severity: 'critical', value: 99.7, threshold: 90, ended: null, body: '5.4 GB left of 2.0 TB.' }],
  [now - 41 * 60, 'crash', 'firefox', 'firefox crashed (SIGSEGV)', { comm: 'firefox', exe: '/usr/lib/firefox/firefox', signal: 'SIGSEGV', count: 1 }],
  [boot - 700, 'packages', 'p1', '14 packages upgraded', packages(14, [['mesa', '26.2.1', '26.2.2'], ['firefox', '145.0', '145.0.1'], ['linux', '6.17.1', '6.17.2']]).data],
  [now - 30 * HOUR, 'packages', 'p2', '3 packages upgraded, 1 installed', packages(3, [['gimp', '3.0.6', '3.0.8']]).data],
  [boot, 'boot', bootId, 'Booted', {}],
  [boot - 60, 'boot_end', 'before', 'Shut down', { clean: true, certainty: 'clean' }],
]

function past(db) {
  const program = db.prepare('INSERT INTO programs VALUES (?, ?, ?)')
  const unit = db.prepare('INSERT INTO units VALUES (?, ?)')
  const owner = db.prepare('INSERT INTO conn_owners VALUES (?, ?, ?, ?)')
  const add = (table) => db.prepare(`INSERT INTO ${table} VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT DO UPDATE SET count = count + excluded.count, rx = rx + excluded.rx, tx = tx + excluded.tx`)
  const tables = [[add('conn_1m'), 60, 86400], [add('conn_hourly'), 3600, 7 * 86400]]
  const bytes = (a) => Buffer.from(a.includes(':') ? [0x20, 1, 0x0d, 0xb8, 0, +a.split(':')[2], 0, 0, 0, 0, 0, 0, 0, 0, 0, +a.split(':').at(-1)] : a.split('.').map(Number))
  const web = [12, 17, 23, 31, 44, 58, 77, 90, 140, 171, 188, 201].map((n) => `192.0.2.${n}`)
  const plan = [
    ['firefox', web, 443, 2.4e6, 0.7], ['rhythmbox', ['198.51.100.21'], 8000, 2.2e6, 0.35], ['thunderbird', ['203.0.113.25'], 993, 9e4, 0.4], ['syncthing', ['192.168.1.40', '192.168.1.41'], 22000, 1.1e6, 0.6], ['systemd-resolve', ['192.168.1.1'], 53, 900, 1],
  ]
  plan.forEach(([comm, remotes, port, size, share], i) => {
    const p = processes.find((p) => p.comm === comm)
    program.run(i + 1, p.exe, comm)
    unit.run(i + 1, p.cgroup.split('/').at(-1))
    owner.run(i + 1, uids[p.user], i + 1, i + 1)
    for (let t = Math.floor(now / 300) * 300 - 7 * 86400, n = i * 977; t < now - 60; t += 300) {
      n = Math.imul(n + 0x6d2b79f5, 0x5bd1e995) >>> 0
      const hour = hourOf(t)
      if ((n % 1000) / 1000 > share * (hour > 8 && hour < 23 ? 1 : port === 53 || port === 22000 ? 0.6 : 0)) continue
      const rx = Math.round(size * (0.2 + ((n >>> 10) % 1000) / 500))
      for (const [insert, width, reach] of tables) {
        if (t > now - reach) insert.run(t - (t % width), i + 1, 'out', port === 53 ? 'udp' : 'tcp', bytes(remotes[(n >>> 4) % remotes.length]), port, 1 + (n % 3), 0, rx, Math.round(rx / 14), n % 9 ? 0 : 1, 9000 + (n % 20000))
      }
    }
  })
}

export function write(file, repo) {
  const db = new DatabaseSync(file)
  db.exec('PRAGMA journal_mode = OFF; PRAGMA synchronous = OFF;')
  db.exec(schema(repo))
  db.exec('BEGIN')
  const series = new Map()
  const name = db.prepare('INSERT INTO series VALUES (?, ?)')
  const id = (path) => {
    if (!series.has(path)) name.run(series.size + 1, path) && series.set(path, series.size + 1)
    return series.get(path)
  }
  const points = db.prepare('INSERT INTO points VALUES (?, ?, ?)')
  const rollups = { 60: db.prepare('INSERT INTO rollup_1m VALUES (?, ?, ?, ?, ?, ?)'), 900: db.prepare('INSERT INTO rollup_15m VALUES (?, ?, ?, ?, ?, ?)') }
  const read = (t) => {
    const { type, schema, time, processes, cgroups, ...modules } = sample(t)
    delete modules.t
    const out = []
    flatten(modules, '', out)
    return out
  }
  const end = Math.floor(now / 2) * 2
  for (let t = end - HOUR; t <= end; t += 2) for (const [path, v] of read(t)) points.run(id(path), t, v)
  for (let t = end - 6 * HOUR; t < end - HOUR; t += 20) for (const [path, v] of read(t)) points.run(id(path), t, v)
  for (const [width, reach] of [[60, 26 * HOUR], [900, 10 * 86400]]) {
    for (let t = Math.floor((end - reach) / width) * width; t < end - width; t += width) {
      const parts = [0.1, 0.35, 0.6, 0.85].map((f) => read(t + f * width))
      parts[0].forEach(([path], i) => {
        const v = parts.map((p) => p[i]?.[1] ?? 0)
        rollups[width].run(id(path), t, Math.min(...v), (v[0] + v[1] + v[2] + v[3]) / 4, Math.max(...v), width / 2)
      })
    }
  }
  const groups = new Map()
  const group = db.prepare('INSERT INTO cgroups VALUES (?, ?)')
  const proc = db.prepare('INSERT INTO procs (id, pid, start_time, comm, cmdline, user, first_t, last_t, ppid, cgroup_id) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)')
  const reading = db.prepare('INSERT INTO proc_points VALUES (?, ?, ?, ?, ?, ?, ?, ?)')
  const minute = db.prepare('INSERT INTO proc_rollup_1m VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)')
  processes.forEach((p, i) => {
    if (!groups.has(p.cgroup)) group.run(groups.size + 1, p.cgroup) && groups.set(p.cgroup, groups.size + 1)
    proc.run(i + 1, p.pid, p.start, p.comm, p.cmdline, p.user, p.start, end, p.ppid, groups.get(p.cgroup))
    for (let t = end - (end % 10) - 6 * HOUR; t < end; t += 10) {
      if (t < p.start || (t < end - HOUR && t % 60)) continue
      const r = process(p, t)
      reading.run(i + 1, t, r.cpu_pct, r.rss_bytes, r.threads, r.fds, r.read_bps, r.write_bps)
    }
    for (let t = Math.ceil(Math.max(p.start, end - 26 * HOUR) / 60) * 60; t < end - 60; t += 60) {
      const r = process(p, t + 20)
      minute.run(i + 1, t, r.cpu_pct, r.cpu_pct * 1.2, r.rss_bytes, r.rss_bytes, r.threads, r.fds, r.read_bps, r.write_bps, 6)
    }
  })
  const event = db.prepare('INSERT INTO events VALUES (?, ?, ?, ?, ?, ?)')
  for (const [t, kind, key, summary, data] of events) event.run(Math.floor(t), kind, key, bootId, summary, JSON.stringify(data))
  past(db)
  db.exec('COMMIT')
  db.close()
}

export const ownersFile = owners.map(([from, to, as, who]) => `${from}\t${to}\t${as}\tZZ\t${who}\n`).join('')
