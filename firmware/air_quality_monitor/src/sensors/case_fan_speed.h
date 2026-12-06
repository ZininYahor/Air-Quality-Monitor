#ifndef CASE_FAN_SPEED_H
#define CASE_FAN_SPEED_H

#include <stdint.h>

// ============================================
// Case fan speed and duty arithmetic
// ============================================
// The calculations of CaseFan without the hardware, so they can be tested on a
// computer: see firmware/test/. The fan numbers come from the Noctua PWM specifications
// white paper.

// The tachometer gives two pulses per revolution (white paper p. 3-4)
constexpr uint32_t CASE_FAN_PULSES_PER_REV = 2;

// A speed reading needs at least this much counting time. A shorter window is not
// reported and keeps running into the next reading. One pulse in 10 s is 3 rpm.
constexpr uint32_t CASE_FAN_MIN_WINDOW_MS = 10000;

// Average speed over a window: rpm = Hz × 60 ÷ 2 (white paper p. 4).
// Returns false, and leaves *rpm alone, for a window shorter than
// CASE_FAN_MIN_WINDOW_MS (this includes zero).
// No pulses is a valid 0 rpm: a stopped or locked rotor leaves the line steady
// high or low, which gives no edges to count.
inline bool caseFanRpm(uint32_t pulses, uint32_t elapsedMs, float* rpm) {
  if (elapsedMs < CASE_FAN_MIN_WINDOW_MS) {
    return false;
  }
  // In double: pulses × 60000 can exceed 32 bits after a long gap
  *rpm = (float)((double)pulses * 60000.0 / ((double)CASE_FAN_PULSES_PER_REV * (double)elapsedMs));
  return true;
}

// The window CaseFan averages over: from the last reported reading to now.
// The pulse counter is never cleared, so every pulse lands in exactly one window.
class CaseFanSpeedWindow {
public:
  // Start a window at this counter value and millis()
  void start(uint32_t count, uint32_t nowMs) {
    startCount = count;
    startMs = nowMs;
  }

  // count: the pulse counter now. Both differences are unsigned, so they stay right
  // when the counter or millis() wraps between the two readings.
  // Returns false while the window is too short; the window then stays open.
  // Otherwise sets *rpm and starts the next window here.
  bool read(uint32_t count, uint32_t nowMs, float* rpm) {
    uint32_t pulses = count - startCount;
    uint32_t elapsedMs = nowMs - startMs;
    if (!caseFanRpm(pulses, elapsedMs, rpm)) {
      return false;
    }
    start(count, nowMs);
    return true;
  }

private:
  uint32_t startCount = 0;
  uint32_t startMs = 0;
};

// LEDC compare value for a duty in percent (above 100 counts as 100), rounded.
// The duty is value / 2^resolutionBits, so 100 % gives 2^resolutionBits: the output
// stays high for the whole period.
constexpr uint32_t caseFanDutyCounts(uint32_t percent, uint32_t resolutionBits) {
  return ((percent > 100 ? 100 : percent) * ((uint32_t)1 << resolutionBits) + 50) / 100;
}

// Most pulses the fan can give in windowMs at maxRpm (rounded up), for the counter range check
constexpr uint64_t caseFanMaxPulses(uint32_t maxRpm, uint64_t windowMs) {
  return ((uint64_t)maxRpm * CASE_FAN_PULSES_PER_REV * windowMs + 59999) / 60000;
}

#endif
