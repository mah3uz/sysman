use super::super::assistant::{Assistant, assistant};
use super::super::offer::apart;
use super::*;
use crate::data::agent::local::{Chosen, NAME};
use crate::data::agent::{Agent, Launch};
use crate::data::assist::{Choice, made_up};
use crate::ui::assistants::scene::three_models;
use crate::ui::assistants::tests::Fake;
use crate::ui::assistants::{Assistants, assistants};

fn model(name: &str) -> Chosen {
    Chosen {
        server: three_models()[0].address.clone(),
        model: name.into(),
    }
}

struct Here<'a> {
    shell: Entity<Shell>,
    fake: Fake,
    all: Entity<Assistants>,
    assistant: Entity<Assistant>,
    cx: &'a mut VisualTestContext,
}

/// An answer, two other assistants, and a server with three models that is put first.
fn here(cx: &mut TestAppContext) -> Here<'_> {
    ask_about(&[SOUND]);
    let (shell, cx) = test_window(cx);
    let fake = cx.update(|_, cx| Fake::new(cx));
    fake.serves(three_models());
    let (all, assistant) = cx.update(|_, cx| (assistants(cx), assistant(cx)));
    all.update(cx, |all, cx| all.set_first(NAME, cx));
    assistant.update(cx, |a, _| {
        a.find = made_up::choices;
        a.start = Box::new(|_, _, _, _| unreachable!("nothing was to be sent"));
    });
    open(question("there is no sound"), cx);
    Here {
        shell,
        fake,
        all,
        assistant,
        cx,
    }
}

impl Here<'_> {
    fn title(&mut self) -> String {
        ask_screen(&self.shell, self.cx).read_with(self.cx, |screen, cx| {
            let assistant = screen.assistant.read(cx);
            screen.in_full(&assistant.offer.as_ref().unwrap().choice, cx)
        })
    }

    fn problem(&mut self) -> Option<String> {
        self.assistant.read_with(self.cx, |a, _| {
            let problem = a.offer.as_ref().unwrap().choice.problem();
            problem.map(|problem| problem.title.clone())
        })
    }

    fn choose(&mut self, name: &str) {
        self.all.update(self.cx, |all, cx| all.choose_model(model(name), cx));
        wait(self.cx);
    }
}

#[gpui::test]
fn the_offer_names_the_model_and_follows_another_choice(cx: &mut TestAppContext) {
    let mut it = here(cx);
    click("ask-continue", it.cx);
    assert_eq!(it.title(), "Local model (qwen3.5:9b)");
    it.choose("gemma4:12b");
    assert_eq!(it.title(), "Local model (gemma4:12b)");
    assert!(it.cx.debug_bounds("ask-send-first").is_some());
}

// the one that was to keep the question here must not make room for one that sends it away
#[gpui::test]
fn a_model_that_is_gone_is_said_in_the_offer_and_replaced_by_no_one(cx: &mut TestAppContext) {
    let mut it = here(cx);
    it.choose("mistral-small4:24b");
    let usable = it.assistant.read_with(it.cx, |a, _| a.usable().map(|c| c.name));
    assert_eq!(usable, Some(NAME));
    click("ask-continue", it.cx);
    assert_eq!(it.problem().as_deref(), Some("The model that you chose is not there"));
    assert!(it.cx.debug_bounds("ask-send-first").is_none());
    assert!(it.cx.debug_bounds("ask-model").is_some(), "no way to another one");
    it.choose("qwen3.5:9b");
    assert_eq!(it.problem(), None);
    assert!(it.cx.debug_bounds("ask-send-first").is_some());
}

#[gpui::test]
fn nothing_goes_to_the_model_before_while_another_is_looked_at(cx: &mut TestAppContext) {
    let it = here(cx);
    click("ask-continue", it.cx);
    it.all
        .update(it.cx, |all, cx| all.choose_model(model("gemma4:12b"), cx));
    it.assistant.update(it.cx, |a, cx| {
        assert!(a.waits_for_model(cx));
        a.send(cx);
        assert!(a.talking.is_none() && a.offer.is_some());
    });
}

#[gpui::test]
fn without_a_model_it_is_no_choice_until_the_user_wants_it(cx: &mut TestAppContext) {
    let mut it = here(cx);
    it.fake.serves(vec![]);
    let named = |it: &mut Here| {
        it.assistant.update(it.cx, |a, cx| a.look(cx));
        wait(it.cx);
        let has = |a: &Assistant| a.choices().unwrap().iter().any(|c| c.name == NAME);
        it.assistant.read_with(it.cx, |a, _| has(a))
    };
    assert!(named(&mut it), "the user put it first");
    it.all.update(it.cx, |all, cx| all.set_first("Marlo", cx));
    assert!(!named(&mut it), "who has no model is shown one that can't be used");
}

#[test]
fn what_is_known_against_an_assistant_stands_alone() {
    let caution = |name| {
        let choice = Choice::of(Agent {
            name,
            program: "/nonexistent".into(),
            version: None,
            hosting: Ok(Launch::nowhere()),
        });
        let shared = choice.shared();
        let (text, caution) = apart(&shared.last().unwrap().text);
        assert!(text.ends_with("asks you."), "{text}");
        caution.map(str::to_owned)
    };
    assert_eq!(
        caution("Antigravity").as_deref(),
        Some("Some versions of Antigravity have changed files without asking first.")
    );
    assert!(caution(NAME).is_some_and(|text| text.contains("reach the internet")));
    assert_eq!(caution("Claude"), None);
}
