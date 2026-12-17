{
  description = "zellij-hud: on-demand status bar and which-key plugin for zellij";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs =
    {
      nixpkgs,
      rust-overlay,
      flake-utils,
      ...
    }:
    let
      mkPkgs =
        system:
        import nixpkgs {
          inherit system;
          overlays = [ rust-overlay.overlays.default ];
        };
      mkRustToolchain =
        pkgs:
        pkgs.rust-bin.stable.latest.default.override {
          targets = [ "wasm32-wasip1" ];
        };
    in
    flake-utils.lib.eachDefaultSystem (
      system:
      let
        pkgs = mkPkgs system;
        rustToolchain = mkRustToolchain pkgs;
        rustPlatform = pkgs.makeRustPlatform {
          cargo = rustToolchain;
          rustc = rustToolchain;
        };

        # `nix run .#dev [-- <zellij args>]`: build the plugin and start a
        # throwaway zellij session that loads it. The session uses a copy of
        # your zellij config with the `zellij-hud` alias pointed at the local
        # build (the plugin opens its popups through that alias), so your
        # keybindings and other plugins stay the same. zellij itself comes
        # from your PATH, to test against the version you actually run.
        devRunner = pkgs.writeShellApplication {
          name = "zellij-hud-dev";
          runtimeInputs = [
            rustToolchain
            pkgs.coreutils
            pkgs.git
            pkgs.gnugrep
            pkgs.gnused
          ];
          text = ''
            session="''${ZELLIJ_HUD_SESSION:-hud-test}"
            src_dir="''${ZELLIJ_CONFIG_DIR:-$HOME/.config/zellij}"
            dev_dir="''${XDG_RUNTIME_DIR:-/tmp}/zellij-hud-dev"
            repo="$(git rev-parse --show-toplevel)"
            wasm="$repo/target/wasm32-wasip1/release/zellij-hud.wasm"

            if ! command -v zellij >/dev/null; then
              echo "zellij not found in PATH" >&2
              exit 1
            fi
            if ! grep -Eq 'zellij-hud[[:space:]]+location=' "$src_dir/config.kdl"; then
              echo "No 'zellij-hud location=...' alias in $src_dir/config.kdl" >&2
              echo "Define it in the plugins block and add \"zellij-hud\" to load_plugins." >&2
              exit 1
            fi

            (cd "$repo" && cargo build --release --target wasm32-wasip1)

            # Fresh config dir: the user's config with the alias pointed at
            # the local build, plus links to everything else (themes, layouts).
            rm -rf "$dev_dir"
            mkdir -p "$dev_dir"
            sed -E "s|(zellij-hud[[:space:]]+location=)\"[^\"]*\"|\1\"file:$wasm\"|" \
              "$src_dir/config.kdl" > "$dev_dir/config.kdl"
            for entry in "$src_dir"/*; do
              [ "$(basename "$entry")" = config.kdl ] || ln -s "$entry" "$dev_dir/"
            done

            zellij delete-session --force "$session" >/dev/null 2>&1 || true
            exec zellij --config-dir "$dev_dir" --session "$session" "$@"
          '';
        };
      in
      {
        packages.default = rustPlatform.buildRustPackage {
          pname = "zellij-hud";
          version = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).package.version;
          src = ./.;
          cargoLock.lockFile = ./Cargo.lock;
          doCheck = false;
          buildPhase = ''
            cargo build --target wasm32-wasip1 --release
          '';
          installPhase = ''
            mkdir -p $out/bin
            cp target/wasm32-wasip1/release/zellij-hud.wasm $out/bin/
          '';
        };

        apps.dev = {
          type = "app";
          program = "${devRunner}/bin/zellij-hud-dev";
        };

        devShells.default = pkgs.mkShell {
          buildInputs = [
            rustToolchain
            pkgs.rust-analyzer
            pkgs.binaryen # wasm-opt
            # `cargo test` builds for the host target, which pulls in
            # zellij-utils -> isahc -> curl -> openssl-sys.
            pkgs.pkg-config
            pkgs.openssl
          ];
        };
      }
    );
}
