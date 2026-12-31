use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use gpui::{ClipboardItem, ExternalPaths, FileDropEvent, Image, ImageFormat, point, px};
use gpui_component::WindowExt;
use sha2::{Digest, Sha256};

use super::super::tray::{Source, named};
use super::with_assistant::{COMMAND, LONGEST, Scene, draw, tap};
use super::*;
use crate::data::assist::{Body, Portal, State};

const LOG: &str = "the cable is loose\npassword=hunter2 was wrong\nit gave up\n";

fn shot(width: u32) -> Vec<u8> {
    let picture = image::RgbImage::from_fn(width, 20, |x, y| image::Rgb([x as u8, y as u8, 7]));
    let mut out = std::io::Cursor::new(vec![]);
    picture.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn picture(name: &str) -> Source {
    Source::Pasted(name.into(), shot(40))
}

fn log(name: &str) -> Source {
    Source::Pasted(name.into(), LOG.into())
}

impl Scene<'_> {
    fn add(&mut self, sources: Vec<Source>) {
        self.assistant.update(self.cx, |a, cx| a.add(sources, cx));
        draw(self.cx);
    }

    fn tray(&mut self) -> Vec<String> {
        self.assistant
            .read_with(self.cx, |a, _| a.tray.entries.iter().map(|e| e.name.clone()).collect())
    }

    fn refused(&mut self) -> String {
        self.assistant.read_with(self.cx, |a, _| {
            let all = a.tray.refused.iter().map(|n| format!("{}. {}", n.title, n.text));
            all.collect::<Vec<_>>().join(" ")
        })
    }

    fn idle(&mut self) {
        self.until(|a| matches!(a.talking.as_ref().unwrap().assist.state(), State::Idle));
    }

    /// Every message as it came to the fake assistant, which says it back. Passwords in it are masked once more.
    fn heard(&mut self) -> Vec<String> {
        self.assistant.read_with(self.cx, |a, _| {
            let items = a.talking.iter().flat_map(|t| t.assist.items());
            let words = items.filter_map(|item| match &item.body {
                Body::Words(words) => Some(words.text.clone()),
                _ => None,
            });
            words.collect()
        })
    }

    fn talks<'a>(manner: &'static str, cx: &'a mut TestAppContext) -> Scene<'a> {
        let mut scene = Scene::new(manner, cx);
        click("help-continue", scene.cx);
        click("help-send-first", scene.cx);
        scene.idle();
        scene
    }

    fn press_tile(&mut self, n: usize, what: &str) {
        let key = self.assistant.read_with(self.cx, |a, _| a.tray.entries[n].key);
        let name: &'static str = format!("help-file{what}-{key}").leak();
        click(name, self.cx);
    }
}

/// The line that stands before and after a text that is sent, made from all of its bytes.
fn mark(text: &str) -> String {
    let sum = Sha256::digest(text.as_bytes());
    sum[..16].iter().map(|b| format!("{b:02x}")).collect()
}

#[gpui::test]
fn what_is_shown_is_what_is_sent_and_nothing_is_sent_by_adding_it(cx: &mut TestAppContext) {
    let mut scene = Scene::new("echo with pictures", cx);
    click("help-continue", scene.cx);
    scene.add(vec![picture("screen.png"), log("app.log")]);
    assert_eq!(scene.tray(), ["screen.png", "app.log"]);
    scene.pass(LONGEST);
    let started = fs::read_dir(scene.folder.join("state")).unwrap().count();
    assert_eq!(started, 0, "adding a file is no agreement to send it");

    let (seen, text) = scene.assistant.read_with(scene.cx, |a, _| {
        let files: Vec<_> = a.tray.files().cloned().collect();
        let picture = files[0].as_picture().unwrap().1.to_vec();
        (picture, files[1].as_text().unwrap().to_owned())
    });
    scene.press_tile(1, "");
    let shown = met(scene.cx)
        .iter()
        .filter_map(|e| e.value().map(str::to_owned))
        .any(|v| v == text);
    assert!(shown, "the sheet shows something else than what is sent");
    assert!(!text.contains("hunter2") && text.contains("it gave up"), "{text}");
    scene.cx.simulate_keystrokes("escape");
    wait(scene.cx);

    click("help-send-first", scene.cx);
    scene.idle();
    let heard = scene.heard();
    assert_eq!(heard.len(), 1);
    let picture = format!("\"data\":\"{}\"", BASE64_STANDARD.encode(seen));
    assert!(
        heard[0].contains(&picture),
        "another picture than the one that was seen"
    );
    assert!(
        heard[0].contains(&mark(&text)),
        "another text than the one that was read"
    );
    assert!(scene.tray().is_empty(), "it would go along a second time");
}

