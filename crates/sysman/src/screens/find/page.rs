use std::ops::Range;

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, HighlightStyle, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, StyledText, Window, div,
    prelude::FluentBuilder,
};
use gpui_base::TestSupportExt as _;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::Escape;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::{Disableable, Icon, Sizable};
use gpui_kit_assets::IconName;

use super::model::{Changed, Form, Group, KINDS, Note, Row, SIZES, STARTS, Stage, Start, What, place};
use super::table::{Col, changed, owner};
use super::{Find, Found, me, name_of};
use crate::charts::format::{bytes, plural, thousands};
use crate::charts::trend::clock;
use crate::data::find_files::{Cross, EntryKind, shown};
use crate::screens::disk::item;
use crate::screens::disk_map::{mark, now_s};
use crate::ui::actions::{ChooseFindFolder, CopyFindCommand, CopyRow, OpenFound, RunFind, StopFind};
use crate::ui::context::on_the_map;
use crate::ui::shell::{Tab, navigate};
use crate::ui::theme::{rem_px, theme};
use crate::ui::views;
use crate::ui::widgets::button::labelled;
use crate::ui::widgets::popover::popover;
use crate::ui::widgets::ring::ring;
use crate::ui::widgets::rows as list;
use crate::ui::widgets::segmented::segmented;
use crate::ui::widgets::state::{self, State};
use crate::ui::widgets::table as grid;
use crate::ui::widgets::text::{body, caption, footnote, mono};
use crate::ui::widgets::toolbar::{field, search_field, status_bar, toolbar};

const NARROW: f32 = 1100.;
const NUMBER: f32 = 52.;
const DAY: i64 = 86_400;

type Options<T> = Vec<(T, SharedString)>;

impl Find {
    fn head(&self, narrow: bool, cx: &Context<Self>) -> Div {
        let this = cx.entity().downgrade();
        let what = segmented(
            "find-what",
            [(What::Files, "Files"), (What::Text, "Text in files")],
            &self.form.what,
            move |what, _, cx| {
                this.update(cx, |this, cx| this.turn_to(what, cx)).ok();
            },
            cx,
        );
        let input = self.inputs.as_ref().map(|inputs| match self.form.what {
            What::Files => &inputs.name,
            What::Text => &inputs.text,
        });
        let go = if self.run.is_some() {
            labelled(Button::new("find-stop").small(), "Stop", cx).on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
        } else {
            let asks = self.form.asks();
            labelled(Button::new("find-go").small().primary(), "Find", cx)
                .disabled(!asks)
                .tab_stop(asks)
                .on_click(cx.listener(|this, _, _, cx| this.start(cx)))
        };
        let copy = Button::new("find-command")
            .ghost()
            .small()
            .icon(Icon::new(IconName::SquareTerminal))
            .map(|b| {
                crate::ui::widgets::button::named(
                    b,
                    if narrow {
                        "Copy as command"
                    } else {
                        "The same search for a terminal"
                    },
                )
            })
            .disabled(!self.form.asks())
            .tab_stop(self.form.asks())
            .on_click(cx.listener(|this, _, window, cx| this.copy_command(window, cx)));
        toolbar(cx)
            .children(views::switch(Tab::Disk, cx))
            .child(what.flex_shrink_0())
            .child(search_field(input, Vec::new(), None, cx))
            .child(go)
            .child(div().flex_1())
            .child(if narrow {
                copy
            } else {
                labelled(copy, "Copy as command", cx)
            })
    }

