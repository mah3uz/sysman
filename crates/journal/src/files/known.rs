use super::Format;

pub struct Known {
    /// Empty when the program is what the first `*` stands for.
    pub program: &'static str,
    /// Starts with `/`, `~` or one of `$CONFIG`, `$CACHE`, `$DATA`, `$STATE`, `$RUNTIME`; `**` is any depth up to 4.
    pub path: &'static str,
    pub format: Option<Format>,
    /// Every file it finds is a part of one log, as with a folder for each run.
    pub one: bool,
}

const fn log(program: &'static str, path: &'static str, format: Format) -> Known {
    Known {
        program,
        path,
        format: Some(format),
        one: false,
    }
}

const fn any(program: &'static str, path: &'static str) -> Known {
    Known {
        program,
        path,
        format: None,
        one: false,
    }
}

const fn runs(program: &'static str, path: &'static str, format: Format) -> Known {
    Known {
        program,
        path,
        format: Some(format),
        one: true,
    }
}

use Format::{Access, Audit, Block, Dated, Json, Plain, Stamped};

pub const KNOWN: &[Known] = &[
    log("pacman", "/var/log/pacman.log", Stamped),
    log("dpkg", "/var/log/dpkg.log", Stamped),
    log("dnf", "/var/log/dnf.log", Stamped),
    log("dnf", "/var/log/dnf.rpm.log", Stamped),
    log("dnf", "/var/log/dnf.librepo.log", Stamped),
    log("dnf", "/var/log/hawkey.log", Stamped),
    log("dnf5", "/var/log/dnf5.log", Stamped),
    log("dnf5", "$STATE/dnf5.log", Stamped),
    log("zypper", "/var/log/zypp/history", Stamped),
    log("zypper", "/var/log/zypper.log", Stamped),
    log("apt", "/var/log/apt/history.log", Block),
    log("apt", "/var/log/apt/term.log", Block),
    any("syslog", "/var/log/syslog"),
    any("syslog", "/var/log/messages"),
    any("syslog", "/var/log/auth.log"),
    any("syslog", "/var/log/secure"),
    any("syslog", "/var/log/kern.log"),
    any("syslog", "/var/log/mail.log"),
    any("syslog", "/var/log/maillog"),
    any("syslog", "/var/log/user.log"),
    any("syslog", "/var/log/daemon.log"),
    any("syslog", "/var/log/cron.log"),
    any("syslog", "/var/log/cron"),
    any("haproxy", "/var/log/haproxy.log"),
    any("ufw", "/var/log/ufw.log"),
    log("boot", "/var/log/boot.log", Plain),
    log("nginx", "/var/log/nginx/*access.log", Access),
    log("nginx", "/var/log/nginx/*error.log", Stamped),
    any("nginx", "/var/log/nginx/*.log"),
    log("apache", "/var/log/apache2/*access.log", Access),
    log("apache", "/var/log/apache2/*error.log", Dated),
    log("apache", "/var/log/httpd/*access_log", Access),
    log("apache", "/var/log/httpd/*error_log", Dated),
    any("apache", "/var/log/httpd/*.log"),
    log("docker", "/var/lib/docker/containers/*/*-json.log", Json),
    log("docker", "$DATA/docker/containers/*/*-json.log", Json),
    log("Xorg", "/var/log/Xorg.*.log", Dated),
    log("Xorg", "$DATA/xorg/Xorg.*.log", Dated),
    log("sddm session", "$DATA/sddm/*-session.log", Plain),
    log("ly session", "$STATE/ly-session.log", Plain),
    log("ly", "/var/log/ly.log", Plain),
    log("gdm session", "$CACHE/gdm/session.log", Plain),
    log("X session", "~/.xsession-errors", Plain),
    runs("Hyprland", "$RUNTIME/hypr/*/hyprland.log", Plain),
    runs("Hyprland", "$RUNTIME/hypr/*/hyprlandd.log", Plain),
    runs("Hyprland crashes", "$CACHE/hyprland/hyprlandCrashReport*.txt", Plain),
    runs("Quickshell", "$RUNTIME/quickshell/by-id/*/log.log", Stamped),
    log("PostgreSQL", "/var/log/postgresql/*.log", Stamped),
    log("PostgreSQL", "/var/lib/pgsql/data/log/*.log", Stamped),
    log("PostgreSQL", "/var/lib/postgres/data/log/*.log", Stamped),
    log("MySQL", "/var/log/mysql/*slow.log", Block),
    log("MySQL", "/var/log/mysql/*.log", Stamped),
    log("MySQL", "/var/log/mysqld.log", Stamped),
    log("MariaDB", "/var/log/mariadb/*.log", Stamped),
    log("VS Code", "$CONFIG/Code/logs/**/*.log", Stamped),
    log("VS Code Insiders", "$CONFIG/Code - Insiders/logs/**/*.log", Stamped),
    log("Code - OSS", "$CONFIG/Code - OSS/logs/**/*.log", Stamped),
    log("VSCodium", "$CONFIG/VSCodium/logs/**/*.log", Stamped),
    log("Cursor", "$CONFIG/Cursor/logs/**/*.log", Stamped),
    log("", "$CACHE/JetBrains/*/log/*.log", Stamped),
    log("", "$CACHE/Google/*/log/*.log", Stamped),
    any("Tomcat", "/var/log/tomcat*/*.log"),
    any("Tomcat", "/var/log/tomcat*/catalina.out"),
    any("Tomcat", "/opt/tomcat*/logs/*.log"),
    any("Tomcat", "/opt/tomcat*/logs/catalina.out"),
    log("Redis", "/var/log/redis/*.log", Dated),
    log("Valkey", "/var/log/valkey/*.log", Dated),
    log("fail2ban", "/var/log/fail2ban.log", Stamped),
    log("CUPS", "/var/log/cups/access_log", Access),
    log("CUPS", "/var/log/cups/error_log", Dated),
    any("CUPS", "/var/log/cups/page_log"),
    log("Kubernetes", "/var/log/pods/*/*/*.log", Stamped),
    log(
        "Podman",
        "$DATA/containers/storage/overlay-containers/*/userdata/ctr.log",
        Stamped,
    ),
    log("Lutris", "$CACHE/lutris/lutris.log", Dated),
    log("Caddy", "/var/log/caddy/*.log", Json),
    log("MongoDB", "/var/log/mongodb/*.log", Json),
    any("Traefik", "/var/log/traefik/*.log"),
    log("Samba", "/var/log/samba/log.*", Dated),
    log("audit", "/var/log/audit/audit.log", Audit),
    log("cloud-init", "/var/log/cloud-init.log", Stamped),
    log("cloud-init", "/var/log/cloud-init-output.log", Plain),
    log("unattended-upgrades", "/var/log/unattended-upgrades/*.log", Stamped),
    log("PHP-FPM", "/var/log/php*-fpm.log", Dated),
    log("PHP-FPM", "/var/log/php-fpm/*.log", Dated),
    log("Jellyfin", "/var/log/jellyfin/*.log", Stamped),
    log("Jellyfin", "$DATA/jellyfin/log/*.log", Stamped),
    log("Home Assistant", "~/.homeassistant/home-assistant.log", Stamped),
    any("Syncthing", "$STATE/syncthing/*.log"),
    any("noctalia", "$CACHE/noctalia/noctalia.log"),
    any("eww", "$CACHE/eww/*.log"),
    log("Omarchy install", "/var/log/omarchy-install.log", Stamped),
    any("archinstall", "/var/log/archinstall/install.log"),
    any("Steam", "$DATA/Steam/logs/*.txt"),
    log("Proton", "~/steam-*.log", Plain),
    any(
        "Plex",
        "/var/lib/plexmediaserver/Library/Application Support/Plex Media Server/Logs/*.log",
    ),
    log("libvirt", "/var/log/libvirt/qemu/*.log", Stamped),
    log("libvirt", "$CACHE/libvirt/qemu/log/*.log", Stamped),
    runs("npm", "~/.npm/_logs/*.log", Plain),
    any("", "$CONFIG/*/logs/*.log"),
    any("", "~/.var/app/*/config/*/logs/*.log"),
    any("", "~/snap/*/current/.config/*/logs/*.log"),
    any("", "$STATE/*/*.log"),
    any("", "$CACHE/*/*.log"),
    any("", "/var/log/*/*.log"),
    any("", "/var/log/*.log"),
];

/// Looked for last: finding them means listing the folders in the home folder.
pub const PROJECTS: &[Known] = &[
    log("Laravel", "/var/www/*/storage/logs/*.log", Dated),
    log("Laravel", "~/*/storage/logs/*.log", Dated),
    log("Laravel", "~/*/*/storage/logs/*.log", Dated),
    any("Rails", "~/*/log/development.log"),
    any("Rails", "~/*/*/log/development.log"),
];
