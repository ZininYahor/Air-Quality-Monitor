#!/bin/sh
# Compiles the firmware for both supported boards with all warnings on.
# The build output goes to a temporary folder that is deleted afterwards:
# the compiled firmware contains the WiFi password and Grafana token from secrets.h.
#
# usage: firmware/test/build_all.sh
set -eu

sketch="$(cd "$(dirname "$0")/../air_quality_monitor" && pwd)"
out="$(mktemp -d)"
trap 'rm -rf "$out"' EXIT

# The compiler and arduino-cli's ctags step write temporary files too. Keep them
# in the same folder, so they are deleted with the build. `nix shell` clears
# TMPDIR, and without it the ctags step fails ("cannot open temporary file").
mkdir "$out/tmp"
export TMPDIR="$out/tmp"

# PartitionScheme=huge_app gives 3 MB to app0 (instead of 1.25 MB with unused OTA),
# keeping nvs at 0x9000 intact.
for fqbn in esp32:esp32:XIAO_ESP32C6:PartitionScheme=huge_app esp32:esp32:esp32:PartitionScheme=huge_app; do
  echo "=== $fqbn ==="
  board="${fqbn%:PartitionScheme=*}"
  arduino-cli compile --fqbn "$fqbn" --warnings all --build-path "$out/${board##*:}" "$sketch"
done

echo "Both boards built"
