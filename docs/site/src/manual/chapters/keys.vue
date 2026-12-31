<script setup>
const groups = [
  ['Everywhere', [
    ['Find anything', 'Ctrl K'],
    ['List the keys that work here', '?'],
    ['Go to the search field', '/', 'Ctrl F'],
    ['Settings', 'Ctrl ,'],
    ['Mark this moment', 'Ctrl M'],
    ['Back', 'Alt ←'],
    ['Forward', 'Alt →'],
    ['Open one of the first nine screens', 'Ctrl 1 … 9'],
  ]],
  ['In a list', [
    ['Row above, row below', '↑', '↓'],
    ['A page up, a page down', 'Page Up', 'Page Down'],
    ['First row, last row', 'Home', 'End'],
    ['Open the details', 'Enter'],
    ['Copy the row', 'Ctrl C'],
    ['Open the menu of the row', 'Shift F10'],
    ['Back to the list', 'Esc'],
  ]],
  ['In Logs', [
    ['Go to a time', 'T'],
    ['Follow new entries, or stop', 'F'],
    ['Next error, previous error', 'N', 'Shift N'],
    ['Next finding, previous finding', ']', '['],
    ['Hide this app', 'X'],
    ['Show only this app', 'O'],
    ['Bookmark this row, or not', 'B'],
    ['Select this row too, or not', 'M'],
    ['Select the row above or below too', 'Shift ↑', 'Shift ↓'],
    ['Select every row', 'Ctrl A'],
  ]],
  ['At a past time', [
    ['Previous recorded moment', ','],
    ['Next recorded moment', '.'],
  ]],
]
</script>

<template>
  <p>
    You can use sysman without a mouse. <kbd>Tab</kbd> goes from one thing to the next. <kbd>?</kbd> lists the keys that work on
    the open screen.
  </p>
  <table class="keys">
    <tbody v-for="[title, rows] in groups" :key="title">
      <tr class="group"><th colspan="2" scope="rowgroup">{{ title }}</th></tr>
      <tr v-for="[says, ...keys] in rows" :key="says">
        <td>{{ says }}</td>
        <td><template v-for="(key, i) in keys" :key="key">{{ i ? ' ' : '' }}<kbd>{{ key }}</kbd></template></td>
      </tr>
    </tbody>
  </table>
  <p>
    What has no key of its own, such as pausing a program or restarting a service, is in <kbd>Ctrl K</kbd> while it
    is selected.
  </p>
</template>
