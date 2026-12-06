// Writes OTLP packets with the firmware's own builder
// (firmware/air_quality_monitor/src/telemetry/otlp_payload.h), so the
// parser's tests read the exact bytes the device sends.
//
// Names, descriptions and units are copied from sht4x_sensor.cpp, sps30_sensor.cpp,
// device_health_sensor.h and case_fan.cpp, in the order air_quality_monitor.ino
// registers the sensors: SHT4x, SPS30, device health, case fan.
//
// usage: gen_packets <full_packet.json> <null_values_packet.json>
// Rerun with gen_packets.sh in this folder.

#include <cmath>
#include <cstdio>
#include <limits>
#include <string>

#include "telemetry/otlp_payload.h"

// All 17 metrics the backend has a column for. The last four values are whole
// numbers, as on the device (status flags, RSSI, free heap, rpm).
static const MetricEntry FULL_METRICS[] = {
  {"temperature_celsius", "Current room temperature", "°C", 23.45f, true},
  {"humidity_percent", "Current room humidity", "%", 41.2f, true},
  {"pm1_0_mass", "PM1.0 mass concentration", "ug/m3", 1.23f, true},
  {"pm2_5_mass", "PM2.5 mass concentration", "ug/m3", 2.34f, true},
  {"pm4_0_mass", "PM4.0 mass concentration", "ug/m3", 3.45f, true},
  {"pm10_mass", "PM10 mass concentration", "ug/m3", 4.56f, true},
  {"pm0_5_count", "PM0.5 particle count", "#/cm3", 10.1f, true},
  {"pm1_0_count", "PM1.0 particle count", "#/cm3", 12.2f, true},
  {"pm2_5_count", "PM2.5 particle count", "#/cm3", 13.3f, true},
  {"pm4_0_count", "PM4.0 particle count", "#/cm3", 13.4f, true},
  {"pm10_count", "PM10 particle count", "#/cm3", 13.5f, true},
  {"typical_particle_size", "Typical particle size", "um", 0.62f, true},
  {"sps30_fan_cleaning_age", "SPS30 measurement time since the last fan cleaning", "h", 12.5f, true},
  {"sps30_device_status",
   "SPS30 status flags (sum): 1 fan speed out of range, 2 laser failure, 4 fan failure", "", 0.0f,
   true},
  {"wifi_rssi", "WiFi signal strength", "dBm", -61.0f, true},
  {"heap_free", "Free heap memory", "By", 182344.0f, true},
  {"case_fan_speed", "Case fan speed (tachometer)", "rpm", 1450.0f, true},
};

// Non-finite values (ArduinoJson writes them as null), one metric the backend does
// not know, and no location or device ID.
static const MetricEntry NULL_VALUES_METRICS[] = {
  {"temperature_celsius", "Current room temperature", "°C", std::numeric_limits<float>::quiet_NaN(), true},
  {"humidity_percent", "Current room humidity", "%", std::numeric_limits<float>::infinity(), true},
  {"pm2_5_mass", "PM2.5 mass concentration", "ug/m3", 2.34f, true},
  {"co2_ppm", "CO2 concentration", "ppm", 612.0f, true},
  {"wifi_rssi", "WiFi signal strength", "dBm", -std::numeric_limits<float>::infinity(), true},
};

static const uint64_t TIME_UNIX_S = 1796126400ULL;

template <size_t N>
static bool writePacket(const char* path, const MetricEntry (&metrics)[N], const char* location,
                        const char* deviceId) {
  std::string payload;
  size_t size = writeOtlpMetricsJson(payload, metrics, (uint8_t)N, location, deviceId,
                                     TIME_UNIX_S * 1000000000ULL);
  if (size == 0 || size != payload.size()) {
    fprintf(stderr, "Could not build the packet for %s\n", path);
    return false;
  }
  FILE* file = fopen(path, "wb");
  if (!file) {
    fprintf(stderr, "Cannot write %s\n", path);
    return false;
  }
  bool ok = fwrite(payload.data(), 1, payload.size(), file) == payload.size();
  ok = fclose(file) == 0 && ok;
  return ok;
}

int main(int argc, char** argv) {
  if (argc != 3) {
    fprintf(stderr, "usage: %s <full_packet.json> <null_values_packet.json>\n", argv[0]);
    return 2;
  }
  bool ok = writePacket(argv[1], FULL_METRICS, "test_room", "test-device") &&
            writePacket(argv[2], NULL_VALUES_METRICS, nullptr, nullptr);
  return ok ? 0 : 1;
}
