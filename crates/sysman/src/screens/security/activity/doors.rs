use gpui::App;
use gpui_kit_assets::IconName;

use super::words::US;
use crate::data::activity::{LaneKind, Mark, Subject as Whose};
use crate::ui::context::{Link, Subject};
use crate::ui::did;
use crate::ui::shell::{Tab, navigate};
use crate::ui::views::View;

/// A place where more is known of a mark.
#[derive(Debug, Clone, PartialEq)]
pub struct Door {
    pub id: &'static str,
    pub icon: IconName,
    pub label: &'static str,
    pub to: (Tab, View, Link),
}

impl Door {
    pub fn open(&self, cx: &mut App) {
        let (tab, view, link) = self.to.clone();
        navigate(tab, view, link, cx);
    }
}

/// The best first, which is where Enter leads.
pub fn doors(kind: LaneKind, m: &Mark) -> Vec<Door> {
    let door = |id, icon, label, tab, view, link| Door {
        id,
        icon,
        label,
        to: (tab, view, link),
    };
    let at_us = m.t_us.max(0) as u64;
    let mut out = Vec::new();
    if let Some(c) = &m.leads.connection {
        let subject = match (c.remote, &c.program) {
            (Some(ip), _) => Some(Subject::Remote(ip)),
            (None, Some(comm)) => Some(Subject::Process {
                comm: comm.clone(),
                instance: None,
            }),
            _ => None,
        };
        let link = Link {
            range: Some((c.t, m.end_us.map_or(c.t, |end| end / US))),
            at_us: None,
            subject,
        };
        let (icon, view) = (IconName::ArrowLeftRight, View::Connections);
        out.push(door(
            "activity-connection",
            icon,
            "Connection",
            Tab::Network,
            view,
            link,
        ));
    }
    // what the journal and a crash say of a process does not hold when it began
    if let Some((pid, start)) = m.leads.process.filter(|_| kind == LaneKind::Programs) {
        let subject = Subject::Process {
            comm: m.title.clone(),
            instance: Some((pid, start.max(0) as u64)),
        };
        let link = Link::about(subject, at_us);
        out.push(door(
            "activity-process",
            IconName::List,
            "Processes at that moment",
            Tab::Processes,
            View::Main,
            link,
        ));
        out.push(Door {
            id: "activity-did",
            icon: did::ICON,
            label: did::LABEL,
            to: did::way(Whose::Process { pid, start }),
        });
    }
    let logs = door(
        "activity-logs",
        IconName::FileText,
        if m.leads.line.is_some() {
            "Show in Logs"
        } else {
            "Logs at that moment"
        },
        Tab::Logs,
        View::Main,
        Link::at(at_us),
    );
    out.push(logs);
    if let Some(name) = m.leads.unit.clone().filter(|u| u.ends_with(".service")) {
        // only the name is recorded, and units of these names are started for a user
        let user = name.starts_with("app-") || name.starts_with("dbus-:");
        let link = Subject::Unit { name, user }.into();
        let (icon, tab) = (IconName::Layers, Tab::Services);
        out.push(door("activity-service", icon, "Service", tab, View::Main, link));
    }
    out
}
