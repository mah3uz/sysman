<script setup>
import { titles } from './contents.js'

defineProps({ id: { type: String, required: true } })
</script>

<template>
  <section :id="id" data-mark>
    <h3><a :href="`#${id}`" class="heading">{{ titles[id] }}</a></h3>
    <slot />
  </section>
</template>
