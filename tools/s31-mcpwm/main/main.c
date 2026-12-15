// ESP32-S31 MCPWM stimulus (FIXEDBIN #5): servo-shaped PWM via the IDF
// esp_driver_mcpwm API (mirrors examples/peripherals/mcpwm/
// mcpwm_servo_control): timer group 0 counting up at 1 MHz resolution,
// period 20000 ticks (50 Hz), operator generator on GPIO4, comparator
// compare 1500 ticks (1500 us pulse), runtime update to 750 ticks.
// Generator actions: HIGH on timer-empty (up), LOW on compare (up).
// Engine contract (esp32s31/src/counters.rs Mcpwm + soc.rs
// mcpwm_compare_latches_at_wrap_and_drives_the_pin): the shared model
// latches the compare at the wrap (generator STMP update on TEZ,
// duty = cmp/period), the routed pin follows duty>0, and the compare
// interrupt rises on source 14. The model exposes duty, not a waveform,
// so the guest proves the chain by stage errors + a 250 ms run spanning
// >12 periods at 50 Hz; the FE cell asserts the board pin waveform via
// its servo/pulse component (see the evidence README). Period readback
// token prints the programmed configuration (period_ticks/resolution).
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "driver/mcpwm_prelude.h"
#include "esp_err.h"

#define SERVO_GPIO 4
#define RES_HZ 1000000u
#define PERIOD_TICKS 20000u // 50 Hz at 1 MHz
#define CMP1_TICKS 1500u    // 1500 us servo pulse
#define CMP2_TICKS 750u

