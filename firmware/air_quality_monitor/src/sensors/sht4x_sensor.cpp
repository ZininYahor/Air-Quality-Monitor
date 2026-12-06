#include "sht4x_sensor.h"
#include "../config/config.h"

// ============================================
// Constructor
// ============================================
SHT4xSensor::SHT4xSensor(I2cBus& i2cBus, const char* name)
  : bus(i2cBus), ready(false), sensorName(name), failedReads(0) {
}

// ============================================
// Count a failed read; give up on the sensor after several in a row
// (the registry then re-runs begin() periodically)
// ============================================
void SHT4xSensor::noteFailedRead() {
  if (++failedReads >= SENSOR_MAX_FAILED_READS) {
    ready = false;
    Serial.print("⚠ ");
    Serial.print(sensorName);
    Serial.println(" keeps failing, marked not ready (will be re-initialized)");
  }
}

// ============================================
// Initialize the sensor
// ============================================
bool SHT4xSensor::begin() {
  ready = false;
  failedReads = 0;

  Serial.print("Initializing ");
  Serial.print(sensorName);
  Serial.println(" sensor...");

  // Reset/select the I2C controller on this sensor's pins (releasing any stuck SDA
  // line if a brownout happened mid-read): the driver calls Wire.begin() without pins.
  if (!bus.recover()) {
    Serial.print("✗ ");
    Serial.print(sensorName);
    Serial.println(": I2C bus not available");
    return false;
  }

  // Try to find the sensor
  if (!sht4.begin(&bus.wire())) {
    Serial.print("✗ Failed to find ");
    Serial.print(sensorName);
    Serial.println(" sensor!");
    Serial.printf("Check wiring: SDA -> GPIO%d, SCL -> GPIO%d (see config.h), VCC -> 3.3V, GND -> GND\n",
                  bus.sdaPin(), bus.sclPin());
    return false;
  }

  Serial.print("✓ ");
  Serial.print(sensorName);
  Serial.println(" sensor found!");

  // Print serial number
  uint32_t serial = sht4.readSerial();
  Serial.print("  Serial Number: 0x");
  Serial.println(serial, HEX);

  // Set high precision measurements
  sht4.setPrecision(SHT4X_HIGH_PRECISION);
  Serial.println("  Precision: HIGH_PRECISION");

  // Configure heater (disabled by default)
  sht4.setHeater(SHT4X_NO_HEATER);
  Serial.println("  Heater: disabled");

  ready = true;
  Serial.print("✓ ");
  Serial.print(sensorName);
  Serial.println(" ready to use");

  return true;
}

// ============================================
// Get the sensor name
// ============================================
const char* SHT4xSensor::getName() const {
  return sensorName;
}

// ============================================
// Get the number of metrics
// ============================================
uint8_t SHT4xSensor::getMetricCount() const {
  return 2;  // Temperature and Humidity
}

// ============================================
// Read sensor and fill metrics array
// ============================================
uint8_t SHT4xSensor::readMetrics(MetricEntry* metrics, uint8_t maxMetrics) {
  if (!ready || !metrics || maxMetrics < 2) {
    return 0;
  }

  if (!bus.select()) {
    noteFailedRead();
    return 0;
  }

  sensors_event_t humidity, temp;

  // Get data from sensor
  if (!sht4.getEvent(&humidity, &temp)) {
    Serial.println("✗ Failed to read from SHT4x sensor");
    noteFailedRead();
    return 0;
  }

  // Validate readings
  if (!isValidTemperature(temp.temperature) || !isValidHumidity(humidity.relative_humidity)) {
    Serial.println("✗ Invalid sensor readings");
    noteFailedRead();
    return 0;
  }
  failedReads = 0;

  // The Grafana dashboard queries these names and units: do not change them
  metrics[0].name = "temperature_celsius";
  metrics[0].description = "Current room temperature";
  metrics[0].unit = "°C";
  metrics[0].value = temp.temperature;
  metrics[0].valid = true;

  metrics[1].name = "humidity_percent";
  metrics[1].description = "Current room humidity";
  metrics[1].unit = "%";
  metrics[1].value = humidity.relative_humidity;
  metrics[1].valid = true;

  return 2;
}

// ============================================
// Check if sensor is ready
// ============================================
bool SHT4xSensor::isReady() const {
  return ready;
}

// ============================================
// Validate temperature value
// ============================================
bool SHT4xSensor::isValidTemperature(float value) {
  // Check for NaN
  if (isnan(value)) {
    Serial.println("✗ Temperature is NaN");
    return false;
  }

  // SHT4x temperature range: -40°C to 125°C
  if (value < -40.0f || value > 125.0f) {
    Serial.print("✗ Temperature out of range: ");
    Serial.println(value);
    return false;
  }

  return true;
}

// ============================================
// Validate humidity value
// ============================================
bool SHT4xSensor::isValidHumidity(float value) {
  // Check for NaN
  if (isnan(value)) {
    Serial.println("✗ Humidity is NaN");
    return false;
  }

  // SHT4x humidity range: 0% to 100%
  if (value < 0.0f || value > 100.0f) {
    Serial.print("✗ Humidity out of range: ");
    Serial.println(value);
    return false;
  }

  return true;
}
