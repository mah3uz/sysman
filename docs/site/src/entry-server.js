import { createSSRApp } from 'vue'
import { renderToString } from 'vue/server-renderer'
import App from './App.vue'
import Manual from './Manual.vue'
import { reveal } from './reveal.js'

export const pages = { 'index.html': App, 'manual.html': Manual }

export const render = (page) => renderToString(createSSRApp(page).directive('reveal', reveal))
