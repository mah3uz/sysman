use super::shell::{Part, Script};

const DELETES: &str = "This deletes files, and that can't be undone.";
const DISK: &str = "This can erase a whole disk or partition.";
const RESTARTS: &str = "This restarts or turns off the computer. What is not saved is lost.";
const SLEEPS: &str = "This puts the computer to sleep.";
const ENDS: &str = "This ends a session and closes all that is open in it.";

/// What a command does that can't be undone, or that ends the session. Only for the look of its card.
pub(super) fn of_command(script: &Script) -> Option<&'static str> {
    script.runs.iter().find_map(of_run)
}

fn of_run(run: &Part) -> Option<&'static str> {
    let mut args = run.words[1..].iter().map(|word| word.text.as_str());
    let mut plain = args.clone().filter(|arg| !arg.starts_with('-'));
    let program = run.program();
    match program {
        "rm" => args
            .any(|arg| {
                let short = arg.starts_with('-') && !arg.starts_with("--");
                arg.starts_with("--r") || short && arg.contains(['r', 'R'])
            })
            .then_some(DELETES),
        "find" => args.any(|arg| arg == "-delete").then_some(DELETES),
        "shred" => Some(DELETES),
        "dd" => args.any(|arg| arg.starts_with("of=")).then_some(DISK),
        "wipefs" | "parted" | "sgdisk" => Some(DISK),
        "cryptsetup" => plain.any(|arg| arg == "luksFormat").then_some(DISK),
        "reboot" | "poweroff" | "shutdown" => Some(RESTARTS),
        "systemctl" => plain.find_map(|arg| match arg {
            "reboot" | "poweroff" => Some(RESTARTS),
            "suspend" | "hibernate" => Some(SLEEPS),
            _ => None,
        }),
        "loginctl" => plain.any(|arg| arg.starts_with("terminate-")).then_some(ENDS),
        _ => program.starts_with("mkfs").then_some(DISK),
    }
}

#[cfg(test)]
mod tests {
    use super::super::shell::read;
    use super::*;

    #[test]
    fn what_can_not_be_undone_has_a_sentence_however_it_is_started() {
        for (text, says) in [
            ("rm -rf ~/x", DELETES),
            ("rm a -fr", DELETES),
            ("rm --recursive x", DELETES),
            ("pkexec rm -r /opt/x", DELETES),
            ("cd /x && ls | xargs rm -r", DELETES),
            ("find . -name x -delete", DELETES),
            ("find . -exec rm -r {} +", DELETES),
            ("find . -exec ls {} + -exec rm -r {} +", DELETES),
            ("fish -c 'rm -r x'", DELETES),
            ("shred x", DELETES),
            ("dd if=/x of=/dev/sda", DISK),
            ("sudo mkfs.ext4 /dev/sda1", DISK),
            ("wipefs -a /dev/sda", DISK),
            ("cryptsetup -q luksFormat /dev/sda", DISK),
            ("sh -c 'sleep 1; reboot'", RESTARTS),
            ("systemctl --no-wall poweroff", RESTARTS),
            ("systemctl suspend", SLEEPS),
            ("loginctl terminate-user me", ENDS),
        ] {
            assert_eq!(of_command(&read(text)), Some(says), "{text}");
        }
        for text in [
            "rm x",
            "echo 'rm -r x'",
            "systemctl restart reboot-notify",
            "dd if=/dev/sda count=1",
            "find . -name reboot",
            "loginctl",
        ] {
            assert_eq!(of_command(&read(text)), None, "{text}");
        }
    }
}
