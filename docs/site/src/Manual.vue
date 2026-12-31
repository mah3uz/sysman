<script setup>
import { computed, nextTick, onBeforeUnmount, onMounted, provide, ref, watch } from 'vue'
import Icon from './components/Icon.vue'
import Lightbox from './components/Lightbox.vue'
import SiteFooter from './components/SiteFooter.vue'
import SiteNav from './components/SiteNav.vue'
import Contents from './manual/Contents.vue'
import { chapters } from './manual/contents.js'
import { pictures } from './manual/pictures.js'
import './manual/manual.css'

const files = import.meta.glob('./manual/chapters/*.vue', { eager: true, import: 'default' })
const all = chapters.map((c) => ({ ...c, body: files[`./manual/chapters/${c.id}.vue`] }))

const here = ref('')
const chapter = computed(() => chapters.find((c) => c.id === here.value || here.value in (c.topics ?? {})))
const topic = computed(() => (here.value === chapter.value?.id ? '' : here.value))

const side = ref(null)
const fold = ref(null)
let marks = []

function look() {
  const line = parseFloat(getComputedStyle(document.documentElement).scrollPaddingTop) + 24
  here.value = marks.findLast((m) => m.getBoundingClientRect().top <= line)?.id ?? ''
}

watch(here, async () => {
  await nextTick()
  const link = side.value?.querySelector('[aria-current]')
  if (!link) return
  const [box, row] = [side.value.getBoundingClientRect(), link.getBoundingClientRect()]
  if (row.top < box.top || row.bottom > box.bottom) side.value.scrollTop += row.top - box.top - box.height / 2
})

onMounted(() => {
  marks = [...document.querySelectorAll('[data-mark]')]
  look()
  window.addEventListener('scroll', look, { passive: true })
})
onBeforeUnmount(() => window.removeEventListener('scroll', look))

function follow(e) {
  if (e.target.closest('a')) fold.value.open = false
}

const shown = ref(pictures[0].id)
const lightbox = ref(null)
provide('enlarge', (id, from) => {
  shown.value = id
  lightbox.value.open(from)
})
</script>

<template>
  <SiteNav manual />
  <div class="wrap manual-page">
    <aside ref="side" class="side">
      <nav aria-label="Contents">
        <Contents :chapter="chapter?.id" :topic="topic" />
      </nav>
    </aside>

    <details ref="fold" class="fold" @click="follow" @keydown.esc="fold.open = false">
      <summary>
        <Icon name="list" :size="17" />
        <span class="truncate"><span class="sr-only">Contents, now at: </span>{{ chapter?.title ?? 'Contents' }}</span>
      </summary>
      <nav aria-label="Contents">
        <Contents :chapter="chapter?.id" :topic="topic" />
      </nav>
    </details>

    <main id="main" class="manual">
      <header>
        <p class="eyebrow">Manual</p>
        <h1>How to use sysman</h1>
        <p class="lead">
          Something is wrong right now? Go straight to <a href="#wrong">finding out what it is</a>. The disk is full? See
          <a href="#disk-space">how to free up space</a>. New here? Begin with the first chapter.
        </p>
      </header>

      <section v-for="(c, i) in all" :id="c.id" :key="c.id" class="chapter" data-mark>
        <h2><a :href="`#${c.id}`" class="heading"><span class="number">{{ i + 1 }}</span>{{ c.title }}</a></h2>
        <component :is="c.body" />
        <nav class="steps" :aria-label="`Around chapter ${i + 1}`">
          <a v-if="i" :href="`#${all[i - 1].id}`"><Icon name="prev" :size="16" /><span class="sr-only">Previous: </span>{{ all[i - 1].title }}</a>
          <a v-if="all[i + 1]" :href="`#${all[i + 1].id}`" class="ml-auto"><span class="sr-only">Next: </span>{{ all[i + 1].title }}<Icon name="next" :size="16" /></a>
        </nav>
      </section>
    </main>
  </div>
  <SiteFooter plain />
  <Lightbox ref="lightbox" v-model="shown" :screens="pictures" />
</template>
