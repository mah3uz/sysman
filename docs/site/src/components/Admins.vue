<script setup>
import CodeBlock from './CodeBlock.vue'
import Icon from './Icon.vue'

const tiers = [
  { label: 'Every reading', detail: 'full resolution', span: '48 hours', width: '22%', color: 'bg-ok' },
  { label: '1-minute min / avg / max', detail: 'rollups', span: '90 days', width: '58%', color: 'bg-cool' },
  { label: '15-minute min / avg / max', detail: 'rollups', span: '2 years', width: '100%', color: 'bg-accent' },
]

const jsonl = [
  { time: '21:14:02', temp: 74, tone: 'text-ink' },
  { time: '21:14:04', temp: 81, tone: 'text-warn' },
  { time: '21:14:06', temp: 88, tone: 'text-warn' },
  { time: '21:14:08', temp: 94, tone: 'text-hot' },
]

const lanes = [
  { name: 'cpu', width: '34%' },
  { name: 'memory', width: '18%' },
  { name: 'gpu', width: '76%', hung: true },
  { name: 'disks', width: '26%' },
  { name: 'sensors', width: '44%' },
]

const crashLog = `sysmand --log > log.jsonl  # the oldest first
tail -1 log.jsonl | jq .  # the latest sample
jq -c 'select(.type=="sample") | [.time, .cpu.temp_c, .gpu.devices[]?.temp_c]' log.jsonl
jq -c 'select(.errors) | [.time, .errors]' log.jsonl  # what could not be read`

const terminal = `sysmanctl now  # what needs attention
sysmanctl changes --since yesterday  # what changed
sysmanctl logs unit:sshd since:1h  # search the system log
sysmanctl case list  # problems kept, and what helped`

const answer = `2 things need attention.
- critical: backup.service has failed
  ended with exit-code (status 1) at Dec 30 02:00
  log: "rsync: write failed: No space left on device (28)"
  see: systemctl status backup.service
- warning: /srv: full in about 3 days at this rate
  see: df -h /srv
Checked: system services, your own services, alerts, disks filling up.`

const more = [
  { text: '--json gives the same as one object, for scripts', dot: 'bg-accent' },
  { text: 'A manual page, and completion for sysman, sysmanctl and sysmand in bash, zsh and fish', dot: 'bg-ok' },
  { text: 'sysmanctl agent setup teaches the AI agents you use about this computer, after showing you each file', dot: 'bg-violet' },
]
</script>

