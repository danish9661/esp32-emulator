/*
 * SPDX-FileCopyrightText: 2025 Espressif Systems (Shanghai) CO LTD
 *
 * SPDX-License-Identifier: Apache-2.0
 *
 * Adapted from ESP-IDF examples/system/ulp/lp_core/lp_timer_interrupt
 * for the esp32sim LP-core S31 FIXEDBIN fixture (ESP-IDF v6.1 pin
 * fff9895c): the HP main prints LP5_BOOT_S31, the example's loaded
 * banner, then each new shared-RAM timer interrupt count exactly once
 * (strictly increasing), and LP5_DONE_S31 once the count reaches 6
 * (printing continues).
 */
#include <stdio.h>
#include <inttypes.h>
#include "esp_err.h"
#include "lp_core_main.h"
#include "ulp_lp_core.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

extern const uint8_t lp_core_main_bin_start[] asm("_binary_lp_core_main_bin_start");
extern const uint8_t lp_core_main_bin_end[]   asm("_binary_lp_core_main_bin_end");

static void lp_core_init(void)
{
    ulp_lp_core_cfg_t cfg = {
        .wakeup_source = ULP_LP_CORE_WAKEUP_SOURCE_HP_CPU,
    };
    ESP_ERROR_CHECK(ulp_lp_core_load_binary(lp_core_main_bin_start, (lp_core_main_bin_end - lp_core_main_bin_start)));
    ESP_ERROR_CHECK(ulp_lp_core_run(&cfg));
    vTaskDelay(pdMS_TO_TICKS(100));
    printf("LP core loaded with firmware and running successfully\n");
    fflush(stdout);
}

void app_main(void)
{
    printf("LP5_BOOT_S31\n");
    fflush(stdout);
    lp_core_init();
    uint32_t last = 0;
    int done_sent = 0;
    for (;;) {
        uint32_t n = ulp_lp_timer_intr_count;
        if (n > last) {
            last = n;
            printf("Interrupt count: %" PRIu32 "\n", n);
            fflush(stdout);
            if (n >= 6 && !done_sent) {
                done_sent = 1;
                printf("LP5_DONE_S31\n");
                fflush(stdout);
            }
        }
        vTaskDelay(pdMS_TO_TICKS(50));
    }
}
