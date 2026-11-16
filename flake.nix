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
        in
        {
          default = pkgs.mkShell {
            packages = with pkgs; [
              openssl
              pkg-config
              (pkgs.rust-bin.stable."1.100.0".minimal.override {
                extensions = [
                  "rust-src"
                  "rust-analyzer"
                  "rustfmt"
                  "clippy"
                ];
              })
              hyperfine
              nixd
              nixfmt
            ];
          };
        }
      );
    };
}
