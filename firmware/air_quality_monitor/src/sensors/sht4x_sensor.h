#ifndef SHT4X_SENSOR_H
#define SHT4X_SENSOR_H

#include <Arduino.h>
#include "Adafruit_SHT4x.h"
#include "../hal/i2c_bus.h"
#include "sensor_interface.h"

// ============================================
// SHT4x Sensor Class - Implements ISensor
// ============================================
class SHT4xSensor : public ISensor {
private:
  Adafruit_SHT4x sht4;
  I2cBus& bus;  // Selected before every use: it may share its controller with another bus
  bool ready;
  const char* sensorName;

  // Failed reads in a row; at SENSOR_MAX_FAILED_READS the sensor is marked not ready
  uint8_t failedReads;
  void noteFailedRead();

public:
  // begin() starts the I2C bus if needed
  SHT4xSensor(I2cBus& i2cBus, const char* name = "SHT4x");

  // Destructor
  virtual ~SHT4xSensor() {}

  // ============================================
  // ISensor Interface Implementation
  // ============================================

  // Initialize the sensor hardware
  // (safe to call again: used to recover a sensor that stopped responding)
  bool begin() override;

  // Get the sensor name
  const char* getName() const override;

  // Get the number of metrics (temperature + humidity = 2)
  uint8_t getMetricCount() const override;

  // Read sensor and fill metrics array
  uint8_t readMetrics(MetricEntry* metrics, uint8_t maxMetrics) override;

  // Check if sensor is ready
  bool isReady() const override;

  // Validate temperature value
  static bool isValidTemperature(float value);

  // Validate humidity value
  static bool isValidHumidity(float value);
};

#endif
