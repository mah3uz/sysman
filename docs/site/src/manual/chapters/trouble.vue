<script setup>
import CodeBlock from '../../components/CodeBlock.vue'
import Topic from '../Topic.vue'
</script>

<template>
  <p>
    Begin with Settings, <b>Access</b>. It says for each part whether it works, and what to do if not.
  </p>

  <Topic id="no-collector">
    <p>Nothing is live, and nothing new is recorded. Start it:</p>
    <CodeBlock code="systemctl --user enable --now sysmand" />
    <p>If it stops again, its last messages say why:</p>
    <CodeBlock code="systemctl --user status sysmand
journalctl --user -u sysmand -e" />
    <p>Often the cause is a misspelt word in <a href="#settings">the settings file</a>. The message names it.</p>
  </Topic>

  <Topic id="no-data">
    <ul>
      <li><b>Charts are empty or short.</b> Nothing was recorded before the collector first ran. Wait some minutes.</li>
      <li><b>It says “not permitted”.</b> Only an administrator may read this. <a href="#helper">The helper</a> can do it for you.</li>
      <li>
        <b>Logs shows only your own entries, or none.</b> Settings, <b>Access</b> shows the command that lets you read the
        system log. Sign out and in again after that.
      </li>
      <li>
        <b>It says that the collector is older than the app.</b> Restart it after an update:
        <code>systemctl --user restart sysmand</code>
      </li>
      <li><b>Details of the last days are missing.</b> On a nearly full disk only averages and events are recorded.</li>
    </ul>
    <p>To see what the collector can read, without recording it, run <code>sysmand --once</code>.</p>
  </Topic>

  <Topic id="no-notifications">
    <ol class="do">
      <li>Open Settings, <b>Alerts</b>. Is <b>Send alerts</b> on, and the switch of the alert you miss?</li>
      <li>Choose <b>Send a test</b>. If nothing appears, look at the notification settings of your desktop.</li>
      <li>Look at <b>Muted disks</b> and <b>What you don’t want to be told of</b>.</li>
    </ol>
    <p>If an app crashes and sysman says nothing, another program on your desktop may already tell you of crashes.</p>
  </Topic>

  <Topic id="no-helper">
    <ol class="do">
      <li>Wait 10 seconds after you turned it on. The collector looks for it that often.</li>
      <li>See whether it runs: <code>systemctl status sysman-helper</code></li>
      <li>See in Settings, <b>Access</b> whether you may read from it. If you were just added to the group, sign out and in again.</li>
      <li>If only the health of a SATA drive is missing, install <code>smartmontools</code>.</li>
    </ol>
  </Topic>

  <Topic id="no-assistant">
    <ol class="do">
      <li>Start the assistant by itself in a terminal. If that doesn’t work, or it wants you to sign in, settle this first.</li>
      <li>Open Settings, <b>Assistants</b>. If it is not under <b>On this computer</b>, sysman did not find it.</li>
      <li>Choose <b>Connect</b> and read what it says. It names what is missing, such as Node.js or a newer version.</li>
      <li>Run the command in a terminal and wait until it is done. If nothing changes, choose <b>Check again</b>.</li>
    </ol>
  </Topic>

  <p class="note">
    Still stuck? Describe it on <a href="https://github.com/mah3uz/sysman/issues">GitHub</a>. <b>Copy report</b> below an answer
    in Ask gives you a text to paste, without your name and addresses.
  </p>
</template>
