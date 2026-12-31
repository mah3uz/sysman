<script setup>
import CodeBlock from '../../components/CodeBlock.vue'
</script>

<template>
  <p>The computer froze, or it went off by itself. sysman keeps the last readings from before, so you can look at them now.</p>
  <ol class="do">
    <li>Open <b>Logs</b>. Under <b>Worth a look</b> is the start that ended without a shutdown, with the last readings and the last lines of the log before the end.</li>
    <li>Look at how the readings ended:</li>
  </ol>
  <table>
    <thead>
      <tr><th scope="col">What you see</th><th scope="col">Where to look</th></tr>
    </thead>
    <tbody>
      <tr><td>It got hotter and hotter, or a fan or pump slowed down</td><td>The cooling</td></tr>
      <tr><td>All was calm to the last reading</td><td>The power supply or its cables</td></tr>
      <tr><td>Many errors of the graphics card came first</td><td>The graphics card or its driver</td></tr>
    </tbody>
  </table>
  <p>You can also ask: write “it turned off by itself” in <b>Ask</b>.</p>
  <p>
    In calm times the last 30 seconds can be missing. If it happens again and again without a sign, turn on
    <b>Force every sample</b> in Settings, <b>Collector</b>. Every reading is then on the disk before the next is taken. Turn it
    off again later, as it wears the disk.
  </p>
  <p>
    If an app crashed, and not the whole computer, it is under <b>Worth a look</b> too. On Debian and Ubuntu, install
    <code>systemd-coredump</code> to see more than the fact that it crashed.
  </p>
  <p>To read the last readings by hand, one JSON object on each line, oldest first:</p>
  <CodeBlock code="sysmand --log > log.jsonl
tail -1 log.jsonl | jq .  # the last one" />
</template>
