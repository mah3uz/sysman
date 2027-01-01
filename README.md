<p align="center"><img src="assets/banner.svg" alt="sysman, a system monitor for Linux: see it live, look back, find the cause" width="100%"></p>

# sysman

A system monitor for Linux desktops: a small collector daemon that records what
your machine is doing, an app that shows it live and as history and helps to find
out what is wrong, and the same answers in a terminal.

- **`sysmand`** runs as a user service. Every 2 seconds it samples CPU, memory,
  pressure, sensors, GPUs, disks, network, processes and more. It stores history
  in SQLite, sends alerts, serves live data over a Unix socket, and keeps a
  [crash log](#after-a-crash-or-power-cut) on disk for what happened just before a
  freeze or a power cut.
- **`sysman`** is the desktop app.
- **`sysmanctl`** answers in a terminal, also without a display.

No root is needed for any of them.

## What it does

- **What needs attention:** one line on the Dashboard says so: a failed service, a
  crash, a disk that will be full soon, a restart that is due. Alerts tell you of
  the urgent ones, also while the app is closed.
- **Ask what is wrong:** say it in your own words, such as "no sound" or "it is
  slow". sysman looks for the cause on this computer and says how sure it is and
  what to try. Conversations are kept for 30 days, pinned ones until you delete
  them, and a problem can be kept as a case with what helped.
- **Go on with your own AI assistant,** if you like. You see what is sent before it
  is sent. It can look around by itself, and asks before it changes something.
  Claude, OpenCode, goose and a local model also ask before they open a file with
  keys or passwords; Codex, Gemini and Antigravity may not, and you are told so.
- **Look back:** every chart, the processes and the log at any time that was
  recorded, with one time range for all screens.
- **Processes and services:** what each is for, why it runs, what starts it, and why
  it failed. Scheduled jobs, what starts by itself, and what made the start slow.
- **Logs:** the system log and the log files of programs in one search, with
  package changes, sign-ins, administrator rights and a check of how safe the
  computer is.
- **Network:** which program talks to whom, now and in the past days, and where it
  is slow.
- **Disk:** a map of what takes the space, files by name or content, what keeps a
  disk busy, and what can be cleared. Only what you tick and confirm is removed.
- **Hardware:** GPU, energy, temperatures, fans, drives and every other sensor.

What sysman records and answers stays on this computer. Only an assistant that you
chose can send anything of it, and only what you agreed to.

## Hardware support

| | Supported | Verified on hardware |
| --- | --- | --- |
| CPU | x86: AMD (k10temp, zenpower) and Intel (coretemp, hybrid P/E cores) | AMD Ryzen 9 7950X3D |
| NVIDIA GPU | NVML, falling back to `nvidia-smi` if NVML hangs | RTX 4090 |
| AMD GPU | amdgpu sysfs and hwmon, per-process use from DRM fdinfo | Raphael iGPU |
| Intel GPU | i915 and xe sysfs, hwmon, fdinfo | fixtures only |
| Other | any hwmon sensor, NVMe, btrfs, batteries and peripherals, what a laptop draws, screen brightness | |

Backends without hardware here are tested against fixtures built from the
kernel documentation and are marked unverified.

Do you have hardware that is not in the last column? Please
[open an issue](https://github.com/mah3uz/sysman/issues) and say which readings
are right, wrong or missing, so that it can be added. A picture of the screen helps.

## Install

### Arch Linux

From the AUR, either `sysman` (builds the release from source) or `sysman-bin`
(prebuilt):

```bash
yay -S sysman         # or sysman-bin
systemctl --user enable --now sysmand
```

From a checkout, `just install` builds the package from the committed state,
installs it and starts the collector. The package installs the four binaries,
the systemd user unit, the helper's system unit (not enabled), menu entries for
sysman and Ask Sysman, icons, the manual page of `sysmanctl`, and completion for
`sysman`, `sysmand` and `sysmanctl` in bash, zsh and fish.
`sudo pacman -Rns sysman` (or `sysman-bin`) removes it.

### Debian and Ubuntu

Download `sysman_<version>-1_amd64.deb` from the
[latest release](https://github.com/mah3uz/sysman/releases/latest) (Ubuntu 22.04
or newer, Debian 12 or newer) and install it with its dependencies:

```bash
sudo apt install ./sysman_<version>-1_amd64.deb
systemctl --user enable --now sysmand
```

`sudo apt remove sysman` removes it and stops the helper.

### NixOS

`nix run github:mah3uz/sysman` opens the app to try it; live readings and history
need the collector, which the module starts for each user at login. Add the
flake to your configuration:

```nix
inputs.sysman.url = "github:mah3uz/sysman";
inputs.sysman.inputs.nixpkgs.follows = "nixpkgs";

# among the system's modules
imports = [ inputs.sysman.nixosModules.default ];
services.sysman.enable = true;
```

[The helper](#the-helper) is off; `services.sysman.helper.enable = true;` turns
it on for members of `wheel`. Remove the lines and rebuild to remove sysman.

### Other distributions

`install.sh` installs the prebuilt x86_64 release under `/usr/local` with sudo,
checks its checksum, enables `sysmand` for your user and warns about missing
shared libraries. It refuses to run over a pacman or dpkg install.

```bash
curl -fsSL https://sysman.asmechanics.com/install.sh | sh
```

Use `sh -s -- --version X.Y.Z` for another release, or run the script inside an
extracted `sysman-<version>-x86_64.tar.gz`. It records what it installed in
`/usr/local/share/sysman/install-manifest`; to remove exactly those files and
stop the services, run the script again with `--uninstall`. It keeps
`~/.local/share/sysman` (history and crash log) unless you add `--purge`:

```bash
curl -fsSL https://sysman.asmechanics.com/install.sh | sh -s -- --uninstall
```

### The helper

None of the packages enables the privileged helper (see [Live data](#live-data)).
Its socket is open to one group, which is `wheel` on Arch and on distributions
with a `wheel` group (`install.sh` prefers it) and `sudo` on Debian and Ubuntu.
Enable it with:

```bash
sudo systemctl enable --now sysman-helper
```

On NixOS set `services.sysman.helper.enable = true;` instead and rebuild.
Add yourself to that group if you are not in it, and log in again.

### From source

Requires Linux, a recent stable Rust (edition 2024) and, for the app, a Wayland
or X11 session with Vulkan.

```bash
git clone <this repository> sysman && cd sysman

# collector, as a systemd user service
cargo install --path crates/sysmand
mkdir -p ~/.config/systemd/user
cp dist/sysmand.service ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now sysmand

# app
cargo build --release -p sysman
./target/release/sysman

# terminal program
cargo install --path crates/sysmanctl
```

Check the collector:

```bash
systemctl --user status sysmand
journalctl --user -u sysmand -e      # startup and collector errors
sysmand --once                       # print one meta and one sample, write nothing
```

## Opening it from elsewhere

`sysman` runs once per desktop session. Starting it again brings the open window
to the front, and these commands reach it too. A question opens in a small window
of its own, Ask Sysman, which is also in the menu of your desktop:

```bash
sysman --open disk                   # or processes, logs, explorer
sysman --open logs:1799000000        # the log at a time, in Unix seconds
sysman ask                           # Ask Sysman, ready to type
sysman ask why is it slow            # a question in your own words
sysman ask --unit bluetooth          # a service; add --user for one of your own
sysman ask --pid 4242                # a process
sysman ask --event crash KEY         # an event of the history; notifications use this
systemctl status cups 2>&1 | sysman ask   # what a command says, up to 64 KB
```

`sysman mark` keeps the time, with up to 200 characters of your words, when
something has just happened. It opens no window, takes no focus and works with
the app closed. Put `sysman mark` on a keyboard shortcut in the settings of your
desktop, press it when the computer stutters, and look later: the mark is on the
charts and under **It just happened** in Ask. In the app it is `Ctrl+M`. The last
50 are kept in `~/.local/share/sysman/marks.json`.

The other commands only open and fill in a screen; sysman answers from this
computer, and nothing is changed or sent anywhere. `sysman ask` can be put on a
keyboard shortcut too. Whether the window may take the focus
is up to the desktop; one that refuses marks it as asking for attention.

A notification of sysman has the buttons **Ask**, **Show** and **Don't tell me
again**, where your desktop offers buttons. The last one is for today only and
can be undone.

## In the terminal

`sysmanctl` answers in a terminal, also on a server without a display. It reads
only, with three exceptions: `case` keeps its own notes, `agent` writes its own
skill files when you agree, and `assistants first` chooses the one that Ask uses
first.

```bash
sysmanctl now                        # what needs attention
sysmanctl changes --since yesterday  # what changed
sysmanctl logs unit:sshd since:1h    # search the system log
sysmanctl why slow                   # the likely causes, and how sure each is
sysmanctl case list                  # problems kept, and what helped
```

```
$ sysmanctl now
2 things need attention.
- critical: backup.service has failed
  ended with exit-code (status 1) at Dec 30 02:00
  log: "rsync: write failed: No space left on device (28)"
  see: systemctl status backup.service
- warning: /srv: full in about 3 days at this rate
  see: df -h /srv
Checked: system services, your own services, alerts, disks filling up.
```

`--json` gives the same as one object; `man sysmanctl` tells the rest.

`sysmanctl agent setup` writes a skill about this computer for the AI agents you
already have, after showing each file and asking. `sysmanctl agent remove` takes
it away again; pages you changed yourself are left alone.

Ask can continue with an assistant that is on your computer: Claude, Codex,
Gemini or Antigravity, OpenCode, goose or a local model through OpenCode. Settings, Assistants lists them, and **Connect** shows
the one command that connects one; sysman installs nothing itself.
`sysmanctl assistants` shows the same in a terminal, and
`sysmanctl assistants first NAME` chooses the one that is used first.

## Where things live

| What | Path |
| --- | --- |
| Config | `~/.config/sysman/config.toml` (optional; defaults apply without it) |
| Choices made in the app | `~/.config/sysman/ui.toml`, `groups.toml` (your groups), `bookmarks.toml` (kept log entries) |
| History | `~/.local/share/sysman/history.db` |
| Crash log | `~/.local/share/sysman/log/samples.ring` (`sysmand --log` prints it) |
| Marks | `~/.local/share/sysman/marks.json` (`sysman mark`) |
| Conversations in Ask | `~/.local/share/sysman/asks/` (30 days after the last question; pinned ones stay) |
| Cases | `~/.local/share/sysman/cases/` |
| Runs of Run and Measure | `~/.local/share/sysman/measured.jsonl` |
| Socket | `$XDG_RUNTIME_DIR/sysman.sock` (the collector); `sysman-*.sock` and `.lock` (the open app) |
| Service | `sysmand.service`: `/usr/lib/systemd/user/` from the Arch and Debian packages, `~/.config/systemd/user/` from source |

`XDG_CONFIG_HOME` and `XDG_DATA_HOME` are honoured. Settings, Storage shows how
large the history, the conversations and the cases are, and deletes what you no
longer want.

## Configuration

Every setting has a default, so the file is optional. Unknown sections, modules
or keys stop the daemon at startup with a message naming them, so a typo cannot
silently switch something off. Apply changes with
`systemctl --user restart sysmand`.

```toml
[general]
interval = 2            # base tick in whole seconds; no module runs more often
battery_interval = 5    # on battery, while sysman is closed and all is calm
fsync = true            # force the crash log to disk: at once in danger, else every 30 s
fsync_every_sample = false  # true: force every sample, to hunt a crash; more disk wear

[retention]
log_days = 2            # crash log: 32 MB for each, about a day of calm samples
raw_hours = 48          # full-resolution history
rollup_1m_days = 90     # 1-minute min/avg/max
rollup_15m_days = 730   # 15-minute min/avg/max
proc_rollup_days = 7    # per-process 1-minute history
events_days = 90        # alerts, crashes and other events
# max_mb = 500          # all of history.db; unset: 2% of the disk, 50 to 500 MB

[connections]           # which program connected to which address, and when
enabled = true          # false records nothing
days = 7                # hours are kept this long, minutes for a day
max_mb = 100            # the oldest is removed first beyond this size

[activity]              # every program that starts, also very short ones
enabled = true          # false records nothing
command_lines = true    # with passwords removed as far as they can be recognised; false: none
raw_hours = 24          # each program is kept this long
days = 7                # how often each ran in an hour is kept this long
max_mb = 200            # the oldest is removed first beyond this size

[modules.processes]     # every module also accepts `enabled` and `interval`
top_n = 10

[alerts]                # desktop notifications; also in Settings, Alerts
enabled = true          # false: none at all
disk_space = true       # a disk is almost full
memory = true           # memory is running out
oom = true              # something was killed to free memory
drive_health = true     # a drive is failing
drive_temp = true       # a drive is too hot
mute = []               # mount points or devices that send none, such as "/mnt/usb"
new_port = false        # true: a program opened a port the network can reach
app_crash = true        # "always": also where another program already tells of crashes
power_loss = true       # the computer went off without shutting down
```

Your own limit on anything that is recorded is easiest made in Settings, Alerts or
with the bell in Explorer. In the file it has a name, a series as Explorer shows
it, `above` or `below`, and for how many seconds it has to hold:

```toml
[alerts.custom.hot-cpu]
series = "/cpu/temp_c"
above = 90
for = 60
```

### Modules

| Module | Interval | Collects | Options (default) |
| --- | --- | --- | --- |
| `system` | 2 s | load, uptime, tasks, context switches, interrupts, forks, open files | |
| `cpu` | 2 s | total and per-state use, per-core use and frequency, package and CCD/core temperatures, time in deep idle, RAPL power where readable, topology | `per_core` (true), `frequency` (true) |
| `memory` | 2 s | RAM and swap breakdown, paging, OOM kills, zram, ZFS ARC | |
| `pressure` | 2 s | PSI stall time for CPU, memory, I/O, IRQ | |
| `helper` | 10 s | whether the privileged helper answers, and which of its sources work | |
| `hwmon` | 2 s | every board sensor: temperatures, fans, voltages, power | `chip_intervals` (`{ nct67 = 10 }`), `sensors` (none) |
| `gpu` | 2 s | per-device utilisation, memory, temperature, power, clocks, fan, throttling; per-process use | `processes` (true) |
| `display` | 10 s | screen brightness, where there is a backlight | |
| `disk` | 2 s | per-drive throughput, IOPS, latency, busy time, queue depth | `partitions` (false), `exclude` (`["loop"]`) |
| `net` | 2 s | per-interface rates, errors, drops, Wi-Fi signal; TCP and sockets | `exclude` (`["lo", "veth"]`) |
| `processes` | 10 s | every process (stored as history) and top lists by CPU, memory, I/O | `top_n` (10), `io` (true), `groups` (true), `cmdline_max` (200) |
| `cgroups` | 10 s | top apps, services and containers by CPU and memory | `top_n` (10) |
| `fs` | 30 s | space and inodes per filesystem (bind mounts and subvolumes counted once) | `exclude_fstypes` (`["squashfs", "iso9660"]`) |
| `netinfo` | 60 s | addresses, link state, default routes, DNS | `exclude` (`["lo", "veth"]`) |
| `storage` | 60 s | drive inventory and state, btrfs device errors and missing devices | `exclude` (`["loop", "zram"]`) |
| `platform` | 10 s | what the whole computer draws, where a sensor, the battery or the firmware says | |
| `power` | 60 s | batteries with their charge and watts, AC, peripheral batteries | |

`/platform/power_w` comes from one source at a time, named in `source`: Apple's system sensor, else the battery while
unplugged, else Intel's platform counter. `/cpu/deep_idle_pct` is the share of time the processor cores spent in their
deepest sleep. Each of these, and `/display/brightness_pct`, is there only where the hardware gives it.

`exclude` lists are name prefixes. `chip_intervals` maps hwmon chip-name
prefixes to seconds: some Super I/O chips (nct67xx) cost several percent of a
core when read every 2 s, so they are read every 10 s by default.

`sensors` labels and scales single sensors, by chip key (as in the crash log)
and the sensor's file stem in `/sys/class/hwmon`:

```toml
[modules.hwmon.sensors."nct6799/nct6775.656"]
fan7 = { label = "Pump" }
in1 = { label = "+12V", multiply = 12.0 }   # value = reading × multiply + offset
```

Super I/O chips report voltage rails as the voltage at the chip's pin, after
the board's resistor divider, so a 12 V rail reads about 1 V. `multiply` (and
`offset`, default 0) turn the reading back into the rail's voltage, in the crash
log, in history and for limits. The divider is a property of the board, not the
chip: take it from a libsensors config for your board, where `compute in1
@*(1+120/10), @/(1+120/10)` is `multiply = 13`, or from a multimeter. History
recorded before a sensor is scaled stays raw, and the meta record lists scaled
sensors under `modules.hwmon.info.scaled`. A label only names the sensor: the
crash log and history keep the sensor's own key (`fan7`), so a label can change
without splitting its history. Labels are listed under
`modules.hwmon.info.labels` and the app shows them. A setting that matches no
sensor is reported at startup in `journalctl --user -u sysmand`.

Measured cost with defaults: about 2% of one core, 3% while many programs start,
and about 75 MB of memory.

## After a crash or power cut

The crash log holds one record per tick, about a day or two of them.
`sysmand --log` prints it as JSON Lines, oldest first. Read the last lines
before the gap:

```bash
sysmand --log > log.jsonl
tail -1 log.jsonl | jq .                                          # latest sample
jq -c 'select(.type=="sample") | [.time, .cpu.temp_c, .gpu.devices[]?.temp_c]' log.jsonl
jq -c 'select(.errors) | [.time, .errors]' log.jsonl              # collector failures
```

For the log of another disk, set `XDG_DATA_HOME` to its `.local/share`. To
follow new samples, use `subscribe` on the socket (below).

While anything looks dangerous (heat, heavy load, little memory, a stall, a
voltage outside its limits, a drive or kernel error, an almost empty battery)
and for two minutes after, each sample is on disk before the next is taken.
Otherwise a power cut can take up to 30 s of calm readings. To hunt a crash
that comes out of nowhere, set `fsync_every_sample = true`.

- Temperatures climbing, or fan/pump RPM falling: cooling.
- Everything flat and normal to the last line: power supply or cabling.
- A burst of `gpu` errors or timeouts first: the GPU or its driver hung.

Every start writes a `meta` record with `modules.system.info.boot_id`; a new
boot id after a gap marks a reboot.

## Live data

The socket speaks line-delimited JSON, one request and one response per line:

```bash
echo '{"cmd":"latest"}' | socat - UNIX-CONNECT:$XDG_RUNTIME_DIR/sysman.sock | jq .cpu
```

| Request | Response |
| --- | --- |
| `{"cmd":"meta"}` | static information: hardware, topology, units, limits |
| `{"cmd":"latest"}` | the newest value of every module |
| `{"cmd":"subscribe"}` | meta, then every record as it is produced |
| `{"cmd":"processes"}` | the full process table now |
| `{"cmd":"listeners"}` | every listening TCP and bound UDP socket now, with the processes holding it where known |
| `{"cmd":"connections"}` | every open TCP and connected UDP socket now, with its program, service, bytes and delay where known |
| `{"cmd":"activity"}` | whether programs that start are recorded, since when, what was missed, and how much is stored |
| `{"cmd":"flush"}` | an answer once `history.db` holds every sample so far |
| `{"cmd":"delete","kinds":["connections"],"from":1767200000,"to":1767203600}` | deletes what was recorded then, for good: what will be deleted and the delete's `id`, or why not. Without `kinds`, everything; without `from` or `to`, from the start or until now |
| `{"cmd":"delete_status","id":1}` | how far that delete is, and what it removed |
| `{"cmd":"quiet","rule":"disk_space","entity":"/","for":"today"}` | keeps that alert quiet, `today` or for `good`; without `entity`, the whole rule |
| `{"cmd":"quiet_list"}` | what is quiet now, and whether crashed apps are told |
| `{"cmd":"unquiet","id":1}` | takes one of these back |
| `{"cmd":"test_alert"}` | sends a test notification |

History is read directly from `history.db` (SQLite, WAL mode; open it
read-only). Samples reach it once a minute, or on `flush`. The record format and
table layout are in [DESIGN.md](DESIGN.md) and `crates/schema`.

## Limits

Programs that start are recorded from Linux 6.6 on, and not in a container.
One that ends within an instant can be recorded without its name.

Without root, these are not collected: SMART health and wear, CPU package power
on most systems (RAPL is root-only), disk I/O and open files of other users'
processes, per-process network traffic, which of another user's processes
holds a listening port or a connection, which process made a connection too
short to be seen open, what starts by itself for other users, and on openSUSE
zypper's package history. The app shows them as "not permitted" rather than as
zero.

The optional privileged helper, `sysman-helper`, reads exactly these and
nothing else. For connections that is the process, its user, the remote address,
the port and byte counts, never what was sent; it starts counting them when first
asked. For other users it lists their scheduled jobs, startup programs and
services, and the fingerprints of the keys that may sign in to their accounts.
Of zypper's history it gives the packages, versions, times and commands, with
passwords removed.
It is installed as a system service but not enabled; turn it on
in the app's Settings, or:

```bash
sudo systemctl enable --now sysman-helper
```

It runs as root, limited by systemd to the capabilities it needs, with a
read-only system and no network. It answers only on
`/run/sysman-helper/helper.sock`, which members of the helper group (`wheel` or `sudo`, see Install) can open, and
`sysmand` picks it up within 10 seconds. SATA drive health needs
`smartmontools`; NVMe health, CPU power, other users' I/O, per-process
network traffic and connections need nothing more. Each source works on its own, and
`{"cmd":"status"}` says which ones do on this machine:

```bash
echo '{"cmd":"status"}' | socat - UNIX-CONNECT:/run/sysman-helper/helper.sock | jq .
```

## Development

```
crates/schema    record types, DB schema and series naming shared by daemon and app
crates/config    the settings file
crates/store     reading and packing the history
crates/journal   reading the system log and log files
crates/redact    takes passwords and keys out of text
crates/sysmand   the collector daemon
crates/sysman-helper  the optional privileged helper (builds an eBPF program; needs clang)
crates/data      what the app reads of the system and the history, without windows
crates/sysman    the GPUI app
crates/sysmanctl the terminal program
dist/            systemd units, desktop entry, completions, manual page, file layout, Arch PKGBUILDs, .deb scripts, install.sh, release CI,
                 the NixOS package and module
docs/            app design and the website
```

```bash
just check                 # format check, clippy, tests, single-gpui guard
just run                   # the app from this checkout
just once                  # one collector sample, nothing written
just                       # every recipe
```

Collectors read `/proc` and `/sys` through a root that tests point at fixture
trees, so most behaviour is tested without the hardware.

Debug builds of the app read a few environment variables for screenshots and
checks; release builds ignore them:

| Variable | Effect |
| --- | --- |
| `SYSMAN_DEV_TAB=<name>` | open on that tab or view, such as `Logs` or `Disk Map` |
| `SYSMAN_DEV_SETTINGS=<page>` | open Settings on that page, such as `Storage` or `Assistants` |
| `SYSMAN_DEV_ASSISTANTS=<scene>` | show made-up assistants in Settings and Ask: `none`, `connect`, `waiting`, `node`, `done`, `ready`, `all`, `old`, `local`, `local-none` or `local-gone` |
| `SYSMAN_DEV_ASK=<words>` | ask this in the Ask tab at the start |
| `SYSMAN_DEV_OPEN_AFTER_DATA=1` | open the window only once its data has loaded |
| `SYSMAN_DEV_SELECT=<comm>` | select that process in Processes |
| `SYSMAN_DEV_CALM=<prefix>` | the only units a debug build may pause or slow, by the start of their name; unset, none |
| `SYSMAN_DEV_HIERARCHY=1` | start Processes in hierarchy mode |
| `SYSMAN_DEV_FAKE_BATTERY=1` | show a made-up laptop in Energy, on battery; `plugged` has it charging |
| `SYSMAN_DEV_EXPAND=<iface>` | expand that adapter in Network |
| `SYSMAN_DEV_ASK_SCENE=<scene>` | show the Ask tab with a made-up assistant once a question is answered, such as `before`, `talk`, `critical`, `answered` or `crash` (all in `data/assist/made_up.rs`); `none`, `answer` or `earlier` go without one. No assistant is started |
| `SYSMAN_DEV_NOW=<scene>` | show a made-up state of what needs attention: `fine`, `one`, `six`, `memory`, `dismissed`, `loading`, `unread` or `unknown` |
| `SYSMAN_DEV_NOW_OPEN=1` | start with the Dashboard's full list of those open |
| `SYSMAN_DEV_SEES=<scene>` | show made-up states in Settings, Access: `all`, `missing`, `off` (no collector) or `nolog` |
| `SYSMAN_DEV_APP_ID=<id>` | use another Wayland app id |

Design: [DESIGN.md](DESIGN.md) (collector) and
[docs/APP-DESIGN.md](docs/APP-DESIGN.md) (app).

## License

MIT, as declared in `Cargo.toml`.
