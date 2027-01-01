<script setup>
import CodeBlock from '../../components/CodeBlock.vue'
import Topic from '../Topic.vue'

const groups = [
  ['[general]', 'How often it reads', [
    ['interval', '2', 'Seconds between two readings'],
    ['battery_interval', '5', 'The same on battery, while sysman is closed and all is calm'],
    ['fsync', 'true', 'Write the crash log to the disk at once in danger, and every 30 seconds otherwise'],
    ['fsync_every_sample', 'false', 'Write every reading to the disk at once, to hunt a crash. The disk wears more'],
  ]],
  ['[retention]', 'How long the history is kept', [
    ['log_days', '2', 'The crash log. It takes 32 MB for each'],
    ['raw_hours', '48', 'Every reading, in hours'],
    ['rollup_1m_days', '90', 'One average for each minute'],
    ['rollup_15m_days', '730', 'One average for each quarter of an hour'],
    ['proc_rollup_days', '7', 'What each program used'],
    ['events_days', '90', 'Alerts, crashes and other events'],
    ['max_mb', 'not set', 'The most the whole history may take, in MB. Not set: 2% of the disk, but at least 50 and at most 500'],
  ]],
  ['[connections]', 'Which program connected where', [
    ['enabled', 'true', 'Whether it is recorded'],
    ['days', '7', 'How long it is kept'],
    ['max_mb', '100', 'The most it may take, in MB'],
  ]],
  ['[activity]', 'Which programs started', [
    ['enabled', 'true', 'Whether it is recorded'],
    ['command_lines', 'true', 'Keep the commands too, without the passwords that sysman recognises'],
    ['raw_hours', '24', 'How long each program is kept, in hours'],
    ['days', '7', 'How long it is kept how often each one ran'],
    ['max_mb', '200', 'The most it may take, in MB'],
  ]],
  ['[alerts]', 'Notifications', [
    ['enabled', 'true', 'Turns all of them on or off'],
    ['disk_space', 'true', 'A disk is almost full'],
    ['memory', 'true', 'Memory is running out'],
    ['oom', 'true', 'Something was ended to free memory'],
    ['drive_health', 'true', 'A drive is failing'],
    ['drive_temp', 'true', 'A drive is too hot'],
    ['mute', '[]', 'Disks you want to hear nothing of, such as "/mnt/usb"'],
    ['new_port', 'false', 'A program opened a port to the network'],
    ['app_crash', 'true', 'An app crashed. "always": also where another program already tells you'],
    ['power_loss', 'true', 'The computer went off without shutting down'],
  ]],
  ['[alerts.custom.NAME]', 'A rule of your own', [
    ['series', '', 'What it watches, as Explorer names it, such as "/cpu/temp_c"'],
    ['above', '', 'The limit, if too much is the problem'],
    ['below', '', 'The limit, if too little is the problem'],
    ['for', '', 'For how many seconds the value has to stay past the limit'],
  ]],
]

const modules = [
  ['system', '2 s', 'Load, time since the start, number of programs and open files'],
  ['cpu', '2 s', 'Use, speed and temperature of the processor', 'per_core = true, frequency = true'],
  ['memory', '2 s', 'Memory and swap'],
  ['pressure', '2 s', 'How long programs wait for processor, memory and disk'],
  ['hwmon', '2 s', 'Temperatures, fans, voltages and power of all sensors', 'chip_intervals = { nct67 = 10 }, sensors'],
  ['gpu', '2 s', 'Graphics cards, and what each program uses of them', 'processes = true'],
  ['disk', '2 s', 'Speed and load of each drive', 'partitions = false, exclude = ["loop"]'],
  ['net', '2 s', 'Traffic and errors of each network adapter', 'exclude = ["lo", "veth"]'],
  ['processes', '10 s', 'All programs, and those that use the most', 'top_n = 10, io = true, groups = true, cmdline_max = 200'],
  ['cgroups', '10 s', 'Apps, services and containers that use the most', 'top_n = 10'],
  ['fs', '30 s', 'Free space', 'exclude_fstypes = ["squashfs", "iso9660"]'],
  ['netinfo', '60 s', 'Addresses, routes and name servers', 'exclude = ["lo", "veth"]'],
  ['storage', '60 s', 'Which drives there are, and their state', 'exclude = ["loop", "zram"]'],
  ['display', '10 s', 'How bright the screen is'],
  ['platform', '10 s', 'What the whole computer draws, where it can be known'],
  ['power', '60 s', 'Batteries, also of mice and headsets'],
]

