// Test for a computer (no board needed): the payload built by otlp_payload.h must be
// byte-for-byte equal to otlp_payload_golden.json. That file was captured from the
// firmware's previous payload builder for the input in otlp_golden_input.h, so a
// difference means Grafana would receive something else than before.
//
// Run with: firmware/test/run_host_tests.sh

#include <cmath>
#include <cstdio>
#include <fstream>
#include <limits>
#include <sstream>
#include <string>

#include "../air_quality_monitor/src/telemetry/otlp_payload.h"
#include "otlp_golden_input.h"

static int failures = 0;

#define CHECK(condition)                                                    \
  do {                                                                      \
    if (!(condition)) {                                                     \
      fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #condition);  \
      failures++;                                                           \
    }                                                                       \
  } while (0)

static bool contains(const std::string& text, const char* part) {
  return text.find(part) != std::string::npos;
}

int main(int argc, char** argv) {
  const char* goldenPath = argc > 1 ? argv[1] : "otlp_payload_golden.json";

  std::ifstream goldenFile(goldenPath, std::ios::binary);
  if (!goldenFile) {
    fprintf(stderr, "Cannot open %s\n", goldenPath);
    return 2;
  }
  std::stringstream buffer;
  buffer << goldenFile.rdbuf();
  std::string golden = buffer.str();
  while (!golden.empty() && (golden.back() == '\n' || golden.back() == '\r')) {
    golden.pop_back();  // An editor may have added a final newline
  }
  CHECK(!golden.empty());

  const uint64_t timeUnixNano = GOLDEN_TIME_UNIX_S * 1000000000ULL;

  // 1. Same bytes as the previous builder
  std::string payload;
  size_t size = writeOtlpMetricsJson(payload, GOLDEN_METRICS, GOLDEN_COUNT,
                                     GOLDEN_LOCATION, GOLDEN_DEVICE_ID, timeUnixNano);
  CHECK(size == payload.size());
  CHECK(payload == golden);
  if (payload != golden) {
    size_t at = 0;
    while (at < payload.size() && at < golden.size() && payload[at] == golden[at]) at++;
    fprintf(stderr, "  first difference at byte %zu (built %zu bytes, golden %zu bytes)\n",
            at, payload.size(), golden.size());
  }

  // 2. The entry flagged invalid is left out, the valid ones around it are kept
  CHECK(!contains(payload, "\"pm4_0_count\""));
  CHECK(contains(payload, "\"pm2_5_count\""));
  CHECK(contains(payload, "\"pm10_count\""));

  // 3. Without location and device ID the labels are left out, the rest still builds
  std::string bare;
  size_t bareSize = writeOtlpMetricsJson(bare, GOLDEN_METRICS, GOLDEN_COUNT, nullptr, nullptr, timeUnixNano);
  CHECK(bareSize > 0 && bareSize == bare.size());
  CHECK(!contains(bare, "\"location\""));
  CHECK(!contains(bare, "\"device_id\""));
  CHECK(contains(bare, "\"temperature_celsius\""));

  // 4. Writing into a string that already has content replaces it
  std::string reused = "leftover";
  writeOtlpMetricsJson(reused, GOLDEN_METRICS, GOLDEN_COUNT, GOLDEN_LOCATION, GOLDEN_DEVICE_ID, timeUnixNano);
  CHECK(reused == golden);

  // 5. Non-finite values (NaN, +/-Inf) are skipped even if valid == true
  const MetricEntry nonFinite[] = {
    {"ok_metric", "Valid", "u", 12.5f, true},
    {"nan_metric", "NaN", "u", std::numeric_limits<float>::quiet_NaN(), true},
    {"inf_metric", "Inf", "u", std::numeric_limits<float>::infinity(), true},
    {"ninf_metric", "-Inf", "u", -std::numeric_limits<float>::infinity(), true},
  };
  std::string filtered;
  size_t filteredSize = writeOtlpMetricsJson(filtered, nonFinite, 4, GOLDEN_LOCATION, GOLDEN_DEVICE_ID, timeUnixNano);
  CHECK(filteredSize > 0 && filteredSize == filtered.size());
  CHECK(contains(filtered, "\"ok_metric\""));
  CHECK(!contains(filtered, "\"nan_metric\""));
  CHECK(!contains(filtered, "\"inf_metric\""));
  CHECK(!contains(filtered, "\"ninf_metric\""));
  CHECK(!contains(filtered, "null"));

  if (failures == 0) {
    printf("test_otlp_payload: OK (%zu bytes)\n", payload.size());
  }
  return failures == 0 ? 0 : 1;
}
