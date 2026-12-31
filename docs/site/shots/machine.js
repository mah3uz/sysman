// The computer in the pictures. Nothing of it exists: no name, address, serial number or figure is of a real one.
const GB = 2 ** 30
const MB = 2 ** 20

export const now = Date.now() / 1000
// the clock of the pictures always says between 17 and 18, whenever they are made
export const hours = ((17 - new Date(now * 1000).getUTCHours() + 35) % 24) - 11
const zone = hours * 3600
export const hourOf = (t) => Math.floor((((t + zone) % 86400) + 86400) % 86400 / 3600)
const morning = Math.floor(now - (9 * 60 + 12) * 60)
export const boot = morning - 2 * 86400
export const bootId = 'e7d6c5b4-a3f2-4e1d-9c8b-7a6f5e4d3c2b'
export const machineId = '4f8e1c2d9a7b4e6f8c3d2b1a0e9f8d7c'
const DGPU = '0000:01:00.0'
const IGPU = '0000:0e:00.0'

const hash = (n) => {
  let x = Math.imul(n ^ 0x9e3779b9, 0x85ebca6b)
  x = Math.imul(x ^ (x >>> 13), 0xc2b2ae35)
  return ((x ^ (x >>> 16)) >>> 0) / 2 ** 32
}
const wave = (seed, t, period) => {
  const at = t / period
  const i = Math.floor(at)
  const f = at - i
  const s = f * f * (3 - 2 * f)
  return hash(i * 31 + seed * 7919) * (1 - s) + hash((i + 1) * 31 + seed * 7919) * s
}
const mix = (seed, t) => 0.45 * wave(seed, t, 5400) + 0.3 * wave(seed + 1, t, 420) + 0.25 * wave(seed + 2, t, 11)
const spike = (seed, t, period, share) => Math.max(0, wave(seed, t, period) - (1 - share)) / share

// how much the 3D program works: two renders in the last hour, more on other days
const render = (t) => {
  const ago = (now - t) / 60
  const inside = (from, to) => Math.min(1, Math.max(0, Math.min(from - ago, ago - to) * 2))
  if (ago < 90) return Math.max(inside(26, 9), inside(71, 52))
  return wave(77, t, 7200) > 0.72 ? 1 : 0
}
const awake = (t) => {
  const h = hourOf(t)
  return h >= 8 && h < 23 ? 1 : 0
}

const app = (name, id) => `/user.slice/user-1000.slice/user@1000.service/app.slice/app-gnome-${name}-${id}.scope`
const own = (unit, slice = 'app') => `/user.slice/user-1000.slice/user@1000.service/${slice}.slice/${unit}`
const sys = (unit) => `/system.slice/${unit}`

