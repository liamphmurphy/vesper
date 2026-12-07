{
  description = "Vesper TUI — terminal-native Rust client for Vesper";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  };

  outputs = { self, nixpkgs }:
    let
      systems = [ "aarch64-darwin" "x86_64-linux" "aarch64-linux" ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      packages = forAllSystems (pkgs: rec {
        vesper-tui = pkgs.rustPlatform.buildRustPackage {
          pname = "vesper-tui";
          version = "0.1.0";
          src = ./rust;
          cargoLock = {
            lockFile = ./rust/Cargo.lock;
          };
          cargoBuildFlags = [ "-p" "vesper-tui" ];
          cargoTestFlags = [ "-p" "vesper-tui" ];
          meta = with pkgs.lib; {
            description = "Terminal-native Rust client for Vesper";
            homepage = "https://github.com/liamphmurphy/vesper";
            license = licenses.mit;
            mainProgram = "vesper-tui";
          };
        };
        default = vesper-tui;
      });
    };
}
