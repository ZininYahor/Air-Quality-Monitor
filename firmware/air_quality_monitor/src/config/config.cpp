#include "config.h"
#include "../../secrets.h"

// Wi-Fi Settings
const char* WIFI_SSID = SECRET_WIFI_SSID;
const char* WIFI_PASSWORD = SECRET_WIFI_PASSWORD;

// Grafana Settings
// Before the switch to the Worker the sensor posted straight to Grafana Cloud:
//   "prometheus-prod-01-eu-west-0.grafana.net"
const char* GRAFANA_ENDPOINT = "aqm-worker.yahor-zinin-f2e.workers.dev";
const char* GRAFANA_USERNAME = SECRET_GRAFANA_USERNAME;
const char* GRAFANA_PASSWORD = SECRET_GRAFANA_PASSWORD;
const char* GRAFANA_LOCATION = "living_room";
const char* GRAFANA_DEVICE_ID = "sensor-001";
