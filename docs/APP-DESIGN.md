# sysman app — design

The GPUI app that shows `sysmand`'s data: what it looks like, how it is built,
and what each screen contains.

## 1. Stack

| Piece | Choice | Why |
| --- | --- | --- |
| UI framework | `gpui-pre` + `gpui-pre-platform` from crates.io, renamed to `gpui` / `gpui_platform` | A pinned snapshot of Zed's gpui (`gpui-pre 0.3.7` = zed@1a28cff), and the gpui `gpui-component` builds against |
| Components | `gpui-component` (pinned with `=`) | Virtualised sortable table, segmented tab bar, resizable panes, sidebar, menus, tooltips, client-side title bar, themes |
| Charts, treemap, bubbles, energy flow, core bars | Custom elements on `canvas` + `PathBuilder` | `gpui-component` charts lack monotone cubic, min–max band, labelled dashed rules, gaps and a shared cursor |
| Fonts | The system sans-serif (UI, tabular digits) and monospace (paths, ids), as fontconfig resolves them | Matches the desktop; nothing bundled |
| Data | `schema` crate types; socket client; read-only SQLite | Same types as the daemon, so a format change breaks the build, not the screen |

Guard against two gpui copies: `just gpui-guard`, part of `just check`, fails if the app's graph holds two versions of a gpui crate.

## 2. Architecture

```
crates/data/src/     `sysman-data`: reads the system and the history, knows nothing of windows
  live.rs            socket client thread: subscribe → latest record + in-memory ring per series, 30 min
  history.rs         read-only history.db; queries run on the background executor
  process.rs         socket `processes` + procs/proc_points queries
crates/sysman/src/   the app; `data` is `sysman-data`, so `data/…` below is `crates/data/src/…`
  main.rs            app + window
  ui/events.rs, ui/now.rs, ui/looks.rs, ui/lookup.rs
                     what an event, a finding or a program looks like and leads to, and a question's task
  ui/shell.rs        title bar, tab strip, refresh control; mounts only the active tab
  ui/theme.rs        tokens (§4)
  ui/widgets/        the pieces screens are built from (§4, Components)
  charts/            trend chart, sparkline, core bars, stacked bar, bars, heatmap, bubbles, energy flow
  screens/           one module per tab
```

- **Live path.** One background thread holds a `subscribe` connection, parses
  each line into `schema::Record`, and pushes it to a `Live` entity, which
  appends to per-series rings (the last 30 min at 2 s). It reconnects with
  backoff when the daemon restarts, and shows "Collector not running" instead
  of stale numbers.
- **History path.** Every chart asks `History` for `(series, from, to, width)`
  and gets min/avg/max buckets, about 120 per plot. The tier is chosen by
  range: raw `points` up to 6 h (bucketed in SQL with `GROUP BY t / bucket`),
  `rollup_1m` up to 7 days, `rollup_15m` beyond. Live rings top up the newest
  end, so a history chart reaches "now".
- **Refresh.** Charts redraw on collector ticks (2 s) only for the visible tab;
  hidden tabs are unmounted, so they cost nothing but the little state they
  come back with (section 3). A refresh control (2 s, 5 s,
  10 s, 30 s, 1 min) throttles redraws only; it never changes collection.

## 3. Shell

- Client-side title bar holding Back and Forward on the left, a centred
  segmented tab strip and, on the right, the refresh control and a Settings
  button. Under Hyprland tiling, the
  title bar still drags floating windows and shows no shadow or inset when tiled.
- Settings opens as a modal dialog over the window, never as a tab, with its
  close button in the top right corner. Its pages are General (looks, text size,
  temperature unit, refresh, window, layout, the shortcut for Ask), Access,
  Assistants, Collector, Storage, Modules, Alerts and Advanced (the privileged
  helper).
- Settings, Access is the page "What sysman can see" (`settings/can_see`): a row
  for each thing sysman needs a right, a service or a program for, with its
  state, what is missing without it and how to change that, then what is kept
  and for how long. It only asks how things are: nothing is started, no command
  is run for the person and no password is asked for. What isn't known is "Not
  known", never "On" or "Off", and an optional part that is absent is grey.
- A new installation is offered that page once, in a strip under the title bar
  (`data/first_start.rs`). It takes no focus and goes with either answer.
- Settings, Assistants (`settings/assistants`) lists those on this computer as
  "Connected" or "Not connected", and below, small, those that are not here with
  the page of their maker. sysman installs nothing and starts nothing to connect
  one: "Connect" opens the row with one sentence and the command to copy, and
  while it is open sysman looks every two seconds for the file that the command
  makes. Then the row closes and says so. Names, commands and pages are in
  `data/agent/need.rs` only. `SYSMAN_DEV_ASSISTANTS` shows made-up ones.
  The local model is a row of its own with a choice of the models that were
  found (`ui/assistants/local.rs`). Those that can't be used stand there with
  the reason. One that is gone is said, in Ask too, and never replaced, as
  another could send away what was to stay on this computer.
- Settings, Storage shows what the history takes and how far back it goes (one
  bar, one row for each kind), how long each kind is kept, and the size of the
  system's own log, which sysman only reads. Sizes come from the collector,
  which counts them every few hours, so an old count is never given as a limit.
  Cases have a group of their own, since they are not history: only closed ones
  are deleted there, also without the collector.
  So have the conversations in Ask: a switch to keep them, their size, and
  deleting all of them.
- Deleting history is asked in `settings/storage/question.rs`, also from "Delete
  this range…" in Explorer when its window is not live. It shows the times each
  kind really loses, sends exactly what the last frame showed, and Enter never
  sends it. `Eraser` lives as long as the app: it finds a delete that is still
  running, and once the readings are gone it empties the live rings of them and
  has the open screen read again.
- Settings, Alerts has a switch for each notice. Under "An app crashed" it says
  who else already tells of crashes, or why they cannot be seen, with a button
  that writes `app_crash = "always"` and one that takes it back. "What you don't
  want to be told of" is the collector's `quiet_list`, newest first, with Undo;
  it is read when the tab opens, after an Undo and when the collector is back.
- Side panes (Explorer, Hardware, Groups, Services, Logs, Disk Map rail, the
  process inspector) are resizable by dragging their edge and collapsible;
  widths and collapsed state are remembered.
- When a window is too narrow for both panes, `layout::place` decides, the same
  way on every screen: the main column keeps 420 px (more with larger text),
  so the inspector shrinks to its smallest width, then the left pane folds to
  its strip, then the inspector lies over the content. In Logs it lies under
  the list below 1000 px. The strip or the toolbar's button brings a folded
  pane out over the content. Remembered widths are not changed, and a pane
  that folded by itself comes back when there is room; one the user folded
  stays folded.
- In a narrow window a page's side column goes below its main column, and its
  cards stand in rows of three, then two.
- Tabs in order, with their Lucide icons: Dashboard `gauge`, Processes `list`,
  Services `layers`, Logs `file-text`, Network `network`, Disk `hard-drive`,
  Explorer `activity`, Ask `life-buoy`, GPU `monitor`, Energy `zap`,
  Hardware `cpu`.
- Views: some tabs hold more than one screen, chosen with one shared switch
  (`ui/views.rs`): Processes · Groups · Run and Measure, Services · Scheduled ·
  Startup · Boot Time, Logs · Security, Network · Connections,
  Overview · Disk Map · Find · Free Up Space in Disk, Ask · Findings · Cases in Ask. The switch stands first in the header, in place
  of the screen's title, and stays there in every view; Disk keeps it beside
  Device and History. Each tab reopens at the view it last showed in this
  session; a link from another screen opens the tab's own screen.
- Kept state: a screen that is left comes back as it was. It copies out plain
  data (`Keep` in `ui/places.rs`) and its constructor takes that back; no
  entity, timer or scan outlives it. Logs keeps its span, search text,
  controls, finding, selected entry and scroll position, and scans the same
  span again; Processes its filter and the selected process by pid and start
  time, and the past moment shown (sort, columns and tree are preferences); Explorer its window, pin,
  charts and compared processes; Connections its filters, grouping, selection,
  past range and which of its two lists showed; Security its range, search, selection and
  the filters and order of each part, with the check that was open, and in Activity the subject, its times, the
  selected mark and what was below the axis; Disk its device, filesystem, path and
  search; the Services views their filter and selection; Cases the one open and
  what was typed. The rest open fresh. Kept state lives for the
  session and is never written to disk.
- Links: a click that leads to another screen calls `navigate(tab, view, link)`
  with a `Link` (`ui/context.rs`): a range, a moment and a subject, each
  optional. A screen takes what it understands and ignores the rest; what the
  link names wins over kept state. A link to one entry or process, or to a
  query, drops the old filters, which could hide what it points at.
- Back and Forward walk the last 50 places, a place being tab, view and kept
  state: the title-bar buttons, Alt+Left and Alt+Right, or a mouse's side
  buttons. No key is the only way, as a desktop may take it for itself. Going
  somewhere new clears Forward; staying put adds nothing.
- Keys are declared in one table, `ui/actions.rs`: Ctrl+1 … Ctrl+9 open the
  first nine tabs, Alt+Left and Alt+Right go Back and Forward, Ctrl+, opens
  Settings, Ctrl+K the palette, Ctrl+M marks this moment, `/` or Ctrl+F go to the search field (the
  palette where a screen has none), `t` goes to a time in Explorer and Logs,
  and `?` lists those that work on the open screen, drawn from the same table.
  In Logs `f` follows, `n` and `N` go to the next and previous error, `]` and
  `[` to the next and previous finding, `x` hides the selected line's app and
  `o` shows only it, `m` adds a line to the selection, `b` bookmarks; in Processes
  `,` and `.` step between recorded moments. Tab never rests on a
  table: its rows are moved from the list with the arrows. A key that types text does
  nothing while a field has the focus, and none acts behind an open dialog.
- The palette (`ui/palette.rs`) finds screens and their views, actions,
  settings, services and other units, processes, users, disks, adapters,
  metrics and saved filters by name, and offers to search the logs for the
  rest. It asks when it opens and keeps nothing running once closed. What was
  chosen last wins a tie; the last 20 choices are in `recent.json` in the data
  folder. An action goes through the same question as its button.
- The list of a screen has the keys when the screen opens (`Keep::keys`), and
  Escape in a search field returns there. Tab goes through the controls; the
  one it stops at has a blue ring.
- When the window is narrower than the strip, labels collapse to icons with
  tooltips.
- Default 1280×720, minimum 860×520.

## 4. Visual tokens

Dark and light, with System following the desktop; every token lives in
`ui/theme.rs`. The table gives the dark values.

| Token | Dark |
| --- | --- |
| window | `#21232F` (blue-grey, not black) |
| panel fill | white 5% over window |
| card fill / hover | white 5% / 8% |
| hairline | white 8%, 0.5 px |
| selected row / picked item | `#0A5AD0` 34% / white 10% |
| text / secondary / tertiary | white 92% / 72% / 58% |
| faint | white 38% |
| green orange red blue teal purple pink indigo | `30D158 FF9F0A FF453A 0A84FF 40C8E0 BF5AF2 FF375F 5E5CE6` |
| the same as text | `41D565 FFA922 FF9382 7BBDFF 50CDE3 D899F7 FF8EA4 AAA9F2` |

