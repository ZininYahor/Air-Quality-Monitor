// Fixed input for the OTLP payload byte-for-byte golden test (11 valid metrics
// plus one entry flagged invalid that must be left out of the payload). Full
// 17-metric serialization is checked separately in test_otlp_payload.cpp.
static const MetricEntry GOLDEN_METRICS[] = {
  {"temperature_celsius", "Current room temperature", "°C", 23.45f, true},
  {"humidity_percent", "Current room humidity", "%", 41.2f, true},
  {"pm1_0_mass", "PM1.0 mass concentration", "ug/m3", 1.23f, true},
  {"pm2_5_mass", "PM2.5 mass concentration", "ug/m3", 2.34f, true},
  {"pm4_0_mass", "PM4.0 mass concentration", "ug/m3", 3.45f, true},
  {"pm10_mass", "PM10 mass concentration", "ug/m3", 4.56f, true},
  {"pm0_5_count", "PM0.5 particle count", "#/cm3", 10.1f, true},
  {"pm1_0_count", "PM1.0 particle count", "#/cm3", 12.2f, true},
  {"pm2_5_count", "PM2.5 particle count", "#/cm3", 13.3f, true},
  {"pm4_0_count", "PM4.0 particle count", "#/cm3", 99999.0f, false},
  {"pm10_count", "PM10 particle count", "#/cm3", 13.5f, true},
  {"typical_particle_size", "Typical particle size", "um", 0.62f, true},
};
static const uint8_t GOLDEN_COUNT = sizeof(GOLDEN_METRICS) / sizeof(GOLDEN_METRICS[0]);
static const char* const GOLDEN_LOCATION = "test_room";
static const char* const GOLDEN_DEVICE_ID = "test-device";
static const uint64_t GOLDEN_TIME_UNIX_S = 1700000000ULL;
