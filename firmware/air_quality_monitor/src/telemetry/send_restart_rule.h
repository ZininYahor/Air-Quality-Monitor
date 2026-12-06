#ifndef SEND_RESTART_RULE_H
#define SEND_RESTART_RULE_H

#include <stdint.h>

// ============================================
// Send outcomes and the restart rule built on them
// ============================================
// Decides when the lack of contact with the server is a reason to restart the board.
// It has no Arduino dependencies (the caller passes millis() and the HTTP result), so
// it can be tested on a computer: see firmware/test/.
//
// A restart is a last resort for the device's own network stack. Only the lack of any
// HTTP answer points there: no connection, a failed TLS handshake, a timeout, or no
// request made at all. An error answer (any HTTP status) shows that the stack works,
// and restarting does not fix the server, so it postpones that restart. A much longer
// backstop restarts when the server has accepted nothing for a long time although it
// keeps answering. It is the way out of a fault on the device that makes the server
// reject every request, and costs one restart per backstop period during a long outage.

// Result of one attempt to send a batch
enum class SendOutcome : uint8_t {
  Sent,         // The server accepted it (HTTP 2xx)
  ServerError,  // The server answered with any other HTTP status
  NoAnswer,     // No HTTP answer: the request failed before one arrived, or was never made
};

// Outcome of what HTTPClient::POST() returned. HTTPClient of the ESP32 core (3.3.12)
// returns the server's status code, always positive, once the status line and the
// header block have arrived, and a negative HTTPC_ERROR_* code for every failure
// before that (connect including TLS, send, read timeout, lost connection, no status
// code in the first line). It never returns 0; that counts as no answer here.
constexpr SendOutcome sendOutcomeFromHttpCode(int code) {
  return code <= 0 ? SendOutcome::NoAnswer
       : (code >= 200 && code < 300) ? SendOutcome::Sent
       : SendOutcome::ServerError;
}

struct SendRestartConfig {
  uint32_t noAnswerMs;  // Restart after this long without any HTTP answer
  uint32_t noSentMs;    // Backstop: restart after this long without an accepted send
};

enum class SendRestartReason : uint8_t {
  None,
  NoAnswer,  // No HTTP answer for noAnswerMs
  NoSent,    // Answers, but nothing accepted for noSentMs
};

class SendRestartRule {
public:
  // Both times count from startMs, the millis() at boot
  explicit SendRestartRule(const SendRestartConfig& config, uint32_t startMs = 0)
    : cfg(config), lastAnswerMs(startMs), lastSentMs(startMs) {}

  // Call after every send attempt, also when nothing could be sent (NoAnswer)
  void record(SendOutcome outcome, uint32_t nowMs) {
    if (outcome == SendOutcome::NoAnswer) {
      return;
    }
    lastAnswerMs = nowMs;
    if (outcome == SendOutcome::Sent) {
      lastSentMs = nowMs;
    }
  }

  // Call once per loop() pass. The differences are unsigned, so they stay right across
  // the millis() wrap while each limit plus one pass stays under 2^32 ms (49.7 days).
  // No answer wins when both limits are reached.
  SendRestartReason check(uint32_t nowMs) const {
    if ((uint32_t)(nowMs - lastAnswerMs) >= cfg.noAnswerMs) {
      return SendRestartReason::NoAnswer;
    }
    if ((uint32_t)(nowMs - lastSentMs) >= cfg.noSentMs) {
      return SendRestartReason::NoSent;
    }
    return SendRestartReason::None;
  }

private:
  SendRestartConfig cfg;
  uint32_t lastAnswerMs;  // millis() of the last HTTP answer of any kind
  uint32_t lastSentMs;    // millis() of the last accepted send
};

#endif
