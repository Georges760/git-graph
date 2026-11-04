{
  description = "Native git graph visualizer for the desktop and the terminal";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
  };

  outputs =
    { self, nixpkgs }:
    let
      supportedSystems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = nixpkgs.lib.genAttrs supportedSystems;

      pkgsFor = system: nixpkgs.legacyPackages.${system};

      # loaded at runtime by the desktop window (winit dlopens them)
      runtimeLibs =
        pkgs: with pkgs; [
          wayland
          libxkbcommon
        ];

      mkPackage =
        pkgs:
        pkgs.rustPlatform.buildRustPackage {
          pname = "git-graph";
          version = "0.1.0";

          src = ./.;

          cargoLock = {
            lockFile = ./Cargo.lock;
            # blit is a git dependency
            allowBuiltinFetchGit = true;
          };

          # same as .cargo/config.toml: blit-executor uses a lint-only nightly feature
          env.RUSTC_BOOTSTRAP = "blit_executor";

          nativeBuildInputs = with pkgs; [
            pkg-config
          ];

          postFixup = ''
            patchelf --set-rpath "${pkgs.lib.makeLibraryPath (runtimeLibs pkgs)}" $out/bin/git-graph
          '';
        };
    in
    {
      packages = forAllSystems (
        system:
        let
          pkgs = pkgsFor system;
        in
        {
          default = mkPackage pkgs;
          git-graph = mkPackage pkgs;
        }
      );

      devShells = forAllSystems (
        system:
        let
          pkgs = pkgsFor system;
        in
        {
          default = pkgs.mkShell {
            inputsFrom = [ (mkPackage pkgs) ];

            packages = runtimeLibs pkgs;

            LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath (runtimeLibs pkgs);
          };
        }
      );
    };
}
