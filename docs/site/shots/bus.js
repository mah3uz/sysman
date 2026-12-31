// As much of a D-Bus daemon as sysman needs to read the invented services: one peer, and systemd as the only name on it.
import { createServer } from 'node:net'
import { managers } from './units.js'

const SYSTEMD = 'org.freedesktop.systemd1'
const align = { y: 1, g: 1, b: 4, i: 4, u: 4, s: 4, o: 4, a: 4, t: 8, x: 8, d: 8, '(': 8, '{': 8, v: 1 }
const close = { '(': ')', '{': '}' }

/// The first whole type of a signature.
function first(sig) {
  if (sig[0] === 'a') return 'a' + first(sig.slice(1))
  if (!close[sig[0]]) return sig[0]
  let depth = 0
  for (let i = 0; i < sig.length; i++) {
    if (close[sig[i]]) depth++
    else if (sig[i] === ')' || sig[i] === '}') if (!--depth) return sig.slice(0, i + 1)
  }
}
const types = (sig) => {
  const out = []
  for (let rest = sig; rest; rest = rest.slice(out.at(-1).length)) out.push(first(rest))
  return out
}

class Out {
  bytes = []
  pad(n) {
    while (this.bytes.length % n) this.bytes.push(0)
  }
  num(size, write) {
    const b = Buffer.alloc(size)
    write(b)
    this.bytes.push(...b)
  }
  put(sig, v) {
    this.pad(align[sig[0]])
    switch (sig[0]) {
      case 'y': return void this.bytes.push(v)
      case 'b': return this.num(4, (b) => b.writeUInt32LE(v ? 1 : 0))
      case 'i': return this.num(4, (b) => b.writeInt32LE(v))
      case 'u': return this.num(4, (b) => b.writeUInt32LE(v))
      case 't': return this.num(8, (b) => b.writeBigUInt64LE(BigInt(v)))
      case 's': case 'o': {
        const text = Buffer.from(v)
        this.num(4, (b) => b.writeUInt32LE(text.length))
        return void this.bytes.push(...text, 0)
      }
      case 'g': return void this.bytes.push(v.length, ...Buffer.from(v), 0)
      case 'v': {
        this.put('g', v[0])
        return this.put(v[0], v[1])
      }
      case 'a': {
        const at = this.bytes.length
        this.num(4, () => {})
        this.pad(align[sig[1]])
        const start = this.bytes.length
        for (const item of v) this.put(sig.slice(1), item)
        const size = Buffer.alloc(4)
        size.writeUInt32LE(this.bytes.length - start)
        this.bytes.splice(at, 4, ...size)
        return
      }
      default: types(sig.slice(1, -1)).forEach((t, i) => this.put(t, v[i]))
    }
  }
}

class In {
  constructor(buf, at = 0) {
    this.buf = buf
    this.at = at
  }
  take(sig) {
    this.at = Math.ceil(this.at / align[sig[0]]) * align[sig[0]]
    const step = (n) => (this.at += n) - n
    switch (sig[0]) {
      case 'y': return this.buf[step(1)]
      case 'b': case 'u': return this.buf.readUInt32LE(step(4))
      case 'i': return this.buf.readInt32LE(step(4))
      case 't': case 'x': case 'd': return this.buf.readBigUInt64LE(step(8))
      case 's': case 'o': {
        const n = this.take('u')
        return this.buf.toString('utf8', step(n + 1), this.at - 1)
      }
      case 'g': {
        const n = this.take('y')
        return this.buf.toString('utf8', step(n + 1), this.at - 1)
      }
      case 'v': return this.take(this.take('g'))
      case 'a': {
        const n = this.take('u')
        this.at = Math.ceil(this.at / align[sig[1]]) * align[sig[1]]
        const end = this.at + n
        const out = []
        while (this.at < end) out.push(this.take(sig.slice(1)))
        return out
      }
      default: return types(sig.slice(1, -1)).map((t) => this.take(t))
    }
  }
}

const path = (name) => `/org/freedesktop/systemd1/unit/${[...Buffer.from(name)].map((b, i) => (/[A-Za-z]/.test(String.fromCharCode(b)) || (i && b >= 48 && b <= 57) ? String.fromCharCode(b) : `_${b.toString(16).padStart(2, '0')}`)).join('')}`

