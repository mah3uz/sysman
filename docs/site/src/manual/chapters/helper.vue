<script setup>
import CodeBlock from '../../components/CodeBlock.vue'
import Topic from '../Topic.vue'
</script>

<template>
  <p>
    Linux shows some readings only to an administrator. The helper is a small service that reads them for sysman. It is
    optional, and off until you turn it on. Without it, sysman says “not permitted” in those places.
  </p>

  <Topic id="helper-adds">
    <ul>
      <li>The health and wear of drives (SMART). For SATA drives, install <code>smartmontools</code> too.</li>
      <li>The power that the processor uses, on most computers.</li>
      <li>How much each program sends and receives, and connections too short to be seen otherwise.</li>
      <li>For programs of other users: what they read and write on disk, which files they have open, and which one holds a port or a connection.</li>
      <li>What starts by itself for other users.</li>
      <li>On openSUSE, which packages were installed, updated and removed (zypper’s history).</li>
    </ul>
  </Topic>

  <Topic id="helper-on">
    <p>
      Open Settings, choose <b>Advanced</b> and turn on <b>Read privileged data</b>. The system asks for the password of an
      administrator. The same switch turns it off. In a terminal, use one of these:
    </p>
    <CodeBlock code="sudo systemctl enable --now sysman-helper   # on
sudo systemctl disable --now sysman-helper  # off" />
    <p>
      On NixOS, set <code>services.sysman.helper.enable = true;</code> in your configuration instead, and rebuild.
    </p>
    <p>
      Only administrators can read from it: the group <code>wheel</code>, or <code>sudo</code> on Debian and Ubuntu. If you are
      not in that group, Settings, <b>Access</b> says so and shows the command that adds you. Sign out and in again after that.
    </p>
  </Topic>

  <Topic id="helper-limits">
    <ul>
      <li>It changes nothing on the computer.</li>
      <li>It has no access to the network.</li>
      <li>It never sees what is sent over a connection, only who talks to whom and how much.</li>
      <li>Of the keys that may sign in, it reads only the fingerprints.</li>
      <li>It runs no command that someone sends to it.</li>
    </ul>
    <p>
      To list what starts for other users, it may read their home folders. To keep these closed to it, set
      <code>ProtectHome=yes</code> for <code>sysman-helper.service</code>.
    </p>
  </Topic>
</template>
