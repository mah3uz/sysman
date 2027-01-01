self: pkgs:
let
  demo = name: text: pkgs.writeTextFile {
    inherit name text;
    destination = "/bin/${builtins.head (pkgs.lib.splitString "-" name)}";
    executable = true;
  };
  own1 = demo "owndemo-1.0" "one";
  own2 = demo "owndemo-1.1" "two";
in
pkgs.testers.nixosTest {
  name = "sysman-history";
  nodes.machine = { config, lib, pkgs, ... }: {
    imports = [ self.nixosModules.default ];
    options.demo.packages = lib.mkOption { type = lib.types.listOf lib.types.package; };
    config = {
      services.sysman.enable = true;
      users.users.ana = {
        isNormalUser = true;
        uid = 1000;
        extraGroups = [ "wheel" ];
        packages = [ pkgs.jq ];
      };
      services.getty.autologinUser = "ana";
      # lavapipe draws, there is no graphics card
      hardware.graphics.enable = true;
      fonts.enableDefaultPackages = true;
      demo.packages = lib.mkDefault [ pkgs.tree (demo "sysdemo-1.0" "one") ];
      environment.systemPackages = config.demo.packages ++ [ pkgs.sqlite pkgs.cage pkgs.grim pkgs.wtype ];
      system.switch.enable = true;
      nix.settings.substituters = lib.mkForce [ ];
      specialisation = {
        # the test's own system carries the boot loader and its specialisations do not, so they are compared
        first.configuration = { };
        changed.configuration = {
          demo.packages = [ pkgs.hello (demo "sysdemo-2.0" "two") ];
          users.users.ana.packages = [ (demo "hersown-1.0" "hers") ];
        };
        rebuilt.configuration.demo.packages = [ pkgs.tree (demo "sysdemo-1.0" "built again") ];
        kernel.configuration.boot.kernelPackages = pkgs.linuxPackages_6_12;
        nftables.configuration.networking.nftables.enable = true;
        open.configuration.networking.firewall.enable = false;
      };
      # systems that are only compared, never switched to
      virtualisation.additionalPaths = [ own1 own2 ] ++ map
        (i: pkgs.runCommand "nixos-system-cheap-${toString i}" { } ''
          mkdir $out
          ln -s ${pkgs.buildEnv {
            name = "system-path";
            paths = config.environment.systemPackages ++ [ (demo "cheap-${toString i}" "x") ];
            ignoreCollisions = true;
          }} $out/sw
          ln -s ${config.system.build.kernel}/bzImage $out/kernel
          ln -s ${config.system.build.etc}/etc $out/etc
        '')
        (lib.range 1 30);
      virtualisation.memorySize = 4096;
      virtualisation.cores = 6;
    };
  };
  testScript = { nodes, ... }:
    let
      cheap = builtins.filter (p: pkgs.lib.hasInfix "cheap" (toString p)) nodes.machine.virtualisation.additionalPaths;
    in
    ''
      import time

      profile = "/nix/var/nix/profiles/system"
      db = "/home/ana/.local/share/sysman/history.db"

      def ana(command):
          return machine.succeed(f"su - ana -c 'XDG_RUNTIME_DIR=/run/user/1000 {command}'")

      def query(sql):
          return machine.succeed(f"sqlite3 -cmd '.timeout 5000' {db} \"{sql}\"").strip()

      def seen():
          return query("select value from events_state where name = 'nix'")

      def looked(link, target):
          machine.wait_until_succeeds(
              f"sqlite3 -cmd '.timeout 5000' {db} \"select value from events_state where name = 'nix'\""
              f" | grep -F '\"{link}\":\"{target}\"'", timeout=200)

      def events():
          rows = query("select summary || ' ' || data from events where kind = 'packages' order by t")
          print("EVENTS", rows)
          return rows.splitlines()

      def real(path):
          return machine.succeed(f"readlink -f {path}").strip()

      def activate(system):
          machine.succeed(f"{system}/bin/switch-to-configuration switch >&2")

      def switch(system):
          machine.succeed(f"nix-env -p {profile} --set {system}")
          activate(system)
          looked(profile, system)
          looked("/run/current-system", system)

      def changes():
          out = ana("sysmanctl changes --since 30d --limit 200")
          print("CHANGES", out)
          return out

      def dated(number, days):
          machine.succeed(f"touch -h -d '{days} days ago' {profile}-{number}-link")

      machine.wait_for_unit("user@1000.service")
      machine.wait_for_unit("sysmand.service", "ana")
      machine.wait_until_succeeds("test -S /run/user/1000/sysman.sock", timeout=60)
      print(machine.succeed("su - ana -c 'XDG_RUNTIME_DIR=/run/user/1000 systemctl --user show -p Environment sysmand'"))

      booted = real("/run/current-system")
      spec = {n: real(f"{booted}/specialisation/{n}") for n in ["first", "changed", "rebuilt", "kernel", "nftables", "open"]}
      base = spec["first"]
      assert "Firewall: NixOS firewall" in ana("sysmanctl about")
      assert "A restart is needed" not in ana("sysmanctl now")

      activate(base)
      machine.succeed(f"nix-env -p {profile} --set {base}")
      looked(profile, base)
      looked("/run/current-system", base)
      # leaving the booted system was a change of its own
      before = len(events())

      switch(spec["rebuilt"])
      assert len(events()) == before, "the same versions"
      switch(spec["changed"])
      assert len(events()) == before + 1, "a switch"
      assert "hersown" in events()[-1], "the collector knows whose packages to read"

      machine.succeed(f"nix-env -p {profile} --rollback")
      activate(spec["rebuilt"])
      looked(profile, spec["rebuilt"])
      looked("/run/current-system", spec["rebuilt"])
      assert len(events()) == before + 2, "a rollback"

      ana("nix-env -i ${own1}")
      own = real("/home/ana/.local/state/nix/profiles/profile")
      print("SEEN", seen())
      machine.wait_until_succeeds(
          f"sqlite3 -cmd '.timeout 5000' {db} \"select value from events_state where name = 'nix'\" | grep -F {own}",
          timeout=200)
      ana("nix-env -i ${own2}")
      own = real("/home/ana/.local/state/nix/profiles/profile")
      machine.wait_until_succeeds(
          f"sqlite3 -cmd '.timeout 5000' {db} \"select value from events_state where name = 'nix'\" | grep -F {own}",
          timeout=200)
      assert len(events()) == before + 3, "a profile of the user"

      machine.succeed(
          "systemd-run --user -M ana@ --unit=window -E WLR_BACKENDS=headless -E WLR_LIBINPUT_NO_DEVICES=1"
          " -E WLR_RENDERER=pixman -- /run/current-system/sw/bin/cage -- /run/current-system/sw/bin/sysman --open logs"
      )
      machine.wait_until_succeeds("test -S /run/user/1000/wayland-0", timeout=60)
      machine.sleep(30)
      ana("WAYLAND_DISPLAY=wayland-0 wtype -M ctrl -k f -m ctrl -s 500 cat:packages")
      machine.sleep(10)
      ana("WAYLAND_DISPLAY=wayland-0 grim /tmp/logs.png")
      machine.copy_from_machine("/tmp/logs.png", "")
      machine.succeed("systemctl --user -M ana@ stop window")

      dated(1, 20)
      dated(2, 15)
      dated(3, 10)

      def day(days):
          return machine.succeed(f"date -d '{days} days ago' +%F").strip()

      def told(text, days, wanted):
          for name in wanted:
              line = f"{day(days)} "
              assert any(l.startswith(line) and name in l for l in text.splitlines()), (days, name)

      out = changes()
      told(out, 10, ["hello was installed (2.12.3)", "hersown was installed (1.0)", "sysdemo was updated from 1.0 to 2.0", "tree was removed"])
      assert day(15) not in out, "a rebuild with the same versions"
      assert "set to start by itself" not in out, "a rebuild's own links"
      assert "/etc/static" not in out and "/etc/profile" not in out

      machine.succeed("echo x > /etc/sysdemo.conf")
      switch(spec["kernel"])
      waiting = ana("sysmanctl now")
      print("NOW kernel", waiting)
      assert "A restart is needed" in waiting
      dated(4, 5)
      out = changes()
      told(out, 5, ["linux went back to an older version from 6.18", "tree was installed", "hello was removed"])
      assert '"/etc/sysdemo.conf" was changed' in out

      machine.succeed(f"nix-env -p {profile} --delete-generations 2")
      assert "generations were removed" in changes()

      switch(spec["nftables"])
      assert "Firewall: nftables\n" in ana("sysmanctl about")
      switch(spec["open"])
      assert "Firewall: none running" in ana("sysmanctl about")

      def timed(command):
          start = time.monotonic()
          out = ana(command)
          print("TIMED", command, f"{time.monotonic() - start:.2f}s")
          return out

      timed("sysmanctl changes --since 30d")
      for path in "${toString cheap}".split():
          machine.succeed(f"nix-env -p {profile} --set {path}")
      print(timed("sysmanctl changes --since 30d"))
    '';
}
