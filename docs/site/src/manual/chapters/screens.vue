<script setup>
const screens = [
  ['Dashboard', '1', 'What needs attention now, then memory, processor, temperatures, network and disk with their history. Good for a first look.'],
  ['Processes', '2', 'Every program that runs: what it is, why it runs and what it uses. Good for finding what makes the computer slow. Groups adds up programs that belong together. Run and Measure runs a command and says how long it took and what it used.'],
  ['Services', '3', 'What runs in the background, failed ones first. Good when something doesn’t start or keeps failing. Scheduled lists the jobs that run at set times, Startup all that starts by itself, and Boot Time what the last start spent its time on.'],
  ['Logs', '4', 'What the system and the programs wrote down, with a search. Good for finding out what happened at a certain time. Security shows who signed in, what ran with administrator rights, and checks how safe the computer is.'],
  ['Network', '5', 'What each network adapter does, and where the connection is slow. Connections shows which program talks to which address.'],
  ['Disk', '6', 'Speed, health and free space of each drive, and what uses it. Disk Map shows which folders are large. Find looks for files by name, size, age or the text in them. Free Up Space lists what can go.'],
  ['Explorer', '7', 'Any recorded reading as a chart, several beside each other, at any time that was recorded. Good for seeing what happened together.'],
  ['Ask', '8', 'Say what is wrong and get the likely cause. Findings lists what sysman noticed by itself, and Cases the problems you kept.'],
  ['GPU', '9', 'Use, memory, power, temperature and clocks of each graphics card, and what each program uses of it.'],
  ['Energy', '', 'Where the power goes. On a laptop also the charge, the time left, the health of the battery and, where the hardware tells it, what the whole computer draws.'],
  ['Hardware', '', 'All that is in the computer, with a search. Good when someone asks which parts you have.'],
]
</script>

<template>
  <p>
    The numbers are keys: <kbd>Ctrl 1</kbd> opens the Dashboard. To look back, choose a time at the top of a screen.
    The other screens then show the same time. <b>Live</b> takes you back to now.
  </p>
  <dl class="screens">
    <div v-for="[name, key, text] in screens" :key="name">
      <dt>{{ name }}<kbd v-if="key">Ctrl {{ key }}</kbd></dt>
      <dd>{{ text }}</dd>
    </div>
  </dl>
</template>
