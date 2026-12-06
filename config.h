#ifndef CONFIG_H
#define CONFIG_H

#include <stddef.h>
#include <stdint.h>

// ============================================
// WiFi Settings
// ============================================
extern const char* WIFI_SSID;
extern const char* WIFI_PASSWORD;

// ============================================
// I2C Pin Configuration
// ============================================
// Each sensor has its own I2C bus (pair of pins). The SHT4x bus uses the Wire
// controller, the SPS30 bus uses SPS30_WIRE. When both buses use the same controller,
// the firmware moves it to a sensor's pins before each use (see i2c_bus.h).
// The SPS30 bus runs on the chip's internal pull-ups (the SHT4x breakout has its own).
// The SPS30 datasheet recommends external pull-ups (e.g. 10 kOhm): add them if it reports I2C errors.
// On this board they go to 3.3 V, not to the sensor's 5 V supply as drawn in the datasheet.
// Wiring diagram for the XIAO ESP32-C6 (both sensors and the case fan): docs/wiring.svg
#if defined(ARDUINO_XIAO_ESP32C6)

// Seeed XIAO ESP32-C6. Both buses share Wire: it is the chip's only I2C controller
// that works on any pins (Wire1 is the LP I2C, fixed to GPIO6/GPIO7).
// GPIO14 is the antenna switch on this board and must not be used for I2C.
#define SHT4X_SDA 22  // D4
#define SHT4X_SCL 23  // D5
#define SPS30_SDA 20  // D9
#define SPS30_SCL 18  // D10
#define SPS30_WIRE Wire

#elif defined(ARDUINO_ESP32_DEV)

// ESP32 Dev Module: one controller per bus
#define SHT4X_SDA 27
#define SHT4X_SCL 14
#define SPS30_SDA 21
#define SPS30_SCL 22
#define SPS30_WIRE Wire1

#else
#error "Unknown board: add its I2C pin map to config.h"
#endif

// Bus speed for every I2C bus. The SPS30 supports standard mode only (max 100 kbit/s).
constexpr unsigned long I2C_FREQUENCY_HZ = 100000;

// ============================================
// Case Fan
// ============================================
// Noctua 40 mm 5 V fan with a 4-pin PWM connector (see docs/wiring.svg). Signals as in
// the Noctua PWM specifications white paper: the GPIO drives the PWM input directly,
// and the open-collector tachometer output is pulled up to 3.3 V by the GPIO's own
// pull-up, never to the fan's 5 V.
// Only the XIAO ESP32-C6 has a fan wired. Without CASE_FAN_PWM_PIN the fan code is left out.
#if defined(ARDUINO_XIAO_ESP32C6)
#define CASE_FAN_PWM_PIN 2    // D2, to the fan's blue wire (PWM input)
#define CASE_FAN_TACH_PIN 21  // D3, to the fan's green wire (tachometer output)
#endif

// Fixed PWM duty, 0-100 %. 20 % is where Noctua specifies a fan's minimum speed (white
// paper p. 7; below 20 % the Intel spec leaves the behaviour undefined, and most Noctua
// fans stop at 0 %). There is no speed regulation: the measured speed is reported as
// case_fan_speed, and this constant is how to change the speed.
constexpr unsigned long CASE_FAN_DUTY_PERCENT = 60;
static_assert(CASE_FAN_DUTY_PERCENT <= 100, "CASE_FAN_DUTY_PERCENT is a percentage");

// ============================================
// Grafana Settings
// ============================================
extern const char* GRAFANA_ENDPOINT;
extern const char* GRAFANA_USERNAME;
extern const char* GRAFANA_PASSWORD;
extern const char* GRAFANA_LOCATION;
extern const char* GRAFANA_DEVICE_ID;

// Set to 1 only as a temporary escape hatch if the Grafana root CA changes
// (skips TLS certificate validation)
#define GRAFANA_TLS_INSECURE 0

// Give up on a TLS handshake after this many seconds
constexpr unsigned long GRAFANA_TLS_HANDSHAKE_TIMEOUT_S = 15;
// Explicit TCP connect and HTTP read timeouts (ms); the backend's 3 s D1 budget
// is sized for this 5 s response wait.
constexpr int32_t GRAFANA_HTTP_CONNECT_TIMEOUT_MS = 5000;
constexpr uint16_t GRAFANA_HTTP_TIMEOUT_MS = 5000;
// Pre-allocated JSON payload buffer size (typical 17-metric batch is ~4.8 KB)
constexpr size_t GRAFANA_PAYLOAD_RESERVE_BYTES = 6000;

