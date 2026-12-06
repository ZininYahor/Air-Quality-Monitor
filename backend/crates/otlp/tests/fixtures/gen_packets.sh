#!/bin/sh
# Rebuilds full_packet.json and null_values_packet.json with the firmware's firmware/air_quality_monitor/src/telemetry/otlp_payload.h (needs c++ and ArduinoJson).
set -eu; d="$(cd "$(dirname "$0")" && pwd)"; t="$(mktemp -d)"; trap 'rm -rf "$t"' EXIT; "${CXX:-c++}" -std=c++17 -Wall -Wextra -I"${ARDUINOJSON_SRC:-$HOME/Documents/Arduino/libraries/ArduinoJson/src}" -I"$d/../../../../../firmware/air_quality_monitor/src" "$d/gen_packets.cpp" -o "$t/gen_packets" && "$t/gen_packets" "$d/full_packet.json" "$d/null_values_packet.json"
