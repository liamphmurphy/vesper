{
  description = "Vesper — Rust server and terminal-native TUI client";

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
        vesper = pkgs.rustPlatform.buildRustPackage {
          pname = "vesper";
          version = "0.1.0";
          # Include the repository root because vesper-db embeds server/migrations
          # and vesper-http embeds server/internal/httpapi/signin_page.html.
          src = ./.;
          cargoRoot = "rust";
          buildAndTestSubdir = "rust";
          cargoLock = {
            lockFile = ./rust/Cargo.lock;
          };
          cargoBuildFlags = [ "-p" "vesper" "--bin" "vesper" ];
          # Server crate tests require a live PostgreSQL 17 instance.
          doCheck = false;
          meta = with pkgs.lib; {
            description = "Vesper Rust server binary (serve, app, runner, migrate, export, import, doctor, pack)";
            homepage = "https://github.com/liamphmurphy/vesper";
            license = licenses.mit;
            mainProgram = "vesper";
          };
        };
        default = vesper-tui;
      });
    };
}
