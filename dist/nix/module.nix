self:
{ config, lib, pkgs, ... }:
let
  cfg = config.services.sysman;
  sysman = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
in
{
  options.services.sysman = {
    enable = lib.mkEnableOption "sysman and its collector, started for each user at login";
    helper.enable = lib.mkEnableOption ''
      the privileged helper, which reads what only an administrator may and answers members of the group wheel
    '';
  };

  config = lib.mkMerge [
    (lib.mkIf cfg.enable {
      environment.systemPackages = [ sysman ];
      systemd.packages = [ sysman ];
      systemd.user.services.sysmand = {
        wantedBy = [ "default.target" ];
        # a unit's own PATH replaces the user's, and the collector runs the system's programs
        path = [ "/run/wrappers" "/run/current-system/sw" "/etc/profiles/per-user/%u" ];
      };
    })
    (lib.mkIf (cfg.enable && cfg.helper.enable) {
      systemd.services.sysman-helper = {
        wantedBy = [ "multi-user.target" ];
        path = [ pkgs.smartmontools ];
      };
    })
  ];
}
