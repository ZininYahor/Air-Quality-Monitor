#ifndef DEVICE_HEALTH_SENSOR_H
#define DEVICE_HEALTH_SENSOR_H

#include <Arduino.h>
#include <WiFi.h>
#include "sensor_interface.h"

// ============================================
// Device Health - the board's own state as metrics
// ============================================
// Registered like a sensor, so a board whose real sensors have failed still
// reports that it is alive.
class DeviceHealthSensor : public ISensor {
public:
  bool begin() override { return true; }
  const char* getName() const override { return "Device"; }
  uint8_t getMetricCount() const override { return 2; }
  bool isReady() const override { return true; }

  uint8_t readMetrics(MetricEntry* metrics, uint8_t maxMetrics) override {
    if (!metrics || maxMetrics < 2) {
      return 0;
    }

    metrics[0].name = "wifi_rssi";
    metrics[0].description = "WiFi signal strength";
    metrics[0].unit = "dBm";
    metrics[0].value = (float)WiFi.RSSI();
    metrics[0].valid = true;

    metrics[1].name = "heap_free";
    metrics[1].description = "Free heap memory";
    metrics[1].unit = "By";
    metrics[1].value = (float)ESP.getFreeHeap();
    metrics[1].valid = true;

    Serial.printf("  Heap: %lu bytes free, lowest %lu, largest block %lu\n",
                  (unsigned long)ESP.getFreeHeap(),
                  (unsigned long)ESP.getMinFreeHeap(),
                  (unsigned long)ESP.getMaxAllocHeap());
    return 2;
  }
};

#endif
