#ifndef SENSOR_REGISTRY_H
#define SENSOR_REGISTRY_H

#include <Arduino.h>
#include "sensor_interface.h"

// ============================================
// Registry Configuration
// ============================================
#define MAX_SENSORS 8
#define MAX_TOTAL_METRICS 32

// ============================================
// Sensor Registry Class
// Owns the list of sensors and the metrics read from them.
// It does not send anything: the sketch passes the metrics on.
// ============================================
class SensorRegistry {
private:
  // Registered sensors
  ISensor* sensors[MAX_SENSORS];
  uint8_t sensorCount;

  // Collected metrics from all sensors
  MetricEntry allMetrics[MAX_TOTAL_METRICS];
  uint8_t totalMetricCount;

  // millis() of the last attempt to re-initialize sensors that are not ready
  uint32_t lastReinitMs;

public:
  // Constructor
  SensorRegistry();

  // Register a sensor
  // Returns true if registered successfully
  bool registerSensor(ISensor* sensor);

  // Initialize all registered sensors
  // Returns the number of successfully initialized sensors
  uint8_t initAllSensors();

  // Read data from all ready sensors and fill the metrics array
  // Returns the number of entries filled (some may be flagged invalid)
  uint8_t collectAllMetrics();

  // Metrics filled by the last collectAllMetrics() call
  const MetricEntry* getMetrics() const;
  uint8_t getMetricCount() const;

  // Housekeeping, call once per loop() pass (also while WiFi is down):
  // runs every sensor's tick(), and re-initializes sensors that are not ready
  // every SENSOR_REINIT_INTERVAL
  void tick(uint32_t nowMs);

  // Print the valid metrics of the last collection to Serial
  void printMetrics() const;

  // Print registry status to Serial
  void printStatus() const;
};

// ============================================
// Global registry instance
// ============================================
extern SensorRegistry sensorRegistry;

#endif