#[gpui::test]
fn what_was_taken_out_is_not_sent_and_the_talk_shows_what_was(cx: &mut TestAppContext) {
    let mut scene = Scene::talks("echo with pictures", cx);
    scene.add(vec![picture("secret.png"), log("app.log")]);
    scene.press_tile(0, "-remove");
    assert_eq!(scene.tray(), ["app.log"]);
    scene.write("look");
    click("help-say", scene.cx);
    scene.idle();
    let heard = scene.heard();
    let last = heard.last().unwrap();
    assert!(!last.contains("\"image\"") && !last.contains("secret.png") && last.contains("app.log"));
    let said = names(&met(scene.cx), Role::Button);
    let tile = said
        .iter()
        .find(|n| n.contains("was sent"))
        .expect("a tile in the talk");
    assert!(tile.starts_with("Text file app.log"), "{tile}");
}

#[gpui::test]
fn a_stop_gives_back_the_words_and_the_files_and_they_are_sent_once(cx: &mut TestAppContext) {
    let mut scene = Scene::command(COMMAND, cx);
    scene.write("Look at the cable too");
    scene.add(vec![log("app.log")]);
    click("help-say", scene.cx);
    assert!(
        scene.tray().is_empty() && scene.written().is_empty(),
        "it waits to be sent"
    );
    scene.add(vec![log("later.log")]);
    click("help-stop", scene.cx);
    scene.idle();
    assert_eq!(scene.written(), "Look at the cable too");
    assert_eq!(scene.tray(), ["app.log", "later.log"], "a file of the user is lost");
    let sent = scene.assistant.read_with(scene.cx, |a, _| {
        let items = a.talking.iter().flat_map(|t| t.assist.items());
        items
            .filter(|i| matches!(&i.body, Body::Sent { attached, .. } if !attached.is_empty()))
            .count()
    });
    assert_eq!(sent, 0, "the talk shows as sent what came back");
}

#[gpui::test]
fn a_first_message_that_failed_is_offered_once_with_its_files(cx: &mut TestAppContext) {
    let mut scene = Scene::new("crash", cx);
    click("help-continue", scene.cx);
    scene.add(vec![log("app.log")]);
    click("help-send-first", scene.cx);
    scene.until(|a| a.talking.as_ref().unwrap().ending().is_some());
    assert_eq!(scene.tray(), ["app.log"]);
    click("help-restart", scene.cx);
    assert_eq!(scene.tray(), ["app.log"], "the same file would be sent twice");
    assert_eq!(scene.written(), "", "the first message would be sent twice");
}

#[gpui::test]
fn who_can_not_see_gets_no_picture_and_only_the_user_takes_it_out(cx: &mut TestAppContext) {
    let mut scene = Scene::talks("echo", cx);
    scene.add(vec![picture("screen.png"), log("app.log")]);
    let all = met(scene.cx);
    let said = names(&all, Role::Button);
    let tile = "Picture screen.png is not sent, because Marlo can't look at pictures";
    assert!(said.iter().any(|n| n == tile), "{said:?}");
    assert!(scene.heard().len() == 1, "it is said before anything is sent");
    scene.write("what is this?");
    click("help-say", scene.cx);
    scene.idle();
    let heard = scene.heard();
    let last = heard.last().unwrap();
    assert!(last.contains("app.log") && !last.contains("\"image\"") && !last.contains("screen.png"));
    assert_eq!(scene.tray(), ["screen.png"]);
    click("help-say", scene.cx);
    assert_eq!(
        scene.heard().len(),
        heard.len(),
        "there is nothing left that could be sent"
    );
}

#[gpui::test]
fn a_picture_for_a_first_message_comes_back_when_nobody_can_see_it(cx: &mut TestAppContext) {
    let mut scene = Scene::new("echo", cx);
    click("help-continue", scene.cx);
    scene.add(vec![picture("screen.png")]);
    let said = announced(&met(scene.cx)).join(" ");
    assert!(
        said.contains("only once Marlo runs whether it looks at pictures"),
        "{said}"
    );
    click("help-send-first", scene.cx);
    scene.until(|a| !a.tray.entries.is_empty());
    assert_eq!(scene.tray(), ["screen.png"]);
    assert!(scene.heard().is_empty() && scene.written().starts_with("The question"));
}

