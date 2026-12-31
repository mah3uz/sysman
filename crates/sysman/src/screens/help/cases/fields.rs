use gpui::{
    AnyElement, AppContext, Context, Div, Entity, Focusable, InteractiveElement, IntoElement, ParentElement,
    SharedString, Styled, Window, div, prelude::FluentBuilder,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use gpui_component::{Disableable, Sizable};

use super::Cases;
use crate::data::cases::{Case, LINE_MAX, Note, State, Tried, WORDS_MAX};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::button::{button, labelled};
use crate::ui::widgets::mark::Tone;
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::permission::answers;
use crate::ui::widgets::ring::{field_ring, tab_leaves};
use crate::ui::widgets::segmented::segmented;
use crate::ui::widgets::text::{body_said, caption_said};

const ROWS: usize = 6;
pub const WATCH: &str = "Watch for a week";
const HELPED: [(Option<bool>, &str); 3] = [(Some(true), "Yes"), (Some(false), "No"), (None, "Not known")];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    Note,
    Tried,
    Close,
}

impl Form {
    /// What each field is for, and how much of it a case keeps.
    fn fields(self) -> &'static [(&'static str, usize)] {
        match self {
            Self::Note => &[("Note", WORDS_MAX)],
            Self::Tried => &[
                ("What was tried", WORDS_MAX),
                ("The command, if there was one", LINE_MAX),
            ],
            Self::Close => &[("What was wrong", WORDS_MAX), ("What was done", WORDS_MAX)],
        }
    }

    fn save(self, state: State) -> &'static str {
        match self {
            Self::Note => "Add note",
            Self::Tried => "Add",
            Self::Close if state == State::Open => "Close case",
            Self::Close => "Save",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    pub form: Form,
    texts: [SharedString; 2],
    helped: Option<bool>,
    /// Only once it was chosen here, as a look may end the watching meanwhile.
    watch: Option<bool>,
}

impl Draft {
    pub fn new(form: Form, case: &Case) -> Self {
        let kept = |text: &Option<String>| text.clone().unwrap_or_default().into();
        let (texts, helped) = match (form, case.state) {
            (Form::Close, state) => (
                [kept(&case.cause), kept(&case.fix)],
                match state {
                    State::Helped => Some(true),
                    State::DidNotHelp => Some(false),
                    State::Open | State::Unknown => None,
                },
            ),
            _ => Default::default(),
        };
        Self {
            form,
            texts,
            helped,
            watch: None,
        }
    }

    pub fn put(&self, case: &mut Case, now_us: u64) {
        let [first, second] = self
            .texts
            .each_ref()
            .map(|t| Some(t.trim().to_owned()).filter(|t| !t.is_empty()));
        match self.form {
            Form::Note => case.notes.push(Note {
                at_us: now_us,
                by: None,
                text: first.unwrap_or_default(),
            }),
            Form::Tried => case.tried.push(Tried {
                at_us: now_us,
                by: None,
                what: first.unwrap_or_default(),
                command: second,
                helped: self.helped,
            }),
            Form::Close => {
                (case.cause, case.fix) = (first, second);
                case.state = match self.helped {
                    Some(true) => State::Helped,
                    Some(false) => State::DidNotHelp,
                    None => State::Unknown,
                };
                case.closed_us.get_or_insert(now_us);
                if case.state != State::Helped || self.watch == Some(false) {
                    case.stop_watching();
                } else if self.watch == Some(true) && case.watched().is_none() {
                    case.watch_for_a_week(now_us);
                }
            }
        }
    }

    fn too_long(&self, field: usize) -> bool {
        self.texts[field].chars().count() > self.form.fields()[field].1
    }

    fn ready(&self) -> bool {
        let long = (0..self.form.fields().len()).any(|i| self.too_long(i));
        !long && (self.form == Form::Close || !self.texts[0].trim().is_empty())
    }
}

/// The fields of the form that is open, for as long as it is.
pub struct Fields {
    id: String,
    form: Form,
    inputs: Vec<Entity<TextareaState>>,
}

impl Cases {
    pub(super) fn write(&mut self, form: Form, case: &Case, cx: &mut Context<Self>) {
        self.drafts.insert(case.id.clone(), Draft::new(form, case));
        self.notice = None;
        self.details.scroll_to_bottom();
        cx.notify();
    }

