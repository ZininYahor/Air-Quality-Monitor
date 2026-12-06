#include "wifi_manager.h"
#include "../config/config.h"

static bool waitForWiFiConnection() {
  unsigned long startTime = millis();
  while (WiFi.status() != WL_CONNECTED) {
    if (millis() - startTime >= WIFI_CONNECT_TIMEOUT) {
      Serial.println("\n✗ WiFi connection timed out");
      return false;
    }
    delay(WIFI_RETRY_DELAY);
    Serial.print(".");
  }

  Serial.println("\nWiFi connected!");
  printWiFiStatus();
  return true;
}

// ============================================
// Function: Connect to WiFi
// ============================================
bool connectToWiFi(const char* ssid, const char* password) {
  Serial.print("Connecting to WiFi");
  // Keep credentials out of NVS flash writes, disable leftover AP mode, and let
  // reconnectWiFi() own retries instead of racing with background auto-reconnect
  WiFi.persistent(false);
  WiFi.mode(WIFI_STA);
  WiFi.setAutoReconnect(false);
  WiFi.begin(ssid, password);
  return waitForWiFiConnection();
}

// ============================================
// Function: Check WiFi connection status
// ============================================
bool isWiFiConnected() {
  if (WiFi.status() != WL_CONNECTED) {
    Serial.println("WiFi connection lost");
    return false;
  }
  return true;
}

// ============================================
// Function: Reconnect to WiFi
// ============================================
bool reconnectWiFi(const char* ssid, const char* password) {
  Serial.println("Attempting to reconnect to WiFi...");
  // Use the STA driver's reconnect when already configured instead of tearing
  // down and rewriting the WiFi config on every retry.
  if (WiFi.getMode() == WIFI_STA && WiFi.reconnect()) {
    return waitForWiFiConnection();
  }
  return connectToWiFi(ssid, password);
}

// ============================================
// Function: Get WiFi information
// ============================================
void printWiFiStatus() {
  Serial.print("IP Address: ");
  Serial.println(WiFi.localIP());
  Serial.print("Signal Strength (RSSI): ");
  Serial.print(WiFi.RSSI());
  Serial.println(" dBm");
}