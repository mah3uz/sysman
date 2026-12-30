//! The files a shell runs when it starts.

use std::path::Path;

use super::{Found, Kind};

const HOME: [&str; 12] = [
    ".profile",
    ".bash_profile",
    ".bash_login",
    ".bashrc",
    ".bash_logout",
    ".zshenv",
    ".zprofile",
    ".zshrc",
    ".zlogin",
    ".zlogout",
    ".config/fish/config.fish",
    ".config/fish/conf.d",
];

pub(super) fn load(found: &mut Found, home: &Path) {
    for file in HOME {
        let path = home.join(file);
        if file.ends_with("conf.d") {
            folder(found, &path, ".fish", None);
        } else {
            add(found, &path, true, None);
        }
    }
    add(found, Path::new("/etc/profile"), true, Some("every user"));
    folder(found, Path::new("/etc/profile.d"), ".sh", Some("every user"));
}

fn folder(found: &mut Found, dir: &Path, suffix: &str, user: Option<&str>) {
    for name in found.names(dir) {
        // the shell sources only its own suffix; the others wait for another shell
        add(found, &dir.join(&name), name.ends_with(suffix), user);
    }
}

fn add(found: &mut Found, path: &Path, enabled: bool, user: Option<&str>) {
    if !found.present(path) {
        return;
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let fingerprint = found.content(path);
    let item = found.add(
        Kind::Shell,
        format!("shell:{}", path.display()),
        &name,
        &path.to_string_lossy(),
        path,
        fingerprint,
    );
    item.enabled = enabled;
    if let Some(user) = user {
        item.user = user.to_owned();
    }
}