    pub(super) fn ensure_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let of = self.open.clone().filter(|_| self.at().is_some());
        let draft = of.and_then(|id| Some((self.drafts.get(&id)?.clone(), id)));
        let Some((draft, id)) = draft else {
            if self.fields.take().is_some() {
                self.keys.focus(window, cx);
            }
            return;
        };
        if self.fields.as_ref().is_some_and(|f| f.id == id && f.form == draft.form) {
            return;
        }
        let inputs = (0..draft.form.fields().len()).map(|i| {
            let text = draft.texts[i].clone();
            let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, ROWS).default_value(text));
            let id = id.clone();
            cx.subscribe(&input, move |this: &mut Self, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change)
                    && let Some(draft) = this.drafts.get_mut(&id)
                {
                    draft.texts[i] = input.read(cx).value();
                    cx.notify();
                }
            })
            .detach();
            input
        });
        let inputs: Vec<_> = inputs.collect();
        inputs[0].focus_handle(cx).focus(window, cx);
        self.fields = Some(Fields {
            id,
            form: draft.form,
            inputs,
        });
    }

    pub(super) fn form(&self, case: &Case, cx: &mut Context<Self>) -> Option<AnyElement> {
        let fields = self.fields.as_ref()?;
        let draft = self.drafts.get(&fields.id)?;
        let form = draft.form;
        let inputs = fields.inputs.iter().zip(form.fields()).enumerate();
        let inputs: Vec<Div> = inputs
            .map(|(i, (input, field))| labelled_field(input, *field, draft.too_long(i), cx))
            .collect();
        let this = cx.entity().downgrade();
        let id = fields.id.clone();
        let helped = (form != Form::Note).then(|| {
            let choose = segmented(
                "case-helped",
                HELPED,
                &draft.helped,
                move |helped, _, cx| {
                    this.update(cx, |this, cx| {
                        if let Some(draft) = this.drafts.get_mut(&id) {
                            draft.helped = helped;
                        }
                        cx.notify();
                    })
                    .ok();
                },
                cx,
            );
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(rem_px(8.))
                .child(body_said("Did it help?", cx))
                .child(choose)
        });
        let id = fields.id.clone();
        let watch = (form == Form::Close && draft.helped == Some(true) && case.can_be_watched()).then(|| {
            Checkbox::new("case-watch-too")
                .small()
                .label(WATCH)
                .checked(draft.watch.unwrap_or(case.watched().is_some()))
                .on_click(cx.listener(move |this, on: &bool, _, cx| {
                    if let Some(draft) = this.drafts.get_mut(&id) {
                        draft.watch = Some(*on);
                    }
                    cx.notify();
                }))
        });
        let id = fields.id.clone();
        let cancel = button("case-cancel", "Cancel", cx).on_click(cx.listener(move |this, _, _, cx| {
            this.drafts.remove(&id);
            this.notice = None;
            cx.notify();
        }));
        let sent = draft.clone();
        let save = labelled(Button::new("case-save").small().primary(), form.save(case.state), cx)
            .debug_selector(|| "case-save".into())
            .disabled(self.writing || !draft.ready())
            .on_click(cx.listener(move |this, _, _, cx| this.save(&sent, cx)));
        let form = div()
            .flex()
            .flex_col()
            .gap(rem_px(12.))
            .children(inputs)
            .children(helped)
            .children(watch)
            .child(answers(None, [cancel.into_any_element(), save.into_any_element()]));
        Some(form.into_any_element())
    }
}

fn labelled_field(
    input: &Entity<TextareaState>,
    (label, most): (&'static str, usize),
    too_long: bool,
    cx: &gpui::App,
) -> Div {
    let t = theme(cx);
    let field = tab_leaves(div())
        .relative()
        .px(rem_px(4.))
        .rounded(t.card_radius)
        .bg(t.card)
        .border_1()
        .border_color(t.control_border)
        .child(Textarea::new(input).appearance(false).small().aria_label(label))
        .child(field_ring(input, rem_px(8.)));
    div()
        .flex()
        .flex_col()
        .gap(rem_px(4.))
        .child(caption_said(label, cx))
        .child(field)
        .when(too_long, |d| {
            let says = format!("That is too long. A case keeps {most} characters of it.");
            d.child(caption_said(says, cx).text_color(t.ink(Tone::Bad.colour(t))))
        })
}
