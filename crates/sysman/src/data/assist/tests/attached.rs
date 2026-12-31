use super::*;
use crate::data::assist::attach::tests::picture;

fn files(texts: &[&str], pictures: usize) -> Attachments {
    let mut files = Attachments::default();
    for _ in 0..pictures {
        files.add(Attachment::pasted("screen.png", picture()).unwrap()).unwrap();
    }
    for text in texts {
        files
            .add(Attachment::pasted("app.log", text.as_bytes().to_vec()).unwrap())
            .unwrap();
    }
    files
}

fn ready(manner: &str) -> Scene {
    let mut scene = Scene::new(manner, |_| "first".into());
    scene.until(idle);
    scene
}

fn notices(assist: &Assist) -> Vec<&Notice> {
    let notices = assist.items().filter_map(|item| match &item.body {
        Body::Notice(notice) => Some(notice),
        _ => None,
    });
    notices.collect()
}

#[test]
fn the_agent_gets_what_was_shown_and_the_talk_still_shows_it() {
    let mut scene = ready("echo with pictures");
    assert_eq!(scene.assist.takes_pictures(), Some(true));
    let files = files(&["password=hunter2 is wrong\n"], 1);
    let shown = files.iter().find_map(Attachment::as_text).unwrap().to_owned();
    scene.assist.say_with("look", files).unwrap();
    scene.until(|a| idle(a) && a.items().len() > 3);
    let said = scene.said();
    assert!(
        said.contains("\"type\":\"image\"") && said.contains("app.log"),
        "{said}"
    );
    assert!(!said.contains("hunter2") && said.contains(shown.trim_end()));
    assert_eq!(scene.assist.attached_bytes(), 0);
    let sent = scene.assist.items().rev().find_map(|item| match &item.body {
        Body::Sent { attached, .. } => Some(attached.clone()),
        _ => None,
    });
    let sent = sent.unwrap();
    assert_eq!(sent.len(), 2, "the talk still says what went along");
    let kept = sent.iter().find_map(|file| file.kept.as_ref()?.as_text());
    assert_eq!(kept, Some(&*shown), "and shows it as it was sent");
    assert!(scene.assist.take_back().is_none());
}

#[test]
fn an_agent_without_eyes_is_told_nothing_and_the_message_stays_with_the_user() {
    let mut scene = ready("echo");
    assert_eq!(scene.assist.takes_pictures(), Some(false));
    let items = scene.assist.items().len();
    let (mut back, notice) = scene.assist.say_with("look", files(&["words"], 1)).unwrap_err();
    assert!(notice.title.contains("can't look at pictures"));
    assert_eq!((back.iter().len(), scene.assist.items().len()), (2, items));
    back.remove_pictures();
    scene.assist.say_with("look", back).unwrap();
    scene.until(|a| idle(a) && a.items().len() > items + 1);
    assert!(scene.said().contains("app.log"));
}

#[test]
fn a_picture_that_the_agent_refuses_does_not_cost_the_message() {
    let mut scene = ready("refuses pictures");
    scene.assist.untold.push(("The command ended well.".into(), vec![]));
    scene.assist.say_with("what is this?", files(&["words"], 1)).unwrap();
    scene.until(|a| a.state == State::Idle && !a.returned.is_empty());
    let said = format!("{:?}", notices(&scene.assist));
    assert!(
        said.contains("does not support image input") && said.contains("leave out the pictures"),
        "{said}"
    );

    let mut draft = scene.assist.take_back().unwrap();
    assert_eq!((draft.text.as_str(), draft.attached.iter().len()), ("what is this?", 2));
    let items = scene.assist.items().len();
    draft.attached.remove_pictures();
    scene.assist.say_with(&draft.text, draft.attached).unwrap();
    scene.until(|a| idle(a) && a.items().len() > items + 1);
    let said = scene.said();
    assert!(said.contains("what is this?") && said.contains("app.log"), "{said}");
    assert!(
        said.contains("The command ended well."),
        "what sysman had to tell is not lost either"
    );
}

