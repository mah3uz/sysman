import { screens } from '../screens.js'

const assistant = {
  id: 'assistant',
  title: 'What you share with an assistant',
  text: 'Who gets it and what is sent. You can change the first message. Nothing is sent before you choose Send.',
  alt: '“What you share with Marlo”: who gets it, what is sent, and the first message in a field where it can be edited. Below: “Nothing has been sent yet.”',
}

export const pictures = ['dashboard', 'ask', 'assistant', 'freespace', 'connections'].map(
  (id) => [assistant, ...screens].find((s) => s.id === id),
)
