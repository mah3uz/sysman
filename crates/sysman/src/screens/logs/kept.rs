use gpui::{App, Context, FocusHandle, ScrollStrategy};
use journal::findings::FindingKind;

use jiff::tz::TimeZone;

use super::model::{Controls, Span};
use super::{Logs, Pending, chips, find, line_key, picker};
use crate::data::logs::{Scope, Span as Reach, without_times};
use crate::ui::context::{Link, Subject};
use crate::ui::places::{self, Keep};
use crate::ui::widgets::range::Period;

/// Rows and findings are named by content: their places in the index change with every scan.
#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
    pub(super) span: Span,
    pub(super) seen: Option<Period>,
    pub(super) text: String,
    pub(super) controls: Controls,
    pub(super) follow: bool,
    pub(super) folded: bool,
    pub(super) files_open: bool,
    pub(super) similar: bool,
    pub(super) new: bool,
    pub(super) at_us: Option<u64>,
    pub(super) back: Back,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Back {
    pub(super) selected: Option<(u64, u64)>,
    pub(super) top_us: Option<u64>,
    finding: Option<Narrowed>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Narrowed {
    kind: FindingKind,
    first_us: u64,
    folded: bool,
}

impl Default for Kept {
    fn default() -> Self {
        Self {
            span: Span::ThisBoot,
            seen: None,
            text: String::new(),
            controls: Controls::default(),
            follow: true,
            folded: false,
            files_open: false,
            similar: false,
            new: false,
            at_us: None,
            back: Back::default(),
        }
    }
}

impl Kept {
    /// A link drops the old filters, which could hide what it points at.
    pub(super) fn at(self, link: &Link) -> Self {
        let query = match &link.subject {
            Some(Subject::LogQuery(text)) => Some(text.clone()),
            _ => None,
        };
        if query.is_none() && link.at_us.is_none() {
            return self;
        }
        Self {
            text: query.unwrap_or_default(),
            at_us: link.at_us,
            span: if link.at_us.is_some() {
                Span::ThisBoot
            } else {
                self.span
            },
            follow: self.follow,
            files_open: self.files_open,
            ..Self::default()
        }
    }

    /// Takes over a range picked elsewhere since this was left; with `own` the place asks for a time itself.
    pub(super) fn following(mut self, shared: Option<Period>, own: bool, tz: &TimeZone) -> Self {
        if shared == self.seen {
            return self;
        }
        self.seen = shared;
        if own {
            return self;
        }
        let rest = without_times(&self.text);
        self.text = match shared {
            Some(Period::Exact(from, to)) => chips::joined(&rest, &picker::times(from, to, tz)),
            _ => {
                self.span = match shared {
                    Some(Period::Last(range)) => Span::Last(range),
                    _ => Span::ThisBoot,
                };
                rest
            }
        };
        self.at_us = None;
        self.controls.window = None;
        self.back.finding = None;
        self
    }

    pub(super) fn controls(&self, scope: &Scope) -> Controls {
        let from = match scope.span {
            Reach::Range { from_us, .. } => from_us,
            Reach::Boot(_) => 0,
        };
        Controls {
            window: self.controls.window.filter(|(_, to)| *to > from),
            ..self.controls.clone()
        }
    }
}

impl Keep for Logs {
    type State = Kept;

    fn keys(&self) -> Option<FocusHandle> {
        Some(self.keys.clone())
    }

    fn keep(&self, _: &App) -> Kept {
        Kept {
            span: self.span.clone(),
            seen: self.seen,
            text: places::text(&self.text),
            controls: Controls {
                finding: None,
                ..self.controls.clone()
            },
            follow: self.follow,
            folded: self.folded,
            files_open: self.files.is_open(),
            similar: self.similar.on,
            new: self.similar.new,
            at_us: self.pending.map(|(Pending::Scope(t) | Pending::Row(t))| t),
            back: self.back.clone().unwrap_or_else(|| self.place()),
        }
    }
}

impl Logs {
    fn place(&self) -> Back {
        let index = self.scan.index();
        let row = self.selected.and_then(|r| index.row(r));
        let at_newest = self.stick || self.list.is_scrolled_to_end() != Some(false);
        let top = (!at_newest).then(|| self.top()).flatten();
        Back {
            selected: row.map(line_key),
            top_us: top.and_then(|r| index.row(r)).map(|r| r.t_us),
            finding: self.shown_card().map(|c| Narrowed {
                kind: c.kind,
                first_us: index.findings().get(c.members[0]).map_or(0, |f| f.first_us),
                folded: c.members.len() > 1,
            }),
        }
    }

    fn top(&self) -> Option<u32> {
        let state = self.list.0.borrow();
        let height = state.last_item_size?.contents.height / self.view.items.len().max(1) as f32;
        let first = (-state.base_handle.offset().y / height).round() as usize;
        self.entry_rows().find(|(i, _)| *i >= first).map(|(_, row)| row)
    }

    pub(super) fn put_back(&mut self, cx: &mut Context<Self>) {
        if !self.view.key.settled || self.view.key.query != self.query_gen {
            return;
        }
        let Some(mut back) = self.back.take() else { return };
        let stick = self.stick;
        if let Some(members) = back.finding.take().and_then(|f| self.members(f)) {
            self.back = Some(back);
            self.set_finding(Some(members), cx);
            self.stick = stick;
            return;
        }
        let selected = back.selected.and_then(|key| find(&self.scan.index(), key));
        if selected.is_some() {
            self.select(selected, cx);
        }
        self.stick = stick;
        if let Some(top) = back.top_us.filter(|_| !stick) {
            let at = {
                let index = self.scan.index();
                self.entry_rows()
                    .find(|(_, r)| index.row(*r).is_some_and(|r| r.t_us >= top))
                    .map(|(i, _)| i)
            };
            match at {
                Some(i) => self.list.scroll_to_item_strict(i, ScrollStrategy::Top),
                None => self.stick = true,
            }
        }
    }

    fn members(&self, f: Narrowed) -> Option<Vec<usize>> {
        let at = {
            let index = self.scan.index();
            let same = |x: &journal::findings::Finding| x.kind == f.kind && x.first_us == f.first_us;
            index.findings().iter().position(same)?
        };
        let mut cards = self.view.cards.iter().chain(&self.view.dismissed);
        let card = cards.find(|c| f.folded && c.members.contains(&at));
        Some(card.map_or_else(|| vec![at], |c| c.members.clone()))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::{Entity, Focusable, TestAppContext, VisualTestContext};
    use journal::Entry;
    use journal::categories::ids;

    use super::super::model::Level;
    use super::*;
    use crate::data::logs::{fake, now_us};
    use crate::ui::shell::{Shell, Tab, navigate, settle, test_window};
    use crate::ui::views::View;
    use crate::ui::widgets::range::Range;

    const SECOND: u64 = 1_000_000;

    fn entries(n: u64) -> Vec<Entry> {
        let now = now_us();
        let source = |i| if i % 2 == 0 { "even" } else { "odd" };
        (0..n)
            .map(|i| fake::entry(now - (n - i) * SECOND, 6, source(i), &format!("message {i}"), &[]))
            .collect()
    }

    fn go(tab: Tab, link: Link, cx: &mut VisualTestContext) {
        cx.update(|_, cx| navigate(tab, View::Main, link, cx));
        settle(cx);
    }

    fn logs(shell: &Entity<Shell>, cx: &VisualTestContext) -> Entity<Logs> {
        shell.read_with(cx, |shell, _| shell.screen().expect("Logs is open"))
    }

    fn kept(shell: &Entity<Shell>, cx: &VisualTestContext) -> Kept {
        logs(shell, cx).read_with(cx, |logs, cx| logs.keep(cx))
    }

    fn scans() -> Vec<Arc<crate::data::logs::Scan>> {
        fake::scans().iter().filter_map(|s| s.upgrade()).collect()
    }

    fn arrange(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Kept {
        go(Tab::Logs, Link::default(), cx);
        logs(shell, cx).update(cx, |logs, cx| {
            logs.set_span(Span::Last(Range::M30), cx);
            logs.text = "source:even".into();
            logs.apply_text(cx);
            logs.set_level(Level::All, cx);
            logs.set_follow(false, cx);
        });
        settle(cx);
        logs(shell, cx).update(cx, |logs, cx| {
            let (_, row) = logs.entry_rows().nth(60).unwrap();
            logs.select(Some(row), cx);
            logs.list.scroll_to_item_strict(40, ScrollStrategy::Top);
            cx.notify();
        });
        settle(cx);
        kept(shell, cx)
    }

    #[gpui::test]
    fn leaving_and_coming_back_restores_the_range_the_query_and_the_selection(cx: &mut TestAppContext) {
        let all = entries(400);
        fake::install(all.clone());
        let (shell, cx) = test_window(cx);
        let left = arrange(&shell, cx);
        assert_eq!(
            (&left.span, left.text.as_str()),
            (&Span::Last(Range::M30), "source:even")
        );
        assert_eq!(left.back.selected.unwrap().0, all[120].t_us);
        assert_eq!(left.back.top_us, Some(all[80].t_us));

        let scan = scans().pop().unwrap();
        go(Tab::Gpu, Link::default(), cx);
        assert!(scan.cancelled(), "nobody watches it any more");
        drop(scan);
        assert!(scans().is_empty());

        go(Tab::Logs, Link::default(), cx);
        assert_eq!(kept(&shell, cx), left);
        logs(&shell, cx).read_with(cx, |logs, _| {
            assert_eq!(logs.entry_rows().count(), 200, "only the source asked for");
            assert!(logs.inspected.is_some(), "the selected entry is open again");
            assert!(!logs.following());
        });
        assert_eq!(scans().len(), 1, "the span is scanned once");
        assert!(!scans()[0].follow());
    }

    #[gpui::test]
    fn the_groups_are_still_there_after_a_look_at_another_page(cx: &mut TestAppContext) {
        fake::install(entries(4));
        let (shell, cx) = test_window(cx);
        go(Tab::Logs, Link::default(), cx);
        logs(&shell, cx).update(cx, |logs, cx| logs.show_similar(true, cx));
        go(Tab::Gpu, Link::default(), cx);
        go(Tab::Logs, Link::default(), cx);
        assert!(kept(&shell, cx).similar);
        go(Tab::Logs, Link::from(Subject::LogQuery("source:odd".into())), cx);
        assert!(!kept(&shell, cx).similar, "a link points at lines");
    }

    #[gpui::test]
    fn back_returns_to_the_place_as_it_was_left_there(cx: &mut TestAppContext) {
        fake::install(entries(400));
        let (shell, cx) = test_window(cx);
        let first = arrange(&shell, cx);
        go(Tab::Gpu, Link::default(), cx);
        go(Tab::Logs, Link::from(Subject::LogQuery("source:odd".into())), cx);
        let second = kept(&shell, cx);
        assert_eq!(second.text, "source:odd");
        cx.simulate_keystrokes("alt-left alt-left");
        settle(cx);
        assert_eq!(kept(&shell, cx), first, "not as the tab was last seen");
        cx.simulate_keystrokes("alt-right alt-right");
        settle(cx);
        assert_eq!(kept(&shell, cx), second);
    }

    #[gpui::test]
    fn following_stays_following(cx: &mut TestAppContext) {
        fake::install(entries(400));
        let (shell, cx) = test_window(cx);
        go(Tab::Logs, Link::default(), cx);
        go(Tab::Gpu, Link::default(), cx);
        go(Tab::Logs, Link::default(), cx);
        logs(&shell, cx).read_with(cx, |logs, _| {
            assert!(logs.following());
            assert_eq!(logs.list.is_scrolled_to_end(), Some(true), "at the newest entries");
        });
        assert!(scans()[0].follow());
    }

    #[gpui::test]
    fn a_selected_entry_that_is_gone_is_dropped_quietly(cx: &mut TestAppContext) {
        let mut all = entries(400);
        fake::install(all.clone());
        let (shell, cx) = test_window(cx);
        arrange(&shell, cx);
        go(Tab::Gpu, Link::default(), cx);
        all.drain(..200);
        fake::install(all.clone());
        go(Tab::Logs, Link::default(), cx);
        let now = kept(&shell, cx);
        assert_eq!(now.back.selected, None, "the journal was vacuumed meanwhile");
        assert_eq!(now.back.top_us, Some(all[0].t_us), "the nearest that is left");
    }

    #[gpui::test]
    fn leaving_before_the_scan_is_done_loses_nothing(cx: &mut TestAppContext) {
        fake::install(entries(400));
        let (shell, cx) = test_window(cx);
        let left = arrange(&shell, cx);
        fake::hold(true);
        go(Tab::Gpu, Link::default(), cx);
        go(Tab::Logs, Link::default(), cx);
        go(Tab::Gpu, Link::default(), cx);
        go(Tab::Logs, Link::default(), cx);
        assert_eq!(kept(&shell, cx), left);
        logs(&shell, cx).read_with(cx, |logs, _| {
            let summary = logs.summary();
            assert!(
                summary.starts_with("Reading the journal"),
                "a slow scan is seen to run: {summary}"
            );
        });
        fake::finish(&scans()[0]);
        settle(cx);
        assert!(logs(&shell, cx).read_with(cx, |logs, _| logs.back.is_none() && logs.selected.is_some()));
        assert_eq!(kept(&shell, cx), left);
    }

    #[gpui::test]
    fn a_long_scan_of_the_kept_span_can_be_given_up_for_a_shorter_one(cx: &mut TestAppContext) {
        fake::install(entries(400));
        let (shell, cx) = test_window(cx);
        arrange(&shell, cx);
        go(Tab::Gpu, Link::default(), cx);
        fake::hold(true);
        go(Tab::Logs, Link::default(), cx);
        let long = scans().pop().unwrap();
        assert!(long.state().is_running() && !long.cancelled());
        logs(&shell, cx).update(cx, |logs, cx| logs.set_span(Span::Last(Range::M5), cx));
        assert!(long.cancelled());
        fake::finish(scans().last().unwrap());
        settle(cx);
        let now = kept(&shell, cx);
        assert_eq!((now.span, now.back), (Span::Last(Range::M5), Back::default()));
    }

    #[gpui::test]
    fn a_finding_is_found_again_wherever_the_new_scan_puts_it(cx: &mut TestAppContext) {
        let mut all = entries(50);
        let crash = |i: usize, comm| {
            let extra = [("MESSAGE_ID", ids::COREDUMP), ("COREDUMP_COMM", comm)];
            fake::entry(all[i].t_us + 1, 2, "systemd-coredump", "dumped core", &extra)
        };
        let (old, new) = (crash(10, "old"), crash(30, "new"));
        all.extend([old, new]);
        all.sort_by_key(|e| e.t_us);
        fake::install(all.clone());
        let (shell, cx) = test_window(cx);
        go(Tab::Logs, Link::default(), cx);
        let title = |cx: &mut VisualTestContext| {
            logs(&shell, cx).read_with(cx, |logs, _| logs.shown_card().map(|c| c.title.clone()))
        };
        logs(&shell, cx).update(cx, |logs, cx| {
            let members = logs.view.cards[0].members.clone();
            logs.set_finding(Some(members), cx);
        });
        settle(cx);
        let shown = title(cx).unwrap();
        assert!(shown.contains("new"), "{shown}");
        go(Tab::Gpu, Link::default(), cx);
        fake::install(all.split_off(20));
        go(Tab::Logs, Link::default(), cx);
        assert_eq!(title(cx), Some(shown), "its place in the findings has changed");
        logs(&shell, cx).read_with(cx, |logs, _| assert_eq!(logs.entry_rows().count(), 1));
    }

    #[gpui::test]
    fn a_link_wins_only_over_what_it_names(cx: &mut TestAppContext) {
        let all = entries(400);
        fake::install(all.clone());
        let (shell, cx) = test_window(cx);
        arrange(&shell, cx);
        go(Tab::Gpu, Link::default(), cx);
        go(Tab::Logs, Link::from(Subject::LogQuery("source:odd".into())), cx);
        let queried = kept(&shell, cx);
        assert_eq!(
            (queried.text.as_str(), queried.span),
            ("source:odd", Span::Last(Range::M30))
        );
        assert_eq!(
            queried.back,
            Back::default(),
            "an entry of the old query is not in this one"
        );

        go(Tab::Gpu, Link::default(), cx);
        go(Tab::Logs, Link::from(Subject::Mount("/".into())), cx);
        assert_eq!(
            kept(&shell, cx).text,
            "source:odd",
            "a part Logs does not understand changes nothing"
        );

        go(Tab::Gpu, Link::default(), cx);
        go(Tab::Logs, Link::at(all[100].t_us), cx);
        let at = kept(&shell, cx);
        assert_eq!(
            at.back.selected.map(|(t, _)| t),
            Some(all[100].t_us),
            "no old filter hides the entry"
        );
        assert_eq!((at.text.as_str(), at.span, at.follow), ("", Span::ThisBoot, false));
    }

    #[gpui::test]
    fn a_text_field_keeps_its_word_selection(cx: &mut TestAppContext) {
        fake::install(entries(10));
        let (shell, cx) = test_window(cx);
        go(Tab::Logs, Link::default(), cx);
        cx.update(|window, cx| {
            let input = logs_input(&shell, cx);
            input.read(cx).focus_handle(cx).focus(window, cx);
        });
        cx.simulate_input("two words");
        cx.simulate_keystrokes("alt-shift-left");
        settle(cx);
        cx.update(|_, cx| assert_eq!(logs_input(&shell, cx).read(cx).selected_text(), "words"));
        cx.simulate_keystrokes("alt-left");
        settle(cx);
        assert!(shell.read_with(cx, |shell, _| shell.screen::<Logs>().is_none()));
    }

    fn logs_input(shell: &Entity<Shell>, cx: &App) -> Entity<gpui_component::input::InputState> {
        let logs = shell.read(cx).screen::<Logs>().unwrap();
        logs.read(cx).input.clone().unwrap()
    }
}
