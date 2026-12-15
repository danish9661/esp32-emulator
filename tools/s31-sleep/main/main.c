// ESP32-S31 sleep stimulus (FIXEDBIN #3): light sleep then deep sleep,
// both timer-woken (esp_sleep_enable_timer_wakeup). Stage word in
// RTC_NOINIT_ATTR survives deep-sleep reboot on silicon; the engine's
// deep-wake retention is an open check (fixtures3 evidence). Engine model:
// esp32s31/src/sleep.rs (RTC-timer source only, PMU WAKEUP_ENA bit13,
// deep wake = reset cause 5). Wake cause printed as the IDF enum value
// (ESP_SLEEP_WAKEUP_TIMER) plus a TIMER/OTHER decode against the header
// constant, so no numeric value is hardcoded here.
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "esp_attr.h"
#include "esp_err.h"
#include "esp_sleep.h"
#include "esp_system.h"

#define SLEEP_MAGIC 0x53333153u /* "S31S" */
static RTC_NOINIT_ATTR uint32_t s_stage;

static const char *cause_name(esp_sleep_wakeup_cause_t c)
{
    return c == ESP_SLEEP_WAKEUP_TIMER ? "TIMER" : "OTHER";
}

void app_main(void)
{
    printf("SLEEP_BOOT stage=0x%08" PRIx32 " reset_reason=%d\n", s_stage, (int)esp_reset_reason());
    fflush(stdout);

    if (s_stage == SLEEP_MAGIC) {
        /* Deep-sleep wake reboot landed here. */
        esp_sleep_wakeup_cause_t cause = esp_sleep_get_wakeup_cause();
        printf("SLEEP_DEEP_WAKE cause=%d %s\n", (int)cause, cause_name(cause));
        printf("SLEEP_DONE\n");
        fflush(stdout);
        for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
    }

    /* First boot (or magic lost): light sleep, timer wake, resume in place. */
    printf("SLEEP_LIGHT_ENTER\n");
    fflush(stdout);
    esp_err_t err = esp_sleep_enable_timer_wakeup(200000); /* 200 ms in us */
    printf("SLEEP_LIGHT_ARM err=0x%" PRIx32 "\n", (uint32_t)err);
    err = esp_light_sleep_start();
    esp_sleep_wakeup_cause_t cause = esp_sleep_get_wakeup_cause();
    printf("SLEEP_LIGHT_WAKE rc=0x%" PRIx32 " cause=%d %s\n", (uint32_t)err, (int)cause, cause_name(cause));
    fflush(stdout);

    /* Then deep sleep; the wake reboot prints SLEEP_DEEP_WAKE/SLEEP_DONE. */
    s_stage = SLEEP_MAGIC;
    printf("SLEEP_DEEP_ENTER\n");
    fflush(stdout);
    /* Verify-first: esp_deep_sleep_start() is void __noreturn__ in v6.1
     * (esp_sleep.h:692) — no return value to print. */
    esp_deep_sleep_start();
    printf("SLEEP_DEEP_RETURNED (unexpected)\n");
    fflush(stdout);
    for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
}
