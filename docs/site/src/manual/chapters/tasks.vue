<script setup>
import CodeBlock from '../../components/CodeBlock.vue'
import Picture from '../Picture.vue'
import Topic from '../Topic.vue'
</script>

<template>
  <Topic id="disk-space">
    <ol class="do">
      <li>Open <b>Disk</b>, then <b>Free Up Space</b>, and wait until it has looked. Looking changes nothing.</li>
      <li>
        Read the groups from the top. <b>Comes back by itself</b> is the safest. With <b>You only lose the past</b> you can no
        longer look back. Under <b>Look first</b> is what you may still want.
      </li>
      <li>Open a line to see what it is and what happens if it goes. Tick what may go.</li>
      <li>Choose <b>Review…</b>, read the list and confirm.</li>
    </ol>
    <p>
      Only what you ticked is removed. Where it can, sysman moves things to the Trash; they take space until you empty it. What
      would be deleted for good is asked about separately.
    </p>
    <p>
      Nothing worth clearing? <b>Disk Map</b> shows which folders are large. And if you deleted something but no space came
      back, a program may still hold it: choose <b>Look for deleted files that still take space</b> in <b>Disk</b>.
    </p>
    <Picture id="freespace">Free Up Space. Each line says what happens when it is cleared.</Picture>
  </Topic>

  <Topic id="disk-busy">
    <p>If the drive works all the time:</p>
    <ol class="do">
      <li>Open <b>Disk</b> and choose the drive.</li>
      <li>Look at <b>Top disk processes</b>. The programs that read and write the most are first.</li>
    </ol>
    <p>If a USB stick or another drive can’t be removed because it is busy:</p>
    <ol class="do">
      <li>Open <b>Disk</b> and choose the drive.</li>
      <li>Look at <b>In use by</b>. It lists the programs that use the drive, and what each one does there.</li>
      <li>Close them, or leave the folder in them. Then remove the drive.</li>
    </ol>
    <p><b>Who uses a file or folder</b>, on the same screen, answers this for a single file or folder.</p>
  </Topic>

  <Topic id="failed-service">
    <ol class="do">
      <li>Open <b>Services</b>. The failed ones are at the top.</li>
      <li>Select one. Beside it you see why it failed and its last lines in the log.</li>
      <li>Choose <b>Ask about this</b>. sysman says what those lines mean where it knows, what changed since it last worked, and what to try.</li>
      <li>When the cause is gone, choose <b>Start</b>.</li>
    </ol>
    <p>
      For a service of the whole computer, the system asks for your password. <b>Clear failure</b> only removes the mark; it
      repairs nothing.
    </p>
  </Topic>

  <Topic id="last-night">
    <ol class="do">
      <li>Open <b>Logs</b>, choose <b>Custom…</b> and then <b>Last night</b>. You can also type an exact time.</li>
      <li>
        Look at <b>Worth a look</b> first: crashes, failed services, disk and graphics errors, and starts that did not end well.
      </li>
      <li>Drag across the bars to look closer at a part of the night.</li>
      <li>Open <b>Processes</b> or <b>Explorer</b>. They show the same time: what ran, and what the computer was doing.</li>
    </ol>
    <p>In a terminal, this says what went on at one moment:</p>
    <CodeBlock code="sysmanctl moment &quot;yesterday 22:10&quot;" />
  </Topic>

  <Topic id="slow-start">
    <ol class="do">
      <li>Open <b>Services</b>, then <b>Boot Time</b>. It shows how long the start took, step by step.</li>
      <li>
        Look at the <b>Critical chain</b>. These are the services that the end of the start waited for, one after the other. A
        slow service outside it did not hold up the start.
      </li>
      <li>Choose <b>Compare with a usual start</b> to see what took longer this time and what changed before it.</li>
      <li>To start less, open <b>Startup</b> and turn off what you don’t need. Nothing is deleted.</li>
    </ol>
  </Topic>

  <Topic id="internet">
    <ol class="do">
      <li>Open <b>Network</b>, then <b>Connections</b>. <b>Talking</b> lists each program with the addresses it is connected to and how much goes each way.</li>
      <li>Choose <b>Listening</b> to see which programs wait for others to connect, and whether that is possible from the network or only from this computer.</li>
      <li>Choose a time to look back, up to 7 days. <b>First contact</b> marks an address that a program had not connected to before.</li>
    </ol>
    <Picture id="connections">Connections: which program talks to whom, and how much.</Picture>
  </Topic>

  <Topic id="safe">
    <ol class="do">
      <li>Open <b>Logs</b>, then <b>Security</b>, then <b>Checks</b>.</li>
      <li>Begin with the rows marked <b>Look at this</b>. <b>Can’t tell</b> means that something could not be read.</li>
      <li>Open a row. It says what was found, why it matters and how to change it.</li>
      <li>If you know about it and want it so, choose <b>Ignore</b>. It comes back when something else is found.</li>
    </ol>
    <p>
      Nothing is changed from there. The checks cover open ports, the firewall, sign-in over the network, administrators,
      updates, disk encryption and more. They can’t prove that a computer is safe.
    </p>
  </Topic>

  <Topic id="slow-down">
    <p>A program takes all the power, and you don’t want to end it and lose your work:</p>
    <ol class="do">
      <li>Open <b>Processes</b> and select the program.</li>
      <li>
        Choose <b>Give it less of the processor</b>. While the processor is busy, it then gets about a fifth of what other apps
        get.
      </li>
      <li>Or choose <b>Pause…</b>. The program stands still until you choose <b>Continue</b>. sysman first says what else stops with it.</li>
      <li><b>Back to normal</b> gives a slowed program its usual share again.</li>
    </ol>
    <p>
      Continue a paused program before you sign out, or it can’t save its work. A call or a download can break off while it is
      paused. This works for your own programs, not for the desktop itself or the programs of other users.
    </p>
  </Topic>
</template>
