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
fn the_agent_gets_what_was_shown_and_then_nothing_of_it_is_kept() {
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
    assert_eq!(sent.unwrap().len(), 2, "the talk still says what went along");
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
    assert!(scene.said().contains("attachment:app.log"));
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
    assert!(
        said.contains("what is this?") && said.contains("attachment:app.log"),
        "{said}"
    );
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
