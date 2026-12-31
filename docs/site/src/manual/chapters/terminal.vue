<script setup>
import CodeBlock from '../../components/CodeBlock.vue'
import Topic from '../Topic.vue'

const commands = [
  ['about', 'What this computer is: system, hardware, disks, network, and which program does which job. Your own notes in ~/.config/sysman/notes.md are added at the end.', 'sysmanctl about'],
  ['now', 'What needs attention now, worst first.', 'sysmanctl now'],
  ['processes', 'The programs that run, and what they use. A word after it finds a program by its name, command or number.', 'sysmanctl processes --by memory', [['--by cpu|memory|disk|started', 'What to sort by']]],
  ['services', 'Services, failed ones first. An exact name tells more about that one.', 'sysmanctl services --failed', [['--failed', 'Only failed ones'], ['--all', 'Stopped ones too'], ['--user', 'Only your own']]],
  ['connections', 'Which program talks to which address.', 'sysmanctl connections --listening', [['--listening', 'The open ports instead']]],
  ['files', 'Which programs use a file, a folder or a drive. With the number of a process: which files it has open.', 'sysmanctl files /mnt', [['--deleted', 'Deleted files that still take space']]],
  ['boot', 'How long the last start took, what held it up, and what failed.', 'sysmanctl boot --compare', [['--compare', 'Beside earlier starts']]],
  ['why', 'For a program: why it runs. For words such as slow, no sound or disk full: the likely causes, and how sure each is.', 'sysmanctl why "no sound"'],
  ['changes', 'What changed, newest first. Without a time: the last 24 hours.', 'sysmanctl changes --since yesterday', [['--since WHEN', 'From when, such as 2h, 3d, yesterday, tue or 2026-12-01']]],
  ['logs', 'Search the system log. Without a time: the last hour.', 'sysmanctl logs unit:sshd since:1h', [['--similar', 'Put messages that are alike together'], ['--files', 'List the log files that sysman knows']]],
  ['moment', 'What went on at one time: busy programs, memory, events and errors.', 'sysmanctl moment 19:40'],
  [
    'case',
    'Problems, what was tried and what helped.',
    'sysmanctl case add --title "no sound" --moment 19:40 --unit pipewire',
    [
      ['list', 'All cases'],
      ['show', 'One case'],
      ['add', 'Open one'],
      ['note', 'Add a note'],
      ['tried', 'Add what was tried'],
      ['close', 'Say how it ended'],
      ['remove', 'Delete it'],
      ['--title T', 'With add: what it is about'],
      ['--moment WHEN', 'With add: when it was'],
      ['--unit U', 'With add: the service concerned'],
      ['--report', 'With show: a text for a bug report'],
      ['--what T', 'With tried: what was done'],
      ['--command C', 'With tried: the command, if there was one'],
      ['--helped yes|no|unknown', 'With tried and close: whether it helped'],
      ['--cause T', 'With close: what was wrong'],
      ['--fix T', 'With close: what was done'],
      ['--by NAME', 'The name of the assistant, when one writes'],
    ],
  ],
  [
    'agent',
    'Teaches the AI agents you use about this computer. It shows each file and asks before it writes.',
    'sysmanctl agent setup',
    [
      ['status', 'What was found and written'],
      ['setup', 'Write the files'],
      ['remove', 'Take them away again'],
      ['--for NAME', 'Only for one agent'],
      ['--replace', 'Also write over pages you changed; yours are kept as .bak'],
    ],
  ],
  [
    'assistants',
    'The assistants that Ask can use, as in Settings, Assistants. It installs nothing.',
    'sysmanctl assistants first claude',
    [
      ['list', 'Each one, with the command that connects it or where to get it'],
      ['first NAME', 'The one that Ask uses first'],
    ],
  ],
  ['mcp', 'Gives these commands as tools to an AI agent that may not run programs. The agent starts it, not you.', 'sysmanctl mcp'],
]

const everywhere = [
  ['--json', 'One JSON object instead of text'],
  ['--limit N', 'How many lines each list has'],
  ['--help', 'How to use sysmanctl, or one command: sysmanctl logs --help'],
  ['--version', 'The version'],
]

const open = `sysman --open disk  # or processes, logs, explorer
sysman --open logs:1799000000  # the log at a time, in Unix seconds
sysman ask  # Ask Sysman, ready to type
sysman ask why is it slow
sysman ask --unit bluetooth  # a service; add --user for one of your own
sysman ask --pid 4242  # a process, by its number
systemctl status cups 2>&1 | sysman ask  # what a command says
sysman mark the screen flickered`
</script>

<template>
  <Topic id="sysmanctl">
    <p>
      <code>sysmanctl</code> gives the answers of sysman in a terminal, also on a server without a display. It only reads.
      <code>case</code> keeps notes of its own, <code>agent</code> writes its files after you agree, and
      <code>assistants first</code> keeps your choice.
    </p>
    <dl class="screens">
      <div v-for="[name, text, example, options] in commands" :key="name">
        <dt><code>{{ name }}</code></dt>
        <dd>
          {{ text }}
          <pre class="example"><code>{{ example }}</code></pre>
          <ul v-if="options" class="options">
            <li v-for="[option, says] in options" :key="option"><code>{{ option }}</code> <span>{{ says }}</span></li>
          </ul>
        </dd>
      </div>
      <div>
        <dt>With every command</dt>
        <dd>
          <ul class="options">
            <li v-for="[option, says] in everywhere" :key="option"><code>{{ option }}</code> <span>{{ says }}</span></li>
          </ul>
        </dd>
      </div>
    </dl>
    <p><code>man sysmanctl</code> has the whole list too.</p>
  </Topic>

  <Topic id="results">
    <p>For a script, add <code>--json</code> and look at the exit code:</p>
    <table>
      <thead>
        <tr><th scope="col">Code</th><th scope="col">Meaning</th></tr>
      </thead>
      <tbody>
        <tr><th scope="row"><code>0</code></th><td>Answered. It says nothing about whether the computer is well.</td></tr>
        <tr><th scope="row"><code>1</code></th><td>Could not be answered, or not within 20 seconds.</td></tr>
        <tr><th scope="row"><code>2</code></th><td>Asked wrongly, such as with a word it does not know.</td></tr>
      </tbody>
    </table>
    <CodeBlock code="sysmanctl now --json" />
  </Topic>

  <Topic id="open-app">
    <p><code>sysman</code> opens the app, or brings its window to the front. It can also open a screen or a question:</p>
    <CodeBlock :code="open" />
    <p>
      These only open a screen and fill it in. They change nothing and send nothing. <code>sysman mark</code> opens no window;
      see <a href="#mark">Mark a moment</a>.
    </p>
  </Topic>

  <Topic id="tab">
    <p>
      Press <kbd>Tab</kbd> to complete a command of <code>sysman</code>, <code>sysmanctl</code> or <code>sysmand</code> in bash,
      zsh and fish. It knows your services, running programs, cases and log files, not only the options. If it does nothing
      yet, open a new terminal.
    </p>
  </Topic>
</template>
