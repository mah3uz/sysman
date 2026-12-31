// What sysman reads from /proc, /sys, /etc and the home folder of the invented computer.
import { spawnSync } from 'node:child_process'
import { mkdirSync, readFileSync, symlinkSync, writeFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { backups, boot, bootId, machineId, now, processes, uids } from './machine.js'
import { ownersFile, write } from './history.js'
import { backupLog, managers } from './units.js'

const gigabit = { current_link_speed: '16.0 GT/s PCIe', current_link_width: '16', max_link_speed: '16.0 GT/s PCIe', max_link_width: '16' }
const pci = [
  ['0000:00:00.0', '0x1022', '0x14d8', '0x060000', ''],
  ['0000:01:00.0', '0x10de', '0x2786', '0x030000', 'nvidia', gigabit],
  ['0000:01:00.1', '0x10de', '0x22bc', '0x040300', 'snd_hda_intel'],
  ['0000:02:00.0', '0x1d97', '0x5236', '0x010802', 'nvme', { ...gigabit, current_link_width: '4', max_link_width: '4' }],
  ['0000:05:00.0', '0x8086', '0x15f3', '0x020000', 'igc'],
  ['0000:06:00.0', '0x14c3', '0x0616', '0x028000', 'mt7921e'],
  ['0000:0e:00.0', '0x1002', '0x164e', '0x030000', 'amdgpu', gigabit],
  ['0000:0e:00.3', '0x1022', '0x15b6', '0x0c0330', 'xhci_hcd'],
  ['0000:0e:00.6', '0x1022', '0x15e3', '0x040300', 'snd_hda_intel'],
]
const usb = [
  ['usb1', '1', '1', '1d6b', '0002', '480', 'xHCI Host Controller', '09'],
  ['1-1', '1', '2', '1d6b', '0104', '12', 'Wireless Keyboard', '00'],
  ['1-2', '1', '3', '1d6b', '0104', '12', 'Wireless Mouse Receiver', '00'],
  ['1-4', '1', '4', '1d6b', '0104', '480', 'HD Webcam', 'ef'],
  ['2-3', '2', '2', '1d6b', '0104', '5000', 'Backup Drive', '00'],
]

function edid(name, year) {
  const e = Buffer.alloc(128)
  e.set([0, 255, 255, 255, 255, 255, 255, 0])
  e.writeUInt16BE((5 << 10) | (24 << 5) | 13, 8)
  e.set([20, year - 1990, 1, 4, 0xb5, 60, 34], 16)
  // 2560 by 1440 at 60 Hz
  e.set([0x56, 0x5e, 0x00, 0xa0, 0xa0, 0xa0, 0x29, 0x50, 0x30, 0x20, 0x35, 0x00, 0x55, 0x50, 0x21, 0x00, 0x00, 0x1a], 54)
  e.set([0, 0, 0, 0xfc, 0, ...Buffer.from(`${name}\n`.padEnd(13))], 72)
  e[127] = 256 - (e.subarray(0, 127).reduce((a, b) => a + b, 0) % 256)
  return e
}

function tree(root) {
  const file = (path, text) => {
    mkdirSync(dirname(join(root, path)), { recursive: true })
    writeFileSync(join(root, path), text)
  }
  const link = (path, to) => {
    mkdirSync(dirname(join(root, path)), { recursive: true })
    symlinkSync(to, join(root, path))
  }
  return { file, link }
}

export function proc(root) {
  const { file, link } = tree(root)
  // what the graphics driver and the C library ask about the program itself is answered by the real one
  for (const name of ['self', 'thread-self', 'driver', 'devices', 'filesystems', 'mounts']) link(name, `/mnt/proc/${name}`)
  file('version', 'Linux version 6.17.2-arch1-1 (linux@archlinux) #1 SMP PREEMPT_DYNAMIC\n')
  file('stat', `cpu  0 0 0 0 0 0 0 0 0 0\nbtime ${boot}\n`)
  file('uptime', `${(now - boot).toFixed(2)} 0.00\n`)
  file('cpuinfo', Array.from({ length: 16 }, (_, i) => `processor\t: ${i}\nvendor_id\t: AuthenticAMD\nmodel name\t: AMD Ryzen 7 7700X 8-Core Processor\n`).join('\n'))
  file('meminfo', 'MemTotal:       32715571 kB\nMemFree:         6396313 kB\nMemAvailable:   18874368 kB\nSwapTotal:       8388604 kB\nSwapFree:        7340028 kB\n')
  file('sys/kernel/random/boot_id', `${bootId}\n`)
  file('sys/kernel/osrelease', '6.17.2-arch1-1\n')
  file('sys/vm/overcommit_memory', '0\n')
  file('sys/vm/max_map_count', '1048576\n')
  file('net/route', 'Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\nenp5s0\t00000000\t0101A8C0\t0003\t0\t0\t100\t00000000\n')
  file('asound/cards', ' 0 [NVidia         ]: HDA-Intel - HDA NVidia\n                      HDA NVidia at 0xfc080000 irq 98\n 1 [Generic        ]: HDA-Intel - HD-Audio Generic\n                      HD-Audio Generic at 0xfc500000 irq 100\n')
  for (const p of processes) {
    const at = (name) => `${p.pid}/${name}`
    const stat = Array(50).fill('0')
    Object.assign(stat, { 0: 'S', 1: p.ppid, 2: p.pid, 3: p.pid, 17: p.threads, 19: p.ticks })
    file(at('stat'), `${p.pid} (${p.comm}) ${stat.join(' ')}\n`)
    file(at('comm'), `${p.comm}\n`)
    file(at('cmdline'), p.cmdline.split(' ').join('\0') + '\0')
    file(at('cgroup'), `0::${p.cgroup}\n`)
    file(at('status'), `Name:\t${p.comm}\nState:\tS (sleeping)\nPid:\t${p.pid}\nPPid:\t${p.ppid}\nUid:\t${Array(4).fill(uids[p.user]).join('\t')}\n`)
    file(at('environ'), '')
    if (p.exe) link(at('exe'), p.exe)
    mkdirSync(join(root, at('fd')))
  }
}

export function sys(root) {
  const { file, link } = tree(root)
  link('dev', '/mnt/sys/dev')
  for (const [slot, vendor, device, cls, driver, more = {}] of pci) {
    const dir = `devices/pci0000:00/${slot}`
    for (const [k, v] of Object.entries({ vendor, device, class: cls, revision: '0x00', power_state: 'D0', ...more })) file(`${dir}/${k}`, `${v}\n`)
    if (driver) link(`${dir}/driver`, `/sys/bus/pci/drivers/${driver}`)
    link(`bus/pci/devices/${slot}`, `/sys/${dir}`)
  }
  for (const [port, bus, dev, vendor, product, speed, name, cls] of usb) {
    const dir = `bus/usb/devices/${port}`
    for (const [k, v] of Object.entries({ idVendor: vendor, idProduct: product, busnum: bus, devnum: dev, speed, product: name, manufacturer: 'Example', bDeviceClass: cls, version: '2.00', 'power/runtime_status': 'active' })) file(`${dir}/${k}`, `${v}\n`)
  }
  for (const [k, v] of Object.entries({ sys_vendor: 'Example Boards', product_name: 'Workstation', board_vendor: 'Example Boards', board_name: 'B650 Desktop', bios_vendor: 'Example Boards', bios_version: '1.40', bios_date: '03/14/2026', chassis_type: '3' })) file(`class/dmi/id/${k}`, `${v}\n`)
  for (const [connector, name] of [['DP-1', 'Desk 27'], ['HDMI-A-1', 'Side 27']]) {
    file(`class/drm/card1-${connector}/status`, 'connected\n')
    file(`class/drm/card1-${connector}/modes`, '2560x1440\n1920x1080\n1280x720\n')
    file(`class/drm/card1-${connector}/edid`, edid(name, 2024))
  }
  for (const [name, slot, driver, state] of [['enp5s0', '0000:05:00.0', 'igc', 'up'], ['wlp6s0', '0000:06:00.0', 'mt7921e', 'down']]) {
    for (const [k, v] of Object.entries({ address: '02:00:5e:10:20:30', operstate: state, mtu: '1500', ...(state === 'up' ? { speed: '1000' } : {}) })) file(`class/net/${name}/${k}`, `${v}\n`)
    link(`class/net/${name}/device`, `/sys/devices/pci0000:00/${slot}`)
    if (name.startsWith('w')) file(`class/net/${name}/wireless/.keep`, '')
  }
  file('devices/pci0000:00/0000:02:00.0/nvme/nvme0/nvme0n1/size', '1953525168\n')
  file('devices/pci0000:00/0000:02:00.0/nvme/nvme0/nvme0n1/nvme0n1p1/partition', '1\n')
  file('devices/pci0000:00/0000:02:00.0/nvme/nvme0/nvme0n1/nvme0n1p2/partition', '2\n')
  link('devices/pci0000:00/0000:02:00.0/nvme/nvme0/nvme0n1/device', '/sys/devices/pci0000:00/0000:02:00.0/nvme/nvme0')
  for (const part of ['nvme0n1', 'nvme0n1/nvme0n1p1', 'nvme0n1/nvme0n1p2']) link(`class/block/${part.split('/').at(-1)}`, `/sys/devices/pci0000:00/0000:02:00.0/nvme/nvme0/${part}`)
  file('class/tpm/tpm0/tpm_version_major', '2\n')
  mkdirSync(join(root, 'firmware/efi'), { recursive: true })
}

export function etc(root) {
  const { file, link } = tree(root)
  file('passwd', 'root:x:0:0::/root:/usr/bin/bash\nalex:x:1000:1000:Alex:/home/alex:/usr/bin/bash\n')
  file('group', 'root:x:0:\nwheel:x:998:alex\nsystemd-journal:x:982:alex\nalex:x:1000:\n')
  file('hostname', 'workstation\n')
  file('machine-id', `${machineId}\n`)
  file('os-release', 'NAME="Arch Linux"\nPRETTY_NAME="Arch Linux"\nID=arch\n')
  file('nsswitch.conf', 'passwd: files\ngroup: files\nhosts: files\n')
  file('hosts', '127.0.0.1 localhost workstation\n')
  link('services', '/usr/etc/services')
}

const packages = {
  cups: ['2.4.14-1', 'OpenPrinting CUPS - daemon package', ['usr/bin/cupsd', 'usr/lib/systemd/system/cups.service', 'usr/lib/systemd/system/cups.socket']],
  firefox: ['145.0.1-1', 'Fast, Private & Safe Web Browser', ['usr/lib/firefox/firefox']],
  blender: ['17:5.0-1', 'A fully integrated 3D graphics creation suite', ['usr/bin/blender']],
  rsync: ['3.4.1-2', 'A fast and versatile file copying tool for remote and local files', ['usr/bin/rsync']],
}

/// The unit files and the package database.
export function installed(units, pacman) {
  for (const u of [...managers.system, ...managers.user]) {
    const { file } = tree(join(units, u.path.startsWith('/etc') ? 'etc' : managers.user.includes(u) ? 'user' : 'system'))
    file(u.name, `[Unit]\nDescription=${u.description}\n`)
  }
  const { file } = tree(pacman)
  file('ALPM_DB_VERSION', '9\n')
  for (const [name, [version, about, files]] of Object.entries(packages)) {
    file(`${name}-${version}/desc`, `%NAME%\n${name}\n\n%VERSION%\n${version}\n\n%DESC%\n${about}\n\n`)
    file(`${name}-${version}/files`, `%FILES%\n${files.join('\n')}\n`)
  }
}

function journal(file) {
  const out = []
  let n = 0
  const starts = [[boot + 2, { _TRANSPORT: 'kernel', PRIORITY: 5, SYSLOG_IDENTIFIER: 'kernel', MESSAGE: 'Linux version 6.17.2-arch1-1' }]]
  for (const [at, fields] of [...backupLog(), ...starts].sort((a, b) => a[0] - b[0])) {
    const mine = at >= boot
    out.push(`__CURSOR=s=0;i=${(++n).toString(16)}`, `__REALTIME_TIMESTAMP=${Math.round(at * 1e6)}`, `__MONOTONIC_TIMESTAMP=${Math.round((at - (mine ? boot : boot - 7 * 86400)) * 1e6)}`, `_BOOT_ID=${mine ? bootId.replaceAll('-', '') : 'c81f4a2e9d3b47c6a5e8f1d2b3c4a5e6'}`, `_MACHINE_ID=${machineId}`, '_HOSTNAME=workstation')
    for (const [k, v] of Object.entries(fields)) out.push(`${k}=${v}`)
    out.push('')
  }
  mkdirSync(dirname(file), { recursive: true })
  const made = spawnSync('/usr/lib/systemd/systemd-journal-remote', [`--output=${file}`, '-'], { input: `${out.join('\n')}\n` })
  if (made.status !== 0) throw new Error(`systemd-journal-remote: ${made.error ?? made.stderr}`)
}

const us = (s) => Math.round(s * 1e6)
const unit = { unit: { name: 'backup.service', user: false } }
function cases(root) {
  const { file } = tree(root)
  const day = 86400
  const of = (n, title, ago, more) => {
    const opened = us(now - ago * day)
    file(`c${n}.json`, JSON.stringify({ version: 1, revision: 3, id: `c${n}`, title, opened_us: opened, closed_us: null, by: null, closed_by: null, from_us: opened - 6e8, to_us: opened, things: [], signs: [], evidence: [], tried: [], cause: null, fix: null, state: 'open', notes: [], watch: null, ...more(opened) }))
  }
  const sound = { unit: { name: 'pipewire.service', user: true } }
  of(1, 'No sound after an update', 63, (at) => ({
    state: 'helped', closed_us: at + 3e9, cause: 'A line in my own sound settings that the new version no longer takes.', fix: 'Removed ~/.config/pipewire/old.conf and restarted PipeWire',
    things: [sound], signs: [{ kind: 'failed', thing: sound, label: 'PipeWire Multimedia Service' }],
    evidence: [{ source: 'pipewire.service', at_us: at - 6e7, text: 'could not load the settings file' }],
    tried: [{ at_us: at + 6e8, by: null, what: 'Restarted the computer', command: null, helped: false }, { at_us: at + 2.4e9, by: null, what: 'Removed ~/.config/pipewire/old.conf and restarted PipeWire', command: 'systemctl --user restart pipewire', helped: true }],
  }))
  of(2, 'Slow after waking up', 34, (at) => ({ state: 'unknown', closed_us: at + 2e11, notes: [{ at_us: at + 1e9, by: null, text: 'Only with both monitors connected.' }] }))
  of(3, 'The nightly backup fails', 1.02, (at) => ({
    things: [unit], signs: [{ kind: 'failed', thing: unit, label: 'backup.service' }],
    evidence: [
      { source: 'backup.service', at_us: us(backups.at(-2) + 211), text: 'rsync: [receiver] write failed on "/mnt/backup/home/Pictures/2026/harbour/0412.raw": No space left on device (28)' },
      { source: 'backup.service', at_us: us(backups.at(-2) + 212), text: "Failed with result 'exit-code'." },
    ],
    tried: [
      { at_us: at + 9e8, by: null, what: 'Started the backup again by hand', command: 'systemctl start backup.service', helped: false },
      { at_us: at + 3.2e9, by: null, what: 'Looked at what fills the backup drive: snapshots from 2024 take 1.1 TB', command: null, helped: null },
    ],
    notes: [{ at_us: at + 3.6e9, by: null, text: 'Ask Sam whether the snapshots from 2024 may go.' }],
  }))
}

export function home(root, repo) {
  const data = join(root, '.local/share/sysman')
  mkdirSync(data, { recursive: true })
  write(join(data, 'history.db'), repo)
  cases(join(data, 'cases'))
  writeFileSync(join(root, 'owners.tsv'), ownersFile)
  writeFileSync(join(root, 'home.tsv'), readFileSync(new URL('./home.tsv', import.meta.url)))
}

export { journal, machineId }
