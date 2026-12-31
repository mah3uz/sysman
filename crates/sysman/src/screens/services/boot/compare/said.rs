use gpui_kit_assets::IconName;

pub use crate::data::boot::compare::said::{alike, changed, date, failed, headline, moment, small, unit};
use crate::data::changes::{Change, Kind, Role};
use crate::data::startup::clean;

pub fn change(c: &Change) -> (IconName, String) {
    let icon = match c.kind {
        Kind::Package(_) => IconName::Blocks,
        Kind::Kernel => IconName::Cpu,
        Kind::Firmware => IconName::CircuitBoard,
        Kind::UnitEnabled | Kind::UnitMasked | Kind::UnitLinkRemoved => IconName::Layers,
        _ => IconName::FileText,
    };
    (icon, changed(c))
}

pub fn device(c: &Change) -> (IconName, String) {
    let icon = match c.role {
        Some(Role::Bluetooth) => IconName::Bluetooth,
        Some(Role::Network) => IconName::EthernetPort,
        Some(Role::Sound) => IconName::Volume2,
        Some(Role::Graphics) => IconName::Gpu,
        Some(Role::Storage) => IconName::HardDrive,
        _ => IconName::Usb,
    };
    (icon, clean(&c.name))
}
