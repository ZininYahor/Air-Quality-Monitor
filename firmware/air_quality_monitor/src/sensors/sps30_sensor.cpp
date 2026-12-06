#include "sps30_sensor.h"
#include "../config/config.h"

namespace {

struct MetricInfo {
  const char* name;
  const char* description;
  const char* unit;
};

// Particle metrics, in the order readMeasurementValuesFloat() returns the values.
// The Grafana dashboard queries these names and units: do not change them.
const MetricInfo PM_METRICS[] = {
  {"pm1_0_mass", "PM1.0 mass concentration", "ug/m3"},
  {"pm2_5_mass", "PM2.5 mass concentration", "ug/m3"},
  {"pm4_0_mass", "PM4.0 mass concentration", "ug/m3"},
  {"pm10_mass", "PM10 mass concentration", "ug/m3"},
  {"pm0_5_count", "PM0.5 particle count", "#/cm3"},
  {"pm1_0_count", "PM1.0 particle count", "#/cm3"},
  {"pm2_5_count", "PM2.5 particle count", "#/cm3"},
  {"pm4_0_count", "PM4.0 particle count", "#/cm3"},
  {"pm10_count", "PM10 particle count", "#/cm3"},
  {"typical_particle_size", "Typical particle size", "um"},
};
const uint8_t PM_METRIC_COUNT = sizeof(PM_METRICS) / sizeof(PM_METRICS[0]);

// Device Status Register bits (datasheet 4.4)
const uint32_t STATUS_SPEED = 1UL << 21;  // Fan speed out of range (clears itself)
const uint32_t STATUS_LASER = 1UL << 5;   // Laser failure (clears itself)
const uint32_t STATUS_FAN = 1UL << 4;     // Fan failure (stays set until cleared)

// NVS (Preferences) storage of the fan cleaning schedule
const char* const PREFS_NAMESPACE = "sps30";
const char* const PREFS_KEY_MEASURED_S = "op_s";     // Measurement time since the last cleaning (s)
const char* const PREFS_KEY_CLEAN_COUNT = "clean_n";  // Cleanings started by this firmware

}  // namespace

// ============================================
// Constructor
// ============================================
SPS30Sensor::SPS30Sensor(I2cBus& i2cBus, const char* name)
  : bus(i2cBus), ready(false), sensorName(name),
    failedReads(0), measurementStartMs(0), statusRegisterSupported(false),
    cleaning(FanCleaningConfig{SPS30_CLEAN_INTERVAL_S, SPS30_MEASURED_SAVE_STEP_S,
                               SPS30_MEASURED_SAVE_LEAD_S, SPS30_CLEAN_RETRY_S}),
    prefsOk(false), cleanCount(0) {
}

// ============================================
// Print a Sensirion driver error
// ============================================
void SPS30Sensor::logError(const char* what, int16_t error) {
  char errorMessage[64];
  errorToString(error, errorMessage, sizeof(errorMessage));
  Serial.print(what);
  Serial.print(": ");
  Serial.println(errorMessage);
}

