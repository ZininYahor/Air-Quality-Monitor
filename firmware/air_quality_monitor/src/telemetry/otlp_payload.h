#ifndef OTLP_PAYLOAD_H
#define OTLP_PAYLOAD_H

#include <ArduinoJson.h>
#include <cmath>
#include <stdint.h>
#include <stdio.h>
#include "../sensors/sensor_interface.h"

// ============================================
// OTLP/HTTP JSON payload for a batch of gauge metrics
// ============================================
// Header-only and free of Arduino types, so the same code runs in a test on a
// computer, where its output is compared with a stored payload (see firmware/test/).
// TOutput is a string type ArduinoJson can write to: Arduino String on the device,
// std::string in the test.
//

// Appends ArduinoJson's output to a string whose memory is already reserved.
// (ArduinoJson's own writer for Arduino String first releases the string's memory,
// which would undo the reserve() and make the string grow piece by piece.)
template <typename TString>
class OtlpStringAppender {
public:
  explicit OtlpStringAppender(TString& string) : target(string) {}

  size_t write(uint8_t c) {
    target += (char)c;
    return 1;
  }

  size_t write(const uint8_t* data, size_t length) {
    for (size_t i = 0; i < length; i++) {
      target += (char)data[i];
    }
    return length;
  }

private:
  TString& target;
};

// Entries flagged invalid are left out. location and deviceId may be nullptr.
// Anything already in out is replaced.
// Returns the payload size in bytes, or 0 if it could not be built (out of memory).
template <typename TOutput>
size_t writeOtlpMetricsJson(TOutput& out, const MetricEntry* metrics, uint8_t count,
                            const char* location, const char* deviceId, uint64_t timeUnixNano) {
  JsonDocument doc;

  // Resource attributes
  JsonArray resourceMetrics = doc["resourceMetrics"].to<JsonArray>();
  JsonObject rm = resourceMetrics.add<JsonObject>();

  JsonObject resource = rm["resource"].to<JsonObject>();
  JsonArray attributes = resource["attributes"].to<JsonArray>();

  JsonObject serviceName = attributes.add<JsonObject>();
  serviceName["key"] = "service.name";
  JsonObject serviceNameValue = serviceName["value"].to<JsonObject>();
  serviceNameValue["stringValue"] = "air-quality-monitor";

  JsonObject serviceVersion = attributes.add<JsonObject>();
  serviceVersion["key"] = "service.version";
  JsonObject serviceVersionValue = serviceVersion["value"].to<JsonObject>();
  serviceVersionValue["stringValue"] = "1.0.0";

  // Scope metrics
  JsonArray scopeMetrics = rm["scopeMetrics"].to<JsonArray>();
  JsonObject sm = scopeMetrics.add<JsonObject>();

  JsonObject scope = sm["scope"].to<JsonObject>();
  scope["name"] = "home-sensors";
  scope["version"] = "1.0.0";

  // Metrics array - add all metrics here
  JsonArray metricsArray = sm["metrics"].to<JsonArray>();

  // OTLP JSON carries 64-bit integers as strings
  char timeStr[32];
  snprintf(timeStr, sizeof(timeStr), "%llu", (unsigned long long)timeUnixNano);

  // Add each metric to the array (skip invalid or non-finite values: OTLP JSON
  // forbids NaN/Inf, and ArduinoJson would serialize them as null)
  for (uint8_t i = 0; i < count; i++) {
    if (!metrics[i].valid || !std::isfinite(metrics[i].value)) continue;

    JsonObject metricObj = metricsArray.add<JsonObject>();
    metricObj["name"] = metrics[i].name;
    metricObj["description"] = metrics[i].description;
    metricObj["unit"] = metrics[i].unit;

    // Data points
    JsonObject gauge = metricObj["gauge"].to<JsonObject>();
    JsonArray dataPoints = gauge["dataPoints"].to<JsonArray>();
    JsonObject dp = dataPoints.add<JsonObject>();

    // Attributes (location, device_id)
    JsonArray dpAttributes = dp["attributes"].to<JsonArray>();

    if (location) {
      JsonObject locAttr = dpAttributes.add<JsonObject>();
      locAttr["key"] = "location";
      JsonObject locValue = locAttr["value"].to<JsonObject>();
      locValue["stringValue"] = location;
    }

    if (deviceId) {
      JsonObject devAttr = dpAttributes.add<JsonObject>();
      devAttr["key"] = "device_id";
      JsonObject devValue = devAttr["value"].to<JsonObject>();
      devValue["stringValue"] = deviceId;
    }

    // Value and timestamp
    dp["asDouble"] = (double)metrics[i].value;
    dp["timeUnixNano"] = timeStr;
  }

  if (doc.overflowed()) {
    return 0;  // The document ran out of memory: something is missing from it
  }

  // Allocate the output once instead of growing it piece by piece
  size_t expected = measureJson(doc);
  out.clear();
  out.reserve(expected + 1);
  OtlpStringAppender<TOutput> appender(out);
  serializeJson(doc, appender);

  return out.length() == expected ? expected : 0;
}

#endif
