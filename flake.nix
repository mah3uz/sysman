{
  description = "System monitor for Linux: a metrics collector with crash log and history, and an app";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.11";

  outputs = { self, nixpkgs }:
    let
      each = nixpkgs.lib.genAttrs [ "x86_64-linux" "aarch64-linux" ];
    in
    {
      packages = each (system: rec {
        sysman = nixpkgs.legacyPackages.${system}.callPackage ./dist/nix/package.nix { };
        default = sysman;
      });

      apps = each (system: {
        default = {
          type = "app";
          program = "${self.packages.${system}.default}/bin/sysman";
          meta.description = "sysman, the system monitor";
        };
      });

      nixosModules.default = import ./dist/nix/module.nix self;

      checks = each (system: {
        vm = import ./dist/nix/test.nix self nixpkgs.legacyPackages.${system};
        history = import ./dist/nix/history.nix self nixpkgs.legacyPackages.${system};
      });
    };
}