// pid, parent, name, cgroup, user, processor %, memory MB, threads, command
const table = [
  [1, 0, 'systemd', '/init.scope', 'root', 0.1, 15, 1, '/sbin/init'],
  [2, 0, 'kthreadd', '/', 'root', 0, 0, 1, ''],
  [342, 1, 'systemd-journal', sys('systemd-journald.service'), 'root', 0.2, 42, 1, '/usr/lib/systemd/systemd-journald'],
  [391, 1, 'systemd-udevd', sys('systemd-udevd.service'), 'root', 0, 13, 1, '/usr/lib/systemd/systemd-udevd'],
  [588, 1, 'systemd-resolve', sys('systemd-resolved.service'), 'systemd-resolve', 0.1, 15, 1, '/usr/lib/systemd/systemd-resolved'],
  [589, 1, 'systemd-timesyn', sys('systemd-timesyncd.service'), 'systemd-timesync', 0, 8, 2, '/usr/lib/systemd/systemd-timesyncd'],
  [702, 1, 'dbus-broker-lau', sys('dbus-broker.service'), 'dbus', 0, 5, 1, '/usr/bin/dbus-broker-launch --scope system --audit'],
  [703, 702, 'dbus-broker', sys('dbus-broker.service'), 'dbus', 0.3, 7, 1, 'dbus-broker --log 11 --controller 10 --max-bytes 536870912'],
  [711, 1, 'NetworkManager', sys('NetworkManager.service'), 'root', 0.1, 24, 4, '/usr/bin/NetworkManager --no-daemon'],
  [714, 1, 'systemd-logind', sys('systemd-logind.service'), 'root', 0, 9, 1, '/usr/lib/systemd/systemd-logind'],
  [719, 1, 'polkitd', sys('polkit.service'), 'polkitd', 0, 12, 4, '/usr/lib/polkit-1/polkitd --no-debug'],
  [733, 1, 'bluetoothd', sys('bluetooth.service'), 'root', 0, 8, 1, '/usr/lib/bluetooth/bluetoothd'],
  [748, 1, 'crond', sys('cronie.service'), 'root', 0, 4, 1, '/usr/bin/crond -n'],
  [761, 1, 'sshd', sys('sshd.service'), 'root', 0, 9, 1, 'sshd: /usr/bin/sshd -D [listener] 0 of 10-100 startups'],
  [804, 1, 'containerd', sys('containerd.service'), 'root', 0.2, 58, 14, '/usr/bin/containerd'],
  [839, 1, 'postgres', sys('postgresql.service'), 'postgres', 0.1, 31, 1, '/usr/bin/postgres -D /var/lib/postgres/data'],
  [861, 839, 'postgres', sys('postgresql.service'), 'postgres', 0, 14, 1, 'postgres: checkpointer'],
  [862, 839, 'postgres', sys('postgresql.service'), 'postgres', 0.1, 11, 1, 'postgres: background writer'],
  [912, 1, 'gdm', sys('gdm.service'), 'root', 0, 11, 4, '/usr/bin/gdm'],
  [958, 1, 'udisksd', sys('udisks2.service'), 'root', 0, 16, 6, '/usr/lib/udisks2/udisksd'],
  [971, 1, 'upowerd', sys('upower.service'), 'root', 0, 10, 4, '/usr/lib/upowerd'],
  [1069, 1, 'cupsd', sys('cups.service'), 'root', 0, 13, 2, '/usr/bin/cupsd -l'],
  [1240, 1, 'systemd', own('init.scope', 'init').replace('/init.slice', ''), 'alex', 0, 14, 1, '/usr/lib/systemd/systemd --user'],
  [1304, 1240, 'gnome-shell', own('org.gnome.Shell@wayland.service', 'session'), 'alex', 3.6, 412, 28, '/usr/bin/gnome-shell'],
  [1361, 1304, 'Xwayland', own('org.gnome.Shell@wayland.service', 'session'), 'alex', 0.2, 96, 8, '/usr/bin/Xwayland :0 -rootless -noreset'],
  [1420, 1240, 'pipewire', own('pipewire.service', 'session'), 'alex', 0.9, 19, 3, '/usr/bin/pipewire'],
  [1424, 1240, 'wireplumber', own('wireplumber.service', 'session'), 'alex', 0.3, 23, 7, '/usr/bin/wireplumber'],
  [1429, 1240, 'pipewire-pulse', own('pipewire-pulse.service', 'session'), 'alex', 0.6, 21, 3, '/usr/bin/pipewire-pulse'],
  [1502, 1240, 'syncthing', own('syncthing.service'), 'alex', 0.8, 138, 22, '/usr/bin/syncthing serve --no-browser'],
  [1541, 1240, 'localsearch-3', own('localsearch-3.service', 'background'), 'alex', 0, 47, 6, '/usr/lib/localsearch-3'],
  [1577, 1240, 'evolution-alarm', own('app-org.gnome.Evolution\\x2dalarm\\x2dnotify@autostart.service'), 'alex', 0, 52, 7, '/usr/lib/evolution-data-server/evolution-alarm-notify'],
  [1610, 1240, 'sysmand', own('sysmand.service'), 'alex', 1.7, 38, 19, '/usr/bin/sysmand'],
  [4127, 1240, 'firefox', app('firefox', 4127), 'alex', 6.8, 824, 96, '/usr/lib/firefox/firefox'],
  [4188, 4127, 'Web Content', app('firefox', 4127), 'alex', 4.1, 611, 27, '/usr/lib/firefox/firefox -contentproc -childID 1 tab'],
  [4203, 4127, 'Web Content', app('firefox', 4127), 'alex', 1.4, 356, 26, '/usr/lib/firefox/firefox -contentproc -childID 2 tab'],
  [4219, 4127, 'Isolated Web Co', app('firefox', 4127), 'alex', 0.9, 288, 26, '/usr/lib/firefox/firefox -contentproc -childID 3 tab'],
  [4236, 4127, 'WebExtensions', app('firefox', 4127), 'alex', 0.4, 174, 24, '/usr/lib/firefox/firefox -contentproc -childID 4 tab'],
  [4251, 4127, 'RDD Process', app('firefox', 4127), 'alex', 2.2, 92, 9, '/usr/lib/firefox/firefox -contentproc rdd'],
  [5310, 1240, 'thunderbird', app('org.mozilla.Thunderbird', 5310), 'alex', 0.7, 468, 71, '/usr/lib/thunderbird/thunderbird'],
  [6021, 1240, 'gnome-terminal-', own('gnome-terminal-server.service'), 'alex', 0.5, 71, 6, '/usr/lib/gnome-terminal-server'],
  [6044, 6021, 'bash', own('vte-spawn-3f1c.scope'), 'alex', 0, 6, 1, 'bash'],
  [6190, 6044, 'htop', own('vte-spawn-3f1c.scope'), 'alex', 0.8, 9, 1, 'htop'],
  [6402, 1240, 'nautilus', app('org.gnome.Nautilus', 6402), 'alex', 0.1, 128, 18, '/usr/bin/nautilus --new-window'],
  [7215, 1240, 'blender', app('org.blender.Blender', 7215), 'alex', 9, 2870, 58, '/usr/bin/blender /home/alex/Projects/harbour/harbour.blend'],
  [7533, 1240, 'gimp', app('gimp', 7533), 'alex', 0.6, 743, 31, '/usr/bin/gimp-3.0'],
  [8017, 1240, 'soffice.bin', app('libreoffice-writer', 8017), 'alex', 0.3, 391, 12, '/usr/lib/libreoffice/program/soffice.bin --writer'],
  [8240, 1240, 'rhythmbox', app('org.gnome.Rhythmbox3', 8240), 'alex', 1.1, 163, 14, '/usr/bin/rhythmbox'],
  [9106, 1240, 'sysman', app('sysman', 9106), 'alex', 2.4, 204, 41, '/usr/bin/sysman'],
]
const kernel = ['kworker/0:1-events', 'kworker/u66:2-btrfs-endio', 'ksoftirqd/0', 'rcu_preempt', 'migration/0', 'kswapd0', 'irq/75-nvme0q1', 'btrfs-transaction', 'card1-crtc0']
kernel.forEach((name, i) => table.push([11 + i * 9, 2, name.slice(0, 15), '/', 'root', i === 1 ? 0.3 : 0, 0, 1, '']))

