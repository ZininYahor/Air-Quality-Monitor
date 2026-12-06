#ifndef FAN_CLEANING_SCHEDULE_H
#define FAN_CLEANING_SCHEDULE_H

#include <stdint.h>

// ============================================
// Fan cleaning schedule
// ============================================
// Counts SPS30 measurement-mode time since the last fan cleaning and says when the
// next cleaning is due. It has no Arduino dependencies (the caller passes millis()
// and does the storing), so it can be tested on a computer: see firmware/test/.
//
// The caller persists the values handed out by tick() / markCleaned() /
// markCleaningFailed(). A persisted value is rounded UP to a multiple of saveStepS
// and kept at least saveLeadS ahead of the true value, so losing power between two
// saves makes the next cleaning come earlier, never later.

struct FanCleaningConfig {
  uint32_t intervalS;  // Clean when this much measurement time has accumulated
  uint32_t saveStepS;  // Persisted value is a multiple of this (bounds flash writes)
  uint32_t saveLeadS;  // Persisted value runs this far ahead; must exceed the longest gap between tick() calls
  uint32_t retryS;     // Wait after a failed cleaning command before trying again
};

class FanCleaningSchedule {
public:
  explicit FanCleaningSchedule(const FanCleaningConfig& config) : cfg(config) {}

  // Call when measurement mode has started.
  // A missing or implausible stored value means "cleaning is due now".
  void begin(bool haveStored, uint32_t storedS, uint32_t nowMs) {
    baseS = (haveStored && storedS <= cfg.intervalS) ? storedS : cfg.intervalS;
    persistedS = haveStored ? storedS : 0;
    periodMs = 0;
    lastMs = nowMs;
    failed = false;
  }

  // Advance the clock. Returns true when *saveS has to be written to storage.
  bool tick(uint32_t nowMs, uint32_t* saveS) {
    periodMs += (uint32_t)(nowMs - lastMs);  // Unsigned: correct across the millis() wrap
    lastMs = nowMs;

    uint32_t target = roundUpClamped(measuredS() + cfg.saveLeadS);
    if (target <= persistedS) {
      return false;
    }
    persistedS = target;
    *saveS = target;
    return true;
  }

  bool isDue() const {
    if (failed && periodMs < (uint64_t)cfg.retryS * 1000ULL) {
      return false;  // Still waiting after a failed attempt
    }
    return measuredS() >= cfg.intervalS;
  }

  // Call just before the cleaning command and persist the result BEFORE sending it:
  // a reset during the cleaning must not make it repeat on every boot.
  uint32_t markCleaned() {
    baseS = 0;
    periodMs = 0;
    failed = false;
    persistedS = roundUpClamped(cfg.saveLeadS);
    return persistedS;
  }

  // Call when the cleaning command failed and persist the result (back to "due").
  uint32_t markCleaningFailed() {
    baseS = cfg.intervalS;
    periodMs = 0;  // Also times the wait before the retry
    failed = true;
    persistedS = cfg.intervalS;
    return persistedS;
  }

  // Measurement time since the last cleaning, in seconds
  uint64_t measuredS() const {
    return (uint64_t)baseS + periodMs / 1000ULL;
  }

private:
  uint32_t roundUpClamped(uint64_t seconds) const {
    uint64_t rounded = (seconds + cfg.saveStepS - 1) / cfg.saveStepS * cfg.saveStepS;
    return (uint32_t)(rounded > cfg.intervalS ? cfg.intervalS : rounded);
  }

  FanCleaningConfig cfg;
  uint32_t baseS = 0;       // Measurement time carried over from storage
  uint32_t persistedS = 0;  // What storage holds now
  uint32_t lastMs = 0;
  uint64_t periodMs = 0;    // Time counted since begin() or the last cleaning attempt
  bool failed = false;
};

#endif
