#ifndef WIFI_MANAGER_H
#define WIFI_MANAGER_H

#include <WiFi.h>

// ============================================
// Function: Connect to WiFi
// ============================================
bool connectToWiFi(const char* ssid, const char* password);

// ============================================
// Function: Check WiFi connection status
// ============================================
bool isWiFiConnected();

// ============================================
// Function: Reconnect to WiFi
// ============================================
bool reconnectWiFi(const char* ssid, const char* password);

// ============================================
// Function: Get WiFi information
// ============================================
void printWiFiStatus();

#endif