export const uids = { root: 0, dbus: 81, polkitd: 102, postgres: 88, 'systemd-resolve': 974, 'systemd-timesync': 973, alex: 1000 }
const started = (pid) => (pid < 1240 ? boot + 3 + pid / 200 : pid < 4000 ? boot + 41 + (pid - 1240) / 90 : morning + 300 + (pid - 4000) * 4.6)
const exe = (comm, cmd) => {
  const word = cmd.split(' ').find((w) => w.startsWith('/'))
  return { systemd: '/usr/lib/systemd/systemd', postgres: '/usr/bin/postgres', sshd: '/usr/bin/sshd', bash: '/usr/bin/bash', htop: '/usr/bin/htop' }[comm] ?? word
}
export const processes = table.map(([pid, ppid, comm, cgroup, user, cpu, mb, threads, cmdline]) => ({
  pid, ppid, comm, cgroup, user, cpu, mb, threads, cmdline, exe: exe(comm, cmdline), start: Math.floor(started(pid)), ticks: Math.floor((started(pid) - boot) * 100),
}))

const net = { 4127: [1.9e6, 6e4], 5310: [900, 300], 1502: [31e3, 88e3], 588: [140, 90], 8240: [38e3, 900] }
const io = { 7215: [2.1e6, 4.4e6], 4127: [12e3, 180e3], 1502: [9e3, 260e3], 342: [0, 14e3], 1610: [0, 9e3], 839: [4e3, 40e3] }
export const process = (p, t) => {
  const busy = p.comm === 'blender' ? render(t) : 0
  const cpu = p.cpu * (0.4 + 1.2 * mix(p.pid, t)) + busy * 372
  const [rx, tx] = net[p.pid] ?? [0, 0]
  const [read, write] = io[p.pid] ?? [0, 0]
  const alive = (n) => Math.round(n * (0.3 + 1.4 * mix(p.pid + 5, t)))
  return {
    pid: p.pid, ppid: p.ppid, comm: p.comm, state: cpu > 90 ? 'R' : p.ppid === 2 ? 'I' : 'S', threads: p.threads,
    rss_bytes: Math.round(p.mb * MB * (0.97 + 0.05 * wave(p.pid, t, 3600) + (p.comm === 'blender' ? 0.35 * busy : 0))),
    cpu_pct: +cpu.toFixed(1), read_bps: alive(read), write_bps: alive(write), user: p.user, fds: p.threads * 4 + 12,
    net_rx_bps: alive(rx), net_tx_bps: alive(tx), cmdline: p.cmdline, start_time: p.start, nice: 0, priority: 20,
    vsize_bytes: Math.round(p.mb * MB * 3.4), cpu_time_s: +((t - p.start) * p.cpu * 0.01).toFixed(1), exe: p.exe, cgroup: p.cgroup,
  }
}

