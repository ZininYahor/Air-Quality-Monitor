#ifndef GRAFANA_METRICS_H
#define GRAFANA_METRICS_H

#include <Arduino.h>
#include <HTTPClient.h>
#include <WiFiClientSecure.h>
#include "send_restart_rule.h"

// Forward declaration
struct MetricEntry;

// ============================================
// Grafana Metrics Configuration
// ============================================
struct GrafanaConfig {
  const char* endpoint;      // Grafana Cloud endpoint (e.g., "otlp-gateway-prod-us-east-0.grafana.net")
  const char* username;      // Instance ID
  const char* password;      // API token
  const char* location;      // Sensor location (e.g., "living_room")
  const char* deviceId;      // Device ID (e.g., "sensor-001")
};

// ============================================
// Grafana Metrics Client Class
// Sends metrics to Grafana Cloud over OTLP/HTTP (JSON) with TLS
// ============================================
class GrafanaMetricsClient {
private:
  GrafanaConfig config;
  HTTPClient http;
  WiFiClientSecure client;
  String payload;
  bool initialized;

  int postPayload();
  bool drainResponseBody();
  void logErrorBody();

public:
  // Constructor
  GrafanaMetricsClient();

  // Initialize with configuration.
  // The strings in cfg are not copied: they must stay valid while the client is used.
  bool begin(const GrafanaConfig& cfg);

  // Send a batch of metrics in a single HTTP request; entries flagged invalid are left out.
  // Returns Sent only if Grafana accepted the request (HTTP 2xx), ServerError for any
  // other HTTP status, and NoAnswer when no HTTP answer arrived (connection, TLS or
  // timeout failure) or nothing could be sent (see send_restart_rule.h).
  SendOutcome sendBatchMetrics(const MetricEntry* metrics, uint8_t count);
};

#endif
