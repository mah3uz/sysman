<script setup>
import { computed, ref } from 'vue'
import Icon from './Icon.vue'
import Lightbox from './Lightbox.vue'
import Shot from './Shot.vue'

const screens = [
  {
    id: 'ask',
    label: 'Ask',
    title: 'Ask what is wrong',
    text: 'Say it in your own words. sysman looks for the cause in services, programs, hardware, logs and what changed, and says why it thinks so, how sure it is and what to try. Findings beside it looks after memory, processor and graphics over time, and Cases keeps problems with what was tried and what helped.',
    alt: 'The Ask screen: the question “no sound since the update”, a card that the same thing was seen in October and what helped then, and the answer that the PipeWire service failed, with the log line behind it and a Restart button.',
  },
  {
    id: 'dashboard',
    label: 'Dashboard',
    title: 'The whole computer at a glance',
    text: 'The first line says what needs attention now, and each item opens the place that explains it. Below are memory, processor, temperatures, network and disk with their history. Every card explains what its number means, and crashes, failed services and updates are marked on the charts.',
    alt: 'The Dashboard: a line that says /mnt/backup is almost full and backup.service has failed, cards for memory pressure, available, app, cached, compressed and swap memory, a memory pressure chart, and the use of each processor core.',
  },
  {
    id: 'services',
    label: 'Services',
    title: 'What runs in the background, and what failed',
    text: 'Failed services come first, each with its reason and its last log lines, and start, stop and restart are there too. Scheduled lists every timer and cron job with when it ran and how that went. Startup lists all that starts by itself, and Boot Time says what the last start spent its time on.',
    alt: 'The Services screen with the failed backup service selected: its last log lines say that the backup drive had no space left, above the buttons Ask about this, Start and Clear failure.',
  },
  {
    id: 'logs',
    label: 'Logs',
    title: 'What happened, and what the computer was doing',
    text: 'The system’s log and the log files of programs on one timeline, with a search that knows apps, services, users and times. Worth a look picks out crashes, failed services, disk and graphics errors and starts that did not end well. Bookmark entries, or put several into a report for a bug tracker.',
    alt: 'The Logs screen: log sources on the left, a chart of messages by level, three Worth a look cards with a crash of Firefox and a service that keeps restarting, and the list of log entries.',
  },
  {
    id: 'security',
    label: 'Security',
    title: 'Who got in, and what is open',
    text: 'Sign-ins, administrator rights, changes to accounts, what the firewall and AppArmor or SELinux blocked, and what a user or program did, on one time axis. Checks goes through ports, firewall, SSH, updates and encryption: fine, look at this, or can’t tell.',
    alt: 'Security, Checks, for a made-up server: ten checks to look at, such as a firewall that is switched off and SSH sign-in as root with a password, one it can’t tell, and two that are fine.',
  },
  {
    id: 'diskmap',
    label: 'Disk Map',
    title: 'What fills the disk',
    text: 'Folders as bubbles beside a list, coloured by what is in them. Click one to go in. Other views list the largest and the oldest files and the kinds of files. Disk also shows speed, health and free space of each drive, finds files by name, size, age or the text in them, and says which program keeps a drive busy.',
    alt: 'Disk Map of a home folder: a list of folders by size on the left, and bubbles for Pictures, Videos, Virtual Machines, Music and others, coloured by the kind of files they hold.',
  },
  {
    id: 'freespace',
    label: 'Free Up Space',
    title: 'What can go, and what you would lose',
    text: 'Caches that come back by themselves, old logs, build folders, container data and the Trash, sorted by what losing them means. Nothing is ticked for you, and what only you should clear says how. What is deleted for good is asked about separately.',
    alt: 'Free Up Space: up to 94.9 GB could go, in the groups “Comes back by itself”, “You only lose the past” and “Look first”, each entry with what happens when it is cleared, who clears it and its size.',
  },
  {
    id: 'processes',
    label: 'Processes',
    title: 'Every program, and why it’s running',
    text: 'Select one and read what it is, which package it came from, what started it and whether it comes back if you end it. The table has over twenty columns, a tree and a search that finds which program holds a port. Pause a program or give it less of the processor instead of ending it, or run a command and measure what it used.',
    alt: 'The Processes screen with cupsd selected. The side panel says that it belongs to the CUPS package, that it was started when something connected to cups.socket, and that it stays stopped until something connects again.',
  },
  {
    id: 'connections',
    label: 'Connections',
    title: 'Which program talks to whom',
    text: 'Each program with the addresses it is connected to, how much goes each way, and what waits for others to connect. Look back over the last 7 days, or see which addresses a program contacted for the first time. The Network page says where a slow connection is slow.',
    alt: 'Connections: Firefox with ten addresses, then Syncthing, Rhythmbox, SSH and Thunderbird, each with its speed down and up, total, direction and how long it has been open.',
  },
  {
    id: 'explorer',
    label: 'Explorer',
    title: 'Any reading, any time',
    text: 'Put recorded readings and programs side by side, also programs that have ended, with one shared cursor and the events marked. Step back in time, zoom, follow live, export what you see as CSV, or set an alert on any of them.',
    alt: 'Explorer: a list of metrics on the left, charts for the processor, one program, memory and network over the last hour with a crash marked on each, and the values at the cursor on the right.',
  },
  {
    id: 'cases',
    label: 'Cases',
    title: 'What was wrong last time, and what helped',
    text: 'Keep a problem with what sysman saw at the time, what you tried and what helped. When the same signs come back, the old case is shown first. Watch for a week tells you whether the trouble returns, and a case can be copied as a report for a bug tracker.',
    alt: 'Cases: a list of three problems, two of them closed, and the open one, “The nightly backup fails”, with the log lines sysman saw, two things that were tried and a note.',
  },
  {
    id: 'gpu',
    label: 'GPU',
    title: 'Every GPU, whoever made it',
    text: 'Use, memory, power against its limit, temperature, clocks and video engines of each one, with the PCIe link, why it slows down, and what each program uses.',
    alt: 'The GPU screen with an NVIDIA and an AMD GPU to choose from: cards for use, power, memory, temperature, clock and video, and a chart of the last 30 minutes with a render that used all of it.',
  },
  {
    id: 'energy',
    label: 'Energy',
    title: 'Where the watts go',
    text: 'Power measured at the processor and each GPU, drawn as a flow from the wall to the parts and the programs that use them. On a laptop: charge, draw, time left and the health of the battery. Wireless mice and headsets show their charge too.',
    alt: 'The Energy screen: power of the processor and two GPUs, a flow from the wall socket through them to the programs that use the processor most, and the charge of a wireless mouse.',
  },
  {
    id: 'hardware',
    label: 'Hardware',
    title: 'All that is in the computer',
    text: 'Processor, graphics, memory, drives, displays, sensors, network, USB, PCI, audio and input devices, with a search, and as a report in Markdown or JSON.',
    alt: 'The Hardware screen: kinds of hardware on the left, and cards for the computer, processor, memory and storage of a made-up computer.',
  },
]

