<script setup>
import { computed, onMounted, ref } from 'vue'
import { useTheme } from '../theme.js'

defineOptions({ inheritAttrs: false })
const props = defineProps({ id: { type: String, required: true }, sizes: { type: String, default: undefined }, large: Boolean })

// the pictures that show less than a whole window; they have no -640 file
const small = { popup: [560, 600], access: [714, 604] }

const theme = useTheme()
const size = computed(() => small[props.id] ?? [1280, 720])
const srcset = (name) =>
  props.large || small[props.id] ? `/shots/${name}.webp 1x, /shots/${name}@2x.webp 2x` : `/shots/${name}-640.webp 640w, /shots/${name}.webp 1280w, /shots/${name}@2x.webp 2560w`
// before the app mounts, the system preference picks, as the theme script does
const media = computed(() => (theme.value ? (theme.value === 'light' ? 'all' : 'not all') : '(prefers-color-scheme: light)'))

// only once mounted: without JavaScript nothing would end it
const img = ref(null)
const loading = ref(false)
onMounted(() => (loading.value = !img.value.complete))
</script>

<template>
  <picture class="block">
    <source :media="media" :srcset="srcset(`${props.id}-light`)" :sizes="props.sizes" />
    <img ref="img" :src="`/shots/${props.id}.webp`" :srcset="srcset(props.id)" :sizes="props.sizes" :width="size[0]" :height="size[1]" v-bind="$attrs" :class="{ loading }" @load="loading = false" @error="loading = false" />
  </picture>
</template>
