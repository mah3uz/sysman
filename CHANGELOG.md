# Changelog

## Unreleased

## 0.4.0 - 2027-01-01

A recorded history is converted in the background after the update, and sysman 0.3.0 cannot open it afterwards. See
"The collector and its history" below.

### Ask

- **Ask**, in place of Insights: say what is wrong in your own words, such as "no sound" or "it is slow", and sysman looks
  for the cause in services, programs, hardware, logs and what changed. It says why it thinks so, how sure it is and what to
  try, and checks again afterwards. It can also say what changed since yesterday, and why the computer went off by itself.
  It restarts only your own services, and asks first. What Insights showed is under **Findings**.
- **Assistants in Ask:** when sysman's own answer is not enough, you can continue with Claude, Codex, Gemini, Antigravity,
  OpenCode or goose, if it is installed on your computer. You see and can change what is sent first. It runs in its asking
  mode with your own settings. It looks around by itself and asks before it changes something or opens a file with keys or
  passwords. Codex and Gemini can read such files without asking, and some versions of Antigravity have changed files
  without asking; you are told before you send. What can't be undone has a red card. After your yes the assistant does it
  itself, and for administrator rights your desktop asks for the password. sysman is not a sandbox.
- **Ask reads like a chat:** your questions stand in bubbles, and answers show their headings, lists, tables, warnings and
  coloured code, each block with a copy button. Any text can be selected and copied, sysman's own answers too. A button copies
  a whole answer, and the menu of a conversation all of it, as Markdown. Text flows in as it is written, and the mark of the assistant stands beside its name. An answer loads nothing from the
  network, and a link opens only when you click it.
- **A model on this computer in Ask:** your questions stay here. It needs OpenCode, and a model in Ollama, LM Studio or
  llama.cpp, which you choose in Settings, Assistants. A model that can't be used says why.
- **Settings, Assistants** lists the assistants on this computer. **Connect** shows the one command that connects one, and
  sysman notices by itself when it is done. It installs nothing. `sysmanctl assistants` shows the same in a terminal, and
  `first NAME` chooses the one that Ask uses first.
- **Your conversations in Ask are kept,** in a sidebar you can fold away: open one to read it as it was, ask again, or go on
  with it. The list shows who answered, when, and whether an assistant is working or waiting for you. Search them, rename or
  delete them, or pin one to the top. They stay on this computer for 30 days after the last question, and a pinned one until
  you delete or unpin it. Passwords are taken out as far as sysman recognises them, and of what a command printed only the
  first line is kept. Settings, Storage deletes them all or turns this off.
- **Files and screenshots in Ask:** add them to your question with the paper clip, by pasting or by dragging them in; they wait there until an assistant is connected. You see exactly what is sent, and passwords sysman recognises are taken out of text files.
- **Ask Sysman in a window of its own:** a small window with its own entry in the menu, `sysman ask`, and Pop out in the Ask tab. It shows the same talk as the tab.
- **Ask about this:** on log entries, services, processes, disks, network adapters, connections and alerts. It opens the question
  with its details and its time filled in.
- **Why a service failed:** Ask shows its own last words from the log, what they mean where sysman knows, what changed since it last worked, and what to try. Ask about a line of the log, and it explains it or says that it does not know.
- **What is this, and do I need it?** The details of a process and a service say what it is, which package it came from, what
  needs it, and whether the computer starts with it.
- **Cases:** `sysmanctl case` keeps a problem, what was seen, what was tried and what helped, and shows the old case first
  when the same signs come back. `case show ID --report` makes Markdown for a bug report.
  It says who wrote each text, and closing a case again keeps how it ended before.
  In the app they are under **Cases** in Ask: keep an answer as a case, add what you tried, and close it with what helped.
  Settings, Storage shows their size and deletes closed ones.
  **Watch for a week** looks for the same trouble while sysman is open, and the case and Ask's start page say if it came back.
