#include "src/config/config.h"
#include "src/net/wifi_manager.h"
#include "src/sensors/sensor_registry.h"
#include "src/hal/i2c_bus.h"
#include "src/sensors/sht4x_sensor.h"
#include "src/sensors/sps30_sensor.h"
#include "src/sensors/device_health_sensor.h"
#include "src/sensors/case_fan.h"
#include "src/telemetry/grafana_metrics.h"
#include "src/telemetry/send_restart_rule.h"
#include <time.h>
#include <esp_task_wdt.h>

// ============================================
// Sensor Instances
// ============================================
// Each sensor has its own I2C bus (pins in config.h); a sensor selects its bus
// before every use, so two buses can share one I2C controller.
I2cBus sht4xBus(Wire, SHT4X_SDA, SHT4X_SCL, I2C_FREQUENCY_HZ);
I2cBus sps30Bus(SPS30_WIRE, SPS30_SDA, SPS30_SCL, I2C_FREQUENCY_HZ);

SHT4xSensor sht4xSensor(sht4xBus, "SHT4x-Kitchen");
SPS30Sensor sps30Sensor(sps30Bus, "SPS30-Kitchen");

// WiFi signal and free memory, reported even when the real sensors are down
DeviceHealthSensor deviceHealth;

#ifdef CASE_FAN_PWM_PIN
// Noctua PWM case fan, only on boards that have one wired (see config.h)
CaseFan caseFan(CASE_FAN_PWM_PIN, CASE_FAN_TACH_PIN, CASE_FAN_DUTY_PERCENT);
#endif

// Grafana metrics client
GrafanaMetricsClient grafana;

// ============================================
// Recovery
// ============================================
// When the send results call for a restart (send_restart_rule.h); its times count from boot
static SendRestartRule sendRestartRule(
    SendRestartConfig{NO_SEND_RESTART_TIMEOUT, NO_ACCEPTED_SEND_RESTART_TIMEOUT});
static uint32_t lastSensorOkMs = 0;  // millis() when a hardware sensor was last ready
static uint32_t lastNtpNudgeMs = 0;  // millis() when SNTP was last started/nudged
static const time_t MIN_VALID_UNIX_TIME = 1577836800;  // 2020-01-01 00:00 UTC
static const uint32_t NTP_RESYNC_INTERVAL_MS = 60000;

static void startNtpSync() {
  configTime(0, 0, "pool.ntp.org", "time.nist.gov");
  lastNtpNudgeMs = millis();
}

// Reset the board if one pass of loop() ever takes longer than WATCHDOG_TIMEOUT
static void startWatchdog() {
  esp_task_wdt_config_t wdtConfig = {};
  wdtConfig.timeout_ms = WATCHDOG_TIMEOUT;
  wdtConfig.trigger_panic = true;
  // Keep watching the idle tasks the core already watches (they share this timeout)
  wdtConfig.idle_core_mask = 0;
#ifdef CONFIG_ESP_TASK_WDT_CHECK_IDLE_TASK_CPU0
  wdtConfig.idle_core_mask |= (1U << 0);
#endif
#ifdef CONFIG_ESP_TASK_WDT_CHECK_IDLE_TASK_CPU1
  wdtConfig.idle_core_mask |= (1U << 1);
#endif

  esp_err_t err = esp_task_wdt_reconfigure(&wdtConfig);
  if (err == ESP_ERR_INVALID_STATE) {
    err = esp_task_wdt_init(&wdtConfig);  // The watchdog was not started by the core
  }
  if (err != ESP_OK) {
    Serial.println("⚠ Watchdog could not be configured, running without it");
    return;
  }
  enableLoopWDT();
  Serial.printf("✓ Watchdog armed (%lu s)\n", WATCHDOG_TIMEOUT / 1000UL);
}

static void restartDevice(const char* reason) {
  Serial.print("✗ Restarting: ");
  Serial.println(reason);
  delay(200);
  ESP.restart();
}

