<script setup>
import CodeBlock from '../../components/CodeBlock.vue'
</script>

<template>
  <ol class="do">
    <li>If you used <code>sysmanctl agent setup</code>, take its files away first: <code>sysmanctl agent remove</code></li>
    <li>Stop the collector, and the helper if you turned it on:</li>
  </ol>
  <CodeBlock code="systemctl --user disable --now sysmand
sudo systemctl disable --now sysman-helper  # only if you turned it on" />
  <ol class="do" style="counter-reset: step 2">
    <li>Remove sysman the way you installed it:</li>
  </ol>
  <CodeBlock label="Arch Linux" code="sudo pacman -Rns sysman  # or sysman-bin" />
  <CodeBlock label="Debian and Ubuntu" code="sudo apt remove sysman" />
  <CodeBlock label="The install script" code="curl -fsSL https://sysman.asmechanics.com/install.sh | sh -s -- --uninstall" />
  <p>
    On NixOS, skip the step above that stops the services. Take the <code>services.sysman</code> lines and the flake out of your
    configuration, and rebuild.
  </p>
  <ol class="do" style="counter-reset: step 3">
    <li>Your history, cases, conversations and settings are still there. To delete them too, for good:</li>
  </ol>
  <CodeBlock code="rm -r ~/.local/share/sysman ~/.config/sysman" />
</template>
