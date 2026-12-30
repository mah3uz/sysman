use crate::data::changes::Role;

const TABLE: &[(Role, &str)] = &[
    (
        Role::Firmware,
        "linux-firmware* kernel-firmware* firmware-* *-firmware *-ucode ucode-* intel-microcode amd64-microcode \
         microcode_ctl fwupd*",
    ),
    (
        Role::Kernel,
        "linux linux-lts linux-zen linux-hardened linux-rt linux-rt-lts linux-cachyos* linux-image-* linux-modules-* \
         kernel kernel-core kernel-modules* kernel-default* kernel-longterm* kernel-rt* kernel-lt* kernel-ml*",
    ),
    (
        Role::Graphics,
        "nvidia* libnvidia* lib32-nvidia* akmod-nvidia* kmod-nvidia* xserver-xorg-video-* xf86-video-* mesa* Mesa* \
         lib32-mesa* libgl1-mesa* libegl-mesa* libglx-mesa* libgbm* libdrm* vulkan-* amdvlk* intel-media-driver*",
    ),
    (
        Role::Sound,
        "pipewire* libpipewire* wireplumber* libwireplumber* pulseaudio* libpulse* alsa-* libasound* jack2* jackd*",
    ),
    (
        Role::Bluetooth,
        "bluez* libbluetooth* blueman* bluedevil* gnome-bluetooth*",
    ),
    (
        Role::Network,
        "networkmanager* NetworkManager* network-manager* libnm* iwd wpa_supplicant* wpasupplicant systemd-networkd* \
         systemd-resolved* dhcpcd* isc-dhcp-client netplan* openresolv resolvconf wireguard-* openvpn* connman* \
         firewalld* ufw nftables* iptables*",
    ),
    (
        Role::Desktop,
        "gnome-shell* gnome-session* gnome-settings-daemon* mutter* libmutter* plasma-desktop* plasma-workspace* \
         plasma6-desktop* plasma6-workspace* kwin* hyprland* sway niri labwc wayfire cosmic-* cinnamon* muffin* xfce4-* \
         xfwm4 mate-* lxqt-* budgie-* i3 i3-wm xorg-server* xserver-xorg-core xorg-x11-server* xwayland* xorg-xwayland \
         wayland libwayland* gdm* sddm* lightdm* greetd* xdg-desktop-portal*",
    ),
];

pub(in crate::data::changes) fn of(name: &str) -> Option<Role> {
    let fits = |pattern: &str| match (pattern.strip_prefix('*'), pattern.strip_suffix('*')) {
        (Some(end), _) => name.ends_with(end),
        (_, Some(start)) => name.starts_with(start),
        _ => name == pattern,
    };
    TABLE
        .iter()
        .find(|(_, patterns)| patterns.split_whitespace().any(fits))
        .map(|(role, _)| *role)
}