- **`sysman ask`** opens the app with a question, a service (`--unit`), a process (`--pid`) or what a command says.
- **`sysman mark`** keeps the moment something happened, with your words if you like, without opening a window. Put it on a keyboard shortcut, or press Ctrl+M in sysman. The moment shows on the charts and in Ask.

### Alerts and the Dashboard

- **Alerts:** `sysmand` sends a desktop notification when a disk is almost full, memory is running out, something was
  killed to free memory, a drive is failing or a drive is too hot, with the app open or closed. They are on by default.
  - **Show** opens sysman on the screen for the problem (`sysman --open disk|processes|logs|explorer`).
  - **Ask** opens Ask with that alert and what was logged around it, and **Don't tell me again** silences it for today, with
    Undo. For a crash or a power loss, Show opens the log at that time.
  - **Your own rules:** a limit on any recorded series, from Settings → Alerts or the bell in Explorer's inspector.
  - **Settings → Alerts:** a switch for each rule, muted disks, and a test notification. `[alerts]` in `config.toml`.
  - Active alerts lead the Dashboard's Recent events, and alerts mark the charts.
- **Quiet alerts:** `sysmand` can keep one alert or a whole rule quiet, for today or for good. It is still recorded, and what becomes critical still speaks up unless you said never.
- **Crashes and power loss:** sysman tells you once when an app crashed, and when the computer went off without shutting down. It stays silent where the desktop already tells of crashes. Settings, Alerts has a switch for each, and a list of all that you silenced, with Undo.
- **Dashboard:** one line says what needs attention now: failed services, crashes, programs killed for lack of memory, wrong passwords, a disk that will be full within two weeks, a restart that is due, a clock that is off. Each item opens the place that explains it, and the line says when something could not be checked. Insights shows the same list.

### Processes and programs

- **Processes at a past moment:** choose a time and see what ran then, step back and forward, and sort by what changed. Also from Explorer and from a line of the log.
- **Programs that start:** sysman now records every program that starts, even very short ones: who started it, when, and how it ended. Passwords in command lines are removed as far as they can be recognised. Settings, Collector turns it off or changes how long it is kept. Needs Linux 6.6 or newer.
- **Run and Measure**, in Processes: run a command and see how long it took and what it and everything it started used, beside earlier runs. Two runs can be compared side by side.
- **Pause a program, or give it less of the processor,** instead of ending it. sysman says what else it reaches, marks it while it
  lasts, and leaves the desktop itself alone.
- **Programs and services have cards:** the same card for a program in every list, and a picture for what a system service does. An app without one shows its own icon on a plain card.
- Programs and services have their card in more places: Activity, the Dashboard, Startup, Scheduled, Boot Time, Ask, Free Up Space, Explorer, GPU, log details and the search of everything.

### Services and starting up

- **Services:** what runs in the background on this computer, failed ones first, each with the reason, its last log lines,
  its runs, its CPU and memory over time, and what starts it. Start, stop and restart from there.
- **Scheduled jobs:** in Services, everything that runs by itself at a set time, from systemd timers and cron: when it last ran and how that went, when it runs next, what is overdue, and which jobs run at the same time.
- **Startup:** in Services, everything that starts by itself: services, timers, cron jobs, desktop autostart, shell start-up files, kernel modules and SSH keys, with what each is for, which package it came from, and what is new since you last looked. Services, timers and autostart entries can be turned off there.
- **Boot Time:** in Services, how long this computer took to start and what took the time, step by step, with the services that held up the start marked, and every recorded start beside the usual one, with package changes marked.
- **Compare two starts:** in Boot Time, this start beside a usual one or any earlier one: what was changed in between, what took longer, and which services failed, messages appeared or devices were missing at only one of them.
- **Boot Time:** a start that did not finish, such as one cut short by a power loss, can be compared with.
- **Services:** stopping or restarting a paused service of your own continues it first; before, systemd refused. For a
  system service, or one paused along with its group, sysman says that it is paused.

### Logs