const sum = (list, f) => list.reduce((n, x) => n + f(x), 0)
const top = (rows, key, n = 20) => [...rows].sort((a, b) => key(b) - key(a)).slice(0, n)

const fs = {
  '/': ['/dev/nvme0n1p2', 'btrfs', 1000, 612, ['/', '/home']],
  '/boot': ['/dev/nvme0n1p1', 'vfat', 1, 0.21, ['/boot']],
  '/mnt/backup': ['/dev/sda1', 'ext4', 2000, 1994.6, ['/mnt/backup']],
}

// the collector's records hold whole bytes
const whole = (key, v) => (typeof v === 'number' && /_bytes(_total)?$/.test(key) ? Math.round(v) : v)

export const sample = (t) => JSON.parse(JSON.stringify(reading(t), whole))

function reading(t) {
  const work = render(t)
  const on = awake(t)
  const quiet = on ? 1 : 0.25
  const rows = processes.map((p) => process(p, t))
  const video = on * (wave(41, t, 1500) > 0.45 ? 1 : 0)
  const cores = Array.from({ length: 16 }, (_, i) => Math.min(100, quiet * (3 + 26 * mix(100 + i, t) ** 2 + 34 * spike(200 + i, t, 9, 0.12)) + work * (38 + 34 * wave(300 + i, t, 7))))
  const total = sum(cores, (c) => c) / 16
  const temp = 39 + total * 0.42 + 3 * wave(9, t, 60)
  const swap = 0.9 * GB + 0.5 * GB * wave(12, t, 9000)
  const used = (12.4 + 1.6 * mix(20, t) + 2.1 * work) * GB
  const gpu = Math.min(99, on * (4 + 9 * mix(30, t) + 12 * video) + work * 82)
  const down = on * (3e4 + 2.4e6 * video * (0.3 + mix(33, t)) + 9e6 * spike(34, t, 40, 0.05))
  const up = on * (9e3 + 7e4 * mix(35, t) + 5e5 * spike(36, t, 70, 0.06))
  const read = on * (6e4 + 5e7 * spike(37, t, 25, 0.07)) + work * 4e6 * mix(38, t)
  const write = 9e4 + on * 2.2e7 * spike(39, t, 31, 0.09) + work * 1.1e7 * mix(40, t)
  const stall = 0.15 + 1.2 * spike(43, t, 90, 0.05) + work * (0.6 + 1.6 * wave(44, t, 25))
  const device = (r, w) => ({
    read_bps: Math.round(r), write_bps: Math.round(w), read_iops: +(r / 41e3).toFixed(1), write_iops: +(w / 33e3).toFixed(1),
    read_await_ms: +(0.08 + r / 4e8).toFixed(2), write_await_ms: +(0.05 + w / 6e8).toFixed(2), busy_pct: +Math.min(100, (r + w) / 9e6).toFixed(1),
    queue_depth: +((r + w) / 9e7).toFixed(2), in_flight: 0, read_bytes_total: 61e9, write_bytes_total: 48e9,
  })
  return {
    type: 'sample', schema: 3, t, time: new Date(t * 1000).toISOString(),
    system: {
      load: [total * 0.17 + 0.3, total * 0.14 + 0.4, 1.1], tasks_total: 1184, procs_running: 1 + Math.round(total / 9), procs_blocked: 0, uptime_s: Math.floor(t - boot), boot_time: boot,
      open_files: 9120, logical_cpus: 16, context_switches_ps: Math.round(5200 + total * 410), interrupts_ps: Math.round(3900 + total * 260), forks_ps: 4,
    },
    cpu: {
      total_pct: total, breakdown_pct: { user: total * 0.78, nice: 0, system: total * 0.19, iowait: 0.2, irq: total * 0.01, softirq: total * 0.02, steal: 0, guest: 0 },
      core_pct: cores, avg_mhz: Math.round(1600 + total * 34), core_mhz: cores.map((c) => Math.round(1500 + c * 37)), temp_c: temp, temps_c: { Tctl: temp, Tccd1: temp - 4 }, power_w: 22 + total * 0.96,
    },
    memory: {
      total_bytes: 31.2 * GB, available_bytes: 31.2 * GB - used, swap_total_bytes: 8 * GB, swap_free_bytes: 8 * GB - swap, used_bytes: used, used_pct: (used / (31.2 * GB)) * 100, swap_used_bytes: swap,
      oom_kills_total: 0, free_bytes: 6.1 * GB, buffers_bytes: 0.1 * GB, cached_bytes: 9.8 * GB, swap_cached_bytes: 0.1 * GB, dirty_bytes: 40 * MB, writeback_bytes: 0, anon_bytes: used - 2.6 * GB, mapped_bytes: 1.7 * GB,
      shared_bytes: 0.6 * GB, slab_bytes: 1.2 * GB, slab_reclaimable_bytes: 0.8 * GB, kernel_stack_bytes: 22 * MB, page_tables_bytes: 96 * MB, active_bytes: 9 * GB, inactive_bytes: 11 * GB, cache_bytes: 10.4 * GB,
      page_faults_ps: 9000, major_faults_ps: 2, swap_in_pages_ps: Math.round(40 * stall), swap_out_pages_ps: 0, page_in_kb_ps: Math.round(read / 1024), page_out_kb_ps: Math.round(write / 1024),
      zram: { zram0: { orig_bytes: Math.round(swap), compressed_bytes: Math.round(swap * 0.27), mem_used_bytes: Math.round(swap * 0.29) } },
    },
    pressure: Object.fromEntries(['cpu', 'io', 'memory'].map((k, i) => {
      const v = i === 0 ? 0.4 + work * 3 * wave(50, t, 20) : i === 1 ? stall * 0.6 : stall
      return [k, { some: { avg10: +v.toFixed(2), avg60: +(v * 0.6).toFixed(2) }, full: { avg10: +(v * 0.5).toFixed(2), avg60: +(v * 0.3).toFixed(2) } }]
    })),
    gpu: {
      devices: {
        [DGPU]: {
          vendor: 'nvidia', driver: 'nvidia', backend: 'nvml', power_state: 'D0', util_pct: gpu, mem_busy_pct: gpu * 0.42, encoder_pct: 0, decoder_pct: video * (6 + 5 * wave(52, t, 9)),
          vram_used_bytes: Math.round((2.1 + 0.4 * mix(53, t) + 5.6 * work) * GB), vram_total_bytes: 12 * GB, temp_c: 37 + gpu * 0.31 + 2 * wave(54, t, 90), power_w: 19 + gpu * 1.72, power_limit_w: 200,
          fan_pct: work ? 48 + 8 * wave(55, t, 80) : 0, clock_mhz: Math.round(420 + Math.min(1, gpu / 60) * 2130), mem_clock_mhz: gpu > 20 ? 10501 : 810, pstate: gpu > 20 ? 'P0' : 'P8',
          throttle_reasons: gpu > 20 ? [] : ['gpu_idle'], pcie_gen: gpu > 20 ? 4 : 1, pcie_width: 16,
        },
        [IGPU]: {
          vendor: 'amd', driver: 'amdgpu', backend: 'sysfs', power_state: 'D0', util_pct: 2 + 3 * wave(56, t, 30), video_busy_pct: 0, vram_used_bytes: 61 * MB, vram_total_bytes: 512 * MB, gtt_used_bytes: 34 * MB,
          gtt_total_bytes: 15.6 * GB, temp_c: 41 + 3 * wave(57, t, 200), temps_c: { edge: 41 }, power_w: 11 + 2 * wave(58, t, 60), clock_mhz: 600, mem_clock_mhz: 2400, pcie_gen: 4, pcie_width: 16,
        },
      },
      processes: [
        { pid: 7215, comm: 'blender', util_pct: work * 78, mem_bytes: Math.round((0.7 + 5.6 * work) * GB) },
        { pid: 1304, comm: 'gnome-shell', util_pct: on * 3, mem_bytes: 418 * MB },
        { pid: 4127, comm: 'firefox', util_pct: on * (2 + 5 * video), mem_bytes: 512 * MB, decoder_pct: video * 8 },
        { pid: 7533, comm: 'gimp', util_pct: 0, mem_bytes: 96 * MB },
        { pid: 9106, comm: 'sysman', util_pct: 1, mem_bytes: 84 * MB },
      ].map((p) => ({ pci: DGPU, ...p })),
    },
    hwmon: {
      'k10temp/0000:00:18.3': { temp: { Tctl: temp, Tccd1: temp - 4 } },
      'nvme/nvme0': { temp: { Composite: 41 + 4 * wave(60, t, 900) + write / 9e6 } },
      'amdgpu/0000:0e:00.0': { temp: { edge: 41 + 3 * wave(57, t, 200) }, power: { PPT: 11 + 2 * wave(58, t, 60) }, in: { vddgfx: 1.02, vddnb: 1.1 } },
      'nct6799/nct6775.656': { fan: { fan1: 610 + total * 9, fan2: 742 + total * 7, fan3: 0 }, temp: { SYSTIN: 33 + 2 * wave(61, t, 3000), CPUTIN: temp - 7 }, in: { in0: 0.9 + total / 300, in2: 3.36, in3: 3.36 } },
      'spd5118/7-0051': { temp: { temp1: 38 + 3 * wave(62, t, 2000) } },
      'spd5118/7-0053': { temp: { temp1: 39 + 3 * wave(63, t, 2000) } },
    },
    disk: { nvme0n1: device(read, write), sda: device(0, 0) },
    net: {
      interfaces: {
        enp5s0: { state: 'up', link_mbps: 1000, rx_bps: Math.round(down), tx_bps: Math.round(up), rx_pps: down / 1200, tx_pps: up / 300, rx_bytes_total: 14.2e9, tx_bytes_total: 1.9e9, rx_errors: 0, rx_dropped: 0, tx_errors: 0, tx_dropped: 0, link_drops: 0 },
        wlp6s0: { state: 'down', rx_bps: 0, tx_bps: 0, rx_pps: 0, tx_pps: 0, rx_bytes_total: 0, tx_bytes_total: 0, rx_errors: 0, rx_dropped: 0, tx_errors: 0, tx_dropped: 0 },
      },
      sockets: { tcp_in_use: 41 + Math.round(9 * wave(65, t, 300)), udp_in_use: 12 },
      tcp: { tcp_in_segments_ps: down / 1100, tcp_out_segments_ps: up / 200, tcp_retransmits_ps: +(0.4 * spike(66, t, 40, 0.2)).toFixed(2), tcp_failed_connects_ps: 0, tcp_resets_ps: 0.1, tcp_listen_drops_ps: 0, established: 34 },
    },
    netinfo: {
      interfaces: {
        enp5s0: { state: 'UP', mac: '02:00:5e:10:20:30', mtu: 1500, addresses: ['192.168.1.23/24', '2001:db8:1::23/64'] },
        wlp6s0: { state: 'DOWN', mac: '02:00:5e:10:20:31', mtu: 1500, addresses: [] },
      },
      default_routes: [{ gateway: '192.168.1.1', interface: 'enp5s0', metric: 100 }],
      dns: ['192.168.1.1'],
    },
    fs: Object.fromEntries(Object.entries(fs).map(([mount, [dev, fstype, size, full, mounts]]) => {
      const grown = mount === '/mnt/backup' ? Math.max(0, now - t) * 1.1e-5 : Math.max(0, now - t) * 6e-6
      const used_bytes = Math.round((full - Math.min(grown, full / 2)) * GB)
      return [mount, { device: dev, fstype, mounts, total_bytes: size * GB, used_bytes, avail_bytes: size * GB - used_bytes, used_pct: (used_bytes / size / GB) * 100, inodes_total: 0, inodes_free: 0 }]
    })),
    storage: {
      devices: { nvme0n1: { state: 'live' }, sda: { state: 'running' } },
      btrfs: { '3c1f0b52-7c1e-4b1d-9e55-0d6f2a7c9b10': { label: 'system', device_errors: { 1: { missing: 0, write_errs: 0, read_errs: 0, flush_errs: 0, corruption_errs: 0, generation_errs: 0 } } } },
      smart: {
        nvme0n1: { passed: true, temp_c: 43, percent_used: 6, available_spare_pct: 100, power_on_hours: 5210, power_cycles: 812, unsafe_shutdowns: 9, media_errors: 0, data_read_bytes: 41e12, data_written_bytes: 38e12, warnings: [] },
        sda: { passed: true, temp_c: 34, power_on_hours: 21840, power_cycles: 1460, warnings: [] },
      },
    },
    power: { hidpp_battery_0: { kind: 'Battery', status: 'Discharging', model_name: 'Wireless Mouse', scope: 'Device', capacity: 64, capacity_level: 'Normal', online: 1 } },
    helper: { state: 'running', version: '0.4.0', features: { rapl: true, proc_io: true, smart: true, net: true, connections: true, startup: true } },
    processes: {
      count: rows.length, threads: sum(rows, (r) => r.threads), states: { S: rows.length - 11, I: 10, R: 1 },
      top_cpu: top(rows, (r) => r.cpu_pct), top_memory: top(rows, (r) => r.rss_bytes), top_io: top(rows, (r) => r.read_bps + r.write_bps), groups_cpu: groups(rows, 'cpu_pct'), groups_memory: groups(rows, 'rss_bytes'),
    },
    cgroups: cgroups(rows),
  }
}