#[test]
fn a_picture_with_the_first_question_comes_back_when_the_agent_can_not_see() {
    let (state, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut assist = started(begin("echo", state.path(), vec![]), "why?");
    assist.attach_to_first("why?", files(&[], 1));
    let mut scene = Scene { state, outside, assist };
    scene.until(|a| a.state == State::Idle && !a.returned.is_empty());
    assert_eq!(scene.said(), "", "nothing was sent");
    let notices = notices(&scene.assist);
    assert_eq!(notices.len(), 1);
    assert!(notices[0].title.contains("can't look at pictures"));
    let draft = scene.assist.take_back().unwrap();
    assert_eq!((draft.text.as_str(), draft.attached.iter().len()), ("why?", 1));
}

#[test]
fn a_message_with_files_survives_an_assistant_that_breaks_down() {
    let (state, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut assist = started(begin("crash", state.path(), vec![]), "why?");
    assist.attach_to_first("why?", files(&["words"], 0));
    let mut scene = Scene { state, outside, assist };
    assert!(scene.ending().notice.is_some());
    assert_eq!(scene.assist.take_back().unwrap().attached.iter().len(), 1);
    assert!(scene.assist.take_back().is_none());
}

#[test]
fn files_that_wait_are_bounded_and_go_with_the_talk() {
    let mut scene = ready("echo");
    scene.assist.close();
    let (back, notice) = scene.assist.say_with("look", files(&["words"], 0)).unwrap_err();
    assert!(notice.text.contains("not running") && !back.is_empty());

    let mut scene = Scene::new("hang", |_| "first".into());
    scene.until(|a| a.state == State::Working);
    let large = "x y\n".repeat(25_000);
    let mut sent = 0;
    while scene.assist.say_with("look", files(&[&large, &large], 0)).is_ok() {
        sent += 1;
        assert!(sent < 1000);
    }
    assert!(scene.assist.attached_bytes() <= ATTACHED_BYTES);
    scene.assist.close();
    assert_eq!(scene.assist.attached_bytes(), 0);
}

#[test]
fn a_long_talk_keeps_the_last_files_and_only_the_names_of_the_old_ones() {
    let mut scene = ready("echo");
    let large = "x y\n".repeat(25_000);
    let large = files(&[&large, &large], 0);
    for _ in 0..200 {
        let attached = names(&large);
        let body = Body::Sent {
            text: String::new(),
            by_user: true,
            attached,
        };
        scene.assist.push(body);
        scene.assist.keep_the_last_files();
    }
    let all = scene.assist.items().flat_map(|item| match &item.body {
        Body::Sent { attached, .. } => &attached[..],
        _ => &[],
    });
    let all: Vec<_> = all.collect();
    let bytes: usize = all.iter().filter_map(|f| f.kept.as_ref()).map(Attachment::bytes).sum();
    assert!(bytes <= ATTACHED_BYTES, "{bytes}");
    assert!(all.first().unwrap().kept.is_none() && all.last().unwrap().kept.is_some());
    assert!(all.iter().all(|f| f.name == "app.log" && f.size.contains("KB")));
}

fn sent(assist: &Assist) -> Vec<&str> {
    let sent = assist.items().filter_map(|item| match &item.body {
        Body::Sent { text, .. } => Some(text.as_str()),
        _ => None,
    });
    sent.collect()
}

#[test]
fn a_stop_before_the_assistant_runs_keeps_the_first_message_with_the_user() {
    let (state, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (go, waits) = mpsc::channel::<()>();
    let mut begin = begin("echo", state.path(), vec![]);
    let open = begin.open;
    begin.open = Box::new(move || {
        waits.recv().ok();
        open()
    });
    let mut assist = started(begin, "why?");
    assist.attach_to_first("why?", files(&["words"], 0));
    let mut scene = Scene { state, outside, assist };
    scene.assist.stop();
    let draft = scene.assist.take_back().unwrap();
    assert_eq!((draft.text.as_str(), draft.attached.iter().len()), ("why?", 1));
    assert!(
        sent(&scene.assist).is_empty(),
        "the talk does not show as sent what was not"
    );
    go.send(()).unwrap();
    scene.until(idle);
    thread::sleep(Duration::from_millis(200));
    scene.assist.poll();
    assert_eq!(scene.said(), "", "nothing leaves after the stop");

    scene.assist.say_with(&draft.text, draft.attached).unwrap();
    scene.until(|a| idle(a) && a.items().len() > 1);
    assert!(scene.said().contains("why?"));
}

#[test]
fn after_a_stop_before_the_start_another_message_can_take_its_place() {
    let mut scene = Scene::new("echo", |_| "first".into());
    assert!(scene.assist.say_with("too early", files(&["words"], 0)).is_err());
    scene.assist.stop();
    scene.assist.say_with("second", files(&["words"], 0)).unwrap();
    scene.until(|a| idle(a) && a.items().len() > 1);
    let said = scene.said();
    assert!(said.contains("second") && !said.contains("first"), "{said}");
}

#[test]
fn messages_that_wait_when_the_user_presses_stop_come_back_and_never_leave() {
    let mut scene = Scene::runs(|_| "true".into());
    scene.card();
    scene.assist.say_with("with a file", files(&["words"], 0)).unwrap();
    scene.assist.say("only words");
    scene.assist.stop();
    scene.until(|a| idle(a) && a.returned.len() == 2);
    let back = [(); 2].map(|()| scene.assist.take_back().unwrap());
    assert_eq!(back.each_ref().map(|d| d.text.as_str()), ["with a file", "only words"]);
    assert_eq!(back[0].attached.iter().len(), 1);
    assert_eq!(sent(&scene.assist).len(), 1, "{:?}", sent(&scene.assist));
    thread::sleep(Duration::from_millis(200));
    scene.assist.poll();
    let said = scene.said();
    assert!(!said.contains("with a file") && !said.contains("only words"), "{said}");
}

#[test]
fn each_message_is_heard_or_comes_back_however_quick_the_stop_is() {
    let mut scene = ready("echo");
    let mut back = 0;
    for n in 0..40 {
        scene.assist.say(&format!("message {n}."));
        thread::sleep(Duration::from_micros(n * 50));
        scene.assist.stop();
        scene.until(idle);
        let shown = sent(&scene.assist).iter().any(|t| t.contains(&format!("message {n}.")));
        let returned = scene.assist.take_back();
        assert_ne!(shown, returned.is_some(), "{n}");
        if returned.is_some() {
            back += 1;
            assert!(!scene.said().contains(&format!("message {n}.")), "{n}");
        }
    }
    println!("{back} of 40 came back");
}

#[test]
fn what_sysman_had_to_tell_is_told_later_when_a_stop_was_faster() {
    let mut scene = Scene::new("hang", |_| "first".into());
    scene.until(|a| a.state == State::Working);
    scene.assist.untold.push(("The command ended well.".into(), vec![]));
    scene.assist.send(None, Attachments::default());
    scene.assist.stop();
    scene.until(|a| !a.untold.is_empty());
    assert_eq!(scene.assist.untold[0].0, "The command ended well.");
    assert!(scene.assist.take_back().is_none(), "the user did not write it");
}
