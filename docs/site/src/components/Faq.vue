<script setup>
import CodeBlock from './CodeBlock.vue'

const config = `[general]
interval = 2            # base tick in whole seconds
battery_interval = 5    # on battery, while sysman is closed and all is calm
fsync_every_sample = false  # true: force every reading to disk, to hunt a crash

[retention]
raw_hours = 48          # every reading
rollup_1m_days = 90     # 1-minute min/avg/max
rollup_15m_days = 730   # 15-minute min/avg/max
events_days = 90        # crashes, failed services, updates and alerts
# max_mb = 500          # all of the history; unset: 2% of the disk, 50 to 500 MB

[connections]           # which program connected to which address, and when
enabled = true
days = 7

[activity]              # every program that starts, also very short ones
enabled = true
days = 7

[modules.processes]     # every module also accepts enabled and interval
top_n = 10`

const socket = `echo '{"cmd":"latest"}' | socat - UNIX-CONNECT:$XDG_RUNTIME_DIR/sysman.sock | jq .cpu`

const paths = [
  ['Config', '~/.config/sysman/config.toml'],
  ['History', '~/.local/share/sysman/history.db'],
  ['Crash log', '~/.local/share/sysman/log/samples.ring'],
  ['Cases', '~/.local/share/sysman/cases/'],
  ['Conversations', '~/.local/share/sysman/asks/'],
  ['Socket', '$XDG_RUNTIME_DIR/sysman.sock'],
]
</script>

