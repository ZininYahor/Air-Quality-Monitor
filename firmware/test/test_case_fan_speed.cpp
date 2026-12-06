// Test for a computer (no board needed): the case fan's speed and duty arithmetic.
// The properties that matter: the speed follows the Noctua formula (rpm = Hz × 60 ÷ 2),
// a stopped fan reads 0 rpm, a too-short window is never reported, and neither a
// wrap of millis() nor a wrap of the pulse counter spoils a reading.
//
// Run with: firmware/test/run_host_tests.sh

#include <cmath>
#include <cstdint>
#include <cstdio>

#include "../air_quality_monitor/src/sensors/case_fan_speed.h"

static int failures = 0;

#define CHECK(condition)                                                    \
  do {                                                                      \
    if (!(condition)) {                                                     \
      fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #condition);  \
      failures++;                                                           \
    }                                                                       \
  } while (0)

static bool near(float actual, double expected) {
  return std::fabs(actual - expected) <= 1e-4 * (std::fabs(expected) + 1.0);
}

// Same values as config.h and case_fan.cpp
static const uint64_t NO_SEND_RESTART_TIMEOUT = 30ULL * 60ULL * 1000ULL;
static const uint64_t WATCHDOG_TIMEOUT = 180000;
static const uint32_t FAN_MAX_RPM_BOUND = 5500;
static const uint32_t PWM_RESOLUTION_BITS = 10;

// The white paper's own example (p. 4): 86 Hz is 2580 rpm
static void testWhitePaperExample() {
  float rpm = -1.0f;
  CHECK(caseFanRpm(860, 10000, &rpm));  // 86 Hz for 10 s
  CHECK(near(rpm, 2580.0));
}

// A stopped or locked rotor gives no edges: a valid 0 rpm, not an error
static void testNoPulsesIsZeroRpm() {
  float rpm = -1.0f;
  CHECK(caseFanRpm(0, 50000, &rpm));
  CHECK(rpm == 0.0f);
}

static void testZeroElapsedTimeIsNotReported() {
  float rpm = -1.0f;
  CHECK(!caseFanRpm(0, 0, &rpm));
  CHECK(!caseFanRpm(100, 0, &rpm));
  CHECK(rpm == -1.0f);  // Left alone
}

static void testMinimumWindow() {
  float rpm = -1.0f;
  CHECK(!caseFanRpm(300, CASE_FAN_MIN_WINDOW_MS - 1, &rpm));
  CHECK(rpm == -1.0f);
  CHECK(caseFanRpm(300, CASE_FAN_MIN_WINDOW_MS, &rpm));
  CHECK(near(rpm, 300.0 * 30000.0 / CASE_FAN_MIN_WINDOW_MS));
}

// Far more pulses than fit in 32 bits once multiplied by 60000 (a long WiFi outage)
static void testLargePulseCount() {
  float rpm = -1.0f;
  CHECK(caseFanRpm(400000, 2220000, &rpm));
  CHECK(near(rpm, 400000.0 * 30000.0 / 2220000.0));  // About 5405 rpm
  CHECK(caseFanRpm(0xFFFFFFFFu, 0xFFFFFFFFu, &rpm));
  CHECK(near(rpm, 30000.0));
}

// The first reading after begin() comes right away: not reported, and the window
// stays open, so the next reading covers the whole time since begin()
static void testShortWindowStaysOpen() {
  CaseFanSpeedWindow window;
  window.start(0, 1000);

  float rpm = -1.0f;
  CHECK(!window.read(5, 1020, &rpm));
  CHECK(rpm == -1.0f);

  // 1000 rpm is 2000 pulses a minute, 1700 pulses in 51 s
  CHECK(window.read(1700, 52000, &rpm));
  CHECK(near(rpm, 1000.0));

  // The next window starts at the last reported reading
  CHECK(window.read(1700 + 1500, 52000 + 50000, &rpm));
  CHECK(near(rpm, 900.0));
}

static void testStoppedFanInWindow() {
  CaseFanSpeedWindow window;
  window.start(12345, 0);
  float rpm = -1.0f;
  CHECK(window.read(12345, 50000, &rpm));
  CHECK(rpm == 0.0f);
}

static void testMillisWrapAround() {
  CaseFanSpeedWindow window;
  uint32_t startMs = 0xFFFFFFFFu - 4999u;  // 5 s before the wrap
  window.start(0, startMs);
  float rpm = -1.0f;
  CHECK(window.read(1000, 5000, &rpm));  // 10 s later, after the wrap
  CHECK(near(rpm, 3000.0));

  // Too short across the wrap is still too short
  CaseFanSpeedWindow shortWindow;
  shortWindow.start(0, 0xFFFFFFFFu);
  CHECK(!shortWindow.read(10, 100, &rpm));
}

// The driver returns its 32-bit total as an int; after 2^31 pulses it turns negative
static void testCounterWrapAround() {
  CaseFanSpeedWindow window;
  int before = 2147483647 - 255;
  int after = (int)(0x80000000u + 256u);  // 512 pulses later, past the wrap
  window.start((uint32_t)before, 0);
  float rpm = -1.0f;
  CHECK(window.read((uint32_t)after, 10000, &rpm));
  CHECK(near(rpm, 512.0 * 30000.0 / 10000.0));

  CaseFanSpeedWindow unsignedWrap;
  unsignedWrap.start(0xFFFFFF00u, 0);
  CHECK(unsignedWrap.read(0x00000100u, 10000, &rpm));
  CHECK(near(rpm, 512.0 * 30000.0 / 10000.0));
}

static void testDutyCounts() {
  CHECK(caseFanDutyCounts(0, 10) == 0);
  CHECK(caseFanDutyCounts(20, 10) == 205);   // 204.8 rounded: 20.02 %
  CHECK(caseFanDutyCounts(50, 10) == 512);
  CHECK(caseFanDutyCounts(100, 10) == 1024);  // Whole period high
  CHECK(caseFanDutyCounts(150, 10) == 1024);  // Above 100 % counts as 100 %
  CHECK(caseFanDutyCounts(20, 8) == 51);      // 51.2 rounded
  CHECK(caseFanDutyCounts(1, PWM_RESOLUTION_BITS) == 10);
}

static void testMaxPulses() {
  CHECK(caseFanMaxPulses(5500, 60000) == 11000);
  CHECK(caseFanMaxPulses(5000, 1) == 1);  // Rounded up
  CHECK(caseFanMaxPulses(0, 60000) == 0);
}

// The counter range check of case_fan.cpp, with the same numbers
static void testLongestWindowFits() {
  uint64_t longestMs = NO_SEND_RESTART_TIMEOUT + 2 * WATCHDOG_TIMEOUT + CASE_FAN_MIN_WINDOW_MS;
  uint64_t pulses = caseFanMaxPulses(FAN_MAX_RPM_BOUND, longestMs);
  CHECK(pulses > 32767);           // Too many for the 16-bit hardware counter alone
  CHECK(pulses < (1ULL << 31));    // Fits the accumulated count
  CHECK(longestMs < (1ULL << 32)); // Shorter than the millis() wrap
}

int main() {
  testWhitePaperExample();
  testNoPulsesIsZeroRpm();
  testZeroElapsedTimeIsNotReported();
  testMinimumWindow();
  testLargePulseCount();
  testShortWindowStaysOpen();
  testStoppedFanInWindow();
  testMillisWrapAround();
  testCounterWrapAround();
  testDutyCounts();
  testMaxPulses();
  testLongestWindowFits();

  if (failures == 0) {
    printf("test_case_fan_speed: OK\n");
  }
  return failures == 0 ? 0 : 1;
}
