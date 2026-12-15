// ESP32-S31 temperature stimulus (FIXEDBIN #4): TSENS raw readback +
// guest-side conversion, then the IDF temperature-sensor driver path.
// Bare decode mirrors the engine model (esp32s31/src/analog_sensors.rs
// TsensS31, IDF v6.1 tsens_reg.h): TSENS base 0x20818000, CTRL +0x00
// (TSENS_OUT [7:0] RO, TSENS_READY bit8 RO, INT_EN bit12, POWER_UP bit22,
// CLK_DIV [21:14] default 6), INT_RAW +0x08 bit0, WAKEUP_CTRL +0x24.
// Transfer (IDF v6.1 hal/esp32s31/temperature_sensor_ll.h:37-39, identical
// factors): celsius = 0.4386*raw - 27.88*offset - 20.52; the bare decode
// uses offset 0 and prints millidegrees with integer math.
// Engine READY asserts only when POWER_UP is set AND a host temperature
// was seeded through the temp seam (SocBus::temp_set; wasm bridge
// esp32sim_bridge_temp_set, no native-CLI flag): unseeded reads raw=0,
// ready=0 — printed verbatim either way. The IDF driver section is
// __has_include + CONFIG guarded; verify-first against the v6.1 tree
// (SOC_TEMP_SENSOR_SUPPORTED=1 in soc/esp32s31 soc_caps.h:53) — the bare
// decode remains authoritative either way.
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "sdkconfig.h"

#if defined(CONFIG_SOC_TEMP_SENSOR_SUPPORTED) && CONFIG_SOC_TEMP_SENSOR_SUPPORTED && __has_include("driver/temperature_sensor.h")
#include "driver/temperature_sensor.h"
#define HAVE_IDF_TSENS 1
#endif

static volatile uint32_t *const TSENS = (volatile uint32_t *)0x20818000u;
#define R(off) TSENS[(off) / 4]

void app_main(void)
{
    printf("TEMP_BOOT\n");
    printf("TEMP_CTRL_INIT=0x%08" PRIx32 " INT_RAW_INIT=0x%08" PRIx32 " WAKEUP_INIT=0x%08" PRIx32 "\n",
           R(0x00), R(0x08), R(0x24));
    fflush(stdout);

    // Power up: CLK_DIV 6 (reset default), INT_EN, POWER_UP.
    R(0x00) = (6u << 14) | (1u << 12) | (1u << 22);
    uint32_t ctrl = 0;
    int polls = 0;
    for (polls = 1; polls <= 1000; polls++) {
        ctrl = R(0x00);
        if (ctrl & (1u << 8)) {
            break;
        }
    }
    uint32_t raw = ctrl & 0xffu;
    uint32_t ready = (ctrl >> 8) & 1u;
    // celsius = 0.4386*raw - 20.52 (offset 0), in millidegrees.
    int32_t milli = (int32_t)(((int64_t)raw * 4386 - 205200) / 10);
    printf("TEMP_RAW raw=%" PRIu32 " ready=%" PRIu32 " ctrl=0x%08" PRIx32 " polls=%d\n",
           raw, ready, ctrl, polls);
    printf("TEMP_C milli=%" PRId32 "\n", milli);
    printf("TEMP_INT_RAW=0x%08" PRIx32 " WAKEUP_CTRL=0x%08" PRIx32 "\n", R(0x08), R(0x24));
    fflush(stdout);

#ifdef HAVE_IDF_TSENS
    temperature_sensor_config_t cfg = TEMPERATURE_SENSOR_CONFIG_DEFAULT(-40, 125);
    temperature_sensor_handle_t tsens = NULL;
    esp_err_t err = temperature_sensor_install(&cfg, &tsens);
    printf("TEMP_IDF_INSTALL err=0x%" PRIx32 "\n", (uint32_t)err);
    fflush(stdout);
    if (err == ESP_OK) {
        err = temperature_sensor_enable(tsens);
        printf("TEMP_IDF_ENABLE err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
        if (err == ESP_OK) {
            for (int i = 0; i < 2; i++) {
                float celsius = 0.0f;
                esp_err_t gerr = temperature_sensor_get_celsius(tsens, &celsius);
                printf("TEMP_IDF i=%d err=0x%" PRIx32 " milli=%d\n",
                       i, (uint32_t)gerr, (int)(celsius * 1000.0f));
                fflush(stdout);
            }
        }
        esp_err_t derr = temperature_sensor_disable(tsens);
        printf("TEMP_IDF_DISABLE err=0x%" PRIx32 "\n", (uint32_t)derr);
        derr = temperature_sensor_uninstall(tsens);
        printf("TEMP_IDF_UNINSTALL err=0x%" PRIx32 "\n", (uint32_t)derr);
        fflush(stdout);
    }
#else
    printf("TEMP_IDF_SKIPPED not_supported\n");
    fflush(stdout);
#endif

    printf("TEMP_DONE\n");
    fflush(stdout);
    for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
}