// ============================================
// Count a read without data; give up on the sensor after several in a row
// (the registry then re-runs begin(), which restarts the measurement).
// A single miss is normal: values are not updated during the 10 s fan cleaning.
// ============================================
void SPS30Sensor::noteFailedRead() {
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
bool SPS30Sensor::begin() {
  ready = false;
  failedReads = 0;

  Serial.print("Initializing ");
  Serial.print(sensorName);
  Serial.println(" sensor...");

  // Reset/select the I2C controller on this sensor's pins (releasing any stuck SDA line)
  if (!bus.recover()) {
    Serial.print("✗ ");
    Serial.print(sensorName);
    Serial.println(": I2C bus not available");
    return false;
  }
  sps30.begin(bus.wire(), SPS30_I2C_ADDR_69);

  // Stop any previous measurement (the sensor keeps measuring across a reset of the board)
  sps30.stopMeasurement();
  delay(100);

  // Read product type to verify sensor is connected.
  // The sensor returns 8 characters without a terminating NUL, so keep one spare byte.
  int8_t productType[9] = {0};
  int16_t error = sps30.readProductType(productType, 8);
  if (error) {
    Serial.print("✗ Failed to find ");
    Serial.print(sensorName);
    Serial.println(" sensor!");
    logError("  Error", error);
    Serial.printf("Check wiring: SDA -> GPIO%d, SCL -> GPIO%d (see config.h), "
                  "VDD -> 5V, SEL -> GND, GND -> GND\n",
                  bus.sdaPin(), bus.sclPin());
    return false;
  }

  Serial.print("✓ ");
  Serial.print(sensorName);
  Serial.println(" sensor found!");

  Serial.print("  Product Type: ");
  Serial.println((const char*)productType);

  // Read serial number (up to 32 characters including the terminating NUL)
  int8_t serialNumber[33] = {0};
  error = sps30.readSerialNumber(serialNumber, 32);
  if (error) {
    Serial.println("  ⚠ Could not read serial number");
  } else {
    Serial.print("  Serial Number: ");
    Serial.println((const char*)serialNumber);
  }

  // Firmware version decides whether the status register can be read
  uint8_t firmwareMajor = 0;
  uint8_t firmwareMinor = 0;
  statusRegisterSupported = false;
  error = sps30.readFirmwareVersion(firmwareMajor, firmwareMinor);
  if (error) {
    Serial.println("  ⚠ Could not read firmware version");
  } else {
    Serial.printf("  Firmware: %u.%u\n", firmwareMajor, firmwareMinor);
    statusRegisterSupported = (firmwareMajor > 2) || (firmwareMajor == 2 && firmwareMinor >= 2);
  }

  // The sensor's own auto-cleaning interval is only reported, never changed:
  // it lives in the sensor's memory and its counter restarts whenever the sensor loses power.
  uint32_t autoCleaningIntervalS = 0;
  error = sps30.readAutoCleaningInterval(autoCleaningIntervalS);
  if (error) {
    Serial.println("  ⚠ Could not read the sensor's auto-cleaning interval");
  } else {
    Serial.printf("  Sensor auto-cleaning interval: %lu s%s\n",
                  (unsigned long)autoCleaningIntervalS,
                  autoCleaningIntervalS == 0 ? " (disabled)" : "");
  }

  // Start measurement in float output format
  error = sps30.startMeasurement(SPS30_OUTPUT_FORMAT_OUTPUT_FORMAT_FLOAT);
  if (error) {
    logError("✗ Failed to start measurement", error);
    return false;
  }
  measurementStartMs = millis();
  Serial.printf("  Measurement started (readings are skipped for the first %lu s)\n",
                SPS30_WARMUP_MS / 1000UL);

  ready = true;
  beginCleaningSchedule();

  Serial.print("✓ ");
  Serial.print(sensorName);
  Serial.println(" ready to use");

  return true;
}

// ============================================
// Get the sensor name
// ============================================
const char* SPS30Sensor::getName() const {
  return sensorName;
}

// ============================================
// Get the number of metrics
// ============================================
uint8_t SPS30Sensor::getMetricCount() const {
  return SPS30_METRIC_COUNT;
}

// ============================================
// Read sensor and fill metrics array
// ============================================
uint8_t SPS30Sensor::readMetrics(MetricEntry* metrics, uint8_t maxMetrics) {
  if (!ready || !metrics || maxMetrics < SPS30_METRIC_COUNT) {
    return 0;
  }

  // Start-up time: the datasheet gives up to 30 s until readings are stable
  if ((uint32_t)(millis() - measurementStartMs) < SPS30_WARMUP_MS) {
    Serial.println("⚠ SPS30 still starting up, skipping this reading");
    return 0;
  }

  if (!bus.select()) {
    noteFailedRead();
    return 0;
  }

  // Check if data is ready
  uint16_t dataReadyFlag = 0;
  int16_t error = sps30.readDataReadyFlag(dataReadyFlag);
  if (error) {
    logError("✗ SPS30 data ready check failed", error);
    noteFailedRead();
    return 0;
  }

  if (!dataReadyFlag) {
    // No fresh reading available, do not report stale values
    Serial.println("⚠ SPS30 data not ready, skipping this reading");
    noteFailedRead();
    return 0;
  }

  // Read new measurement (same order as PM_METRICS)
  float values[PM_METRIC_COUNT] = {0};
  error = sps30.readMeasurementValuesFloat(
    values[0], values[1], values[2], values[3],
    values[4], values[5], values[6], values[7], values[8],
    values[9]
  );
  if (error) {
    logError("✗ SPS30 read measurement failed", error);
    noteFailedRead();
    return 0;
  }
  failedReads = 0;

  uint8_t metricsCount = 0;

  // Particle metrics
  for (uint8_t i = 0; i < PM_METRIC_COUNT; i++) {
    metrics[metricsCount].name = PM_METRICS[i].name;
    metrics[metricsCount].description = PM_METRICS[i].description;
    metrics[metricsCount].unit = PM_METRICS[i].unit;
    metrics[metricsCount].value = values[i];
    metrics[metricsCount].valid = isValidPmValue(values[i]);
    metricsCount++;
  }

  // Measurement time since the last fan cleaning: drops to 0 at every cleaning
  metrics[metricsCount].name = "sps30_fan_cleaning_age";
  metrics[metricsCount].description = "SPS30 measurement time since the last fan cleaning";
  metrics[metricsCount].unit = "h";
  metrics[metricsCount].value = (float)cleaning.measuredS() / 3600.0f;
  metrics[metricsCount].valid = true;
  metricsCount++;

  // Device status: 0 = OK
  float statusCode = 0.0f;
  if (readDeviceStatus(statusCode)) {
    metrics[metricsCount].name = "sps30_device_status";
    metrics[metricsCount].description =
      "SPS30 status flags (sum): 1 fan speed out of range, 2 laser failure, 4 fan failure";
    metrics[metricsCount].unit = "";
    metrics[metricsCount].value = statusCode;
    metrics[metricsCount].valid = true;
    metricsCount++;
  }

  return metricsCount;
}

// ============================================
// Read the Device Status Register as a small code:
// 1 = fan speed out of range, 2 = laser failure, 4 = fan failure (summed)
// ============================================
bool SPS30Sensor::readDeviceStatus(float& statusCode) {
  if (!statusRegisterSupported) {
    return false;
  }

  uint32_t statusRegister = 0;
  int16_t error = sps30.readDeviceStatusRegister(statusRegister);
  if (error) {
    logError("⚠ SPS30 status read failed", error);
    return false;
  }

  uint8_t code = 0;
  if (statusRegister & STATUS_SPEED) code |= 1;
  if (statusRegister & STATUS_LASER) code |= 2;
  if (statusRegister & STATUS_FAN) code |= 4;

  if (code != 0) {
    Serial.print("⚠ SPS30 status:");
    if (statusRegister & STATUS_SPEED) Serial.print(" fan speed out of range;");
    if (statusRegister & STATUS_LASER) Serial.print(" laser failure;");
    if (statusRegister & STATUS_FAN) Serial.print(" fan failure;");
    Serial.println();
  }

  if (statusRegister & STATUS_FAN) {
    // The fan failure flag is the only one that does not clear itself;
    // clear it so the next reading shows whether the fault is still there
    sps30.clearDeviceStatusRegister();
  }

  statusCode = (float)code;
  return true;
}

// ============================================
// Check if sensor is ready
// ============================================
bool SPS30Sensor::isReady() const {
  return ready;
}

// ============================================
// Periodic work: count measurement time, clean the fan when due
// ============================================
void SPS30Sensor::tick(uint32_t nowMs) {
  if (!ready) {
    return;  // Not measuring: nothing to count, and cleaning needs measurement mode
  }

  uint32_t saveS = 0;
  if (cleaning.tick(nowMs, &saveS)) {
    saveMeasurementTime(saveS);
  }

  if (!cleaning.isDue()) {
    return;
  }

  Serial.println("→ SPS30 fan cleaning due");

  // Store "cleaned" before sending the command: if the board resets during the
  // cleaning, it must not start another one on every boot
  saveMeasurementTime(cleaning.markCleaned());

  if (startFanCleaning()) {
    cleanCount++;
    if (prefsOk) {
      prefs.putUInt(PREFS_KEY_CLEAN_COUNT, cleanCount);
    }
    Serial.printf("  Fan cleaning #%lu\n", (unsigned long)cleanCount);
  } else {
    // Still due; try again after SPS30_CLEAN_RETRY_S
    saveMeasurementTime(cleaning.markCleaningFailed());
  }
}

// ============================================
// Load the stored measurement time and start counting
// (called each time the measurement is started)
// ============================================
void SPS30Sensor::beginCleaningSchedule() {
  if (!prefsOk) {
    prefsOk = prefs.begin(PREFS_NAMESPACE, false);
  }

  bool haveStored = prefsOk && prefs.isKey(PREFS_KEY_MEASURED_S);
  uint32_t storedS = haveStored ? prefs.getUInt(PREFS_KEY_MEASURED_S, 0) : 0;
  cleanCount = (prefsOk && prefs.isKey(PREFS_KEY_CLEAN_COUNT)) ? prefs.getUInt(PREFS_KEY_CLEAN_COUNT, 0) : 0;

  uint32_t nowMs = millis();
  cleaning.begin(haveStored, storedS, nowMs);

  // Credit this session at once: the stored value always runs ahead of the real one
  uint32_t saveS = 0;
  if (cleaning.tick(nowMs, &saveS)) {
    saveMeasurementTime(saveS);
  }

  if (!prefsOk) {
    Serial.println("  ⚠ Fan cleaning: NVS unavailable, counting in RAM only (cleans after every start)");
  } else if (!haveStored) {
    Serial.println("  Fan cleaning: no stored measurement time, a cleaning is due now");
  } else {
    Serial.printf("  Fan cleaning: %lu h of %lu h measured since the last one, %lu cleanings so far\n",
                  (unsigned long)(cleaning.measuredS() / 3600ULL),
                  SPS30_CLEAN_INTERVAL_S / 3600UL,
                  (unsigned long)cleanCount);
  }
}

// ============================================
// Store the measurement time since the last cleaning
// ============================================
void SPS30Sensor::saveMeasurementTime(uint32_t seconds) {
  if (prefsOk && prefs.putUInt(PREFS_KEY_MEASURED_S, seconds) == 0) {
    Serial.println("⚠ SPS30: could not save the measurement time to NVS");
  }
}

// ============================================
// Start fan cleaning (only works in measurement mode; takes about 10 s,
// during which the sensor does not update its values)
// ============================================
bool SPS30Sensor::startFanCleaning() {
  if (!bus.select()) {
    Serial.println("✗ SPS30 fan cleaning failed: I2C bus not available");
    return false;
  }
  int16_t error = sps30.startFanCleaning();
  if (error) {
    logError("✗ SPS30 fan cleaning failed", error);
    return false;
  }
  Serial.println("✓ SPS30 fan cleaning started (takes ~10 seconds)");
  return true;
}

// ============================================
// Validate PM value
// ============================================
bool SPS30Sensor::isValidPmValue(float value) {
  // Check for NaN
  if (isnan(value)) {
    return false;
  }

  // PM values should be non-negative
  // SPS30 max range is about 1000 µg/m³ for mass, 3000 #/cm³ for count
  if (value < 0.0f || value > 10000.0f) {
    return false;
  }

  return true;
}
