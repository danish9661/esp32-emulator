// ESP32-S31 PCNT stimulus (FIXEDBIN #5): one unit + one channel counting
// edges on GPIO8 via the IDF esp_driver_pcnt API (pulse_cnt.h), low/high
// limits -100/+100, edge action INCREASE on the rising edge / HOLD on the
// falling edge, level action KEEP both ways.
// Engine contract (esp32s31/src/counters.rs Pcnt over esp_periph::Pcnt,
// soc.rs matrix_edges_step): each bus tick replays pad-input changes into
// the PCNT matrix inputs; PCNT0 pulse signal index 141 routes GPIO8's
// FUNC_IN_SEL pad level (gpio_sig_map.h:291), edges in pin order.
// Stimulus design (native boot, board none): the guest owns GPIO8 as a
// CPU-driven output+input pad (gpio_config INPUT_OUTPUT, idle high) and
// self-pulses it with gpio_set_level. The S31 Pads model samples a driven
// pad's own output level when IO_MUX input is enabled (pads.rs sample()),
// and the pulse_cnt driver (pulse_cnt.c:795-800) only func-selects +
// input-enables + matrix-connects the edge pin, so the output enable
// persists and the counter sees the guest's own edges at tick granularity
// (200 us half-periods are far above a tick). Engine proof of the same
// seam: soc.rs pcnt_counts_matrix_pulses_to_the_high_limit drives GPIO8
// via pads.set_input and counts to H_LIM 3.
// FE cell's real circuit: an external pulse source (slide-switch /
// pulse-generator component) wired to GPIO8; see the evidence README.
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "driver/gpio.h"
#include "driver/pulse_cnt.h"
#include "esp_err.h"
#include "esp_rom_sys.h"

#define PCNT_GPIO 8
#define N_PULSES 7

void app_main(void)
{
    printf("PCNT_BOOT\n");
    fflush(stdout);

    // Own the pin first (output+input, idle high); the PCNT driver adds
    // input-enable + matrix routing without dropping the output enable.
    const gpio_config_t pin_cfg = {
        .pin_bit_mask = 1ULL << PCNT_GPIO,
        .mode = GPIO_MODE_INPUT_OUTPUT,
        .pull_up_en = GPIO_PULLUP_DISABLE,
        .pull_down_en = GPIO_PULLDOWN_DISABLE,
        .intr_type = GPIO_INTR_DISABLE,
    };
    esp_err_t err = gpio_config(&pin_cfg);
    printf("PCNT_PINCFG err=0x%" PRIx32 "\n", (uint32_t)err);
    fflush(stdout);
    gpio_set_level(PCNT_GPIO, 1);

    pcnt_unit_handle_t unit = NULL;
    if (err == ESP_OK) {
        const pcnt_unit_config_t unit_cfg = {
            .group_id = 0,
            .clk_src = PCNT_CLK_SRC_DEFAULT,
            .low_limit = -100,
            .high_limit = 100,
            .intr_priority = 0,
            .flags.accum_count = 0,
        };
        err = pcnt_new_unit(&unit_cfg, &unit);
        printf("PCNT_UNIT err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }

    pcnt_channel_handle_t chan = NULL;
    if (err == ESP_OK) {
        const pcnt_chan_config_t chan_cfg = {
            .edge_gpio_num = PCNT_GPIO,
            .level_gpio_num = -1,
            .flags.invert_edge_input = 0,
            .flags.invert_level_input = 0,
        };
        err = pcnt_new_channel(unit, &chan_cfg, &chan);
        printf("PCNT_CHAN err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }
    if (err == ESP_OK) {
        err = pcnt_channel_set_edge_action(chan, PCNT_CHANNEL_EDGE_ACTION_INCREASE, PCNT_CHANNEL_EDGE_ACTION_HOLD);
        printf("PCNT_EDGE_ACT err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }
    if (err == ESP_OK) {
        err = pcnt_channel_set_level_action(chan, PCNT_CHANNEL_LEVEL_ACTION_KEEP, PCNT_CHANNEL_LEVEL_ACTION_KEEP);
        printf("PCNT_LEVEL_ACT err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }
    if (err == ESP_OK) {
        err = pcnt_unit_enable(unit);
        printf("PCNT_ENABLE err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }
    if (err == ESP_OK) {
        err = pcnt_unit_start(unit);
        printf("PCNT_START err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }
    if (err == ESP_OK) {
        err = pcnt_unit_clear_count(unit);
        printf("PCNT_CLEAR err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }

    if (err == ESP_OK) {
        // N_PULSES full low/high cycles -> N_PULSES rising edges.
        for (int i = 0; i < N_PULSES; i++) {
            gpio_set_level(PCNT_GPIO, 0);
            esp_rom_delay_us(200);
            gpio_set_level(PCNT_GPIO, 1);
            esp_rom_delay_us(200);
        }
        printf("PCNT_PULSES_DRIVEN n=%d\n", N_PULSES);
        fflush(stdout);
        vTaskDelay(pdMS_TO_TICKS(20)); // let edge replay settle
        int count = -1;
        err = pcnt_unit_get_count(unit, &count);
        printf("PCNT_COUNT err=0x%" PRIx32 " count=%d\n", (uint32_t)err, count);
        fflush(stdout);
    }

    if (unit != NULL) {
        esp_err_t e2 = pcnt_unit_stop(unit);
        printf("PCNT_STOP err=0x%" PRIx32 "\n", (uint32_t)e2);
        fflush(stdout);
        e2 = pcnt_unit_disable(unit);
        printf("PCNT_DISABLE err=0x%" PRIx32 "\n", (uint32_t)e2);
        fflush(stdout);
    }
    if (chan != NULL) {
        esp_err_t e2 = pcnt_del_channel(chan);
        printf("PCNT_DEL_CHAN err=0x%" PRIx32 "\n", (uint32_t)e2);
        fflush(stdout);
    }
    if (unit != NULL) {
        esp_err_t e2 = pcnt_del_unit(unit);
        printf("PCNT_DEL_UNIT err=0x%" PRIx32 "\n", (uint32_t)e2);
        fflush(stdout);
    }

    printf("PCNT5_DONE\n");
    fflush(stdout);
    for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
}
