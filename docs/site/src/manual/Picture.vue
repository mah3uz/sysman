<script setup>
import { inject } from 'vue'
import Shot from '../components/Shot.vue'
import { pictures } from './pictures.js'

const props = defineProps({ id: { type: String, required: true } })
const { alt } = pictures.find((s) => s.id === props.id)
const enlarge = inject('enlarge')
</script>

<template>
  <figure>
    <button type="button" class="block w-full cursor-zoom-in" aria-haspopup="dialog" @click="enlarge(id, $event.currentTarget)">
      <span class="sr-only">View larger: </span>
      <Shot :id="id" sizes="(min-width: 1024px) 688px, 100vw" loading="lazy" :alt="alt" class="shot h-auto w-full" />
    </button>
    <figcaption><slot /></figcaption>
  </figure>
</template>
