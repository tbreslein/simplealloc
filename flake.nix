{
  description = "small Rust library providing custom allocators";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    { nixpkgs, rust-overlay, ... }:
    let
      systems = [
        "aarch64-darwin"
        "aarch64-linux"
        "x86_64-linux"
      ];
      overlays = [ (import rust-overlay) ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
    in
    {
      devShells = forAllSystems (
        system:
        let
          pkgs = import nixpkgs { inherit system overlays; };
          rustStable = pkgs.rust-bin.stable."1.100.0".minimal.override {
            extensions = [
              "rust-src"
              "rust-analyzer"
              "rustfmt"
              "clippy"
            ];
          };
          # kept off PATH (both toolchains ship bin/cargo); used via NIGHTLY_CARGO
          rustNightly = pkgs.rust-bin.nightly."2026-11-16".minimal.override {
            extensions = [
              "miri"
              "rust-src"
            ];
          };
        in
        {
          default = pkgs.mkShell {
            packages = with pkgs; [
              openssl
              pkg-config
              rustStable
              hyperfine
              nixd
              nixfmt
            ];
            shellHook = ''
              export NIGHTLY_CARGO="${rustNightly}/bin/cargo"
            '';
          };
        }
      );
    };
}
