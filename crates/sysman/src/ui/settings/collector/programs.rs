use gpui::{AnyElement, Context, IntoElement, ParentElement, Styled, Window, div};
use schema::activity::{Activity, ActivityMode, ActivityState};
use sysman_config::Activity as Limits;
use toml_edit::Item;

use super::super::storage::since;
use super::super::{ROW_LABEL, footnote, group, group_title, note_row, row};
use super::CollectorForm;
use crate::charts::format::{bytes, plural};
use crate::data::deletion::Problem;
use crate::data::live::socket_path;
use crate::data::recorded_programs::ask;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::range::now_s;
use crate::ui::widgets::text::{caption_said, said};

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Told {
    Reading,
    Known(Box<Activity>),
    Not(Problem),
}

/// What it does now, and what there is to add to that.
fn doing(told: &Told, now: i64) -> (String, Option<String>) {
    let of = match told {
        Told::Reading => return ("Reading…".into(), None),
        Told::Not(problem) => {
            let why = match problem {
                Problem::NotRunning => "The collector is not running".into(),
                Problem::TooOld => "The running collector is too old; restart it".into(),
                Problem::Silent => "The collector did not answer".into(),
                Problem::Refused(why) => why.clone(),
            };
            return (why, None);
        }
        Told::Known(of) => of,
    };
    let sentence = |why: &String| {
        let mut letters = why.chars();
        let first = letters.next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
        format!("{first}{}.", letters.as_str().trim_end_matches('.'))
    };
    let reason = of.reason.as_ref().map(sentence);
    let missed = of.lost.events + of.lost.records;
    let missed = (missed > 0).then(|| {
        let missed = plural(missed as usize, "start or end", "starts and ends");
        format!("{missed} missed since then, as too many came at once.")
    });
    match of.state {
        ActivityState::Off => ("Off".into(), None),
        ActivityState::Starting => ("Starting".into(), None),
        ActivityState::Paused => ("Paused".into(), reason),
        ActivityState::Unsupported => ("Not possible on this system".into(), reason),
        ActivityState::Failed => ("Stopped".into(), reason),
        ActivityState::On if of.mode == Some(ActivityMode::Counts) => (
            "Counting only".into(),
            Some("So many programs start just now that only their number is recorded.".into()),
        ),
        ActivityState::On => (
            of.since
                .map_or("On".into(), |t| format!("Recording since {}", since(t, now))),
            missed,
        ),
    }
}

fn stored(told: &Told, limit_mb: i64, now: i64) -> (String, String) {
    let Told::Known(of) = told else {
        return ("Unknown".into(), "Unknown".into());
    };
    let size = bytes((of.programs.bytes + of.hours.bytes) as f64);
    let back = of.programs.oldest.map_or("Nothing is stored".into(), |t| since(t, now));
    (format!("{size} of at most {limit_mb} MB"), back)
}

