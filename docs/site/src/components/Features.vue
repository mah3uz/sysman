<script setup>
import Icon from './Icon.vue'
import Shot from './Shot.vue'

const ask = [
  { text: 'It says why it thinks so and how sure it is, and shows the few log lines that matter.', dot: 'bg-accent' },
  { text: 'It says what to try. It restarts only your own services, and asks first.', dot: 'bg-ok' },
  { text: 'Keep an answer as a case. When the same trouble comes back, it shows what helped last time.', dot: 'bg-violet' },
  { text: 'If it finds nothing, it says what it looked at and what it could not read.', dot: 'bg-warn' },
  { text: 'Earlier conversations are in a sidebar to search, rename, pin or delete. You can turn keeping them off.', dot: 'bg-cool' },
]

const assistant = [
  { text: 'Before anything is sent you see who gets it, all that is in it, and can change it.', dot: 'bg-accent' },
  { text: 'It looks around by itself. Before it changes something or opens a file with keys or passwords, it asks you. Codex, Gemini and Antigravity can open such files without asking.', dot: 'bg-ok' },
  { text: 'Settings, Assistants shows one command to copy. sysman installs nothing and holds no account.', dot: 'bg-cool' },
  { text: 'Passwords that sysman recognises are taken out of what it sends.', dot: 'bg-violet' },
]

const needs = [
  { text: '/mnt/backup is almost full', dot: 'bg-hot', act: 'Free up space' },
  { text: 'backup.service has failed', dot: 'bg-warn', act: 'Show why' },
  { text: 'firefox crashed twice today', dot: 'bg-warn', act: 'Show the log' },
  { text: 'A restart is due after the update', dot: 'bg-accent', act: 'Show' },
  { text: 'The clock is 4 minutes off', dot: 'bg-accent', act: 'Show' },
]

const lastWords = [
  { time: '02:00:00', text: 'Starting Nightly backup of /home' },
  { time: '02:03:31', text: 'rsync: write failed: No space left on device (28)', mark: 'bg-hot' },
  { time: '02:03:32', text: "backup.service: Failed with result 'exit-code'.", mark: 'bg-warn' },
]

const whyMore = [
  { text: 'For a failed service: its own last words, what they mean, what changed since it last worked, and what to try', dot: 'bg-hot' },
  { text: 'For a running program: what started it, which package it came from, and whether it comes back if you end it', dot: 'bg-accent' },
  { text: 'For the start of the computer: what took the time, and everything that starts by itself', dot: 'bg-ok' },
]

const bubbles = [
  { x: 38, y: 50, r: 25, name: 'Pictures', size: '82 GB', color: 'var(--orange)' },
  { x: 91, y: 34, r: 21, name: 'Games', size: '61 GB', color: 'var(--teal)' },
  { x: 137, y: 56, r: 22, name: 'Videos', size: '65 GB', color: 'var(--purple)' },
  { x: 83, y: 76, r: 15, name: 'Music', size: '28 GB', color: 'var(--red)' },
  { x: 172, y: 28, r: 15, name: 'Cache', size: '29 GB', color: 'var(--green)' },
  { x: 112, y: 81, r: 6, color: 'var(--blue)' },
  { x: 62, y: 20, r: 6, color: 'var(--blue)' },
  { x: 171, y: 76, r: 8, color: 'var(--orange)' },
].map((b) => {
  const wide = b.name ? b.r * 0.4 + 3 : b.r * 0.95
  const high = (wide * 26) / 32
  const top = b.y - (b.name ? high + 14 : high) / 2
  return { ...b, folder: { x: b.x - wide / 2, y: top, width: wide, height: high }, text: top + high + 6 }
})

const talks = [
  { app: 'firefox', to: '192.0.2.12:443', rate: '800 KB/s' },
  { app: 'rhythmbox', to: '198.51.100.21:8000', rate: '37 KB/s' },
  { app: 'syncthing', to: '192.168.1.40:22000', rate: '30 KB/s' },
]

const checks = [
  { name: 'Firewall', found: 'is switched off', dot: 'bg-warn' },
  { name: 'SSH as root', found: 'a password is enough', dot: 'bg-warn' },
  { name: 'Secure Boot', found: 'is on', dot: 'bg-ok' },
]

const sources = ['Kernel', 'Hardware', 'Services', 'Apps', 'Scheduled', 'Sign-ins', 'Boot & power', 'Crashes', 'Packages']