- **Logs:** filters are now chips you can add, change and remove. Right-click a line to show only that program, service or user, or to hide it. The search field suggests names as you type, the side list counts them, and any filter can be copied as a `journalctl` command.
- **Logs search** also filters by user, program, process and service run, leaves matches out with a leading `-`, takes
  times such as `since:` and `around:`, and says when a name is unknown.
- **Exact times in Logs:** Custom… shows any span to the second, last night, yesterday, or the moments around a time, also
  from a pasted timestamp. When there are too many entries to show, the hour that was cut off is one click away.
- **Logs, charts:** drag across the bars to zoom in, as deep as you like, with a way back. Split them by level, service, app or user. Beside them: who writes the most, at which hours it repeats, and what changed since the time before, which it only compares when it is fair to.
- **Similar messages in Logs:** *Similar* shows messages that differ only in numbers, names and paths as one row. *New since*
  lists the kinds of warnings and errors that were not there before the previous boot, yesterday, the last update or a time
  you choose.
- **Log files in Logs:** programs that write their own log file, such as a compositor, a game launcher or a web server, are listed by program with their size. They open in the same list, search and chart as the journal, alone or together with it in order of time. Older, compressed parts are read too, and any file or folder can be added. Files are read where they are and never copied.
- **Logs, details of an entry:** what everything else logged just before and after it, the other runs of the same service and how each ended, the session it belongs to, and the catalog's explanation where there is one. A failed service's card shows its own error and whether it is still broken. The list can show the time between lines.
- **Dismiss what you have dealt with:** everything that asks for attention on the Dashboard, on the first page of Ask and in
  Findings, and each card under *Worth a look* in Logs, has a button that takes it away until the same thing happens again or
  changes. Its right-click menu can hide it for good. What you dismiss in one of the first three is gone from all of them. The
  log itself stays as it is, and *dismissed*, below the list or beside the title, brings any of them back.
- **Logs, keep and share:** select several entries to copy, save (text, CSV or JSON lines) or bookmark with a note. A **report**
  puts them in order with what the computer was doing at the time, ready for a bug report or a message; names and addresses
  of people and computers are replaced, and recognised passwords always are. Bookmarks keep their text after the log is gone.
- **Fedora and openSUSE:** package changes from dnf and zypper show in Logs, with Boot Time's starts and in the recorded
  events, as pacman's and apt's do, where your user may read their history. On openSUSE only
  an administrator may read zypper's: the privileged helper reads it for them, and without it Logs and Boot Time say so.
- **NixOS:** package changes show in Logs, with Boot Time's starts and in the recorded events, told from the system's
  and your own profiles' generations.
- **Logs:** a finding for a successful sign-in that follows repeated failures.

### Security

- **Security:** in Logs, who signed in to this computer, from where and how, who is signed in now, what ran with administrator rights and what was refused, and changes to accounts. Passwords are taken out of commands. The many failed tries a server on the internet gets are one line.
- **Security, Checks:** is this computer reasonably safe? Open ports, the firewall, SSH, administrators, updates, disk encryption and more, each marked fine, look at this or can't tell, with what was found, why it matters and how to change it. A row can be ignored. Nothing is changed from there.
- **Activity**, in Logs under Security: what a user, program, service, process or session did, on one time axis: sign-ins, administrator rights, programs, connections, accounts, crashes and packages. With a list, what started what, and starts per hour.
- **Blocked, in Security:** what AppArmor, SELinux and the firewall stopped, in plain words.
- **Changes to accounts, administrator groups and SSH keys** are recorded, also those made while the collector was off, and listed
  in Security → Accounts.

### Network

- **Connections:** in Network, which programs talk to whom right now, how much, and what listens for others to connect.
- **Past connections:** look back over an hour, a day, a week or everything on record: which program talked to which address,
  how much and when, with a chart you can drag across, connections that failed, and addresses a program contacted for the
  first time. With a file you choose in Settings → Collector, each address also shows the company or network it belongs to.
