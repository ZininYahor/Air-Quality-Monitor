#ifndef CASE_FAN_H
#define CASE_FAN_H

#include "../config/config.h"

// The fan is only wired on boards whose config.h defines its pins
#ifdef CASE_FAN_PWM_PIN

#include <Arduino.h>
#include <driver/pulse_cnt.h>
#include "sensor_interface.h"
#include "case_fan_speed.h"

#define CASE_FAN_METRIC_COUNT 1

// ============================================
// Case Fan - fixed PWM speed, measured speed as a metric
// ============================================
// Noctua 4-pin PWM fan. The speed is set once (CASE_FAN_DUTY_PERCENT) and not
// regulated. The tachometer pulses are counted in hardware (PCNT), and each reading
// reports the average speed since the previous one.
class CaseFan : public ISensor {
private:
  uint8_t pwmPin;
  uint8_t tachPin;
  uint32_t dutyPercent;
  const char* sensorName;

  bool pwmRunning;
  pcnt_unit_handle_t tachUnit;
  pcnt_channel_handle_t tachChannel;
  bool tachEnabled;
  bool tachRunning;
  CaseFanSpeedWindow window;

  bool configureTach();
  bool startTach();
  void stopTach();

public:
  CaseFan(uint8_t pwmPin, uint8_t tachPin, uint32_t dutyPercent, const char* name = "CaseFan");

  // Start the PWM output at the configured duty. Without a PWM signal the fan runs at
  // full speed, so setup() calls this first. Prints nothing (Serial is not started
  // yet then). Safe to call again: it does nothing once the PWM runs.
  bool startPwm();

  // ============================================
  // ISensor Interface Implementation
  // ============================================

  // Start the PWM output and the tachometer counter. Safe to call again: only the
  // parts that are not running yet are set up.
  bool begin() override;

  const char* getName() const override;
  uint8_t getMetricCount() const override;

  // case_fan_speed in rpm, averaged since the previous reading. Flagged invalid when
  // that window is shorter than CASE_FAN_MIN_WINDOW_MS (the first reading after begin()).
  uint8_t readMetrics(MetricEntry* metrics, uint8_t maxMetrics) override;

  // True once both the PWM output and the tachometer counter run
  bool isReady() const override;
};

#endif
#endif
