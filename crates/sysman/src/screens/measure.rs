mod desk;
mod earlier;
mod form;
mod model;
mod result;
mod running;
#[cfg(test)]
mod tests;

use gpui::{
    App, AppContext, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, Render, SharedString, Styled, Window, div, prelude::FluentBuilder,
};
use gpui_component::input::{Enter, Escape, InputEvent, InputState, TextareaState};

use self::desk::{Desk, Said, desk, loss};
use crate::data::find_files::shown;
use crate::screens::disk::pick;
use crate::ui::closing;
use crate::ui::places::Keep;
use crate::ui::shell::Tab;
use crate::ui::theme::theme;
use crate::ui::views;
use crate::ui::widgets::layout::{page_room, railed};
use crate::ui::widgets::text::announced;
use crate::ui::widgets::toolbar::toolbar;

const MOST_ROWS: usize = 8;

struct Fields {
    command: Entity<TextareaState>,
    folder: Entity<InputState>,
    typed: Entity<InputState>,
    filled: u64,
}

pub struct Measure {
    desk: Entity<Desk>,
    fields: Option<Fields>,
    all_earlier: bool,
    output_open: Option<bool>,
    spoken: Option<SharedString>,
    keys: FocusHandle,
    unfocused: bool,
}

impl Keep for Measure {
    type State = ();

    fn keep(&self, _: &App) {}

    fn keys(&self) -> Option<FocusHandle> {
        Some(self.keys.clone())
    }
}

impl Measure {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let desk = desk(cx);
        cx.observe(&desk, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&desk, |this, _, Said(words), _| {
            this.spoken = Some(words.clone().into())
        })
        .detach();
        desk.update(cx, |desk, cx| {
            desk.read_again(cx);
            #[cfg(debug_assertions)]
            desk.fill_for_a_picture();
        });
        Self {
            desk,
            fields: None,
            all_earlier: false,
            output_open: None,
            spoken: None,
            keys: cx.focus_handle(),
            unfocused: true,
        }
    }

    fn make_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (form, filled) = {
            let desk = self.desk.read(cx);
            (desk.form.clone(), desk.filled)
        };
        let Some(fields) = &mut self.fields else {
            window.defer(cx, |window, cx| {
                closing::ask_before_closing("measure", loss, window, cx)
            });
            let command = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(1, MOST_ROWS)
                    .submit_on_enter(!form.several_lines())
                    .placeholder("make, ./backup.sh, …")
                    .default_value(form.command.clone())
            });
            let one_line = |hint: &'static str, text: String, window: &mut Window, cx: &mut Context<Self>| {
                cx.new(|cx| InputState::new(window, cx).placeholder(hint).default_value(text))
            };
            let folder = one_line("Folder to run it in", form.folder, window, cx);
            let typed = one_line("1 to 20", form.typed, window, cx);
            cx.subscribe(&command, Self::command_changed).detach();
            cx.subscribe(&folder, |this, input, event: &InputEvent, cx| match event {
                InputEvent::Change => {
                    let text = input.read(cx).value().to_string();
                    this.edit(|desk| desk.form.folder = text, cx);
                }
                InputEvent::PressEnter { .. } => this.start(cx),
                _ => {}
            })
            .detach();
            cx.subscribe(&typed, |this, input, event: &InputEvent, cx| match event {
                InputEvent::Change => {
                    let text = input.read(cx).value().to_string();
                    this.edit(|desk| desk.form.typed = text, cx);
                }
                InputEvent::PressEnter { .. } => this.start(cx),
                _ => {}
            })
            .detach();
            self.fields = Some(Fields {
                command,
                folder,
                typed,
                filled,
            });
            return;
        };
        if std::mem::replace(&mut fields.filled, filled) != filled {
            let [folder, typed] =
                [(&fields.folder, form.folder), (&fields.typed, form.typed)].map(|(input, text)| (input.clone(), text));
            for (input, text) in [folder, typed] {
                input.update(cx, |input, cx| input.set_value(text, window, cx));
            }
            fields.command.update(cx, |input, cx| {
                input.set_value(form.command, window, cx);
                input.focus(window, cx);
            });
        }
    }

    fn command_changed(&mut self, input: Entity<TextareaState>, event: &InputEvent, cx: &mut Context<Self>) {
        match event {
            InputEvent::Change => {
                let text = input.read(cx).value().to_string();
                let several = text.contains('\n');
                input.update(cx, |input, cx| input.set_submit_on_enter(!several, cx));
                self.edit(|desk| desk.form.command = text, cx);
            }
            InputEvent::PressEnter { shift: false, .. } if !self.desk.read(cx).form.several_lines() => self.start(cx),
            _ => {}
        }
    }

    fn edit(&mut self, change: impl FnOnce(&mut Desk), cx: &mut Context<Self>) {
        self.desk.update(cx, |desk, cx| {
            change(desk);
            desk.problem = None;
            cx.notify();
        });
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        self.output_open = None;
        self.desk.update(cx, |desk, cx| desk.start(cx));
        // the field goes, and nothing that ends the command may take its keys
        self.unfocused = self.desk.read(cx).going.is_some();
        cx.notify();
    }

    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = pick(true, cx);
        cx.spawn_in(window, async move |this, cx| {
            let picked = picked.await;
            this.update_in(cx, |this, window, cx| {
                let folder = match picked {
                    Ok(None) => return,
                    Ok(Some(folder)) => folder,
                    Err(problem) => {
                        this.desk.update(cx, |desk, cx| {
                            desk.problem = Some(problem.into());
                            cx.notify();
                        });
                        return;
                    }
                };
                let text = shown(&folder);
                if let Some(fields) = &this.fields {
                    let text = text.clone();
                    fields.folder.update(cx, |input, cx| input.set_value(text, window, cx));
                }
                this.edit(|desk| (desk.form.folder, desk.form.picked) = (text, Some(folder)), cx);
            })
            .ok();
        })
        .detach();
    }

    fn take_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.unfocused) {
            return;
        }
        let desk = self.desk.read(cx);
        match &self.fields {
            Some(fields) if desk.going.is_none() && desk.outcome.is_none() => {
                fields.command.update(cx, |input, cx| input.focus(window, cx));
            }
            _ => self.keys.focus(window, cx),
        }
    }
}

