use std::fs;

use gpui::{ClipboardItem, ExternalPaths, FileDropEvent, Focusable, Image, ImageFormat, point, px, size};

use super::super::assistant::assistant;
use super::with_assistant::draw;
use super::*;
use crate::data::agent::setup::{Outcome, Problem};
use crate::data::asks;
use crate::data::assist::{Body, State, made_up, tests::fake};
use crate::ui::assistants::tests::Fake;

const LOG: &str = "the cable is loose\n";

struct Bare<'a> {
    shell: Entity<Shell>,
    fake: Fake,
    folder: tempfile::TempDir,
    cx: &'a mut VisualTestContext,
}

/// The first page of Ask, with Claude on the computer but not connected.
fn bare(cx: &mut TestAppContext) -> Bare<'_> {
    ask_about(&[SOUND, SOUND]);
    let (shell, cx) = test_window(cx);
    let fake = cx.update(|_, cx| Fake::new(cx));
    open(Link::default(), cx);
    let folder = tempfile::tempdir().unwrap();
    Bare {
        shell,
        fake,
        folder,
        cx,
    }
}

impl Bare<'_> {
    fn drop_file(&mut self, name: &str) {
        let file = self.folder.path().join(name);
        fs::write(&file, LOG).unwrap();
        let position = point(px(400.), px(300.));
        let paths = ExternalPaths([file].into_iter().collect());
        self.cx.simulate_event(FileDropEvent::Entered { position, paths });
        self.cx.simulate_event(FileDropEvent::Submit { position });
        wait(self.cx);
    }

    fn waiting(&mut self) -> Vec<String> {
        help(&self.shell, self.cx).read_with(self.cx, |help, cx| {
            let tray = &help.assistant.read(cx).tray;
            tray.entries.iter().map(|e| e.name.clone()).collect()
        })
    }

    /// From here on one is ready that says back what it gets.
    fn set_up(&mut self) {
        let state = self.folder.path().join("state");
        fs::create_dir(&state).unwrap();
        self.cx.update(|_, cx| {
            assistant(cx).update(cx, |a, _| {
                a.find = made_up::choices;
                a.start =
                    Box::new(move |_, first, files, about| Ok(fake("echo with pictures", first, files, about, &state)));
            });
            self.fake.ends(Outcome::Done, cx);
        });
        wait(self.cx);
    }

    fn sees(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    fn said(&mut self) -> String {
        let all = met(self.cx);
        let texts = all.iter().flat_map(|e| [e.label(), e.value()]);
        texts.flatten().collect::<Vec<_>>().join("\n")
    }

    fn heard(&mut self) -> String {
        self.cx.update(|_, cx| {
            let assistant = assistant(cx).read(cx);
            let items = assistant.talking.iter().flat_map(|t| t.assist.items());
            let words = items.filter_map(|item| match &item.body {
                Body::Words(words) => Some(words.text.clone()),
                _ => None,
            });
            words.collect()
        })
    }

    fn until_idle(&mut self) {
        let start = std::time::Instant::now();
        while !self.cx.update(|_, cx| {
            let talking = &assistant(cx).read(cx).talking;
            talking
                .as_ref()
                .is_some_and(|t| matches!(t.assist.state(), State::Idle))
        }) {
            assert!(start.elapsed() < super::with_assistant::LONGEST, "it never answered");
            self.cx.executor().advance_clock(POLL);
            draw(self.cx);
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[gpui::test]
fn one_click_on_the_first_page_connects_and_says_when_it_is_ready(cx: &mut TestAppContext) {
    let mut bare = bare(cx);
    click("assistant-Claude", bare.cx);
    assert_eq!(bare.fake.asked(), ["start Claude"]);
    assert!(bare.said().contains("Setting up Claude. Fetching the connector."));
    assert!(bare.sees("assistant-stop"));
    bare.set_up();
    assert!(bare.said().contains("Claude: Ready. Continue with Claude in Ask."));
    open(question("there is no sound"), bare.cx);
    assert!(!bare.sees("help-assistant") && !bare.sees("help-answer-assistant"));
    assert!(bare.sees("help-continue"), "Ask did not look again who is there");
}

#[gpui::test]
fn the_line_that_was_sent_away_stays_away(cx: &mut TestAppContext) {
    let mut bare = bare(cx);
    assert!(bare.sees("help-assistant"));
    click("help-assistant-close", bare.cx);
    assert!(!bare.sees("help-assistant"));
    let help = help(&bare.shell, bare.cx);
    help.update(bare.cx, |help, cx| help.start_over(cx));
    wait(bare.cx);
    assert!(!bare.sees("help-assistant"), "it is back with a new question");
    open(question("there is no sound"), bare.cx);
    assert!(bare.sees("help-answer-assistant"), "after an answer it is the way on");
}

#[gpui::test]
fn who_has_one_ready_sees_no_line(cx: &mut TestAppContext) {
    let mut bare = bare(cx);
    bare.set_up();
    assert!(!bare.sees("help-assistant"));
}

#[gpui::test]
fn below_an_answer_a_failure_can_be_tried_again_where_it_is_said(cx: &mut TestAppContext) {
    let mut bare = bare(cx);
    open(question("there is no sound"), bare.cx);
    *bare.fake.outcome.lock().unwrap() = Some(Outcome::Failed(Problem::NoNetwork));
    click("assistant-Claude", bare.cx);
    assert!(bare.said().contains(&Problem::NoNetwork.text()));
    click("assistant-Claude", bare.cx);
    assert_eq!(bare.fake.asked().len(), 2);
}

// what is dropped before there is somebody for it must neither be lost nor go anywhere unseen
#[gpui::test]
fn files_wait_for_an_assistant_and_go_with_the_first_message_but_not_into_the_history(cx: &mut TestAppContext) {
    let kept = tempfile::tempdir().unwrap();
    asks::INSTEAD.set(kept.path().join("asks"));
    let mut bare = bare(cx);
    bare.drop_file("app.log");
    let image = Image::from_bytes(ImageFormat::Png, {
        let mut out = std::io::Cursor::new(vec![]);
        image::RgbImage::new(20, 20)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    });
    bare.cx.write_to_clipboard(ClipboardItem::new_image(&image));
    let field = help(&bare.shell, bare.cx).read_with(bare.cx, |h, _| h.input.clone().unwrap());
    bare.cx.update(|window, cx| field.focus_handle(cx).focus(window, cx));
    bare.cx.simulate_keystrokes("ctrl-v");
    wait(bare.cx);
    let both = ["app.log", "Pasted picture.png"];
    assert_eq!(bare.waiting(), both);
    assert!(
        bare.said()
            .contains("Only an assistant can look at files. These wait here")
    );

    click("assistant-Claude", bare.cx);
    assert_eq!(bare.waiting(), both, "lost while it is connected");
    bare.set_up();
    assert!(bare.said().contains("waits until you continue with Marlo"));

    let help = help(&bare.shell, bare.cx);
    help.update(bare.cx, |help, cx| help.ask_words("there is no sound", cx));
    wait(bare.cx);
    assert_eq!(bare.waiting(), both, "lost with the question");
    click("help-continue", bare.cx);
    assert_eq!(bare.waiting(), both, "they are not shown before they are sent");
    assert_eq!(fs::read_dir(bare.folder.path().join("state")).unwrap().count(), 0);
    click("help-send-first", bare.cx);
    bare.until_idle();
    let heard = bare.heard();
    assert!(
        heard.contains("the cable is loose") && heard.contains("\"image\""),
        "{heard}"
    );
    assert!(bare.waiting().is_empty(), "they would go along a second time");

    bare.cx.update(|_, cx| assistant(cx).update(cx, |a, _| a.save_shown()));
    wait(bare.cx);
    let id = &asks::list().unwrap().talks[0].id;
    let talk = asks::read(id).unwrap();
    let lines = talk.asks.iter().flat_map(|ask| &ask.talk);
    let own: String = lines
        .filter(|l| l.by == asks::By::User)
        .map(|l| l.text.as_str())
        .collect();
    assert!(own.contains("app.log"), "its name says what was sent: {own}");
    assert!(!own.contains("the cable is loose"), "what is in the file is kept");
}

#[gpui::test]
fn the_clip_first_says_who_can_look_at_files(cx: &mut TestAppContext) {
    let mut bare = bare(cx);
    click("help-add-file", bare.cx);
    assert!(
        !bare.cx.did_prompt_for_paths(),
        "a file is picked that nobody can look at"
    );
    assert!(bare.said().contains("Only an assistant can look at files"));
    assert!(bare.sees("assistant-Claude"));
    click("help-add-file", bare.cx);
    assert!(bare.cx.did_prompt_for_paths());
}

#[gpui::test]
fn the_clip_picks_at_once_where_one_is_ready(cx: &mut TestAppContext) {
    let mut bare = bare(cx);
    bare.set_up();
    click("help-add-file", bare.cx);
    assert!(bare.cx.did_prompt_for_paths());
}

#[gpui::test]
fn files_of_a_new_page_follow_to_the_conversation_that_is_opened(cx: &mut TestAppContext) {
    let kept = tempfile::tempdir().unwrap();
    asks::INSTEAD.set(kept.path().join("asks"));
    let mut bare = bare(cx);
    open(question("there is no sound"), bare.cx);
    let id = bare
        .cx
        .update(|_, cx| assistant(cx).read(cx).shown().unwrap().to_owned());
    bare.drop_file("old.log");
    help(&bare.shell, bare.cx).update(bare.cx, |help, cx| help.start_over(cx));
    wait(bare.cx);
    assert!(bare.waiting().is_empty(), "they belong to the other conversation");
    bare.drop_file("new.log");
    bare.cx
        .update(|_, cx| assistant(cx).update(cx, |a, cx| a.show(&id, cx)));
    wait(bare.cx);
    assert_eq!(bare.waiting(), ["old.log", "new.log"]);
}

#[gpui::test]
fn the_one_to_use_first_is_the_one_that_is_offered(cx: &mut TestAppContext) {
    let mut bare = bare(cx);
    bare.set_up();
    let offered = |cx: &mut VisualTestContext| cx.update(|_, cx| assistant(cx).read(cx).usable().map(|c| c.name));
    assert_eq!(offered(bare.cx), Some("Marlo"));
    let choose = |name: &str, cx: &mut VisualTestContext| {
        cx.update(|_, cx| assistants(cx).update(cx, |all, cx| all.set_first(name, cx)));
        wait(cx);
    };
    let second = made_up::choices()
        .iter()
        .filter(|c| c.problem().is_none())
        .nth(1)
        .map(|c| c.name);
    if let Some(second) = second {
        choose(second, bare.cx);
        assert_eq!(offered(bare.cx), Some(second));
    }
    choose("Nobody", bare.cx);
    assert_eq!(
        offered(bare.cx),
        Some("Marlo"),
        "one that is gone leaves Ask without any"
    );
}

#[gpui::test]
fn all_of_it_has_a_name_and_fits_a_small_window(cx: &mut TestAppContext) {
    let mut bare = bare(cx);
    bare.drop_file("a very long name of a file that a program made up by itself.log");
    let mut small = arrives(Request::Ask(About::Nothing), bare.cx);
    small.simulate_resize(size(px(380.), px(480.)));
    draw(&mut small);
    assert_eq!(nameless(&met(&mut small)), Vec::<String>::new());
    for selector in ["help-add-file", "assistant-Claude"] {
        let at = small.debug_bounds(selector).expect(selector);
        assert!(at.right() <= px(380.), "{selector} is cut off: {at:?}");
    }
}
