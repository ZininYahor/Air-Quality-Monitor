// Test for a computer (no board needed): the SPS30 fan cleaning schedule.
// The property that matters: whatever happens to the power, a cleaning never comes
// later than the configured amount of measurement time.
//
// Run with: firmware/test/run_host_tests.sh

#include <cstdint>
#include <cstdio>

#include "../air_quality_monitor/src/sensors/fan_cleaning_schedule.h"

static int failures = 0;

#define CHECK(condition)                                                    \
  do {                                                                      \
    if (!(condition)) {                                                     \
      fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #condition);  \
      failures++;                                                           \
    }                                                                       \
  } while (0)

// Same values as config.h
static const FanCleaningConfig CONFIG = {302400, 600, 240, 1800};

// One pass of loop() on the device: about SEND_INTERVAL plus the work of the pass
static const uint32_t LOOP_MS = 51000;

// What the device keeps in NVS
struct Storage {
  bool have = false;
  uint32_t seconds = 0;
  uint32_t writes = 0;

  void save(uint32_t value) {
    have = true;
    seconds = value;
    writes++;
  }
};

// Pseudo-random numbers, the same sequence on every run (xorshift32)
static uint32_t randomState = 2463534242u;
static uint32_t nextRandom() {
  randomState ^= randomState << 13;
  randomState ^= randomState >> 17;
  randomState ^= randomState << 5;
  return randomState;
}

// Same steps as SPS30Sensor::tick(). Returns true if a cleaning was started.
static bool deviceTick(FanCleaningSchedule& schedule, Storage& storage, uint32_t nowMs, bool commandOk = true) {
  uint32_t saveS = 0;
  if (schedule.tick(nowMs, &saveS)) {
    storage.save(saveS);
  }
  if (!schedule.isDue()) {
    return false;
  }
  storage.save(schedule.markCleaned());
  if (!commandOk) {
    storage.save(schedule.markCleaningFailed());
    return false;
  }
  return true;
}

// Same steps as SPS30Sensor::beginCleaningSchedule()
static void deviceBegin(FanCleaningSchedule& schedule, Storage& storage, uint32_t nowMs) {
  schedule.begin(storage.have, storage.seconds, nowMs);
  uint32_t saveS = 0;
  if (schedule.tick(nowMs, &saveS)) {
    storage.save(saveS);
  }
}

static void testFirstBootCleansAtOnce() {
  FanCleaningSchedule schedule(CONFIG);
  Storage storage;
  deviceBegin(schedule, storage, 5000);
  CHECK(schedule.isDue());
  CHECK(storage.have && storage.seconds == CONFIG.intervalS);  // "Due" is stored even before the cleaning

  CHECK(deviceTick(schedule, storage, 6000));
  CHECK(!schedule.isDue());
  CHECK(schedule.measuredS() == 0);
  CHECK(storage.seconds == 600);  // Lead (240 s) rounded up to the save step
}

static void testContinuousRun() {
  FanCleaningSchedule schedule(CONFIG);
  Storage storage;
  uint32_t nowMs = 1000;
  deviceBegin(schedule, storage, nowMs);
  CHECK(deviceTick(schedule, storage, nowMs));  // First boot
  uint32_t writesAtStart = storage.writes;

  uint64_t elapsedMs = 0;
  bool cleaned = false;
  while (!cleaned && elapsedMs < 2ULL * CONFIG.intervalS * 1000ULL) {
    nowMs += LOOP_MS;
    elapsedMs += LOOP_MS;
    uint64_t measuredBefore = schedule.measuredS() + LOOP_MS / 1000;
    cleaned = deviceTick(schedule, storage, nowMs);
    if (!cleaned) {
      // The stored value is a multiple of the step and ahead of the real one
      CHECK(storage.seconds % CONFIG.saveStepS == 0);
      CHECK(storage.seconds >= schedule.measuredS() + CONFIG.saveLeadS || storage.seconds == CONFIG.intervalS);
      CHECK(storage.seconds <= schedule.measuredS() + CONFIG.saveLeadS + CONFIG.saveStepS);
      CHECK(schedule.measuredS() == measuredBefore);
    }
  }

  CHECK(cleaned);
  // Cleaned at the first pass after the interval
  CHECK(elapsedMs >= (uint64_t)CONFIG.intervalS * 1000ULL);
  CHECK(elapsedMs < (uint64_t)CONFIG.intervalS * 1000ULL + LOOP_MS);
  // Flash writes per interval: one per save step, plus the cleaning itself
  CHECK(storage.writes - writesAtStart <= CONFIG.intervalS / CONFIG.saveStepS + 2);
}

