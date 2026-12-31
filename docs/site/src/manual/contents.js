// each chapter is the file of its id in this folder
export const chapters = [
  {
    id: 'start',
    title: 'Get started',
    topics: { 'get-it': 'Install sysman', collector: 'Start the collector', 'first-look': 'Open it and look around' },
  },
  {
    id: 'wrong',
    title: 'Find out what is wrong',
    topics: {
      ask: 'Ask in your own words',
      'ask-about-this': 'Ask about this',
      answer: 'Read the answer',
      repair: 'Try a repair',
      cases: 'Keep it as a case',
      mark: 'Mark a moment',
      conversations: 'Past conversations',
    },
  },
  {
    id: 'assistant',
    title: 'Go on with an assistant',
    topics: {
      connect: 'Connect one',
      send: 'Send it your question',
      allow: 'Allow or refuse what it wants',
      files: 'Add files and screenshots',
      'take-back': 'Take a change back',
    },
  },
  { id: 'screens', title: 'The screens' },
  {
    id: 'tasks',
    title: 'Common tasks',
    topics: {
      'disk-space': 'Free up disk space',
      'disk-busy': 'See what keeps a disk busy',
      'failed-service': 'See why a service failed',
      'last-night': 'See what went on last night',
      'slow-start': 'See what made the start slow',
      internet: 'See who talks to the internet',
      safe: 'Check how safe this computer is',
      'slow-down': 'Slow down or pause a program',
    },
  },
  {
    id: 'alerts',
    title: 'Alerts',
    topics: { 'alert-kinds': 'What you are told of', quiet: 'Make an alert quiet', 'own-rule': 'Make your own rule' },
  },
  {
    id: 'terminal',
    title: 'In the terminal',
    topics: { sysmanctl: 'sysmanctl', results: 'Scripts and exit codes', 'open-app': 'Open the app from a terminal', tab: 'Complete with Tab' },
  },
  {
    id: 'helper',
    title: 'The helper',
    topics: { 'helper-adds': 'What it adds', 'helper-on': 'Turn it on or off', 'helper-limits': 'What it can’t do' },
  },
  {
    id: 'settings',
    title: 'The settings file',
    topics: { 'settings-change': 'Change a setting', 'settings-keys': 'All settings', modules: 'What is read, and how often', sensors: 'Name and scale a sensor' },
  },
  { id: 'crash', title: 'After a crash or power cut' },
  {
    id: 'privacy',
    title: 'Privacy and files',
    topics: { leaves: 'What leaves this computer', kept: 'What is kept, where and for how long', delete: 'Delete it' },
  },
  { id: 'keys', title: 'Keys' },
  {
    id: 'trouble',
    title: 'If something doesn’t work',
    topics: {
      'no-collector': 'The collector is not running',
      'no-data': 'Something is empty',
      'no-notifications': 'No notifications come',
      'no-helper': 'The helper can’t be reached',
      'no-assistant': 'An assistant is not connected',
    },
  },
  { id: 'remove', title: 'Remove sysman' },
]

export const titles = Object.assign({}, ...chapters.map((c) => c.topics))