// Last resort, call once per loop() pass: restart when the device has not been able
// to do its job for a long time and a restart may help (no answer from the server,
// no send accepted for a much longer time, or no sensor working).
static void restartIfStuck() {
  uint32_t now = millis();
  if (sht4xSensor.isReady() || sps30Sensor.isReady()) {
    lastSensorOkMs = now;
  }
  switch (sendRestartRule.check(now)) {
    case SendRestartReason::NoAnswer:
      restartDevice("no answer from the server for too long");
      break;
    case SendRestartReason::NoSent:
      restartDevice("the server has accepted no send for too long");
      break;
    case SendRestartReason::None:
      break;
  }
  if ((uint32_t)(now - lastSensorOkMs) >= NO_SENSOR_RESTART_TIMEOUT) {
    restartDevice("no working sensor for too long");
  }
}

// ============================================
// SETUP - System Initialization
// ============================================
void setup() {
#ifdef CASE_FAN_PWM_PIN
  // First of all: without a PWM signal the fan runs at full speed, and the steps
  // below can take half a minute (Serial wait, WiFi, NTP). Step 6 starts the
  // tachometer; it does not set up the PWM a second time.
  caseFan.startPwm();
#endif

  // Initialize Serial port
  Serial.begin(115200);
#if ARDUINO_USB_MODE && ARDUINO_USB_CDC_ON_BOOT
  // Serial is the chip's USB port: do not let log output wait long for a computer
  // that has stopped reading (see SERIAL_TX_TIMEOUT_MS in config.h)
  Serial.setTxTimeoutMs(SERIAL_TX_TIMEOUT_MS);
#endif
  delay(1000);

  // Wait for Serial Monitor to open (optional)
  while (!Serial && millis() < 5000) {
    delay(10);
  }

  Serial.println("\n=================================");
  Serial.println("Air Quality Monitor with Registry");
  Serial.println("=================================\n");

  // Step 1: Connect to WiFi
  Serial.println("Step 1: Connecting to WiFi...");
  if (!connectToWiFi(WIFI_SSID, WIFI_PASSWORD)) {
    Serial.println("⚠ WiFi not connected, will keep retrying in loop");
  }
  Serial.println();

  // Step 2: Sync NTP time
  Serial.println("Step 2: Syncing NTP time...");
  startNtpSync();

  // Wait for time to sync
  time_t now = 0;
  int ntpRetries = 0;
  while (now < MIN_VALID_UNIX_TIME && ntpRetries < 50) {  // Wait until time is after year 2020
    delay(100);
    time(&now);
    ntpRetries++;
  }

  if (now >= MIN_VALID_UNIX_TIME) {
    Serial.println("✓ NTP time synced");
    struct tm timeinfo;
    localtime_r(&now, &timeinfo);
    Serial.print("  Current time: ");
    Serial.println(asctime(&timeinfo));
  } else {
    Serial.println("⚠ NTP sync failed, timestamps may be incorrect");
  }

  // Step 3: Initialize Grafana metrics client
  Serial.println("Step 3: Initializing Grafana metrics...");
  GrafanaConfig grafanaConfig;
  grafanaConfig.endpoint = GRAFANA_ENDPOINT;
  grafanaConfig.username = GRAFANA_USERNAME;
  grafanaConfig.password = GRAFANA_PASSWORD;
  grafanaConfig.location = GRAFANA_LOCATION;
  grafanaConfig.deviceId = GRAFANA_DEVICE_ID;

  if (grafana.begin(grafanaConfig)) {
    Serial.println("✓ Grafana metrics client ready");
  } else {
    Serial.println("✗ Failed to initialize Grafana client");
  }
  Serial.println();

  // Step 4: Check that both I2C buses start (the sensors select their bus again before each use)
  Serial.println("Step 4: Starting I2C...");
  Serial.printf("  SHT4x bus: SDA=GPIO%d SCL=GPIO%d\n", SHT4X_SDA, SHT4X_SCL);
  Serial.printf("  SPS30 bus: SDA=GPIO%d SCL=GPIO%d\n", SPS30_SDA, SPS30_SCL);
  bool i2cOk = sht4xBus.select();
  i2cOk = sps30Bus.select() && i2cOk;
  Serial.println(i2cOk ? "✓ I2C ready" : "✗ Failed to start I2C");
  Serial.println();

  // Step 5: Register sensors
  Serial.println("Step 5: Registering sensors...");
  sensorRegistry.registerSensor(&sht4xSensor);
  sensorRegistry.registerSensor(&sps30Sensor);
  sensorRegistry.registerSensor(&deviceHealth);
#ifdef CASE_FAN_PWM_PIN
  sensorRegistry.registerSensor(&caseFan);
#endif
  // Add more sensors here:
  // sensorRegistry.registerSensor(&co2Sensor);
  Serial.println();

  // Step 6: Initialize all registered sensors
  Serial.println("Step 6: Initializing all sensors...");
  sensorRegistry.initAllSensors();

  if (!sht4xSensor.isReady() && !sps30Sensor.isReady()) {
    // Not fatal: the registry retries every SENSOR_REINIT_INTERVAL, and the board
    // restarts after NO_SENSOR_RESTART_TIMEOUT if still nothing works.
    Serial.println("\n✗✗✗ No sensors initialized! Check wiring. Will keep retrying. ✗✗✗");
  }
  Serial.println();

  // Print registry status
  sensorRegistry.printStatus();

  // Arm the watchdog last: setup() itself is not covered by it
  startWatchdog();

  Serial.println("=================================");
  Serial.println("✓ System ready!");
  Serial.println("=================================\n");
}