function groups(rows, key) {
  const all = {}
  for (const r of rows) {
    const g = (all[r.comm] ??= { name: r.comm, count: 0, cpu_pct: 0, rss_bytes: 0 })
    g.count++
    g.cpu_pct += r.cpu_pct
    g.rss_bytes += r.rss_bytes
  }
  return top(Object.values(all), (g) => g[key])
}

function cgroups(rows) {
  const all = {}
  for (const r of rows.filter((r) => r.cgroup.length > 1)) {
    const g = (all[r.cgroup] ??= { name: r.cgroup, cpu_pct: 0, memory_bytes: 0, pids: 0 })
    g.cpu_pct += r.cpu_pct
    g.memory_bytes += r.rss_bytes
    g.pids += r.threads
  }
  const list = Object.values(all)
  return { count: list.length, top_cpu: top(list, (g) => g.cpu_pct), top_memory: top(list, (g) => g.memory_bytes) }
}

const every = { system: 2, cpu: 2, memory: 2, pressure: 2, hwmon: 2, gpu: 2, disk: 2, net: 2, processes: 10, cgroups: 10, helper: 10, fs: 30, netinfo: 60, storage: 60, power: 60 }
const info = {
  system: { host: 'workstation', kernel: '6.17.2-arch1-1', arch: 'x86_64', distro: 'Arch Linux', boot_id: bootId, dmi: { board_vendor: 'Example Boards', board_name: 'B650 Desktop', product_name: 'Workstation', bios_vendor: 'Example Boards', bios_version: '1.40', bios_date: '03/14/2026' } },
  cpu: {
    model: 'AMD Ryzen 7 7700X 8-Core Processor', vendor: 'AuthenticAMD', driver: 'amd-pstate-epp', governor: 'powersave', energy_performance_preference: 'balance_performance', min_mhz: 400, max_mhz: 5573, temp_source: 'k10temp', power_source: 'sysman-helper',
    topology: { packages: 1, cores: 8, threads: 16, l3_groups: [{ cpus: [...Array(16).keys()], l3_kib: 32768 }] },
  },
  gpu: {
    devices: {
      [DGPU]: { name: 'NVIDIA GeForce RTX 4070', vendor_id: '0x10de', device_id: '0x2786', util_source: 'nvml', power_limit_min_w: 100, power_limit_max_w: 215, pcie_max_gen: 4, pcie_max_width: 16 },
      [IGPU]: { name: 'AMD Radeon Graphics (Raphael)', vendor_id: '0x1002', device_id: '0x164e', util_source: 'gpu_busy_percent', pcie_max_gen: 4, pcie_max_width: 16 },
    },
  },
  hwmon: { units: { curr: 'A', fan: 'rpm', in: 'V', power: 'W', temp: 'C' }, note: '', limits: { 'nvme/nvme0': { temp: { Composite: { crit: 84.8, max: 81.8 } } } }, labels: {}, scaled: {} },
  storage: { devices: { nvme0n1: { model: 'NVMe SSD 1TB', serial: 'EXAMPLE0001', firmware: '1.0', size_bytes: 1000204886016, rotational: false }, sda: { model: 'Backup Drive 2TB', serial: 'EXAMPLE0002', firmware: '2.1', size_bytes: 2000398934016, rotational: true } }, note: '' },
}
export const meta = () => ({
  type: 'meta', schema: 3, t: now, time: new Date(now * 1000).toISOString(), failed_modules: {},
  config: { general: { interval: 2, battery_interval: 5, fsync: true, fsync_every_sample: false }, retention: { log_days: 2, raw_hours: 48, rollup_1m_days: 90, rollup_15m_days: 730, proc_rollup_days: 7, events_days: 90 } },
  modules: Object.fromEntries(Object.entries(every).map(([name, s]) => [name, { interval_s: s, info: info[name] ?? null }])),
  history: { limit_bytes: 500 * MB, limit_set: false, used_bytes: 71 * MB, disk_free_bytes: 388 * GB, reduced: false, converting: false, kinds: {} },
})