**Contrast.** Text and small icons have at least 4.5:1 on every surface they can
stand on, in dark and light: window, panel, card, sidebar, popover, and a row that
is hovered, selected or new. A test in `ui/theme.rs` works it out with the real
blending and prints the table
(`cargo test -p sysman --lib -- theme::tests::everything --nocapture`); a new
surface or text colour goes into it.

| On the panel (lowest anywhere) | Dark | Light |
| --- | --- | --- |
| text | 11.7 (8.6) | 16.6 (12.5) |
| secondary | 7.8 (5.2) | 7.9 (6.3) |
| tertiary | 5.6 (4.6) | 5.1 (4.7) |
| accents as text | 6.2–7.2 (4.5) | 6.3–7.6 (4.5) |

- An accent is a fill, a line or a dot. To write in it, or to draw a small icon in
  it, use `t.ink(colour)`: darker on light, lighter on dark. Any other hue is
  written in the nearest accent.
- `faint` is for decoration, controls that are off and marks that are named beside
  them. Nothing that has to be read uses it, and `opacity` is not a way to make
  text quieter: secondary and tertiary are.
- White on the accent blue of a selected segment is the exception: 3.7:1 on dark,
  4.8:1 on light.

Selected segments of every segmented control and range picker are filled with
the accent blue.

Metric colours: CPU green with 60/85 bands, memory pressure orange, app memory
blue, cache teal, kernel purple, swap indigo, download green, upload red, disk
read blue, write orange, CPU temperature orange, GPU temperature red.

Typography: the system sans-serif, tabular digits for every number. The text
sizes are changed only in `sizes` in `ui/theme.rs`, and a test refuses a size
written anywhere else. They are those of the text size "Regular"; Bold (1.08) and
Bigger (1.15) multiply all of them by one factor. Nothing is smaller than 11.
What holds text is written as a share of its size: a label column as `7. * BODY`, a
row or a close line with `line(BODY)`, which is 1.3 times the size. So rows,
gutters, sidebars, charts and table columns follow both the list and the setting.
What is painted has no rems and takes `Theme::scaled`.

| What it is | Theme value | Size |
|---|---|---|
| The largest figure of a page | `figure` | 34 semibold |
| A figure or heading that leads a page | `large` | 22 semibold |
| Page title | `page_title` | 17 semibold |
| Card value | `card_value` | 17 semibold |
| Panel title | `panel_title` | 15 semibold |
| Table row | `table` | 14 |
| Conversation in Ask and its answers, whose code is `body` | `reading` | 14 |
| Row of facts, sidebar item, side panel value, legend | `body` | 13 |
| Explanation, note, second line under a name | `caption` | 12, secondary |
| Count, badge | `small_caption` | 11, secondary |
| Card label, small heading | `card_label` | 11 semibold uppercase, secondary |
| Axis label | `axis` | 11 |

Spacing: page padding 20, column gap
16, panel padding 16, card padding 11×12, rail width 300. Radii: panel 12, card
10, sub-panel 8, capsule full.

### Components

A screen is put together from `ui/widgets/` and theme values. A piece two
screens need moves there before the second one uses it, and no screen writes
its own text size or colour where the theme has one. An icon the component library does
not carry is listed in `ui/mod.rs`, or it draws as an empty space.

| For | Use |
| --- | --- |
| The bar across the top of a screen | `toolbar::toolbar`: the view switch first, then `sidebar_button`, `search_field` with its filter chips, actions, and `inspector_button` last. `status_bar` is the line at the foot of one |
| Side panes | `sidebar::Sidebar`, which keeps the width and the open state; `closed_at_first` for one that is only in the way until it was asked for |
| What gives way in a narrow window | `layout`: `place` for side panes, `railed` for a page with a side column, `cards` for a row of cards, `short` for a low window. No screen has a rule of its own |
| Groups with counts in a left pane | `sidebar_list`: `group` titles over `item`s, each with an `item_count`; `item_note` where a count alone would mislead. `fold` is a title that folds what is under it, `value_item` a value below it that can be selected or struck out, `more` the line that shows the rest, `remove` the button that takes an item of the user's own out, seen under the pointer. `pane` is the ground where not all of it scrolls, `naming` the field in place of an item while its name is typed |
| A long list in a left pane | `sidebar_list::listed` entries (a card, a title on up to two lines, a line below) as high as `listed_size` says, under `group` titles, in the library's `v_virtual_list`: one stop of Tab, with the arrow keys inside it (`screens/ask/history.rs`) |
| A filter in a search field | `chip::chip` with its remove button; an excluded one is struck through in grey, never red. `search_field` holds the chips before the text and wraps them. `chip::words` is its text when it is a name and a value |
| What takes a card or an item out of its list, such as Dismiss | `chip::button_on_hover`: an icon button with a name and a tooltip, seen while the pointer is over the item and while it was reached by keyboard. It has a place of its own, so nothing moves when it shows. The words and icons of dismissing are in `dismiss`: `Dismiss` for the choices, `button` for the first of them and `choices` for the right-click menu |
| A long list of one-line rows (logs, events) | `rows::rows`, `row` and `cell`: fixed columns and one that flexes and gives way. Only the rows on screen are built |
| A table with sortable columns (processes, services) | `table::Rows` and `table::Col` for the data, then `table::state`, `fit` and `table`; `fitting` picks the columns there is room for. `place` is where a column stands, for a bar above the table that lines up with it. A column with a `share` gives way when narrow. `absent` is the dash of no value, `not_permitted` the dash of one that may not be read, `absent_because` a dash with any other reason. A head whose word alone does not tell says more when pointed at (`Col::meaning`). `disclosure` starts the first cell of a tree. `Rows::age` tints a new row and dims one that has ended. `Held` keeps the rows of a screen that has not been drawn yet, and changes them after |
| Totals above a list | `tally::tallies` holding `tally`s: a number, what it counts, and a dot in the colour the list gives it |
| The time a screen shows | `range::range_picker(scope)`, with `range::not_kept(scope)` near it, and `range::period(scope)` for the time itself; `Ranges` is what to observe. See *Time range* under Charts |
| Keys of a list | `rows::list_key` and `rows::step`, or `table::step` for a table: one row, a page, first and last; Enter opens the details, Ctrl+C copies, Escape clears. `rows::LIST_KEYS` is the one list of them |
| A control that Tab stops at and the library does not draw | `ring::ring`, and `ring::field_ring` for a field with a border of its own; the library's own have one |
| A view of the Services tab | `screens/services/frame.rs`: `Frame` holds the rows, search field, both panes and the list's focus; `Framed` gives the toolbar's start, the panes and the layout around them, the list's keys and the details button |
| Details of the selected row | `inspector::inspector` holding `sections`: `title`, `state_line`, `facts_card` of `fact` and `copyable`, `section` for each topic, `actions` and the `outcome` of the last one, with the command to run by hand when the desktop has no password prompt (`NoAgent`); `chart_section` for its use over time |
| The arrow to a chart's larger view, where the chart has no `panel` of its own | `panel::expand` |
| A panel a button opens | `popover::popover`; `segmented::segment` is its button where it sits beside a segmented control. With a right-click menu inside, `InnerMenu` keeps the panel open until the menu has acted |
| Sockets something listens on | `listening::sockets`, after `in_order`: port or address, protocol, and who can reach it |
| Files a program has open, and the programs that have one open | `open_files`: `program` is a program with what it does there, `files` the lines under it, `limits` what could not be read or checked with the way to the helper, `look_again` the time of the answer and the button that repeats it. `ui::lookup::Lookup` runs the search and stops it when dropped |
| What a field offers while typing | `popover::dropdown` of `option`s under the field, which keeps the focus |
| One thing that is missing, in a panel that works without it | `hint::hint`: a line with an icon and a button that leads to where it can be had; `helper_hint` for the helper |
| A list with no rows | `state::reading` while it loads, else `state::state` with `Nothing`, `NotPermitted`, `Unavailable` or `Failed`. The detail says what was looked at or what is missing; a button goes in as a child |
| A limit on everything below it | `state::banner`, with `state::command` when a command lifts it (also for any command to copy) |
| Something the running collector is too old for | `state::needs_newer` for the sentence with the version, then `state::command(RESTART)` |
| State by colour | `mark::Tone`: `Bad` red, `Warning` orange, `Notice` blue, `Good` green, `Quiet` grey. `row_mark` starts a row, `status` is a dot with a word, `badge` a tinted word, `count` a number. The word is always there; colour never says it alone |
| Something that closing the window would end | `closing::look_before_closing` with a look at what would be lost; a window asks one question for all of them |
| What a screen reader should say when something ends | `text::announced` |
| The one number a page is about | `Theme::figure` |
| Ways to begin on an empty page | `start_card::start_card`: an icon, what it does and what to expect |
| Choosing some of the rows | `tick::tick`, with `ring::ring` where Tab stops at it |
| Something that cannot be undone | `confirm::Confirm`: the title names the target, `explain` says what will happen, the button repeats the verb |
| Events over time | `timeline`: `bars` stacked by severity or `Lanes` by category, `ticks` under them, `tip` beside the one under the pointer, and `brushable` for dragging out a `slice`. `rooted_bars` where a few must stay in sight beside many: a square-root scale, which its axis has to show. In a lane the height is the count and the colour what is worst. `tips` says what each bar holds, `dots` are quiet marks above them and `chosen` outlines the part in force. Event marks on a chart come from `TrendChart` |
| What the parts of a chart are | `legend::item`: a swatch (`square`, `band` or `line`), then the name, in the order they are stacked from the top. The rest is "Other", in grey, and last |
| Who or what a stacked chart is made of | `Theme::series` for the fills, five told apart by hue and by lightness or pattern, then grey for all the others; `legend::series` for each with its name and total, in the legend and in a tooltip |
| The largest of many, by name | `charts::bars::bar`: name, a bar made of parts, the count. Ten at most, all against the largest of them; the note says how many there are |
| When in the day something happens | `charts::heatmap::heatmap`: a row for each day, a cell for each hour, one hue, darker is more, with `shades` as its scale. An hour that was not measured is blank, not a zero |
| The way from a thing to what it did | `did::action` in a details pane, `did::menu_item` in a menu, `did::person` for a user known by name |
| Something to know or to act on, above the rest | `callout::callout`: a tinted panel with an icon tile, a title and one sentence. `tile` and `tinted` are its parts |
| One line that leads somewhere (an event, a thing to look at) | `link_line::link_line`: an icon, the text, a click and keyboard focus. Add `truncate` where it may take only one line |
| A program or a service, beside its name | `app_icon::app_icon`, `service_icon` for a unit, or `who_icon` where it may be either: its card from `appmarks`, drawn as that crate gives it; else the app's icon from the desktop's theme on a plain card of the same shape; else a glyph on that card. The size is the height: 18 in a table, 16 in a dense list, `TITLE` above details. Never choose a look by a part of a name. A name nobody knows the owner of has `no_app_icon`; among names with cards, one that is of no program has `room` before it. A long list keeps the looks of its rows in `RowLooks`. An icon that tells a kind or a state stays where it is; the card goes beside the name, and with `known_icon` only where it is known |
| A real folder in a list, a map or details | `folder::folder`, or `folder::paint` where bubbles are drawn: one solid drawing in the colour of what fills the folder, grey where nothing does. A glyph on a button, a field or a section title stays an outline icon |
| A choice of many rows | `tick::tick`: a box with a name, pressed with the pointer; Space ticks the row the arrow keys are on |
| How full something is, by parts | `meter::meter`: a thin track with a part for each colour; what is left is free |
| A dialog as high as what it holds | `sheet::growing`: one view from edge to edge, which scrolls inside itself. Enter does not close it |
| What needs attention now | `now`: `Lines` for the items and for those that were dismissed, `row` for one of them with what can be done about it, `checks` for what was and was not read, `reading` before the first answer, `verdict` for the mark and words when there is nothing |
| Details most people do not need | `fold::fold`: a line that opens and closes what is under it |
| Things that depend on each other | `chain::chain` of `Part`s in order, each with its state as a word; the one at fault is tinted, and one with a screen of its own opens it |
| The answer to a question | `answer`: `headline` says what was found, `part` is a labelled piece of it, with `bullet`s for reasons and `step`s for what to do; `log_lines` of `log_line` show what a program wrote |
| A file or folder that is selected, and what can be done with it | `screens/disk/item.rs`: `strip` below the list with `told` for its name, facts and `place`, and `Actions` for the buttons; `ask_trash` before `trash`, which moves and never deletes; `who_panel` for the programs that use it |
| Connecting an assistant | `assistants::press` is the button, `assistants::steps` what it opens, and `Connecting` what one place shows of it and how long it is looked for. In Ask, `ask/connect.rs` puts them under one sentence |
| Asking before something is run or changed | `permission::permission`: a tinted card with a title, then `words` for what the asker says, `exact` for what will be done, `note`s, `warning`s and the `answers`. `notice` is the same frame for something that went wrong, with what can be done |
| A command or the change of a file, line by line | `lines::lines` of `numbered` or `change`: long lines wrap, a line of one is not numbered, unchanged parts are counted instead of shown |
| A button inside a panel | `button::button`; the library's plain one has almost the panel's own colour. `labelled` gives a library button a label in the size of the text beside it |
| A line to type in | `toolbar::field`, which `search_field` is made of |
| Sentences to read | `text::body`; `footnote` for what explains them |
| What lasted from one moment to another (runs of a unit, its failures) | `timeline::spans`: bars on one track, each with a tooltip; a moment is a mark that stays wide enough to see. `ends` puts the times at both ends under it, or under a chart; `span_line` is one of them in words, to click. `placed` puts something else where such a bar stands |
| The same thing measured each time it happened (how long each start took) | `timeline::columns`: a column of parts for each, a line for the `usual` one, a dot over the marked ones. One far above the usual is drawn cut, so it does not flatten the rest. A click does the first thing with a column, its menu the others |
| A text with Markdown, or one to be selected | `prose`: `blocks` cuts a text, `block` draws one of them, `open_block` the last one while it grows; `as_is` shows a text as it is in the style around it, for which `text::to_select` is the way; `words` and `code` show exactly the text, `code` under a title with Copy and lines that scroll sideways |
| An assistant, beside its name | `assistants::mark`: the card of its program, for a local model the one of what runs it |
| sysman itself, or Ask, as who speaks or what a window is | `app_icon::Own`, in full colours |
| Text another program wrote | `text::mono`; a whole file or trace in a dialog, with Copy, is `text_sheet::open`. One made to be shared is `text_sheet::preview`: what it may still hold is said above it, names are hidden until that is turned off, and it is saved or copied only from there |
| A picture from its bytes | `picture::Picture`: unpacked off the UI thread, and its memory goes with it |
| A dialog with a title over something to read or a list | `sheet::titled`, its view as high as `sheet::room` says the window allows |
| A dialog that is one view from edge to edge (Settings, the palette) | `sheet::sheet`: in the middle of the window and never taller than it |
| The keys of a shortcut | `keys::keys`, from the binding itself (`ctrl-k`) |
| Saving what a screen shows to a file | `save::save_as`; every cell of a CSV goes through `save::csv_cell`. `save::export_button` is the menu for a table: copy it, or save it as CSV, from one `Export`. Where a screen writes the file itself, it asks with `ask_path`, opens its menu from `share_button`, writes to a `data::draft::Draft` (for the owner alone, named only once all of it is there) and tells the end with `saved_note` |

