use std::sync::atomic::{AtomicUsize, Ordering};

use gpui::{Context, IntoElement, Modifiers, Render, TestAppContext, VisualTestContext, Window, size};
use gpui_base::TextSelection;

use super::*;
use crate::ui::theme::{Appearance, TextSize};
use crate::ui::widgets::met;

struct Page(String);

/// A text whose end is still being written.
struct Written(String);

impl Render for Written {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(open_block("it", Kind::Text, self.0.clone()))
    }
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let all = blocks(&self.0).into_iter().enumerate();
        let all: Vec<_> = all.map(|(n, b)| block(n, b.kind, self.0[b.range].to_owned())).collect();
        div().size_full().flex().flex_col().children(all)
    }
}

fn page<'a>(text: &str, cx: &'a mut TestAppContext) -> (Entity<Page>, &'a mut VisualTestContext) {
    shown(Page(text.to_owned()), cx)
}

fn shown<V: Render>(view: V, cx: &mut TestAppContext) -> (Entity<V>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::ui::theme::install(Appearance::Dark, TextSize::default(), cx);
    });
    let mut page = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|_| view);
        page = Some(view.clone());
        gpui_component::Root::new(view, window, cx)
    });
    cx.simulate_resize(size(px(800.), px(900.)));
    (page.unwrap(), cx)
}

fn read_out(cx: &mut VisualTestContext) -> String {
    let all = met(cx);
    let said = all.iter().filter_map(|e| e.value().map(str::to_owned));
    said.collect::<Vec<_>>().join("\n")
}

fn links(cx: &mut VisualTestContext) -> Vec<String> {
    let all = met(cx).into_iter().filter(|e| e.role() == Some(Role::Link));
    all.filter_map(|e| e.label().map(str::to_owned)).collect()
}

// An answer can be steered by what an assistant read: nothing in it may reach out before somebody clicks.
#[gpui::test]
fn an_answer_loads_nothing_and_says_what_it_would_have(cx: &mut TestAppContext) {
    static ASKED: AtomicUsize = AtomicUsize::new(0);
    let client = gpui::http_client::FakeHttpClient::create(|_| async {
        ASKED.fetch_add(1, Ordering::Relaxed);
        Ok(Default::default())
    });
    cx.update(|cx| cx.set_http_client(client));
    let text = "See ![a graph](https://a.example/1.png) and ![](https://a.example/2.png).\n\n\
                <img src=\"https://a.example/3.png\">\n\n\
                Inline <img src=\"https://a.example/4.png\"> and <b>bold</b>, `<b>` and 1 < 2.\n\n\
                - <a href=\"https://a.example/5\">go</a>\n\n\
                [![badge](https://a.example/6.png)](https://a.example/7)\n\n![by name][one]\n\n\
                [one]: https://a.example/8.png";
    let (_, cx) = page(text, cx);
    let said = read_out(cx);
    for part in [
        "See a graph (https://a.example/1.png) and https://a.example/2.png.",
        "<img src=\"https://a.example/3.png\">",
        "Inline <img src=\"https://a.example/4.png\"> and <b>bold</b>, <b> and 1 < 2.",
        "<a href=\"https://a.example/5\">go</a>",
    ] {
        assert!(said.contains(part), "{part} is not in {said}");
    }
    cx.executor().advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    assert_eq!(ASKED.load(Ordering::Relaxed), 0, "something was loaded");
}

#[gpui::test]
fn only_an_address_of_the_web_opens_and_only_on_a_click(cx: &mut TestAppContext) {
    let text = "[notes](https://a.example/notes) [a file](file:///etc/passwd) [run](javascript:alert(1)) \
                [settings](gnome-control-center://sound) [mail](mailto:a@b.example) [here](notes.html)";
    let (_, cx) = page(text, cx);
    assert_eq!(links(cx), ["notes, https://a.example/notes"], "where it leads is said");
    assert!(read_out(cx).contains("a file (file:///etc/passwd)"));
    assert_eq!(cx.opened_url(), None);
    let link = met(cx).into_iter().find(|e| e.role() == Some(Role::Link)).unwrap();
    cx.simulate_click(link.bounds().center(), Modifiers::default());
    assert_eq!(cx.opened_url().as_deref(), Some("https://a.example/notes"));
}

