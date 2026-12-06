#ifndef SENSOR_INTERFACE_H
#define SENSOR_INTERFACE_H

// No Arduino dependencies here: this header is also compiled by the tests on a computer
#include <stdint.h>

// ============================================
// Metric Data Structure (for registry)
// ============================================
struct MetricEntry {
  const char* name;         // e.g., "temperature_celsius"
  const char* description;  // e.g., "Current room temperature"
  const char* unit;         // e.g., "°C"
  float value;              // The actual value
  bool valid;               // Whether this entry has valid data
};

// ============================================
// Sensor Interface - Base class for all sensors
// ============================================
class ISensor {
public:
  virtual ~ISensor() {}

  // Initialize the sensor hardware
  // Returns true if successful
  virtual bool begin() = 0;

  // Get the sensor name/identifier
  virtual const char* getName() const = 0;

  // Get the number of metrics this sensor provides
  virtual uint8_t getMetricCount() const = 0;

  // Read sensor and fill metrics array
  // Returns the number of metrics filled (0 on error)
  // The metrics array should have at least getMetricCount() elements
  virtual uint8_t readMetrics(MetricEntry* metrics, uint8_t maxMetrics) = 0;

  // Check if sensor is ready/initialized
  virtual bool isReady() const = 0;

  // Optional periodic work (e.g. SPS30 fan cleaning). Called once per loop() pass,
  // also while WiFi is down, with the current millis(). Must return quickly.
  virtual void tick(uint32_t nowMs) { (void)nowMs; }
};

#endif