const findings = [
  { text: 'Crashes, folded per program, and OOM kills', dot: 'bg-hot' },
  { text: 'Failed units and restart loops', dot: 'bg-warn' },
  { text: 'Boots that ended without a shutdown, with the last readings', dot: 'bg-violet' },
  { text: 'GPU faults, disk and NVMe errors, throttling', dot: 'bg-cool' },
  { text: 'Failed sign-ins', dot: 'bg-accent' },
]

const logRows = [
  { time: '03:42:05', unit: 'kernel', text: 'firefox[48213]: segfault at 0 ip 00007f2c8e3a' },
  { time: '03:42:08', unit: 'systemd-coredump', text: 'Process 48213 (firefox) dumped core.', mark: 'bg-hot', selected: true },
  { time: '03:44:54', unit: 'NetworkManager', text: 'dhcp4 (enp5s0): state changed new lease' },
  { time: '03:53:27', unit: 'gnome-shell', text: 'Window manager warning: binding replaced', mark: 'bg-warn' },
]

const path = (values) => values.map((v, i) => `${i ? 'L' : 'M'}${(i * 100) / (values.length - 1)},${40 - v * 36}`).join(' ')
const recorded = [
  { label: 'CPU', value: '2%', dot: 'bg-accent', stroke: 'var(--blue)', d: path([0.18, 0.22, 0.15, 0.3, 0.2, 0.26, 0.62, 0.34, 0.22, 0.28, 0.2, 0.24]) },
  { label: 'CPU temperature', value: '40°C', dot: 'bg-warn', stroke: 'var(--orange)', d: path([0.4, 0.42, 0.38, 0.45, 0.41, 0.44, 0.58, 0.52, 0.46, 0.43, 0.42, 0.44]) },
]
</script>

