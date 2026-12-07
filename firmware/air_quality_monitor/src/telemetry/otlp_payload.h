#ifndef OTLP_PAYLOAD_H
#define OTLP_PAYLOAD_H

#include <cmath>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <type_traits>
#include "../sensors/sensor_interface.h"

// ============================================
// OTLP/HTTP JSON payload for a batch of gauge metrics
// ============================================
// Header-only, zero-DOM streaming JSON builder free of Arduino types, so the
// same code runs in host tests (std::string) and on ESP32 (Arduino String).
// Writes directly into the caller's pre-reserved output buffer in a single
// pass without heap-allocating an intermediate JSON document tree.

namespace otlp_detail {

template <typename T, typename = void>
struct HasArduinoConcat : std::false_type {};

template <typename T>
struct HasArduinoConcat<
    T,
    std::void_t<decltype(std::declval<T&>().concat((const char*)nullptr, (unsigned int)0))>>
    : std::true_type {};

template <typename TOutput>
inline bool appendBytes(TOutput& out, const char* data, size_t len) {
  if (len == 0) return true;
  if constexpr (HasArduinoConcat<TOutput>::value) {
    return out.concat(data, (unsigned int)len) != 0;
  } else {
    out.append(data, len);
    return true;
  }
}

template <typename TOutput, size_t N>
inline bool appendLit(TOutput& out, const char (&lit)[N]) {
  return appendBytes(out, lit, N - 1);
}

inline size_t formatU64(char* dst, uint64_t v) {
  char rev[24];
  size_t n = 0;
  do {
    rev[n++] = (char)('0' + (v % 10ULL));
    v /= 10ULL;
  } while (v != 0ULL);
  for (size_t i = 0; i < n; ++i) {
    dst[i] = rev[n - 1 - i];
  }
  return n;
}

// Appends a JSON string literal (including surrounding quotes) with RFC 8259 escaping.
// Runs of plain characters are copied in bulk.
template <typename TOutput>
inline bool appendJsonString(TOutput& out, const char* s) {
  if (!s) s = "";
  if (!appendBytes(out, "\"", 1)) return false;

  const char* runStart = s;
  for (const char* p = s; *p != '\0'; ++p) {
    const unsigned char c = (unsigned char)*p;
    if (c >= 0x20 && c != '"' && c != '\\') {
      continue;
    }
    if (p > runStart && !appendBytes(out, runStart, (size_t)(p - runStart))) {
      return false;
    }
    char esc[6];
    size_t escLen = 2;
    esc[0] = '\\';
    switch (c) {
      case '"':  esc[1] = '"';  break;
      case '\\': esc[1] = '\\'; break;
      case '\b': esc[1] = 'b';  break;
      case '\f': esc[1] = 'f';  break;
      case '\n': esc[1] = 'n';  break;
      case '\r': esc[1] = 'r';  break;
      case '\t': esc[1] = 't';  break;
      default: {
        static const char kHexDigits[] = "0123456789abcdef";
        esc[1] = 'u';
        esc[2] = '0';
        esc[3] = '0';
        esc[4] = kHexDigits[(c >> 4) & 0x0F];
        esc[5] = kHexDigits[c & 0x0F];
        escLen = 6;
        break;
      }
    }
    if (!appendBytes(out, esc, escLen)) return false;
    runStart = p + 1;
  }

  const size_t tail = strlen(runStart);
  if (tail > 0 && !appendBytes(out, runStart, tail)) return false;
  return appendBytes(out, "\"", 1);
}

// Appends a finite metric value as a compact JSON number without emitting "-0".
// Exact small integers (e.g. heap_free, wifi_rssi, case_fan_speed, status) skip snprintf.
template <typename TOutput>
inline bool appendFloat(TOutput& out, float raw) {
  if (raw == 0.0f) {
    return appendBytes(out, "0", 1);
  }
  if (raw >= -9999999.0f && raw <= 9999999.0f) {
    float truncated = std::trunc(raw);
    if (truncated == raw) {
      char buf[16];
      size_t pos = 0;
      uint64_t mag;
      if (raw < 0.0f) {
        buf[pos++] = '-';
        mag = (uint64_t)(-truncated);
      } else {
        mag = (uint64_t)truncated;
      }
      pos += formatU64(buf + pos, mag);
      return appendBytes(out, buf, pos);
    }
  }
  char numBuf[32];
  int n = snprintf(numBuf, sizeof(numBuf), "%.7g", (double)raw);
  if (n <= 0 || (size_t)n >= sizeof(numBuf)) {
    return false;
  }
  return appendBytes(out, numBuf, (size_t)n);
}

// Small fixed stack buffer for pre-formatting the per-datapoint attributes block
// once per packet instead of once per metric.
struct StackBuf {
  char data[256];
  size_t len = 0;
  bool overflow = false;

