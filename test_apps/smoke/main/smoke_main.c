/*
 * Minimal esp32sim boot-smoke firmware.
 *
 * The automated release smoke (tools/smoke-boot.sh) boots the *committed* hello_world images in
 * web/wasm/fw/public and esp32s31/firmware; this app is for when you want to build and boot your
 * own tiny IDF application. It prints one stable marker line and then a short heartbeat, so a
 * successful boot is unambiguous in the emulator's UART/USB console.
 *
 * SPDX-License-Identifier: CC0-1.0 (matches the upstream IDF hello_world sample this derives from)
 */

#include <stdio.h>
#include "sdkconfig.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "esp_chip_info.h"

void app_main(void)
{
    esp_chip_info_t chip_info;
    esp_chip_info(&chip_info);

    /* tools/smoke-boot.sh and CI grep for this marker. */
    printf("ESP32SIM_SMOKE_OK target=%s cores=%d revision=%d\n",
           CONFIG_IDF_TARGET, chip_info.cores, chip_info.revision);

    unsigned beat = 0;
    while (1) {
        printf("smoke heartbeat %u\n", beat++);
        vTaskDelay(pdMS_TO_TICKS(1000));
    }
}