#[gpui::test]
fn text_is_pasted_as_text_and_a_picture_or_a_file_beside_it(cx: &mut TestAppContext) {
    let mut scene = Scene::talks("echo with pictures", cx);
    let file = scene.folder.join("app.log");
    fs::write(&file, LOG).unwrap();
    let paste = |item: ClipboardItem, scene: &mut Scene| {
        scene.cx.write_to_clipboard(item);
        let field = help(&scene.shell, scene.cx).read_with(scene.cx, |h, _| h.writing.clone().unwrap());
        scene.cx.update(|window, cx| field.focus_handle(cx).focus(window, cx));
        scene.cx.simulate_keystrokes("ctrl-v");
        draw(scene.cx);
    };
    let words = file.display().to_string();
    paste(ClipboardItem::new_string(words.clone()), &mut scene);
    assert_eq!(scene.written(), words, "even the name of a file is only text");
    assert!(scene.tray().is_empty());
    click("help-add-named", scene.cx);
    assert_eq!(scene.tray(), ["app.log"], "a file manager copies a file as its name");
    scene.press_tile(0, "-remove");
    for _ in 0..2 {
        let image = Image::from_bytes(ImageFormat::Png, shot(30));
        paste(ClipboardItem::new_image(&image), &mut scene);
    }
    let paths = ExternalPaths([file].into_iter().collect());
    let item = ClipboardItem {
        entries: vec![gpui::ClipboardEntry::ExternalPaths(paths)],
    };
    paste(item, &mut scene);
    assert_eq!(scene.written(), words, "a file is no text");
    assert_eq!(scene.tray(), ["Pasted picture.png", "Pasted picture 2.png", "app.log"]);
}

#[gpui::test]
fn what_does_not_fit_is_refused_with_the_reason_and_the_rest_stays(cx: &mut TestAppContext) {
    let mut scene = Scene::talks("echo with pictures", cx);
    fs::write(scene.folder.join("blob"), [0, 159, 146, 150]).unwrap();
    let folder = scene.folder.clone();
    let from = |name: &str| Source::File(folder.join(name));
    scene.add(vec![log("app.log"), from("state"), from("not there"), from("blob")]);
    assert_eq!(scene.tray(), ["app.log"]);
    let why = scene.refused();
    for part in ["It is a folder", "not there can't be added", "neither plain text nor"] {
        assert!(why.contains(part), "{part:?} is missing: {why}");
    }
    assert!(announced(&met(scene.cx)).join(" ").contains("It is a folder"));

    scene.add((0..5).map(|n| picture(&format!("{n}.png"))).collect());
    assert_eq!(scene.tray().len(), 5, "four pictures and the log");
    assert_eq!(scene.refused(), "4.png was not added. A message can have 4 pictures.");
    scene.add((0..300).map(|n| log(&format!("{n}.log"))).collect());
    assert_eq!(scene.tray().len(), 12);
    assert!(
        scene.refused().contains("293 files were not added"),
        "{}",
        scene.refused()
    );
}

#[gpui::test]
fn nothing_is_sent_while_a_file_is_read_and_it_can_be_taken_out_meanwhile(cx: &mut TestAppContext) {
    let mut scene = Scene::talks("echo with pictures", cx);
    let said = scene.heard().len();
    let key = scene.assistant.update(scene.cx, |a, cx| {
        a.add(vec![log("app.log")], cx);
        assert!(a.tray.reading());
        a.talk.words = "look".into();
        assert!(!a.say(cx), "it was not seen yet, and would be missing");
        a.tray.entries[0].key
    });
    // before the reading has ended
    scene.assistant.update(scene.cx, |a, cx| a.take_out(key, cx));
    draw(scene.cx);
    assert!(scene.tray().is_empty(), "it came back by itself");
    scene.idle();
    assert_eq!(scene.heard().len(), said);
}

#[gpui::test]
fn a_file_of_an_earlier_talk_never_comes_into_the_next(cx: &mut TestAppContext) {
    let mut scene = Scene::new("echo with pictures", cx);
    let first = asked(&scene.shell, scene.cx)[0].clone();
    scene.assistant.update(scene.cx, |a, cx| {
        a.offer(&first, cx);
        a.add(vec![log("private.log")], cx);
        a.clear(cx);
        a.offer(&first, cx);
        a.add(vec![log("app.log")], cx);
    });
    draw(scene.cx);
    assert_eq!(scene.tray(), ["app.log"]);
}

#[gpui::test]
fn go_on_sends_nothing_but_these_words(cx: &mut TestAppContext) {
    let mut scene = Scene::talks("echo with pictures", cx);
    scene.add(vec![log("app.log")]);
    scene.assistant.update(scene.cx, |a, cx| a.go_on(cx));
    scene.idle();
    let heard = scene.heard();
    let last = heard.last().unwrap();
    assert!(last.contains("go on") && !last.contains("app.log"), "{last}");
    assert_eq!(scene.tray(), ["app.log"]);
}

