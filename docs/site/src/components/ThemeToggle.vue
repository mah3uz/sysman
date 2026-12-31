<script setup>
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import Icon from './Icon.vue'

const options = [
  { id: 'system', label: 'System', icon: 'monitor' },
  { id: 'light', label: 'Light', icon: 'sun' },
  { id: 'dark', label: 'Dark', icon: 'moon' },
]

const mode = ref('system')
const at = computed(() => options.findIndex((o) => o.id === mode.value))
const now = computed(() => options[at.value])
const next = computed(() => options[(at.value + 1) % options.length])
const query = typeof matchMedia === 'function' ? matchMedia('(prefers-color-scheme: light)') : null

function apply() {
  const light = mode.value === 'light' || (mode.value === 'system' && query?.matches)
  const theme = light ? 'light' : 'dark'
  const root = document.documentElement
  root.dataset.theme = theme
  root.style.colorScheme = theme
  document.querySelector('meta[name="color-scheme"]')?.setAttribute('content', theme)
  document.querySelector('meta[name="theme-color"]')?.setAttribute('content', light ? '#f6f7fa' : '#14151b')
}

function choose(id) {
  mode.value = id
  try {
    if (id === 'system') localStorage.removeItem('theme')
    else localStorage.setItem('theme', id)
  } catch {}
  apply()
}

onMounted(() => {
  try {
    const stored = localStorage.getItem('theme')
    if (stored === 'light' || stored === 'dark') mode.value = stored
  } catch {}
  query?.addEventListener('change', apply)
})
onBeforeUnmount(() => query?.removeEventListener('change', apply))
</script>

<template>
  <button
    type="button"
    :aria-label="`Theme: ${now.label}. Switch to ${next.label}`"
    :title="`Theme: ${now.label}`"
    class="inline-flex h-9 w-9 items-center justify-center rounded-lg text-muted transition hover:bg-line hover:text-ink"
    @click="choose(next.id)"
  >
    <Icon :name="now.icon" :size="18" />
  </button>
</template>