Keyboard and screen reader. What can be pressed is reached by Tab, pressed by
Enter or Space and says what it is: `ring::press` for a block without a border,
`ring::stop` for one with a border or shape of its own (the library's buttons
take `button::named` when they are only an icon). Words that are drawn as plain
strings are not reported; use `text::said`, or `text::pair` for a label and its
value. A table row says itself in one sentence through `Rows::name`, and a
right-click menu also opens by key with `rows::menu_by_key`. A panel from a
button that holds things to press carries `popover::PRESSING`, or Enter only
closes it; a text field of several lines is wrapped in `ring::tab_leaves`. A
settings block that is not a `row` goes through `revealed`, so it scrolls into
view when it takes the keys. A test sees only elements with `.test_support()`:
put it on what can be pressed, and assert that `met` holds a thing you know by
name before trusting that `nameless` is empty (`ui/named.rs`).

## 5. Charts

One `TrendChart` element used everywhere:
- monotone cubic mean line (width 2) that never overshoots, a faint
  straight-edged min–max band in the same hue, optional vertical gradient fill
  (alpha 0.42 → 0.04), gaps never interpolated;
- dashed labelled threshold rules (`[4,3]`, 1 px, 40% alpha);
- y axis on the left in a 66 px gutter, 4–6 ticks, unit-aware labels; x axis
  clock labels (HH:mm), or relative ("30m … now") in the process inspector;
- hover cursor with tooltip; charts in one cursor group share the cursor
  (Explorer, process inspector);
- reduction per metric: mean for rates and utilisation, max for temperatures
  and fans, last for states and counters;
- paths are cached per (data version, size), so a 2 s tick rebuilds only the
  charts whose data changed;
- `compact_axis` for small charts side by side. A tooltip never starts left of
  its plot, and an event's text may have a second line for its reason.

**Time range.** One `Period` for the whole session: the last 5 min to 7 days, live, or an exact from–to. A `Scope` is a
place with a picker of its own; Processes and Services have two, one for their inspector.
- The mark at the start of a picker says whether its place is linked to the shared time, which it is until someone
  unlinks it. Unlinked, it keeps its own. Before anything is picked, Services opens on 24 hr, Disk and Explorer on 1 hr
  and the rest on 30 min, unless said below.
- The calendar opens a form for an exact time, read by the same parser as the one in Logs. While one is shown the picker
  holds "Live" and the time in place of the presets. "Live" or Escape goes back to the preset from before.
- `TrendChart::picks(scope)` makes dragging across a chart pick the time. The band shows on every chart of that scope;
  Escape while dragging takes it back.
- A link that names a range sets it, in the shared time or in the place's own if it is unlinked.
- `Period::bounds` is what to read from the history, `span` what the axis covers, `due` when to read again. An exact
  time stands still and is read again only until all of it has been written. Live rings are cut at its end.
- `not_kept` says when the time is older than the collector keeps, with the limit from its settings.
  `TrendChart::reading` tells "Reading…" from "Nothing was recorded in this time"; neither is a line at zero.
- Logs, Security, Activity, Findings, Connections and Explorer follow the same time through controls of their own. Each keeps
  what it was showing until the shared time is changed elsewhere.
  - Logs: "This boot" or a finished boot is an exact time to the others; `since:`, `until:` and `around:` are too, except
    that a range with no start stays in Logs. An exact time from elsewhere is written into the question as `since:` and
    `until:`. Its Custom form is the same one, taking spans down to a second. Before anything is picked it opens on
    This boot.
  - Security: 24 hr and 7 day are shared presets, 30 day and This boot exact times, All its own. Before anything is
    picked it shows 7 day. A shorter shared preset shows as 24 hr, and it says so.
  - Activity starts at 24 hr. Dragging along its axis gives an exact time; Escape, or the button beside the range, goes
    back to the one before.
  - Findings (the top consumers) and Connections' past view start at 1 hr: a shorter shared preset shows as 1 hr, said
    beside it, and is not changed. Connections stays on Now when a preset is picked elsewhere, and goes to the past view
    for an exact time. Now ends the exact time for the others too.
  - Explorer: zoom, drag, Earlier/Later and go-to-time give an exact time, or the preset where the window is live and
    matches one. Pausing and pinning a moment stay in Explorer. Going live from an exact time returns to the preset.
  - Escape does not end an exact time in Logs or in Security's other parts.

Sparkline (card strip, 60 px, 1.5 px line, a dot at its end or, with `dot_at`, on one moment), core bars, stacked bar,
treemap, bubbles and energy flow are separate small elements.

Shared widgets (`ui/widgets/`): `panel` (titled, with an expand arrow) and
`section` / `section_with` (no arrow, optional subtitle); `card`; `segmented`;
`range_picker`; `legend` (`legend_of` also names the lines); `mark` (`count_said`,
`badge_said`, `dot_said`, `row_mark_said`: a mark says what it means when pointed
at); `meter` (`named_meter` and `names` for a line of named parts); `text` (`caption`, `footnote`, `key_value`, `facts`,
`proportion`); `helper_hint` (lock glyph, one line, "Enable…" opens
Settings at the helper's switch);
`app_icon`; `sidebar`; `detail_sheet`.

Detail sheet: every chart panel's expand arrow, and every metric card (Energy's cards have a sheet of their own), opens a
modal with the chart at 260 px and its own range picker, window statistics per
line (average, minimum, maximum, latest, stored sample count), "What this
means" and "How it is calculated". Panels without a chart have no arrow.

## 6. Screens

### 6.1 Dashboard
- Header: CPU model; "16 cores · 32 threads · 2 CCDs · 128 GB"; uptime and boot
  time. Range picker (*Time range*, above).
- Under the header, one line that answers "is everything all right?" from
  `data/now.rs`: failed units, active alerts, memory pressure within the last 15
  minutes that was Critical or stayed at Warning for a minute, programs killed for lack of
  memory (one kill counted once, whoever reported it), crashes and failed
  sign-ins of the last 24 hours, disks that will be full within 14 days, a restart that is
  needed, a clock that is not synchronised. Each opens Ask on its cause, or,
  where there is none to look for, leads to the screen that shows it; with more than one, "All 6" lists them. With none, "Nothing
  needs attention", with a green mark only when everything could be read.
  Hovering says what was checked and what could not be. The line has the same
  height in every state. An item is dismissed with the button at its end, until
  it happens again or, for what lasts, until it changes; its right-click menu can
  also hide it for good. It then leaves the line, Ask and Findings at once. The
  list "All 6" opens has the same button on each line, and below them "2
  dismissed", which opens to those in grey, each with "Show again". With less
  than two items left, a quiet "2 dismissed" at the end of the line opens that
  list. One reading, shared with Ask, is taken when
  either screen opens if the last is over a minute old, and every 5 minutes
  while it stays open; a slow reading is followed by a longer rest.
- Six cards: PRESSURE (index, §7), AVAILABLE (`available_bytes`), APP
  (`anon_bytes`), CACHED (`cache_bytes`), COMPRESSED (zram `compressed_bytes`
  when zram exists, else KERNEL = slab + stacks + page tables), SWAP.
