mod cases;
mod watch;

use gpui_kit_assets::IconName;
use journal::categories::Category;

pub use cases::{Returned, cases_changed, follow_cases, watch_cases};
#[cfg(test)]
pub use watch::fake;
pub use watch::{Watch, again, dismiss, follow};

use crate::data::now::{Item, KILL_QUERY, Kind, TIME_SERVICES, Target};
use crate::ui::context::{self, Link};
use crate::ui::events::EventPlace;
use crate::ui::shell::Tab;

pub trait ItemLook {
    fn icon(self) -> IconName;
}

impl ItemLook for Kind {
    fn icon(self) -> IconName {
        match self {
            Self::FailedUnit => IconName::CircleX,
            Self::Alert => IconName::Bell,
            Self::MemoryPressure => IconName::Activity,
            Self::MemoryKills => IconName::MemoryStick,
            Self::Crashes => IconName::Skull,
            Self::FailedSignIns => IconName::Lock,
            Self::DiskFilling => IconName::HardDrive,
            Self::Restart => IconName::RotateCw,
            Self::Clock => IconName::Clock,
        }
    }
}

pub trait ItemPlace {
    fn question(&self) -> Option<Link>;
    fn screen(&self) -> (Tab, Link);
}

impl ItemPlace for Item {
    /// What Ask can look for the cause of; the rest is best seen where it is recorded.
    fn question(&self) -> Option<Link> {
        match &self.target {
            Target::Unit { name, user } => {
                let (name, user) = (name.clone(), *user);
                Some(context::Subject::Unit { name, user }.into())
            }
            Target::Mount(mount) => Some(context::Subject::Mount(mount.clone()).into()),
            Target::Alert(event) if event.alert.as_ref().is_some_and(|a| a.rule == "memory") => {
                Some(context::Subject::Computer.into())
            }
            Target::Alert(event) => Some(Link::at(event.t_us())),
            Target::Times { to_us, .. } => match self.kind {
                Kind::MemoryKills | Kind::Crashes => Some(Link::at(*to_us)),
                _ => None,
            },
            Target::None => (self.kind == Kind::MemoryPressure).then(|| context::Subject::Computer.into()),
        }
    }

    fn screen(&self) -> (Tab, Link) {
        let logs = |query: String, at_us| {
            let subject = Some(context::Subject::LogQuery(query));
            let link = Link {
                at_us,
                subject,
                ..Link::default()
            };
            (Tab::Logs, link)
        };
        let of = |category: Category| format!("cat:{}", category.key());
        match &self.target {
            Target::Unit { name, user } => {
                let (name, user) = (name.clone(), *user);
                (Tab::Services, context::Subject::Unit { name, user }.into())
            }
            Target::Alert(event) => event.screen(),
            Target::Mount(mount) => (Tab::Disk, context::Subject::Mount(mount.clone()).into()),
            Target::Times { to_us, .. } if self.kind == Kind::MemoryKills => logs(KILL_QUERY.into(), Some(*to_us)),
            Target::Times { to_us, .. } if self.kind == Kind::Crashes => logs(of(Category::Crashes), Some(*to_us)),
            Target::Times { .. } => (Tab::Logs, context::Subject::SignIns.into()),
            Target::None if self.kind == Kind::MemoryPressure => (Tab::Processes, Link::default()),
            Target::None if self.kind == Kind::Clock => logs(TIME_SERVICES.into(), None),
            Target::None => logs(of(Category::Packages), None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::insights::Severity;
    use crate::data::logs;

    #[test]
    fn every_item_leads_to_a_place_with_a_filter_that_place_understands() {
        let item = |kind, target| Item {
            kind,
            severity: Severity::Warning,
            text: String::new(),
            target,
            keys: Vec::new(),
            state: None,
        };
        let times = Target::Times {
            from_us: 1,
            to_us: 9,
            behind: None,
        };
        let (_, link) = item(Kind::FailedSignIns, times.clone()).screen();
        assert_eq!(
            link.subject,
            Some(context::Subject::SignIns),
            "the failures themselves, over the day"
        );
        let (tab, _) = item(Kind::MemoryPressure, Target::None).screen();
        assert_eq!(tab, Tab::Processes, "which program holds the memory");
        for (item, query, at_us) in [
            (item(Kind::MemoryKills, times.clone()), KILL_QUERY, Some(9)),
            (item(Kind::Crashes, times.clone()), "cat:crashes", Some(9)),
            (item(Kind::Restart, Target::None), "cat:packages", None),
            (item(Kind::Clock, Target::None), TIME_SERVICES, None),
        ] {
            let (tab, link) = item.screen();
            assert_eq!((tab, link.at_us), (Tab::Logs, at_us));
            assert_eq!(link.subject, Some(context::Subject::LogQuery(query.into())));
            let read = logs::Query::parse(query, 0, &jiff::tz::TimeZone::UTC);
            assert_eq!(read.problems, [], "{query}");
        }
        let (name, user) = ("pipewire.service".to_owned(), true);
        let unit = Target::Unit {
            name: name.clone(),
            user,
        };
        let (tab, link) = item(Kind::FailedUnit, unit).screen();
        assert_eq!(
            (tab, link),
            (Tab::Services, context::Subject::Unit { name, user }.into())
        );
        let (tab, link) = item(Kind::DiskFilling, Target::Mount("/home".into())).screen();
        assert_eq!((tab, link), (Tab::Disk, context::Subject::Mount("/home".into()).into()));
    }

    #[test]
    fn every_kind_has_an_icon_the_app_carries() {
        use gpui::AssetSource;
        for kind in [
            Kind::FailedUnit,
            Kind::Alert,
            Kind::MemoryPressure,
            Kind::MemoryKills,
            Kind::Crashes,
            Kind::FailedSignIns,
            Kind::DiskFilling,
            Kind::Restart,
            Kind::Clock,
        ] {
            let icon = crate::ui::Assets.load(&kind.icon().path());
            assert!(matches!(icon, Ok(Some(_))), "{kind:?} would show an empty space");
        }
    }
}