/// Only the readings a tick has, as the collector sends them.
export function tick(t) {
  const all = sample(t)
  return Object.fromEntries(Object.entries(all).filter(([k]) => !every[k] || Math.round(t / 2) % (every[k] / 2) === 0))
}

const TB = '192.0.2.'
export const owners = [
  ['192.0.2.0', '192.0.2.127', 64500, 'EXAMPLECDN - Example Content Delivery, Inc.'],
  ['192.0.2.128', '192.0.2.255', 64501, 'EXAMPLE-WEB Example Web Hosting GmbH'],
  ['198.51.100.0', '198.51.100.63', 64502, 'EXAMPLERADIO Example Internet Radio'],
  ['198.51.100.64', '198.51.100.255', 64503, 'EXAMPLEVAULT - Example Backup Storage, LLC'],
  ['203.0.113.0', '203.0.113.255', 64504, 'EXAMPLEMAIL - Example Mail Cooperative'],
  ['2001:db8::', '2001:db8:ffff:ffff:ffff:ffff:ffff:ffff', 64500, 'EXAMPLECDN - Example Content Delivery, Inc.'],
]
export function connections(t) {
  const of = (cookie, comm, remote, port, rate, more = {}) => {
    const p = processes.find((p) => p.comm === comm)
    const age = more.age ?? 700 + cookie * 13
    return {
      proto: 'tcp', state: 'established', direction: 'out', local: { addr: '192.168.1.23', port: 40000 + cookie * 7 }, remote: { addr: remote, port }, uid: uids[p.user], user: p.user, cookie, since: Math.floor(now - age),
      unit: p.cgroup.split('/').at(-1), comm, pid: p.pid, start_ticks: p.ticks, rx_bytes: Math.round(rate * age * 0.4 + rate * (t - now)), tx_bytes: Math.round((rate * age) / 40 + (rate * (t - now)) / 12), rtt_us: 8000 + ((cookie * 731) % 24000), retransmits: cookie % 4 ? 0 : 1, ...more,
    }
  }
  const list = [
    ...[12, 17, 23, 31, 58, 77, 140, 171].map((n, i) => of(10 + i, 'firefox', TB + n, 443, [820e3, 41e3, 0, 9e3, 260e3, 0, 1200, 0][i])),
    ...[1, 2].map((n) => of(20 + n, 'firefox', `2001:db8:${n}::${n * 7}`, 443, 2000)),
    of(30, 'rhythmbox', '198.51.100.21', 8000, 38e3), of(40, 'thunderbird', '203.0.113.25', 993, 300), of(41, 'thunderbird', '203.0.113.25', 993, 40),
    of(50, 'syncthing', '192.168.1.40', 22000, 31e3, { direction: 'in' }), of(51, 'syncthing', '192.168.1.41', 22000, 900),
    of(60, 'systemd-resolve', '192.168.1.1', 53, 90, { proto: 'udp', state: '' }), of(70, 'sshd', '192.168.1.40', 51022, 400, { direction: 'in', local: { addr: '192.168.1.23', port: 22 } }),
  ]
  return { type: 'connections', t, total: list.length, connections: list }
}
export const listeners = () => {
  const of = (protocol, address, port, comm, inode) => {
    const p = processes.find((p) => p.comm === comm)
    return { protocol, address, port, uid: uids[p.user], inode, holders: [{ pid: p.pid, start_time: p.start, comm }] }
  }
  return {
    type: 'listeners', t: now,
    listeners: [of('tcp', '127.0.0.1', 631, 'cupsd', 1), of('tcp6', '::1', 631, 'cupsd', 2), of('tcp', '0.0.0.0', 22, 'sshd', 3), of('tcp', '0.0.0.0', 22000, 'syncthing', 4), of('tcp', '127.0.0.1', 8384, 'syncthing', 5), of('tcp', '127.0.0.1', 5432, 'postgres', 6), of('udp', '127.0.0.53', 53, 'systemd-resolve', 7)],
  }
}

const HOUR = 3600
const day = (n, h, m) => Math.floor((now + zone - n * 86400) / 86400) * 86400 - zone + h * HOUR + m * 60
/// The nightly backup's last runs, oldest first; the two last ones failed.
export const backups = [6, 5, 4, 3, 2, 1, 0].map((n) => day(n, 2, 0)).filter((t) => t < now - 600).slice(-6)
export const invocation = (i) => (0x51b0c4d2 + i * 0x1010101).toString(16).padStart(8, '0').repeat(4)