const active = ref('ask')
const current = computed(() => screens.find((s) => s.id === active.value))
const lightbox = ref(null)

function onKey(e, i) {
  const step = { ArrowRight: 1, ArrowLeft: -1 }[e.key]
  if (!step) return
  e.preventDefault()
  const next = screens[(i + step + screens.length) % screens.length]
  active.value = next.id
  document.getElementById(`tab-${next.id}`)?.focus()
}
</script>

<template>
  <section id="tour" class="relative border-y border-line bg-canvas-2/60 py-24 sm:py-32">
    <div class="wrap">
      <div class="mx-auto max-w-2xl text-center">
        <p v-reveal class="eyebrow">Screen tour</p>
        <h2 v-reveal="60" class="mt-3 text-3xl font-semibold tracking-tight text-balance sm:text-5xl">One native app for all of it.</h2>
        <p v-reveal="120" class="mt-5 text-lg leading-relaxed text-muted">
          Eleven tabs, drawn on the GPU, in dark and light, and usable without a mouse. Every picture is the real
          app. The computer in them is made up, so nobody’s files, names or logs are on this page.
        </p>
      </div>

      <div v-reveal="160" class="mt-12">
        <div class="-mx-4 overflow-x-auto px-4 pb-2 [mask-image:linear-gradient(90deg,transparent,#000_1rem,#000_calc(100%-1.5rem),transparent)] [scrollbar-width:none] sm:mx-0 sm:px-0 xl:[mask-image:none]">
          <div
            role="tablist"
            aria-label="App screens"
            class="mx-auto flex w-max items-center gap-0.5 rounded-full border border-line-strong bg-surface p-1 shadow-sm"
          >
            <button
              v-for="(s, i) in screens"
              :id="`tab-${s.id}`"
              :key="s.id"
              role="tab"
              type="button"
              :aria-selected="active === s.id"
              :aria-controls="`panel-${s.id}`"
              :tabindex="active === s.id ? 0 : -1"
              class="rounded-full px-3.5 py-1.5 xl:px-2.5 text-sm font-medium whitespace-nowrap transition"
              :class="active === s.id ? 'bg-accent-solid text-white shadow' : 'text-muted hover:bg-line hover:text-ink'"
              @click="active = s.id"
              @keydown="onKey($event, i)"
            >
              {{ s.label }}
            </button>
          </div>
        </div>

        <div
          :id="`panel-${current.id}`"
          role="tabpanel"
          :aria-labelledby="`tab-${current.id}`"
          class="mt-10 grid gap-8 lg:grid-cols-[1fr_20rem] lg:items-start xl:grid-cols-[1fr_22rem]"
        >
          <button
            type="button"
            class="group relative block w-full cursor-zoom-in text-left focus-visible:rounded-[0.875rem]"
            aria-label="View larger"
            aria-describedby="tour-shot-alt"
            aria-haspopup="dialog"
            @click="lightbox.open($event.currentTarget)"
          >
            <span id="tour-shot-alt" class="sr-only">{{ current.alt }}</span>
            <Transition name="swap" mode="out-in">
              <Shot
                :id="current.id"
                :key="current.id"
                sizes="(min-width: 1024px) 860px, 100vw"
                loading="lazy"
                :alt="current.alt"
                class="shot h-auto w-full"
              />
            </Transition>
            <span
              class="absolute top-3 right-3 grid size-9 place-items-center rounded-full border border-line-strong bg-surface/85 text-ink opacity-0 shadow-sm backdrop-blur transition group-hover:opacity-100 group-focus-visible:opacity-100 [@media(hover:none)]:opacity-100"
              aria-hidden="true"
            >
              <Icon name="expand" :size="17" />
            </span>
          </button>
          <Transition name="fade" mode="out-in">
            <div :key="current.id" class="lg:pt-4">
              <h3 class="text-2xl font-semibold tracking-tight">{{ current.title }}</h3>
              <p class="mt-3 leading-relaxed text-muted">{{ current.text }}</p>
            </div>
          </Transition>
        </div>

        <Lightbox ref="lightbox" v-model="active" :screens="screens" />

      </div>
    </div>
  </section>
</template>

<style scoped>
.swap-enter-active,
.swap-leave-active {
  transition:
    opacity 0.25s ease,
    transform 0.25s ease;
}
.swap-enter-from {
  opacity: 0;
  transform: translateY(6px) scale(0.995);
}
.swap-leave-to {
  opacity: 0;
}
.fade-enter-active,
.fade-leave-active {
  transition: opacity 0.2s ease;
}
.fade-enter-from,
.fade-leave-to {
  opacity: 0;
}
</style>