<template>
  <section id="features" class="relative py-24 sm:py-32">
    <div class="wrap">
      <div class="max-w-2xl">
        <p v-reveal class="eyebrow">What it does for you</p>
        <h2 v-reveal="60" class="mt-3 text-3xl font-semibold tracking-tight text-balance sm:text-5xl">
          From “something is wrong” to what to do about it.
        </h2>
        <p v-reveal="120" class="mt-5 text-lg leading-relaxed text-muted">
          sysman looks where the answer usually is: services, programs, logs, hardware, and what changed
          since it last worked. It says what it found in plain words, and says so when it doesn’t know.
        </p>
      </div>

      <div class="mt-14 grid gap-4 md:grid-cols-6">
        <article v-reveal class="card relative overflow-hidden p-6 sm:p-7 md:col-span-6">
          <div class="grid items-center gap-x-10 gap-y-8 lg:grid-cols-[minmax(0,1.1fr)_minmax(0,1fr)]">
            <div>
              <div class="flex h-10 w-10 items-center justify-center rounded-xl bg-accent/12 text-accent"><Icon name="ask" /></div>
              <h3 class="mt-5 text-2xl font-semibold tracking-tight">Ask what is wrong</h3>
              <p class="mt-2 leading-relaxed text-muted">
                Write it in your own words, such as “no sound” or “it is slow”, or press “Ask about this” on a
                service, a program, a disk or a line of the log. sysman works the answer out on your computer,
                without the internet and without an AI. It can also say what changed since yesterday, and why the
                computer went off by itself.
              </p>
              <ul class="mt-6 space-y-2.5 text-sm text-muted">
                <li v-for="a in ask" :key="a.text" class="flex gap-2.5"><span class="mt-2 h-1.5 w-1.5 shrink-0 rounded-full" :class="a.dot" />{{ a.text }}</li>
              </ul>
              <p class="mt-6 text-sm leading-relaxed text-subtle">
                Ask also has a small window of its own. Open it from the menu of your desktop, or put
                <span class="inline-code">sysman ask</span> on a keyboard shortcut.
              </p>
            </div>
            <Shot
              id="popup"
              loading="lazy"
              alt="Ask Sysman in its small window, with the question “no sound since the update”, the case from October that looked like this, and the answer: the PipeWire service failed."
              class="shot mx-auto h-auto w-full max-w-[30rem]"
            />
          </div>
        </article>

        <article v-reveal class="card relative overflow-hidden p-6 sm:p-7 md:col-span-6">
          <div class="grid items-center gap-x-10 gap-y-8 lg:grid-cols-[minmax(0,1.35fr)_minmax(0,1fr)]">
            <figure class="order-last lg:order-first">
              <Shot
                id="assistant"
                sizes="(min-width: 1024px) 620px, 100vw"
                loading="lazy"
                alt="“What you share with Marlo”: who gets it, what is sent, and the first message in a field where it can be edited. Below: “Nothing has been sent yet.”"
                class="shot h-auto w-full"
              />
              <figcaption class="mt-3 text-center text-xs text-subtle">Before the first message is sent. Marlo is made up for this picture.</figcaption>
            </figure>
            <div>
              <div class="flex h-10 w-10 items-center justify-center rounded-xl bg-violet/12 text-violet"><Icon name="lock" /></div>
              <h3 class="mt-5 text-2xl font-semibold tracking-tight">Go on with your own assistant, if you like</h3>
              <p class="mt-2 leading-relaxed text-muted">
                When sysman’s answer is not enough, continue with Claude, Codex, Gemini or Antigravity, OpenCode,
                goose or a model on this computer. It starts with what sysman found. Nothing starts and nothing is sent
                before you press Send.
              </p>
              <ul class="mt-6 space-y-2.5 text-sm text-muted">
                <li v-for="a in assistant" :key="a.text" class="flex gap-2.5"><span class="mt-2 h-1.5 w-1.5 shrink-0 rounded-full" :class="a.dot" />{{ a.text }}</li>
              </ul>
              <p class="mt-6 text-sm leading-relaxed text-subtle">
                What the assistant itself reads can go to its maker, unless the model is on this computer.
              </p>
            </div>
          </div>
        </article>

        <article v-reveal class="card relative flex flex-col overflow-hidden p-6 sm:p-7 md:col-span-3">
          <div class="flex h-10 w-10 items-center justify-center rounded-xl bg-hot/12 text-hot"><Icon name="bell" /></div>
          <h3 class="mt-5 text-lg font-semibold">What needs attention, and nothing else</h3>
          <p class="mt-2 mb-6 leading-relaxed text-muted">
            One line on the Dashboard names failed services, crashes, a disk that will be full within two weeks or
            a restart that is due. A notification comes when a disk is almost full, memory runs out, or a drive is
            failing or too hot, also while sysman is closed. Each can be silenced, and you can set limits of your own.
          </p>
          <div class="art mt-auto" style="--tint: var(--red)" aria-hidden="true">
            <p class="art-label">Now</p>
            <ul class="mt-2 space-y-1.5 text-[0.8rem]">
              <li v-for="n in needs" :key="n.text" class="flex items-center gap-2.5">
                <span class="h-1.5 w-1.5 shrink-0 rounded-full" :class="n.dot" />
                <span class="min-w-0 flex-1 truncate text-ink">{{ n.text }}</span>
                <span class="shrink-0 rounded-md border border-line bg-surface/60 px-2 py-0.5 text-ink">{{ n.act }}</span>
              </li>
            </ul>
          </div>
        </article>

        <article v-reveal="80" class="card relative flex flex-col overflow-hidden p-6 sm:p-7 md:col-span-3">
          <div class="flex h-10 w-10 items-center justify-center rounded-xl bg-warn/12 text-warn"><Icon name="drive" /></div>
          <h3 class="mt-5 text-lg font-semibold">Room on the disk again</h3>
          <p class="mt-2 mb-6 leading-relaxed text-muted">
            Disk Map shows each folder as a bubble as large as what it holds; click one to go in. Free Up Space
            lists what can be cleared and what losing it means. It clears only what you tick and confirm, and uses
            the Trash where it can.
          </p>
          <div class="art mt-auto" style="--tint: var(--orange)" aria-hidden="true">
            <svg viewBox="0 0 200 100" class="block h-auto w-full">
              <linearGradient id="folder-light" x2="0" y2="1">
                <stop stop-color="#fff" stop-opacity="0" />
                <stop offset="1" stop-color="#fff" stop-opacity="0.22" />
              </linearGradient>
              <symbol id="folder" viewBox="0 0 32 26">
                <path d="M0 3.4A3.4 3.4 0 0 1 3.4 0H10.6C12.2 0 13 .4 14 1.3L14.7 1.9C15.5 2.6 16.2 2.8 17.4 2.8H28.6A3.4 3.4 0 0 1 32 6.2V14H0Z" style="fill: color-mix(in srgb, currentColor 74%, #000)" />
                <rect y="6.2" width="32" height="19.8" rx="3.2" fill="currentColor" />
                <rect y="6.2" width="32" height="19.8" rx="3.2" fill="url(#folder-light)" />
                <path d="M0 9.4A3.2 3.2 0 0 1 3.2 6.2H28.8A3.2 3.2 0 0 1 32 9.4V10.1A3.2 3.2 0 0 0 28.8 6.9H3.2A3.2 3.2 0 0 0 0 10.1Z" fill="#fff" fill-opacity="0.45" />
              </symbol>
              <g v-for="b in bubbles" :key="`${b.x}-${b.y}`">
                <circle :cx="b.x" :cy="b.y" :r="b.r" :fill="b.color" fill-opacity="0.18" :stroke="b.color" stroke-opacity="0.75" stroke-width="0.7" />
                <use href="#folder" v-bind="b.folder" :style="{ color: b.color }" />
                <template v-if="b.name">
                  <text :x="b.x" :y="b.text" text-anchor="middle" class="fill-ink text-[5.6px] font-medium">{{ b.name }}</text>
                  <text :x="b.x" :y="b.text + 6.6" text-anchor="middle" class="fill-muted text-[5px]">{{ b.size }}</text>
                </template>
              </g>
            </svg>
          </div>
        </article>

        <article v-reveal class="card relative overflow-hidden p-6 sm:p-7 md:col-span-6">
          <div class="grid gap-x-10 gap-y-6 lg:grid-cols-[minmax(0,1.1fr)_minmax(0,1fr)]">
            <div>
              <div class="flex h-10 w-10 items-center justify-center rounded-xl bg-accent/12 text-accent"><Icon name="layers" /></div>
              <h3 class="mt-5 text-lg font-semibold">Why did this fail? Why is this running?</h3>
              <p class="mt-2 leading-relaxed text-muted">
                Services lists what runs in the background, failed ones first, each with its reason. Every service
                and program says in a sentence what it is, whether you need it and why it is there. When sysman
                can’t tell, it says why rather than guessing.
              </p>
              <ul class="mt-6 space-y-2.5 text-sm text-muted">
                <li v-for="w in whyMore" :key="w.text" class="flex gap-2.5"><span class="mt-2 h-1.5 w-1.5 shrink-0 rounded-full" :class="w.dot" />{{ w.text }}</li>
              </ul>
            </div>
            <div class="art self-center" style="--tint: var(--red)" aria-hidden="true">
              <p class="flex items-center gap-2 text-[0.8rem] font-medium text-ink"><span class="h-1.5 w-1.5 rounded-full bg-hot" />backup.service failed</p>
              <p class="art-label mt-3 border-t border-line pt-3">Last lines of this run</p>
              <div class="mt-2 space-y-1 font-mono">
                <div v-for="l in lastWords" :key="l.time" class="grid grid-cols-[2px_auto_minmax(0,1fr)] gap-2.5">
                  <span class="mt-0.5 h-3 rounded-full" :class="l.mark" />
                  <span class="text-subtle tabular-nums">{{ l.time }}</span>
                  <span :class="l.mark && 'text-ink'">{{ l.text }}</span>
                </div>
              </div>
              <p class="art-label mt-3 border-t border-line pt-3">What it means</p>
              <p class="mt-1.5">There was no space left on the disk.</p>
              <p class="mt-3 flex flex-wrap gap-1.5">
                <span v-for="a in ['Ask about this', 'Start', 'Logs for this unit']" :key="a" class="rounded-md border border-line bg-surface/60 px-2 py-0.5 text-ink">{{ a }}</span>
              </p>
            </div>
          </div>
        </article>

        <article v-reveal class="card relative overflow-hidden p-6 sm:p-7 md:col-span-6">
          <div class="grid gap-x-10 gap-y-6 lg:grid-cols-[minmax(0,1.1fr)_minmax(0,1fr)]">
            <div>
              <div class="flex h-10 w-10 items-center justify-center rounded-xl bg-cool/12 text-cool"><Icon name="list" /></div>
              <h3 class="mt-5 text-lg font-semibold">Logs you can read</h3>
              <p class="mt-2 leading-relaxed text-muted">
                The system’s log and the log files of your programs on one timeline. Fixed rules pick out what is
                worth a look, and messages that repeat become one row. Open any entry to see what the computer
                was doing at that moment, what else was logged around it, and what it means where that is known.
              </p>
            </div>
            <div>
              <div class="art" style="--tint: var(--teal)" aria-hidden="true">
                <div class="space-y-px font-mono">
                  <div
                    v-for="r in logRows"
                    :key="r.time"
                    class="grid grid-cols-[2px_auto_minmax(0,1fr)] items-center gap-2.5 rounded-md px-2 py-1 sm:grid-cols-[2px_auto_7.5rem_minmax(0,1fr)]"
                    :class="r.selected && 'bg-accent/15'"
                  >
                    <span class="h-3 rounded-full" :class="r.mark" />
                    <span class="text-subtle tabular-nums">{{ r.time }}</span>
                    <span class="hidden truncate sm:block">{{ r.unit }}</span>
                    <span class="truncate" :class="r.selected && 'text-ink'">{{ r.text }}</span>
                  </div>
                </div>
                <p class="art-label mt-3 border-t border-line px-2 pt-3">What sysman recorded</p>
                <div class="mt-2 grid grid-cols-2 gap-4 px-2">
                  <div v-for="c in recorded" :key="c.label">
                    <p class="flex items-center justify-between gap-2">
                      <span class="flex min-w-0 items-center gap-1.5"><span class="h-1.5 w-1.5 shrink-0 rounded-full" :class="c.dot" /><span class="truncate">{{ c.label }}</span></span>
                      <span class="font-mono text-ink">{{ c.value }}</span>
                    </p>
                    <div class="relative mt-1.5 h-9">
                      <svg viewBox="0 0 100 40" preserveAspectRatio="none" class="absolute inset-0 h-full w-full">
                        <path :d="c.d" fill="none" :stroke="c.stroke" stroke-width="1.5" stroke-linejoin="round" vector-effect="non-scaling-stroke" />
                      </svg>
                      <span class="absolute inset-y-0 left-[54.5%] w-px bg-ink/35" />
                    </div>
                  </div>
                </div>
              </div>
            </div>
          </div>
          <p class="mt-7 text-xs font-medium tracking-wide text-subtle uppercase">Worth a look</p>
          <ul class="mt-3 grid gap-x-8 gap-y-2.5 text-sm text-muted sm:flex sm:flex-wrap">
            <li v-for="f in findings" :key="f.text" class="flex gap-2.5"><span class="mt-2 h-1.5 w-1.5 shrink-0 rounded-full" :class="f.dot" />{{ f.text }}</li>
          </ul>
          <ul class="mt-6 flex flex-wrap gap-1.5" aria-label="Log sources">
            <li v-for="s in sources" :key="s" class="rounded-md border border-line bg-canvas-2/70 px-2.5 py-1 text-xs text-muted">{{ s }}</li>
          </ul>
        </article>

        <article v-reveal class="card relative flex flex-col overflow-hidden p-6 sm:p-7 md:col-span-3">
          <div class="flex h-10 w-10 items-center justify-center rounded-xl bg-cool/12 text-cool"><Icon name="globe" /></div>
          <h3 class="mt-5 text-lg font-semibold">Who talks to whom</h3>
          <p class="mt-2 mb-6 leading-relaxed text-muted">
            Which program is connected to which address, how much it sends, and what waits for others to connect,
            now and over the last 7 days. Never what was sent. And when the network is slow, whether it is your
            cable or Wi-Fi, your router or the internet.
          </p>
          <div class="art mt-auto font-mono" style="--tint: var(--teal)" aria-hidden="true">
            <p v-for="t in talks" :key="t.app" class="flex items-center gap-3 py-1">
              <span class="w-20 shrink-0 text-ink">{{ t.app }}</span>
              <span class="min-w-0 flex-1 truncate">{{ t.to }}</span>
              <span class="shrink-0 tabular-nums">{{ t.rate }}</span>
            </p>
          </div>
        </article>

        <article v-reveal="80" class="card relative flex flex-col overflow-hidden p-6 sm:p-7 md:col-span-3">
          <div class="flex h-10 w-10 items-center justify-center rounded-xl bg-ok/12 text-ok"><Icon name="shield" /></div>
          <h3 class="mt-5 text-lg font-semibold">Is this computer reasonably safe?</h3>
          <p class="mt-2 mb-6 leading-relaxed text-muted">
            Who signed in, from where and how. What ran with administrator rights, what was blocked, and changes to
            accounts. Checks looks at open ports, the firewall, SSH, updates and disk encryption, and says why each
            matters and how to change it. It changes nothing itself.
          </p>
          <div class="art mt-auto" style="--tint: var(--green)" aria-hidden="true">
            <p v-for="c in checks" :key="c.name" class="flex items-center gap-2.5 py-1 text-[0.8rem]">
              <span class="h-1.5 w-1.5 shrink-0 rounded-full" :class="c.dot" />
              <span class="text-ink">{{ c.name }}</span>
              <span class="min-w-0 truncate">{{ c.found }}</span>
            </p>
          </div>
        </article>
      </div>

      <p v-reveal class="mt-10 text-center text-muted">
        There is more than fits here. All that is new is in the
        <a href="https://github.com/mah3uz/sysman/blob/main/CHANGELOG.md" class="font-medium text-accent underline-offset-4 hover:underline">changelog</a>.
      </p>
    </div>
  </section>
</template>
