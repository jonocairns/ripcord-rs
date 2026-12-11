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
          buildInputs =
            with pkgs;
            [
              gh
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