  bool append(const char* src, size_t n) {
    if (overflow || len + n > sizeof(data)) {
      overflow = true;
      return false;
    }
    memcpy(data + len, src, n);
    len += n;
    return true;
  }
};

inline bool appendBytes(StackBuf& out, const char* data, size_t len) {
  return out.append(data, len);
}

template <typename TOutput>
inline bool appendDatapointAttrs(TOutput& out, const char* location, const char* deviceId) {
  bool ok = appendLit(out, ",\"gauge\":{\"dataPoints\":[{\"attributes\":[");
  bool firstAttr = true;
  if (ok && location) {
    ok = appendLit(out, "{\"key\":\"location\",\"value\":{\"stringValue\":") &&
         appendJsonString(out, location) &&
         appendLit(out, "}}");
    firstAttr = false;
  }
  if (ok && deviceId) {
    if (!firstAttr) ok = appendBytes(out, ",", 1);
    ok = ok &&
         appendLit(out, "{\"key\":\"device_id\",\"value\":{\"stringValue\":") &&
         appendJsonString(out, deviceId) &&
         appendLit(out, "}}");
  }
  return ok && appendLit(out, "],\"asDouble\":");
}

}  // namespace otlp_detail

// Entries flagged invalid are left out. location and deviceId may be nullptr.
// Anything already in out is replaced.
// Returns the payload size in bytes, or 0 if it could not be built (out of memory).
template <typename TOutput>
size_t writeOtlpMetricsJson(TOutput& out, const MetricEntry* metrics, uint8_t count,
                            const char* location, const char* deviceId, uint64_t timeUnixNano) {
  using namespace otlp_detail;

  static const char HEADER[] =
      "{\"resourceMetrics\":[{\"resource\":{\"attributes\":["
      "{\"key\":\"service.name\",\"value\":{\"stringValue\":\"air-quality-monitor\"}},"
      "{\"key\":\"service.version\",\"value\":{\"stringValue\":\"1.0.0\"}}"
      "]},\"scopeMetrics\":[{\"scope\":{\"name\":\"home-sensors\",\"version\":\"1.0.0\"},"
      "\"metrics\":[";
  static const char FOOTER[] = "]}]}]}";
  static const char SUFFIX_PREFIX[] = ",\"timeUnixNano\":\"";
  static const char SUFFIX_END[] = "\"}]}}";

  // Pre-format the repeated datapoint attributes prefix and timestamp suffix once.
  StackBuf dpPrefix;
  const bool useCachedPrefix = appendDatapointAttrs(dpPrefix, location, deviceId);

  char dpSuffix[48];
  size_t dpSuffixLen = 0;
  memcpy(dpSuffix, SUFFIX_PREFIX, sizeof(SUFFIX_PREFIX) - 1);
  dpSuffixLen += sizeof(SUFFIX_PREFIX) - 1;
  dpSuffixLen += formatU64(dpSuffix + dpSuffixLen, timeUnixNano);
  memcpy(dpSuffix + dpSuffixLen, SUFFIX_END, sizeof(SUFFIX_END) - 1);
  dpSuffixLen += sizeof(SUFFIX_END) - 1;

  // Estimate output size so unreserved callers allocate once (pre-reserved callers keep capacity).
  const size_t perMetricEst = (useCachedPrefix ? dpPrefix.len : 160U) + dpSuffixLen + 140U;
  const size_t estimated = (sizeof(HEADER) - 1) + (sizeof(FOOTER) - 1) + (size_t)count * perMetricEst;

  out.clear();
  out.reserve(estimated);

  if (!appendBytes(out, HEADER, sizeof(HEADER) - 1)) {
    out.clear();
    return 0;
  }

  bool firstMetric = true;
  if (metrics) {
    for (uint8_t i = 0; i < count; i++) {
      if (!metrics[i].valid || !std::isfinite(metrics[i].value)) continue;

      bool ok = true;
      if (!firstMetric) {
        ok = appendBytes(out, ",", 1);
      }
      firstMetric = false;

      ok = ok &&
           appendLit(out, "{\"name\":") &&
           appendJsonString(out, metrics[i].name) &&
           appendLit(out, ",\"description\":") &&
           appendJsonString(out, metrics[i].description) &&
           appendLit(out, ",\"unit\":") &&
           appendJsonString(out, metrics[i].unit);

      if (ok) {
        ok = useCachedPrefix ? appendBytes(out, dpPrefix.data, dpPrefix.len)
                             : appendDatapointAttrs(out, location, deviceId);
      }

      ok = ok &&
           appendFloat(out, metrics[i].value) &&
           appendBytes(out, dpSuffix, dpSuffixLen);

      if (!ok) {
        out.clear();
        return 0;
      }
    }
  }

  if (!appendBytes(out, FOOTER, sizeof(FOOTER) - 1)) {
    out.clear();
    return 0;
  }

  return out.length();
}

#endif
