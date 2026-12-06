#include "i2c_bus.h"
#include <driver/gpio.h>
#include <soc/soc_caps.h>

namespace {

// The bus each I2C controller (index: TwoWire::getBusNum()) is started on; nullptr if none
I2cBus* activeBus[SOC_I2C_NUM] = {};

// If an always-powered slave (SHT4x / SPS30) was mid-read during an MCU reset,
// it may hold SDA low across reboots. Clock out up to 9 open-drain SCL pulses
// followed by a STOP condition to release the bus before starting the master.
void releaseStuckBus(int sda, int scl) {
  pinMode(sda, INPUT_PULLUP);
  pinMode(scl, INPUT_PULLUP);
  delayMicroseconds(10);
  if (digitalRead(sda) != LOW) {
    return;
  }

  Serial.printf("⚠ I2C: SDA=GPIO%d stuck LOW, clocking SCL=GPIO%d to recover\n", sda, scl);
  pinMode(scl, OUTPUT_OPEN_DRAIN);
  digitalWrite(scl, HIGH);
  delayMicroseconds(5);

  for (int i = 0; i < 9 && digitalRead(sda) == LOW; i++) {
    digitalWrite(scl, LOW);
    delayMicroseconds(5);
    digitalWrite(scl, HIGH);
    delayMicroseconds(5);
  }

  // Generate STOP (SDA low -> high while SCL is high)
  pinMode(sda, OUTPUT_OPEN_DRAIN);
  digitalWrite(sda, LOW);
  delayMicroseconds(5);
  digitalWrite(scl, HIGH);
  delayMicroseconds(5);
  digitalWrite(sda, HIGH);
  delayMicroseconds(5);

  pinMode(sda, INPUT_PULLUP);
  pinMode(scl, INPUT_PULLUP);
}

}  // namespace

I2cBus::I2cBus(TwoWire& wire, int sdaPin, int sclPin, uint32_t frequencyHz)
  : controller(wire), sda(sdaPin), scl(sclPin), frequencyHz(frequencyHz) {
}

bool I2cBus::recover() {
  const uint8_t num = controller.getBusNum();
  if (num >= SOC_I2C_NUM) {
    return false;
  }
  // Clear activeBus only if this bus was active so select() forces end() +
  // stuck-SDA check + begin(); if another bus was active, select() already
  // switches and releases that bus's pull-ups cleanly.
  if (activeBus[num] == this) {
    activeBus[num] = nullptr;
  }
  return select();
}

bool I2cBus::select() {
  const uint8_t num = controller.getBusNum();
  if (num >= SOC_I2C_NUM) {
    return false;
  }
  if (activeBus[num] == this) {
    return true;
  }

  // Release the pins of the bus that used the controller last (if any). end() must
  // succeed: begin() on a controller that is still started keeps the old pins.
  I2cBus* previous = activeBus[num];
  activeBus[num] = nullptr;
  if (!controller.end()) {
    Serial.printf("✗ I2C: could not release the bus on SDA=GPIO%d SCL=GPIO%d\n", sda, scl);
    return false;
  }
  // Keep internal pull-ups enabled on the released bus so its lines stay idle-high
  // while the controller serves another sensor (ESP-IDF 5 i2c_del_master_bus detaches pins).
  if (previous) {
    gpio_pullup_en((gpio_num_t)previous->sdaPin());
    gpio_pullup_en((gpio_num_t)previous->sclPin());
  }
  releaseStuckBus(sda, scl);
  if (!controller.begin(sda, scl, frequencyHz)) {
    Serial.printf("✗ I2C: could not start the bus on SDA=GPIO%d SCL=GPIO%d\n", sda, scl);
    return false;
  }
  activeBus[num] = this;
  return true;
}