// Power cuts at random moments, sessions from a few seconds to a few days.
// loopMs is the time between two passes of loop().
static void testPowerCutsNeverDelayCleaning(uint32_t loopMs) {
  Storage storage;
  uint64_t trueMs = 0;  // Real measurement time since the last cleaning, tracked outside the schedule
  uint64_t longestGapMs = 0;
  uint32_t cleanings = 0;
  const uint64_t intervalMs = (uint64_t)CONFIG.intervalS * 1000ULL;

  for (int session = 0; session < 4000; session++) {
    FanCleaningSchedule schedule(CONFIG);
    uint32_t nowMs = nextRandom();  // Any start value of millis() must work
    deviceBegin(schedule, storage, nowMs);

    // After a power cut the schedule may believe more time has passed, never less
    // (it does not count beyond the interval: at the interval a cleaning is due anyway)
    uint64_t trueS = trueMs / 1000ULL;
    CHECK(schedule.measuredS() >= (trueS < CONFIG.intervalS ? trueS : CONFIG.intervalS));

    uint32_t sessionMs;
    switch (nextRandom() % 4) {
      case 0: sessionMs = nextRandom() % 60000; break;                // Under a minute
      case 1: sessionMs = nextRandom() % 3600000; break;              // Under an hour
      case 2: sessionMs = nextRandom() % 86400000; break;             // Under a day
      default: sessionMs = nextRandom() % (4u * 86400000u); break;    // Up to four days
    }

    uint32_t ranMs = 0;
    uint32_t firstTickMs = 5000;  // setup() takes a few seconds before the first loop() pass
    while (true) {
      uint32_t stepMs = (ranMs == 0) ? firstTickMs : loopMs;
      if (ranMs + stepMs > sessionMs) {
        // Power is cut before the next pass: the time until then still counts as measured
        trueMs += sessionMs - ranMs;
        break;
      }
      ranMs += stepMs;
      nowMs += stepMs;
      trueMs += stepMs;

      if (deviceTick(schedule, storage, nowMs)) {
        if (trueMs > longestGapMs) longestGapMs = trueMs;
        trueMs = 0;
        cleanings++;
      } else {
        // A pass without a cleaning: then the real time is below the interval as well,
        // and the schedule's own count is not behind it
        CHECK(trueMs < intervalMs);
        CHECK(schedule.measuredS() >= trueMs / 1000ULL);
      }
    }
  }

  CHECK(cleanings > 100);
  printf("  power cuts, %u s between passes: %u cleanings in 4000 sessions, longest gap %.3f days of measurement\n",
         loopMs / 1000u, cleanings, longestGapMs / 86400000.0);
}

static void testMillisWrapAround() {
  FanCleaningSchedule schedule(CONFIG);
  Storage storage;
  storage.save(6000);

  uint32_t nowMs = 0xFFFFFFFFu - 10000u;
  deviceBegin(schedule, storage, nowMs);
  CHECK(schedule.measuredS() == 6000);

  nowMs += LOOP_MS;  // Wraps around
  CHECK(nowMs < 100000u);
  deviceTick(schedule, storage, nowMs);
  CHECK(schedule.measuredS() == 6000 + LOOP_MS / 1000);
}

static void testFailedCommandIsRetried() {
  FanCleaningSchedule schedule(CONFIG);
  Storage storage;
  uint32_t nowMs = 1000;
  deviceBegin(schedule, storage, nowMs);

  // The command fails: still due in storage, but no new attempt on every pass
  CHECK(!deviceTick(schedule, storage, nowMs, false));
  CHECK(storage.seconds == CONFIG.intervalS);
  CHECK(!schedule.isDue());

  uint32_t attempts = 0;
  uint32_t waitedMs = 0;
  while (waitedMs < CONFIG.retryS * 1000u - LOOP_MS) {
    nowMs += LOOP_MS;
    waitedMs += LOOP_MS;
    if (schedule.isDue()) attempts++;
    deviceTick(schedule, storage, nowMs, false);
  }
  CHECK(attempts == 0);

  // After the retry delay it is due again, and a working command completes it
  nowMs += 2 * LOOP_MS;
  CHECK(deviceTick(schedule, storage, nowMs, true));
  CHECK(storage.seconds == 600);

  // A power cut while waiting for the retry: due at once after the restart
  FanCleaningSchedule afterFailure(CONFIG);
  Storage failedStorage;
  failedStorage.save(CONFIG.intervalS);
  deviceBegin(afterFailure, failedStorage, 0);
  CHECK(afterFailure.isDue());
}

static void testImplausibleStoredValue() {
  FanCleaningSchedule schedule(CONFIG);
  Storage storage;
  storage.save(0xFFFFFFFFu);  // Larger than the interval: cannot be right

  deviceBegin(schedule, storage, 0);
  CHECK(schedule.isDue());
  CHECK(deviceTick(schedule, storage, 1000));
  CHECK(storage.seconds == 600);
}

// Documented exception: the cleaning is stored as done before the command is sent,
// so a reset during the cleaning does not repeat it on every boot.
static void testResetDuringCleaningDoesNotRepeat() {
  FanCleaningSchedule schedule(CONFIG);
  Storage storage;
  deviceBegin(schedule, storage, 0);
  CHECK(deviceTick(schedule, storage, 1000));

  FanCleaningSchedule afterReset(CONFIG);
  deviceBegin(afterReset, storage, 0);
  CHECK(!afterReset.isDue());
}

int main() {
  testFirstBootCleansAtOnce();
  testContinuousRun();
  testPowerCutsNeverDelayCleaning(LOOP_MS);
  // The slowest pass config.h allows for: just under WATCHDOG_TIMEOUT + SEND_INTERVAL (230 s),
  // which the save lead (240 s) has to cover
  testPowerCutsNeverDelayCleaning(229000);
  testMillisWrapAround();
  testFailedCommandIsRetried();
  testImplausibleStoredValue();
  testResetDuringCleaningDoesNotRepeat();

  if (failures == 0) {
    printf("test_fan_cleaning_schedule: OK\n");
  }
  return failures == 0 ? 0 : 1;
}