- **Connection history:** the collector records which programs and services connected where, how often and how much they
  sent and received, for 7 days. On by default; the switch, the days kept and the stored size are in Settings, Collector.
- **A program that opens a port to the network** is recorded and shown in recent events. A notification for it can be switched on
  in Settings → Alerts.
- **The right side of Network** answers what people look for first: how this computer is connected, its addresses, router, DNS servers and VPN, how much data it used today and in the last 7 days, and which programs other devices can reach.
- **Is it slow, and where?** in Network: the delay to your router and to the internet, how much is lost and sent again, connections that failed, and cable or Wi-Fi errors with the moments the link dropped and why. Each says what is normal. Only your own router is asked, once a second, while the page is open.
- **What used the network, and who it talked to:** the Network page shows which programs moved most over the last hour, day or week, and the addresses or companies on the other side. Click one to see its connections of that time. This works without the helper, which adds how fast each program moves data right now.

### Disk

- **Free Up Space**, a new view of Disk: what can be cleared and what losing it means. It clears only what you tick and confirm, uses the Trash where it can, and asks separately before anything is deleted for good.
- **Find in Disk:** files by name, size, age and owner, or text inside files with passwords hidden. Each search can be copied as
  a command.
- **Who uses this?** in Disk: which programs keep a USB stick, a disk, a file or a folder busy, and what each is doing with it. Deleted files that still take space are found too, with the program that holds them. In Processes, a program's details list the files it has open.
- **Disk Map** opens as a list beside bubbles sized by what each folder holds: click one to go in. Escape, a click
  beside the bubbles, the mouse's Back button or the path above them goes back. The
  earlier map is still there as *Blocks*. What is too small for a bubble is in one bubble of smaller items, which opens the
  same way.
- **Disk Map:** in a narrow window the details panel gives way as the side panels of other pages do.

### Energy and sensors

- **Laptops:** sysman now records what the whole computer draws, each battery's watts, the screen's brightness and how
  long the processor slept deeply, each where the hardware gives it (contributed by Airradda). Energy shows them on a
  laptop, and Explorer has a chart for each.
- **Sensor labels and scaling:** `[modules.hwmon.sensors]` in `config.toml` names a sensor (`fan7 = { label = "Pump" }`)
  and turns a Super I/O chip's pin voltage into the rail's voltage (`in1 = { multiply = 12.0 }`). Scaled values reach
  the crash log and history; labels show in Hardware, Energy and Explorer and leave the sensor's history where it was.

### The whole app

- **Ctrl+K** finds anything by typing part of its name: screens, settings, programs, services, disks, users, metrics and actions. What is not found can be searched for in the logs. An action that ends a program still asks first.
- **Ctrl+K finds more:** ports and process numbers, log sources, folders, and the addresses your programs talk to.
- **Keyboard:** `?` lists every key. `/` goes to the search field, arrows, Page Up, Page Down, Home and End move in lists, Enter opens, Escape goes back, and Tab shows where it is.
- **More from the keyboard:** Tab leaves tables, Logs has keys for following, errors, findings and filtering by app (`x` now hides the app; `m` marks a line), Ctrl+K acts on the selected service, process or search, and `?` lists only what works on the open screen.
- **Without a mouse, and with a screen reader:** rows, cards and charts are read as one sentence, more is reached with Tab, arrows walk a chart and the process tree, Shift+F10 opens the menu of a row, and "Run now" and the startup actions are in Ctrl+K.
- **Screen readers:** buttons, tabs and switches have names and states, Ask's answers can be read and are announced when ready,
  and Settings → Alerts can be used.
- **One time range for all screens:** pick a preset, type an exact time or drag across a chart, and every linked screen
  shows it. Unlink a screen to keep its own. A time that is no longer kept says so.
- **Back and Forward:** buttons in the title bar, Alt+Left and Alt+Right, and the mouse's side buttons.
- **Links between screens** open at the right moment: from Explorer, log entries, top processes, drives, app traffic, alerts and
  failed sign-ins.
