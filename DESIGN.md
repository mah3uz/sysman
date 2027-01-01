# sysman — design

A Linux system monitor: a collector daemon (`sysmand`) that records metrics, and a
GPUI app (`sysman`) that shows them live and as history.

## Decisions

| Topic | Decision |
| --- | --- |
| Order | Collector first, then the app. |
| History | SQLite, plus a small crash log whose last samples are forced to disk. |
| Live data | The daemon serves it over a Unix socket. |
| Paths | XDG directories. |
| Marks | `sysman mark` writes the app's own `marks.json` under a file lock, so it needs no running program and the socket has no request that reads or deletes one. |
| DB model | Numeric series with rollups; list-shaped data as JSON snapshots. |
| Processes | Every process recorded every 10 s (48 h raw, 7 days of 1-minute rollups); top N in the crash log; the full table also on the socket. Each instance's parent pid and cgroup path are recorded once, when it is first seen, so the app can say why a process ran after it has exited. |
| Crash log | A ring file of compressed samples, a day or two of them; `sysmand --log` prints it as JSON Lines. |
| NVIDIA | NVML in-process; after an NVML timeout, `nvidia-smi` with a kill timeout until restart. |
| Hardware | Vendor-neutral records. GPUs: NVIDIA, AMD, Intel (i915 and xe), generic DRM fallback. CPUs: x86 (AMD, Intel). |
| Verification | This machine for AMD CPU, NVIDIA and amdgpu. Fixtures built from kernel docs for the rest, marked unverified on hardware. |
| Sensors | Super I/O chips (nct67xx) read every 10 s, everything else every 2 s. |
| App design | `docs/APP-DESIGN.md`. v1 has every screen, Disk Map included. |
| Alerts | Evaluated in `sysmand` (so they fire with the app closed), freedesktop notifications; after the app's core screens. |

## Non-negotiables

1. **The last readings before a crash are on disk.** A sample that shows danger,
   and every one for two minutes after it, is on disk before the next tick. A
   calm machine loses at most 30 s in a power cut, nothing when only `sysmand`
   dies. See "When the crash log is forced".
2. **One failing source does not stop the others.** Every collector runs on its
   own thread; a tick never waits on a collector past its deadline.

## Layout

```
Cargo.toml                 workspace
crates/schema              record types (serde), shared by daemon and app
crates/config              config.toml types, paths, and comment-preserving edits, shared by daemon and app
crates/journal             systemd journal reader, log categories and findings, package history parsers, log files
crates/store               readings in `history.db`: the block format, packing, conversion and reading, shared by daemon and app
crates/redact              removes passwords and tokens from command lines, for the log reader, the daemon and the helper; no dependencies
crates/sysmand             daemon: config, collectors, scheduler, crash log, SQLite, socket
crates/sysman-helper       optional privileged helper: RAPL, /proc I/O, SMART, eBPF network
crates/data                what the app reads of the system and the history; knows nothing of windows
crates/sysman              GPUI app
crates/sysmanctl           the same questions answered in a terminal; reads only
dist/sysmand.service       systemd user unit
dist/completions/          shell completion for sysmanctl
dist/sysmanctl.1           manual page
dist/sysman-helper.service systemd system unit for the helper (not enabled)
dist/arch, dist/deb        Arch and Debian packaging; dist/install.sh for other distributions
```

| What | Path |
| --- | --- |
| Config | `$XDG_CONFIG_HOME/sysman/config.toml` (default `~/.config/sysman/config.toml`) |
| History | `$XDG_DATA_HOME/sysman/history.db` (default `~/.local/share/sysman/`) |
| Crash log | `$XDG_DATA_HOME/sysman/log/samples.ring` |
| Socket | `$XDG_RUNTIME_DIR/sysman.sock` |
| Service | `~/.config/systemd/user/sysmand.service` (installed from `dist/`) |

## Daemon

### Collectors

```rust
trait Collector: Send {
    fn meta(&mut self) -> Option<Value> { None }
    fn sample(&mut self) -> anyhow::Result<Option<Value>>;
}
```

Modules are registered in `MODULES` (`collector.rs`) with a default interval,
whether the database keeps a JSON snapshot of them, and which of their fields
stay out of the crash log. All `/proc` and `/sys` reads go through `Sys`, whose
root points at a fixture directory in tests. A constructor error disables the
module and is listed in the meta record's `failed_modules`. One bad entity (a
malformed process, a vanished device) is skipped, never a module failure.

| Module | Interval | Snapshot | Notes |
| --- | --- | --- | --- |
| system, cpu, memory, pressure, hwmon, gpu, disk, net | 2 s | | |
| processes, cgroups | 10 s | | `processes.table` (all rows) stays out of the crash log |
| helper | 10 s | | |
| fs | 30 s | | |
| netinfo, storage, power | 60 s | yes | |

### Scheduling and isolation

- Ticks land on multiples of the base interval on the wall clock;
  `tick = round(now / base)`; a module runs when `tick % every == 0`.
- The first tick after a start samples every module, so slow modules are
  present immediately (in the log after every reboot, and on the socket).
- Each module owns a worker thread. The scheduler collects replies until all
  arrive or the deadline (`0.75 × base`) passes. A module past the deadline gets
  `errors.<name> = "timeout…"`; while its previous request is still running it is
  not sent another and gets `"busy: still running since …"`. Late replies are
  discarded. Panics are caught and recorded as errors.
- At startup every collector is sampled once and the result discarded, to prime
  rate counters.

### GPU isolation

NVML runs on an inner thread with a 1.0 s deadline (inside the tick deadline,
so the switch is recorded). On the first timeout the thread is abandoned and
`gpu.backend_errors.<pci>` reports the switch; `nvidia-smi` is used from then on
as a child that is killed and never waited on after 1.0 s, with at most one
outstanding. A runtime-suspended GPU is not read, so polling never wakes it.

### Sensor cost

The nct67xx Super I/O driver re-reads every register over port I/O whenever its
cache is older than ~1.5 s; at 2 s polling that alone cost ~4.6% of a core.
`[modules.hwmon] chip_intervals` maps chip-name prefixes to seconds (longest
match wins); the default is `{ nct67 = 10 }`. Measured whole-daemon cost with
defaults: ~2% of one core.

### Sensor labels and scaling

`[modules.hwmon] sensors` maps a chip key (`name/device`) and a sensor's file
stem (`in1`, `fan7`) to `label`, `multiply` and `offset`. Stems, not labels,
name the sensor, because the label is what config changes; libsensors configs
use them too.

- **Scaling** is `reading × multiply + offset`, rounded to the sysfs unit,
  applied in the collector to values and limits (a negative multiplier swaps
  `min`/`max` and `lcrit`/`crit`), so the crash log and history hold the same
  number. The meta's `info.scaled` lists every scaled sensor; meta records are
  kept forever, so a step in a series where scaling began is on record.
- **Labels** are display names only. The sample key stays the chip's own label
  or the stem, so series paths never depend on config and a label never splits
  or orphans history. `info.labels` carries them (`HwmonMeta::label`); the app
  shows them in Hardware, Energy and Explorer.
- **Not libsensors syntax.** A `compute` line is an expression plus its inverse
  (for writing limits) inside a `chip` block with wildcard and bus matching.
  Voltage dividers and offsets, what board configs use it for, are linear, and
  `multiply` and `offset` express them without an expression parser; a
  nonlinear `compute` cannot be carried over.
- A stem of an unknown kind, an empty label, or a zero or non-finite multiplier
  fails the module's start, like a zero `chip_intervals` entry. A setting that
  matches no discovered sensor is printed to stderr at startup and otherwise
  ignored, since chips can be absent on a given boot.

### Network counters

`net` differences the kernel's counters itself, one key per source, so a counter
that is missing leaves its series out and does not become a zero.

- TCP, for the whole machine, loopback included: segments and retransmits
  (`InSegs`, `OutSegs`, `RetransSegs`), connections that never opened
  (`AttemptFails` → `tcp_failed_connects_ps`) and that ended with a reset
  (`EstabResets` → `tcp_resets_ps`) from `/proc/net/snmp`, and connections a busy
  service here did not take (`ListenDrops` → `tcp_listen_drops_ps`) from
  `/proc/net/netstat`. The last three keep three decimals, so one event in a
  minute-long interval is not rounded away.
- Per adapter, `link_drops`: how often the link went down since the last sample,
  from `carrier_down_count`, which also sees a link that was back within the
  interval. It is written only when there were any. A steady adapter stores
  nothing, and a rule on it (`above = 0`) sees no series until the first drop.
- A counter that goes backwards (an adapter plugged in again) counts as none
  for one sample.

Cost of the three TCP series and the link counter, 2026-12-30 on the desktop
below, five minutes, before and after side by side: 0.057 → 0.063% of one core
and 22 MB with `net` alone; 2.34 → 2.39% and 65 → 69 MB for the whole daemon,
where the difference is mostly noise. Each series is 43,200 points a day.

### Footprint budget

`sysmand` is always running, and most people run it on a modest laptop. Every
collector or daemon change measures the daemon's average CPU and RSS before and
after it (release builds, the same machine, a few minutes each), judges the
difference for a modest laptop rather than for the machine it was measured on,
and reports both numbers with the change. Work proportional to the number of
processes belongs once per process instance, not once per tick.

Reference point, 2026-10-22, on a 32-thread desktop with ~700 processes: 2.6% of
one core on average, 85 MB RSS, 23 threads. About 11,600 new process instances
a day (≈1.3 per 10 s tick).

Every client connection is a thread, and glibc by default spreads threads over
32 or more pools that each keep what their largest reply took. `sysmand` allows
two pools, maps large buffers on their own, and gives free pages back once a
minute, so resident memory follows what is in use. Two pools hold while the
collectors' threads mostly wait; one that computes in parallel would contend.

### Writers

1. **Crash log** (scheduler thread): each sample is written to the ring file
   before the next tick and forced to disk as described below. A meta record at
   startup and at local midnight.
2. **SQLite** (own thread, bounded queue; when full, records are dropped and
   counted, so the database never delays the crash log). WAL,
   `synchronous=NORMAL`. Events, alerts and meta records are written at once,
   each record in its own transaction. Samples are held in memory and written
   in one transaction by the first sample of the next minute, with the 1-minute
   rollups that minute closes.

#### The crash log's file

`log/samples.ring` is 32 MB for each of `retention.log_days` (at most 256 MB),
all of it written once when it is made. A sample then overwrites the oldest one
in place, so forcing it changes no file size or extent, which is most of the
cost on ext4 and XFS.

- **A record** starts on a 4 KB block: magic, CRC-32 of the rest, sequence
  number, packed and unpacked length, then JSON lines packed with zstd. It holds
  the samples since the last forced write and is rewritten as they come. Once
  forced it is not touched until the ring comes round, so a power cut can only
  tear samples that were never promised.
- **Reading** takes the records whose CRC is right, in sequence order: a clock
  can be set back. Torn, lost and half overwritten ones are left out.
- **What it holds that `history.db` does not**: the minute not yet written
  there, text values (throttle reasons, link and power states) and each GPU's
  processes. Per-core values, sensors and errors are in both.
- **How far back** depends on the state: a calm 30 s share a few blocks, a
  forced sample takes one or two of its own. The default 64 MB holds, on a
  32-thread desktop with 15 kB samples, 27 h of calm ones at 2 s and 45 h at
  5 s, and 6 h or 14 h when each is forced.
- **One writer**, held by a lock on the file. Another `log_days` makes a new
  file with the newest samples that fit. A disk too full for the whole ring gets
  4 MB until the next start.
- **Daily `.jsonl` files** of older versions are still read, and deleted after
  `log_days`.

Written to disk for 240 samples of 15 kB, measured at the block device of a
virtual machine:

| | ext4 | btrfs |
| --- | --- | --- |
| append to a file, each forced | 9.3 MB | 28.2 MB |
| ring, each forced | 1.5 MB | 24.3 MB |
| ring, every 6th forced (calm at 5 s) | 0.5 MB | 3.5 MB |
| ring, every 15th forced (calm at 2 s) | 0.4 MB | 1.8 MB |

btrfs never overwrites in place, so only the fewer forced writes help there.

#### When the crash log is forced

A forced write costs several times the sample itself in filesystem metadata, so
`danger.rs` decides from each sample whether it is worth one. It is when 30 s
have passed since the last one, and while any of these holds and for 120 s after:

| Reading | Danger |
| --- | --- |
| processor | 80% busy, a rise of 50 points in one tick, or 85 °C. Without a temperature, 50% busy |
| graphics card | 85 °C, 60% of its power limit, or slowed for heat or a power brake. With neither temperature nor limit, 90% busy |
| board and drive sensors | a temperature at its `max` or within 10 °C of `crit`; a voltage outside its limits |
| memory | under 10% available with under 25% of swap free; a kill for memory; all tasks stalled 10% of the time |
| disk | all tasks stalled 60% of the time |
| drives | a new media, btrfs or SMART error, a dead controller, a drive that is gone |
| battery | 10% or less and discharging |
| failures | a module or GPU that stops answering, a kernel message of priority `err` or worse |
| time | a start, a wake-up, a clock set back |

- **Limits a board never set** are common, so a sensor counts only once it has
  been read inside its limits.
- **No processor readings** (the module off or failing) means every sample is
  forced: nothing else tells calm from danger on every machine.
- **Errors count when they are new**: a GPU that never answers does not force
  for ever.
- `fsync_every_sample = true` forces every sample, `fsync = false` none.

#### When the database is written

A minute is written as one compressed record for each kind of reading (see
Packed readings), so it changes a few pages rather than one per series and per
process. A process's row is written with its first readings, and its `last_t`
only once it is gone, as each would otherwise change a page per process.

- **Written earlier**: the first sample after a start, on a `suspend` event, on
  SIGTERM or SIGINT, before a prune, when more than 8 MB is held, and on the
  socket's `flush`.
- **A write that fails** (a full disk) keeps what is held for the next try, and
  drops it past 8 MB. A process first seen in what was dropped is new again.
