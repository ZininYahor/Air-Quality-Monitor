#!/bin/sh
# Runs the tests that need no board: the OTLP payload format, the SPS30 fan
# cleaning schedule, the case fan's speed arithmetic and the send restart rule.
# They compile the firmware's own headers on this computer.
#
# Needs only a C++17 compiler (no external Arduino libraries required).
# usage: firmware/test/run_host_tests.sh
set -eu

cd "$(dirname "$0")"
CXX="${CXX:-c++}"

out="$(mktemp -d)"
trap 'rm -rf "$out"' EXIT

"$CXX" -std=c++17 -Wall -Wextra test_otlp_payload.cpp -o "$out/test_otlp_payload"
"$out/test_otlp_payload" otlp_payload_golden.json

"$CXX" -std=c++17 -Wall -Wextra test_fan_cleaning_schedule.cpp -o "$out/test_fan_cleaning_schedule"
"$out/test_fan_cleaning_schedule"

"$CXX" -std=c++17 -Wall -Wextra test_case_fan_speed.cpp -o "$out/test_case_fan_speed"
"$out/test_case_fan_speed"

"$CXX" -std=c++17 -Wall -Wextra test_send_restart_rule.cpp -o "$out/test_send_restart_rule"
"$out/test_send_restart_rule"

echo "All host tests passed"