- **Logs, Processes and Explorer** keep the search, filters and selection when you leave them and come back.
- **Larger text:** labels, notes, side panels, card values and chart axes are easier to read, and nothing is smaller than
  11 px. Bold and Bigger in Settings grow from there, now with side panels, charts and table rows.
- **Easier to read:** grey and coloured text is stronger in dark and light, on every surface it stands on.
- **Marks say what they mean:** lines, stripes, dots, badges and counts now name themselves beside them or when pointed
  at, among them the line of Free Up Space, the lines of two-coloured charts, a sleep in any chart, and connections just
  opened or closed. Table heads with short words say what they stand for, a dash says why where it is known, cut text
  is shown whole, and the legends of Boot Time and Scheduled stay in a narrow window.
- **Narrow windows:** side panels make room for the list or chart and come back by themselves when there is space again.
- **What sysman can see**, in Settings under Access: what sysman can read on this computer, what is missing and how to change it, what it keeps and for how long. A new installation is offered it once.
- **One sysman at a time:** starting it again, or **Show** on a notification, brings the open window to the front.
- **Saved files** can be read only by you, in every screen that saves.
- **NixOS:** the repository is a flake. `services.sysman.enable = true;` installs sysman and starts the collector at
  login, `services.sysman.helper.enable` turns on the helper, and the app names these where it would switch a service on.

### The terminal

- **sysmanctl**, a program for the terminal, also without a display: `about` this computer, what needs attention `now`, the `processes`, `services` and `connections` there are, who uses a file or what is open (`files`), how the last start went (`boot`, `--compare` with earlier ones), `why` a program runs or what is behind a fault, what `changes` were made, what the system log says (`logs`, searched as in Logs) and what went on at one time (`moment`), as text or `--json`. It keeps `case`s too: a problem, what was tried and what helped, and says so when the same signs come back. `sysmanctl mcp` gives what it reads as tools to AI agents that may not run programs. `agent setup` teaches the AI agents you have about this computer, after showing you each file, and `agent remove` takes it back. Apart from `case`, `agent` and choosing an assistant it only reads. It has a manual page.
- **`sysmanctl`:** names that programs and files chose are in quotation marks, so they can't pass for its own words; a log
  source that is only the program's own word has `"program_checked": false` in JSON, and `logs` no longer gives `cursor`.
  `file:` reads any log sysman knows, in `/var/log`, your home folder, `/run/user` or a place you added on the Logs page,
  and refuses files that are no logs. `sysmanctl logs --files` lists those logs, without what is in them.
- **Tab completes `sysman`, `sysmand` and `sysmanctl`** in bash, zsh and fish with what fits there: your services, running
  programs, cases, log files and search words of this computer, not only the options.

### The collector and its history

- **History takes far less space:** recorded readings are packed without losing any of them (1.6 GB became 67 MB on one
  computer), and the collector writes much less to the drive. An existing history is converted in the background after the
  update; recording and charts go on meanwhile. sysman 0.3.0 cannot open a converted history, so copy
  `~/.local/share/sysman/history.db` first if you may want to go back.
- **The recorded history has a size limit:** 2% of the disk, at most 500 MB, or `[retention] max_mb`. The oldest detail goes
  first; alerts, crashes and power cuts stay. On a nearly full disk only 15-minute averages, events and alerts are recorded.
- **Storage, in Settings:** what the recorded history takes, how far back it goes and how long it is kept. Delete all of it, what is older than some days, or a time chosen there or in Explorer; nothing of it stays in the files.
- **The collector writes about five times less to disk:** samples are saved once a minute instead of at every reading.
  After a crash, the last minute is read back from the crash log.
- **On battery** the collector reads every 5 seconds instead of 2 while sysman is closed and all is calm.
  `[general] battery_interval` in `config.toml` sets it; the same number as `interval` turns it off.
- **Collector memory:** it no longer grows with every program that asks it something. After hours of use it could hold more than 200 MB; now it stays near what it needs.
- **Collector at start and at rest:** at each login it reads only the newest journal files, where it read through all of them
  before, often more than a gigabyte. With an NVIDIA card it takes 20 MB less memory where there is swap, and with an AMD or Intel one less
  processor time.
