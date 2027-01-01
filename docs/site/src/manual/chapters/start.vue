<script setup>
import CodeBlock from '../../components/CodeBlock.vue'
import Picture from '../Picture.vue'
import Topic from '../Topic.vue'
</script>

<template>
  <p>sysman shows what your computer is doing, remembers it, and helps you find out what is wrong.</p>

  <Topic id="get-it">
    <p>This line works on most distributions. It downloads sysman, checks the download and asks for your password to install it:</p>
    <CodeBlock code="curl -fsSL https://sysman.asmechanics.com/install.sh | sh" />
    <p>
      Arch Linux, Debian and Ubuntu have packages of their own, and NixOS has a flake. <a href="/#install">Install</a> has the commands for each.
    </p>
  </Topic>

  <Topic id="collector">
    <p>
      The collector is the part of sysman that keeps watch and records, also while the app is closed. The line above has
      started it for you. If you installed a package, start it once yourself. From then on it starts when you sign in. On NixOS
      the module does this for you.
    </p>
    <CodeBlock code="systemctl --user enable --now sysmand" />
    <p>It runs as you and needs no administrator rights.</p>
  </Topic>

  <Topic id="first-look">
    <ol class="do">
      <li>Open <b>sysman</b> from the menu of your desktop.</li>
      <li>
        Read the first line of the <b>Dashboard</b>. It says whether something needs attention. Click what it lists to go to
        the place that explains it.
      </li>
      <li>Look at the cards below. Each one explains what its number means.</li>
      <li>
        Open Settings with <kbd>Ctrl ,</kbd> and choose <b>Access</b>. It lists what sysman can see on this
        computer, and what is missing.
      </li>
    </ol>
    <p>The charts are short at first. They grow from the moment the collector runs.</p>
    <p>
      <kbd>Ctrl K</kbd> finds anything by a part of its name: a screen, a program, a service, a setting.
      <kbd>?</kbd> lists the keys that work where you are.
    </p>
    <Picture id="dashboard">The Dashboard. The first line names two things that need attention.</Picture>
  </Topic>
</template>
