use journal::categories::ids;
use journal::findings::{BootEndFacts, BootEndVerdict, boot_end_verdict};
use journal::reader::{Boot, Fields, Filter, Journal, Seek};

use super::{Change, EventKind, Kind, Range, Source, Stop, When};
use crate::data::logs::open_journal;

const FIELDS: &[&str] = &[
    "_BOOT_ID",
    "_COMM",
    "_PID",
    "_TRANSPORT",
    "_UID",
    "MESSAGE",
    "MESSAGE_ID",
    "SYSLOG_IDENTIFIER",
    "UNIT",
];
const KERNEL_HEAD: usize = 8;
const JOURNALD_WARNINGS: usize = 200;

/// Starts of the computer that ended without a shutdown, as the journal shows them. sysmand records the same, so
/// this is for a computer without it.
pub(super) fn unclean(range: Range, stop: &Stop) -> anyhow::Result<Vec<Change>> {
    let mut journal = open_journal()?;
    let boots = journal.boots()?;
    let mut out = Vec::new();
    for pair in boots.windows(2).filter(|p| range.holds(p[0].last_us)) {
        if stop.now() {
            break;
        }
        let verdict = boot_end_verdict(&facts(&mut journal, &pair[0], &pair[1])?);
        if let Some(says) = says(verdict) {
            let kind = Kind::Event(EventKind::UncleanEnd);
            out.push(Change::new(When::at(pair[0].last_us), kind, says, Source::Journal));
        }
    }
    Ok(out)
}

fn says(verdict: BootEndVerdict) -> Option<&'static str> {
    match verdict {
        BootEndVerdict::Unknown | BootEndVerdict::Clean => None,
        BootEndVerdict::Confirmed => Some("Ended without shutdown · journal confirms an unclean end"),
        BootEndVerdict::EndedWhileSuspended => Some("Ended without shutdown · ended while suspended"),
        BootEndVerdict::Unconfirmed => Some("Ended without shutdown"),
    }
}

fn facts(journal: &mut Journal, boot: &Boot, next: &Boot) -> anyhow::Result<BootEndFacts> {
    let mut facts = BootEndFacts {
        last_us: boot.last_us,
        ..BootEndFacts::default()
    };
    let of = |boot: &Boot| Filter::default().any([("_BOOT_ID", boot.id.as_str())]);
    let kernel = of(boot).any([("_TRANSPORT", "kernel")]);
    let markers = [
        ids::SHUTDOWN,
        ids::JOURNAL_STOPPED,
        ids::SLEEP_START,
        ids::SLEEP_STOP,
        ids::UNIT_STOPPED,
    ];
    // units stop all day, so of those only the one that stops with the computer is read
    let stops = of(boot)
        .any(
            markers[..4]
                .iter()
                .map(|id| ("MESSAGE_ID", *id))
                .chain([("UNIT", "multi-user.target")]),
        )
        .any(markers.map(|id| ("MESSAGE_ID", id)));
    for (filter, most) in [(kernel, KERNEL_HEAD), (stops, usize::MAX)] {
        read(journal, &filter, most, |e| facts.note(e))?;
    }
    let journald = of(next)
        .any([("SYSLOG_IDENTIFIER", "systemd-journald")])
        .any(["0", "1", "2", "3", "4"].map(|p| ("PRIORITY", p)));
    read(journal, &journald, JOURNALD_WARNINGS, |e| facts.note_next(e))?;
    Ok(facts)
}

fn read(
    journal: &mut Journal,
    filter: &Filter,
    most: usize,
    mut each: impl FnMut(&journal::Entry),
) -> anyhow::Result<()> {
    journal.set_filter(filter)?;
    journal.seek(Seek::Head)?;
    for _ in 0..most {
        match journal.next(Fields::Only(FIELDS))? {
            Some(e) => each(&e),
            None => break,
        }
    }
    Ok(())
}
