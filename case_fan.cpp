#include "case_fan.h"

#ifdef CASE_FAN_PWM_PIN

#include <driver/gpio.h>
#include <esp_err.h>

// ============================================
// PWM output (Noctua PWM white paper p. 6-8)
// ============================================
// 25 kHz target (21-28 kHz allowed), not inverted: 100 % is full speed. The GPIO
// drives it push-pull, the circuit the white paper recommends.
static const uint32_t PWM_FREQUENCY_HZ = 25000;
// The core runs the LEDC from the C6's 40 MHz crystal: 1600 clock ticks per 25 kHz
// period, so 10 bits (1024 steps, 0.1 % each) is the finest resolution that fits.
static const uint8_t PWM_RESOLUTION_BITS = 10;

// ============================================
// Tachometer counter (white paper p. 3-4)
// ============================================
// The fan cable carries the 25 kHz PWM next to the tachometer wire, and each PWM edge
// can couple a spike into it; through the weak internal pull-up the line takes a few
// µs to recover. The counter ignores pulses shorter than this. Real tachometer pulses
// are far longer: half a period is 2.7 ms even at 5500 rpm. The driver accepts up to
// 1023 APB clock cycles, 25.6 µs at the C6's 40 MHz (12.8 µs if APB runs at 80 MHz).
static const uint32_t TACH_GLITCH_FILTER_NS = 10000;

// Counter range. The hardware counter has 16 bits and starts again from 0 at its high
// limit. With accum_count and a watch point at that limit, the driver adds each
// overflow in its interrupt, and pcnt_unit_get_count() returns the total as a 32-bit
// int (it also includes an overflow whose interrupt has not run yet). The counter is
// never cleared after the start, so no pulse is lost between two readings.
// CaseFanSpeedWindow takes the difference of two totals in unsigned arithmetic, which
// stays right across the wrap of the 32-bit total as long as fewer than 2^31 pulses
// fall in one window. The asserts below prove that.
static const int TACH_HIGH_LIMIT = INT16_MAX;

// Fastest the fan can turn: the top of its 1000-5000 rpm range plus 10 %
static const uint32_t FAN_MAX_RPM_BOUND = 5500;

// Longest window. With WiFi up, loop() collects before every send attempt, whatever its
// outcome, so readings are one pass apart. They stop only while WiFi is down: loop()
// then skips the collection and the send, no HTTP answer can arrive, and the board
// restarts NO_SEND_RESTART_TIMEOUT after the last answer (send_restart_rule.h). Only an
// answer starts that time again, and every answer follows a collection in the same pass,
// so the last answer comes at most one loop() pass after the last reading; the restart
// check runs at most one pass late. A reading that came too soon keeps the window open
// for up to CASE_FAN_MIN_WINDOW_MS more. The much longer backstop (no accepted send)
// plays no part: an error answer from the server only happens with WiFi up.
static constexpr uint64_t LONGEST_WINDOW_MS =
    (uint64_t)NO_SEND_RESTART_TIMEOUT + 2ULL * WATCHDOG_TIMEOUT + CASE_FAN_MIN_WINDOW_MS;
static_assert(caseFanMaxPulses(FAN_MAX_RPM_BOUND, LONGEST_WINDOW_MS) < (1ULL << 31),
              "Case fan: the pulse count of one window could wrap");
static_assert(LONGEST_WINDOW_MS < (1ULL << 32), "Case fan: a window could outlast the millis() wrap");

// ============================================
// Constructor
// ============================================
CaseFan::CaseFan(uint8_t pwmPin, uint8_t tachPin, uint32_t dutyPercent, const char* name)
  : pwmPin(pwmPin), tachPin(tachPin), dutyPercent(dutyPercent), sensorName(name),
    pwmRunning(false), tachUnit(nullptr), tachChannel(nullptr),
    tachEnabled(false), tachRunning(false) {}

// ============================================
// PWM output
// ============================================
bool CaseFan::startPwm() {
  if (pwmRunning) {
    return true;  // Attaching the pin again would fail, and would glitch the output
  }
  if (!ledcAttach(pwmPin, PWM_FREQUENCY_HZ, PWM_RESOLUTION_BITS)) {
    return false;
  }
  if (!ledcWrite(pwmPin, caseFanDutyCounts(dutyPercent, PWM_RESOLUTION_BITS))) {
    ledcDetach(pwmPin);  // So the next attempt can attach it again
    return false;
  }
  pwmRunning = true;
  return true;
}

// ============================================
// Tachometer counter
// ============================================
static bool tachStepOk(esp_err_t err, const char* step) {
  if (err != ESP_OK) {
    Serial.printf("✗ Case fan: tachometer %s failed (%s)\n", step, esp_err_to_name(err));
  }
  return err == ESP_OK;
}

