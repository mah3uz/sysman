import { backups, boot, invocation, processes } from './machine.js'

const us = (s) => BigInt(Math.round(s * 1e6))
const MB = 2 ** 20

// name, description, state, enabled, what else is known
const system = [
  ['backup.service', 'Nightly backup of /home to the backup drive', 'failed', 'static', { failed: true, by: ['backup.timer'] }],
  ['NetworkManager.service', 'Network Manager', 'running', 'enabled'],
  ['bluetooth.service', 'Bluetooth service', 'running', 'enabled'],
  ['containerd.service', 'containerd container runtime', 'running', 'enabled'],
  ['cronie.service', 'Command Scheduler', 'running', 'enabled'],
  ['cups.service', 'CUPS Scheduler', 'running', 'enabled', { by: ['cups.socket'] }],
  ['dbus-broker.service', 'D-Bus System Message Bus', 'running', 'enabled'],
  ['fstrim.service', 'Discard unused blocks on filesystems from /etc/fstab', 'dead', 'static', { by: ['fstrim.timer'] }],
  ['gdm.service', 'GNOME Display Manager', 'running', 'enabled'],
  ['nftables.service', 'Netfilter Tables', 'exited', 'enabled'],
  ['polkit.service', 'Authorization Manager', 'running', 'static'],
  ['postgresql.service', 'PostgreSQL database server', 'running', 'enabled'],
  ['sshd.service', 'OpenSSH Daemon', 'running', 'enabled'],
  ['systemd-journald.service', 'Journal Service', 'running', 'static'],
  ['systemd-logind.service', 'User Login Management', 'running', 'static'],
  ['systemd-resolved.service', 'Network Name Resolution', 'running', 'enabled'],
  ['systemd-timesyncd.service', 'Network Time Synchronization', 'running', 'enabled'],
  ['systemd-udevd.service', 'Rule-based Manager for Device Events and Files', 'running', 'static'],
  ['udisks2.service', 'Disk Manager', 'running', 'enabled'],
  ['upower.service', 'Daemon for power management', 'running', 'disabled'],
  ['backup.timer', 'Nightly backup', 'waiting', 'enabled', { starts: ['backup.service'] }],
  ['fstrim.timer', 'Discard unused filesystem blocks once a week', 'waiting', 'enabled', { starts: ['fstrim.service'] }],
  ['systemd-tmpfiles-clean.timer', 'Daily Cleanup of Temporary Directories', 'waiting', 'static', { starts: ['systemd-tmpfiles-clean.service'] }],
  ['cups.socket', 'CUPS Scheduler', 'running', 'enabled', { starts: ['cups.service'], listen: [['Stream', '/run/cups/cups.sock'], ['Stream', '127.0.0.1:631'], ['Stream', '[::1]:631']] }],
  ['dbus.socket', 'D-Bus System Message Bus Socket', 'running', 'static', { starts: ['dbus-broker.service'] }],
  ['systemd-journald.socket', 'Journal Sockets', 'running', 'static', { starts: ['systemd-journald.service'] }],
  ['mnt-backup.mount', '/mnt/backup', 'mounted', 'generated'],
  ['boot.mount', '/boot', 'mounted', 'generated'],
  ['graphical.target', 'Graphical Interface', 'active', 'static'],
  ['multi-user.target', 'Multi-User System', 'active', 'static'],
  ['network-online.target', 'Network is Online', 'active', 'static'],
]
const user = [
  ['org.gnome.Shell@wayland.service', 'GNOME Shell on Wayland', 'running', 'static'],
  ['pipewire.service', 'PipeWire Multimedia Service', 'running', 'enabled'],
  ['pipewire-pulse.service', 'PipeWire PulseAudio', 'running', 'enabled'],
  ['wireplumber.service', 'Multimedia Service Session Manager', 'running', 'enabled'],
  ['syncthing.service', 'Syncthing - Open Source Continuous File Synchronization', 'running', 'enabled'],
  ['sysmand.service', 'sysman collector', 'running', 'enabled'],
  ['gnome-terminal-server.service', 'GNOME Terminal Server', 'running', 'static'],
  ['localsearch-3.service', 'Localsearch file system data miner', 'running', 'static'],
  ['graphical-session.target', 'Current graphical user session', 'active', 'static'],
]

const kind = (name) => name.slice(name.lastIndexOf('.') + 1)
const states = { failed: ['failed', 'failed'], dead: ['inactive', 'dead'], mounted: ['active', 'mounted'], waiting: ['active', 'waiting'], exited: ['active', 'exited'], active: ['active', 'active'] }

