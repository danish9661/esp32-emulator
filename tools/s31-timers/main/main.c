// ESP32-S31 timers/WDT stimulus (FIXEDBIN): esp_timer periodic tick counter
// + task-WDT bite reboot.
// Phase 1 (every boot): esp_timer periodic 100 ms, count callbacks for ~1 s.
// Phase 2 (first boot only, boot_count from RTC_NOINIT_ATTR): subscribe the
// main task to the task WDT (500 ms, panic) and busy-spin past the timeout
// without feeding; the expected serial is the IDF panic
// "Task watchdog got triggered..." followed by a reboot. On the rebooted
// boot, boot_count>=2 prints TIMERS_REBOOTED and skips the bite.
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "esp_attr.h"
#include "esp_err.h"
#include "esp_rom_sys.h"
#include "esp_system.h"
#include "esp_task_wdt.h"
#include "esp_timer.h"

static volatile uint32_t tick_count;
static RTC_NOINIT_ATTR uint32_t boot_count;

static void on_tick(void *arg)
{
    (void)arg;
    tick_count++;
}

void app_main(void)
{
    boot_count++;
    printf("TIMERS_BOOT count=%" PRIu32 "\n", boot_count);
    fflush(stdout);

    esp_timer_handle_t th = NULL;
    const esp_timer_create_args_t args = {
        .callback = on_tick,
        .arg = NULL,
        .dispatch_method = ESP_TIMER_TASK,
        .name = "stim_tick",
        .skip_unhandled_events = true,
    };
    esp_err_t err = esp_timer_create(&args, &th);
    printf("TIMER_CREATE err=0x%" PRIx32 "\n", (uint32_t)err);
    err = esp_timer_start_periodic(th, 100000); // 100 ms
    printf("TIMER_START err=0x%" PRIx32 "\n", (uint32_t)err);
    vTaskDelay(pdMS_TO_TICKS(1050));
    uint32_t n = tick_count;
    printf("TIMER_COUNT after_1050ms=%" PRIu32 "\n", n);
    esp_timer_stop(th);
    esp_timer_delete(th);
    fflush(stdout);

    if (boot_count >= 2) {
        printf("TIMERS_REBOOTED\nTIMERS_DONE\n");
        fflush(stdout);
        for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
    }

    // Arm the task WDT on this (main) task, then starve it.
    esp_task_wdt_config_t wcfg = {
        .timeout_ms = 500,
        .idle_core_mask = 0,
        .trigger_panic = true,
    };
    err = esp_task_wdt_init(&wcfg);
    printf("TWDT_INIT err=0x%" PRIx32 "\n", (uint32_t)err);
    err = esp_task_wdt_add(NULL);
    printf("TWDT_ADD err=0x%" PRIx32 "\n", (uint32_t)err);
    printf("TWDT_ARM spinning_900ms\n");
    fflush(stdout);
    esp_rom_delay_us(900000); // busy-wait past the 500 ms timeout, no feed
    printf("TWDT_NOT_BITTEN\n"); // reached only if the bite did not fire
    fflush(stdout);
    for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
}
