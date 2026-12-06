#include "i2c_bus.h"
#include <driver/gpio.h>
#include <soc/soc_caps.h>

namespace {

// The bus each I2C controller (index: TwoWire::getBusNum()) is started on; nullptr if none
I2cBus* activeBus[SOC_I2C_NUM] = {};

}  // namespace

I2cBus::I2cBus(TwoWire& wire, int sdaPin, int sclPin, uint32_t frequencyHz)
  : controller(wire), sda(sdaPin), scl(sclPin), frequencyHz(frequencyHz) {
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
  if (!controller.begin(sda, scl, frequencyHz)) {
    Serial.printf("✗ I2C: could not start the bus on SDA=GPIO%d SCL=GPIO%d\n", sda, scl);
    return false;
  }
  activeBus[num] = this;
  return true;
}
