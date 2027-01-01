<script setup>
import Picture from '../Picture.vue'
import Topic from '../Topic.vue'
</script>

<template>
  <p>
    sysman works without an assistant. If its own answer is not enough, you can go on with one that is on your computer:
    Claude, Codex, Gemini or Antigravity, OpenCode, goose or a model on this computer. Some of them need an account
    with their maker.
  </p>

  <Topic id="connect">
    <p>sysman installs nothing and holds no account. It shows you the one command that is needed, and you run it.</p>
    <ol class="do">
      <li>
        Open Settings with <kbd>Ctrl ,</kbd> and choose <b>Assistants</b>. Look under <b>On this computer</b>. If it says
        <b>Connected</b> beside yours, there is nothing to do.
      </li>
      <li>If it says <b>Not connected</b>, choose <b>Connect</b>. sysman shows the command.</li>
      <li>Copy the command, and run it in a terminal.</li>
      <li>Wait until it is done. sysman connects by itself then. <b>Cancel</b> stops waiting.</li>
    </ol>
    <p>
      Connecting Claude or Codex needs Node.js 22 or newer with npm. Install them with the package manager of your system.
    </p>
    <p>
      The one you want is under <b>Not on this computer</b>? <b>How to install</b> opens the page of its maker. If more than
      one is connected, <b>Use first</b> sets which one Ask takes.
    </p>
    <p>
      <b>Local model</b> needs OpenCode (2.5 or newer) and a model in Ollama, LM Studio or llama.cpp on this computer. Under
      <b>Model</b> you choose which one. Your questions go only to that model.
    </p>
  </Topic>

  <Topic id="send">
    <ol class="do">
      <li>Ask your question in <b>Ask</b>. sysman answers first.</li>
      <li>Below the answer choose <b>Continue with</b> and the name of your assistant.</li>
      <li>Read what you share. You see the whole message, and you can change it or take anything out.</li>
      <li>Choose <b>Send to</b> and its name. With <b>Not now</b>, nothing is sent.</li>
    </ol>
    <p>
      If the assistant wants you to sign in first, Ask shows the command for that. Run it in a terminal, then choose
      <b>Try again</b>.
    </p>
    <p class="note">
      From then on the assistant works with your own settings, as in a terminal. What it reads can go to
      its maker, unless the model is on this computer. sysman takes passwords out of what it sends itself, but not out of
      what the assistant reads.
    </p>
    <Picture id="assistant">What is shared is shown before anything is sent. The assistant in this picture is made up.</Picture>
  </Topic>

  <Topic id="allow">
    <p>
      The assistant can read logs, settings and the state of services without asking. Before it changes something, a card
      shows you the command or the change. So it does before the assistant opens a file that can hold keys or passwords, such
      as SSH keys or <code>.env</code>; Codex, Gemini and Antigravity can open those without a card, and some versions of
      Antigravity have changed files without asking. <b>No</b> refuses. <b>Allow once</b> lets it happen this one time. <b>Always
      allow</b> is there if the assistant offers it, but not for a step
      that can’t be undone, such as deleting a folder, or that restarts the computer: that card is red and says so.
    </p>
    <p>
      For a step that needs an administrator, the assistant uses <code>pkexec</code>, and your desktop’s own window asks for
      the password. sysman never sees it. If your desktop has no such window, the assistant gives you the command to run in
      a terminal.
    </p>
  </Topic>

  <Topic id="files">
    <p>
      Add a text file or a picture to your message with the paper clip, by pasting it, or by dragging it into the window.
      Where your desktop can take a screenshot, <b>Take a screenshot</b> adds one. You see what is sent. A message takes up to 8 text files and 4 pictures (PNG, JPEG or WebP).
    </p>
    <p>
      sysman takes the passwords it recognises out of text files. It can’t do that in a picture, so look at a screenshot
      before you send it.
    </p>
  </Topic>
</template>
