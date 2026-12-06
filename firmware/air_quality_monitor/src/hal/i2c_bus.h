#ifndef I2C_BUS_H
#define I2C_BUS_H

#include <Arduino.h>
#include <Wire.h>

// ============================================
// One I2C bus: a pair of pins driven by an I2C controller (a TwoWire object).
// Several buses can share one controller. select() moves the controller to this
// bus's pins when another bus used it last: end() releases the old pins and
// begin() takes the new ones. The released pins keep the internal pull-ups that
// begin() turned on, so a bus stays pulled up while the controller serves another.
// The ESP32-C6 needs this for two buses: Wire is its only I2C controller that
// works on any pins (Wire1 is the LP I2C, fixed to GPIO6/GPIO7).
// Not thread-safe: the sensors are only used from loop().
// ============================================
class I2cBus {
public:
  I2cBus(TwoWire& wire, int sdaPin, int sclPin, uint32_t frequencyHz);

  // Make this bus the active one on its controller (starts the controller the first time).
  // Call before every use. Returns false if the controller could not be started on these pins.
  bool select();

  // Force-reset the controller on this bus and clock out any stuck-SDA slave
  // before restarting. Call during sensor initialization / fault recovery.
  bool recover();

  TwoWire& wire() { return controller; }
  int sdaPin() const { return sda; }
  int sclPin() const { return scl; }

private:
  TwoWire& controller;
  const int sda;
  const int scl;
  const uint32_t frequencyHz;
};

#endif