    fn choice<T: Clone + PartialEq + 'static>(
        &self,
        id: &'static str,
        now: T,
        any: T,
        options: Options<T>,
        pick: fn(&mut Form, T),
        cx: &Context<Self>,
    ) -> impl IntoElement + use<T> {
        let this = cx.entity().downgrade();
        let label = options.iter().find(|(value, _)| *value == now);
        let label = label.map(|(_, label)| label.clone()).unwrap_or_default();
        filter(id, label, now != any, cx).dropdown_menu(move |menu, _, _| {
            options.iter().fold(menu, |menu, (value, label)| {
                let (this, value) = (this.clone(), value.clone());
                let item = PopupMenuItem::new(label.clone()).checked(value == now);
                menu.item(item.on_click(move |_, _, cx| {
                    let value = value.clone();
                    this.update(cx, |this, cx| this.refine(|form| pick(form, value), cx))
                        .ok();
                }))
            })
        })
    }

    fn owners(&self, cx: &App) -> Options<Option<u32>> {
        let people = &self.files.read(cx).people;
        let mut seen: Vec<u32> = people.keys().copied().filter(|uid| *uid != me() && *uid != 0).collect();
        seen.extend(
            self.form
                .owner
                .filter(|uid| *uid != me() && *uid != 0 && !people.contains_key(uid)),
        );
        seen.sort();
        let of = |uid: u32| {
            (
                Some(uid),
                SharedString::from(format!("Owned by {}", owner(uid, people))),
            )
        };
        [(None, "Any owner".into()), (Some(me()), "Owned by me".into()), of(0)]
            .into_iter()
            .chain(seen.into_iter().map(of))
            .collect()
    }

    fn more(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let this = cx.entity().downgrade();
        let form = &self.form;
        let on = form.options();
        let label = if on == 0 { "More".into() } else { format!("More ({on})") };
        type Flip = fn(&mut Form);
        let mut items: Vec<(&'static str, bool, Flip)> = vec![
            ("Hidden files and folders", form.hidden, |form| {
                form.hidden = !form.hidden
            }),
            ("Other disks inside the folder", form.cross != Cross::None, |form| {
                form.cross = match form.cross {
                    Cross::None => Cross::Disks,
                    _ => Cross::None,
                }
            }),
            (
                "Network shares and system folders too",
                form.cross == Cross::All,
                |form| {
                    form.cross = match form.cross {
                        Cross::All => Cross::Disks,
                        _ => Cross::All,
                    }
                },
            ),
        ];
        if form.what == What::Text {
            items.push(("Tell capital letters from small ones", form.case, |form| {
                form.case = !form.case
            }));
            items.push(("The text is a pattern (regular expression)", form.regex, |form| {
                form.regex = !form.regex
            }));
        }
        filter("find-more", label.into(), on > 0, cx).dropdown_menu(move |menu, _, _| {
            items.iter().fold(menu, |menu, &(label, on, flip)| {
                let this = this.clone();
                menu.item(PopupMenuItem::new(label).checked(on).on_click(move |_, _, cx| {
                    this.update(cx, |this, cx| this.refine(flip, cx)).ok();
                }))
            })
        })
    }

    fn filters(&self, narrow: bool, cx: &Context<Self>) -> Div {
        let form = &self.form;
        let inputs = self.inputs.as_ref();
        let choose = Button::new("find-folder")
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::Ellipsis))
            .map(|b| crate::ui::widgets::button::named(b, "Choose the folder"))
            .on_click(cx.listener(|this, _, window, cx| this.choose_folder(window, cx)));
        let named = |all: &[(u64, &'static str)]| all.iter().map(|(v, l)| (*v, (*l).into())).collect();
        let bar = toolbar(cx).flex_wrap().gap(rem_px(4.)).child(
            div()
                .w(rem_px(if narrow { 210. } else { 300. }))
                .mr(rem_px(4.))
                .flex()
                .flex_row()
                .child(field(
                    IconName::Folder,
                    inputs.map(|i| &i.folder),
                    Vec::new(),
                    Some(choose.into_any_element()),
                    cx,
                )),
        );
        if form.what == What::Text {
            let inside = field(IconName::File, inputs.map(|i| &i.inside), Vec::new(), None, cx);
            let inside = div().w(rem_px(240.)).mr(rem_px(4.)).flex().flex_row().child(inside);
            return bar.child(inside).child(self.more(cx));
        }
        let times = Changed::ALL.iter().map(|c| (*c, c.label().into())).collect();
        let kinds = KINDS.iter().map(|(k, label)| (*k, (*label).into())).collect();
        bar.child(self.choice(
            "find-size",
            form.size,
            0,
            named(&SIZES),
            |form, size| form.size = size,
            cx,
        ))
        .child(self.choice(
            "find-changed",
            form.changed,
            Changed::AnyTime,
            times,
            |form, changed| form.changed = changed,
            cx,
        ))
        .child(self.choice(
            "find-owner",
            form.owner,
            None,
            self.owners(cx),
            |form, owner| form.owner = owner,
            cx,
        ))
        .child(self.choice("find-kind", form.kind, None, kinds, |form, kind| form.kind = kind, cx))
        .child(self.more(cx))
        .when(form.filtered(), |d| {
            d.child(
                Button::new("find-clear")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::X))
                    .map(|b| crate::ui::widgets::button::named(b, "Take all filters off"))
                    .on_click(cx.listener(|this, _, _, cx| this.refine(Form::clear_filters, cx))),
            )
        })
    }

    fn idle(&self, cx: &Context<Self>) -> Div {
        let place = place(&self.folder());
        let page = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .px(rem_px(24.));
        let column = div().w_full().max_w(rem_px(460.)).flex().flex_col().gap(rem_px(8.));
        if self.form.what == What::Text {
            return page.child(state::state(
                State::Nothing,
                format!("Find text inside the files of {place}"),
                "Type a word or phrase and press Enter. Compressed logs are read too, and what looks like a password \
                 is hidden in the results.",
                cx,
            ));
        }
        page.child(
            column
                .child(
                    body(format!("Find files in {place}"), cx)
                        .text_center()
                        .font_weight(theme(cx).weight_semibold),
                )
                .child(
                    footnote("Type part of a name, choose a filter, or begin with one of these:", cx)
                        .text_center()
                        .pb(rem_px(6.)),
                )
                .children(
                    STARTS
                        .iter()
                        .enumerate()
                        .map(|(i, start)| self.start_card(i, start, cx)),
                ),
        )
    }

    fn start_card(&self, i: usize, start: &'static Start, cx: &Context<Self>) -> impl IntoElement + use<> {
        let t = theme(cx);
        let card = div()
            .id(("find-start", i))
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(12.))
            .px(rem_px(14.))
            .py(rem_px(10.))
            .rounded(t.card_radius)
            .bg(t.card)
            .cursor_pointer()
            .hover(|d| d.bg(t.card_hover))
            .child(
                Icon::new(start.icon)
                    .size(rem_px(18.))
                    .flex_shrink_0()
                    .text_color(t.text_secondary),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(body(start.title, cx))
                    .child(footnote(start.detail, cx)),
            )
            .child(
                Icon::new(IconName::ChevronRight)
                    .size(rem_px(14.))
                    .flex_shrink_0()
                    .text_color(t.text_tertiary),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.begin(start, cx)));
        ring(card, t.blue).test_support()
    }

    fn folder(&self) -> std::path::PathBuf {
        let folder = crate::screens::disk::entered(&self.form.folder, self.form.picked.as_ref());
        folder.unwrap_or_else(|_| self.form.folder.clone().into())
    }

    fn found(&self, found: &Found, cx: &Context<Self>) -> Div {
        let answer = &found.answer;
        let place = place(&answer.folder);
        if let Some(error) = &answer.error {
            let title = format!("Could not look in {place}");
            return state::state(State::Failed, title, error.clone(), cx);
        }
        if self.count(cx) > 0 {
            return self.listing(cx);
        }
        let looked = match answer.what {
            What::Files => plural(answer.looked as usize, "file or folder", "files and folders"),
            What::Text => plural(answer.looked as usize, "file", "files"),
        };
        match answer.stage {
            Stage::Looking => state::reading(format!("Looking in {place}: {looked} so far, nothing found yet"), cx),
            Stage::Stopped => {
                let detail = format!("{looked} in {place} had been looked at.");
                state::state(State::Nothing, "Stopped before anything was found", detail, cx)
            }
            Stage::Done => {
                let title = match answer.what {
                    What::Files => "Nothing like that here".to_string(),
                    What::Text => format!("No file holds “{}”", answer.words),
                };
                let missed = match answer.notes.first() {
                    Some(note) => format!(" {}.", note.line),
                    None => String::new(),
                };
                let detail = format!("{looked} in {place} looked at.{missed}");
                state::state(State::Nothing, title, detail, cx)
            }
        }
    }

    fn listing(&self, cx: &Context<Self>) -> Div {
        let inner = match self.form.what {
            What::Files => match &self.files.state {
                Some(state) => grid::table(state, &self.keys, cx),
                None => div(),
            },
            What::Text => self.lines(cx),
        };
        let over = div()
            .id("find-list")
            .size_full()
            .flex()
            .flex_col()
            .on_mouse_move(cx.listener(|this, _, _, cx| {
                if !this.pointing {
                    this.point(true, cx);
                }
            }))
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                if !over {
                    this.point(false, cx);
                }
            }));
        div().flex_1().min_h_0().child(over.child(inner))
    }

    fn lines(&self, cx: &Context<Self>) -> Div {
        let (groups, rows, selected) = (self.groups.clone(), self.rows.clone(), self.row);
        let this = cx.entity().downgrade();
        let count = rows.len();
        let build = move |range: Range<usize>, _: &mut Window, cx: &mut App| {
            let made = range.map(|i| {
                let of = rows[i];
                let this = this.clone();
                let row = list::row(("find-line", i), selected == Some(i), cx);
                match of {
                    Row::File(group) => {
                        let row = row.when(selected != Some(i), |d| d.bg(theme(cx).card));
                        file_row(row, &groups[group], cx)
                    }
                    Row::Line(group, line) => {
                        let (number, shown) = &groups[group].lines[line];
                        let hit = HighlightStyle {
                            background_color: Some(theme(cx).orange.opacity(0.32)),
                            ..HighlightStyle::default()
                        };
                        let marks = shown.ranges.iter().map(|r| (r.clone(), hit));
                        let text = StyledText::new(shown.text.clone()).with_highlights(marks);
                        row.child(numbered(thousands(*number as i64), cx)).child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family(theme(cx).mono.clone())
                                .child(text),
                        )
                    }
                    Row::More(_, more) => {
                        let more = format!("and {} not listed", plural(more as usize, "more line", "more lines"));
                        return row
                            .cursor_default()
                            .child(numbered(String::new(), cx))
                            .child(caption(more, cx))
                            .into_any_element();
                    }
                }
                .on_click(move |_, window, cx| {
                    this.update(cx, |this, cx| {
                        this.keys.focus(window, cx);
                        this.choose((this.row != Some(i)).then_some(i), cx);
                    })
                    .ok();
                })
                .into_any_element()
            });
            made.collect()
        };
        list::rows("find-lines", count, &self.list, build, cx).flex().flex_col()
    }

    fn strip(&self, narrow: bool, cx: &Context<Self>) -> Div {
        let Some(chosen) = &self.chosen else {
            let how = "Select one to open it, see where it is or move it to the Trash.";
            return item::strip(cx).child(footnote(how, cx));
        };
        let name = name_of(&chosen.path);
        let folder = chosen.hit.as_ref().is_some_and(|h| h.kind == Some(EntryKind::Folder));
        let facts = match &chosen.hit {
            Some(hit) => {
                let people = &self.files.read(cx).people;
                let mut facts = match hit.kind {
                    Some(EntryKind::Folder) => vec!["folder".to_string()],
                    Some(EntryKind::Link) => vec!["link".to_string()],
                    _ => vec![bytes(hit.size as f64)],
                };
                facts.push(format!("changed {}", changed(hit)));
                facts.push(format!("owned by {}", owner(hit.owner, people)));
                facts
            }
            None => chosen
                .line
                .iter()
                .map(|(n, _)| format!("line {}", thousands(*n as i64)))
                .collect(),
        };
        let note = chosen.refusal.map(|why| {
            caption(why.trim_end_matches('.'), cx)
                .flex_shrink_0()
                .text_color(theme(cx).text_tertiary)
        });
        let map = chosen.mapped.then(|| {
            let folder = chosen.path.clone();
            item::button(
                narrow,
                "find-map",
                IconName::ChartColumn,
                "Show in Disk Map",
                "See what takes the space in it",
            )
            .on_click(move |_, _, cx| {
                let (tab, view, link) = on_the_map(folder.clone());
                navigate(tab, view, link, cx);
            })
        });
        let asked = chosen.path.clone();
        let actions = item::Actions {
            path: chosen.path.clone(),
            fold: false,
            narrow,
            trash: match chosen.refusal {
                Some(why) => Err(why),
                None => Ok("Move it to the Trash in your home folder"),
            },
            further: map.into_iter().collect(),
        };
        item::strip(cx)
            .child(mark(&name, folder, cx).size(rem_px(20.)).flex_shrink_0())
            .child(item::told(
                name.into(),
                facts.join(" · "),
                item::place(shown(&chosen.path), cx).children(note),
                cx,
            ))
            .child(actions.draw(
                cx.listener(move |this, _, _, cx| this.ask_who(asked.clone(), cx)),
                cx.listener(|this, _, window, cx| this.ask_trash(window, cx)),
            ))
    }

    fn status(&self, found: &Found, cx: &Context<Self>) -> Div {
        let answer = &found.answer;
        let (listed, files) = match answer.what {
            What::Files => (self.files.read(cx).hits.len(), 0),
            What::Text => (self.groups.iter().map(|g| g.lines.len()).sum(), self.groups.len()),
        };
        let looking = answer.stage == Stage::Looking;
        let said = answer.said(listed as u64, files as u64, found.removed);
        let waiting = self
            .later
            .as_ref()
            .filter(|_| !looking || self.chosen.is_some() || self.pointing);
        let waiting = waiting.map(|later| {
            let more = later
                .len()
                .saturating_sub(self.files.read(cx).hits.len() + self.groups.len());
            let label = if more > 0 {
                format!("Show {} more", thousands(more as i64))
            } else {
                "Show the newest list".into()
            };
            Button::new("find-later")
                .ghost()
                .xsmall()
                .accessibility_label(label.clone())
                .child(caption(label, cx))
                .tooltip("The list stays as it is while you are in it")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.take_later(cx);
                    cx.notify();
                }))
        });
        let pattern = if now_s() - answer.at < DAY {
            "%H:%M"
        } else {
            "%-d %b %H:%M"
        };
        let time = clock(answer.at as f64, pattern);
        status_bar(cx)
            .when(looking, |d| d.child(state::spinner(cx)))
            .child(div().min_w_0().truncate().child(said))
            .children(notes(&answer.notes, cx))
            .child(div().flex_1())
            .children(waiting)
            .when(!looking, |d| {
                d.child(div().flex_shrink_0().child(format!("As of {time}")))
            })
    }
}

