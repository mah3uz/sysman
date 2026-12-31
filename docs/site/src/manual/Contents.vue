<script setup>
import { chapters } from './contents.js'

defineProps({ chapter: { type: String, default: '' }, topic: { type: String, default: '' } })
</script>

<template>
  <ol class="contents">
    <li v-for="(c, i) in chapters" :key="c.id">
      <a :href="`#${c.id}`" :aria-current="c.id === chapter && !topic ? 'location' : undefined" :class="{ here: c.id === chapter }">
        <span class="number" aria-hidden="true">{{ i + 1 }}</span>{{ c.title }}
      </a>
      <ol v-if="c.topics && c.id === chapter">
        <li v-for="(title, id) in c.topics" :key="id">
          <a :href="`#${id}`" :aria-current="id === topic ? 'location' : undefined" :class="{ here: id === topic }">{{ title }}</a>
        </li>
      </ol>
    </li>
  </ol>
</template>
