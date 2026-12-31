<script setup>
import { onBeforeUnmount, onMounted, ref } from 'vue'
import Icon from './Icon.vue'
import ThemeToggle from './ThemeToggle.vue'
import logo from '@repo/assets/logo.svg'

const links = [
  { href: '/#features', label: 'Features' },
  { href: '/#tour', label: 'Tour' },
  { href: '/#admins', label: 'Administrators' },
  { href: '/#architecture', label: 'How it works' },
  { href: '/#hardware', label: 'Hardware' },
  { href: '/#faq', label: 'FAQ' },
]

defineProps({ manual: Boolean })

const scrolled = ref(false)
const onScroll = () => (scrolled.value = window.scrollY > 8)
onMounted(() => {
  onScroll()
  window.addEventListener('scroll', onScroll, { passive: true })
})
onBeforeUnmount(() => window.removeEventListener('scroll', onScroll))
</script>

<template>
  <a href="#main" class="sr-only z-50 rounded-lg bg-accent-solid px-4 py-2 font-medium text-white focus:not-sr-only focus:fixed focus:top-3 focus:left-3">Skip to content</a>
  <header
    class="sticky top-0 z-40 border-b transition-colors duration-300"
    :class="scrolled ? 'border-line bg-canvas/80 backdrop-blur-xl backdrop-saturate-150' : 'border-transparent'"
  >
    <nav class="wrap flex h-16 items-center gap-3 sm:gap-6" aria-label="Main">
      <a href="/#top" class="flex shrink-0 items-center gap-2.5 font-semibold tracking-tight" aria-label="sysman, start page">
        <img :src="logo" alt="" width="30" height="30" class="h-[30px] w-[30px]" />
        <span class="text-[1.05rem] max-[379px]:hidden">sysman</span>
      </a>
      <ul class="hidden items-center text-sm text-muted lg:flex xl:gap-1">
        <li v-for="l in links" :key="l.href">
          <a :href="l.href" class="rounded-md px-2 py-1.5 whitespace-nowrap transition xl:px-3 hover:bg-line hover:text-ink">{{ l.label }}</a>
        </li>
        <li>
          <a
            href="/manual"
            :aria-current="manual ? 'page' : undefined"
            class="rounded-md px-2 py-1.5 whitespace-nowrap transition xl:px-3 hover:bg-line hover:text-ink"
            :class="{ 'font-medium text-ink': manual }"
          >
            Manual
          </a>
        </li>
      </ul>
      <div class="ml-auto flex items-center gap-1.5 sm:gap-2">
        <ThemeToggle />
        <a
          href="/manual"
          :aria-current="manual ? 'page' : undefined"
          class="inline-flex h-9 items-center rounded-lg px-2 text-sm transition hover:bg-line hover:text-ink sm:px-2.5 lg:hidden"
          :class="manual ? 'font-medium text-ink' : 'text-muted'"
        >
          Manual
        </a>
        <a
          href="https://github.com/mah3uz/sysman"
          class="hidden h-9 items-center gap-2 rounded-lg px-2.5 text-sm text-muted transition hover:bg-line hover:text-ink sm:inline-flex"
        >
          <Icon name="github" :size="18" />
          GitHub
        </a>
        <a
          href="/#install"
          class="inline-flex h-9 items-center rounded-lg bg-accent-solid px-3.5 text-sm font-medium text-white shadow-[0_0_0_1px_rgb(255_255_255/0.12)_inset] transition hover:brightness-110"
        >
          Install
        </a>
      </div>
    </nav>
  </header>
</template>
