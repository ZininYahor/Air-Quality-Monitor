#include "sensor_registry.h"
#include "../config/config.h"

// ============================================
// Constructor
// ============================================
SensorRegistry::SensorRegistry()
  : sensorCount(0), totalMetricCount(0), lastReinitMs(0) {
  // Initialize sensor array to nullptr
  for (uint8_t i = 0; i < MAX_SENSORS; i++) {
    sensors[i] = nullptr;
  }

  // Initialize metrics array
  for (uint8_t i = 0; i < MAX_TOTAL_METRICS; i++) {
    allMetrics[i].name = nullptr;
    allMetrics[i].description = nullptr;
    allMetrics[i].unit = nullptr;
    allMetrics[i].value = 0.0f;
    allMetrics[i].valid = false;
  }
}

// ============================================
// Register a sensor
// ============================================
bool SensorRegistry::registerSensor(ISensor* sensor) {
  if (!sensor) {
    Serial.println("✗ Cannot register null sensor");
    return false;
  }

  if (sensorCount >= MAX_SENSORS) {
    Serial.println("✗ Sensor registry full");
    return false;
  }

  // Check if already registered
  for (uint8_t i = 0; i < sensorCount; i++) {
    if (sensors[i] == sensor) {
      Serial.print("⚠ Sensor already registered: ");
      Serial.println(sensor->getName());
      return true;  // Already registered, consider it success
    }
  }

  sensors[sensorCount] = sensor;
  sensorCount++;

  Serial.print("✓ Registered sensor: ");
  Serial.print(sensor->getName());
  Serial.print(" (provides ");
  Serial.print(sensor->getMetricCount());
  Serial.println(" metrics)");

  return true;
}

// ============================================
// Initialize all registered sensors
// ============================================
uint8_t SensorRegistry::initAllSensors() {
  uint8_t successCount = 0;

  Serial.println("→ Initializing all registered sensors...");

  for (uint8_t i = 0; i < sensorCount; i++) {
    if (sensors[i]) {
      Serial.print("  Initializing: ");
      Serial.println(sensors[i]->getName());

      if (sensors[i]->begin()) {
        successCount++;
        Serial.print("  ✓ ");
        Serial.print(sensors[i]->getName());
        Serial.println(" initialized");
      } else {
        Serial.print("  ✗ Failed to initialize ");
        Serial.println(sensors[i]->getName());
      }
    }
  }

  Serial.print("→ Initialized ");
  Serial.print(successCount);
  Serial.print("/");
  Serial.print(sensorCount);
  Serial.println(" sensors");

  lastReinitMs = millis();
  return successCount;
}

// ============================================
// Housekeeping: sensors' periodic work, then retry sensors that are not ready
// ============================================
void SensorRegistry::tick(uint32_t nowMs) {
  for (uint8_t i = 0; i < sensorCount; i++) {
    if (sensors[i]) {
      sensors[i]->tick(nowMs);
    }
  }

  if ((uint32_t)(nowMs - lastReinitMs) < SENSOR_REINIT_INTERVAL) {
    return;
  }
  lastReinitMs = nowMs;

  for (uint8_t i = 0; i < sensorCount; i++) {
    if (sensors[i] && !sensors[i]->isReady()) {
      Serial.print("→ Retrying sensor that is not ready: ");
      Serial.println(sensors[i]->getName());
      sensors[i]->begin();
    }
  }
}

// ============================================
// Collect metrics from all sensors
// ============================================
uint8_t SensorRegistry::collectAllMetrics() {
  totalMetricCount = 0;

  // Clear previous metrics
  for (uint8_t i = 0; i < MAX_TOTAL_METRICS; i++) {
    allMetrics[i].valid = false;
  }

  // Collect from each sensor
  for (uint8_t i = 0; i < sensorCount; i++) {
    if (sensors[i] && sensors[i]->isReady()) {
      // Calculate remaining space in metrics array
      uint8_t remainingSpace = MAX_TOTAL_METRICS - totalMetricCount;

      if (remainingSpace == 0) {
        Serial.println("⚠ Metrics array full, stopping collection");
        break;
      }

      // Read metrics from this sensor
      uint8_t metricsRead = sensors[i]->readMetrics(
        &allMetrics[totalMetricCount],
        remainingSpace
      );

      totalMetricCount += metricsRead;
    }
  }

  return totalMetricCount;
}

// ============================================
// Get all metrics of the last collection
// ============================================
const MetricEntry* SensorRegistry::getMetrics() const {
  return allMetrics;
}

// ============================================
// Print the valid metrics of the last collection
// ============================================
// Formats all lines into a single stack buffer before writing to Serial so USB-CDC
// incurs one TX operation instead of ~100 separate Serial.print() calls.
void SensorRegistry::printMetrics() const {
  char buf[1024];
  size_t pos = 0;
  int n = snprintf(buf, sizeof(buf), "→ Metrics collected:\n");
  if (n > 0) {
    pos = (size_t)n < sizeof(buf) ? (size_t)n : sizeof(buf) - 1;
  }
  for (uint8_t i = 0; i < totalMetricCount && pos + 1 < sizeof(buf); i++) {
    if (!allMetrics[i].valid) continue;
    n = snprintf(buf + pos, sizeof(buf) - pos, "  • %s: %.2f %s\n",
                 allMetrics[i].name ? allMetrics[i].name : "",
                 (double)allMetrics[i].value,
                 allMetrics[i].unit ? allMetrics[i].unit : "");
    if (n > 0) {
      size_t avail = sizeof(buf) - pos - 1;
      pos += (size_t)n < avail ? (size_t)n : avail;
    }
  }
  if (pos > 0) {
    Serial.write((const uint8_t*)buf, pos);
  }
}

// ============================================
// Print registry status
// ============================================
void SensorRegistry::printStatus() const {
  Serial.println("=== Sensor Registry Status ===");
  Serial.print("Registered Sensors: ");
  Serial.println(sensorCount);

  for (uint8_t i = 0; i < sensorCount; i++) {
    if (sensors[i]) {
      Serial.print("  [");
      Serial.print(i);
      Serial.print("] ");
      Serial.print(sensors[i]->getName());
      Serial.print(" - ");
      Serial.print(sensors[i]->isReady() ? "Ready" : "Not Ready");
      Serial.print(" (");
      Serial.print(sensors[i]->getMetricCount());
      Serial.println(" metrics)");
    }
  }

  Serial.println("==============================");
}

// ============================================
// Global registry instance
// ============================================
SensorRegistry sensorRegistry;