void app_main(void)
{
    printf("MCPWM_BOOT\n");
    fflush(stdout);

    mcpwm_timer_handle_t timer = NULL;
    const mcpwm_timer_config_t timer_cfg = {
        .group_id = 0,
        .clk_src = MCPWM_TIMER_CLK_SRC_DEFAULT,
        .resolution_hz = RES_HZ,
        .count_mode = MCPWM_TIMER_COUNT_MODE_UP,
        .period_ticks = PERIOD_TICKS,
        .intr_priority = 0,
        .flags.update_period_on_empty = 1,
        .flags.update_period_on_sync = 0,
        .flags.allow_pd = 0,
    };
    esp_err_t err = mcpwm_new_timer(&timer_cfg, &timer);
    printf("MCPWM_TIMER err=0x%" PRIx32 "\n", (uint32_t)err);
    fflush(stdout);

    mcpwm_oper_handle_t oper = NULL;
    if (err == ESP_OK) {
        const mcpwm_operator_config_t oper_cfg = {
            .group_id = 0,
            .intr_priority = 0,
            .flags.update_gen_action_on_tez = 1,
            .flags.update_gen_action_on_tep = 0,
            .flags.update_gen_action_on_sync = 0,
            .flags.update_dead_time_on_tez = 0,
            .flags.update_dead_time_on_tep = 0,
            .flags.update_dead_time_on_sync = 0,
        };
        err = mcpwm_new_operator(&oper_cfg, &oper);
        printf("MCPWM_OPER err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }
    if (err == ESP_OK) {
        err = mcpwm_operator_connect_timer(oper, timer);
        printf("MCPWM_CONNECT err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }

    mcpwm_cmpr_handle_t cmpr = NULL;
    if (err == ESP_OK) {
        const mcpwm_comparator_config_t cmpr_cfg = {
            .intr_priority = 0,
            .flags.update_cmp_on_tez = 1,
            .flags.update_cmp_on_tep = 0,
            .flags.update_cmp_on_sync = 0,
        };
        err = mcpwm_new_comparator(oper, &cmpr_cfg, &cmpr);
        printf("MCPWM_CMPR err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }
    if (err == ESP_OK) {
        err = mcpwm_comparator_set_compare_value(cmpr, CMP1_TICKS);
        printf("MCPWM_CMP_SET err=0x%" PRIx32 " cmp=%u\n", (uint32_t)err, CMP1_TICKS);
        fflush(stdout);
    }

    mcpwm_gen_handle_t gen = NULL;
    if (err == ESP_OK) {
        const mcpwm_generator_config_t gen_cfg = {
            .gen_gpio_num = SERVO_GPIO,
            .flags.invert_pwm = 0,
        };
        err = mcpwm_new_generator(oper, &gen_cfg, &gen);
        printf("MCPWM_GEN err=0x%" PRIx32 " gpio=%d\n", (uint32_t)err, SERVO_GPIO);
        fflush(stdout);
    }
    if (err == ESP_OK) {
        err = mcpwm_generator_set_action_on_timer_event(
            gen, MCPWM_GEN_TIMER_EVENT_ACTION(MCPWM_TIMER_DIRECTION_UP, MCPWM_TIMER_EVENT_EMPTY, MCPWM_GEN_ACTION_HIGH));
        printf("MCPWM_GEN_ACT_TMR err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }
    if (err == ESP_OK) {
        err = mcpwm_generator_set_action_on_compare_event(
            gen, MCPWM_GEN_COMPARE_EVENT_ACTION(MCPWM_TIMER_DIRECTION_UP, cmpr, MCPWM_GEN_ACTION_LOW));
        printf("MCPWM_GEN_ACT_CMP err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }
    if (err == ESP_OK) {
        err = mcpwm_timer_enable(timer);
        printf("MCPWM_TIMER_EN err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }
    if (err == ESP_OK) {
        err = mcpwm_timer_start_stop(timer, MCPWM_TIMER_START_NO_STOP);
        printf("MCPWM_TIMER_START err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }

    if (err == ESP_OK) {
        printf("MCPWM_PERIOD period_ticks=%u res_hz=%u freq_hz=%u cmp_ticks=%u pulse_us=%u\n",
               PERIOD_TICKS, RES_HZ, RES_HZ / PERIOD_TICKS, CMP1_TICKS, CMP1_TICKS);
        fflush(stdout);
        vTaskDelay(pdMS_TO_TICKS(250)); // >12 periods at 50 Hz: compare latches at wrap
        printf("MCPWM_RUN_MS=250\n");
        fflush(stdout);
        err = mcpwm_comparator_set_compare_value(cmpr, CMP2_TICKS);
        printf("MCPWM_CMP2_SET err=0x%" PRIx32 " cmp=%u pulse_us=%u\n", (uint32_t)err, CMP2_TICKS, CMP2_TICKS);
        fflush(stdout);
        if (err == ESP_OK) {
            vTaskDelay(pdMS_TO_TICKS(100));
            printf("MCPWM_RUN2_MS=100\n");
            fflush(stdout);
        }
    }

    if (gen != NULL) {
        esp_err_t e2 = mcpwm_del_generator(gen);
        printf("MCPWM_DEL_GEN err=0x%" PRIx32 "\n", (uint32_t)e2);
        fflush(stdout);
    }
    if (cmpr != NULL) {
        esp_err_t e2 = mcpwm_del_comparator(cmpr);
        printf("MCPWM_DEL_CMPR err=0x%" PRIx32 "\n", (uint32_t)e2);
        fflush(stdout);
    }
    if (oper != NULL) {
        esp_err_t e2 = mcpwm_del_operator(oper);
        printf("MCPWM_DEL_OPER err=0x%" PRIx32 "\n", (uint32_t)e2);
        fflush(stdout);
    }
    if (timer != NULL) {
        esp_err_t e2 = mcpwm_timer_start_stop(timer, MCPWM_TIMER_STOP_EMPTY);
        printf("MCPWM_TIMER_STOP err=0x%" PRIx32 "\n", (uint32_t)e2);
        fflush(stdout);
        e2 = mcpwm_timer_disable(timer);
        printf("MCPWM_TIMER_DISABLE err=0x%" PRIx32 "\n", (uint32_t)e2);
        fflush(stdout);
        e2 = mcpwm_del_timer(timer);
        printf("MCPWM_DEL_TIMER err=0x%" PRIx32 "\n", (uint32_t)e2);
        fflush(stdout);
    }

    printf("MCPWM5_DONE\n");
    fflush(stdout);
    for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
}