// ============================================
// Time Intervals (in milliseconds)
// ============================================
constexpr unsigned long SEND_INTERVAL = 50000;  // Send data every 50 seconds
constexpr unsigned long WIFI_RETRY_DELAY = 500; // Delay between WiFi connection attempts
constexpr unsigned long WIFI_CONNECT_TIMEOUT = 20000;   // Give up connecting to WiFi after 20 seconds

// ============================================
// Recovery (times in milliseconds)
// ============================================
// A sensor is marked not ready after this many failed reads in a row
constexpr unsigned long SENSOR_MAX_FAILED_READS = 3;
// Sensors that are not ready (missing at boot, or dropped out later) are re-initialized this often
constexpr unsigned long SENSOR_REINIT_INTERVAL = 60000;
// Last resort: restart the board after this long without any HTTP answer from the server
// (no connection, TLS failure, timeout, or nothing sent), when the board's own network
// stack may be stuck. Any answer, an error status included, starts the time again: a
// restart does not fix the server (rules in send_restart_rule.h)...
constexpr unsigned long NO_SEND_RESTART_TIMEOUT = 30UL * 60UL * 1000UL;
// ...or without any working sensor (a restart also re-initializes the I2C buses)
constexpr unsigned long NO_SENSOR_RESTART_TIMEOUT = 10UL * 60UL * 1000UL;
// Backstop: restart after this long without a send the server accepted (HTTP 2xx), even
// though it keeps answering. It is the way out of a fault on the board that makes the
// server reject every request; a server outage costs at most one restart per period.
constexpr unsigned long NO_ACCEPTED_SEND_RESTART_TIMEOUT = 24UL * 60UL * 60UL * 1000UL;
static_assert(NO_ACCEPTED_SEND_RESTART_TIMEOUT > NO_SEND_RESTART_TIMEOUT,
              "The backstop must be longer than the no-answer timeout, or it would replace it");
static_assert(NO_ACCEPTED_SEND_RESTART_TIMEOUT < (1UL << 31),
              "NO_ACCEPTED_SEND_RESTART_TIMEOUT must stay well under the millis() wrap (49.7 days)");
// Hardware watchdog: reset if one pass of loop() takes longer than this.
// Must stay well above SEND_INTERVAL plus the network timeouts of one send.
constexpr unsigned long WATCHDOG_TIMEOUT = 180000;

// USB serial log, on boards whose Serial is the chip's own USB port (XIAO ESP32-C6):
// how long one attempt to queue log text waits for the computer to read it. The ESP32
// core makes up to 20 attempts per write, so one Serial write blocks for at most
// 20 times this. With the core's default of 100 ms, a serial monitor that was opened
// and then closed with the cable still plugged in made every write block for 2 s, and
// one pass of loop() could outlast WATCHDOG_TIMEOUT. Not 0: a monitor that is reading
// would then lose text whenever the core's 256-byte queue is full.
constexpr unsigned long SERIAL_TX_TIMEOUT_MS = 1;

// ============================================
// SPS30
// ============================================
// Readings are skipped for this long after the measurement starts
// (datasheet start-up time: up to 30 s at low particle concentrations)
constexpr unsigned long SPS30_WARMUP_MS = 30000;

// Fan cleaning, counted in seconds of SPS30 measurement time. The count is kept in NVS
// so it survives power cycles (the sensor's own weekly counter restarts whenever the
// sensor loses power). The saved value is rounded up and runs ahead of the real one,
// so a power cut can only make the next cleaning come earlier. Rare exception: a cut
// during the 10 s cleaning counts it as done; the worst gap is then twice the interval.
constexpr unsigned long SPS30_CLEAN_INTERVAL_S = 302400;    // 3.5 days
constexpr unsigned long SPS30_MEASURED_SAVE_STEP_S = 600;   // Write to NVS at most every 10 minutes
constexpr unsigned long SPS30_MEASURED_SAVE_LEAD_S = 240;   // The saved value runs this far ahead
constexpr unsigned long SPS30_CLEAN_RETRY_S = 1800;         // Wait after a failed cleaning command

// The lead has to cover the longest possible gap between two tick() calls. The watchdog
// bounds one pass of loop(); a gap can span the wait of one pass and the work of the next.
static_assert(SPS30_MEASURED_SAVE_LEAD_S * 1000UL > WATCHDOG_TIMEOUT + SEND_INTERVAL,
              "SPS30_MEASURED_SAVE_LEAD_S must exceed WATCHDOG_TIMEOUT + SEND_INTERVAL");

#endif
