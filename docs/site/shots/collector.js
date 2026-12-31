// Answers on a socket as sysmand does, for the invented computer.
import { existsSync, rmSync } from 'node:fs'
import { createServer } from 'node:net'
import { connections, listeners, meta, process, processes, sample, tick } from './machine.js'

const answers = {
  meta,
  latest: (t) => sample(t),
  processes: (t) => {
    const { count, threads, states } = sample(t).processes
    return { type: 'processes', t, count, threads, states, rows: processes.map((p) => process(p, t)) }
  },
  connections,
  listeners,
  activity: () => ({ type: 'activity', state: 'on', mode: 'full', command_lines: true, lost: { events: 0, records: 0, nameless: 0, hidden: 0 }, programs: { rows: 0, bytes: 0 }, hours: { rows: 0, bytes: 0 }, max_bytes: 0, counts_only: [] }),
  flush: () => ({ type: 'flush', ok: true }),
}

export function collector(socket) {
  if (existsSync(socket)) rmSync(socket)
  return createServer((peer) => {
    let timer
    let text = ''
    const even = () => Math.floor(Date.now() / 2000) * 2
    const send = (record) => peer.writable && peer.write(`${JSON.stringify(record)}\n`)
    peer.on('error', () => {})
    peer.on('close', () => clearInterval(timer))
    peer.on('data', (data) => {
      text += data
      const lines = text.split('\n')
      text = lines.pop()
      for (const line of lines) {
        const { cmd } = JSON.parse(line)
        if (cmd === 'subscribe') {
          send(meta())
          for (let t = even() - 120; t <= even(); t += 2) send(tick(t))
          timer = setInterval(() => send(tick(even())), 2000)
        } else send(answers[cmd]?.(Date.now() / 1000) ?? { error: `unknown command ${cmd}` })
      }
    })
  }).listen(socket)
}