- **A kill or a power cut** loses what is held, never the database's
  integrity; a power cut also what the kernel had not written yet. At the next
  start the samples newer than the newest stored one are read back from the last
  4 MB of the crash log. It has no process table, so the processes
  keep a gap of up to a minute there. A sample is read back only when
  its time is past everything stored, so none is counted twice.
- **Checkpoints** run every 4,000 WAL pages (16 MB) rather than SQLite's 1,000,
  which writes about a seventh less; more pages save little beyond that.
- **One collector** at a time: it locks `sysmand.lock` in the data folder before it
  opens the database and until it ends, and a second one stops with a message.
  `--once` and `--log` take no lock.

### Database

```sql
series     (id, path UNIQUE)
recent     (n, kind, first_t, last_t, data)              PK (n)
packed_points, packed_rollup_1m, packed_rollup_15m, packed_proc_points, packed_proc_rollup_1m
           (key, data)                                   PK (key)
packing    (kind, upto_n, before_t, next_group)          PK (kind)
converting (kind, next_key)                              PK (kind)
alive      (one, data)                                   a single row
snapshots  (module, t, data)                             PK (module, t)
errors     (t, module, message)                          PK (t, module)
meta       (t, data)
procs      (id, pid, start_time, comm, cmdline, user, first_t, last_t, ppid, cgroup_id)  UNIQUE (pid, start_time)
cgroups    (id, path UNIQUE)
events     (t, kind, key, boot_id, summary, data)        PK (t, kind, key)
events_state (name PRIMARY KEY, value)
programs   (id, exe, comm)                               UNIQUE (exe, comm)
units      (id, name UNIQUE)
execs      (t_us, pid, ppid, uid, program_id, parent_id, unit_id, cmdline, t_end_us, status)  PK (t_us, pid)
exec_hourly (t, uid, program_id, parent_id, unit_id, count, failed, first_us, last_us)  PK (t, uid, program_id, parent_id, unit_id)
conn_1m    (t, owner_id, dir, proto, remote, port, count, failed, rx, tx, retransmits, rtt_min_us)  PK (t, owner_id, dir, proto, remote, port)
conn_hourly (same)
conn_owners (id, uid, unit_id, program_id)               UNIQUE (uid, unit_id, program_id)
```

In the tables from `programs` on `t_us` and the other `_us` are microseconds,
`status` is the raw wait status, `port` is the service's port and never the
ephemeral one, and an unknown unit, program or parent is id 0, so primary keys
hold no nulls. `remote` is the address itself, 4 bytes for IPv4 and 16 for IPv6.
`conn_owners`, `units` and `programs` rows nothing refers to are pruned, so a
writer looks their ids up in each transaction and never remembers them.