<template>
  <section id="admins" class="relative py-24 sm:py-32">
    <div class="wrap">
      <div class="max-w-2xl">
        <p v-reveal class="eyebrow">For administrators</p>
        <h2 v-reveal="60" class="mt-3 text-3xl font-semibold tracking-tight text-balance sm:text-5xl">It keeps watching when you are not.</h2>
        <p v-reveal="120" class="mt-5 text-lg leading-relaxed text-muted">
          The collector runs as a small user service whether the app is open or not. Close the window, reboot,
          lose power: what happened is still there, in the app and in a terminal.
        </p>
      </div>

      <div class="mt-14 grid gap-4 md:grid-cols-6">
        <article v-reveal class="card relative overflow-hidden p-6 sm:p-7 md:col-span-6">
          <div class="grid gap-x-10 gap-y-6 lg:grid-cols-[minmax(0,1fr)_minmax(0,1.15fr)] [&>*]:min-w-0">
            <div>
              <div class="flex h-10 w-10 items-center justify-center rounded-xl bg-ok/12 text-ok"><Icon name="terminal" /></div>
              <h3 class="mt-5 text-lg font-semibold">The same answers in a terminal</h3>
              <p class="mt-2 leading-relaxed text-muted">
                <span class="inline-code">sysmanctl</span> says what needs attention, what changed, why a service
                failed or a program runs, how the last start went and what went on at one moment, also on a
                server without a display.
              </p>
              <ul class="mt-6 space-y-2.5 text-sm text-muted">
                <li v-for="m in more" :key="m.text" class="flex gap-2.5"><span class="mt-2 h-1.5 w-1.5 shrink-0 rounded-full" :class="m.dot" />{{ m.text }}</li>
              </ul>
            </div>
            <div class="space-y-3">
              <CodeBlock :code="terminal" />
              <CodeBlock :code="answer" :shell="false" label="sysmanctl now" />
            </div>
          </div>
        </article>

        <article v-reveal="80" class="card relative overflow-hidden p-6 sm:p-7 md:col-span-3 lg:col-span-4">
          <div class="flex h-10 w-10 items-center justify-center rounded-xl bg-accent/12 text-accent"><Icon name="database" /></div>
          <h3 class="mt-5 text-lg font-semibold">Years of history in little room</h3>
          <p class="mt-2 max-w-xl leading-relaxed text-muted">
            Everything it reads goes into history, and every process every 10 seconds. Look at any screen over the last minutes,
            days or an exact time, see which programs ran at a past moment, or put any recorded metrics side by
            side in Explorer. Readings are packed without losing any: 1.6 GB became 67 MB on one computer.
          </p>
          <ul class="mt-6 space-y-3">
            <li v-for="t in tiers" :key="t.label" class="grid gap-1.5 lg:grid-cols-[13rem_1fr] lg:items-center lg:gap-4">
              <span class="text-sm"><span class="font-medium">{{ t.label }}</span> <span class="text-subtle">{{ t.detail }}</span></span>
              <span class="relative h-7 overflow-hidden rounded-md bg-canvas-2">
                <span class="tier absolute inset-y-0 left-0 rounded-md opacity-80" :class="t.color" :style="{ width: t.width }" />
                <span class="absolute inset-y-0 right-2.5 flex items-center font-mono text-xs font-medium text-ink">{{ t.span }}</span>
              </span>
            </li>
          </ul>
          <p class="mt-4 text-xs text-subtle">The defaults; each can be changed. All of it together takes at most 2% of the disk, between 50 and 500 MB, unless you allow more. The oldest detail goes first.</p>
        </article>

        <article v-reveal="80" class="card relative overflow-hidden p-6 sm:p-7 md:col-span-6 lg:col-span-2">
          <div class="flex h-10 w-10 items-center justify-center rounded-xl bg-violet/12 text-violet"><Icon name="gauge" /></div>
          <h3 class="mt-5 text-lg font-semibold">Light enough to forget</h3>
          <p class="mt-2 leading-relaxed text-muted">
            It reads most things every 2 seconds and processes every 10, and on battery every 5 seconds while
            nobody looks. Each part has its own thread with a deadline, so a hung GPU driver or a slow
            sensor never holds up the rest.
          </p>
          <div class="art mt-6" style="--tint: var(--purple)" aria-hidden="true">
            <p class="art-label">One tick, one thread each</p>
            <div class="mt-2.5 grid grid-cols-[auto_1fr] gap-x-3">
              <div class="space-y-1.5 font-mono">
                <p v-for="l in lanes" :key="l.name" class="h-3 leading-3">{{ l.name }}</p>
              </div>
              <div class="relative space-y-1.5">
                <div v-for="l in lanes" :key="l.name" class="relative h-3">
                  <span class="absolute inset-y-0.5 left-0 rounded-full" :class="l.hung ? 'hung' : 'bg-violet/55'" :style="{ width: l.width }" />
                  <Icon v-if="l.hung" name="x" :size="12" class="absolute top-0 left-[76%] ml-1.5 text-hot" />
                </div>
                <span class="absolute -top-1.5 -bottom-1.5 left-[76%] border-l border-dashed border-hot/70" />
              </div>
            </div>
            <p class="mt-3 flex flex-wrap justify-between gap-x-3"><span><span class="text-hot">gpu</span> timed out: an error</span><span class="text-ok">the tick goes on</span></p>
          </div>
          <div class="mt-6 flex items-baseline gap-2">
            <span class="text-5xl font-semibold tracking-tight tabular-nums">~2%</span>
            <span class="text-sm text-subtle">of one core, measured</span>
          </div>
        </article>

        <article v-reveal class="card relative overflow-hidden p-6 sm:p-7 md:col-span-6">
          <div class="grid gap-7">
            <div class="grid gap-x-10 gap-y-5 lg:grid-cols-[minmax(0,1.1fr)_minmax(0,1fr)]">
              <div>
                <div class="flex h-10 w-10 items-center justify-center rounded-xl bg-warn/12 text-warn"><Icon name="shield" /></div>
                <h3 class="mt-5 text-lg font-semibold">A crash log that survives the crash</h3>
                <p class="mt-2 leading-relaxed text-muted">
                  Each reading also goes to a log of fixed size. While something looks risky, such as heat, heavy load,
                  low memory or a drive error, each one is forced to disk before the next is taken. In calm times
                  that happens every 30 seconds, so a power cut can take that much with it, unless you turn on
                  “Force every sample”.
                </p>
              </div>
              <div>
                <div class="art font-mono" style="--tint: var(--orange)" aria-hidden="true">
                  <p class="art-label font-sans">sysmand --log</p>
                  <ol class="mt-2 space-y-1">
                    <li v-for="l in jsonl" :key="l.time" class="flex items-center gap-2.5 whitespace-nowrap">
                      <span class="min-w-0 flex-1 truncate">{"time":"<span class="text-ink">{{ l.time }}</span>",…,"temp_c":<span :class="l.tone">{{ l.temp }}</span>,…}</span>
                      <Icon name="check" :size="12" class="shrink-0 text-ok" />
                    </li>
                  </ol>
                  <div class="gap mt-2 flex h-10 items-center justify-center rounded-md border border-dashed border-line-strong font-sans text-subtle">nothing after 21:14:08</div>
                </div>
              <ul class="mt-6 space-y-2.5 text-sm text-muted">
                <li class="flex gap-2.5"><span class="mt-2 h-1.5 w-1.5 shrink-0 rounded-full bg-hot" />Temperatures climbing, fans falling: cooling.</li>
                <li class="flex gap-2.5"><span class="mt-2 h-1.5 w-1.5 shrink-0 rounded-full bg-warn" />Flat and normal to the last line: power supply or cabling.</li>
                <li class="flex gap-2.5"><span class="mt-2 h-1.5 w-1.5 shrink-0 rounded-full bg-violet" />A burst of GPU errors first: the GPU or its driver hung.</li>
              </ul>
              </div>
            </div>
            <CodeBlock class="min-w-0" :code="crashLog" label="Reading the log after a crash" />
          </div>
        </article>
      </div>
    </div>
  </section>
</template>

<style scoped>
.gap {
  background: repeating-linear-gradient(135deg, var(--line) 0 6px, transparent 6px 12px);
}
.hung {
  background: repeating-linear-gradient(135deg, color-mix(in oklab, var(--red) 60%, transparent) 0 4px, transparent 4px 8px);
  box-shadow: inset 0 0 0 1px color-mix(in oklab, var(--red) 55%, transparent);
}
</style>
