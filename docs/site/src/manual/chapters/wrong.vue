<script setup>
import CodeBlock from '../../components/CodeBlock.vue'
import Picture from '../Picture.vue'
import Topic from '../Topic.vue'
</script>

<template>
  <p>Say what is wrong, and sysman looks for the cause. It does this on your computer; nothing is sent anywhere.</p>

  <Topic id="ask">
    <ol class="do">
      <li>Open <b>Ask</b>.</li>
      <li>Write what is wrong, such as “no sound” or “it is slow”, and press <kbd>Enter</kbd>.</li>
      <li>Wait a moment. sysman looks at services, programs, hardware, the log and what changed.</li>
    </ol>
    <p>You don’t have to write. The start page of Ask has buttons too:</p>
    <ul>
      <li><b>Often asked</b> has questions that are ready to click.</li>
      <li><b>It just happened</b> looks at what was unusual in the last minutes.</li>
      <li><b>What changed since yesterday?</b> lists updates, settings, devices and services.</li>
    </ul>
    <p>
      <b>Ask Sysman</b>, in the menu of your desktop, is the same in a small window. To open it with a keyboard shortcut, add
      the command <code>sysman ask</code> in the keyboard settings of your desktop.
    </p>
    <Picture id="ask">An answer: what failed, how sure sysman is, why it thinks so, and what to try.</Picture>
  </Topic>

  <Topic id="ask-about-this">
    <p>
      You often see the problem before you can describe it. Choose <b>Ask about this</b> on a line of the log, a service, a
      program, a disk, a network adapter, a connection or an alert. The question opens with its details and its time filled
      in.
    </p>
  </Topic>

  <Topic id="answer">
    <dl>
      <div>
        <dt>How sure it is</dt>
        <dd>Each cause is marked <b>Very likely</b>, <b>Possibly</b> or <b>Only a weak sign</b>.</dd>
      </div>
      <div>
        <dt>Why sysman thinks so</dt>
        <dd>What it saw, often with the lines of the log that say it.</dd>
      </div>
      <div>
        <dt>What to try</dt>
        <dd>Steps in order. Begin with the first.</dd>
      </div>
      <div>
        <dt>What could not be read</dt>
        <dd>What sysman could not look at. The cause may be there.</dd>
      </div>
    </dl>
    <p>An answer is a well-founded guess, not a proof. Read why before you change something.</p>
  </Topic>

  <Topic id="repair">
    <ol class="do">
      <li>Look under <b>What to try</b>.</li>
      <li>If the cause is a service of your own, there is a button to start or restart it. sysman asks before it does.</li>
      <li>
        If the service belongs to the whole computer, you get a command instead. Copy it and run it in a terminal. It asks for
        the password of an administrator.
      </li>
      <li>Choose <b>Check again</b> to see whether it helped.</li>
    </ol>
    <p>Some faults leave a sign only while they last. If nothing is found, ask again while it happens.</p>
  </Topic>

  <Topic id="cases">
    <p>
      When something helped, choose <b>Keep as a case</b>. A case holds what sysman saw. Add what you tried, and close it with
      what helped. If the same signs come back, sysman shows you the old case with the answer.
    </p>
    <p>All cases are in Ask, under <b>Cases</b>. There you can also:</p>
    <ul>
      <li>choose <b>Watch for a week</b>, and sysman says if the trouble comes back while it is open;</li>
      <li>choose <b>Copy report</b> for a text you can paste into a forum or a bug report. It leaves out your name and addresses.</li>
    </ul>
  </Topic>

  <Topic id="mark">
    <p>
      The computer stutters, and you have no time to look? Mark the moment and look later. In sysman press
      <kbd>Ctrl M</kbd>. From anywhere else, run this, with a few words of your own if you like:
    </p>
    <CodeBlock code="sysman mark the screen flickered" />
    <p>
      It opens no window and works while sysman is closed. Best put <code>sysman mark</code> on a keyboard shortcut in the
      settings of your desktop. Your marks are on the charts, and in Ask under <b>It just happened</b>. The last 50 are kept.
    </p>
  </Topic>

  <Topic id="conversations">
    <p>
      The sidebar of Ask lists your past conversations, and you can fold it away. Open one to read it, ask again or go on
      with it. You can search, rename, delete and pin them.
    </p>
    <p>
      Kept are your questions, the answers and the lines of the log they show. Of what a command printed, only the first line
      is kept. Passwords are taken out as far as sysman recognises them. A conversation goes by itself 30 days after its last
      question, unless you pinned it. To keep none, turn off <b>Keep conversations</b> in Settings, Storage.
    </p>
  </Topic>
</template>