function build([name, description, state, file, more = {}], own) {
  const [active, sub] = states[state] ?? ['active', 'running']
  const mine = processes.filter((p) => p.cgroup.endsWith(`/${name}`))
  const main = mine[0]
  const failedAt = backups.at(-1) + 212
  const since = more.failed ? failedAt : main ? main.start : boot + 6
  const strings = (list) => ['as', list]
  const unit = {
    Id: ['s', name], Names: strings([name]), Description: ['s', description], LoadState: ['s', 'loaded'], ActiveState: ['s', active], SubState: ['s', sub], UnitFileState: ['s', file], UnitFilePreset: ['s', 'disabled'],
    FragmentPath: ['s', `${name.startsWith('backup') ? '/etc' : '/usr/lib'}/systemd/${own ? 'user' : 'system'}/${name}`], DropInPaths: strings([]), Triggers: strings(more.starts ?? []), TriggeredBy: strings(more.by ?? []),
    WantedBy: strings(file === 'enabled' ? [kind(name) === 'timer' ? 'timers.target' : own ? 'default.target' : 'multi-user.target'] : []), RequiredBy: strings([]), BoundBy: strings([]), UpheldBy: strings([]), ConsistsOf: strings([]),
    Requires: strings(['sysinit.target']), Requisite: strings([]), BindsTo: strings([]), Wants: strings([]), Before: strings(['shutdown.target']), After: strings(['basic.target']), CanStart: ['b', true], CanStop: ['b', true], CanReload: ['b', false],
    ActiveEnterTimestamp: ['t', active === 'active' ? us(since) : 0n], InactiveExitTimestamp: ['t', us(more.failed ? backups.at(-1) : since)], ActiveExitTimestamp: ['t', more.failed ? us(failedAt) : 0n], InactiveEnterTimestamp: ['t', active === 'active' ? 0n : us(since)],
    InvocationID: ['ay', Buffer.from(more.failed ? invocation(backups.length - 1) : invocation(40 + name.length), 'hex')],
  }
  const service = {
    Result: ['s', more.failed ? 'exit-code' : 'success'], MainPID: ['u', main?.pid ?? 0], NRestarts: ['u', 0], ExecMainCode: ['i', more.failed ? 1 : 0], ExecMainStatus: ['i', more.failed ? 11 : 0], Type: ['s', main ? 'simple' : 'oneshot'],
    MemoryCurrent: ['t', mine.length ? BigInt(mine.reduce((n, p) => n + p.mb, 0) * MB) : 2n ** 64n - 1n], CPUUsageNSec: ['t', BigInt(Math.round(mine.reduce((n, p) => n + p.cpu, 0.02) * 2.1e11))], TasksCurrent: ['t', mine.length ? BigInt(mine.reduce((n, p) => n + p.threads, 0)) : 2n ** 64n - 1n],
    ControlGroup: ['s', main?.cgroup ?? ''],
  }
  if (more.listen) service.Listen = ['a(ss)', more.listen]
  return { name, description, active, sub, file, path: unit.FragmentPath[1], unit, service }
}

export const managers = { system: system.map((u) => build(u, false)), user: user.map((u) => build(u, true)) }

/// What the journal has of the nightly backup.
export function* backupLog() {
  for (const [i, at] of backups.entries()) {
    const failed = i >= backups.length - 2
    const run = { UNIT: 'backup.service', INVOCATION_ID: invocation(i), PRIORITY: 6, SYSLOG_IDENTIFIER: 'systemd', _COMM: 'systemd', _EXE: '/usr/lib/systemd/systemd', _PID: 1, _UID: 0, _SYSTEMD_UNIT: 'init.scope' }
    const said = { _SYSTEMD_UNIT: 'backup.service', _SYSTEMD_INVOCATION_ID: invocation(i), PRIORITY: 6, SYSLOG_IDENTIFIER: 'backup', _COMM: 'rsync', _EXE: '/usr/bin/rsync', _PID: 21000 + i * 90, _UID: 0, _TRANSPORT: 'stdout' }
    yield [at, { ...run, MESSAGE: 'Starting Nightly backup of /home to the backup drive...', MESSAGE_ID: '7d4958e842da4a758f6c1cdc7b36dcc5' }]
    yield [at + 1, { ...said, MESSAGE: 'sending incremental file list' }]
    yield [at + 96, { ...said, MESSAGE: 'Pictures/2026/harbour/' }]
    if (failed) {
      yield [at + 211, { ...said, PRIORITY: 3, MESSAGE: 'rsync: [receiver] write failed on "/mnt/backup/home/Pictures/2026/harbour/0412.raw": No space left on device (28)' }]
      yield [at + 211.2, { ...said, PRIORITY: 3, MESSAGE: 'rsync error: error in file IO (code 11) at receiver.c(381) [receiver=3.4.1]' }]
      yield [at + 212, { ...run, PRIORITY: 5, MESSAGE: 'backup.service: Main process exited, code=exited, status=11/n/a', MESSAGE_ID: '98e322203f7a4ed290d09fe03c09fe15', EXIT_CODE: 'exited', EXIT_STATUS: 11 }]
      yield [at + 212.01, { ...run, PRIORITY: 4, MESSAGE: "backup.service: Failed with result 'exit-code'.", MESSAGE_ID: 'd9b373ed55a64feb8242e02dbe79a49c', UNIT_RESULT: 'exit-code' }]
      yield [at + 212.02, { ...run, PRIORITY: 3, MESSAGE: 'Failed to start Nightly backup of /home to the backup drive.', MESSAGE_ID: 'be02cf6855d2428ba40df7e9d022f03d', JOB_RESULT: 'failed', JOB_TYPE: 'start' }]
    } else {
      yield [at + 388, { ...said, MESSAGE: `sent ${(1.2 + i * 0.3).toFixed(2)}G bytes  received 81.4K bytes` }]
      yield [at + 389, { ...run, MESSAGE: 'backup.service: Deactivated successfully.', MESSAGE_ID: '7ad2d189f7e94e70a38c781354912448' }]
      yield [at + 389.1, { ...run, MESSAGE: 'Finished Nightly backup of /home to the backup drive.', MESSAGE_ID: '39f53479d3a045ac8e11786248231fbf', JOB_RESULT: 'done', JOB_TYPE: 'start' }]
    }
  }
}
