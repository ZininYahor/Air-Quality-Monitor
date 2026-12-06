#!/bin/sh
# Enters the dev shell of flake.nix, or runs one command in it:
#
#   sh tools/dev-shell.sh                 # interactive shell
#   sh tools/dev-shell.sh npm run build   # one command
#
# Why not `nix develop path:<backend>` directly: a `path:` flake copies the
# whole folder into /nix/store on every change, target/ and node_modules/
# included (over 1 GB after one build). This script copies only flake.nix and
# flake.lock into target/dev-shell/ and uses that as the flake, so the store
# copy is two small files. Once flake.nix and flake.lock are tracked by git,
# plain `nix develop` in this folder works as well (git flakes copy tracked
# files only).
set -eu

backend=$(cd "$(dirname "$0")/.." && pwd)
flake_dir="$backend/target/dev-shell"
mkdir -p "$flake_dir"
cp "$backend/flake.nix" "$backend/flake.lock" "$flake_dir/"

cd "$backend"
if [ "$#" -eq 0 ]; then
  exec nix develop "path:$flake_dir"
else
  exec nix develop "path:$flake_dir" -c "$@"
fi
