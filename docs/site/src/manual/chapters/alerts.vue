<script setup>
import Topic from '../Topic.vue'
</script>

<template>
  <p>The collector sends a notification of your desktop when something needs you, also while sysman is closed.</p>

  <Topic id="alert-kinds">
    <ul>
      <li>A disk is almost full.</li>
      <li>Memory is running out.</li>
      <li>An app was ended to free memory.</li>
      <li>A drive is failing. For most drives this needs <a href="#helper">the helper</a>.</li>
      <li>A drive is too hot.</li>
      <li>An app crashed. sysman is silent about this where your desktop already tells you.</li>
      <li>The computer went off without shutting down. You are told after the next start.</li>
      <li>A program opens a port to the network, so that other computers may reach it. This one is off at first.</li>
    </ul>
    <p>Settings, <b>Alerts</b> has a switch for each. <b>Send a test</b> shows whether notifications arrive.</p>
  </Topic>

  <Topic id="quiet">
    <p>
      A notification has the buttons <b>Ask</b>, <b>Show</b> and <b>Don’t tell me again</b>, if your desktop shows buttons. The
      last one is for today only.
    </p>
    <ul>
      <li>To turn off one kind for good, use its switch in Settings, <b>Alerts</b>.</li>
      <li>To hear nothing of one disk, add it under <b>Muted disks</b> there.</li>
      <li>To hear of something again, choose <b>Undo</b> under <b>What you don’t want to be told of</b>.</li>
    </ul>
  </Topic>

  <Topic id="own-rule">
    <p>You can set a limit on anything sysman records, such as the temperature of the processor.</p>
    <ol class="do">
      <li>Open <b>Explorer</b> and show the reading.</li>
      <li>Choose the bell beside its name, in the panel on the right. The rule opens in Settings.</li>
      <li>Enter the limit, for how many seconds the value has to stay past it, and a name. Choose <b>Add rule</b>.</li>
      <li>Choose <b>Save</b>, then <b>Restart collector</b>. The rule counts from then on.</li>
    </ol>
  </Topic>
</template>
