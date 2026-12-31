use std::time::Duration;

use zbus::zvariant::OwnedValue;

/// Whether the desktop asks programs to keep still. Blocks, so it is asked away from the window's thread.
pub(super) fn reduced() -> bool {
    let bus = zbus::blocking::connection::Builder::session()
        .and_then(|b| b.method_timeout(Duration::from_millis(500)).build());
    let Ok(bus) = bus else { return false };
    let setting = |space: &str, key: &str| -> Option<OwnedValue> {
        let reply = bus
            .call_method(
                Some("org.freedesktop.portal.Desktop"),
                "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.portal.Settings"),
                "ReadOne",
                &(space, key),
            )
            .ok()?;
        reply.body().deserialize().ok()
    };
    let asked = setting("org.freedesktop.appearance", "reduced-motion").and_then(|v| u32::try_from(v).ok());
    // desktops whose portal does not know the first one yet still pass this on
    let animates = || setting("org.gnome.desktop.interface", "enable-animations").and_then(|v| bool::try_from(v).ok());
    match asked {
        Some(asked) => asked == 1,
        None => animates() == Some(false),
    }
}
