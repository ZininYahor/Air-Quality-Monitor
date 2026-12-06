#ifndef SPS30_SENSOR_H
#define SPS30_SENSOR_H

#include <Arduino.h>
#include <Preferences.h>
#include <SensirionI2cSps30.h>
#include "../hal/i2c_bus.h"
#include "sensor_interface.h"
#include "fan_cleaning_schedule.h"

// ============================================
// Number of metrics provided by SPS30:
// 10 particle metrics + fan cleaning age + device status
// ============================================
#define SPS30_METRIC_COUNT 12

// ============================================
// SPS30 Sensor Class - Implements ISensor
// ============================================
class SPS30Sensor : public ISensor {
private:
  SensirionI2cSps30 sps30;
  I2cBus& bus;  // Selected before every use: it may share its controller with another bus
  bool ready;
  const char* sensorName;

  // Failed reads in a row; at SENSOR_MAX_FAILED_READS the sensor is marked not ready
  uint8_t failedReads;

  // millis() when measurement mode was (re)started, for the start-up time
  uint32_t measurementStartMs;

  // The Device Status Register can be read from sensor firmware 2.2 on
  bool statusRegisterSupported;

  // Fan cleaning schedule; its counter is kept in NVS (Preferences)
  FanCleaningSchedule cleaning;
  Preferences prefs;
  bool prefsOk;
  uint32_t cleanCount;

  void noteFailedRead();
  void logError(const char* what, int16_t error);
  void beginCleaningSchedule();
  void saveMeasurementTime(uint32_t seconds);
  bool startFanCleaning();
  bool readDeviceStatus(float& statusCode);

public:
  // begin() starts the I2C bus if needed
  SPS30Sensor(I2cBus& i2cBus, const char* name = "SPS30");

  // Destructor
  virtual ~SPS30Sensor() {}

  // ============================================
  // ISensor Interface Implementation
  // ============================================

  // Initialize the sensor hardware and start the measurement
  // (safe to call again: used to recover a sensor that stopped responding)
  bool begin() override;

  // Get the sensor name
  const char* getName() const override;

  // Get the number of metrics
  uint8_t getMetricCount() const override;

  // Read sensor and fill metrics array
  uint8_t readMetrics(MetricEntry* metrics, uint8_t maxMetrics) override;

  // Check if sensor is ready
  bool isReady() const override;

  // Count measurement time and start a fan cleaning when one is due
  void tick(uint32_t nowMs) override;

  // Validate PM value
  static bool isValidPmValue(float value);
};

#endif