- Panels: Memory pressure (rules 34 Warning / 67 Critical); Processor (rules 60
  Busy / 85 Heavy; footer LIVE TOTAL, one LIVE value per CCD or core type, LIVE
  LOAD (1 MIN)); Network (down/up); Disk (read/write).
- Rail: CPU cores (one bar per logical CPU, coloured by CCD or by core type on
  Intel hybrid), Memory composition (Kernel / App / Compressed / Cached / Free,
  plus "Other" so the bar sums to total), Swap, Thermals (CPU `temp_c` orange,
  GPU `temp_c` red), Top CPU, Top disk (live), Recent events.
- Recent events: up to 5 rows from the `events` table. Active alerts lead,
  whatever the range; then the range's events, most severe first (critical
  alert, crash, boot ended without shutdown, OOM kill, alert, risky account
  change, restart loop, failed unit, new listening port, account change,
  packages), ended alerts dimmed. Each is a glyph, a one-line
  summary and its time. A row opens Logs at that entry; an account change opens
  Security, a port Connections, a memory, drive temperature, custom or ended
  disk-space alert Explorer, an active disk-space alert Disk. With none, one quiet line ("Nothing notable in the last 24 hr").
  It reads only `events`, never the journal.
- Clicking a card, or a chart panel's arrow, opens its detail sheet.

### 6.2 Processes
- Header cards: CPU USAGE (user/sys split, peak), CORES, LOAD AVERAGE, CPU
  TEMPERATURE; each opens its detail sheet.
- Table, from socket `processes` every refresh (the full table). Columns,
  chosen from a Columns menu and remembered: PID, Process (its card, see
  `app_icon`), Command, Path, Memory
  (RSS, shared pages counted in full), Mem % (two decimals below 1%, "<0.01%"
  below that), Virtual, CPU % (of one core), CPU time, Threads, FDs, Read/s,
  Write/s, Net ↓, Net ↑, User, State, Nice, Priority, Started, PPID.
  Default sort Memory descending; the whole header cell sorts. Search filter;
  Hierarchy toggle (tree by ppid, flattened into rows); selection kept by
  pid + start time across re-sorts.
- Inspector (resizable, collapsible), top to bottom: name and PID; what the
  program is; **Why it's running** (below); Ask about this and What it did;
  **Pause or slow down**; details (user, start time, state, command line);
  **Listening on** and **Open files** (below); range picker; charts Memory, CPU, File
  descriptors, Disk I/O from `proc_points` / `proc_rollup_1m`, sharing a
  cursor. Earlier runs of the same command (same name and command line,
  started before this one) are summed and drawn as dashed lines on the
  Memory, CPU and FD charts.
- **Pause or slow down** (in the row's menu above End, and in the inspector
  after Why it's running): Pause / Continue and "Give it less of the
  processor" / "Back to normal". Both act on the program's own unit in the
  user's service manager over the session bus (`FreezeUnit`, `ThawUnit`,
  `SetUnitProperties` with `CPUWeight` 20), never on a system unit, so no
  password is asked. Rules in `data/calm.rs`.
  - A unit is paused whole, so the question names what it holds: the processes
    the program started, or each name when it is a terminal or a mixed group.
    Slowing asks nothing. PID, start time, unit and rules are checked again
    right before.
  - Refused with the reason, and whenever it can't be told: anything outside
    `app.slice` and `background.slice`; what other units need or a socket
    starts; services tied to a session target; helpers with a bus name and no
    app in the menu; a group holding another user's process, sysman, what
    sysman was started from, a screen locker or password prompt (`libpam`,
    `libpolkit-agent-1`), a panel (`layer-shell`), a display, sound, keyring or
    bus socket, a keyboard or mouse device, or a bus name the desktop calls.
    A list of known desktop programs comes last.
  - An app with a slice of its own is weighed on that slice, since a weight
    counts only among neighbours. The share it had before is noted in
    `$XDG_RUNTIME_DIR/sysman-weights.json`.
  - The mark (a badge with the way back in the list, a line above it, and the
    inspector) is read from the cgroups at every refresh and confirmed by the
    unit's `FreezerState` and `CPUWeight`, so it also shows what was done with
    `systemctl` or before sysman was closed.
  - A service with a watchdog is not paused: before systemd 259 that would end it.
  - End on a paused program continues it first. systemd 256 and newer neither
    stops nor restarts a paused unit, so Stop and Restart continue it too, and
    one left paused can hold up the log out. In Services as well: a paused unit of
    the user's own is continued first; for a system unit, or one paused with its
    slice, the answer is that it is paused.
- The toolbar can show a recorded moment instead, with how each row changed
  (`processes/past.rs`). Nothing there can be ended, paused or slowed.
