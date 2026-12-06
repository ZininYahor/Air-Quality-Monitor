{
  description = "Air-quality monitor backend: dev shell for the Rust Cloudflare Worker";

  # Enter with `sh tools/dev-shell.sh` (or `sh tools/dev-shell.sh <command>`).
  # It uses a `path:` flake made of only this file and flake.lock: most of the
  # repository is not tracked by git yet (a git flake sees tracked files only),
  # and `nix develop path:<this folder>` would copy target/ and node_modules/
  # into the store.
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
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
        "x86_64-darwin"
        "aarch64-linux"
        "x86_64-linux"
      ];
      forAllSystems =
        f:
        nixpkgs.lib.genAttrs systems (
          system:
          f (
            import nixpkgs {
              inherit system;
              overlays = [ rust-overlay.overlays.default ];
            }
          )
        );
    in
    {
      devShells = forAllSystems (
        pkgs:
        let
          # Stable Rust with the Wasm target, separate from any rustup toolchain.
          rust = pkgs.rust-bin.stable.latest.default.override {
            targets = [ "wasm32-unknown-unknown" ];
          };
          # Must match the `wasm-bindgen` version pinned in crates/worker/Cargo.toml.
          wasmBindgen = pkgs.wasm-bindgen-cli_0_2_130;
        in
        {
          default = pkgs.mkShell {
            packages = [
              rust
              pkgs.nodejs_26 # current Node.js LTS; Wrangler runs from node_modules
              pkgs.worker-build # must match the `worker` crate version (0.9)
              wasmBindgen
              pkgs.binaryen # wasm-opt
              pkgs.esbuild
            ];

            # worker-build would otherwise download these three tools into
            # ~/Library/Caches; point it at the Nix ones instead.
            WASM_BINDGEN_BIN = "${wasmBindgen}/bin/wasm-bindgen";
            WASM_OPT_BIN = "${pkgs.binaryen}/bin/wasm-opt";
            ESBUILD_BIN = "${pkgs.esbuild}/bin/esbuild";

            # tools/worker-build.sh refuses to run without this, so a build
            # outside the shell can never fall back to `rustup target add`.
            AQM_DEV_SHELL = "1";

            # Local dev stays local: no usage telemetry from Wrangler, and no
            # download of the `request.cf` sample from workers.cloudflare.com.
            WRANGLER_SEND_METRICS = "false";
            CLOUDFLARE_CF_FETCH_ENABLED = "false";
          };
        }
      );
    };
}
