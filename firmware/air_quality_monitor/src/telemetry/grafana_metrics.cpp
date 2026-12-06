#include "grafana_metrics.h"
#include <time.h>
#include "../config/config.h"
#include "otlp_payload.h"

namespace {

// 2020-01-01 00:00 UTC: an earlier time means the clock has not been set by NTP yet
const time_t MIN_VALID_UNIX_TIME = 1577836800;

const uint16_t GRAFANA_HTTPS_PORT = 443;
const char* const OTLP_METRICS_PATH = "/otlp/v1/metrics";
const size_t MAX_DRAIN_BYTES = 512;
const size_t MAX_ERROR_BODY_BYTES = 255;

}  // namespace

// ============================================
// Constructor
// ============================================
GrafanaMetricsClient::GrafanaMetricsClient() : config{}, initialized(false) {
}

// ============================================
// Initialize with configuration
// ============================================
bool GrafanaMetricsClient::begin(const GrafanaConfig& cfg) {
  if (!cfg.endpoint || !cfg.username || !cfg.password) {
    Serial.println("✗ Grafana: Invalid configuration");
    return false;
  }

  config = cfg;

  // HTTP Basic authentication and explicit timeouts; HTTPClient keeps them for later requests
  http.setAuthorization(config.username, config.password);
  http.setReuse(true);
  http.setConnectTimeout(GRAFANA_HTTP_CONNECT_TIMEOUT_MS);
  http.setTimeout(GRAFANA_HTTP_TIMEOUT_MS);

  // Reserve the JSON payload buffer once at startup to avoid repeated heap churn
  payload.reserve(GRAFANA_PAYLOAD_RESERVE_BYTES);

  // Configure WiFiClientSecure for HTTPS
#if GRAFANA_TLS_INSECURE
#warning "GRAFANA_TLS_INSECURE is enabled: TLS certificate verification is DISABLED"
  Serial.println("⚠ Grafana: TLS certificate verification is DISABLED (GRAFANA_TLS_INSECURE=1)");
  client.setInsecure(); // Skip certificate validation (temporary escape hatch only)
#else
  // Trust the root certificates built into the ESP32 core (the ESP-IDF bundle)
  // instead of one pinned root: Cloudflare chooses the certificate authority for
  // the server's address and may change it at any renewal.
  client.useBuiltinCACertBundle();
#endif
  // The core's default TLS handshake timeout is 120 s, which would stall the loop
  client.setHandshakeTimeout(GRAFANA_TLS_HANDSHAKE_TIMEOUT_S);

  initialized = true;

  Serial.println("✓ Grafana Metrics Client initialized");
  Serial.print("  Endpoint: ");
  Serial.println(config.endpoint);
  Serial.print("  Location: ");
  Serial.println(config.location ? config.location : "default");
  Serial.print("  Device ID: ");
  Serial.println(config.deviceId ? config.deviceId : "default");

  return true;
}

int GrafanaMetricsClient::postPayload() {
  if (!http.begin(client, config.endpoint, GRAFANA_HTTPS_PORT, OTLP_METRICS_PATH, true)) {
    return HTTPC_ERROR_CONNECTION_REFUSED;
  }
  http.addHeader("Content-Type", "application/json");
  return http.POST(payload);
}

// Drain a small 2xx response body (e.g. "{}") so a kept-alive TLS stream stays
// aligned for the next request. Returns false if the body could not be fully drained.
bool GrafanaMetricsClient::drainResponseBody() {
  int remaining = http.getSize();
  if (remaining == 0) {
    return true;
  }
  NetworkClient* stream = http.getStreamPtr();
  if (!stream) {
    return false;
  }
  if (remaining < 0 || (size_t)remaining > MAX_DRAIN_BYTES) {
    return false;
  }
  uint8_t sink[128];
  unsigned long deadline = millis() + GRAFANA_HTTP_TIMEOUT_MS;
  while (remaining > 0 && (long)(millis() - deadline) < 0) {
    size_t want = (size_t)remaining < sizeof(sink) ? (size_t)remaining : sizeof(sink);
    size_t got = stream->readBytes(sink, want);
    if (got == 0) {
      return false;
    }
    remaining -= (int)got;
  }
  return remaining == 0;
}