- **Crash log:** it is forced to disk at every reading only while something looks risky (heat, heavy load, low memory, drive or
  kernel errors, low battery) and for two minutes after; in calm times every 30 seconds. A power cut in a calm moment can
  lose up to 30 seconds of readings. *Force every sample* in Settings, Collector brings the old behaviour back.
- **Changed:** the crash log is now one file of fixed size, not a text file for each day. `sysmand --log` prints it as JSON
  lines for `jq` and `tail`; text files of earlier versions are still read, and deleted after `log_days`.
- The history database's write-ahead file is cut back to 64 MB after a large write.
- **Helper:** it can now list what starts by itself for other users: their scheduled jobs, startup programs and services, and the keys that may sign in to their accounts. For this its service may read home folders, which it could not before; it never changes them. To keep them closed, set `ProtectHome=yes` for `sysman-helper.service`.

### Fixed

- **NixOS:** a waiting restart is told by comparing the booted system with the current one, NixOS's own firewall is
  recognised, and the links and unit folders that every rebuild makes anew are not listed as changed settings.
- **Settings:** the close button is in the corner of the dialog, no longer in line with the tabs.
- **Settings:** Enter in a field no longer closes the dialog and loses unsaved changes.
- **Logs:** without `systemd-coredump`, a start's "No problems found" also says that crash reports need it.
- **Logs:** an out-of-memory kill reported by `systemd-oomd` counts only when `systemd-oomd` logged it.
- **Logs:** "Repeated failed sign-ins" counts only failures logged by a program that checks passwords; any program could
  fake it before. Failures at a lock screen that runs as you no longer count towards it.
- **Recorded processes:** passwords and access tokens in command lines are replaced with `***` before anything is stored.
- **Logs:** clearing a filter keeps the selected entry in view.
- **Explorer** no longer crashes when wide side panels leave the charts almost no room.
- Every screen shows the collector's last readings as soon as it opens, instead of saying there is no GPU, helper or
  filesystem until the next refresh.
- **Network traffic of each process** (helper): some received TCP was counted several times, and UDP sent over IPv4 from an
  IPv6 socket twice. Files sent with `sendfile` were missing on kernels before 6.5 (Ubuntu 22.04, Debian 12).
- **Charts** of something recorded for less than their whole span are no longer drawn too coarsely.
- **Processes:** a program whose name or command line is not valid text is listed too; before, it was left out.
- **Logs:** a log file that a running program has open is listed once, not twice.

## 0.3.0 - 2026-10-23

- **Why it's running:** select a process and the inspector says, in one sentence, why it exists, with the evidence
  behind it.
  - **Causes:** a system or user service enabled at boot, a socket, timer or D-Bus activation, a login autostart entry,
    an app you opened, a command run in a terminal, a process whose parent has exited, an SSH or other login session,
    a container (Docker, Podman, Kubernetes), Flatpak and Snap apps, cron, and the kernel. When sysman can't tell, it
    says why rather than guessing.
  - **The chain** from the cause down to the process, the unit's restart count, and the last and next run of a timer.
  - **If you end it:** whether systemd starts it again, after End or only after Force end, or whether it comes back on
    the next connection or login. The End process confirmation repeats this.
  - **Actions:** Stop, Restart and Disable the unit, each confirmed, and Logs for this unit. They are never offered for
    the unit that holds your desktop session.
  - **How sysman knows:** the cgroup, unit file and dependencies behind the answer.
  - A process still running an older copy of a program that an update has since replaced says so.
- **Listening on:** the selected process's open ports, each marked reachable from the network or from this machine
  only. Search `port:631` to find which process holds a port, or which socket unit is waiting on it.
- **Why it ran:** Explorer and the Logs inspector say why a recorded process ran, including processes that have
  exited. `sysmand` records each process's cgroup and parent once, when it first sees it; existing history is upgraded
  in place, and processes recorded before this say so.