#[gpui::test]
fn files_can_be_dropped_anywhere_on_the_page(cx: &mut TestAppContext) {
    let mut scene = Scene::talks("echo with pictures", cx);
    let file = scene.folder.join("app.log");
    fs::write(&file, LOG).unwrap();
    let position = point(px(400.), px(300.));
    let paths = ExternalPaths([file].into_iter().collect());
    scene.cx.simulate_event(FileDropEvent::Entered { position, paths });
    draw(scene.cx);
    assert!(scene.tray().is_empty(), "it is only held over the page");
    scene.cx.simulate_event(FileDropEvent::Submit { position });
    draw(scene.cx);
    assert_eq!(scene.tray(), ["app.log"]);
}

#[gpui::test]
fn delete_takes_a_tile_out_and_the_focus_goes_to_its_neighbour(cx: &mut TestAppContext) {
    let mut scene = Scene::talks("echo with pictures", cx);
    scene.add(vec![log("a.log"), log("b.log"), log("c.log")]);
    let help = help(&scene.shell, scene.cx);
    let on = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            let help = help.read(cx);
            if help.writing.as_ref().unwrap().focus_handle(cx).is_focused(window) {
                return "the field".to_owned();
            }
            let tiles = help.assistant.read(cx).tray.entries.iter();
            let tile = tiles.into_iter().find(|e| e.focus.is_focused(window));
            tile.map_or_else(String::new, |e| e.name.clone())
        })
    };
    for _ in 0..80 {
        scene.cx.simulate_keystrokes("tab");
        draw(scene.cx);
        if on(scene.cx) == "b.log" {
            break;
        }
    }
    assert_eq!(on(scene.cx), "b.log", "Tab never comes to it");
    tap("delete", scene.cx);
    assert_eq!(scene.tray(), ["a.log", "c.log"]);
    assert_eq!(on(scene.cx), "c.log");
    tap("delete", scene.cx);
    assert_eq!(on(scene.cx), "a.log", "the last one has its neighbour before it");
    tap("enter", scene.cx);
    wait(scene.cx);
    assert!(
        scene.cx.update(WindowExt::has_active_dialog),
        "Enter shows what is sent"
    );
    scene.cx.simulate_keystrokes("escape");
    wait(scene.cx);
    tap("delete", scene.cx);
    assert!(scene.tray().is_empty());
    assert_eq!(on(scene.cx), "the field");
}

#[gpui::test]
fn without_an_assistant_it_is_said_that_only_words_help(cx: &mut TestAppContext) {
    ask_about(&[SOUND]);
    let (shell, cx) = test_window(cx);
    open(Link::default(), cx);
    let help = help(&shell, cx);
    help.update(cx, |help, cx| help.take_in(vec![picture("screen.png")], cx));
    draw(cx);
    let said = announced(&met(cx)).join(" ");
    assert!(said.contains("sysman's own answer uses only text"), "{said}");
    help.read_with(cx, |help, cx| {
        assert!(
            help.assistant.read(cx).tray.is_empty(),
            "it would be sent later, unseen"
        );
    });
}

struct Desktop(PathBuf);

impl Portal for Desktop {
    fn is_there(&self) -> bool {
        true
    }

    fn screenshot(&self) -> Result<Option<String>, String> {
        Ok(Some(format!("file://{}", self.0.display())))
    }
}

#[gpui::test]
fn a_screenshot_is_offered_only_where_the_desktop_takes_one_and_is_added_not_sent(cx: &mut TestAppContext) {
    let mut scene = Scene::talks("echo with pictures", cx);
    assert!(
        scene.cx.debug_bounds("help-screenshot").is_none(),
        "no desktop here takes one"
    );
    let file = scene.folder.join("Shot.png");
    fs::write(&file, shot(50)).unwrap();
    scene.assistant.update(scene.cx, |a, cx| {
        (a.portal, a.camera) = (Arc::new(Desktop(file.clone())), Some(true));
        cx.notify();
    });
    draw(scene.cx);
    let said = scene.heard().len();
    click("help-screenshot", scene.cx);
    scene.until(|a| !a.shooting());
    assert_eq!(scene.tray(), ["Shot.png"]);
    assert!(scene.heard().len() == said && file.exists());
}

#[test]
fn only_a_text_that_is_nothing_but_names_of_files_offers_them() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("a file.log");
    fs::write(&file, LOG).unwrap();
    let path = file.display().to_string();
    let address = format!("file://{}", path.replace(' ', "%20"));
    assert_eq!(named(&format!("{address}\n{path}\n")), [file.clone(), file.clone()]);
    let others = [
        format!("look at {path}"),
        format!("{path}\nand tell me why"),
        folder.path().display().to_string(),
        "/not/there".into(),
        format!("{path}\n").repeat(13),
        String::new(),
    ];
    for text in others {
        assert!(named(&text).is_empty(), "{text:?}");
    }
}
