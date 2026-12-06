// Test for a computer (no board needed): the send outcomes and the restart rule.
// The properties that matter: only the lack of any HTTP answer for a long time restarts
// the board soon; an error answer postpones that restart, and a much longer backstop
// catches a server that answers but accepts nothing. The limits are exact (>=), and
// neither a wrap of millis() nor a call of check() spoils them.
//
// Run with: firmware/test/run_host_tests.sh

#include <climits>
#include <cstddef>
#include <cstdint>
#include <cstdio>

#include "../air_quality_monitor/src/telemetry/send_restart_rule.h"

static int failures = 0;
static int checks = 0;

#define CHECK(condition)                                                    \
  do {                                                                      \
    checks++;                                                               \
    if (!(condition)) {                                                     \
      fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #condition);  \
      failures++;                                                           \
    }                                                                       \
  } while (0)

// Same, and tells which value (an HTTP code or a time in ms) it failed for
#define CHECK_WITH(value, condition)                                        \
  do {                                                                      \
    checks++;                                                               \
    if (!(condition)) {                                                     \
      fprintf(stderr, "FAIL %s:%d: %s (value %lld)\n", __FILE__, __LINE__,  \
              #condition, (long long)(value));                              \
      failures++;                                                           \
    }                                                                       \
  } while (0)

using Reason = SendRestartReason;
using Outcome = SendOutcome;

// Same values as config.h
static const uint32_t NO_ANSWER_MS = 30u * 60u * 1000u;         // NO_SEND_RESTART_TIMEOUT
static const uint32_t NO_SENT_MS = 24u * 60u * 60u * 1000u;     // NO_ACCEPTED_SEND_RESTART_TIMEOUT
static const uint32_t PASS_MS = 50000;                          // SEND_INTERVAL
static const SendRestartConfig CONFIG = {NO_ANSWER_MS, NO_SENT_MS};

static_assert(NO_SENT_MS % PASS_MS == 0, "the tests step by whole passes up to the limit");
static_assert(NO_ANSWER_MS % PASS_MS == 0, "the tests step by whole passes up to the limit");

// ---------------------------------------------------------------- HTTP codes

constexpr int SENT_CODES[] = {200, 201, 204, 299};
constexpr int SERVER_ERROR_CODES[] = {100, 199, 300, 301, 302, 400, 401, 404, 413,
                                      429, 500, 502, 503, 599, INT_MAX};
constexpr int NO_ANSWER_CODES[] = {0, -1, -2, -3, -4, -5, -6, -7, -8, -9, -10, -11, INT_MIN};

template <size_t N>
constexpr bool allMapTo(const int (&codes)[N], SendOutcome expected) {
  for (size_t i = 0; i < N; i++) {
    if (sendOutcomeFromHttpCode(codes[i]) != expected) {
      return false;
    }
  }
  return true;
}

// The mapping is constexpr: the compiler checks it too
static_assert(allMapTo(SENT_CODES, SendOutcome::Sent), "2xx is Sent");
static_assert(allMapTo(SERVER_ERROR_CODES, SendOutcome::ServerError), "any other status is ServerError");
static_assert(allMapTo(NO_ANSWER_CODES, SendOutcome::NoAnswer), "0 and negative is NoAnswer");

// Run time too, so a failure names the code
static void testHttpCodeMapping() {
  for (int code : SENT_CODES) {
    CHECK_WITH(code, sendOutcomeFromHttpCode(code) == Outcome::Sent);
  }
  for (int code : SERVER_ERROR_CODES) {
    CHECK_WITH(code, sendOutcomeFromHttpCode(code) == Outcome::ServerError);
  }
  for (int code : NO_ANSWER_CODES) {
    CHECK_WITH(code, sendOutcomeFromHttpCode(code) == Outcome::NoAnswer);
  }
  // Every HTTPClient error code, one by one
  for (int code = -1; code >= -11; code--) {
    CHECK_WITH(code, sendOutcomeFromHttpCode(code) == Outcome::NoAnswer);
  }
}

// ----------------------------------------------------------------- helpers

// Time wraps like millis() does
static uint32_t at(uint32_t base, uint32_t offsetMs) {
  return base + offsetMs;
}

// One pass of loop(): the send result is recorded, then the rule is checked
static Reason pass(SendRestartRule& rule, SendOutcome outcome, uint32_t now) {
  rule.record(outcome, now);
  return rule.check(now);
}

// The last accepted send was at baseline, and the server answers with an error
// every pass since. Never NoAnswer; None right up to 1 ms before baseline + NO_SENT_MS;
// NoSent exactly then, and after it.
static void checkNoSentBoundary(SendRestartRule& rule, uint32_t baseline) {
  const uint32_t lastPass = NO_SENT_MS / PASS_MS;
  for (uint32_t k = 1; k < lastPass; k++) {
    uint32_t now = at(baseline, k * PASS_MS);
    CHECK_WITH(now, pass(rule, Outcome::ServerError, now) == Reason::None);
  }
  uint32_t limit = at(baseline, NO_SENT_MS);
  CHECK_WITH(at(limit, -1u), rule.check(at(limit, -1u)) == Reason::None);  // 1 ms before
  CHECK_WITH(limit, pass(rule, Outcome::ServerError, limit) == Reason::NoSent);
  uint32_t next = at(limit, PASS_MS);
  CHECK_WITH(next, pass(rule, Outcome::ServerError, next) == Reason::NoSent);
}

// ------------------------------------------------------------- fresh rule

static void testFreshRule() {
  SendRestartRule rule(CONFIG);
  CHECK(rule.check(0) == Reason::None);
  CHECK(rule.check(1) == Reason::None);
  CHECK(rule.check(NO_ANSWER_MS - 1) == Reason::None);
  CHECK(rule.check(NO_ANSWER_MS) == Reason::NoAnswer);  // The limit is >=
  CHECK(rule.check(NO_ANSWER_MS + 1) == Reason::NoAnswer);
  // Both limits are reached by then: no answer wins
  CHECK(rule.check(NO_SENT_MS - 1) == Reason::NoAnswer);
  CHECK(rule.check(NO_SENT_MS) == Reason::NoAnswer);
  CHECK(rule.check(NO_SENT_MS + 1) == Reason::NoAnswer);
}

static void testFreshRuleWithStartTime() {
  const uint32_t starts[] = {1, 1000, 1000003, 305419896};
  for (uint32_t start : starts) {
    SendRestartRule rule(CONFIG, start);
    CHECK_WITH(start, rule.check(start) == Reason::None);
    CHECK_WITH(start, rule.check(at(start, 1)) == Reason::None);
    CHECK_WITH(start, rule.check(at(start, NO_ANSWER_MS - 1)) == Reason::None);
    CHECK_WITH(start, rule.check(at(start, NO_ANSWER_MS)) == Reason::NoAnswer);
    CHECK_WITH(start, rule.check(at(start, NO_ANSWER_MS + 1)) == Reason::NoAnswer);
    CHECK_WITH(start, rule.check(at(start, NO_SENT_MS)) == Reason::NoAnswer);
  }
}

// ------------------------------------------------------- NoAnswer records

static void testNoAnswerRecordsRefreshNothing() {
  // Failed sends on every pass do not move the no-answer limit of a fresh rule
  SendRestartRule fresh(CONFIG);
  for (uint32_t now = PASS_MS; now < NO_ANSWER_MS; now += PASS_MS) {
    CHECK_WITH(now, pass(fresh, Outcome::NoAnswer, now) == Reason::None);
  }
  fresh.record(Outcome::NoAnswer, NO_ANSWER_MS - 1);
  CHECK(fresh.check(NO_ANSWER_MS - 1) == Reason::None);
  CHECK(fresh.check(NO_ANSWER_MS) == Reason::NoAnswer);

  // Nor the limit counted from an answer
  const uint32_t answerAt = 1000000;
  SendRestartRule afterError(CONFIG);
  afterError.record(Outcome::ServerError, answerAt);
  afterError.record(Outcome::NoAnswer, at(answerAt, NO_ANSWER_MS - 1));
  CHECK(afterError.check(at(answerAt, NO_ANSWER_MS - 1)) == Reason::None);
  CHECK(afterError.check(at(answerAt, NO_ANSWER_MS)) == Reason::NoAnswer);

  // Nor the no-accepted-send limit: the last answer is recent, the last send is not
  SendRestartRule noSent(CONFIG);
  noSent.record(Outcome::ServerError, NO_SENT_MS - 1000);
  noSent.record(Outcome::NoAnswer, NO_SENT_MS - 1);
  CHECK(noSent.check(NO_SENT_MS - 1) == Reason::None);
  CHECK(noSent.check(NO_SENT_MS) == Reason::NoSent);
}

// ------------------------------------------------------------ ServerError

static void testServerErrorsReachNoSentLimit() {
  // From boot
  SendRestartRule fromBoot(CONFIG);
  checkNoSentBoundary(fromBoot, 0);

  // From a boot at a later time
  const uint32_t start = 5000001;
  SendRestartRule fromStart(CONFIG, start);
  checkNoSentBoundary(fromStart, start);

  // From the last accepted send (an earlier ServerError does not matter)
  const uint32_t sentAt = 3600007;
  SendRestartRule fromSent(CONFIG);
  fromSent.record(Outcome::ServerError, 1000);
  fromSent.record(Outcome::Sent, sentAt);
  checkNoSentBoundary(fromSent, sentAt);
}

// ------------------------------------------------------------------- Sent

static void testSentRefreshesBothTimes() {
  // The answer time: a Sent 1 ms before the no-answer limit saves the rule, and the
  // new limit counts from that Sent
  const uint32_t sentAt = NO_ANSWER_MS - 1;
  SendRestartRule answer(CONFIG);
  answer.record(Outcome::Sent, sentAt);
  CHECK(answer.check(NO_ANSWER_MS) == Reason::None);
  CHECK(answer.check(at(sentAt, NO_ANSWER_MS - 1)) == Reason::None);
  CHECK(answer.check(at(sentAt, NO_ANSWER_MS)) == Reason::NoAnswer);

  // Also when the Sent is far from boot, and the answers then stop
  const uint32_t laterAt = 7200003;
  SendRestartRule silent(CONFIG);
  silent.record(Outcome::Sent, laterAt);
  CHECK(silent.check(at(laterAt, NO_ANSWER_MS - 1)) == Reason::None);
  CHECK(silent.check(at(laterAt, NO_ANSWER_MS)) == Reason::NoAnswer);

  // The accepted-send time: the no-sent limit counts from the Sent, not from boot.
  // The check at NO_SENT_MS since boot (inside the helper) must still be None.
  const uint32_t hour = 3600000;
  SendRestartRule sent(CONFIG);
  sent.record(Outcome::Sent, hour);
  checkNoSentBoundary(sent, hour);

  // A later Sent replaces an earlier one
  SendRestartRule twice(CONFIG);
  twice.record(Outcome::Sent, 1000000);
  twice.record(Outcome::Sent, 2000000);
  checkNoSentBoundary(twice, 2000000);
}

// ---------------------------------------------------- answers stop (no answer)

static void testAnswersStopAfterServerErrors() {
  // An accepted send first, then errors for 2 h, then nothing
  SendRestartRule rule(CONFIG);
  uint32_t last = 0;
  for (uint32_t k = 1; k <= 144; k++) {
    last = k * PASS_MS;
    Outcome outcome = (k == 1) ? Outcome::Sent : Outcome::ServerError;
    CHECK_WITH(last, pass(rule, outcome, last) == Reason::None);
  }
  CHECK(last == 7200000);

  // The limit counts from the last error, not from the Sent
  const uint32_t lastPass = NO_ANSWER_MS / PASS_MS;
  for (uint32_t k = 1; k < lastPass; k++) {
    uint32_t now = at(last, k * PASS_MS);
    CHECK_WITH(now, pass(rule, Outcome::NoAnswer, now) == Reason::None);
  }
  uint32_t limit = at(last, NO_ANSWER_MS);
  CHECK(rule.check(limit - 1) == Reason::None);
  CHECK(pass(rule, Outcome::NoAnswer, limit) == Reason::NoAnswer);
  CHECK(pass(rule, Outcome::NoAnswer, at(limit, PASS_MS)) == Reason::NoAnswer);
}

// -------------------------------------------------------- both limits reached

static void testBothLimitsReached() {
  // Last answer long ago and the last send even longer ago
  SendRestartRule old(CONFIG);
  old.record(Outcome::ServerError, 1000);
  CHECK(old.check(at(1000, NO_SENT_MS)) == Reason::NoAnswer);
  CHECK(old.check(at(1000, NO_SENT_MS + PASS_MS)) == Reason::NoAnswer);

  // Both limits come at the same millisecond: the last answer is exactly
  // NO_ANSWER_MS old when the last send is exactly NO_SENT_MS old
  SendRestartRule same(CONFIG);
  same.record(Outcome::ServerError, NO_SENT_MS - NO_ANSWER_MS);
  CHECK(same.check(NO_SENT_MS - 1) == Reason::None);
  CHECK(same.check(NO_SENT_MS) == Reason::NoAnswer);
  CHECK(same.check(NO_SENT_MS + 1) == Reason::NoAnswer);

  // Equal limits
  SendRestartRule equal(SendRestartConfig{1000, 1000});
  CHECK(equal.check(999) == Reason::None);
  CHECK(equal.check(1000) == Reason::NoAnswer);
}

// ------------------------------------------------------- check changes nothing

static void testCheckChangesNothing() {
  const uint32_t answerAt = NO_SENT_MS - 1000;
  SendRestartRule writable(CONFIG);
  writable.record(Outcome::ServerError, answerAt);
  const SendRestartRule& rule = writable;  // check() is const

  struct Case {
    uint32_t now;
    Reason expected;
  };
  const Case cases[] = {
      {answerAt, Reason::None},
      {NO_SENT_MS - 1, Reason::None},
      {NO_SENT_MS, Reason::NoSent},
      {at(answerAt, NO_ANSWER_MS - 1), Reason::NoSent},
      {at(answerAt, NO_ANSWER_MS), Reason::NoAnswer},
  };
  const size_t count = sizeof(cases) / sizeof(cases[0]);

  // Repeated calls at the same time
  for (const Case& c : cases) {
    for (int repeat = 0; repeat < 3; repeat++) {
      CHECK_WITH(c.now, rule.check(c.now) == c.expected);
    }
  }
  // A late call first, then the early ones: nothing stays latched
  for (size_t i = count; i-- > 0;) {
    CHECK_WITH(cases[i].now, rule.check(cases[i].now) == cases[i].expected);
  }
  for (size_t i = 0; i < count; i++) {
    CHECK_WITH(cases[i].now, rule.check(cases[i].now) == cases[i].expected);
  }
}

// ------------------------------------------------------------- millis() wrap

static void testWrapFreshRule() {
  const uint32_t starts[] = {UINT32_MAX, at(0, -PASS_MS), at(0, -1000000u)};
  for (uint32_t start : starts) {
    // No answer: the limit lands after the wrap
    SendRestartRule noAnswer(CONFIG, start);
    CHECK_WITH(start, noAnswer.check(start) == Reason::None);
    CHECK_WITH(start, noAnswer.check(at(start, NO_ANSWER_MS - 1)) == Reason::None);
    CHECK_WITH(start, noAnswer.check(at(start, NO_ANSWER_MS)) == Reason::NoAnswer);

    // No accepted send: the answers keep coming across the wrap
    SendRestartRule noSent(CONFIG, start);
    checkNoSentBoundary(noSent, start);
  }
}

static void testWrapRecordBeforeCheckAfter() {
  const uint32_t start = at(0, -2000000u);
  const uint32_t beforeWrap = at(0, -1000u);  // 1 s below 2^32

  // The last answer is just below 2^32
  SendRestartRule answer(CONFIG, start);
  answer.record(Outcome::ServerError, beforeWrap);
  CHECK(answer.check(beforeWrap) == Reason::None);
  CHECK(answer.check(0) == Reason::None);  // After the wrap
  CHECK(answer.check(at(beforeWrap, NO_ANSWER_MS - 1)) == Reason::None);
  CHECK(answer.check(at(beforeWrap, NO_ANSWER_MS)) == Reason::NoAnswer);
  CHECK(at(beforeWrap, NO_ANSWER_MS) < beforeWrap);  // It really is after the wrap

  // The last accepted send is just below 2^32, and errors keep coming across the wrap
  SendRestartRule sent(CONFIG, start);
  sent.record(Outcome::Sent, beforeWrap);
  checkNoSentBoundary(sent, beforeWrap);

  // The very last millisecond before the wrap
  SendRestartRule edge(CONFIG);
  edge.record(Outcome::Sent, UINT32_MAX);
  CHECK(edge.check(0) == Reason::None);
  CHECK(edge.check(at(UINT32_MAX, NO_ANSWER_MS - 1)) == Reason::None);
  CHECK(edge.check(at(UINT32_MAX, NO_ANSWER_MS)) == Reason::NoAnswer);
}

// ------------------------------------------------- scenarios, firmware values

static void testServerErrorsFor24Hours() {
  // The server answers 503 on every pass from boot
  const uint32_t oneMinute = 60000;
  const uint32_t almost = NO_SENT_MS - oneMinute;  // 23 h 59 min
  SendRestartRule rule(CONFIG);
  uint32_t now = 0;
  while (now + PASS_MS <= almost) {
    now += PASS_MS;
    CHECK_WITH(now, pass(rule, sendOutcomeFromHttpCode(503), now) == Reason::None);
  }
  CHECK(rule.check(almost) == Reason::None);
  while (now + PASS_MS < NO_SENT_MS) {
    now += PASS_MS;
    CHECK_WITH(now, pass(rule, sendOutcomeFromHttpCode(503), now) == Reason::None);
  }
  CHECK(pass(rule, sendOutcomeFromHttpCode(503), NO_SENT_MS) == Reason::NoSent);  // At 24 h
  CHECK(pass(rule, sendOutcomeFromHttpCode(503), at(NO_SENT_MS, PASS_MS)) == Reason::NoSent);
}

static void testWifiDownFor30Minutes() {
  // An hour of accepted sends, then no connection (HTTPC_ERROR_CONNECTION_REFUSED)
  SendRestartRule rule(CONFIG);
  uint32_t now = 0;
  for (uint32_t k = 1; k <= 72; k++) {
    now = k * PASS_MS;
    CHECK_WITH(now, pass(rule, sendOutcomeFromHttpCode(200), now) == Reason::None);
  }
  const uint32_t lastSent = now;
  const uint32_t lastPass = NO_ANSWER_MS / PASS_MS;
  for (uint32_t k = 1; k < lastPass; k++) {
    now = at(lastSent, k * PASS_MS);
    CHECK_WITH(now, pass(rule, sendOutcomeFromHttpCode(-1), now) == Reason::None);
  }
  CHECK(rule.check(at(lastSent, NO_ANSWER_MS - 1)) == Reason::None);
  now = at(lastSent, NO_ANSWER_MS);
  CHECK(pass(rule, sendOutcomeFromHttpCode(-1), now) == Reason::NoAnswer);  // At 30 min

  // WiFi down from boot (no request is made at all)
  SendRestartRule fromBoot(CONFIG);
  for (uint32_t k = 1; k < lastPass; k++) {
    CHECK_WITH(k * PASS_MS, pass(fromBoot, Outcome::NoAnswer, k * PASS_MS) == Reason::None);
  }
  CHECK(pass(fromBoot, Outcome::NoAnswer, NO_ANSWER_MS) == Reason::NoAnswer);
}

static void testSentAndServerErrorAlternating() {
  // Three days, longer than the no-accepted-send limit
  const uint32_t passes = 3u * 24u * 60u * 60u * 1000u / PASS_MS;
  for (int sentFirst = 0; sentFirst < 2; sentFirst++) {
    SendRestartRule rule(CONFIG);
    for (uint32_t k = 1; k <= passes; k++) {
      uint32_t now = k * PASS_MS;
      bool sent = ((k % 2) == 1) == (sentFirst == 1);
      SendOutcome outcome = sendOutcomeFromHttpCode(sent ? 200 : 503);
      CHECK_WITH(now, pass(rule, outcome, now) == Reason::None);
    }
  }
}

int main() {
  testHttpCodeMapping();
  testFreshRule();
  testFreshRuleWithStartTime();
  testNoAnswerRecordsRefreshNothing();
  testServerErrorsReachNoSentLimit();
  testSentRefreshesBothTimes();
  testAnswersStopAfterServerErrors();
  testBothLimitsReached();
  testCheckChangesNothing();
  testWrapFreshRule();
  testWrapRecordBeforeCheckAfter();
  testServerErrorsFor24Hours();
  testWifiDownFor30Minutes();
  testSentAndServerErrorAlternating();

  if (failures == 0) {
    printf("test_send_restart_rule: OK (%d checks)\n", checks);
  }
  return failures == 0 ? 0 : 1;
}
