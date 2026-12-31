use std::collections::HashSet;
use std::fs;
use std::path::Path;

/// Where the tools that build the boot image keep their own core, not the hooks other packages add.
const IMAGE_BUILDERS: [&str; 3] = [
    "/usr/lib/initcpio/functions",
    "/usr/lib/dracut/dracut-functions.sh",
    "/usr/share/initramfs-tools/hook-functions",
];
const BOOT_FOLDERS: [&str; 8] = [
    "/boot/",
    "/efi/",
    "/usr/lib/grub/",
    "/usr/lib/systemd/boot/efi/",
    "/usr/lib/shim/",
    "/usr/lib/efi/",
    "/usr/share/limine/",
    "/usr/share/refind/",
];
const GRAPHICS: [&str; 4] = [
    "/usr/lib/dri/",
    "/usr/lib/gbm/",
    "/usr/lib/xorg/modules/drivers/",
    "/usr/share/vulkan/icd.d/",
];
const UNIT_KINDS: [&str; 4] = [".service", ".socket", ".timer", ".path"];

pub(super) fn merged(path: &str) -> String {
    match ["/bin/", "/sbin/", "/lib/", "/lib64/"]
        .iter()
        .any(|d| path.starts_with(d))
    {
        true => format!("/usr{path}"),
        false => path.to_owned(),
    }
}

/// What the computer itself does with a package's files.
pub(super) fn parts(root: &Path, files: &[String]) -> Vec<&'static str> {
    // a folder alone, which many packages list, holds nothing
    let files: Vec<&str> = files
        .iter()
        .map(String::as_str)
        .filter(|f| !f.ends_with('/') && !root.join(f.trim_start_matches('/')).is_dir())
        .collect();
    let any = |test: &dyn Fn(&str) -> bool| files.iter().any(|f| test(f));
    let module = |f: &str| f.starts_with("/usr/lib/modules/") && f.contains(".ko");
    let mut out = Vec::new();
    let kernel = |f: &str| f.starts_with("/usr/lib/modules/") && f.ends_with("/vmlinuz");
    if any(&|f| kernel(f) || BOOT_FOLDERS.iter().any(|d| f.starts_with(d))) {
        out.push("The computer starts with this.");
    }
    if any(&|f| IMAGE_BUILDERS.contains(&f)) {
        out.push("It builds what the computer starts from.");
    }
    let loaded = loaded_modules(root);
    let in_use = |f: &str| {
        let name = f.rsplit('/').next().unwrap_or_default();
        let name = name.split(".ko").next().unwrap_or_default();
        module(f) && loaded.contains(&name.replace('-', "_"))
    };
    if any(&in_use) {
        out.push("This computer's hardware uses it.");
    } else if any(&|f| module(f) || f.starts_with("/usr/lib/firmware/")) {
        out.push("It holds drivers or firmware for hardware, which this computer may use.");
    }
    if any(&|f| GRAPHICS.iter().any(|d| f.starts_with(d))) {
        out.push("It holds graphics drivers, which the screen may be drawn with.");
    }
    out
}

fn loaded_modules(root: &Path) -> HashSet<String> {
    let text = fs::read_to_string(root.join("proc/modules")).unwrap_or_default();
    text.lines()
        .filter_map(|l| l.split(' ').next().map(str::to_owned))
        .collect()
}

fn template(unit: &str) -> String {
    match unit
        .split_once('@')
        .and_then(|(stem, rest)| Some((stem, rest.rsplit_once('.')?.1)))
    {
        Some((stem, kind)) => format!("{stem}@.{kind}"),
        None => unit.to_owned(),
    }
}

/// Whether a service of the package is on or running, or one of its programs runs, `but` aside.
pub(super) fn now(root: &Path, user_units: &Path, files: &[String], but: Option<u32>) -> Option<String> {
    let units: HashSet<&str> = files
        .iter()
        .filter(|f| f.contains("/systemd/system/") || f.contains("/systemd/user/"))
        .filter_map(|f| f.rsplit('/').next())
        .filter(|n| UNIT_KINDS.iter().any(|k| n.ends_with(k)))
        .collect();
    let files: HashSet<&str> = files.iter().map(String::as_str).collect();
    let mut program = None;
    for entry in fs::read_dir(root.join("proc")).into_iter().flatten().flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        // the cgroup is readable for everyone's processes, the program's link only for one's own
        let cgroup = fs::read_to_string(entry.path().join("cgroup")).unwrap_or_default();
        let running = cgroup
            .lines()
            .flat_map(|l| l.split('/'))
            .find(|s| units.contains(template(s).as_str()));
        if let Some(unit) = running {
            return Some(format!("It is in use: {unit} is running now."));
        }
        if Some(pid) == but || program.is_some() {
            continue;
        }
        let exe = fs::read_link(entry.path().join("exe"))
            .ok()
            .map(|p| p.to_string_lossy().into_owned())
            .or_else(|| {
                let line = fs::read(entry.path().join("cmdline")).ok()?;
                Some(String::from_utf8_lossy(line.split(|b| *b == 0).next()?).into_owned())
            });
        program = exe
            .map(|e| merged(e.trim_end_matches(" (deleted)")))
            .filter(|e| files.contains(e.as_str()));
    }
    let folders = [
        root.join("etc/systemd/system"),
        root.join("etc/systemd/user"),
        user_units.to_owned(),
    ];
    for folder in &folders {
        if let Some(unit) = enabled(folder, &units, true) {
            return Some(format!("It is in use: {unit} is turned on."));
        }
    }
    program.map(|p| format!("It is in use: {} is running now.", p.rsplit('/').next().unwrap_or(&p)))
}

/// Turning a unit on leaves a link to it, in a `.wants` folder or under another name.
fn enabled(folder: &Path, units: &HashSet<&str>, deeper: bool) -> Option<String> {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if deeper && (name.ends_with(".wants") || name.ends_with(".requires")) {
            if let Some(unit) = enabled(&entry.path(), units, false) {
                return Some(unit);
            }
        } else if let Ok(target) = fs::read_link(entry.path()) {
            let target = target.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if units.contains(target.as_str()) {
                return Some(if units.contains(template(&name).as_str()) {
                    name
                } else {
                    target
                });
            }
        }
    }
    None
}