// Each step needs the one before; stops at the first failure
bool CaseFan::configureTach() {
  pcnt_unit_config_t unitConfig = {};
  unitConfig.low_limit = INT16_MIN;  // Never reached: the counter only counts up
  unitConfig.high_limit = TACH_HIGH_LIMIT;
  unitConfig.flags.accum_count = 1;
  if (!tachStepOk(pcnt_new_unit(&unitConfig, &tachUnit), "unit")) {
    return false;
  }

  pcnt_glitch_filter_config_t filterConfig = {};
  filterConfig.max_glitch_ns = TACH_GLITCH_FILTER_NS;
  if (!tachStepOk(pcnt_unit_set_glitch_filter(tachUnit, &filterConfig), "glitch filter")) {
    return false;
  }

  pcnt_chan_config_t channelConfig = {};
  channelConfig.edge_gpio_num = tachPin;
  channelConfig.level_gpio_num = -1;
  if (!tachStepOk(pcnt_new_channel(tachUnit, &channelConfig, &tachChannel), "channel")) {
    return false;
  }

  // One count per pulse: rising edges only
  if (!tachStepOk(pcnt_channel_set_edge_action(tachChannel, PCNT_CHANNEL_EDGE_ACTION_INCREASE,
                                               PCNT_CHANNEL_EDGE_ACTION_HOLD), "edge action") ||
      !tachStepOk(pcnt_channel_set_level_action(tachChannel, PCNT_CHANNEL_LEVEL_ACTION_KEEP,
                                                PCNT_CHANNEL_LEVEL_ACTION_KEEP), "level action")) {
    return false;
  }

  // Open-collector output: pull it up to 3.3 V inside the chip. The driver documents
  // this as its default; set it here so it does not depend on the driver version.
  if (!tachStepOk(gpio_pullup_en((gpio_num_t)tachPin), "pull-up") ||
      !tachStepOk(gpio_pulldown_dis((gpio_num_t)tachPin), "pull-down")) {
    return false;
  }

  if (!tachStepOk(pcnt_unit_add_watch_point(tachUnit, TACH_HIGH_LIMIT), "watch point")) {
    return false;
  }

  if (!tachStepOk(pcnt_unit_enable(tachUnit), "enable")) {
    return false;
  }
  tachEnabled = true;

  return tachStepOk(pcnt_unit_clear_count(tachUnit), "clear") &&
         tachStepOk(pcnt_unit_start(tachUnit), "start");
}

bool CaseFan::startTach() {
  if (!configureTach()) {
    stopTach();  // Release what was set up, so the next begin() starts clean
    return false;
  }
  window.start(0, millis());
  tachRunning = true;
  return true;
}

void CaseFan::stopTach() {
  if (tachEnabled) {
    (void)pcnt_unit_stop(tachUnit);
    (void)pcnt_unit_disable(tachUnit);
    tachEnabled = false;
  }
  if (tachChannel) {
    (void)pcnt_del_channel(tachChannel);
    tachChannel = nullptr;
  }
  if (tachUnit) {
    (void)pcnt_del_unit(tachUnit);
    tachUnit = nullptr;
  }
  tachRunning = false;
}

// ============================================
// Initialize (also called again by the registry while not ready)
// ============================================
bool CaseFan::begin() {
  if (!startPwm()) {
    Serial.printf("✗ Case fan: could not start the PWM output on GPIO%u\n", (unsigned)pwmPin);
  }
  if (!tachRunning) {
    startTach();
  }
  if (!isReady()) {
    return false;
  }
  Serial.printf("  PWM %lu Hz, %lu %% duty on GPIO%u; tachometer on GPIO%u\n",
                (unsigned long)PWM_FREQUENCY_HZ, (unsigned long)dutyPercent,
                (unsigned)pwmPin, (unsigned)tachPin);
  return true;
}

// ============================================
// Get sensor name
// ============================================
const char* CaseFan::getName() const {
  return sensorName;
}

// ============================================
// Get metric count
// ============================================
uint8_t CaseFan::getMetricCount() const {
  return CASE_FAN_METRIC_COUNT;
}

// ============================================
// Read the average speed since the previous reading
// ============================================
uint8_t CaseFan::readMetrics(MetricEntry* metrics, uint8_t maxMetrics) {
  if (!isReady() || !metrics || maxMetrics < CASE_FAN_METRIC_COUNT) {
    return 0;
  }

  metrics[0].name = "case_fan_speed";
  metrics[0].description = "Case fan speed (tachometer)";
  metrics[0].unit = "rpm";
  metrics[0].value = 0.0f;
  metrics[0].valid = false;

  int count = 0;
  esp_err_t err = pcnt_unit_get_count(tachUnit, &count);
  uint32_t nowMs = millis();
  if (err != ESP_OK) {
    Serial.printf("✗ Case fan: could not read the tachometer counter (%s)\n", esp_err_to_name(err));
    return CASE_FAN_METRIC_COUNT;
  }

  float rpm = 0.0f;
  if (!window.read((uint32_t)count, nowMs, &rpm)) {
    Serial.printf("  Case fan: %lu %% duty, speed not measured yet (needs %lu s of counting)\n",
                  (unsigned long)dutyPercent, (unsigned long)(CASE_FAN_MIN_WINDOW_MS / 1000));
    return CASE_FAN_METRIC_COUNT;
  }

  metrics[0].value = rpm;
  metrics[0].valid = true;
  Serial.printf("  Case fan: %lu %% duty, %.0f rpm\n", (unsigned long)dutyPercent, rpm);
  return CASE_FAN_METRIC_COUNT;
}

// ============================================
// Check if ready
// ============================================
bool CaseFan::isReady() const {
  return pwmRunning && tachRunning;
}

#endif
