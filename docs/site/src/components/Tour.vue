<script setup>
import { computed, ref } from 'vue'
import Icon from './Icon.vue'
import Lightbox from './Lightbox.vue'
import Shot from './Shot.vue'
import { screens } from '../screens.js'

const active = ref('ask')
const current = computed(() => screens.find((s) => s.id === active.value))
const lightbox = ref(null)

function onKey(e, i) {
  const step = { ArrowRight: 1, ArrowLeft: -1 }[e.key]
  if (!step) return
  e.preventDefault()
  const next = screens[(i + step + screens.length) % screens.length]
  active.value = next.id
  document.getElementById(`tab-${next.id}`)?.focus()
}
</script>

<template>
  <section id="tour" class="relative border-y border-line bg-canvas-2/60 py-24 sm:py-32">
    <div class="wrap">
      <div class="mx-auto max-w-2xl text-center">
        <p v-reveal class="eyebrow">Screen tour</p>
        <h2 v-reveal="60" class="mt-3 text-3xl font-semibold tracking-tight text-balance sm:text-5xl">One native app for all of it.</h2>
        <p v-reveal="120" class="mt-5 text-lg leading-relaxed text-muted">
          Eleven tabs, drawn on the GPU, in dark and light, and usable without a mouse. Every picture is the real
          app. The computer in them is made up, so nobody’s files, names or logs are on this page.
        </p>
      </div>

      <div v-reveal="160" class="mt-12">
        <div class="-mx-4 overflow-x-auto px-4 pb-2 [mask-image:linear-gradient(90deg,transparent,#000_1rem,#000_calc(100%-1.5rem),transparent)] [scrollbar-width:none] sm:mx-0 sm:px-0 xl:[mask-image:none]">
          <div
            role="tablist"
            aria-label="App screens"
            class="mx-auto flex w-max items-center gap-0.5 rounded-full border border-line-strong bg-surface p-1 shadow-sm"
          >
            <button
              v-for="(s, i) in screens"
              :id="`tab-${s.id}`"
              :key="s.id"
              role="tab"
              type="button"
              :aria-selected="active === s.id"
              :aria-controls="`panel-${s.id}`"
              :tabindex="active === s.id ? 0 : -1"
              class="rounded-full px-3.5 py-1.5 xl:px-2.5 text-sm font-medium whitespace-nowrap transition"
              :class="active === s.id ? 'bg-accent-solid text-white shadow' : 'text-muted hover:bg-line hover:text-ink'"
              @click="active = s.id"
              @keydown="onKey($event, i)"
            >
              {{ s.label }}
            </button>
          </div>
        </div>

        <div
          :id="`panel-${current.id}`"
          role="tabpanel"
          :aria-labelledby="`tab-${current.id}`"
          class="mt-10"
        >
          <button
            type="button"
            class="group relative block w-full cursor-zoom-in text-left focus-visible:rounded-[0.875rem]"
            aria-label="View larger"
            aria-describedby="tour-shot-alt"
            aria-haspopup="dialog"
            @click="lightbox.open($event.currentTarget)"
          >
            <span id="tour-shot-alt" class="sr-only">{{ current.alt }}</span>
            <Transition name="swap" mode="out-in">
              <Shot
                :id="current.id"
                :key="current.id"
                sizes="(min-width: 1216px) 1168px, 100vw"
                loading="lazy"
                :alt="current.alt"
                class="shot h-auto w-full"
              />
            </Transition>
            <span
              class="absolute top-3 right-3 grid size-9 place-items-center rounded-full border border-line-strong bg-surface/85 text-ink opacity-0 shadow-sm backdrop-blur transition group-hover:opacity-100 group-focus-visible:opacity-100 [@media(hover:none)]:opacity-100"
              aria-hidden="true"
            >
              <Icon name="expand" :size="17" />
            </span>
          </button>
          <Transition name="fade" mode="out-in">
            <div :key="current.id" class="mt-8 grid gap-x-10 gap-y-3 lg:min-h-24 lg:grid-cols-[20rem_1fr]">
              <h3 class="text-2xl font-semibold tracking-tight text-balance">{{ current.title }}</h3>
              <p class="leading-relaxed text-muted">{{ current.text }}</p>
            </div>
          </Transition>
        </div>

        <Lightbox ref="lightbox" v-model="active" :screens="screens" />

      </div>
    </div>
  </section>
</template>

<style scoped>
.swap-enter-active,
.swap-leave-active {
  transition:
    opacity 0.25s ease,
    transform 0.25s ease;
}
.swap-enter-from {
  opacity: 0;
  transform: translateY(6px) scale(0.995);
}
.swap-leave-to {
  opacity: 0;
}
.fade-enter-active,
.fade-leave-active {
  transition: opacity 0.2s ease;
}
.fade-enter-from,
.fade-leave-to {
  opacity: 0;
}
</style>
