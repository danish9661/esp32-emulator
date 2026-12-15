// ESP32-S31 PSRAM stimulus (FIXEDBIN): IDF esp_psram probe + pattern test.
// Boot with the coreboard1 board preset (16 MiB MR2-mode PSRAM die,
// esp32s31/src/soc.rs BoardInputs::function_coreboard_1). CONFIG_SPIRAM=y
// (octal) makes the bootloader init the die at boot; app_main prints the
// size the IDF driver recorded, tries esp_psram_init() if still 0, and
// write/read-verifies the first and last words of the PSRAM window.
#include <inttypes.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "esp_err.h"
#include "esp_psram.h"

// PSRAM virtual window base (soc/esp32s31/include/soc/ext_mem_defs.h:
// SOC_IRAM_PSRAM_ADDRESS_LOW). IDF v6.1 esp_psram.h has no get_start();
// esp_psram_get_size() is the probe this fixture prints.
#define PSRAM_START ((void *)0x50000000u)

void app_main(void)
{
    size_t size = esp_psram_get_size();
    void *start = PSRAM_START;
    printf("PSRAM_PROBE size=%zu start=%p\n", size, start);
    fflush(stdout);

    if (size == 0) {
        esp_err_t err = esp_psram_init();
        size = esp_psram_get_size();
        start = PSRAM_START;
        printf("PSRAM_INIT err=0x%" PRIx32 " size=%zu start=%p\n", (uint32_t)err, size, start);
        fflush(stdout);
    }

    bool ok = false;
    if (size >= 8 && start != NULL) {
        volatile uint32_t *base = (volatile uint32_t *)start;
        volatile uint32_t *last = (volatile uint32_t *)((uint8_t *)start + size - 4);
        base[0] = 0xdead0001u;
        base[1] = 0xbeef0002u;
        *last = 0xcafe0003u;
        uint32_t v0 = base[0], v1 = base[1], vl = *last;
        printf("PSRAM_RW v0=0x%08" PRIx32 " v1=0x%08" PRIx32 " vlast=0x%08" PRIx32 "\n", v0, v1, vl);
        ok = (v0 == 0xdead0001u && v1 == 0xbeef0002u && vl == 0xcafe0003u);
        printf("PSRAM_FOUND size=%zu mib=%zu %s\n", size, size >> 20, ok ? "OK" : "RW_BAD");
    } else {
        printf("PSRAM_NOTFOUND size=%zu\n", size);
    }
    printf(ok ? "PSRAM_DONE\n" : "PSRAM_BAD\n");
    fflush(stdout);
    for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
}