<template>
  <section id="faq" class="relative border-t border-line py-24 sm:py-32">
    <div class="wrap grid gap-12 lg:grid-cols-[0.8fr_1.6fr] lg:gap-16">
      <div>
        <p v-reveal class="eyebrow">FAQ</p>
        <h2 v-reveal="60" class="mt-3 text-3xl font-semibold tracking-tight sm:text-5xl">Questions, answered.</h2>
        <p v-reveal="120" class="mt-5 leading-relaxed text-muted">
          Something else? Look in the
          <a href="/manual" class="font-medium text-accent underline-offset-4 hover:underline">manual</a>, or open an issue on
          <a href="https://github.com/mah3uz/sysman/issues" class="font-medium text-accent underline-offset-4 hover:underline">GitHub</a>.
        </p>
      </div>

      <div v-reveal="100" class="divide-y divide-line border-y border-line">
        <details name="faq" class="group py-1" open>
          <summary>Does sysman need root?</summary>
          <div class="answer">
            <p>
              No. The collector runs as a systemd user service and the app runs as you. A few readings are
              root-only in Linux: SMART health, CPU package power on most systems, other users’ disk I/O and
              open files, which of their programs holds a port or a connection, the network traffic of each
              program, what starts by itself for other users, and on openSUSE the package history. The app shows them as “not permitted” until you
              turn on the optional helper.
            </p>
            <p class="mt-3">
              The Logs screen reads the whole system journal if you are in the
              <span class="inline-code">systemd-journal</span> group (or <span class="inline-code">adm</span>,
              or <span class="inline-code">wheel</span> on Arch); otherwise it shows only your own entries.
            </p>
          </div>
        </details>

        <details name="faq" class="group py-1">
          <summary>Does it send anything over the network?</summary>
          <div class="answer">
            <p>
              Not by itself. There is no telemetry, no update check and no account, and Ask works out its own
              answers on your computer. Something is sent only when you continue in Ask with an assistant that
              you installed, after you have seen the message and pressed Send. From then on the assistant works as it
              does in a terminal, and what it reads can go to its maker, unless the model is on this computer. While the
              Network page is open, sysman asks your own router once a second how long it takes to answer.
            </p>
          </div>
        </details>

        <details name="faq" class="group py-1">
          <summary>What does it record, and who can read it?</summary>
          <div class="answer">
            <p>
              Readings of the hardware and of every process, short summaries of events such as a crash or an
              update, which program connected to which address and how much went over, and every program that
              starts (from Linux 6.6 on). Not the text of the logs, and never what was sent. Passwords and
              access tokens in command lines are replaced before anything is stored, as far as they can be
              recognised.
            </p>
            <p class="mt-3">
              Your conversations in Ask are kept for 30 days after the last question, and a pinned one until you delete or unpin it, with the lines of the log that an
              answer shows. Passwords are taken out as far as sysman recognises them. Settings, Storage turns this off.
            </p>
            <p class="mt-3">
              It stays in your home folder, readable only by you. Settings, Collector turns each part off, and
              Settings, Storage deletes what is recorded, all of it or a time you choose.
            </p>
          </div>
        </details>

        <details name="faq" class="group py-1">
          <summary>Which assistants work with Ask, and what can they do?</summary>
          <div class="answer">
            <p>
              Claude, Codex, Gemini or Antigravity (1.5 or newer), OpenCode (2.5 or newer), goose (1.40 or newer) or a model on this
              computer (through OpenCode, with Ollama, LM Studio or llama.cpp). None is needed. An assistant works with your own settings, as in a terminal. It can read
              logs, settings and the state of services without asking. Before it changes something, or opens a file that can
              hold keys or passwords, a card shows you what it wants: No, Allow once and, if the assistant offers it, Always
              allow. For a step that needs an administrator, your
              desktop’s own password window opens, and sysman never sees the password.
              Codex, Gemini and Antigravity can open files with keys or passwords without a card; sysman tells you so before
              you send. Some versions of Antigravity have also changed files without asking.
            </p>
          </div>
        </details>

        <details name="faq" class="group py-1">
          <summary>How do I connect my assistant?</summary>
          <div class="answer">
            <p>
              Settings, Assistants lists those on your computer. Choose Connect, copy the command it shows and run it in a
              terminal; sysman notices by itself when it is done. It installs nothing itself. Claude and Codex need Node.js
              22 or newer with npm for this. The manual has
              <a href="/manual#assistant" class="font-medium text-accent underline-offset-4 hover:underline">each step</a>.
            </p>
          </div>
        </details>

        <details name="faq" class="group py-1">
          <summary>Does it keep recording when the app is closed?</summary>
          <div class="answer">
            <p>
              Yes. Recording is the collector’s job, and it runs from login whether the app is open or not.
              Open the app later and everything since is there, at full resolution for the last 48 hours.
            </p>
          </div>
        </details>

        <details name="faq" class="group py-1">
          <summary>How much does it cost to run?</summary>
          <div class="answer">
            <p>
              About 2% of one core with the default settings. Some Super I/O sensor chips are expensive to
              read, so they are polled every 10 seconds instead of every 2. On battery it reads every 5 seconds
              while sysman is closed and all is calm.
            </p>
            <p class="mt-3">
              The history takes at most 2% of the disk, between 50 and 500 MB, and the oldest detail goes first. The
              crash log has a fixed size of 64 MB, about a day or two of readings.
            </p>
          </div>
        </details>

        <details name="faq" class="group py-1">
          <summary>My machine froze or lost power. How do I find out why?</summary>
          <div class="answer">
            <p>
              Open Logs. A boot that ended without a shutdown is listed under Worth a look, with the reset
              reason when an AMD processor reports one, sysman’s last readings before the end and that
              boot’s last log entries. Climbing temperatures or falling fan speeds point at cooling;
              readings flat and normal to the very end point at the power supply or cabling; a burst of
              GPU errors first points at the GPU or its driver.
            </p>
            <p class="mt-3">
              To read it by hand, <span class="inline-code">sysmand --log</span> prints the crash log as JSON
              lines; read the last ones before the gap. Every start writes a record with the boot id, so a new id
              after a gap marks the reboot. In calm times a power cut can take the last 30 seconds with it.
            </p>
          </div>
        </details>

        <details name="faq" class="group py-1">
          <summary>Which systems does it run on?</summary>
          <div class="answer">
            <p>
              Linux on x86-64 with systemd, on AMD or Intel processors and NVIDIA, AMD or Intel graphics.
              The app needs a Wayland or X11 session with Vulkan. There are packages for Arch, Debian 12 or
              newer and Ubuntu 22.04 or newer, a flake for NixOS, and an install script for other distributions.
            </p>
            <p class="mt-3">
              Crash reports come from systemd-coredump, which Debian and Ubuntu do not install by default;
              without it, crashes still show up from the kernel’s segfault lines. Package history in Logs is read
              from pacman, apt/dpkg, dnf and zypper, and on NixOS from its generations. On openSUSE only root may read zypper’s, so there it needs the
              optional helper.
            </p>
          </div>
        </details>

        <details name="faq" class="group py-1">
          <summary>Can I change what it collects and how long it keeps it?</summary>
          <div class="answer">
            <p>
              Yes, in an optional <span class="inline-code">config.toml</span>; every setting has a default.
              Each module can be switched off or slowed down, and you choose how long each part of the history is kept. Most of it is in Settings too.
              A misspelt section or key stops the collector with a message naming it, so a typo cannot
              silently switch something off.
            </p>
            <CodeBlock class="mt-4" :code="config" :shell="false" label="~/.config/sysman/config.toml" />
          </div>
        </details>

        <details name="faq" class="group py-1">
          <summary>Can I use the data in my own scripts?</summary>
          <div class="answer">
            <p>
              Yes. <span class="inline-code">sysmanctl</span> gives any of its answers as JSON with
              <span class="inline-code">--json</span>. The collector’s socket speaks line-delimited JSON:
              <span class="inline-code">latest</span> gives the newest value of every module,
              <span class="inline-code">subscribe</span> every reading as it is made, and
              <span class="inline-code">processes</span> and <span class="inline-code">listeners</span> the programs
              and open ports. The README lists all requests.
            </p>
            <CodeBlock class="mt-4" :code="socket" />
          </div>
        </details>

        <details name="faq" class="group py-1">
          <summary>Where does it keep its files?</summary>
          <div class="answer">
            <dl class="grid gap-x-6 gap-y-2 text-sm sm:grid-cols-[auto_1fr]">
              <template v-for="[k, v] in paths" :key="k">
                <dt class="text-subtle">{{ k }}</dt>
                <dd class="font-mono text-[0.8rem] break-all text-ink">{{ v }}</dd>
              </template>
            </dl>
            <p class="mt-3">XDG_CONFIG_HOME and XDG_DATA_HOME are honoured.</p>
          </div>
        </details>

        <details name="faq" class="group py-1">
          <summary>I am updating from 0.3.0. What happens to my history?</summary>
          <div class="answer">
            <p>
              It is kept, and converted in the background to the new form that takes less room. sysman 0.3.0 cannot
              open a converted history, so copy <span class="inline-code">~/.local/share/sysman/history.db</span>
              first if you may want to go back.
            </p>
          </div>
        </details>

        <details name="faq" class="group py-1">
          <summary>Is it free?</summary>
          <div class="answer">
            <p>Yes. sysman is free and open source.</p>
          </div>
        </details>
      </div>
    </div>
  </section>
</template>

<style scoped>
summary {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 1rem;
  padding: 1.1rem 0.25rem;
  cursor: pointer;
  list-style: none;
  font-weight: 550;
  font-size: 1.02rem;
  border-radius: 0.5rem;
}
summary::-webkit-details-marker {
  display: none;
}
summary::after {
  content: '';
  flex-shrink: 0;
  width: 0.6rem;
  height: 0.6rem;
  border-right: 1.8px solid var(--muted);
  border-bottom: 1.8px solid var(--muted);
  transform: translateY(-25%) rotate(45deg);
  transition: transform 0.25s ease;
}
details[open] > summary::after {
  transform: translateY(25%) rotate(-135deg);
}
summary:hover {
  color: var(--blue);
}
.answer {
  padding: 0 0.25rem 1.3rem;
  color: var(--muted);
  line-height: 1.7;
}
details[open] .answer {
  animation: open 0.3s ease;
}
@keyframes open {
  from {
    opacity: 0;
    transform: translateY(-4px);
  }
}
</style>
