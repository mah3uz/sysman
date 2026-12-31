<script setup>
import Picture from '../Picture.vue'
import Topic from '../Topic.vue'
</script>

<template>
  <p>
    sysman works without an assistant. If its own answer is not enough, you can go on with one that is on your computer:
    Claude, Codex, Gemini, OpenCode or goose. Some of them need an account with their maker.
  </p>

  <Topic id="connect">
    <p>sysman installs nothing. It shows you the one command that is needed, and you run it.</p>
    <ol class="do">
      <li>Open Settings with <kbd>Ctrl ,</kbd> and choose <b>Assistants</b>. It lists those on this computer.</li>
      <li>Choose <b>Connect</b> beside the one you want.</li>
      <li>Copy the command, and run it in a terminal.</li>
      <li>Go back to sysman. It notices by itself when the command is done.</li>
    </ol>
  </Topic>

  <Topic id="send">
    <ol class="do">
      <li>Ask your question in <b>Ask</b>. sysman answers first.</li>
      <li>Below the answer choose <b>Continue with</b> and the name of your assistant.</li>
      <li>Read what you share. You see the whole message, and you can change it or take anything out.</li>
      <li>Choose <b>Send to</b> and its name. With <b>Not now</b>, nothing is sent.</li>
    </ol>
    <p class="note">
      From then on the assistant can read every file that you can read, also private ones, and it can use the internet. What it
      reads can go to its maker. sysman takes passwords out of what it sends itself, but not out of what the assistant reads.
    </p>
    <Picture id="assistant">What is shared is shown before anything is sent. The assistant in this picture is made up.</Picture>
  </Topic>

  <Topic id="allow">
    <p>
      When the assistant wants to run a command or change a file, a card shows it to you in full. <b>Allow once</b> lets it
      happen this one time. <b>No</b> refuses. If the card is long, read it to its end first; the button works then.
    </p>
    <p>
      sysman never asks for your password. For a step that needs an administrator, the card has <b>Copy command</b>. Run it in
      a terminal yourself, then choose <b>I did it</b>.
    </p>
    <p>
      An older Linux may not be able to hold an assistant back in every way. <b>What it can do</b> says so before you send
      the first message.
    </p>
  </Topic>

  <Topic id="files">
    <p>
      Add a text file or a picture to your message with the paper clip, by pasting it, or by dragging it into the window. You
      see what is sent. A message takes up to 8 text files and 4 pictures (PNG, JPEG or WebP).
    </p>
    <p>
      sysman takes the passwords it recognises out of text files. It can’t do that in a picture, so look at a screenshot
      before you send it.
    </p>
  </Topic>

  <Topic id="take-back">
    <p>
      The card of a change to your files has <b>Take back</b>. It works while the talk is open, as long as nobody has changed
      the file since. If a change can’t be taken back, the card says so before you agree. The old text is kept for 30 days.
    </p>
  </Topic>
</template>
