use journal::redact;

use super::{Found, Kind, hash};
use crate::data::cron;
use crate::data::systemd::Runner;

pub(super) fn load(found: &mut Found, runner: &dyn Runner) {
    let table = cron::load(found.root, &found.user, runner);
    for (path, why) in table.unreadable {
        found.unreadable(path.to_string_lossy(), why);
    }
    for bad in table.bad {
        found.unreadable(format!("{} line {}", bad.file.display(), bad.line), bad.why);
    }
    for job in table.jobs {
        let name = job.file.file_name().unwrap_or(job.file.as_os_str()).to_string_lossy();
        let id = format!("cron:{}:{}:{}", job.file.display(), job.user, hash(&[&job.command]));
        let script = match job.when {
            cron::When::Folder(_) => found.content(&job.file),
            _ => String::new(),
        };
        let fingerprint = hash(&[
            &job.original,
            &job.command,
            job.stdin.as_deref().unwrap_or_default(),
            &script,
        ]);
        let item = found.add(
            Kind::Cron,
            id,
            &name,
            &redact::command(&job.command),
            &job.file,
            fingerprint,
        );
        item.user = super::clean(&job.user);
    }
}
