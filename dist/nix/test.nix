self: pkgs:
let
  node = helper: {
    imports = [ self.nixosModules.default ];
    services.sysman = {
      enable = true;
      helper.enable = helper;
    };
    users.users.ana = {
      isNormalUser = true;
      uid = 1000;
      extraGroups = [ "wheel" ];
    };
    users.users.bob = {
      isNormalUser = true;
      uid = 1001;
    };
    services.getty.autologinUser = "ana";
    environment.systemPackages = [ pkgs.socat ];
    virtualisation.memorySize = 4096;
    virtualisation.cores = 6;
  };
in
pkgs.testers.nixosTest {
  name = "sysman";
  nodes.plain = {
    imports = [ (node false) ];
    # lavapipe draws, there is no graphics card
    hardware.graphics.enable = true;
    fonts.enableDefaultPackages = true;
    environment.systemPackages = [ pkgs.cage pkgs.grim ];
  };
  nodes.helped = node true;
  testScript = ''
    def ana(machine, command):
        return machine.succeed(f"su - ana -c 'XDG_RUNTIME_DIR=/run/user/1000 {command}'")

    ask = """echo "{\\"cmd\\":\\"status\\"}" | socat -t5 - UNIX-CONNECT:/run/sysman-helper/helper.sock"""

    def asked(user):
        return f"su {user} -c '{ask}'"

    start_all()
    for machine in [plain, helped]:
        machine.wait_for_unit("user@1000.service")
        machine.wait_for_unit("sysmand.service", "ana")
        machine.wait_until_succeeds("test -S /run/user/1000/sysman.sock", timeout=60)
        machine.wait_until_succeeds("su - ana -c 'XDG_RUNTIME_DIR=/run/user/1000 sysmanctl now'", timeout=120)
        print(ana(machine, "sysmanctl now"))
        for folder in ["/run/current-system/sw/bin", "/run/wrappers/bin", "/etc/profiles/per-user/ana"]:
            machine.fail(f"su ana -c 'test -w {folder}'")

    plain.fail("test -e /run/sysman-helper/helper.sock")
    plain.fail("systemctl is-active sysman-helper.service")

    helped.wait_for_unit("sysman-helper.service")
    helped.wait_for_file("/run/sysman-helper/helper.sock")
    status = helped.succeed(asked("ana"))
    print(status)
    assert '"version"' in status, status
    helped.fail(asked("bob"))
    assert "smartmontools" in helped.succeed("systemctl show -p Environment sysman-helper.service")

    plain.succeed(
        "systemd-run --user -M ana@ --unit=window -E WLR_BACKENDS=headless -E WLR_LIBINPUT_NO_DEVICES=1"
        " -E WLR_RENDERER=pixman -- /run/current-system/sw/bin/cage -- /run/current-system/sw/bin/sysman"
    )
    plain.wait_until_succeeds("test -S /run/user/1000/wayland-0", timeout=60)
    plain.sleep(40)
    print(plain.succeed("journalctl _SYSTEMD_USER_UNIT=window.service --no-pager"))
    plain.succeed("pgrep -u ana -x sysman")
    ana(plain, "WAYLAND_DISPLAY=wayland-0 grim /tmp/window.png")
    plain.copy_from_machine("/tmp/window.png", "")
  '';
}