- `t` is integer Unix seconds.
- **Series** are the numeric (and boolean) leaves of a sample, named by JSON
  pointer (RFC 6901), e.g. `/hwmon/k10temp~10000:00:18.3/temp/Tctl`. Leaves under
  an array of objects are not series (a ranked list's index has no identity), so
  devices are keyed by stable id in maps, never in arrays. `null` is skipped.
- **Rollups**: 1-minute buckets accumulate in memory and are written when the
  minute closes. Their 15-minute buckets are made when the minutes are packed,
  and worked out from the minutes by the reader until then. On startup, minutes a previous run left open are
  rebuilt from raw points, so a restart loses nothing.
- **Processes**: one `procs` row per process instance (pid + start time, so a
  reused pid is a new process), one reading per process per 10 s. `alive` holds
  the newest scan written, as (id, time): `procs.last_t` is behind for a process
  in it, so the app reads `procs` through `History::seen()` wherever `last_t`
  matters. The next daemon settles what a killed one left there. There is no
  index on the name: a search looks inside names, so it reads them all anyway.
  `ppid` and `cgroup_id` are the parent and the cgroup when the instance was
  first seen, which is when its row is first in `processes.table` (at least one
  tick after it started), and are never updated. The `processes` collector reads
  `/proc/<pid>/cgroup` only then, and puts the path (the `name=systemd` line of a
  v1 hybrid unless it is the root, else the `0::` line, else the first line) in
  that one table row, after the top lists are taken, so it reaches neither the
  crash log nor `snapshots`. Paths are interned in `cgroups`. Both are NULL for
  rows recorded before they were, and when the cgroup could not be read (the
  process had exited); a row from before that is still running gets them from
  the first sample after the upgrade. Passwords, tokens and keys are replaced by
  `***` in `cmdline` before it is cut to `cmdline_max`, in the whole sample, so
  neither the history nor the crash log holds what the rules recognise. This is
  best effort, and the socket's `processes` reply shows command lines as they are.
- **Schema changes** are applied on open, in one transaction: `SCHEMA`
  creates missing tables, then each of `ADDED_COLUMNS` missing from its table is
  added with `ALTER TABLE … ADD COLUMN`. New databases take the same path, so a
  new and an upgraded database have the same shape. An existing database is
  never rebuilt, except by the conversion below, and that connection tables in
  the layout of a development build (a `remote_id` column) are dropped and
  created anew. `ALTER TABLE … RENAME` fails while the views below exist; adding
  a column does not.
- **Retention** runs hourly. Readings go by whole blocks, so they stay up to one
  block span longer; a process stays as long as its last block. When it
  deletes `procs` rows, `cgroups` rows no process refers to go with them.
Connection history and the programs that started are pruned in transactions of their
own, so a failure there costs no sample; it runs with the recording off as well.

| Data | Default retention | Key |
| --- | --- | --- |
| points, process points, `snapshots`, `errors` | 48 h | `raw_hours` |
| 1-minute rollups | 90 days | `rollup_1m_days` |
| 15-minute rollups | 730 days | `rollup_15m_days` |
| process 1-minute rollups, `procs`, `cgroups` | 7 days | `proc_rollup_days` |
| `events` | 90 days | `events_days` |
| `conn_1m` | 24 h, and within `max_mb` | |
| `conn_hourly`, `conn_owners` | 7 days, and within 100 MB | `[connections] days`, `max_mb` |
| `execs` | 24 h, and within `max_mb` | `[activity] raw_hours` |
| `exec_hourly` | 7 days, and both within 200 MB | `[activity] days`, `max_mb` |
| Crash log | 64 MB, a day or two | `log_days` × 32 MB |
| `meta`, `events_state` | forever | |
| all of `history.db` | 2 % of its disk, from 50 to 500 MB | `max_mb` |

#### The size limit

`[retention] max_mb` bounds the whole database beside the days above; at least 50.
Unset, it is 2 % of the disk, no more than 500 MB and no less than 50. It counts
the pages in use, the connection history and the programs that started with them
(whose own `max_mb` stay within it), but neither the write-ahead log (up to 64 MB) nor the crash log.

- Over the limit, `Db::trim_some` removes one block span or hour in a transaction,
  as part of the normal upkeep and with its rest between steps, until 95 % is in
  use. The order is: programs that started, but the last 6 hours; points and process points (with `snapshots` and `errors`) but
  the last 6 hours; 1-minute rollups of processes and series; connections; hourly
  counts of programs; events
  of routine kinds (`boot`, `suspend`, `resume`, `packages`, a clean `boot_end`),
  500 at a time; 15-minute rollups; then the last hours of detail, programs at the very end. Within one level
  the oldest span goes, of both kinds in it. The last hour always stays, and so do
  alerts, crashes, OOM kills, failed units and power cuts.
- `procs` rows go with the last block that could name them.
- "Old" is seen from the newest sample. Under a clock that is far behind, nothing
  recorded after it is removed, so the limit waits until the clock is right.
- When nothing is left to remove, that is said once and tried every ten minutes.
- Free pages go back to the disk by incremental vacuum. Up to 8 MB or a tenth of the
  file stay for the next blocks, but never so many that the file passes the limit.
- While an old history is converted the limit waits, as that makes it many times
  smaller. It holds from when the old tables are gone, before the `VACUUM`: what is
  removed then is less for it to copy.

#### A nearly full disk

When less than 5 % or 2 GiB of the disk is free, whichever is smaller, only
15-minute rollups, events, alerts and `meta` are written, until a quarter more than
that is free. The disk is looked at once a minute. What is stored stays, as long as
its days and the limit allow. Live values, the socket, the alert rules and the crash
log go on as they were. The journal says when it begins and ends.

A quarter must hold each sample once, however the two ways of recording follow each
other:

- The change comes between two minutes. At the beginning every open minute is closed
  and written, so no minute is recorded in both ways.
- Samples are then added up in memory for each quarter, and added to the stored
  quarter when it ends, on `flush`, on a stop, and when full recording resumes. A
  quarter may so be written in parts, beside minutes that are still to be packed;
  parts of one quarter add up.
- No reading tells how far this has come, so `history/counted_to` in `events_state`
  has the time of the newest sample counted, in the same transaction. After a kill
  only newer samples are read back from the crash log, and only newer points reopen
  a minute. `history/reduced` lets a restart go on in the same way.

#### What `meta` says of it

`meta.history` (`schema::history::History`): `limit_bytes` and `limit_set` (the user's
own, or worked out from the disk), `used_bytes`, `disk_free_bytes`, `reduced`,
`converting`, and in `kinds`, for `points`, `minutes`, `quarters`, `processes`,
`connections` and `events`, their `bytes` and `oldest` time. The rest of `used_bytes`
is series names, `meta` and free space inside pages. It is published again each hour,
after a removal, and when `reduced` changes; subscribers get such a `meta` line as they
do at midnight. The oldest times are read each hour. Bytes come from `dbstat`, which
reads the whole file (500 MB packed: 0.07 s of CPU, 0.2 s from an NVMe drive, seconds
from a hard disk), so they are counted every 6 hours and after a removal, one kind a
step, and kept over a restart.

### Packed readings

The `store` crate is the only code that reads or writes readings. Five kinds are
kept, each value by its series or process and time:

- points: the value;
- 1-minute and 15-minute rollups: min, avg, max and count;
- process points: `cpu_pct`, `rss_bytes`, `threads`, `fds`, `read_bps`, `write_bps`;
- process 1-minute rollups: avg and max of CPU and memory, max of threads and
  files, avg of the rates, and count.

How they are stored:

- **A block** holds one kind for 16 neighbouring series or processes over 1 hour
  (points), 6 hours (1-minute rollups) or 1 day (15-minute rollups). Its key is
  `slot << 32 | id / 16`, so blocks are appended in time order and old ones are
  deleted from one end. Blocks of one series are 10 to 60 % larger; 64 to a block
  gain little and cost a chart more.
- **Its bytes** are a version (1) and one zstd frame with a checksum. Inside are
  the ids, the times as changes of their step, then the values column by column:
  decimals as whole numbers of their last digit, averages as what is left of
  `max * count - sum`, and anything else as the changed bits of the number.
- **Nothing is rounded**: every value comes back bit for bit, NaN and infinities
  included. An average joined from the same parts in another order (a clock set
  back, two writes of one minute) can differ in its last bits.
- **A damaged block** fails its checksum and is a gap where it was, with a message;
  the blocks beside it still read.
- **Recent readings** wait in `recent`, a record for each write. Once an hour has
  ended ten minutes ago it is packed: `Db::step` moves about 16,000 rows in a
  transaction, then rests 19 times as long as that took and at least a second.
  `packing` says how far it has come, in the same transaction: a reader takes
  groups below `next_group` from the blocks and the rest from `recent`. So each
  reading is there exactly once wherever a kill or a power cut comes.
- **A reader** keeps one transaction open for all its queries, as rows move
  between tables; `Reader` refuses to run without one. The app opens a `History`
  for each load rather than keeping it, as a long read holds up the WAL's reuse.

**A history from before blocks** is converted in the background. `migrate` renames
its tables to `old_*` at once and creates the new ones; readings are then packed
a few groups at a time, oldest first, with the same rest between steps.
`converting` marks how far each table is, and readers use the old rows from
there on, so charts are whole all the while and a kill costs one step. A
finished table is emptied 20,000 rows at a time. Which rows there are is asked of
the table and never of `procs`: a clock set back leaves readings outside their
process's `first_t` and `last_t`. Then one `VACUUM` rewrites the
database, which also turns on incremental vacuum, so that space can later be
given back. No sample is written while it runs, so what it needs is first read
into the page cache, 100 ms at a time with the same rest: every row, and through
`dbstat` every index, but not the free pages. The conversion waits while less
than 256 MB is free, says so once, and tries again every ten minutes. For its
steps free pages in the database count as free, down to 64 MB on the disk for the
write-ahead log; the `VACUUM` needs the 256 MB and twice the packed size on the
disk. SQLite makes its temporary copy in the data folder too (`SQLITE_TMPDIR`),
so that is the disk that is looked at. New readings are written and packed
meanwhile.

Views with the old tables' names select from a table called "a newer sysman
wrote this history; update sysman to use it", which is the error an older app or
daemon then shows. A later format raises `user_version`, which this one refuses.

### Connection history

A thread of its own (`conns`) records who connected where. With
`[connections] enabled = false` it is not started.

- Every 10 s it reads the same socket table as the `connections` request. In
  between it listens for the kernel's notice of each TCP socket that is
  destroyed (`SKNLGRP_INET_TCP_DESTROY` and its IPv6 twin, which need no
  privilege). A notice has the socket's cookie, the same number as in the table,
  and its final counters, so a connection that opens and closes between two
  readings is still counted. At start one test socket is opened and closed; if
  its notice does not come, the daemon says so and records from the table alone.
- A notice names no owner: by then the process has let go of the socket. A
  connection seen in the table has its user, unit and program; one that lived
  only between two readings has only its address, port and bytes, with `uid` −1.
  Programs of other users are not known either, only their unit and uid.
- `count` is connections first seen in that minute, so a long one adds its bytes
  to later minutes with `count` 0. `failed` counts those that were never
  established. What was already open when the daemon started is taken as counted
  by the run before: only what it moves from then on is added.
- UDP is recorded for connected sockets seen in the table, without bytes, which
  the kernel does not count per socket. Loopback, and a machine talking to its
  own address, are left out. Traffic that is routed through the machine, and
  connections inside a container's own network namespace, are not its sockets.
- A minute holds at most 200 rows per owner and 2,000 in all. What is beyond
  is added up per owner in one row with an empty `remote` and `port` 0.
- Each closed minute is one record to the SQLite thread, which adds it to
  `conn_1m` and `conn_hourly` in one transaction. It is handed over without
  waiting; ten minutes are held while the queue is full, then the oldest is
  dropped and that is printed. The minute still open is lost when the daemon
  stops.
- The thread measures its own CPU time and waits longer when a reading costs
  more than 0.3 % of a core at the current pace, up to 10 minutes; from 5,000
  sockets on it reads once a minute at most. It follows 10,000 open connections
  and counts the rest when they close. Each of these is printed once.
- An hour that a [delete](#deleting-what-was-recorded) cuts in two is rebuilt from
  its remaining minutes, or removed whole once those have expired.

Measured 2026-12-30 on the 32-thread desktop above, in % of one core: 0.05 with
about 90 sockets, 0.13 with 200 new connections a second, 0.35 while 30,000
connections are open, and up to 5 MB of memory at that number. A day of
one-minute records, each with 12 repeated addresses and 2 new ones, writes
29 MB and stores 1 MB; with 20 and 8, 49 MB and 2.3 MB; with 100 and 100,
270 MB and 19 MB.

### Programs that start

A thread of its own (`execs`) records every program that starts, also one too short
for the process table. With `[activity] enabled = false` it is not started, and what
is stored still expires.

- The kernel reports each start and end over the process connector, which an
  ordinary user may read from Linux 6.6 on. In a container, on an older kernel, or
  where that is denied, nothing is recorded: `activity` says so with the reason, and
  the rest of the daemon goes on.
- On a start the thread reads name, user, parent, unit and command line from `/proc`.
  One that ended before that has no name (`nameless`); one of another user that
  `hidepid` hides has none either (`hidden`).
- Passwords, tokens and keys become `***` in the arguments, one by one and before
  they are joined and cut to 200 characters. That is in the capture thread, so no
  queue, file or message holds what the rules recognise. It is best effort: a secret
  that looks like any other word stays. With `command_lines = false` the arguments
  are not read at all.
- Records go in batches, every 5 s or 5,000, over a queue of 4 that never makes the
  capture wait. The SQLite thread takes a batch only when no sample waits. A batch
  with no room is dropped and its records counted (`lost.records`), as are the events
  the kernel could not deliver (`lost.events`). No sample is ever lost to it.
- `execs` has a row for each start; its end is added when it comes. `exec_hourly` has
  the starts and failures of each hour by user, program, parent and unit. A new
  hourly row is written with its programs, and further counts are held for up to a
  minute, or until `flush`, a delete or a stop.
- With more than 200 starts a second for ten seconds, or when the thread costs more
  than 1 % of a core over 30 s, it reads neither command line nor unit, and only
  `exec_hourly` is written. This ends below 150 a second, and half that cost. The times
  are kept, and `activity` gives them as `counts_only`.
- On SIGTERM the capture stops first, and what it holds is written. A kill loses up to
  some seconds of programs and a minute of further counts.
- The app reads both tables from `history.db`, as it does all history, so the socket
  has no request for a range.

Measured 2026-12-31 on the 32-thread desktop above, with other work going on, in % of
one core: 0.07 to 0.15 with 10 to 20 starts a second, 0.3 with 60, and 12 with 4,000, where
even the lighter reading is well over the 1 %. Memory grew by up to 4 MB. A start takes 115 to 150 bytes, so 17 a second fill 200 MB in about a day, and add about
1 GB a day to what is written to the disk.

### Deleting what was recorded

`{"cmd":"delete","kinds":[…],"from":…,"to":…}` on the socket, from the user the
collector runs as. `kinds` are those of `schema::history::KINDS` and
`crash_log`; none given is all. `from` is included, `to` is not; one left out is
open, and an open or future `to` is fixed at the moment of the request, so what
is recorded afterwards stays. An unknown kind or field, a `from` that is not
before `to`, a second delete while one runs, and a history still being converted
from an older version are refused, and nothing is changed.

The answer is the delete as it stands: `id`, `state`, `kinds`, `from`, `to`,
`applied`, `asked`, `rows`, `log_lines`, `freed_bytes`, `pause_ms`, `error`.
`delete_status` gives the same for the last delete at any time, also after a
restart. `state` goes `deleting`, `rewriting` (or `waiting_for_room`), `done`;
only `done` says that nothing of it is left in the files. An `error` before that
is why it waits: it is tried again by itself.

- **Edges.** Points outside the range stay bit for bit; blocks at the edges are
  written anew and read back before the old ones go. An average is deleted when
  any part of what it covers is in the range, so `applied` has each kind's real
  `from` and `to`: whole minutes, quarters, and hours of connections. An event
  that lasts goes when any of it is in the range. A program goes when it started in
  the range. The hours of programs at the edges are counted again from the programs
  that stay, so what an hour had only as a count goes with it.
- **What goes with a kind.** `points`: `snapshots` and `errors`, `processes`:
  the programs that started, also those not yet written, `connections`: addresses and owners no row names any more.
  Names of series, processes and cgroups go once no reading of any age has them.
  `meta` rows go when every kind of the database is chosen.
- **Order.** The request is on the disk (`history/deletion` in `events_state`)
  before the answer. A thread of its own waits for the first sample from after
  the range, then takes the crash log, then the database in small transactions
  with rests between them. Doing it twice changes nothing more, so after a kill
  or a power cut it starts over.
- **Nothing left in the file.** SQLite leaves copies of rows where pages were
  split, whatever `secure_delete` says, so the file is rewritten (`VACUUM`) with
  `secure_delete` on and the write-ahead log cut to nothing. This needs twice the
  size of what stays plus 64 MB free. Without it the rows are gone and free pages
  given back, the state is `waiting_for_room`, and it goes on once there is room.
  Samples wait in memory during the rewrite; `pause_ms` is how long. Measured on
  a history of 67 MB on an NVMe disk: one hour of it gone after 2.5 s with a pause
  of 0.6 s, everything after 7 s with a pause below 0.1 s.
- **Nothing comes back.** `history/counted_to` keeps the crash log from refilling
  the range, and `history/events_deleted` keeps events out that the journal, read
  again after a restart, still has. With `events`, the ports remembered as once
  open (`ports` in `events_state`) lose those last seen in the range, except the
  ones open now, so nothing open is reported as new. The file is rewritten only
  after the events thread has written that it forgot.
- **The crash log.** Records in the range are zeroed, those at its edges packed
  again in their place, and so is every block left over from a record half written
  over. A new edge record is in `samples.ring.cut` first, from which a start
  finishes a write that was cut off. In an older version's daily files the lines
  are blanked, and a file with none left goes.

What stays:

- the newest value of each module, in memory, and what is recorded from then on;
- the row of a process that runs now, first seen moved to the end of the range;
- an open alert, until it closes; error counters by drive, and how far the
  journal was read;
- the last delete and the times whose events were deleted;
- what the user silenced (`quiet` in `events_state`), with the title of the alert
  it was made from, so that a deleted event brings no silenced alert back; an
  undo removes it;
- the accounts, administrator groups and key fingerprints this machine has now,
  and its open ports, which the next change is compared with;
- readings in the crash log unless `crash_log` is chosen: it holds the last day
  or more of nearly all of them, and is not cut by the other kinds;
- the system's own journal and package log, and whatever a program saved after
  reading the history.

What no program can promise: an SSD, a copy-on-write file system (btrfs, ZFS), a
snapshot or a backup may keep the old blocks, and blocks that a shorter file gave
back hold their bytes until something is written over them. Only disk encryption
covers those.

### Socket

Line-delimited JSON over `$XDG_RUNTIME_DIR/sysman.sock`, mode 0600. One request
per line, one response per line; errors are `{"error": "…"}`.

| Request | Response |
| --- | --- |
| `{"cmd":"meta"}` | latest meta record |
| `{"cmd":"latest"}` | latest sample's envelope plus each module's most recent value (includes `processes.table`) |
| `{"cmd":"subscribe"}` | meta, then every record as produced; a client 32 lines behind is disconnected |
| `{"cmd":"processes"}` | full process table now, CPU relative to this client's previous request (first answer takes ~0.5 s) |
| `{"cmd":"listeners"}` | every listening TCP and bound UDP socket now: protocol, local address and port, owning uid, and the holding processes (pid, start time, comm) where known |
| `{"cmd":"connections"}` | every open TCP and connected UDP socket now: protocol, state, direction, both ends, owning uid and user, unit, process where known, bytes, round trip, retransmits, and since when this client has seen it |
| `{"cmd":"activity"}` | how the recording of [programs that start](#programs-that-start) goes: `state` (`off`, `starting`, `on`, `paused`, `unsupported`, `failed`) and its `reason`, `since`, `mode` (`full`, `counts`), `command_lines`, `lost`, rows, bytes and oldest of `programs` and `hours`, `max_bytes`, and the times with `counts_only`. No program is named |
| `{"cmd":"flush"}` | `{"type":"flush"}` once `history.db` holds every sample so far, else an error saying why not |
| `{"cmd":"test_alert"}` | `{"type":"test_alert","sent":true}` once the notification server took a test notification, else an error saying why not; up to 30 s |
| `{"cmd":"quiet","rule":…,"entity":…,"for":"today"}` | `{"type":"quiet","id":1,…}`, the entry as `quiet_list` gives it, once it is saved; `for` is `today` or `good`, and no `entity` means the whole rule; see [What is quiet](#what-is-quiet) |
| `{"cmd":"quiet_list"}` | `{"type":"quiet_list","quiet":[…],"app_crash":{"state":…,"by":…,"why":…}}`, what sends no notification now, and whether [crashed apps](#crashed-apps) are told |
| `{"cmd":"unquiet","id":1}` | `{"type":"unquiet","id":1}` once the undo is saved |
| `{"cmd":"delete","kinds":[…],"from":…,"to":…}` | `{"type":"delete","id":1,"state":"deleting",…}` at once, else an error saying why not; see [Deleting what was recorded](#deleting-what-was-recorded) |
| `{"cmd":"delete_status","id":1}` | `{"type":"delete_status",…}` with the same fields, for the last delete when `id` is left out |

`listeners` is answered on request only, never per tick. Sockets come from
`/proc/net/{tcp,tcp6,udp,udp6}` (any user may read them): TCP in LISTEN, UDP
bound to a port and unconnected; a v4-mapped IPv6 address is given as IPv4; a
row the kernel repeats across reads of a table is listed once. Unconnected UDP
includes clients' ephemeral sockets (DNS lookups, QUIC, mDNS), as `ss -uln`
does, so a UDP port is not by itself a service others reach. The holder is
found by matching socket inodes in `/proc/<pid>/fd`, which the daemon can read
for its own user's processes, and in the helper's `sockets` answer for all
listed inodes, so a socket shared with another user's process names both.
`sockets` waits up to 3 s; its answer is shared for 1 s by every client and
only one request is in flight, so clients asking in a loop cost the helper one
walk a second. A socket has every process instance holding it (`holders`, by
pid; workers, or PID 1 or a user `systemd` for a socket unit beside its
service); a holder is read from its `stat` before and after its links, and a
helper answer is kept only while the pid's `start_ticks` still match, so a
reused pid is never named. A socket with no known holder keeps its uid. A
socket the kernel opened itself (NFS, WireGuard) has inode 0 and never a
holder. With `/proc` mounted `hidepid=2` the daemon cannot read other users'
`stat`, so their holders are dropped even with the helper. When the helper's
part is missing, `holders_error` says why: not running, permission denied on
its socket, too old to know `sockets`, no answer in time, or its own error
(such as `/proc/1/net` unreadable). The reply is
`{"type":"listeners","t":…,"listeners":[{"protocol":"tcp","address":"127.0.0.1","port":631,"uid":0,"inode":…,"holders":[{"pid":…,"start_time":…,"comm":"cupsd"}]}],"holders_error":"sysman-helper is not running"}`
(`schema::listeners::Listeners`, less `type` and `t`). Only the daemon's
network namespace is listed: ports bound inside a container's own namespace
are not.

`connections` is also answered on request only, from four `NETLINK_SOCK_DIAG`
dumps (TCP and UDP, IPv4 and IPv6), which any user may ask for; an answer that
is cut short, late or refused is an error, never a shorter list, and a dump the
kernel marks as interrupted is read again up to three times. TIME_WAIT and
half-open sockets are left out (the kernel keeps no owner for them), and so are
unconnected UDP sockets, which have no peer. The process is found as for
`listeners`, with the helper's `connections` request for other users'; of
several holders the longest-running is named, PID 1 last. The unit comes from
the socket's cgroup id (Linux 5.8), looked up in a walk of `/sys/fs/cgroup`
repeated only when an unknown id appears, else from the process's cgroup, so it
is known without the helper and `holders_error` says why the process is not. A
socket its process has closed may be reported with uid 0 whoever owned it, so it
has no `user`. Direction is `in` when the local port is one we listen on,
`unknown` when the remote port could be the service just as well (below 512, or
one we listen on ourselves), else `out`; a connection that outlives its listener
therefore reads `out`. `since` is Unix seconds, kept per client connection, so a client that
wants it keeps its connection open. At most 5,000 rows are sent, loopback
dropped first; `total` counts them all. When only UDP cannot be
listed (`udp_diag` is a module of its own), TCP is sent and `udp_error` says why. The reply is
`schema::connections::Table` plus `type`. Most of a request's cost is reading
the fd links of the user's own processes, as for `listeners`: about 20 ms of CPU
with 5,200 of them, and 80 ms with 7,000 connections.

A second daemon is refused when the socket answers; any other socket failure
leaves the daemon logging without it. History is not served over the socket:
the app opens `history.db` read-only (WAL allows concurrent readers). As the
newest minute may still be held, the app sends `flush` before it reads what its
live rings do not hold: once for the charts the rings continue, and for the
history of single processes when its end is less than two minutes old, at most
every 10 s. An older app does not ask, and sees history up to a minute late.

## Privileged helper

Some data needs root or a capability: SMART (raw drive commands), CPU package
power (RAPL `energy_uj` is root-only since the PLATYPUS side channel,
CVE-2020-8694), other users' `/proc/<pid>/io`, `/proc/<pid>/fd` and what else
their processes have open, per-process network traffic (Linux keeps no such counter; eBPF does), what
starts by itself for other users, and zypper's history where only root may read it.
`sysmand` stays unprivileged; a separate, optional `sysman-helper` reads only
these and nothing else.

- **Off by default.** Installed as `/usr/lib/systemd/system/sysman-helper.service`
  and not enabled. The app's Settings window turns it on and off with
  `systemctl enable --now` / `disable --now`, which asks for authentication
  through polkit. Without it everything works and the affected values stay
  "not permitted".
- **Confinement.** Runs as root, limited by systemd to
  `CAP_SYS_ADMIN CAP_SYS_RAWIO CAP_DAC_READ_SEARCH CAP_SYS_PTRACE CAP_BPF
  CAP_PERFMON`, with `NoNewPrivileges`, `ProtectSystem=strict`, `ProtectHome=read-only`
  (with `/run/user` still hidden),
  `PrivateNetwork`, `RestrictAddressFamilies=AF_UNIX`, `ProtectKernelTunables`,
  `ProtectKernelModules`, `MemoryDenyWriteExecute` and a `@system-service`
  syscall filter plus `bpf`, no writable paths except its runtime directory.
  `LimitMEMLOCK=infinity` matters only before Linux 5.11, which charges eBPF
  maps to it: with the default of 8 MB `flows` would not start there.
  Device nodes stay visible (no `PrivateDevices`/`DevicePolicy`) because SMART
  opens them. It runs a fixed set of read-only queries; it never executes
  anything a client sends (the only child is `smartctl` with fixed arguments).
- **Home folders are readable to it.** `ProtectHome` is `read-only` and not `yes`, for the `startup` request
  alone. The service, and `smartctl` which it runs, can therefore read every file in every home folder, private
  keys included, where before systemd hid them all; what keeps it from doing so is no longer systemd but
  the helper's own code, which opens only the names listed under "What starts for others" and
  sends no file's contents. It still cannot write there. With `ProtectHome=yes` in a drop-in everything else goes on working and
  `startup` answers with crontabs and `homes_error`.
- **Access.** Unix socket `/run/sysman-helper/helper.sock`, mode 0660, group
  `wheel` on Arch; under `install.sh` whichever of `wheel` and `sudo` exists
  (`wheel` first); `sudo` in the .deb. The group is given as `--group` and as
  the unit's `Group=`, which must match, so the socket is created with that
  group and no `CAP_CHOWN` is needed. Only administrators, who could
  read this data as root anyway. Each connection gets at most one answer per
  second (later requests wait), at most 8 connections are served at once, and
  a request line is at most 32 KiB, which the longest folder name needs.
- **Protocol.** Line-delimited JSON, one request per line:
  `{"cmd":"status"}` → version, `features` (`rapl`, `proc_io`, `smart`, `net`,
  while flows are counted `flows`, and where `/var/log/zypp` exists `zypper` → works) and `errors` (feature
  → why it is off or partial);
  `{"cmd":"read"}` → RAPL energy counters (µJ, per powercap zone, with
  `max_energy_range_uj`), per-process cumulative counters for every pid
  (`read_bytes`, `write_bytes`, `fds`, eBPF `net_rx_bytes`, `net_tx_bytes`,
  keyed by pid and `start_ticks`, field 22 of `stat`), and the latest SMART
  readings by block device;
  `{"cmd":"sockets"}` → for every process holding a listening socket (pid and
  `start_ticks`), the inodes of its `socket:[N]` links in `/proc/<pid>/fd`
  whose socket is listening TCP or bound, unconnected UDP in
  `/proc/1/net/{tcp,tcp6,udp,udp6}`, and no other fd target, so `sysmand` can
  name the holder of another user's listening socket, e.g.
  `{"processes":[{"pid":812,"start_ticks":2250,"inodes":[23817,23819]}]}`.
  `sockets` leaves connections out, so naming a listener reveals no peers;
  `{"cmd":"connections"}` → the same shape for connected sockets only: TCP with
  a remote peer in any state from connecting to closing, and connected UDP, so
  `sysmand` can name the process behind another user's connection. Joined with
  the world-readable `/proc/net/tcp`, these inodes tie every user's remote
  peers to processes. That is intended: administrators of the machine may see
  which process holds which connection, and only they can open the socket. An
  answer carries at most 20,000 inodes, a shared one counted for each holder;
  beyond that the processes holding the most lose theirs first and `total`,
  absent otherwise, says how many there were. Neither request ever returns the
  other's sockets, a unix socket or another fd target. Both use PID 1's tables
  because `PrivateNetwork` gives the helper an empty namespace of its own; when
  they cannot be read the answer is an error, never the unfiltered list. Both
  need the same access to other users' `/proc/<pid>/fd` as `fds`, so `proc_io`
  covers them and they have no feature key of their own. A field whose source
  is off is absent;
  `{"cmd":"flows"}` → `flows`, cumulative counters by process (pid,
  `start_ticks`, and the name, because the process may have exited), uid,
  protocol, direction, remote address and service port: `connections`,
  `closed`, `failed`, `rx_bytes`, `tx_bytes`, `since_ns`, e.g.
  `{"flows":[{"pid":812,"start_ticks":2250,"comm":"curl","uid":1000,"proto":"tcp","direction":"out","remote":"192.0.2.7","port":443,"connections":3,"closed":3,"failed":0,"rx_bytes":210000,"tx_bytes":3702,"since_ns":7933801813}],"evicted":0}`.
  Like `connections` it ties every user's peers to processes, short and past
  connections included, for the same readers. The service port is the remote
  port of an outgoing flow and the local port of an incoming one; the client's
  own port is not in the answer. `comm` is the process's name when the flow
  was first seen, and `remote` is unspecified (`0.0.0.0` or `::`) for UDP
  received by a program that did not ask who sent it. Reading resets nothing, so any number of
  clients may read. 16,384 flows are kept, about 3.5 MB of JSON; beyond
  that one of the least recently used is dropped and `evicted` counts it; what
  it counted after its last reading is lost. A dropped flow that is used again
  starts from zero with a new `since_ns` (nanoseconds on the kernel's monotonic
  clock, when the flow's counters started), so a
  reader takes the difference from its last reading only while `since_ns` is
  unchanged and the whole value otherwise, which also covers a restart of the
  helper. Counting stops after two minutes without a `flows` request and the
  next one starts it afresh, `evicted` from zero too, so a reader that wants
  every flow asks more often than that. When no program works the answer is an error;
  `{"cmd":"open","pid":812,"start_ticks":2250}`,
  `{"cmd":"users","of":{…}}` and `{"cmd":"deleted"}` → what `lsof` and `fuser`
  tell, see "Open files" below;
  `{"cmd":"startup"}` → what starts by itself for every account and the SSH
  keys that sign in to it, see "What starts for others" below;
  `{"cmd":"zypper","since":"2026-12-31 08:50:27"}` → what zypper installed and
  removed, see "Zypper's history" below. The types are
  `schema::helper::{Request, Status, Reading, Sockets, Flows}`,
  `schema::open_files`, `schema::startup` and `schema::zypper`. Rates are
  computed in
  `sysmand` with its usual `Deltas`; RAPL power reuses the collector's own
  wrap-aware step.
- **Open files.** `schema::open_files` reads `/proc/<pid>/{fd,fdinfo,cwd,root,exe,maps}`
  for the helper and for the app alike; the app reads its own user's processes
  with it and asks the helper for the others.
  - `open` lists one process instance, `users` the processes using a target,
    `deleted` the files with no name left that still take space, each inode once,
    the largest first, those in memory marked and `memfd` left out. An entry has
    the use (read, write, both, `O_PATH` handle, working folder, root, program
    file, mapped), kind, descriptor, path as the process sees it, device, inode,
    size and space taken, whether it is deleted, and the mount.
  - A target is numbers, never a path to look up: `{"file":{"dev":[0,57],"ino":9}}`,
    `{"device":{"block":false,"numbers":[[81,0]],"filesystems":[]}}`, or
    `{"below":{"mount":30,"fs":[0,30],"path":"/home/a"}}`. That path is counted from the top
    of the filesystem and only compared with others, which finds a folder through
    bind mounts and in containers too. The app turns the user's path into these
    as the user, so the helper opens and stats nothing a client names, tells
    nobody whether a file exists, and is not misled by its own `/tmp` and empty
    `/home`.
  - The answer names files of every user, never their contents, to the same
    readers as `connections`: the administrators, who can run `lsof` as root.
    Any program running as such a user can ask as well, without a password.
  - At most 10,000 entries and about 4 MB; beyond that the processes with the
    most lose theirs first and `total` says how many there were. At most 5
    seconds, after which `unreached` says how many processes are left. `unread`
    counts those that may not be read, `unchecked` the files that could not be
    identified, `hidden` that `hidepid` hides processes.
  - A `stat` through `/proc/<pid>/fd` can wait for ever for a dead server, so only
    files on filesystems known to be local get one, by the `mnt_id` in `fdinfo`
    and every namespace's `mountinfo`, and always with `AT_STATX_DONT_SYNC`.
    The rest are matched by path. A walk that gets stuck all the same blocks
    only later requests of this kind, which then say so.
  - Not seen: files held only by the kernel (swap, loop devices, NFS exports,
    files registered with `io_uring` whose descriptor is closed) and files
    of threads that do not share their process's table.
- **What starts for others.** `startup` takes nothing from the client. For each
  account in `/etc/passwd` it opens only these names:
  - `/var/spool/cron/crontabs`, `/var/spool/cron/tabs` and `/var/spool/cron`: the file of
    the account's name;
  - in the home folder `.ssh/authorized_keys` and `.ssh/authorized_keys2`,
    `.config/autostart/*.desktop`, and in `.config/systemd/user` and
    `.local/share/systemd/user` the names in `*.wants`, `*.requires` and
    `*.upholds`, the units of those names, and `*.d/*.conf`. A unit that is not there is
    looked for in the system's own user unit folders.
  - The answer has `items`: kind, name, schedule, command, account, path, when it
    changed and whether it is on, e.g.
    `{"kind":"cron","name":"ana","schedule":"0 3 * * *","runs":"backup --password ***","user":"ana","uid":1001,"path":"/var/spool/cron/ana","changed":1798600000,"enabled":true}`.
    Passwords are removed from commands (`crates/redact`), and what cron gives a
    command as input after `%` is left out. Of a key there is its type, SHA256
    fingerprint and comment; not the key, not its options. A line that is not
    understood is named by its number only.
  - `unreadable` says what was skipped and why, by account; an entry whose file was
    skipped is still listed, with an empty command. `homes_error` says that the service hides home folders:
    then only crontabs are known. A home folder of a person (uid 1000 and up) that is not there is named too.
  - **A home folder's owner may be hostile.** Everything in it is found from the
    home folder's descriptor with `openat2` and `RESOLVE_BENEATH`, `NO_SYMLINKS`,
    `NO_MAGICLINKS` and `NO_XDEV`, or step by step with the same result where a
    syscall filter refuses that. So no link is followed, and no mount entered, FUSE
    included. What was found is looked at before it is opened (`O_PATH`): only a regular file is, by its descriptor and not its
    name, so it cannot be swapped, and with `O_NONBLOCK`, because a lease on it would
    otherwise hold the helper for 45 s. It must belong to that user, or to root and be readable by everyone: a hard
    link to a file only root may read is refused. A crontab may be root's alone, but then
    has one name, as cron itself asks.
  - On the way to a home folder only root's links are followed (`/home` is one on some systems), and nothing
    is touched on a filesystem that may wait for a server, as with open files.
  - At most 64 kB a file, 1,000 names a folder, 300 files and one second an account,
    2,000 items and about 4 MB in all, of which each account gets its share in turn, so that one with too
    much hides nothing of the others; `total` says how many there were. At most 5 seconds, after which
    the accounts left are counted.
  - Not seen: accounts that only a directory service knows (a crontab of one is named), a configuration folder moved
    with `XDG_CONFIG_HOME`, keys that `sshd_config` keeps elsewhere, units linked from another
    folder (listed without their command), `CRON_TZ`, and units turned on for every user.
  - Not served at all: `sudoers`, `shadow`, the audit log, shell start files and any other file.
- **Zypper's history.** openSUSE keeps `/var/log/zypp` closed to all but root (0750). `zypper` takes at most a time,
  `since`, in the history's own form (local time without a zone); anything else there is an error.
  - It opens only regular files of root named `history`, `history-*` and `history.*` in that folder, plain, gzip or xz,
    found and opened as those of other accounts are: no link is followed and no mount entered.
  - The answer has `entries`, oldest first: the time, and a package installed (with the version before, from earlier
    entries) or removed, or the command that did it, e.g.
    `{"at":"2027-01-01 08:50:27","what":"install","name":"cron","version":"4.2-100.4"}` or
    `{"at":"2027-01-01 08:50:27","what":"command","line":"zypper -n install cron"}`. Passwords are removed from
    commands. Who ran it, repositories and their addresses, checksums and what scripts and rpm printed are never sent.
    `first` is the time from which on the history was read, `unread` names the files left out and why.
  - At most 50 files, 32 MB each while packed, 64 MB of text and 200,000 entries in all, and about 4 MB in the answer; the
    newest are kept. At most 5 seconds.
  - It is asked only where the user may not open the history. The app asks when Logs, Boot Time or "What changed" is read. The
    collector cannot see the file's time, so it looks each minute at the times and sizes of the rpm database's files, which
    everyone may see, and asks once after they changed and the zypper in `/run/zypp.pid` has ended, as it writes its
    last entries after the database. Without an answer, as from an older helper, it asks again after an hour or the next change.
- **Sources.** Each is optional: one that fails is `false` in `features` and
  never stops the others.
  - RAPL from `/sys/class/powercap`, read on each request.
  - `/proc/<pid>/{stat,io,fd}` for every pid, read on each request.
  - SMART every 10 minutes on its own thread. NVMe through
    `NVME_IOCTL_ADMIN_CMD` Get Log Page 0x02 (the 512-byte health log); SATA
    through `smartctl -j -n standby -H -A -i` when installed (30 s limit), so a
    drive in standby is skipped, not spun up. A runtime-suspended device is not
    opened. A skipped drive keeps its previous reading.
  - Network from a CO-RE eBPF program (`src/bpf/net.bpf.c`, skeleton generated
    by `libbpf-cargo` at build time, so building needs clang; linked against
    the system libbpf): `fexit` on `tcp_sendmsg`, `tcp_recvmsg`,
    `tcp_splice_read`, `udp_sendmsg`, `udp_recvmsg`, `udpv6_sendmsg` and
    `udpv6_recvmsg`, and before Linux 6.5 on `tcp_sendpage`, which sends
    what `sendfile` and `splice` give it, sums bytes per tgid in a BPF hash
    map. What a call returned is counted, not what `tcp_cleanup_rbuf` is
    told: a read that waits for more data (`MSG_WAITALL`) tells it the same
    bytes several times over. Not counted: TLS done by the kernel (`flows` has it), MPTCP,
    `TCP_ZEROCOPY_RECEIVE`, and the kernel's own TCP clients that bypass
    `tcp_recvmsg`, such as NVMe over TCP. Loopback is excluded when the socket's
    destination or bound address, or a UDP message's address, is 127/8, `::1`
    or v4-mapped 127/8. A datagram to an IPv4 peer of an IPv6 socket passes
    through both send functions and is counted by the IPv6 one; what is only
    peeked at (`MSG_PEEK`) or comes from the error queue is not counted. A
    `tp_btf/sched_process_exit` program removes a
    process's entry when it exits, keeping the map bounded and a reused pid at
    zero. Kernel structs are declared by hand with `preserve_access_index`, so
    no `vmlinux.h` is needed; the kernel must have BTF. An `fexit` program must
    declare its function's exact arguments, and the `recvmsg` functions
    changed (6 with `noblock` before 5.19, then 5, then 4 without `addr_len`),
    so the object holds one program per signature and the loader reads each
    hooked function's argument count from `/sys/kernel/btf/vmlinux` and loads
    only the matching one. Every program is optional: if the object fails to
    load, each program is loaded alone to find the ones the kernel rejects,
    and those, like any that fails to attach, are left out. `net` stays on
    while both TCP programs work, with `errors.net` naming what is not counted
    (`UDP receive not counted: …`).
  - Flows from a second object (`src/bpf/flows.bpf.c`), loaded and attached by
    a `flows` request and kept until two minutes pass without another; then the
    programs are detached and the maps freed, so they cost nothing where nobody
    asks. A request that meets the detaching starts a new set of its own. No
    failure there reaches the byte counters above. What it cannot count is in `errors.flows`.
    - TCP from the `inet_sock_set_state` tracepoint, attached as `tp_btf`: the
      classic form needs `perf_event_open`, which the unit's syscall filter
      refuses, and the object needs BTF anyway, so nothing older is lost. An
      outgoing connection is counted, with its process, at `SYN_SENT`, an
      incoming one in `fexit` on `inet_csk_accept` (one program per signature;
      Linux 6.10 changed it). The process that closes it does not matter. At
      `CLOSE` the kernel's own totals are added: bytes received less the FIN's
      sequence number, and bytes sent less those retransmitted. Bytes
      therefore arrive when a connection ends; `connections` above `closed`
      says some are still open. The kernel skips a program that would interrupt
      itself on the same CPU: about 2 in 10,000 opens or closes at 80,000
      connections a second, so a reader must not wait for the two to be equal.
      `failed` ended straight from `SYN_SENT`:
      refused, timed out, or given up by the program.
    - Not counted: a connection older than the request that started counting, one the program
      never accepted, one refused before a SYN was sent (no route), and the
      bytes of the longest open beyond 16,384 at once.
    - UDP from `fexit` on the same four functions as above. The peer is the
      datagram's address, else the connected one. A socket whose port the
      program did not choose is a client; on a chosen port whoever is seen to
      speak first is, so a server's exchange already under way when counting
      starts can look outgoing. UDP has no connections, so those counts stay 0.
      An IPv4 peer of an IPv6 socket is shown as IPv4.
    - The kernel's least-recently-used map hands each CPU 128 free entries at a
      time and evicts while others lie unused, so with 16,384 entries it would
      start at 12,416 flows on 32 CPUs, near 8,000 on 64, and with older kernels
      after a few hundred on 256. Both tables therefore get 128 entries more for each
      possible CPU, and never evict below 16,384; up to that many more flows
      may be kept.
    - Attached, it holds about 7 MB of kernel memory with 4 CPUs. In a virtual machine,
      good for comparison only, 1,000 connections a second with both ends
      counted took 0.3% of one core, and each UDP datagram about 370 ns beside
      the 180 ns of the byte counters.
- **In sysmand.** A `HelperClient`, shared through `Sys`, asks once per tick
  when the socket exists: one connection per request, a 500 ms limit, and one
  reading shared by every module of the tick. It feeds `cpu.power_w` (only
  when `energy_uj` is not readable directly), the process rows (`read_bps`,
  `write_bps` and `fds` where the scan could not read them; `net_rx_bps` and
  `net_tx_bps` for all; matched by pid and start time) and `storage.smart`.
  The socket's `processes` answer gets the same. A `helper` module (10 s, not
  snapshotted) reports `state` (`running`, `stopped`, `error`), `version`,
  `features` and `error`, so the app knows what to offer. Without the socket
  every other module's output is unchanged.
- **In the app.** Settings → Privileged data: what the helper reads and why it
  needs privileges, its state, and the toggle. Every card or column that lacks
  this data shows one line saying so and an "Enable…" button that opens
  Settings.

## Logs and events

### `crates/journal`

Shared by the app's Logs screen and the daemon's event recorder.

- **Reader.** `libsystemd.so.0` is loaded at runtime (`libloading`) with a
  hand-written table of the `sd_journal_*` functions used, so neither the
  build nor the app's start needs libsystemd. When it does not load, the
  reader runs `journalctl -o json` with the same filters (fields can arrive
  as byte arrays). An `sd_journal` handle is used by one thread at a time,
  never after a fork. API: open (system + user files), match/OR/AND, seek to
  head, tail, a time or a cursor, step, read fields (with a data threshold),
  unique values of a field, follow (`get_fd` + `process`), boots (from
  `_BOOT_ID` values, each with first and last entry).
- **Categories** are field rules: Kernel `_TRANSPORT=kernel`; Hardware kernel
  entries with `_KERNEL_SUBSYSTEM` (usb, pci, drm, nvme, scsi, ata, thermal,
  hid, …), MCE/EDAC/AER messages, and udev; Services `_SYSTEMD_UNIT`/`UNIT`;
  Apps `_SYSTEMD_USER_UNIT`/`USER_UNIT` and user-session processes;
  Scheduled cron identifiers (`crond`, `CROND`, `CRON`, `cron`, `anacron`,
  `atd`, `crontab`) and units started by a `.timer`; Sign-ins
  `SYSLOG_FACILITY` 4 or 10 plus logind session messages; Boot & power
  shutdown, sleep and boot messages; Crashes the coredump `MESSAGE_ID`.
  An entry may be in several. A missing `PRIORITY` counts as info.
- **Findings** are rules over entries (APP-DESIGN.md §6.11), each with the
  entries that make it up. MESSAGE_IDs and text patterns live in one table
  in the crate, each with a test built from a real entry.
- **Package history**: `/var/log/pacman.log` (ALPM installed, upgraded,
  removed, downgraded, reinstalled, grouped into transactions by
  `transaction started/completed`), `/var/log/dpkg.log*` and
  `/var/log/apt/history.log*`; dnf's history databases
  (`/usr/lib/sysimage/libdnf5/transaction_history.sqlite` and
  `/var/lib/dnf/history.sqlite`) and `/var/log/zypp/history*`, where the user may
  read them (zypper's also through the privileged helper) and the system is not updated as a whole image; rotated `.gz` and
  `.xz` files included. Each package change becomes an entry in the Packages
  category. The collector reads them again only when a time or size changed.
- **Log files** (`files`), read in place, never copied, indexed on disk or
  written to; no screen uses them yet.
  - `sources` finds them: a table of known programs (`known.rs`, one row
    each), files the user's processes hold open for writing, logrotate and
    systemd configuration, and what the user added. Rotated parts belong to
    their log. LevelDB folders, binary files, network and FUSE mounts and
    build caches are left out; a file or folder that may not be read is
    listed as such. The walk stops after 3 s or 200,000 names and says so.
  - `FileLog` reads the newest part from its end in 64 KiB blocks, older ones
    only when asked. A packed part (gzip, zstd, xz) is unpacked from its
    start each time its window (8 to 64 MiB) must move back. Lines are capped
    at 64 KiB. Following tells a renamed, an emptied and a replaced file by
    device, inode, size and first 1 KiB.
  - Eight line readers, the best chosen per file and the others tried where it
    does not fit; a line that fits none belongs to the entry before. Secrets
    are taken out before anything leaves the module.
  - Entries carry `SYSMAN_FILE`, `SYSMAN_FILE_AT` and `SYSMAN_CLOCK` (`stated`,
    `local`, `completed`, `uptime`, `nearest`, `last-write`: how the time is
    known). A file's own field named like one of the journal's gets `LOG_` in
    front. `_PID` is what the file says, not verified.
- **Access check**: opening `system.journal` under `/var/log/journal/<machine-id>`
  (or `/run/log/journal`) and getting EACCES means only the user's own entries
  are visible.

### Events in `sysmand`

An `events` thread follows the journal and writes notable entries to
`history.db`, so the app can mark them on every chart even for times the app
was closed.

```sql
events       (t, kind, key, boot_id, summary, data)      PK (t, kind, key)
events_state (name PRIMARY KEY, value)
```

- `kind`: `crash`, `oom`, `unit_failed`, `restart_loop`, `boot`,
  `boot_end`, `suspend`, `resume`, `packages`, `account` (see Accounts and
  keys), `port` (see Opened ports), and `alert` (written by the `alerts` thread,
  see Alerts, Recording).
  `boot_end` data: `clean`
  (true only for a clean end), `certainty` (`clean`, `confirmed`,
  `ended_while_suspended`, `unconfirmed`), `reset_reason` (the next boot's
  AMD reset reason, named, or null) and `suspended`. A boot whose start was
  vacuumed is unknown and gets no `boot_end`, as with no journal access.
  `key` makes a re-read idempotent: the cursor of the event's first journal
  entry, the comm for `crash`, the boot id for `boot` and `boot_end`, the
  transaction's start (µs) for packages. `t` is that first entry's time (a boot's last entry for
  `boot_end`). A `crash` that can be told also has `app`, `program`, `exe` and
  `died`. `data` holds the fields the app shows (pid, comm, signal,
  unit, result, count, n_restarts, command and changes); `boot_id` is null
  for packages.
- A row is written as soon as its rule fires and updated in place as it
  grows: a program's crashes fold per boot (`data.count`, counting only
  crashes newer than `data.last_us`, so a re-read adds nothing), a unit's
  failures fold per boot (`data.count`), a restart loop
  counts its restarts, an OOM kill merges the lines within 5 s, a package
  transaction still running gains changes.
- The thread reads `MESSAGE_ID`s for crashes, OOM, failures, restarts and
  sleep plus kernel lines of priority 0-6 (Xid, GPU hangs and segfaults are
  warning to info), with only the fields the rules use. Unit failures,
  restarts and unit OOM kills count only from PID 1 or the daemon's own
  user manager, and sleep only from root, judged by journald's `_PID` and
  `_UID`. It starts with the daemon and resumes from `events_state`: from the
  earliest entry a still-open rule depends on (so a restart loop is neither
  split nor counted twice across a restart), else just after the last cursor
  read; on first run from `retention.events_days` back. Boots come from the
  journal's boot list; a boot's `boot_end` is decided once a later boot
  runs, from filtered reads: its logind shutdown or PID 1 stopping
  `multi-user.target` within its last 30 minutes and after its last resume
  (or journald stopping in its last minute) is clean; otherwise the next
  boot's journald "uncleanly shut down" line
  or a non-orderly reset reason confirms the abrupt end. A failure reading
  boots is listed in `errors` and the rest of the thread runs on.
  Package logs are re-read when one's mtime changes, checked every 60 s.
- Catching up uses a handle on every journal file; once caught up it
  follows on one opened on just the files written since shortly before the
  last entry read (the active ones, and an archive rotated since), because
  a filtered step maps every open file and that is hundreds of MB of RSS.
  A rotation (an active file's inode changes) reopens it before reading on,
  so the rotated file's unread tail is still read.
- The thread never blocks the scheduler or the crash log: it sends
  `{"type": "events", "events": [...], "state": {...}}` records to the
  SQLite writer's queue (waiting for room rather than dropping), and each
  record's events and resume point commit in one transaction. A failure is
  listed in `errors` as `events` and retried with backoff up to 5 minutes.
- Retention: `retention.events_days`, default 90. An alert still open is
  kept until it ends.
- `history.db` (with `-wal` and `-shm`) is mode 0600 and the log directory
  0700, narrowed on start if an older daemon left them readable: they name
  other users' programs, units and package commands. The data folder is 0700.
- Without journal access the thread records only what the user's journal
  holds, and says so once in `errors`.

### Accounts and keys

The events thread looks at `/etc/passwd`, `/etc/group` and the daemon user's
`~/.ssh/authorized_keys` once a minute, and reads them only when a
modification time, change time, size or inode differs. What was last seen is
the `accounts` row of `events_state`, written only when it changes and in one
transaction with the events, so a change made while the daemon was off is
found at its next start, once. The first run records nothing.

- Recorded: a new account that can sign in, one gone, a second UID 0, a
  changed login shell or UID, joining or leaving `wheel`, `sudo`, `admin`,
  `docker`, `disk`, `libvirt`, `lxd` or `incus-admin` (by membership or
  primary group), and a new or removed key. Keys are kept as SHA-256
  fingerprint and comment, never the key.
- Quiet: accounts with no login shell, and new or removed ones below UID 1000
  (packages make them), unless they have UID 0 or an administrator group. A
  system account that gains a login shell is recorded.
- A file written within the last 2 s, or changed while read, is left for the
  next minute. A `passwd` or `group` file without a final newline, with a line
  short of fields or without `root`, a key file ending in half a key, and a
  missing or unreadable file keep what was seen before. A key file that was
  never there counts as no keys.
- `t` is the file's modification or change time. Data: `change` (`added`,
  `removed`, `uid0`, `changed`, `joined`, `left`, `key_added`,
  `key_removed`), `account`, `severity` (`warning` for `uid0` and
  `key_added`, else `normal`), and `groups`, `what`, `fingerprint` and
  `comment` where they apply. A new account and its groups are one event.
- `by` is set when the account tools' or `sudo`'s journal lines within a
  minute of `t` name exactly one person.
- Not seen: accounts only a directory service knows, `authorized_keys2`,
  other users' key files, and a change undone before the next look.

### Opened ports

The events thread asks the kernel (`sock_diag`) once a minute for listening TCP
and unconnected UDP sockets only, whether or not connections are recorded. A
`port` event is made for a program and port that can be reached from the
network and was not known, once two readings in a row have it.

- Reachable means not bound to loopback, as the Checks screen judges it;
  private and link-local addresses count. A firewall is not looked at.
- The same thing is (program file, protocol, port); IPv4 and IPv6 are one.
  Version numbers and AppImage mount names in the path are ignored. Another
  account's file cannot be read, so its `.service` unit stands for it; with
  neither, the port alone does.
- Quiet: ports in `ip_local_port_range`; UDP on 68, 546, 1900, 3702, 5353,
  5355 and 5357 or a multicast or broadcast address; anything gone within a
  minute.
- What is known is the `ports` row of `events_state`, written only when it
  changes. A port unseen for 30 days is forgotten. The first run records
  nothing.
- Data: `proto`, `port`, `family`, `program` (path or null), `name`, `unit`,
  `uid`, `user`, `severity`. Which package owns the program is not looked up.
- The `new_port` alert rule, off by default, notifies each such event once;
  Show opens Connections, Listening, filtered to the port.

## Alerts

`sysmand` sends a desktop notification when something needs the user's
attention, with the app open or closed. An alert must be rare, true, and about
something the user can act on; whatever is only interesting stays in Findings
and Logs.

### Rules

On by default except `new_port`. "Held" means every reading over that time met the condition.

| Rule | Fires when | Clears when | Urgency |
| --- | --- | --- | --- |
| `disk_space` | a filesystem is ≥ 90% used with < 20 GiB available; critical at ≥ 97% with < 5 GiB | used is 2 points under the line, or available is 10% over it | normal; critical |
| `memory` | PSI `memory.full.avg60` ≥ 20%, or available < 5% of RAM with no swap or < 10% of it free; held 30 s | neither has held for 2 min | normal |
| `oom` | the events thread records an OOM kill | at once (it is an event) | normal |
| `drive_health` | SMART `passed` is false or lists a warning other than `temperature`; `media_errors` or a btrfs error counter rises; a btrfs device is missing | the verdict is good again; a risen counter is an event | critical |
| `drive_temp` | an `nvme` or `drivetemp` sensor is at or above its own `max`; held 60 s | 5 °C under it for 2 min | normal |
| `new_port` (off by default) | the events thread records a `port` event | at once (it is an event) | normal |
| `app_crash` | an app of this user crashed ([Crashed apps](#crashed-apps)) | at once (it is an event) | normal |
| `power_loss` | the boot before this one ended without a shutdown ([Went off](#went-off)) | at once (it is an event) | normal |

- Both disk conditions must hold: 90% of a 4 TB drive leaves 400 GB, and a
  small `/boot` is always under 20 GiB. Mounts under `/run/media` and `/media`
  are left out, since a full removable backup drive is normal.
- Kernels without PSI use the memory rule's second condition alone.
- SMART rules need the helper. Without it only the btrfs part runs, and
  Settings says so.

**Left out on purpose:**

- *CPU and GPU temperature.* CPUs under full load run at their limit by design,
  many laptop GPUs throttle in every game, and `k10temp` may report no limit.
  A custom rule covers them.
- *Other chips' limits.* DDR5 modules report a `max` of 55 °C, and Super I/O
  chips report register defaults for inputs that aren't connected.
- *Failed units, and crashes of what is no app.* The development machine
  recorded 293 crash and 348 failed-unit rows in three months, some folding
  hundreds of repeats. Logs and Recent events show them.
- *Battery low.* Most desktops already warn. A custom rule covers the rest.

### Crashed apps

"Firefox crashed", "At 14:50. It is running again." The journal entry of
`systemd-coredump` is read with the others the events thread follows; the core
dump is never opened. Of 205 crashes in 30 days on the development machine this
leaves five.

- **An app** is a program with an entry in the menu of applications: a
  `.desktop` file that is not `Hidden`, `NoDisplay` or `Terminal` (the terminal
  shows a crash itself). The entry's program is the crashed file, or a script
  that is called like the crashed process or that names the crashed file. A
  Flatpak app is known by its scope's id. An entry with an argument that is no
  option, such as `sh -c …`, counts only when it is called what its program is.
- **Not told:** programs of other users; those in `/tmp`, `/var/tmp`, `/dev/shm`
  and `/run`; those in the home folder below a `.git` or a `CACHEDIR.TAG`; a
  process whose parent is the same program and still runs, such as a browser's
  tab; an entry not written from `systemd-coredump@…`, which journald sets
  itself; a crash more than 2 min from now by the clock, either way; and one
  within 15 s of a kill for lack of memory, which has its own alert.
- A crash waits 10 s. More of the same program in that time are one
  notification, "3 times, last at 14:50.", which does not say that it runs. "It
  is running again" needs a process of that program started after the crash whose
  parent is not that program.
- **Once a day** for each program, by its file and not its PID: until the next
  midnight, but at least six hours. `crashes_told` in `events_state` holds a
  checksum of the program and the two times, written once the notification was
  accepted.
- A crash recorded but not told when the collector stops is told by the next run
  while it is news.
- **Another reporter.** With `app_crash = true` nothing is told where another
  program tells this user of crashes; it is looked for at each crash:
  `core_pattern` names one (Apport, ABRT); a socket, path or service unit of the
  user's systemd that is waiting or running has `crash`, `coredump`, `drkonqi`,
  `apport` or `abrt` as a word of its name; ABRT's applet is on the session bus;
  or a process of the user is a `journalctl` that follows core dumps. When it
  cannot be known, the crash is told. `app_crash = "always"` tells anyway.
- `app_crash` in the answer to `quiet_list` says which it is: `state` is `told`,
  `quiet` (`by` tells already), `off`, or `unseen` (the kernel does not give
  crashes to `systemd-coredump`, so the journal has none); `by` is the other
  reporter's name and `why` how it is known.

### Went off

"The computer went off without shutting down", "It was last on at about 14:50."
It says nothing of a cause, since a held power button looks the same.

- Told when the `boot_end` of the boot right before the running one is
  `confirmed` (see [Events in `sysmand`](#events-in-sysmand)). `data.last_on` is
  the later of the journal's last entry and the last sample, and is only there
  for an end that is told.
- **Not told:** an end during sleep, as an empty battery cannot be told from a
  power cut; an end nothing in the next boot confirms; a boot whose start is not
  in the journal; when samples go on for more than 10 min after the journal
  ends, since another start may lie between; the first run of the collector; and
  in a container or virtual machine, by the `Virtualization` property of the
  user's systemd. A kernel panic is told, as it has no event of its own.
- **Once.** `power_loss` in `events_state` holds the boot that ended and the one
  that found it, is saved in one transaction with the event, and is removed once
  the notification was accepted. A restart of the collector in between tells it;
  another start of the computer does not. It is retried without an end, since a
  collector can run long before anyone signs in.

### Custom rules

One threshold on one series, named by its path as Explorer shows it:

```toml
[alerts]
enabled = true
disk_space = true     # one switch per rule; thresholds are fixed
memory = true
oom = true
drive_health = true
drive_temp = true
new_port = false
app_crash = true      # "always": also where another program tells of crashes
power_loss = true
mute = ["/mnt/archive"]            # mount points or block devices

[alerts.custom.cpu-hot]
series = "/cpu/temp_c"
above = 92                         # or `below`, never both
for = 60                           # seconds held
```

It clears once the condition has not held for `for` seconds. An invalid rule
stops the daemon at start, like any other bad key. A series that never appears
is printed to stderr and shown in Settings, since devices can be absent.

### Evaluation

- `Alerts::observe(&record)` runs on the scheduler thread, after the record is
  in the crash log. It reads a handful of fields, does no I/O and never walks
  `processes.table`. Limits come from the meta record.
- State is kept per (rule, entity): ok, pending, firing. A gap of more than
  three of the module's intervals (suspend, a stalled module) resets a pending
  alert, so a hold never spans a sleep. A missing value changes nothing; an
  unmounted filesystem or removed device closes its alert silently.
- Counters compare with the last value stored in `events_state`, so errors that
  appeared while the daemon was stopped are still reported. The first value
  ever seen is only the baseline, and a lower value is a new baseline.
- Drives are identified by the serial number in the storage meta, never by
  block device name alone: `nvme0n1` and `nvme1n1` can swap between boots,
  which would read one drive's counter as the other's. A drive without a serial
  keeps its state only until the daemon stops.
- OOM kills older than 2 min are not notified, so catching up on the journal
  at start is silent.

### Recording

Each alert is an `events` row of kind `alert`: `t` is when it fired, `key` is
`rule:entity:t`, `summary` is the title, `boot_id` is null, and `data` holds
`rule`, `entity`, `severity` (`normal` or `critical`), `value`, `threshold`,
`ended` (null while active; equal to `t` for a risen counter) and `body`. An
escalation or an end updates the row. `quiet` is true when its last change was
held back because the user silenced it ([What is quiet](#what-is-quiet)); an
`oom`, `port`, `crash` or `boot_end` row has it as well. What one sample record changes, counters
included, is one transaction, so a counter is never saved without its alert.
Chart markers and Recent events take it as they take other kinds. An OOM kill
already has its own row, so it is notified without a second one.

Alerts still open are loaded at start, so a disk that is already full is not
announced again on every boot. There are no reminders. An alert that clears and
fires again within an hour is recorded but not notified, unless it is now
critical or the one before was quiet, so nobody was told of it. A risen counter is notified at most once an hour per drive, critical
or not, since a failing drive can add errors at every reading.

### What is quiet

The user can say of an alert that it sends no notification, for today or for
good. It is evaluated, recorded and shown in the app all the same. The list is the
collector's own (`quiet` in `events_state`), since `sysmand` never writes the
config; `[alerts] mute` stays beside it, is in the list with `source` `config`,
and can only be undone in the file.

An entry has `id`, `source` (`user` or `config`), `rule`, `entity` (null: all of
the rule), `title` (of the last such alert, else plain words), `since`, `until`
(null: for good), `until_restart` and `critical` (it holds back critical alerts
too). The types are in `schema::quiet`. At most 200; asking again for the same
rule and entity changes the entry and keeps its `id`.

What `entity` is, which must match exactly:

| Rule | `entity` |
| --- | --- |
| `disk_space` | the mount point, as `fs` names it |
| `memory` | none: it is about the whole computer |
| `oom` | the program's name as the kernel gives it (at most 15 characters), or the unit's when only that is known |
| `drive_health` | the drive's serial number for its verdict, `<serial>/media_errors` for its error counter; `btrfs/<uuid>/<device>` for a missing device, with `/errors` after it for its counters |
| `drive_temp` | `<serial>/<sensor>`; `drivetemp/<address>/<sensor>` for a SATA drive, whose sensor does not say which drive it is in |
| `new_port` | the event's `key`: `tcp:8080:/usr/bin/web`, with the program as in [Opened ports](#opened-ports), empty when unknown |
| `app_crash` | the event's `data.program`: the program's file, with the version numbers in its path as in [Opened ports](#opened-ports), or `flatpak:<id>` |
| `power_loss` | none: it is about the whole computer |
| `custom.<name>` | the rule's series |

- **Today** ends at the next local midnight, but at least six hours on. When the
  clock is set back to before the entry was made, today ends as if said then.
- **What breaks through today:** a critical alert about an entity that was not
  critical at the click. So a full disk speaks again when it gets critical, and
  with all of `drive_health` quiet for today another drive that starts to fail is
  told. An entry for an error counter always holds, since a rise is never less
  than critical. **For good** holds back everything, and `critical` says so.
- **The end and the undo** send nothing for an alert that is still active, only
  for a new one or an escalation.
- **A drive with no known serial number** (`dev:…`, `drivetemp/…`) can only be
  quiet for today, and only until the daemon stops or the drive is unplugged:
  another drive can have its name after that. "For good" is refused.
- **A custom rule** that is renamed, deleted or given another series takes its
  entries with it at the next start.
- **On the screen.** What is shown already is closed with `CloseNotification`,
  sent to the unique bus name of the server that gave the id. What waits for the
  server is dropped; the row of an active alert then says `quiet`, that of a kill,
  a port or a risen counter doesn't. The test is never quiet.
- **Saved first.** The answer comes once the list is on the disk (`synchronous`
  `FULL` for that write), so neither a kill nor a power cut takes it back. When it
  cannot be saved the request is refused and nothing changes.
- **Two locks.** `changing` is held over a whole change, the write included;
  `now`, which the scheduler asks when an alert fires, never over any I/O. Whether
  something is critical is noted under the same lock as the decision, so a click
  and an escalation at the same moment have an order.
- **Don't tell me again** on a notification is such an entry for `today`, since
  a click is easily made by mistake. `Worker::signal` makes it from `Sent.about`,
  the thread's loop closes the notification, and a quiet one says so with
  **Undo** as its only button, which removes that entry. When it is refused, the
  reason is told once. A kill of a program with no name has no such button: it
  would silence every kill.

### Delivery

- An `alerts` thread owns the D-Bus connection and writes the rows. The
  scheduler hands it work with `try_send` and retries on the next tick when the
  queue is full, so a slow notification server never delays the crash log. The
  events thread offers it new OOM kills the same way, without waiting. A method
  call is given 10 s.
- `org.freedesktop.Notifications.Notify` through `zbus`, already in the
  workspace. The connection opens on the first alert, so a machine without one
  pays nothing. `desktop-entry` is `sysman`; escalation replaces the earlier
  notification. Text is escaped when the server supports `body-markup`.
- The user service can start before the desktop does. Nothing is sent in the
  first 60 s; a failed send is retried every minute while the alert is active,
  then dropped. An OOM kill or a risen counter, with nothing left active, is
  retried for 10 min. The last failure is listed in `errors` as `alerts`, once
  until it changes or a send works. An alert recorded but not yet sent when the
  daemon stops is not sent by the next run, except for a
  [crash](#crashed-apps) and a [power loss](#went-off).
- Buttons, in the order of use, as some desktops show only the first: **Ask**,
  **Show**, **Don't tell me again**. Clicking the notification itself is Show,
  which opens the app on the screen for the rule: Disk for disk and drive rules,
  Processes for `memory`, Logs for `oom`, Explorer for a custom rule, and Logs
  at the time for `app_crash` (of the last crash) and `power_loss` (last on).
  When the server has no `actions` capability no button is sent, so the text
  always stands alone: "/ is almost full. 4.2 GiB left (97% used)." The test
  notification has none. Each button acts once.
- Ask runs `sysman ask --event <kind> <key>`, the row's in `events`, the same
  way as Show. Nothing of the notification's text is in the arguments; the app
  reads the row itself. A key of more than 200 bytes or with control characters
  gets no button, and a `$` in one is doubled, as `systemd-run` would read it as
  a variable.
- Show runs `sysman --open <screen>` (`logs:<unix seconds>` for a time) through `systemd-run --user --collect`.
  The app then is not in `sysmand`'s cgroup, so restarting the collector does
  not close it, and it gets the session's display variables, which `sysmand`
  may have started too early to have. The `ActivationToken` signal's token is
  passed on as `XDG_ACTIVATION_TOKEN` so the window can take focus. The binary
  is the one beside `sysmand`, else `sysman` from `PATH`. An app that is
  already open shows the screen and comes to the front with that token
  ([One running program](#one-running-program)).
- A click counts only from the server that gave the notification its id, while
  that server still owns the name: any program on the bus can address an
  `ActionInvoked` to the daemon. For the same reason an id is never passed as
  `replaces_id` to another server.

### In the app

- Settings → Alerts: the main switch, one per rule with its condition in
  words, the mute list, custom rules, and **Send a test**. The test is a new
  socket request, `{"cmd":"test_alert"}`, so it proves the daemon can notify,
  and it shows the error when it can't. It works with alerts off and in the
  first 60 s, has no button, and replaces the test before it; one is in flight
  at a time.
- Dashboard: active alerts lead Recent events. Explorer: the bell ("Alert me…")
  on a line in the inspector starts a custom rule for its series. Lines worked
  out from several series, and processes, have none.

### Order of work

1. Config and evaluation, custom rules included, tested on synthetic records.
2. Recording, delivery, Show and `test_alert`, tested against a fake server on
   a private bus.
3. `sysman --open`, Settings → Alerts and the Dashboard.
4. "Alert me…" in Explorer.

Done when each rule has tests for firing, clearing, not flapping and not firing
across a gap; a replay of the development machine's raw history raises no false
alarm; delivery is checked on GNOME, KDE and a standalone server; and CPU and
RSS are measured before and after.

## Finding a cause

`data::cause::find` takes a thing, a moment or a person's own words, and answers what is most likely wrong, why, and
what to try. It starts nothing that could change the system, sends nothing anywhere, and has one method for every kind
of thing:

1. **Things and links.** Services, programs, devices, the sound output and disks become a graph: what a service needs,
   the service a program runs in, a device's parent, who holds a device open, and whose own log lines name a device.
   Services and devices also meet by the plain words in their names. Targets and slices link nothing, as nearly
   everything needs them.
2. **Signs** on the thing and up to two links around it, further for what it needs: failed, starting over and over,
   crashed, ended for lack of memory, no driver, switched off or muted, not running though it should, full, paused,
   held by another program, weaker or slower than usual, an error never logged before. Each keeps where it was seen,
   when, and the value.
3. **Unusual** is judged against this computer: the 5th, 50th and 95th percentile of the last 14 days (7 for one
   program), from at least a day of readings, and log patterns compared with the 14 days before. Without that history
   nothing is called unusual, and the answer says so. A service that already failed on the days before is weaker than
   one that began to.
4. **Ranking.** A fault that something else needs comes first and takes the others as its results, as long as it did
   not begin later. Several services that log the same error are one cause. At a moment only what happened from 15
   minutes before to 2 after it counts. A change close before the beginning is given as a reason, and alone is only a
   weak sign.

At most three causes are shown, each "Very likely", "Possibly" or "Only a weak sign"; a weak one only when there is
nothing better. `Outcome` tells apart that nothing unusual was found, that the part is not in this computer, that it
could not be read, and that no thing has that name. `unread` is part of every answer.

**What to try is data.** An action is offered only for the user's own services and for one program in an application's
own scope, never for what a login session or a system service holds. All else is a command to copy with its
explanation, built only from names that no shell can read as anything but a name. Names and lines from the log never
become part of a command, and a unit is taken from the log only where journald or the service manager vouches for it.

**Reading.** Every source has its own thread, so one that hangs is only left out. The first answer comes once
services, programs and hardware were read, or after 1.5 s; fuller ones follow as the log, changes and history come in,
with `reading` naming what is still missing. After 40 s the rest counts as unread.

**Area files** sharpen the method and are never needed by it: `sound.toml`, `bluetooth.toml` and `network.toml` are
built in, and more are read from `/usr/share/sysman/areas`, `/etc/sysman/areas` and `~/.config/sysman/areas`, where a
file with the same `name` replaces an earlier one. A file lists `words`, device `kinds`, `units` to look at, `outside`
(what to check that is not the computer) and `message`s (`contains`, `means`, `try`). It has no key for a command, and
a file with an unknown key is refused. The tests ask the same questions again with no area file at all.

## Freeing disk space

`data::free_space` looks for what can go, and `data::free_space::clear` removes what a person ticked. Nothing is ticked
in advance, and `Item::handling` says how each thing goes, whether it can be undone, what to know first and why it
can't be ticked.

| `Level` | What | Tick |
| --- | --- | --- |
| `Never` | the home folder and those above it, the folder of all caches, the Trash itself, mount points, another user's or root's files; also all that sysman only gives a command or a hint for: packages, logs, snapshots, kernels, containers | no |
| `Known` | a rule with a source names exactly this folder | yes |
| `YourDecision` | any other folder in the cache folder; a named one that holds a login, Local History, files not uploaded yet, a history, conversations, recordings, a git repository or a database; settings and saved work; a `target` with something in it that cargo did not make, that a program is started from, or that cargo can't clean | yes, after `Item::warning` |

Only what is `Known` counts under "comes back by itself". The rest is in `Totals::look_first`, and by itself in
`Totals::your_decision`. Files that lie loose in a cache folder beside a named one, as the login of Hugging Face does,
are not offered.

| What | How it goes | Undo |
| --- | --- | --- |
| Caches, picture previews, `node_modules`, what is `YourDecision` | sysman moves the folder to the home Trash, or to that of the disk it is on; the space comes free when that is emptied | yes |
| The same, when neither Trash can take it | `Way::ForGood`: sysman deletes the folder where it is | no |
| A `target` folder with only cargo's files in it | sysman runs `cargo clean` for that project and that folder | no |
| A Trash, at home or on a disk | sysman removes what was in it when it was listed; the folders `files` and `info` stay | no |
| What needs an administrator, containers, package tools, Flatpak | only a command to copy; sysman runs none of them and never asks for a password | no |
| Browser caches, snapshots | in the program that owns them | - |

- **A yes is for one plan.** `Plan` is made from ticked items, can't be changed or copied, and is used up by doing it.
  `Plan::your_decision` and `Plan::for_good` give the questions it has, with names, sizes and warnings, and `start`
  begins only with the `yes` of each of them, from this very plan, and with no other. A Trash is emptied first, and
  only of what was in it when sysman looked.
- **A move that fails never turns into deleting.** The step ends with the reason, and `Done::for_good` is the item to
  offer again, which needs a new plan and a new yes.
- **Looked at again right before.** The rule that offered a folder is asked again, with the programs and mounts of that
  moment, once before looking through the folder and once after. The folder is opened with `openat2`, through no link
  and onto no other mount, and has to be the one listed: same device, inode and time of birth, own, with nothing of
  another user and no other disk inside. What was not said when the person agreed, such as a history that appeared or a
  program that started, is left with the reason, and the rest goes on. A program that ran already is a warning. A
  kernel without `openat2` gets a refusal.
- **A move is a rename from one open folder to another**, never a copy and never over something. The note that `Restore`
  needs is on the disk first. A name can be given to something else up to the very rename, so what arrived is compared
  with what was checked and put back if it is another thing.
- **Restore during emptying.** Each thing in the Trash is first renamed to "sysman is removing this …", with a note of
  its own, and compared again. Before every file sysman asks whether the open folders are still where they were, so
  what is restored or moved away stays, except for one file at that moment. After an error or a stop the rest gets its
  name back. If sysman is killed, it is in the Trash under the other name, seen by a file manager and by the next look.
  What came or changed after the look, by its time of change, is left. Deleting for good works in the same way, without
  the rename.
- **cargo runs from `/`**, without its `CARGO_` variables, with 2 GB of memory and with one time limit for all projects.
  It asks `rustc` for its version even to clean, and inside a project the settings there could name any program as
  `rustc`. The folder must carry the tag that cargo writes, no setting may point elsewhere, and cargo itself has to name
  this project and this folder first. Files of a project are read only when they are plain files of at most 1 MB. Tools
  that run a project's own code to clean are not run.
- **Measured, not promised.** Free space is read before and after each step that frees something and for its disk, and
  never counts for more than the step could give. When it could not be measured, that is said. Btrfs, XFS, ZFS, bcachefs
  and F2FS give space back later, so sysman waits up to 4 s, and `so_far` says that more may come.

What stays possible: a program of the same user can swap a folder between the last check and the moment cargo opens it by
its path. Such a program could remove the files itself. Names are all that tells what is in a cache folder, so a history
under an unusual name in one that a rule names is not noticed. It can be put back, unless the Trash can't take it.

## Measuring a command

`data::measure` runs a command the user typed and tells its time, processor time, highest memory use and disk use, with
all that it started. `History` keeps the results beside earlier ones and `compare` puts the difference into words.

- **The kernel counts.** The command runs in a control group of its own, a transient scope from `systemd-run --user`.
  A scope and not a service: systemd-run becomes the command, so its folder, environment, output, exit code and signal
  are those of a plain child, and what outlives it goes on. A service would start in the environment of the service
  manager, and end what is left without a word.
- **The group is held until it was read.** Linux removes a group with its numbers when the last process leaves. A small
  shell process stays in it, and is told to go after the last reading. If sysman goes first, its pipe closes and it has
  systemd stop the group. The command begins only once sysman has read what was used before it.
- **A group is only taken if its name is the one asked for**, since all in it is counted and ended.
- **A number that is missing is `Err(Missing)`**, with the reason, never 0. By default systemd hands a user no `io`
  controller, so disk use is missing on most systems. Without a systemd of the user, or with the first version of
  control groups, the command still runs, with only its time. Then a stop reaches what stayed in its session.
- **Memory counts files that Linux keeps there**, as the kernel does. `files` is that part at the end, and `compare`
  says when it is most of a difference. Disk use is what reached the disk by the end of the command.
- **As typed.** The command is one argument of the user's shell (`$SHELL -c`), without the aliases of a terminal.
  systemd-run is told not to read `$`, and gets a description of its own, as the journal would keep the command.
  There is no input and no terminal, and sysman does not do it as root. Nothing but a view may call `start`; a test looks
  for other callers.
- **Stop** asks everything with SIGTERM, and ends the group through `cgroup.kill` 5 s later. What the command left
  running is listed and is ended only when asked, but it ends a series of runs, as it would disturb the next.
- **Output** is read to the end and kept only in memory, the first and the last 64 KB.
- **History** is `$XDG_DATA_HOME/sysman/measured.jsonl`, 0600, at most 300 uses, without passwords and output. A line
  that is damaged is left out. Runs whose ranges overlap are "about the same"; one run alone is given 5 % either way.

## One running program

A start of `sysman` that finds another one hands it its request and ends. `running.rs` finds and speaks to it,
`request.rs` is what can be asked, `ui/requests.rs` carries it out, `ui/windows.rs` opens the main window or the small
one, each once at most, and `ui/raise.rs` brings it to the front. What was asked and what is being written belong to the
`Assistant` of the program, so both windows show the same talk; scrolling, focus and the wait before Allow belong to
each window.

- **One per display and build.** The names of the lock and the socket in `$XDG_RUNTIME_DIR` hold a hash of the display
  the window would open on (`WAYLAND_DISPLAY`, else `DISPLAY`), the version and a hash of the program file's time and
  size. A second desktop session of the same user therefore gets a window of its own, where that user sits. After an
  update the new program never speaks to the old one: it opens, and says that another version is still open. Without
  `XDG_RUNTIME_DIR`, without a display, or when that folder is another user's, each start is on its own.
- **A lock decides, not the socket.** Whoever holds the `flock` is the program that is running. The kernel releases it
  with the process, so a socket left by a crash is known to be stale and is removed, and two starts at once cannot both
  win. The socket is 0600, and both sides check the user of the other with `SO_PEERCRED` before they say anything.
- **Nothing waits for ever.** The program that is running greets within 2 s and its window takes the request within 3 s
  (15 s while it is still being opened). Otherwise the new start says so, opens by itself, and waits for the lock in
  the background, to be the one that later starts find. A request is either taken or given up, never both. At most 16
  are heard at once, and a message has a largest size.
- **A request can only open and fill in.** `Request` is `Raise`, `Open(Screen)` or `Ask(About)`; unknown names and
  fields are refused. Its only way into the app is `destination`, which gives a tab and a `Link`, with every field of
  `Link` named so that a new one does not pass unnoticed. A `Link` cannot act. The Ask tab answers it with
  `data::cause`, which changes nothing and sends nothing, and an agent must stay behind a click there.
- **Its text is another's.** `Text` cannot be built, or read from a message, without being cut to 64 KB and freed of
  control characters, terminal sequences and marks that reorder text. A unit has to be named like one, and the name of
  a process is read by the program that shows it. An event is named by a known kind and a key of at most 200 bytes
  without control characters, and is read from the history, read only; one that is not there gets a sentence. A time
  for Logs is digits, from 2000 to 2100. Standard input is read only when it is not a terminal, for at most 60
  s; when standard error is no terminal either, 2 s without a first byte is enough, since a desktop may leave it open.

**Focus.** On Wayland only a token from the program the user just used moves the focus. GPUI uses
`XDG_ACTIVATION_TOKEN` once, for its first window, and offers no call that takes a later one. The new start sends its
token along, and `raise.rs` calls `xdg_activation_v1.activate` for GPUI's own surface, through the raw window handle and
a second event queue on the same connection, so GPUI is not patched. If the window is not active 400 ms later, or there
is no token, a token without a key press is asked for and used: compositors answer that by marking the window as urgent.
`Window::activate_window` does not do this, as its token names an old press, which sway and niri drop. On X11
`_NET_ACTIVE_WINDOW` is sent with the time in `DESKTOP_STARTUP_ID`, or else the server's present time, and the urgency
hint is set if the window manager refuses.

## Hosting an agent

`crates/data/src/agent/` runs the user's own AI agent over the Agent
Client Protocol, version 1, spoken directly as JSON lines. sysman holds no
account and no keys, and sends an agent nothing but what `Talk::say` is given.

- **Only agents that ask are offered.** `find` knows how to start each so that
  it asks before it acts. Where the agent has modes, the asking one is set
  before the first message, and the talk ends if it is refused, missing or
  reported to have changed. OpenCode has no modes: it is given a settings file
  and nothing confirms that it follows it. An agent without a known way is
  listed as found, not as hosted. Programs that another user could replace are
  passed over, and none is run just to be listed.
- **Every yes is for once and for what was shown.** The one option of the kind
  `allow_once` is chosen; with none, two, or an id used twice the request is
  refused, as is a change of mode. A question is about a snapshot of its step:
  if the agent changes the step before the answer, or asks again under the same
  request id, the question is refused and closed. `Step::input` holds all that
  the tool was given unless every part of it is in the other fields, and
  `Step::unshown` says when something can't be shown.
- **A keeper stands between.** sysman starts itself again with
  `--agent-keeper`; that process is the subreaper of the agent and ends all it
  started when the control pipe closes, which the kernel also does when sysman
  dies. Where it may make a control group, the agent runs in one and the kernel
  ends that as a whole; sysman does it if the keeper was killed. Elsewhere an
  agent that forks fast enough gets away, and `Event::Ended` has `gone: false`.
  What the agent asked another program to start does not count.
- **Held by Landlock.** From ABI 9 writing is held to the talk's
  own folder and the agent's own ones, and signals and sockets to the agent's
  own programs. No socket outside is open to it, the system bus included: over
  that it could suspend or restart the computer unasked, and have polkit put up
  a real password window that doesn't say who asked. So it can't look at
  services; sysman does that for it. Below ABI 9 the kernel refuses what an
  agent does directly, but any program with a socket can be asked to do it, so
  `Held` says that nothing is stopped, and Codex, which counts on being held,
  is not offered. Never held: reading, the network with what listens there on
  this computer, the mode, owner, times and resource limits, and other
  terminals. The agent's own settings stay writable to it. The limit can't be
  lifted from a running agent, also not by a yes. `sudo` and other setuid
  programs give it nothing on any kernel.
- **Little is passed on.** Of the environment an agent gets a short list and the
  names of its own keys (`find.rs`), not the way to the user's session; so it
  can't open a browser, and signing in is done in a terminal. Temporary files go
  to the talk's folder and are deleted with the talk.
- **Quoted text** goes in through `Quote`: masked by `crates/redact`, each line
  marked, said to be data.

`crates/data/src/assist/` stands between that and the screen, free of
GPUI. `Assist` is a list of items to draw and takes a yes only as the number of
a card.

- **A card is drawn from what would be carried out.** `act.rs` reads the raw
  arguments (`Ask::given`), never the escaped text or the title; an argument
  that it does not know means that nobody can allow it. For a file sysman reads
  itself what is there now. A password is masked on a card only after the
  answer, because a mask could hide a part of what runs; of a change to a file
  only the part that differs is kept then. No copy of the old text is made, so
  `can_take_back` is false.
- **What the eye would miss** is a warning (`sight.rs`): characters that can't be
  seen, which are also spelled out, long gaps and lines, letters among Latin ones
  that only look like them, some of them Latin letters too, and marks that only look like a quote or a `#`. A word that is
  written in one other alphabet as a whole is not warned of.
- **What runs later** is a warning too (`later.rs`): start files of a shell,
  autostart, user units, compositors, terminals, editors, cron, `authorized_keys`,
  git hooks, desktop entries and the user's own folders of `PATH`. It is given for
  a change to a file and for a command whose words name such a place and write.
  Where the shell alone knows what is written, by a variable, a list or a pattern,
  each value that stands in the command counts. A name that is put together from
  pieces, and what a program or a script writes by itself, is not seen.
- **Few questions at once.** Five can be open, together at most 8 MB, and not the
  same one twice; the agent gets a no to the others and the reason with the next
  message, as the protocol has no place for one. Cards are made on a thread of
  their own, so a yes does not wait for them, and a question that was withdrawn
  meanwhile is not looked at.
- **sysman carries out what was allowed, and the agent gets a no.** Its limit
  can't be lifted, and a yes to it as well would do the thing twice.
  `Talk::take` refuses the open question and answers `Event::Taken` at most once;
  only that starts it. If the question was closed before, nothing runs. The
  result goes to the agent in the next message. Only reading is left to the
  agent itself. What a command prints goes to whoever runs the model, without the
  passwords that `crates/redact` can tell by the name before them or by their
  form; each such card says so. The owner of an address gets what stands in it, so
  a card for a look at one, and for `curl` and the like, names the host first
  (`address.rs`), or says that it can't be told.
- **Stop always wins.** Before the agent runs it takes the first message back, and
  later each message that has not left (`Event::NotSent`). They go out of the list
  and come back with `Assist::take_back`, with their files; what sysman itself had
  to tell is told with the next message of the user. A message that has just left
  is cancelled at the agent and stays in the list.
- **A command** runs under a keeper of its own with no new rights, no input and a
  time limit. It starts in an empty folder unless the request names one, and
  the agent's own folders are not in its `PATH`. A stop, or the end of the talk,
  counts from the yes on, also before it has started. The last look at its files is
  on a thread of its own and is given up after 20 seconds, so a disk that is gone
  holds up no other card. The end of its output is
  kept and masked when it is over; from 64 MB on it is slowed to 32 MB a second.
- **Its sockets are held by Landlock** from ABI 9, and nothing else is: it writes,
  moves and deletes files wherever the user may. It reaches the Unix sockets that
  it makes itself and the three that tell the names of users, so not the system
  bus, Docker, the session bus or the compositor. The kernel adds that it can't
  mount, so `flatpak run` and `bwrap` are left to the user, and can't look into
  other programs, so `ss -p` and `lsof` leave out who has a port or a file open;
  the agent is told so with the result. Not held: the
  network with what listens there on this computer (`ssh localhost`), signals,
  and files that another program reads and acts on, such as `~/.bashrc`, a user
  service or the settings of a compositor.
- **One socket more** goes to a single plain command by its plain name
  (`rights.rs`): the system bus to `systemctl` with a verb that only looks and
  options from a list, also with `head`, `grep` and the like around it; one of the
  session to `systemctl --user`, `pactl`, `wpctl`, `gsettings` and `notify-send`
  with verbs from a list. Those of the session run without a shell, the card says
  that sysman can't stop what they ask for, and `gone` is never true. The program
  comes from a folder of root. What can have the session start any program
  (`systemd-run`, `gdbus`, `hyprctl`, `tmux`) is for the user in a terminal.
- **Below ABI 9** only the words of a command stand between it and those sockets.
  They then count wherever they stand and not only in the place of a program,
  what drops the closed address of the system bus is not run, and each card of a
  command says that sysman may not be able to stop what it asks for. A name that is
  not on the lists still reaches everything that the user reaches.
- **Which file would run** is read from the words by `shell.rs`, `source.rs` and
  `programs.rs`, when the card is made and again just before the start. A command
  that names a file or folder of the agent, or what another process has open, is
  not run. Where a shell or an interpreter of the lists, or the program itself, is
  named by a variable, a pattern, a pipe or a folder that can't be told, the user
  gets it for a terminal. Any other pattern is run with a warning.
  - **A file that root does not own is said.** "This runs {file}. What is in it is
    not shown here", and "it is made by this command" where the same command writes
    or loads it. "Can run" stands where a program that sysman does not know, or a
    text or a variable, is given it. `make`, `npm`, `pip`, `cargo` and the like get
    "sysman can't tell what {program} runs". A program that is found by its name in
    a folder of the user is only a fact on the card, unless it takes the place of
    one of root or the command itself makes it or leads there.
  - Words can't make this certain. Not seen: a file that code in `python -c` opens
    under a name without the ending of a script, one that a program finds through
    its own settings, and one that a program known as harmless is told to start in a
    way that is not on the lists.
- **A file** is swapped with the new one in one step and swapped back if what
  came out is not what the card showed. If another program writes it between the
  two swaps, both texts stay. A program that has the file open goes on with the
  old one, which is then lost, so the card says to close it. A link on the way
  there ends it. Several files are changed one after the other, and if one fails
  those before it stay changed.
- **Root** is for the user in a terminal. `rights.rs` goes by the words of the
  command. All other warnings count behind `sudo` as well, and where sysman also
  can't tell what would run, the card says to leave it. The agent is asked for
  plain commands there, and never for `sudo` in front of a script or a download. What it misses gets no rights from `sudo` on any kernel, and from ABI 9
  no socket to ask a service of root either.
- **A file goes along as content** (`attach.rs`), never as a path or a link to
  read, and only one that the user picked or pasted. It is read once; what the
  screen shows is what is sent. The agent hears that names and contents are data.
  - A **picture** (PNG, JPEG, WebP, told by its first bytes) is drawn again, at
    most 2000 pixels long and 3.5 MB, so place, camera, comments, what follows its
    end and colours under full transparency are gone. What can be seen on it is
    not hidden. More than 40 megapixels or 40 MB is refused before it is unpacked.
    One is drawn at a time, on a thread that is given up after 20 seconds.
  - A **text** is UTF-8, or UTF-16 with its mark, masked line by line as a settings
    file. Of more than 100 KB the end of a log is sent, else the start, in whole
    lines, and its size says so. A value that stands on another line than its name,
    or that has neither a name nor a known form, as in `.pgpass`, is not recognised
    as a password.
  - It goes as words between two lines with its own checksum, also where the agent
    takes embedded files: an agent puts such a file between marks that a text can
    hold itself, and what follows them would stand where the user's words do.
  - An agent that did not say it takes pictures gets none. If it fails on a message
    with files, `Assist::take_back` gives the message back. Files are kept in
    memory until their message is answered, 32 MB for a talk, and not on disk.
  - A **screenshot** comes from the desktop portal's own window. The desktop leaves
    a file of its own, which sysman does not delete.
- **When it ends**, the files in the agent's own folders that changed during the
  talk are listed, since nothing holds what they start later.

## Record format (schema 3)

Every record has `type` (`meta` or `sample`), `schema`, `t` (Unix seconds) and
`time` (local, with offset). A sample has one key per module that ran on that
tick and `errors` (`{module: message}`) when any failed; readers treat every
module key as optional. A meta record carries the effective config, each
module's interval and static `info` (hardware, topology, units, limits), and
`failed_modules`. Units are in field names (`_bytes`, `_bps`, `_pct`, `_mhz`,
`_c`, `_w`, `_ms`, `_s`, `_ps`). Types live in `crates/schema`; every
collector's output is tested to round-trip through them.

- Devices are keyed by stable id: GPUs by PCI address, dm devices by dm name,
  hwmon chips by `name/device`, filesystems by mount point (one entry per
  device, `mounts` lists the rest).
- `gpu`: `devices.<pci>` with `vendor`, `driver`, `backend` and common optional
  fields; `processes[]` from NVML or DRM fdinfo; `backend_errors.<pci>`.
- `cpu`: usage with guest time split out, per-core use and frequency, `temp_c`
  (package), `temps_c` (CCD/core), `power_w` (RAPL where readable); meta has
  vendor and topology (L3 groups, hybrid core types, preferred-core ranking).
- `processes`: top lists by CPU, memory and I/O, totals by name, and `table`
  (every row, kept out of the crash log); rows carry `start_time`. A `table`
  row carries `cgroup` only on the sample that first reports its instance.

## Config

```toml
[general]
interval = 2          # whole seconds
fsync = true
fsync_every_sample = false

[retention]
log_days = 2
raw_hours = 48
rollup_1m_days = 90
rollup_15m_days = 730
proc_rollup_days = 7
events_days = 90
# max_mb = 500        # the whole history; 2 % of the disk, from 50 to 500, when not set

[connections]
enabled = true
days = 7
max_mb = 100

[modules.<name>]      # every module: enabled, interval; plus its own options
```

Unknown sections, modules or keys, including a module's own options, stop the
daemon at startup with a message naming them.

## Status and next steps

1. ~~Collector: core, modules, SQLite, socket, per-process history.~~ Done.
2. ~~The app (`docs/APP-DESIGN.md`): every screen, Logs and event markers.~~
   Done, released as 0.2.0.
3. Alerts in `sysmand`: built, see "Alerts"; not released.
4. Sensor labels and scaling in Settings. `[modules.hwmon] sensors` is only
   editable in `config.toml` today; the form leaves it out because it renders
   every table option as prefix → seconds. Settings should list each chip's
   sensors with their live reading, and take a label, `multiply` and `offset`
   per sensor, showing the scaled value before it is saved.

## Not in scope yet

Docker container names in the collector, ARM CPUs, systemd service and
mdraid collectors.
