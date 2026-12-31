<script setup>
import Topic from '../Topic.vue'

const kept = [
  ['Readings and events', 'history.db', 'Every reading 48 hours, averages of a minute 90 days, averages of a quarter of an hour 2 years, events 90 days'],
  ['Which program connected where', 'history.db', '7 days'],
  ['Which programs started', 'history.db', 'Each one 24 hours, how often each ran 7 days'],
  ['The last readings before a crash', 'log/samples.ring', 'About a day or two; always 64 MB'],
  ['Conversations in Ask', 'asks/', '30 days after the last question'],
  ['Cases', 'cases/', 'Until you delete them'],
  ['Marks', 'marks.json', 'The last 50'],
  ['Old texts of files that Ask changed', 'before-changes/', '30 days'],
  ['Runs of Run and Measure', 'measured.jsonl', 'The last 300'],
]
</script>

<template>
  <Topic id="leaves">
    <p>
      By itself, sysman sends nothing. It has no account, collects no statistics about you and does not look for updates. While
      the Network screen is open, it asks your own router once a second how long an answer takes.
    </p>
    <p>
      Only an assistant that you chose can send something, after you saw the message and pressed Send. See
      <a href="#send">Send it your question</a>.
    </p>
  </Topic>

  <Topic id="kept">
    <p>All of this is in <code>~/.local/share/sysman/</code>, in your home folder, and only you can read it:</p>
    <table class="stack">
      <thead>
        <tr><th scope="col">What</th><th scope="col">File</th><th scope="col">How long</th></tr>
      </thead>
      <tbody>
        <tr v-for="[what, file, long] in kept" :key="what">
          <th scope="row">{{ what }}</th>
          <td><code>{{ file }}</code></td>
          <td>{{ long }}</td>
        </tr>
      </tbody>
    </table>
    <p>
      The history takes at most 2% of the disk, between 50 and 500 MB. If it gets larger, the oldest details go first. You can
      change most of these times in Settings, <b>Collector</b>.
    </p>
    <p>
      Your settings, your groups and the lines of the log you kept as bookmarks are in <code>~/.config/sysman/</code>, until
      you delete them.
    </p>
    <p>
      The history holds no text of the logs, and never what was sent over a connection. Passwords in commands are taken out as
      far as sysman recognises them.
    </p>
  </Topic>

  <Topic id="delete">
    <ul>
      <li>
        Settings, <b>Storage</b> shows how much space it takes. <b>Delete recorded history</b> removes all of it, what is older
        than some days, or a time you choose.
      </li>
      <li>The same page deletes conversations, closed cases and the old texts of files.</li>
      <li>To delete a mark, open <b>Ask</b> and look under <b>It just happened</b>.</li>
      <li>To record less from now on, turn off <b>Record connections</b> or <b>Record every program that starts</b> in Settings, <b>Collector</b>.</li>
    </ul>
    <p>What you delete can’t be brought back. A backup of your home folder can still have a copy.</p>
  </Topic>
</template>
