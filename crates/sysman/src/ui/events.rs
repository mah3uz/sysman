use gpui::Hsla;
use gpui_kit_assets::IconName;

use crate::data::events::{Event, Kind};
use crate::ui::context::{Link, Subject};
use crate::ui::shell::Tab;
use crate::ui::theme::Theme;

pub trait EventLook {
    fn icon(self) -> IconName;
    fn color(self, t: &Theme) -> Hsla;
}

impl EventLook for Kind {
    fn icon(self) -> IconName {
        match self {
            Self::CriticalAlert | Self::Alert => IconName::Bell,
            Self::Crash => IconName::Skull,
            Self::UncleanEnd => IconName::TriangleAlert,
            Self::Oom => IconName::MemoryStick,
            Self::RestartLoop => IconName::RefreshCw,
            Self::UnitFailed => IconName::CircleX,
            Self::Packages => IconName::Blocks,
            Self::Port => IconName::Radio,
            Self::Account | Self::AccountRisk => IconName::UserCog,
            Self::LinkDrop => IconName::Unplug,
            Self::Boot => IconName::Play,
            Self::Shutdown | Self::Suspend | Self::Resume => IconName::Pause,
            Self::Mark => IconName::Bookmark,
        }
    }

    fn color(self, t: &Theme) -> Hsla {
        match self {
            Self::CriticalAlert | Self::Crash | Self::Oom => t.red,
            Self::Alert
            | Self::AccountRisk
            | Self::UncleanEnd
            | Self::RestartLoop
            | Self::UnitFailed
            | Self::LinkDrop => t.orange,
            Self::Port | Self::Account | Self::Packages | Self::Mark => t.blue,
            _ => t.text_secondary,
        }
    }
}

pub trait EventPlace {
    fn screen(&self) -> (Tab, Link);
}

impl EventPlace for Event {
    /// Where clicking it leads: a full disk where it can be cleared, the rest at its time.
    fn screen(&self) -> (Tab, Link) {
        if matches!(self.kind, Kind::Account | Kind::AccountRisk) {
            return (Tab::Logs, Link::about(Subject::Accounts, self.t_us()));
        }
        if let Some(port) = self.port {
            return (Tab::Network, Subject::Port(port).into());
        }
        let charted = |chart: &str| {
            let subject = Subject::Series(chart.into());
            (Tab::Explorer, Link::about(subject, self.t_us()))
        };
        match self.alert.as_ref().map(|a| a.rule.as_str()) {
            Some("memory") => charted("memory_used"),
            Some("drive_temp") => charted("storage_temps"),
            Some("disk_space") if self.alert.as_ref().is_some_and(|a| a.active) => (Tab::Disk, Link::default()),
            Some(rule) if rule == "disk_space" || rule.starts_with("custom.") => (Tab::Explorer, Link::at(self.t_us())),
            _ => (Tab::Logs, Link::at(self.t_us())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::events::Alert;

    fn event(kind: Kind, alert: Option<(&str, bool)>, port: Option<u16>) -> Event {
        Event {
            behind: None,
            t: 1,
            kind,
            summary: "".into(),
            alert: alert.map(|(rule, active)| Alert {
                entity: String::new(),
                rule: rule.into(),
                active,
            }),
            port,
        }
    }

    #[test]
    fn account_changes_open_the_accounts_view() {
        for kind in [Kind::Account, Kind::AccountRisk] {
            let (tab, link) = event(kind, None, None).screen();
            assert_eq!((tab, link.subject), (Tab::Logs, Some(Subject::Accounts)));
        }
    }

    #[test]
    fn an_opened_port_leads_to_that_port_where_it_listens() {
        let (tab, link) = event(Kind::Port, None, Some(8080)).screen();
        assert_eq!((tab, link.subject), (Tab::Network, Some(Subject::Port(8080))));
    }

    #[test]
    fn an_alert_opens_the_screen_for_its_rule() {
        for (rule, tab) in [
            ("disk_space", Tab::Disk),
            ("drive_health", Tab::Logs),
            ("drive_temp", Tab::Explorer),
            ("memory", Tab::Explorer),
            ("custom.cpu-hot", Tab::Explorer),
            ("", Tab::Logs),
        ] {
            assert_eq!(event(Kind::Alert, Some((rule, true)), None).screen().0, tab, "{rule}");
        }
    }

    #[test]
    fn a_disk_that_was_full_opens_at_that_time_and_one_that_is_full_where_it_can_be_cleared() {
        let (tab, link) = event(Kind::Alert, Some(("disk_space", false)), None).screen();
        assert_eq!((tab, link.at_us), (Tab::Explorer, Some(1_000_000)));
    }
}