function answer(units, call) {
  const { member, args } = call
  const row = (u) => [u.name, u.description, 'loaded', u.active, u.sub, '', path(u.name), 0, '', '/']
  const rows = 'a(ssssssouso)'
  switch (member) {
    case 'Hello': return ['s', ':1.7']
    case 'AddMatch': case 'RemoveMatch': case 'Subscribe': case 'Unsubscribe': return ['', []]
    case 'GetNameOwner': return args[0] === SYSTEMD ? ['s', ':1.0'] : null
    case 'NameHasOwner': return ['b', args[0] === SYSTEMD]
    case 'ListNames': case 'ListActivatableNames': return ['as', [SYSTEMD]]
  }
  if (call.destination !== SYSTEMD && call.destination !== ':1.0') return null
  switch (member) {
    case 'ListUnits': return [rows, units.map(row)]
    case 'ListUnitsByPatterns': return [rows, units.filter((u) => args[1].some((p) => u.name.endsWith(p.replace('*', '')))).map(row)]
    case 'ListUnitsByNames': return [rows, units.filter((u) => args[0].includes(u.name)).map(row)]
    case 'ListUnitFiles': return ['a(ss)', units.map((u) => [u.path, u.file])]
    case 'GetUnit': case 'LoadUnit': return units.some((u) => u.name === args[0]) ? ['o', path(args[0])] : null
    case 'GetAll': {
      if (call.path === '/org/freedesktop/systemd1') return ['a{sv}', []]
      const unit = units.find((u) => path(u.name) === call.path)
      return unit ? ['a{sv}', Object.entries(args[0] === `${SYSTEMD}.Unit` ? unit.unit : unit.service)] : null
    }
  }
  return null
}

let serial = 0
function reply(call, result) {
  const body = new Out()
  const [sig, value] = result ?? ['s', 'not in the pictures']
  if (sig) body.put(sig, value)
  const out = new Out()
  const fields = [[5, ['u', call.serial]], [6, ['s', ':1.7']], [7, ['s', call.destination === SYSTEMD || call.destination === ':1.0' ? ':1.0' : 'org.freedesktop.DBus']]]
  if (!result) fields.push([4, ['s', 'org.freedesktop.DBus.Error.ServiceUnknown']])
  if (sig) fields.push([8, ['g', sig]])
  for (const [t, v] of [['y', 108], ['y', result ? 2 : 3], ['y', 1], ['y', 1], ['u', body.bytes.length], ['u', ++serial], ['a(yv)', fields]]) out.put(t, v)
  out.pad(8)
  return Buffer.from([...out.bytes, ...body.bytes])
}

/// `which` is `system` or `user`.
export function bus(which, socket) {
  return createServer((peer) => {
    let buf = Buffer.alloc(0)
    let talking = false
    peer.on('error', () => {})
    peer.on('data', (data) => {
      buf = Buffer.concat([buf, data])
      while (!talking) {
        const end = buf.indexOf('\r\n')
        if (end < 0) return
        const line = buf.toString('utf8', 0, end).replace('\0', '')
        buf = buf.subarray(end + 2)
        if (/^AUTH EXTERNAL \S/.test(line) || line.startsWith('DATA')) peer.write('OK 0123456789abcdef0123456789abcdef\r\n')
        else if (line.startsWith('AUTH EXTERNAL')) peer.write('DATA\r\n')
        else if (line.startsWith('NEGOTIATE')) peer.write('AGREE_UNIX_FD\r\n')
        else if (line === 'BEGIN') talking = true
        else peer.write('REJECTED EXTERNAL\r\n')
      }
      while (buf.length >= 16) {
        const head = (Math.ceil((16 + buf.readUInt32LE(12)) / 8)) * 8
        const size = head + buf.readUInt32LE(4)
        if (buf.length < size) return
        const message = Buffer.from(buf.subarray(0, size))
        buf = buf.subarray(size)
        const fields = Object.fromEntries(new In(message, 12).take('a(yv)'))
        if (message[1] !== 1) continue
        const body = new In(message.subarray(head))
        const args = types(fields[8] ?? '').map((t) => body.take(t))
        const call = { serial: message.readUInt32LE(8), path: fields[1], member: fields[3], destination: fields[6], args }
        if (!(message[2] & 1)) peer.write(reply(call, answer(managers[which], call)))
      }
    })
  }).listen(socket)
}