impl Render for Measure {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.make_fields(window, cx);
        self.take_focus(window, cx);
        let desk = self.desk.read(cx);
        let (going, measured) = (desk.going.is_some(), desk.outcome.is_some());
        let examples = !going && !measured && desk.compared().is_none();
        let room = page_room(window, cx);
        let t = theme(cx);
        let main = div()
            .flex()
            .flex_col()
            .gap(t.gap)
            .pl(t.page_padding)
            .py(t.page_padding)
            .map(|d| match going {
                true => d.child(self.running(window, cx)),
                false => d.child(self.form(window, cx)),
            })
            .children(self.comparison(cx))
            .when(measured, |d| d.children(self.result(room, window, cx)))
            .when(examples, |d| d.child(self.examples(cx)));
        let rail = div()
            .pl(t.gap)
            .pr(t.page_padding)
            .py(t.page_padding)
            .child(self.earlier(cx));
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.keys)
            .key_context("Measure")
            .on_action(cx.listener(|this, _: &Escape, window, cx| this.keys.focus(window, cx)))
            // the field would write a new line into the command before it is run
            .capture_action(cx.listener(|this, enter: &Enter, _, cx| match enter.secondary {
                true => {
                    cx.stop_propagation();
                    this.start(cx);
                }
                false => cx.propagate(),
            }))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                let m = e.keystroke.modifiers;
                if e.keystroke.key == "enter" && m.control && !m.alt && !m.shift && !m.platform {
                    cx.stop_propagation();
                    this.start(cx);
                }
            }))
            .children(self.spoken.clone().map(|said| announced("measure-announce", said)))
            .child(toolbar(cx).children(views::switch(Tab::Processes, cx)))
            .child(div().flex_1().min_h_0().child(railed(
                div().id("measure-main").child(main),
                div().id("measure-rail").child(rail),
                window,
                cx,
            )))
    }
}

impl Focusable for Measure {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.keys.clone()
    }
}