impl CollectorForm {
    pub(super) fn ask_programs(&mut self, cx: &mut Context<Self>) {
        let told = cx.background_executor().spawn(async { ask(socket_path().as_deref()) });
        cx.spawn(async move |this, cx| {
            let told = told.await;
            this.update(cx, |this, cx| {
                this.programs = told.map_or_else(Told::Not, |of| Told::Known(Box::new(of)));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn programs_group(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let limits = Limits::default();
        let at = |key: &str| vec!["activity".to_owned(), key.to_owned()];
        let limit = self.explicit(&at("max_mb")).and_then(Item::as_integer);
        let now = now_s();
        let (doing, more) = doing(&self.programs, now);
        let (size, back) = stored(&self.programs, limit.unwrap_or(limits.max_mb.into()), now);
        let value = |text: String, cx: &Context<Self>| {
            let t = theme(cx);
            div()
                .text_size(rem_px(ROW_LABEL))
                .text_color(t.text_secondary)
                .font_features(t.numbers.clone())
                .child(said(text))
        };
        let mut rows = vec![self.toggle("Record every program that starts", at("enabled"), limits.enabled, cx)];
        rows.push(row("Now", value(doing, cx), cx));
        if let Some(more) = more {
            rows.push(
                div()
                    .px(rem_px(12.))
                    .py(rem_px(7.))
                    .child(caption_said(more, cx))
                    .into_any_element(),
            );
        }
        rows.push(self.toggle("Store command lines", at("command_lines"), limits.command_lines, cx));
        rows.push(note_row(
            "Passwords in them are removed as far as they can be recognised, so one can still be kept.",
            cx,
        ));
        rows.push(self.number(
            "Keep each program (hours)",
            at("raw_hours"),
            limits.raw_hours,
            1,
            window,
            cx,
        ));
        rows.push(self.number("Keep hourly counts (days)", at("days"), limits.days, 1, window, cx));
        rows.push(row("Stored", value(size, cx), cx));
        rows.push(row("Programs go back to", value(back, cx), cx));
        vec![
            group_title("Programs that start", cx).into_any_element(),
            group(rows, cx).into_any_element(),
            footnote(
                "Records the name, user, parent and service of every program, when it started and how it ended, also of \
                 those too short to be seen in Processes. It stays on this machine. Beyond the size limit the oldest go \
                 first, so with many programs they can reach less far back than set. Turned off, nothing new is \
                 recorded, and what is stored still expires. The Processes history has command lines of its own; their \
                 length is set in Modules.",
                cx,
            )
            .into_any_element(),
        ]
    }
}

#[cfg(test)]
mod tests {
    use schema::activity::{Lost, Rows};

    use super::*;

    const NOW: i64 = 1_798_632_000;

    fn on() -> Activity {
        Activity {
            state: ActivityState::On,
            since: Some(NOW - 60),
            mode: Some(ActivityMode::Full),
            ..Activity::default()
        }
    }

    fn known(of: Activity) -> Told {
        Told::Known(Box::new(of))
    }

    #[test]
    fn a_recording_that_does_not_run_never_says_that_it_does() {
        let (says, more) = doing(&known(on()), NOW);
        assert!(says.starts_with("Recording since") && more.is_none(), "{says} {more:?}");
        for state in [
            ActivityState::Off,
            ActivityState::Starting,
            ActivityState::Paused,
            ActivityState::Unsupported,
            ActivityState::Failed,
        ] {
            let of = Activity {
                state,
                reason: Some("needs Linux 6.6".into()),
                ..on()
            };
            let (says, more) = doing(&known(of), NOW);
            assert!(!says.contains("Recording"), "{says}");
            if !matches!(state, ActivityState::Off | ActivityState::Starting) {
                assert_eq!(more.as_deref(), Some("Needs Linux 6.6."), "{state:?}");
            }
        }
        for problem in [Problem::NotRunning, Problem::TooOld, Problem::Silent] {
            assert!(!doing(&Told::Not(problem), NOW).0.contains("Recording"));
        }
    }

    #[test]
    fn what_is_missing_is_said() {
        let counting = Activity {
            mode: Some(ActivityMode::Counts),
            ..on()
        };
        assert_eq!(doing(&known(counting), NOW).0, "Counting only");
        let lost = Lost {
            events: 3,
            records: 4,
            ..Lost::default()
        };
        let more = doing(&known(Activity { lost, ..on() }), NOW).1.unwrap();
        assert!(more.starts_with("7 starts and ends missed"), "{more}");
    }

    #[test]
    fn the_size_has_both_tables_and_the_age_is_that_of_the_programs() {
        let rows = |bytes, oldest| Rows {
            rows: 1,
            bytes,
            oldest: Some(oldest),
        };
        let of = Activity {
            programs: rows(3 << 20, NOW - 3600),
            hours: rows(1 << 20, NOW - 90 * 86400),
            ..on()
        };
        let (size, back) = stored(&known(of), 200, NOW);
        assert_eq!(
            (size.as_str(), back),
            ("4.0 MB of at most 200 MB", since(NOW - 3600, NOW))
        );
        assert_eq!(stored(&Told::Reading, 200, NOW).0, "Unknown", "never a size of nothing");
    }
}