fn filter(id: &'static str, label: SharedString, on: bool, cx: &App) -> Button {
    let caret = Icon::new(IconName::ChevronDown)
        .xsmall()
        .text_color(theme(cx).text_secondary);
    let tint = theme(cx).row_selected;
    let button = Button::new(id).ghost().small().when(on, |b| b.bg(tint));
    labelled(button, label, cx).child(caret)
}

fn numbered(number: String, cx: &App) -> Div {
    mono(number, cx)
        .w(rem_px(NUMBER))
        .flex_shrink_0()
        .text_right()
        .text_color(theme(cx).text_tertiary)
}

fn file_row(row: gpui::Stateful<Div>, group: &Group, cx: &App) -> gpui::Stateful<Div> {
    let t = theme(cx);
    row.child(mark(&group.name, false, cx).size(rem_px(14.)).flex_shrink_0())
        .child(
            div()
                .flex_shrink_0()
                .max_w(gpui::relative(0.5))
                .truncate()
                .font_weight(t.weight_semibold)
                .child(group.name.clone()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis_start()
                .text_color(t.text_secondary)
                .child(group.folder.clone()),
        )
        .child(div().flex_shrink_0().text_color(t.text_secondary).child(plural(
            group.matches as usize,
            "line",
            "lines",
        )))
}

fn notes(notes: &[Note], cx: &App) -> Option<impl IntoElement + use<>> {
    let first = notes.first()?.line.clone();
    let label = match notes.len() - 1 {
        0 => first,
        more => format!("{first}, and {more} more"),
    };
    let notes = notes.to_vec();
    Some(
        popover("find-notes", theme(cx))
            .anchor(gpui::Anchor::BottomLeft)
            .trigger(
                Button::new("find-notes-button")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::Info))
                    .accessibility_label(label.clone())
                    .child(caption(label, cx))
                    .tooltip("What was not looked at"),
            )
            .content(move |_, _, cx| {
                div()
                    .id("find-notes-list")
                    .w(rem_px(420.))
                    .max_h(rem_px(300.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(rem_px(10.))
                    .child(body("Not looked at", cx).font_weight(theme(cx).weight_semibold))
                    .children(notes.iter().map(|note| about(note, cx)))
            }),
    )
}

fn about(note: &Note, cx: &App) -> Div {
    let quiet = theme(cx).text_secondary;
    div()
        .flex()
        .flex_col()
        .gap(rem_px(2.))
        .child(footnote(note.line.clone(), cx).text_color(theme(cx).text))
        .children(note.places.iter().map(|p| mono(p.clone(), cx).text_color(quiet)))
        .when(note.more > 0, |d| {
            d.child(caption(format!("and {} more", thousands(note.more as i64)), cx))
        })
}

impl Render for Find {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.make_widgets(window, cx);
        let width = window.viewport_size().width;
        let narrow = (width / window.rem_size()) * 16. < NARROW;
        if let Some(state) = &self.files.state {
            grid::fit(state, Col::ALL.to_vec(), width, window, cx);
        }
        let problem = self.problem.clone();
        let listed = self.count(cx) > 0;
        let who = self.who.clone().map(|who| {
            let close = cx.listener(|this, _: &ClickEvent, _, cx| {
                this.who = None;
                cx.notify();
            });
            item::who_panel(who, close, cx)
        });
        let content: AnyElement = match &self.shown {
            None => self.idle(cx).into_any_element(),
            Some(found) => self.found(found, cx).into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.keys)
            .key_context(list::LIST_CONTEXT)
            .on_action(cx.listener(|this, _: &ChooseFindFolder, window, cx| this.choose_folder(window, cx)))
            .when(self.run.is_some(), |d| {
                d.on_action(cx.listener(|this, _: &StopFind, _, cx| this.stop(cx)))
            })
            .when(self.run.is_none() && self.form.asks(), |d| {
                d.on_action(cx.listener(|this, _: &RunFind, _, cx| this.start(cx)))
            })
            .when(self.form.asks(), |d| {
                d.on_action(cx.listener(|this, _: &CopyFindCommand, window, cx| this.copy_command(window, cx)))
            })
            .when(self.chosen.is_some(), |d| {
                d.on_action(cx.listener(|this, _: &CopyRow, _, cx| this.copy(cx)))
                    .on_action(cx.listener(|this, _: &OpenFound, window, cx| this.open_chosen(window, cx)))
            })
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| this.key(e, window, cx)))
            .on_action(cx.listener(|this, _: &Escape, window, cx| this.keys.focus(window, cx)))
            .child(self.head(narrow, cx))
            .child(self.filters(narrow, cx))
            .children(problem.map(|problem| state::banner(IconName::Info, problem, cx)))
            .child(content)
            .children(who)
            .when(listed, |d| d.child(self.strip(narrow, cx)))
            .children(
                self.shown
                    .as_ref()
                    .filter(|f| f.answer.error.is_none())
                    .map(|f| self.status(f, cx)),
            )
    }
}