// ============================================
// LOOP - Main Program Loop
// ============================================
void loop() {
  // Check WiFi connection
  if (!isWiFiConnected()) {
    Serial.println("✗ WiFi disconnected. Reconnecting...");
    if (reconnectWiFi(WIFI_SSID, WIFI_PASSWORD) && time(nullptr) < MIN_VALID_UNIX_TIME) {
      Serial.println("↻ WiFi restored without NTP clock, triggering NTP sync...");
      startNtpSync();
    }
    sensorRegistry.tick(millis());
    restartIfStuck();
    delay(1000);
    return;
  }

  // If boot happened before the router came up, nudge SNTP periodically once WiFi is online.
  if (time(nullptr) < MIN_VALID_UNIX_TIME &&
      (uint32_t)(millis() - lastNtpNudgeMs) >= NTP_RESYNC_INTERVAL_MS) {
    Serial.println("↻ Clock still unsynced, retrying NTP sync...");
    startNtpSync();
  }

  const uint32_t loopStartMs = millis();

  Serial.println("--- Reading Sensors ---");

  // Collect from the sensors, then send the batch; the send result comes from the client
  uint8_t collected = sensorRegistry.collectAllMetrics();
  SendOutcome outcome = SendOutcome::NoAnswer;  // Nothing to send: no request, no answer

  if (collected == 0) {
    Serial.println("⚠ No metrics collected");
  } else {
    sensorRegistry.printMetrics();
    outcome = grafana.sendBatchMetrics(sensorRegistry.getMetrics(), collected);
  }
  Serial.println(outcome == SendOutcome::Sent ? "✓ Metrics sent\n" : "✗ Metrics not sent\n");
  sendRestartRule.record(outcome, millis());

  // Housekeeping and last-resort recovery
  sensorRegistry.tick(millis());
  restartIfStuck();

  // Wait the remainder of SEND_INTERVAL so the send cadence stays close to 50.0 s
  // regardless of sensor read, Serial, or TLS latency.
  uint32_t elapsed = millis() - loopStartMs;
  if (elapsed < SEND_INTERVAL) {
    delay(SEND_INTERVAL - elapsed);
  }
}