- **Processes:** PID is the first column.
- `sysman-helper` can name which of another user's processes holds a listening port. It reveals only listening
  sockets, never connections.
- `sysmand` answers a new `listeners` request on its socket.

## 0.2.0 - 2026-10-20

- **Logs**, a new tab: the systemd journal and the package manager's history on one timeline.
  - **Sources:** kernel, hardware, services, apps, scheduled jobs (cron and timers), sign-ins and privileges, boot and
    power, crashes, and package changes (pacman, apt and dpkg).
  - **Finding entries:** search with tokens such as `unit:`, `prio:` and `boot:`, filter by priority and range, follow
    live, and save filters.
  - **Worth a look** cards come from fixed rules:
    - crashes, folded per program;
    - OOM kills;
    - failed units and restart loops;
    - boots that ended without a shutdown, with the CPU's reset reason when AMD processors report one, and sysman's
      last readings before the end;
    - GPU faults (NVIDIA Xid, amdgpu, i915 and xe) and disk and NVMe errors;
    - thermal throttling and repeated failed sign-ins.
  - **Boot timeline:** shows how each boot ended and how long the machine was off.
  - **Inspector:** the entry, the entries around it, every field, and what sysman recorded at that moment (CPU, memory,
    temperature and a crashed process's memory), with a link to Explorer at that time.
  - **Lanes view:** draws each category against CPU use and temperature.
  - **Actions:** Copy, Show backtrace, and Restart unit for failed units. Restart unit asks first, and is never offered
    for session or display-manager units.
- **Journal access:** without read access to the system journal (membership in `systemd-journal`, `adm`, or `wheel` on
  Arch), Logs shows only your own entries and says so, and it never guesses how boots ended.
- **Crashes without systemd-coredump:** where it isn't installed (the default on Debian and Ubuntu), crashes are found
  from the kernel's segfault lines.
- `sysmand` records notable events into history: crashes, OOM kills, failed units, restart loops, boot starts and ends,
  suspend and resume, and package transactions. Only short summaries are stored, never log text, and they are kept for
  `retention.events_days` (default 90, also in Settings → Collector).
- **Event markers:** Dashboard and Explorer charts mark these events, with a tooltip and a click through to Logs. The
  Dashboard rail has a Recent events card.
- `history.db` and the crash log are now readable only by their owner.
- **Settings:** General and Display are one tab, and the dialog's corners are rounded.
- **Processes:**
  - the inspector has its own time range, so changing it no longer changes the cards above the table;
  - the details button reflects whether the panel is open;
  - a selected row is tinted;
  - the table has a left inset.
- **Right-hand columns:** on Dashboard, GPU, Energy, Network and Disk they widen with the window.
- **Network:** Per-app traffic keeps its height, so the panels below it no longer jump.

## 0.1.0 - 2026-10-16

The first release.

- `sysmand`, a collector run as a user service: every 2 seconds it samples CPU, memory and pressure, sensors, GPUs,
  disks, network and processes. It keeps a crash log forced to disk line by line, so the last readings before a freeze
  or power cut survive, stores history in SQLite with rollups kept for years, and serves live data over a Unix socket.
- `sysman`, a native GPUI app with ten tabs: Dashboard, Processes, GPU, Energy, Network, Disk with a Disk Map,
  Hardware, Explorer, Insights and Groups. It follows the system font, offers light and dark appearances that can follow
  the desktop, and scales its text with a Regular, Bold or Bigger size.
- `sysman-helper`, an optional root service, off by default: SMART drive health, CPU package power, and per-process
  disk I/O and network traffic through eBPF.
- Hardware support across vendors: NVIDIA, AMD and Intel GPUs, and AMD and Intel CPUs.
- Packages: `sysman` and `sysman-bin` on the AUR, a `.deb` for Ubuntu 22.04 or newer and Debian 12 or newer, and
  `install.sh` for other distributions.