// Log a bounded prefix of a non-2xx response without unbounded String allocation
// (e.g. a 30 KB Cloudflare 502 HTML page must never OOM the board) and without
// blocking until the stream timeout on small keep-alive JSON error bodies.
void GrafanaMetricsClient::logErrorBody() {
  int size = http.getSize();
  if (size == 0) {
    return;
  }
  NetworkClient* stream = http.getStreamPtr();
  if (!stream) {
    return;
  }
  size_t want = MAX_ERROR_BODY_BYTES;
  if (size > 0 && (size_t)size < want) {
    want = (size_t)size;
  }
  char errBuf[MAX_ERROR_BODY_BYTES + 1];
  size_t len = stream->readBytes(errBuf, want);
  errBuf[len] = '\0';
  Serial.println("✗ Grafana error response:");
  Serial.println(errBuf);
}

// ============================================
// Send batch of metrics to Grafana (single HTTP request)
// ============================================
// Every return before http.POST() is NoAnswer: no request was made, so the server
// cannot have answered.
SendOutcome GrafanaMetricsClient::sendBatchMetrics(const MetricEntry* metrics, uint8_t count) {
  if (!initialized) {
    Serial.println("✗ Grafana: Client not initialized");
    return SendOutcome::NoAnswer;
  }

  if (!metrics || count == 0) {
    Serial.println("✗ Grafana: No metrics to send");
    return SendOutcome::NoAnswer;
  }

  // Count valid finite metrics
  uint8_t validCount = 0;
  for (uint8_t i = 0; i < count; i++) {
    if (metrics[i].valid && std::isfinite(metrics[i].value)) validCount++;
  }

  if (validCount == 0) {
    Serial.println("✗ Grafana: No valid metrics to send");
    return SendOutcome::NoAnswer;
  }

  // Refuse to send with an unsynced clock (would produce 1970 timestamps)
  time_t now = time(nullptr);
  if (now < MIN_VALID_UNIX_TIME) {
    Serial.println("✗ Grafana: Clock not synced (NTP), skipping send");
    return SendOutcome::NoAnswer;
  }

  uint64_t timeUnixNano = (uint64_t)now * 1000000000ULL;
  if (writeOtlpMetricsJson(payload, metrics, count, config.location, config.deviceId, timeUnixNano) == 0) {
    Serial.println("✗ Grafana: Could not build the payload (out of memory)");
    return SendOutcome::NoAnswer;
  }

  Serial.print("→ Sending batch of ");
  Serial.print(validCount);
  Serial.println(" metrics to Grafana...");

  bool reused = http.connected();
  int httpResponseCode = postPayload();

  // If the server closed an idle keep-alive socket during SEND_INTERVAL, reopen
  // cleanly and retry once so we do not lose a packet. Skip retry on read
  // timeout because the POST was already transmitted and may still commit.
  if (httpResponseCode <= 0 && httpResponseCode != HTTPC_ERROR_READ_TIMEOUT && reused) {
    Serial.println("↻ Keep-alive connection closed by server, reconnecting...");
    client.stop();
    http.end();
    httpResponseCode = postPayload();
  }

  SendOutcome outcome = sendOutcomeFromHttpCode(httpResponseCode);

  if (outcome == SendOutcome::NoAnswer) {
    Serial.print("✗ Grafana HTTP Error, no answer: ");
    Serial.print(httpResponseCode);
    Serial.print(" (");
    Serial.print(HTTPClient::errorToString(httpResponseCode));
    Serial.println(")");
    client.stop();
  } else {
    Serial.print("← Grafana Response: ");
    Serial.println(httpResponseCode);

    if (outcome == SendOutcome::Sent) {
      if (!drainResponseBody()) {
        client.stop();  // Unknown or incomplete body: do not reuse this socket
      }
      Serial.println("✓ All metrics sent successfully");
    } else {
      logErrorBody();
      client.stop();  // Do not reuse a socket with unread error body bytes
    }
  }

  http.end();
  return outcome;
}