const example = `[general]
interval = 5

[alerts]
mute = ["/mnt/usb"]

[alerts.custom.hot-cpu]
series = "/cpu/temp_c"
above = 90
for = 60

[modules.gpu]
enabled = false`

const label = `[modules.hwmon.sensors."nct6799/nct6775.656"]
fan7 = { label = "Pump" }
in1 = { label = "+12V", multiply = 12.0 }`
</script>

<template>
  <p>
    You rarely need this chapter: the most important settings are in the app, under Settings. They are kept in the file
    <code>~/.config/sysman/config.toml</code>, and you can also write it yourself. Without the file, the usual values apply.
  </p>

  <Topic id="settings-change">
    <ol class="do">
      <li>Open the file in a text editor, or make it. Write only what you want to be different:</li>
    </ol>
    <CodeBlock :code="example" :shell="false" label="~/.config/sysman/config.toml" />
    <ol class="do" style="counter-reset: step 1">
      <li>Restart the collector:</li>
    </ol>
    <CodeBlock code="systemctl --user restart sysmand" />
    <p>
      A misspelt word stops the collector, so that a mistake can’t turn something off unseen. If it does not start, see
      <a href="#no-collector">The collector is not running</a>; its messages name the word.
    </p>
  </Topic>

  <Topic id="settings-keys">
    <table class="stack">
      <thead>
        <tr><th scope="col">Setting</th><th scope="col">Usual</th><th scope="col">What it does</th></tr>
      </thead>
      <tbody v-for="[name, title, keys] in groups" :key="name">
        <tr class="group"><th colspan="3" scope="rowgroup"><code>{{ name }}</code> {{ title }}</th></tr>
        <tr v-for="[key, usual, says] in keys" :key="key">
          <th scope="row"><code>{{ key }}</code></th>
          <td>{{ usual }}</td>
          <td>{{ says }}</td>
        </tr>
      </tbody>
    </table>
  </Topic>

  <Topic id="modules">
    <p>
      Each module reads one part of the computer. In <code>[modules.NAME]</code>, <code>enabled = false</code> turns it off and
      <code>interval</code> sets how many seconds lie between two readings. Some have settings of their own, shown here with
      their usual values. <code>exclude</code> leaves out names that begin with these letters.
    </p>
    <table class="stack">
      <thead>
        <tr><th scope="col">Module</th><th scope="col">Every</th><th scope="col">What it reads</th></tr>
      </thead>
      <tbody>
        <tr v-for="[name, every, says, own] in modules" :key="name">
          <th scope="row"><code>{{ name }}</code></th>
          <td class="whitespace-nowrap">{{ every }}</td>
          <td>{{ says }}<template v-if="own"><br /><code>{{ own }}</code></template></td>
        </tr>
      </tbody>
    </table>
  </Topic>

  <Topic id="sensors">
    <p>
      A mainboard often calls a fan just “fan7”, or shows 1 volt where there are 12. You can give a sensor a name, and a number
      to multiply its reading by:
    </p>
    <CodeBlock :code="label" :shell="false" label="~/.config/sysman/config.toml" />
    <p>
      The number depends on the mainboard, so take it from its documentation or measure it. A setting that fits no sensor is
      named in the messages of the collector: <code>journalctl --user -u sysmand</code>.
    </p>
  </Topic>
</template>