- **Why it's running**: one plain sentence naming the cause of the selected
  running process, the chain that leads to it, and what ending it would do.
  Worked out only for the selected process, once per selection (pid + start
  time), never per row and never stored. Facts only: every cause names its
  evidence, and what cannot be known is said ("sysman can't tell why: …").
  - *Cause* from `/proc/<pid>/cgroup` (any user may read it) and the parent
    chain, classified by a pure function in `data/why.rs`. The cgroup comes
    first because an orphan is re-parented to PID 1 or a subreaper, so the
    parent chain alone misleads. Kinds and their sentences:

    | Kind | Evidence | Sentence |
    | --- | --- | --- |
    | System or user service | `….service` in the cgroup; unit `UnitFileState`, `WantedBy` | "System service *OpenSSH Daemon* (sshd.service), enabled at boot." |
    | Socket-activated | unit `TriggeredBy` a `.socket` | "Started when something connected to port 631 (cups.socket)." |
    | Timer | `TriggeredBy` a `.timer`; the timer's `LastTriggerUSec`, `NextElapseUSecRealtime` | "Started by the timer man-db.timer at 03:00; next run 03:00 tomorrow." |
    | D-Bus activated | unit `BusName` and nothing wants it | "Started on demand for org.freedesktop.UDisks2." |
    | Login autostart | `app-…@autostart.service`, unit `SourcePath` | "Starts when you log in, from ~/.config/autostart/x.desktop." |
    | App | `app-…<desktop id>….scope`, name from the `.desktop` file | "You opened *Firefox* at 09:12." |
    | Terminal | the parent chain reaches a terminal or shell | "Run in a terminal: kitty → zsh → cargo." |
    | Orphan | parent is PID 1 or a subreaper, cgroup not its own unit, and its session leader (`stat` field 6) no longer runs | "Started by a terminal or script that has since exited." |
    | Login session | `session-N.scope`; logind `Type`, `Remote`, `RemoteHost` | "Part of mahfuz's remote login from 192.168.1.5." |
    | Container | `docker-<id>`, `libpod-<id>`, `kubepods`, `machine.slice` | "Runs in a Docker container, 3f2a9c1b7d4e." (its name when readable) |
    | Flatpak or Snap | `app-flatpak-<id>-…`, `snap.<name>.…` | "Flatpak app com.discordapp.Discord." |
    | Cron | the parent chain passes `crond` or `cron` | "Started by cron." |
    | Kernel | pid 2 or ppid 2 | "Part of the Linux kernel; it can't be ended." |
    | Unknown | none match | "sysman can't tell why: <reason>." |

    cgroup v1 hybrids use the `name=systemd` line; without systemd the
    parent chain alone gives the answer. Terminal multiplexers (tmux,
    screen) are named only on an exact `comm` match. One fact line is added
    under the sentence when it holds: the program file was replaced or
    removed since it started (`/proc/<pid>/exe` ends in " (deleted)"), "Running
    an older copy of this program; restart it to use the installed one."
  - *Details* for the selected process only: unit properties over D-Bus
    (system bus for system units, session bus for user units), the logind
    session, the `.desktop` name, the container name (podman's
    `containers.json`, Docker's API when its socket is reachable). Two
    passes run side by side: if D-Bus has not answered within 150 ms, the
    sentence from the cgroup shows with a "Looking up details…" line;
    details fill in when D-Bus answers, and a line says so if it does not.
  - *Layout*: the sentence; the chain, at most four lines, cause on top and
    the process last (`multi-user.target` → `sshd.service · restarted 0
    times` → `sshd 812`), ellipsised with the full text on hover; **If you
    end it** ("systemd starts it again", "it comes back at the next login",
    "it starts again on the next connection"), left out when it cannot be
    known and once the process has exited; actions; **How sysman knows**
    (cgroup path, unit file, `WantedBy`/`TriggeredBy`), folded by default and
    remembered. The restart count is the unit's `NRestarts`. "If you end it"
    follows the unit's `Restart=` and whether the process is its `MainPID`:
    ending a process that is not the main one restarts nothing, and SIGTERM
    counts as a clean exit to `on-failure` while SIGKILL does not.
  - *Actions*: Stop, Restart and Disable for a unit (system units through
    polkit, user units only when they are this user's), each confirmed, through
    the systemctl runner Settings uses; "Logs for this unit" opens Logs with
    `unit:<name>`; for containers the command to copy, never run.
- **Listening on**: the selected process's listening TCP sockets and bound
  UDP sockets, each "this machine only" (loopback) or, by its bound address,
  "reachable from the network" (TCP) or "can receive from the network" (UDP,
  never called a service: clients' DNS and QUIC sockets are bound too);
  sockets that read the same are listed once. From the daemon's `listeners`
  socket request (DESIGN.md, "Privileged helper"), once per selection. For
  another user's process with no sockets matched while `holders_error` is set,
  one line gives the reason with the "Enable…" hint. Hidden when it has none.
- **Open files**: what the selected process has open, folded at first and read
  when it is opened: files and folders, deleted files that still take space,
  devices, connections (a count, with the way to them on Network), loaded
  libraries, pipes and memory. A long list gets a filter. "Look again" repeats
  it; nothing repeats it by itself.
- The search field also takes exactly `port:<n>`: the table lists every
  process, `listeners` is asked once typing pauses, and one line under the
  field names the holder, which is selected (a process other than PID 1 or a
  user `systemd`); else the socket unit holding it and the service it starts
  on the next connection, the owner when the holder cannot be read, the
  kernel, or "Nothing is listening on port N."
- Context menu: Ask about this; What it did; Copy name/PID/command line/path; Pause and Give it less of the processor; End process (SIGTERM) and Force end
  (SIGKILL), each confirmed, the confirmation warning when the process will
  come back; disabled for other users' processes.
- Values the collector may not read (other users' I/O and FDs) show "–" with a
  "not permitted" tooltip, never 0.

### 6.3 GPU
- Device picker when there is more than one GPU.
- Cards: GPU % (green by level), POWER, VRAM, TEMPERATURE, CLOCK, VIDEO
  (encode/decode or `video_busy_pct`).
- Panels: utilisation (green area), VRAM used, power with the power-limit rule.
- Rail: Device (name, driver, backend, PCIe current/max, power limit, fan,
  power state, clock states as residency bars of the performance states seen
  since the screen opened, throttle reasons as capsules); By
  category, classified from a small name list (ollama, llama, python with torch,
  compositors, media tools); Processes on this GPU (name,
  util, VRAM).

### 6.4 Energy
- With a system battery: cards charge, runtime estimate from `energy_wh / power_w`,
  draw, battery temperature when reported, health from
  `energy_full / energy_full_design`, cycles and the processor's time asleep
  (`deep_idle_pct`, with `package_c10_pct` as the second line "Whole processor"); a flow
  diagram charger → battery → system → top consumers; charge over time. The screen's
  brightness is a row of Electrical, under Power, so the two small lines read together.
- Without one: cards CPU POWER (from RAPL; else why not), GPU POWER per
  device and TOTAL MEASURED; the flow diagram from "AC" to CPU/GPU to top consumers (consumer
  share = CPU share, labelled as such); power by component and total over time.
  Time asleep and brightness are left to Explorer there.
- Whole computer, last on both pages and only where `/platform/power_w` has a reading or
  history in the range: watts now with their source in words ("Measured by the computer",
  "From the battery, while unplugged", "As the firmware reports it") and over time. It is never
  summed with the parts. Plugged in with only the battery as source, the history stays and
  "Measured only on battery" stands where the value was.
- Rail: Accessories (`scope == Device` supplies: mice, headsets); health and
  electrical readings.

### 6.5 Network
Header with the Network · Connections switch over "Primary: <iface> · Router
<gateway>"; big DOWNLOAD/UPLOAD; range picker, on a second line in a narrow
window; throughput chart; session totals; "Is it slow, and where?" and "What used the
network" beside "Who it talked to" (both below); Adapters (glyph, name, Primary/Connected/No
address capsules, IPv4/IPv6, MAC, rates, Wi-Fi signal; the chevron expands MTU,
link speed, packets, errors, drops, state and the adapter's own chart, whose
arrow opens its detail sheet); rail (below).

**Rail** (`screens/network/rail.rs`), what a person asks first at the top:

- **Your connection**: one sentence that says how the computer is connected and at
  what link speed, and nothing about how good that is. Then IPv4 and IPv6 address
  with a copy button, adapter, Wi-Fi signal, every default route with the preferred
  one first, DNS servers, host name and each VPN or tunnel that is up. A tunnel is
  known by what the kernel says it is, not by its name. The router comes from the
  kernel's route tables when the collector is silent; addresses are then its last
  ones and the card says so, or that they are not known.
- **Data used**: received and sent today, from local midnight, and in the last 7
  days. Summed from the recorded rates minute by minute, over the adapters where
  bytes leave the computer: what a VPN, bridge, bond or VLAN counts is counted
  again below it. Read when the page opens and every 5 minutes. A period without
  readings is a dash and "not recorded", never 0; "since" says when the history
  begins later than the period.
- **Open to the network**: TCP ports that another device can reach, with program
  and registered port name, six at most and then "N more". Left out are ports only
  this machine reaches, those on the addresses of its own containers and virtual
  machines, and UDP, for the reason given under Connections. A row opens its port
  in Connections, Listening, and "N more" the list of them. The collector is asked
  when the page opens and every 30 s, never while paused. It is information: no
  colour, no verdict, and one line that a firewall may still block them.
- **TCP and sockets**: connections, segments and retransmits with their chart, and
  the numbers of sockets in use. Each half has an arrow to its detail sheet.
- In a narrow window the rail follows the main column in the same scroll.

**Is it slow, and where?** (`screens/network/health.rs`) follows the way out:
this computer, its router, the internet, then what went wrong over the chosen
range. Each chart has one line on what is normal, and a state word only where the
data supports one.

- **Delay to your router**: one unprivileged ping a second from the app, only
  while the page is open and not paused. The socket is tied to the router's
  adapter, looks no route up and has a time to live of one hop, so nothing beyond
  the local network is reached. The router comes from the kernel's route tables,
  IPv6 too; a gateway on a VPN, dial-up or mobile adapter is not asked. Judged
  from 20 pings on: over 20 ms by cable or 50 ms on Wi-Fi is "Slow", one in ten
  without an answer is said. A router that never answers is "No answer" and
  nothing more, unless the kernel cannot find its address on the network.
- **Delay to the internet**: the middle of the round trips TCP measured on open
  connections to public addresses that moved data within the last minute, asked of
  the daemon every 5 s at most. Nothing is sent, and no verdict is given, since it
  depends on how far the servers are.
- These two are not recorded, so they show the last 5 minutes and not the range.
- **Lost and sent again**: retransmits as a share of segments sent, over at least
  a minute and 100 segments a point; no verdict below 1,000 segments. Loopback
  counts in, as the kernel has one counter.
- **Failed connections**: never opened, cut off by a reset, and turned away by a
  busy service here, the last only when there were any. The counts are summed from
  averages, so they carry a `~`.
- **Cable and Wi-Fi errors**: what the adapters' error counters gained. Bridges and
  VPNs are left out. A counter that restarts, and a time without readings, add
  nothing. Dropped packets are not shown: a healthy adapter drops what it
  does not know.
- **Marks** where a link went down, on all three: from the kernel's and
  `wpa_supplicant`'s lines in the journal, with the reason in words, and from
  `link_drops` where the journal says nothing. Drops around a sleep are left out.
  The journal is read newest first, at most 20,000 lines or 3 s, and the line under
  the charts says when that was not all or not permitted.

**What used the network** and **Who it talked to** (`screens/network/usage.rs`) sum
what sysmand recorded of the connections over the page's range. They stand side by
side, or one under the other where the column is narrow.

- Programs: card, name, a bar for its share of all traffic in the colours of
  download and upload, received, sent, and the rate now. The order is by bytes over
  the range, never by the rate. The rate needs the helper; without it a small hint
  takes its place and the rest stays. A past range has no rate.
- A program that moves something and is not on record yet takes one of the last
  places, three at most, as the collector writes only every minute or two.
- The other side: the network's owner where a table of owners is there, all its
  addresses together, else the address. One that is not on the internet says
  "Local network" or "VPN or provider's network". "Mostly by" is the program that
  moved most with it. Nothing asks DNS.
- Eight rows each, then "N more in Connections". A row opens Connections with that
  program, owner or address searched for, over the same time; less than an hour is
  marked in the hour around it (`context::talked`).
- Bytes of UDP are not counted by the kernel: a dash, never a zero, and one line
  says so. Records that begin within the range say since when.
- Without records (off, none yet, none in the range, an older collector, not
  readable) the state is the one Connections shows (`connections/records.rs`). With
  the helper the programs that move something now are still listed beside it.
- Read off the UI thread when the range changes, then once a minute, and for longer
  ranges less often: every 5 minutes for a day, half an hour for a week. Another
  range stops a reading that still runs.

**Connections** (`screens/connections/`) answers which program talks to whom.
The daemon is asked only while the view shows, at the user's refresh interval
and never sooner than the last answer took. sysmand also records them, unless
that is turned off, and a past range reads those records in the same list.

- Header line: connections, incoming, TCP ports listening, how many of those
  the network can reach, and the rates of all. A bound UDP port is as often a
  client's as a service's, so it is not counted as listening.
- Talking: program, then remote address, then connection, or flat. A group of
  one is shown as its connection. Columns: App, Remote, Down, Up, Total,
  Direction, State, User, Round trip, Resent, Open for. A new row is tinted
  and a closed one stays dimmed for one reading.
- Listening: a row for each port and program, whatever number of sockets it
  has, with how far it can be reached and who is connected now.
- Left pane: direction, state and user, or reach and protocol, with counts.
  Connections within this machine are hidden, with their number beside the
  switch that shows them. The search field takes a word, an address, or
  `app:`, `user:`, `unit:`, `port:`, `address:`, `state:`, `direction:` and
  `protocol:`, and `owner:` with a table of network owners.
- A program that cannot be named shows its service, else "Unknown program",
  and one line above the table says why. A connection that winds down keeps the program it
  had, which the kernel no longer tells.
- "Open for" has a plus, or "over" in the inspector, for what was open before
  the first reading. UDP bytes are not counted by the kernel and show a dash.
- Inspector: remote address with "Look up name", which asks DNS only when
  clicked; facts; rates since the page opened; why the program runs; links to
  its process and logs; its other connections. It stays when the
  connection closes. Nothing here closes a connection.
- An older daemon, no daemon, no match and a list cut at 5,000 each say so.
- Looking back: Now, 1 hr, 6 hr, 24 hr, 7 day or All. Search, filters, grouping
  and the selected program or address stay. A line is what one program did with
  one port of one address: Received, Sent, Total, Connections, Failed, First,
  Last. State, delay and rates are not recorded, so they have no column. The
  daemon is not asked meanwhile and need not run.
- Traffic over time is stacked by program: the five busiest and grey for the
  rest. Dragging narrows the list and the totals and keeps the chart; the time
  is then a chip in the search field. A double-click clears it.
- "New" marks the first contact of a known program with an address it connected
  to: a grey word, a dot over the chart and a filter, never an alarm. It is
  said only when the records begin before the shown time; when a connection
  without a program or a sum of further addresses may have been an earlier one,
  the inspector says it is not certain.
- Records are by the minute for a day and by the hour after that. The status bar
  says how far back they go and what they miss. Of more than 20,000 lines
  the largest are listed, and a filter then reads all of them.
- Network owner: the name of the network an internet address is in, from a file
  chosen in Settings, or `network-owners.tsv.gz` in the user's or a system's
  `sysman` data folder. The format is that of iptoasn.com's
  `ip2asn-combined.tsv.gz` (public domain). sysman downloads nothing, reads the
  file only while the view is open (about 10 MB of memory), and does not use its
  country column. Without a file there is no such column, and the inspector
  offers to choose one.

### 6.6 Disk, Disk Map, Find and Free Up Space
- Disk: device picker; cards READ, WRITE, IOPS, FREE SPACE; panels Throughput,
  Operations and latency (await, busy % with 60/90 tint, queue depth); Devices
  list (model, serial, firmware, state). Rail: Health (NVMe temperature from
  hwmon, controller state, btrfs error counters and missing devices; SMART
  health through the privileged helper), Free space per filesystem with the
  used-space chart, Top disk processes (other users' I/O through the helper).
- **In use by**: the programs that use the filesystem selected under Free space,
  each leading to Processes. For a drive that can be taken out it is the first
  panel and is asked at once; for others it is folded after Free space. A list
  from which programs are missing says "At least", never "No program".
- **Deleted files that still take space**: looked for from Free space. From
  500 MB (`WORTH_TELLING`) it is a panel with the programs that hold them; below
  that, one line. An update leaves up to a few hundred MB of old libraries in
  running programs, which explain no full disk. It never offers to end a program.
- **Who uses a file or folder**: a path that is typed or picked, and "Who uses
  this…" for the item selected in Disk Map or Find.
- Overview / Disk Map / Find / Free Up Space view switch, first in the header of
  each.
- **Free Up Space**: what can be cleared, by what losing it means: Comes back by
  itself, You only lose the past, Look first. It looks only when it is opened.
  Nothing is ticked in advance and there is no "clean all". Only what would break
  the system has no box; what sysman can't judge has one, with its warning in the
  row, and counts as "Your decision", never as something that comes back.
- Its review lists the steps in their order, then asks one question for "your
  decision" and one for "deleted for good", which is also asked before the Trash is
  emptied and then names all that is in it. A yes needs its own button, which
  works only a second after the whole list was on the screen and never stands
  where the last one did. Enter is never a yes, and no button has the focus by
  itself.
- A clearing goes on when the page is left; every list with boxes shows it in the
  line at its foot. Closing the window asks first. The result is what was
  measured. What the Trash refused is told with the reason, to be tried again or
  deleted for good, each in a new review.
- Disk Map marks what comes back and has boxes too, once Free Up Space has looked;
  it never starts a look. A folder with a warning gets its box when it is
  selected, because its warning stands in the line below.
- Disk Map: an in-app scanner (background threads, `openat`/`statx`, stays on
  one filesystem, skips unreadable directories and counts them). Views Map /
  Blocks / Largest / Oldest / Kinds; the last one used is kept.
- One bar under the header: in this scan, not in this scan, free. The reason for
  the middle part names only what is known: other mounts of the same disk,
  snapshots, folders that could not be read. "About this scan" has the rest.
- **Map**: the open folder as a list and, right of it, as bubbles
  (`charts/bubbles.rs`), area by size. A row and its bubble are pointed at and
  selected together. A bubble or list icon has the colour of the kind that fills
  more than half of the item, and none when no kind does. What is too small (under
  0.2 %, or past the 24 largest) is one bubble and one row, "N smaller items",
  which opens as a folder does, with a bubble and a row for each of them. The map
  opens at the first folder that has more than one thing in it.
- Opening a folder grows its bubble to the whole and going up shrinks it back,
  from where it is when turned round midway; nothing moves when the desktop asks
  for reduced motion. Bubbles are placed once per folder and size, and nothing
  is drawn while nothing changes.
- The path stands large over the middle of the bubbles, and of the blocks, with
  Back and Forward before it; below 960 px it is a line over the whole page.
- Ways up: a folder in the path, a press beside the bubbles, Escape, Backspace or
  Left. The mouse's side buttons, Alt+Left and Alt+Right walk the folders opened
  in Map and Blocks, and leave the page only from the first or last of them.
- Other keys: arrows move in the list, Enter or Right opens, Ctrl+C copies the path.
- A strip below has the selected item, else the open folder: size, share, items,
  kind, age, path, and Open, Show in file manager, Find in this folder, Who uses
  this…, Move to Trash (freedesktop trash spec). Below 960 px it has icons only, and the list and
  the bubbles take turns.
- While a scan runs the same page grows with it, in grey, as kinds are known at
  its end.
- **Blocks**: squarified treemap of all levels, one colour per file kind or age.
  Blocks and the three lists have the detail rail.

- **Find**: Files, or Text in files, in one folder; the home folder at first,
  another by typing, with the desktop's chooser, or from Disk Map. While nothing
  is asked it offers three searches to begin with. A name is looked for a moment
  after typing stops, text only on Enter or Find. Filters are menus that read as
  words and are tinted when on; the rare ones are under More.
- A new search empties the list before it starts, and leaving the view stops it:
  coming back shows what there was, with its time. The list does not change
  under the pointer or, while the search runs, under a selected row; "Show N
  more" brings what waits.
- Only the first 10,000 files by the sorted column are kept, and sorting by
  another then searches again. The line at the foot has the count of all that
  matched, says when a limit was reached, and opens what was not looked at.
- A line that holds a password is kept only with the password hidden, so neither
  the list nor Copy can give it.

### 6.7 Hardware
Left outline: Overview, System (DMI, kernel, distro), Processor (topology, CCDs,
caches, frequency limits), Graphics, Memory, Displays, Storage, Power, Sensors,
Network, Wi-Fi, Bluetooth, USB, Audio, PCI, Input, Security, Software. Overview cards in a two-column grid.
The panels of a part's page stand two in a row, one where that would be too narrow. PCI and USB inventories are read
by the app from `/sys/bus/{pci,usb}/devices` (names via `/usr/share/hwdata`).
Sensors: a grid of mini charts, one per hwmon chip group, hottest sensor
headline, colour from green to red by the sensor's own `max`/`crit` limits.

### 6.8 Explorer
Metric sidebar built from the `series` table, grouped by module, with friendly
names for known paths; process search over `procs` (including exited); chart
grid (up to 3 columns, or a list) with a shared cursor; Earlier/Later, go-to-time, zoom, Live;
inspector with values at the cursor and window statistics; CSV export of the
visible range. A process picked from the search, running or exited, shows one
**Why it ran** line under its name (below).

### Why it ran (recorded processes)

`procs` keeps each instance's cgroup path and parent pid, written once when
`sysmand` first records it (DESIGN.md). For a process that is no longer
running, Explorer and the Logs inspector show one sentence from that record,
classified by the same function as the live inspector, with the parent chain
rebuilt from recorded `procs` rows (the parent instance that ran at the
child's start). Unit details (trigger, restart policy) are not recorded: when
the unit still exists they are looked up now and the sentence says "as of
now"; otherwise the sentence names only the unit, app, container or session.
Rows recorded before this existed say "Not recorded (sysman was older then)".
Nothing here runs in the daemon or per tick.

### 6.9 Ask
Three views: Ask, Findings, which looks after memory, processor and graphics
over time, and Cases, the problems that were kept.

**Ask** answers "what is wrong?" from what this computer shows; nothing leaves
it unless the user sends it to an assistant. `data/cause.rs` finds the answer, off the UI thread; the view only words it.

- *Before a question*: the field; what sysman noticed (the Dashboard's items
  and the two gravest findings, four of them and a fold for the rest), else
  "All is well" in green only when everything could be read; the Dashboard's
  items are dismissed here as there, and "2 dismissed" below opens to them, also
  in Findings; questions often
  asked; "It just happened" and "What changed since yesterday?". Under the field
  one line offers to connect or add an assistant, as long as none is ready. Sent
  away once, it stays away.
- *An answer* reads from plain to exact: what is wrong in one sentence with how
  sure that is in words, why, the few lines of the log that say most, what to
  try, then a fold with how the things are connected, what was read and commands
  that only look. Each of them opens its screen. The first cause is open, a second and third are one
  sentence until asked for. An earlier answer shrinks to one line.
- *While reading*: the answer so far, marked "so far", with what is still read.
- *Nothing found* is an answer too: what was looked at, what could not be read,
  and what to try outside the computer. It is green only when all that matters
  was read. A name nothing has is said to be unknown, with questions to pick.
- *A line of the log* is somebody else's text: it is never read as the user's
  words and never becomes part of a command. When sysman does not know what it
  means it says so, with who wrote it, how often, since when and what the log
  held around that moment.
- *What to try*: a click does only what needs no administrator and harms
  nothing, starting or restarting a service of the user's own, after the usual
  question. All else is a command to copy, or words.
- *Check again* asks the same anew and says of each former cause: the sign is
  gone, still there, only the old trace is left, or it could not be checked.
- *A link* from another screen fills in the question: a service, process,
  program, disk, network card, mount, the whole computer (`Subject::Computer`),
  the user's words (`Subject::Question`), or only a moment.
- *From a notification*: its "Ask" button asks as "Ask about this" does for
  that event, at the time of it. An event that is no longer recorded opens Ask
  ready to type, with a sentence that says so.

Below sysman's own answer, never before it, the user can go on with an assistant
that is installed here ("Continue with …"). It is called "assistant", by its
name. None found is a calm sentence, not a fault. Where one only has to be
connected, "Connect" stands there and opens the same as in Settings. When it
needs a sign-in, the command for that is there to copy, with "Try again".

- *Before sending* says who gets it, what is sent and what the assistant can do:
  it looks around by itself and asks before it changes something or opens a file
  with keys or passwords. For Codex and Gemini it says instead that they can read
  such files without asking. With it stands the whole first message to read and change. Nothing starts before "Send
  to …", also not when it is started again.
- *The talk* is one list of rows, `ask/page.rs`. What the user writes stands in a
  bubble on the right. What answers it has the full width and no bubble, below the
  mark, the name and the time of who says it. Steps, answered cards and sysman's own
  notes are quiet lines that share one card while they follow each other, closed
  until asked for. Below a finished answer a button copies it as it was written.
  What a stop brings back unsent stands in the field again.
- *An answer* is drawn as the Markdown it is by `widgets/prose`, block by block, so that
  only what is in sight is laid out and only the last block is read again as it grows.
  It loads nothing: a picture is its text and its address, HTML is shown as text. Only
  addresses with http or https open, on a click, and the pointer shows where they lead.
  What the user, a program or a log wrote is never read as Markdown. All of it, and
  sysman's own answers, can be selected as one text, also over several turns, as far as
  they are drawn; a click that only ends a selection opens nothing. "Copy conversation" in
  its menu takes the whole of it from what is kept, as Markdown with names and times.
- *While it is written* text comes in at a steady pace, `ask/flow.rs`, at most half a
  second behind; with less motion, at a stop and at the end all of it is there at once.
  What is begun, such as bold text or a block of code, is drawn as what it will be. A
  paragraph with a selection in it waits where more would take the selection away. The
  page goes along only while the user is at its end; else "Newest" leads there. Nothing
  is drawn again once all is shown.
- *Files and screenshots* can be added to any question. sysman answers only the
  words; the files wait at the field and are in the first message once the user
  continues with an assistant. With none ready, the first click on the clip says
  that only an assistant looks at files. The history keeps their names. They come from the desktop's own windows, a
  paste or a drop, are read once off the UI thread, and wait as tiles in
  `ask/tray.rs`; nothing is sent by adding. A tile opens the same bytes that are
  sent: the picture, or the text with its passwords taken out. What sysman can't
  do is said once for each kind. A picture for an assistant that can't look at it
  is marked and stays until the user takes it out. What is refused says why.
  "Send" waits while one is read. A sent message keeps its tiles; what a stop
  brings back returns to the field with its files. Tests and made-up scenes never
  ask the real desktop.
- *A card* asks one thing, others wait behind it. Reading has none; its steps
  are the quiet lines. A change gets one, and so does what can't be told. One for
  a file with keys or passwords is orange and says what it reads. One for what
  can't be undone or ends the session is red, says what it does and offers no
  lasting yes. The buttons are "No", the assistant's own wider ways ("Always
  allow…", where it offers any) and "Allow once". All of a command is shown,
  wrapped; the card scrolls inside and its buttons stay. After a yes the
  assistant does it itself, and for administrator rights the desktop's own window
  asks for the password.
- *An end* says why, what may still run and what can be done now. A new question
  or closing the window asks first while a card waits or a command runs. Another
  tab does not end the talk: `ask/assistant.rs` holds it, and the screen depends
  on nothing around it.

*Earlier conversations* are in a sidebar on the left, `ask/history.rs`, in the
tab and in the small window, where it starts closed and lies over the talk until
one is chosen. From the top: a "New question" button (the toolbar has it only while
the sidebar is closed), a search in titles and all texts, then the conversations under
Pinned, Today, Yesterday, Previous 7 days and Older. Each has the card of the assistant
that was asked last, or sysman's own, in the middle of its height, its title on up to two
lines, and below it how it stands and when: "Working…", "Waiting for you" in orange while a card is open, "Answered"
or "Stopped". The first two come from the running assistant, the others from the file:
`Ask::unfinished` says whether the assistant was cut off, and in a file of before it, who
spoke last. The one shown has a ground, the one under the pointer a weaker one, and the
one with the keys a ring. Rename, Pin to top or Unpin, Copy conversation and Delete are in a
menu: an upright "⋮" at the right edge of these three, whose room every entry keeps; a right
click; or, for renaming and deleting, F2 and Delete. `pinned` is in the conversation's file; a pinned
one does not go after 30 days, and goes last when there are too many. Files are read off
the UI thread. When no history is kept, or a file can't be read, a line at the foot
says so. "/" and Ctrl+F still go to the question, not to this search.

**Cases** lists the problems kept in `data/cases.rs`, one file each, newest first,
with what helped and how it ended; the sidebar shows one whole. "Keep as a case"
under an answer stores its signs and evidence. When an answer has the signs of an
older case, "Seen before" stands above the causes and opens it. A case that
changed meanwhile is read again and never overwritten, and what was typed stays
in its field. A file that cannot be read is listed as such and left as it is.

**Findings**: "What's happening" lists the same items as the Dashboard's line, and says
under them what was checked and what could not be. Then callouts from rules over recent history: swap climbing,
sustained high CPU process, memory growth (from `proc_rollup_1m` slope),
thermal throttling (GPU throttle reasons). Memory pressure and out-of-memory
kills are judged only by that list.
Pressure events chart (last 2 h). Top consumers over 1h/6h/24h/7d from
`proc_rollup_1m`, grouped by command: average or peak memory, CPU or disk I/O.
Network shows what moves now, as it is not kept for each process.

### 6.10 Groups
A view of Processes. User-defined groups of processes matched by command name;
combined memory and CPU over time from `proc_points`. Suggested groups from
systemd cgroups (app-*.scope, services) shown as one-click presets. Stored in
`$XDG_CONFIG_HOME/sysman/groups.toml`.

### Run and Measure
A view of Processes (`screens/measure/`, engine in `data/measure/`): it runs a
command as the user and says how long it took and what it and everything it
started used, beside earlier runs.

- A command starts only with its button, Enter in a command of one line, or
  Ctrl+Enter. A link, the palette, the assistant, an example and an earlier run
  can open the page or fill in the fields, never start it. In a command of
  several lines Enter writes another line.
- Before: `advice` says what will probably fail. While it runs, the running part
  takes the place of the fields, and the keys go to the page, so that a second
  Enter neither stops nor repeats it. "Stop" asks; "Stop Now" comes after two
  seconds.
- After: the time is the one large number, the middle of several runs. A number
  that could not be read is "Not measured" with the reason, never 0. A
  difference within the spread of the runs is "About the same".
- `Desk` holds the command, not the page: it goes on while another page is open.
  Closing the window asks once.
- What was measured is kept for the user alone. A password is taken out of the
  command first, and such a run can't be filled in again.

### 6.11 Logs
One place to read, filter and diagnose what the system logged: the systemd
journal (kernel, hardware, services, apps, scheduled jobs, sign-ins, boot and
power, crashes), the package manager's history and the log files that programs write, on one timeline, next to
what sysman recorded at the same moment. Reading and the index live in
`crates/journal` (DESIGN.md, "Logs and events"); the screen is
`screens/logs/`, its index `data/logs.rs`.

**Layout** (left to right): sources sidebar, main column, inspector.

- *Sources sidebar* (resizable, collapsible): categories with entry counts for
  the current scope (All, Kernel, Hardware, Services, Apps, Scheduled,
  Sign-ins, Boot & power, Crashes, Packages); a **boot timeline**
  (current boot on top; each boot with start → end, duration, suspended spans,
  "Clean shutdown" or "Ended without shutdown" in red, a one-line tally of
  crashes, failed units and OOM kills; the off time between boots drawn as a
  gap, "Ended without shutdown · next boot 93 s later"); saved filters (a name plus a query
  string, stored in `ui.toml`); programs' log files, read only when asked for.
- *Main column*, top to bottom:
  1. Toolbar: Logs · Security switch, sidebar toggle, search field (free text
     plus tokens, below), priority segmented control (All, Notice+, Warning+,
     Errors), range picker (5 min … 7 day, "This boot", or the boot picked in
     the sidebar), Follow toggle (live tail, on only when the scope reaches
     now).
  2. **Worth a look**: one row of finding cards for the scope (below), most
     severe first, at most two rows; each card is a title, one line of
     evidence and a count. Clicking one narrows the list to its entries,
     grouped under the finding, with "what sysman recorded" charts above the
     group. Collapsible; remembered. A card is dismissed with the button in its
     corner until the same thing happens again, when a card holds only what is
     new, or for good with "Never show this again" in its menu. That takes it
     out of these cards and their count only: the lines, the timeline, the
     lanes and the report still have it. "N dismissed" beside the title shows
     the dismissed cards, in grey, each with "Show again"; with all of them
     dismissed the title says so, and not that nothing was found.
  3. **Timeline strip**: entries per bucket stacked by priority, the same
     buckets as the list's scope; drag across it to narrow the range,
     double-click to clear. Its expand arrow opens the **lanes view** in
     place: one lane per category with event marks, CPU use and CPU
     temperature from history drawn behind the lanes, boot starts and ends as
     rules (boots that ended without shutdown in red). Marks are at least 3 px wide and the
     nearest mark within 6 px is the one hovered.
  4. **Log list**: virtualised, one dense row per entry (time, priority mark,
     source, message in monospace, ellipsised). Identical consecutive
     messages from the same source fold into one row with a "×N" pill. A
     boot boundary is a full-width divider row; a boot that ended without
     shutdown says so on its divider in red. A column with the time since the
     row above is off until its button turns it on; "Measure from here" in a
     row's menu counts from that row instead. Within a boot the times come from
     the boot's own clock, so setting the clock does not change them; across
     boots, and for packages, they come from the computer's clock and say
     "clock".
     Shift+click and Shift+arrows select a range, Ctrl+click and `m` one row
     more, Ctrl+A all the filter shows; a plain click is one row again. A
     folded row counts as all its lines. The selection is ranges of rows, not
     a list of them, so selecting two million costs nothing; new lines do not
     disturb it and another filter drops it.
- *Similar messages* (Lines · Similar, over the list): messages that differ
  only in their numbers, names and paths as one row, the parts that differ
  dimmed, with a count, bars over the range, the source and the first and last
  time. Read newest first, for the filter and range on screen, once, with
  progress and Cancel; "Read again" when more has come in. What is of more
  kinds than are told apart is counted as "Everything else". A click opens the
  lines with a filter chip, and a bar above them leads back; Only and Hide are
  in the row's menu. **New since…** the previous boot, yesterday, the last
  package update or a chosen time sets the range and lists only the kinds of
  warnings and errors that the journal before it does not have, each under the
  package change it was first seen after. It always says what it compared with
  and, where that may have lost some, that the list may not be complete.
- *Copy and save* (the button beside the inspector's, a row's menu, the
  inspector of several rows): what is selected, else all the list shows, as
  text, JSON lines or CSV. Recognised passwords and keys leave as `***`. A
  save goes on in the background, with its progress and Cancel in the status
  bar, and leaves either the whole file or none.
- *Report* (of an entry, a selection, what the list shows, or a finding, from
  the same places and the finding's header): Markdown with the exact times and
  their offset, the boot, the computer and its system, the filter, findings,
  what sysman recorded and the lines, 250 from each end and never more than an
  issue tracker takes. It is read in a preview first. "Hide names" is on: each
  person, computer, address and network card gets a stand-in (`user1`,
  `host1`, `ip1`, `mac1`), the same one throughout (`data/logs/names.rs`);
  loopback addresses and system accounts stay.
- *Bookmarks* (`b`, a row's menu, the inspector): the entry's text, at most
  1,000 characters, and a note, kept in `bookmarks.toml` beside `ui.toml`, so
  they outlive the journal. A bookmarked row has a mark at its end. The list,
  behind the toolbar's button, is in order of time and holds those whose entry
  is gone, too, saying so; a click goes to the entry or to its moment.
  "Timeline" is the list as Markdown, through the same preview as a report. A
  file that cannot be read is never written over.
- *Inspector* (resizable, collapsible, shown only for a selection, like the
  process inspector): the finding the entry belongs to, if any; priority,
  source and time; the full message (multi-line, selectable); the time to the
  microsecond, with when it was sent if that differs by over 1 ms, and since
  the boot; the unit's state now, which leads to it in Services;
  **Around this entry** — the nearest 6 each way, or ±2 s, ±10 s or ±1 min (60
  entries and 2 s of reading at most each way), each with its offset, no filter
  applied, the same unit in bold; **Explanation** — the message catalog's text;
  **This run** and **This session** — start, end, how it ended, entries and
  worst level, with a button that filters to it, and the unit's other runs;
  **What sysman recorded** — CPU, memory and CPU temperature around the entry
  from history (±10 min, the entry's time as a rule), plus the process's own
  memory history when the entry names a pid sysman recorded (crashes, OOM
  victims) and its **Why it ran** line (below); "Open in Explorer at HH:MM"; every journal field as a
  key/value list. A block with nothing to say is absent. Actions: Copy (entry as text), Copy fields (JSON), Show
  backtrace (crashes: the stack trace from the coredump's MESSAGE, else
  `coredumpctl info <pid>` output, in a sheet), Restart unit (failed units,
  through the same systemctl runner Settings uses, confirmed first).

**Query tokens** (also what saved filters store). `-` before any token or
word excludes. Repeats of one key OR, different keys AND, every exclusion
applies, and excluding never hides an entry that lacks the field.

| Token | Matches |
| --- | --- |
| `unit:` | the unit an entry is about, `.service` optional, or its display source; a manager's lines about a unit and its core dumps count as the unit's |
| `source:` `cat:` `boot:` | syslog identifier; category key; `0`, `-1`, … or a boot id |
| `prio:` | a level name or number, meaning that level and more severe |
| `user:` | name or number: who ran the process, or who signed in, so work through `sudo` counts for both |
| `group:` | name or number: the process's group, or a group either user belongs to |
| `exe:` `app:` | a whole path or the name at its end; the command name (the kernel keeps 15 bytes) |
| `file:` | a log file by its whole path, or `journal`; it can't be excluded |
| `pid:` `session:` `run:` | the process that wrote an entry or the one it is about; audit session; invocation id, 8 or more digits |
| `since:` `until:` | `1h`, `2026-10-15`, `"2026-10-15 20:00"`, or a timestamp with its offset |
| `around:` | the same times, 5 minutes each way, or `around:1h~10s` |
| `FIELD=value` | any journal field in upper case, exactly |
| `word` `"a phrase"` `/regex/` `/regex/i` | the message, up to 64 kB; words in any case; all must match |

`\"` and `\\` work inside quotes, and a quoted word is always text. What looks
like a token but is not one (`usr:x`, a value that does not parse, a bad
regex, a name no account has) filters nothing or matches nothing, is never
searched for as text, and is explained in a line under the search field.
`UNIT` and its like are believed only from PID 1, a user manager or
systemd-coredump, since any program can send them. Names are looked up through
the system's account database, directory servers included, off the UI thread;
numbers need no account. `Query::to_text` writes a query back as text.

**Findings** (rules in `crates/journal`, not guesses): crash (coredump entry;
"Second Hyprland crash this boot" when repeated), OOM kill (kernel or
systemd-oomd), failed unit, restart loop (≥3 restarts of a unit within
5 min), boot ended without shutdown (no logind shutdown message and no PID 1
"multi-user.target stopped" in the boot's final stretch; "confirmed" when
the next boot finds the journal uncleanly closed or the CPU reports a reset
reason, "ended while suspended" when the last event was a suspend; never
judged from the user's own journal alone, nor for boots whose start was
vacuumed; never called a power loss unless a reset reason says so; evidence:
sysman's last readings before the end), thermal throttling (kernel throttle
lines, counted; AMD CPUs log none), hardware errors (warning or worse: MCE,
PCIe AER, EDAC, GPU faults such as NVIDIA Xid, amdgpu ring timeouts and
i915/xe hangs, NVMe, ATA and block I/O errors, USB disconnect storms;
corrected errors rank below uncorrected ones), crashes also from kernel
segfault lines where systemd-coredump isn't installed, failed sign-ins (3
wrong passwords within 10 min for one account from one address, or typed on
this machine; names that are no account here count together per address; past
256 sources the rest share one finding; cards fold those over the network into
one), a sign-in from an address after 3 or more wrong passwords with no gap
over an hour (a refused key is not a wrong password), package changes (a transaction's upgraded packages; flagged
when a finding follows within the same boot).

**Scale.** A scan builds a compact index of the scope on the background
executor, showing progress: 40 bytes an entry (time, priority, category bits,
pid, interned source) plus one shared record per distinct origin (users,
session, executable, command, unit, run). It keeps the newest 2 M entries, about
80 MB; the names of entries dropped to stay within that go with them, so memory
does not follow the journal's size. Filters, counts, the strip and top values
are computed from the index, and messages are read only for visible rows (by
seeking). Text, patterns and `FIELD=value` stream through the journal, which
itself picks out a field that must match, and go on with the entries added
while following. The default scope is This boot (about
100 k entries here); 7 days is about 1 M. A new scope cancels the running
scan.

**Access.** Without read access to the system journal (not in
`systemd-journal`, `adm` or, on Arch, `wheel`), a banner says only this user's
entries are shown and gives `sudo usermod -aG systemd-journal $USER`. Without
libsystemd the page falls back to `journalctl`; without either, it says so.

**Security** (`screens/security/`, facts in `data/security/`) answers who has
been on this computer, who used administrator rights, and whether something is
worth changing. Its parts share one sidebar, search and inspector, except
Activity:

- *Sign-ins*: who is signed in now (logind, asked every 15 s while the view is
  open), then every user, address and way in with its count. Failures from the
  internet are one line with their total, at the foot until a column is sorted;
  an address that also got in is never folded.
- *Administrator*: who ran what as whom. Refused comes first. Wrong passwords
  before a command are told on its line.
- *Accounts*: accounts, groups, shells and passwords that were changed.
- *Blocked* (`data/security/blocked.rs`): what AppArmor, SELinux and the
  firewall stopped, one line per cause (program, rule and what it wanted; for
  the firewall a port and protocol, with the number of addresses), said as a
  sentence. Only the kernel's and the audit daemon's lines count, and a record
  that arrives twice counts once. Complain and permissive mode are "would be
  blocked", a firewall prefix without drop, reject, block or deny is "logged
  only". An empty list never claims more than is known: logging off, auditd or
  rules that need an administrator are said. The details say where the rule is
  and keep the log line; nothing advises switching a protection off.
- *Checks* (`data/checks.rs`): what a careful person would look at, in three
  states, worst first: Look at this, Can't tell, Fine. Read when the section is
  opened and on reload, without administrator rights and without changing
  anything. What could not be read is Can't tell, never Fine, and what is
  normal on this distribution is Fine. The details give the evidence, what was
  not looked at, why it matters and how to change it, with a command only where
  the distribution is known. Ignore moves a line to the end; it comes back when
  something else is found (`app.security.ignored` in `ui.toml`).
- *Activity* (`screens/security/activity/`, facts in `data/activity/`): what a
  user, program, service, process or session did, or everything, on one time
  axis. A lane for each kind, always in the same order, so that places are
  learned. Where there is room a mark is one thing, else a bar is several, on a
  square-root scale; how it ended is told by shape first: a dot, a ring for
  failed, a diamond for refused or crashed. Asleep, off and not recorded are
  hatched with their word. A lane with nothing is one thin line with the reason,
  so an empty night and one that was not recorded never look alike. Below it is
  the same as a list, for a process or session the tree of what started what,
  and the starts per hour by program. A mark selected in one is selected in the
  others; Enter opens it where it belongs. Left and right go along a lane, up
  and down to the nearest mark of the next. "What it did" leads here from a
  process, a service, a user and a session (`ui/did.rs`).

The journal is read once per range, newest first, at most 500,000 lines or
100,000 events; past that a banner says from when. Kernel and audit lines
are read apart, with the same limits, so a flood there costs the other
sections nothing. Commands pass through
`redact` before they are kept, so no list, copy, file or filter holds a
password. A name that is no account here is "Unknown user" and is only
counted, since people type passwords into the name field. Words stay factual:
no score, and no alarm for a mistyped password. Programs whose lines are not
understood are listed with their number under Not recognised. Each line opens
its entries in Logs.

### 6.12 Services
Is something broken, and what is this service? systemd's units, the system's
and the user's in one list, live from both managers (`data/units.rs`); the
screen is `screens/services/`.

- *Sidebar*: State (Failed, Starting, Running, Changed since boot), Kind and
  Run by, each with counts. The list opens on services, and a failed unit of
  any kind is always among them. The devices and mounts a user's manager
  repeats are listed once.
- *Failures strip*: 24 hr unless another time is picked, a track for each of the latest four
  units that failed or kept restarting, from the recorded events. A click
  selects the unit.
- *List*: what failed first, then starting, running, done and the rest. Columns
  leave by need when it is narrow; the state and the name stay. "Reading…"
  stands where a value has not been read. A unit with only a file is not read
  until it is selected, because reading it makes systemd load it.
- *Inspector*: the state as a sentence, the last lines of a run that failed
  (each up to six rows, then an ellipsis), the actions and what came of them, the facts, the latest runs, errors in its
  log, CPU and memory from the recorded processes, listening ports, what
  starts it and what it needs, and the unit file as text. It links to its log,
  to one run's log and to its process.
- *Actions* are always confirmed. The question names what stops with the unit
  and warns when it carries the network, the display or the sign-in. What the
  session or the system rests on has no Stop.
- Without systemd the page says so; without a user manager it lists the
  system's units and says why the others are missing.

**Scheduled** (`screens/services/scheduled/`) is the tab's second view: what
does this computer do by itself, and did last night's backup run? systemd's
timers and cron's jobs in one list, read again every 30 s and after a run asked
for here (`data/timers.rs`, `data/cron.rs`).

- *Sidebar*: State (Failed, Overdue, Never runs, Switched off), Kind (Timers,
  Cron jobs, Folder scripts, Anacron jobs) and Run by. "Never runs" holds bad
  lines, dates that never come and files cron skips.
- *Day strip*: yesterday, today or tomorrow, a track for each of up to five jobs
  (three in a low window), the failed
  and the overdue first, then those that run at the same time as another, which
  have an orange edge. The colour of a mark is its result; planned is blue.
  Marks that would touch become one bar. Lengths are known for timers only, so
  two cron jobs meet when they start in the same minute. A job that runs oftener
  than hourly is not compared. In a small window beside the inspector only the
  tracks stay.
- *List*: failed, overdue, never runs, running, then by the next run. The
  schedule is in words, as it is written beside it.
- *Inspector*: the state as a sentence, Run now (confirmed; it starts the unit,
  not the timer), the schedules, the next and last run, what runs at the same
  time, the runs or starts in the log, and where it is set.
- What is not recorded is said: cron keeps no result, folder scripts and anacron
  jobs have no set times, systemd forgets results at a restart, other users'
  crontabs can't be read, and whether a cron daemon runs is not checked.

**Startup** (`screens/services/startup/`) is the tab's third view: what starts
with this computer, do I need it, and is anything there that I didn't put
there? Services, timers, cron, desktop autostart, shell start-up files,
preloaded libraries, device rules, kernel modules and SSH keys in one list
(`data/startup.rs`), read when the view opens and with its reload button.

- *Sidebar*: Show (New, Not from a package, Changed, Expected, Off, Not read),
  Kind and Run by. Other users are listed only when the helper answers; else a
  line at the foot says why not, with the way to its switch.
- *New* is compared with what was seen before the app was started, so it stays
  marked until "Mark as seen" or the next start. The first look at a source has
  nothing to compare with and marks nothing.
- *No alarm*: only New is blue and Not read is orange. An item that is not from
  a package stays grey, and the text says that own scripts count as that. Where
  no package manager is known, the owner is "not known".
- *Inspector*: what starts it and where it came from in words, Turn off
  (services, timers and autostart entries, confirmed), Mark as expected, what it
  runs with passwords removed, and its file. After turning one off the list is
  read again; what is still on is said to be.

**Boot Time** (`screens/services/boot/`) is the fourth view: why does this computer
take so long to start, and did an update make it slower? It is read once when it
opens and again on request (`data/boot.rs`).

- *Sentence*: how long it took, the part that took longest, the slowest service
  that was ready before the end, and what the latest 30 starts before it, timed
  in the same parts, usually took. It names the part that grew only when this
  start took a fifth and 5 s longer. It never says what turning a unit off would
  save.
- *Bar and list*: the parts of the start as one bar, and under it each unit on
  the same axis, longest first. "Services only" leaves out what came before
  them. The critical chain is blue and has a word beside it; teal is not
  finished.
- *Inspector*: when it began, what it started right after, the critical chain,
  its log at that moment and the unit in Services.
- *Earlier starts*: a column for each of the latest 60 at most, in the colours of
  the bar, with a dot over those that followed a package change. A click opens
  the log of that start, and its menu (right-click) compares this start with it.
  It is folded in a low window; "Compare with a usual start" stays. That takes
  the latest start whose total is within a fifth or 5 s of the usual, with the
  same kernel if there is one. With fewer than 3 to judge by it takes the start
  before. Starts that never finished have no column; "Compare with an unfinished
  start" lists the latest 10.
- *Comparison* (`compare.rs`, read by `data/boot/compare`): takes the place of the
  list until "Back to this start" or Esc. One sentence says what differs most.
  Under it are what else changed between the two (nearest to a slow unit or a
  missing device first, the rest folded), both starts on one axis with the units
  that took much longer or ran at one only, units that failed at one only,
  warnings of one only, and devices of one only. A line opens its place in Logs.
  - Messages are compared as patterns, so other numbers, ids and addresses make
    no difference. What the 4 starts before the earlier one also had now and then
    is folded, as are units that timers and sockets start.
  - A change is only ever "also changed", never the cause.
  - A start that was cut short, pruned, not finished or without a sign-in is
    never said to lack something it had no time for; a banner says what can't be
    compared.
  - The first 10 minutes of each are read, off the UI thread, and stopped when
    left. Without a journal the kernel's log file gives devices, warnings and
    kernel versions of the last two starts.
- What is not known is said: no firmware or loader times, a container or a soft
  restart (services only), a machine still starting (no total, and what is not
  finished), one start in the log, or a log this user may not read. A unit
  started again since is not listed: systemd keeps only its latest start.

## 7. Memory pressure index

Index (0–100) from PSI `pressure.memory.some.avg10`, piecewise linear:
0 → 0, 5 % → 34, 20 % → 67, 50 % → 100; then raised to at least 34 while swap-in
exceeds 1 MiB/s. Bands: under 34 normal (green), 34–66 warning (orange), 67+
critical (red).