#[gpui::test]
fn an_address_by_itself_opens_too(cx: &mut TestAppContext) {
    let (_, cx) = page("https://a.example/notes", cx);
    let text = met(cx).into_iter().find(|e| e.value().is_some()).unwrap().bounds();
    cx.simulate_click(text.origin + gpui::point(px(20.), px(9.)), Modifiers::default());
    assert_eq!(cx.opened_url().as_deref(), Some("https://a.example/notes"));
    for address in [
        "file:///a",
        "javascript:x",
        "https:a",
        "https://a b",
        "data:text/html,x",
        "/etc",
    ] {
        assert!(!safe::opens(address), "{address}");
    }
}

#[test]
fn what_is_code_keeps_its_tags() {
    let text = "a <i>b</i> `<i>` ``x ` <i>`` <https://a.example>\n```html\n<p>\n```\n<p> ` <p>";
    let shown = "a &lt;i>b&lt;/i> `<i>` ``x ` <i>`` <https://a.example>\n```html\n<p>\n```\n&lt;p> ` &lt;p>";
    assert_eq!(safe::without_tags(text), shown);
}

#[gpui::test]
fn a_selection_reaches_over_blocks_and_outlives_what_comes(cx: &mut TestAppContext) {
    let start = "First **bold** words\n\n```sh\nls -l\n```\n\n- an item\n\nThe last";
    let (view, cx) = page(start, cx);
    let texts: Vec<_> = met(cx).into_iter().filter(|e| e.role() == Some(Role::Label)).collect();
    let of = |said: &str| {
        texts
            .iter()
            .find(|e| e.value().is_some_and(|v| v.contains(said)))
            .unwrap()
            .bounds()
    };
    let from = of("First").origin + gpui::point(px(1.), px(8.));
    let to = of("The last").origin + gpui::point(px(300.), px(12.));
    cx.simulate_mouse_down(from, gpui::MouseButton::Left, Modifiers::default());
    met(cx);
    cx.simulate_mouse_move(to, gpui::MouseButton::Left, Modifiers::default());
    met(cx);
    cx.simulate_mouse_up(to, gpui::MouseButton::Left, Modifiers::default());
    let selected = |cx: &mut VisualTestContext| {
        met(cx);
        cx.update(TextSelection::selected_text)
    };
    let before = selected(cx);
    for part in ["First bold words", "ls -l", "an item", "The last"] {
        assert!(before.contains(part), "{part} is not in {before:?}");
    }
    view.update(cx, |page, cx| {
        page.0.push_str(" words of it\n\nAnd more");
        cx.notify();
    });
    assert!(selected(cx).contains("The last"), "it is gone once more is written");
}

#[gpui::test]
fn what_is_selected_while_it_is_written_stays_when_a_mark_closes(cx: &mut TestAppContext) {
    let (view, cx) = shown(Written("It runs **bef".into()), cx);
    let write = |more: &str, cx: &mut VisualTestContext| {
        view.update(cx, |page, cx| {
            page.0.push_str(more);
            cx.notify();
        });
        met(cx);
    };
    let text = met(cx)
        .into_iter()
        .find(|e| e.role() == Some(Role::Label))
        .unwrap()
        .bounds();
    let from = text.origin + gpui::point(px(1.), px(8.));
    let (left, none) = (gpui::MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_down(from, left, none);
    write("or", cx);
    cx.simulate_mouse_move(from + gpui::point(px(300.), px(0.)), left, none);
    met(cx);
    cx.simulate_mouse_up(from + gpui::point(px(300.), px(0.)), left, none);
    met(cx);
    let selected = cx.update(TextSelection::selected_text);
    assert!(selected.starts_with("It runs bef"), "{selected:?}");
    write("e** you", cx);
    write(" go `on", cx);
    write("` here.", cx);
    assert_eq!(
        cx.update(TextSelection::selected_text),
        selected,
        "nothing took it away"
    );
    cx.update(TextSelection::clear);
    met(cx);
    met(cx);
    assert_eq!(
        read_out(cx),
        "It runs before you go on here.",
        "the rest comes by itself"
    );
}
