{
  description = "Ripcord development shell";

  inputs = {
    nixpkgs.url = "github:nixos/nixpkgs/nixos-unstable";
  };

  outputs =
    {
      self,
      nixpkgs,
    }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-darwin"
      ];
      forAllSystems =
        f:
        nixpkgs.lib.genAttrs systems (
          system:
          f (import nixpkgs {
            inherit system;
          })
        );
    in
    {
      devShells = forAllSystems (pkgs: {
        # rust-toolchain.toml pins the Rust version that rustup installs.
        default = pkgs.mkShell {
          # The host bzip2 found by pkg-config may not link inside the Nix
          # SDK. Use bzip2-sys's bundled copy for the sherpa build script.
          BZIP2_NO_PKG_CONFIG = "1";
          buildInputs =
            with pkgs;
            [
              gh
              python3
              rustup
              ripgrep
            ]
            ++ nixpkgs.lib.optionals pkgs.stdenv.isLinux [
              docker
              docker-compose
            ];
        };
      });
    };
}
