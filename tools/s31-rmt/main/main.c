// ESP32-S31 RMT stimulus (FIXEDBIN #5): TX NeoPixel-shaped pulse train on
// GPIO4 via the IDF esp_driver_rmt bytes encoder (10 MHz resolution:
// bit0 = 400ns high / 800ns low, bit1 = 800ns high / 400ns low, MSB first,
// payload {0x80, 0x00}), then RX capture on GPIO6 (1 MHz resolution).
// Engine contract (esp32s31/src/counters.rs RMT S3-map @0x20355000 +
// esp_periph::Rmt): a completed TX frame is delivered to the board pin the
// matrix routes RMT_SIG_OUT0 to (soc.rs deliver_rmt_frames); RX channels
// sample their routed matrix inputs over bus ticks and a frame completes
// when the level idles past the driver-programmed idle threshold
// (esp_periph rmt.rs tick: `idle >= thres` ends reception).
// RX stimulus design (native boot, board none): the guest pre-configures
// GPIO6 as GPIO output+input and bit-bangs its own output register; the
// S31 Pads model samples a driven pad's own output level when the IO_MUX
// input is enabled (pads.rs sample(): output.or(host)), and the RMT RX
// driver (rmt_rx.c:283-285) only func-selects + input-enables + matrix-
// connects, so the output enable persists and the pad feeds the RX input
// through FUNC_IN_SEL. The FE cell's real circuit is an external source
// (or a TX pin wired to the RX pin) on the board; see the evidence README.
// The model packs from the first edge (soc.rs rmt_rx test: the idle-high
// baseline is not packed; the last symbol's high duration closes at the
// idle threshold), so the leading delay only has to stay inside the
// driver's idle window (signal_range_max_ns below).
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "freertos/semphr.h"
#include "driver/gpio.h"
#include "driver/rmt_rx.h"
#include "driver/rmt_tx.h"
#include "driver/rmt_encoder.h"
#include "esp_err.h"
#include "esp_rom_sys.h"

#define TX_GPIO 4
#define RX_GPIO 6

static volatile int s_tx_done_count;
static volatile int s_rx_armed;
static SemaphoreHandle_t s_rx_done_sem;
static volatile size_t s_rx_num;
static volatile int s_rx_cb_count;

static bool rx_done_cb(rmt_channel_handle_t channel, const rmt_rx_done_event_data_t *edata, void *user_ctx)
{
    (void)channel; (void)user_ctx;
    s_rx_num = edata->num_symbols;
    s_rx_cb_count++;
    BaseType_t hpw = pdFALSE;
    xSemaphoreGiveFromISR(s_rx_done_sem, &hpw);
    return hpw == pdTRUE;
}

static bool tx_done_cb(rmt_channel_handle_t channel, const rmt_tx_done_event_data_t *edata, void *user_ctx)
{
    (void)channel; (void)edata; (void)user_ctx;
    s_tx_done_count++;
    return false;
}

// Level/duration script driven onto RX_GPIO by a helper task while the
// main task waits on the RX-done semaphore (rmt_receive itself is
// non-blocking in IDF v6.1). Nominal durations in us at 1 MHz
// resolution, widened x20 from a 3/5/8/2/4/3 script: the emulator samples
// RX levels once per bus tick chunk (soc.rs set_rx_levels before tick),
// so single-digit-us pulses fall between samples and vanish (first boot:
// err=0x0 with n=0). Wide pulses survive sampling; durations come back
// quantised to the tick grid, so only levels/order/relative widths are
// meaningful.
static void rx_pulse_task(void *arg)
{
    (void)arg;
    // Synchronise with the arm: main sets s_rx_armed immediately before
    // calling rmt_receive, then blocks on the done semaphore.
    // (Unsynchronised variants raced both ways in boots: delaying past
    // the 20 ms idle window timed the frame out at n=0, and a
    // busy-waiting high-priority task finished the whole script before
    // main armed the channel; three boots pinned both races down.)
    while (!s_rx_armed) {
        vTaskDelay(1);
    }
    esp_rom_delay_us(1000);
    gpio_set_level(RX_GPIO, 0); esp_rom_delay_us(60);
    printf("RMT_RX_PROBE1 lvl=%u\n", (unsigned)gpio_get_level(RX_GPIO));
    fflush(stdout);
    gpio_set_level(RX_GPIO, 1); esp_rom_delay_us(100);
    printf("RMT_RX_PROBE2 lvl=%u\n", (unsigned)gpio_get_level(RX_GPIO));
    fflush(stdout);
    gpio_set_level(RX_GPIO, 0); esp_rom_delay_us(160);
    gpio_set_level(RX_GPIO, 1); esp_rom_delay_us(40);
    gpio_set_level(RX_GPIO, 0); esp_rom_delay_us(80);
    gpio_set_level(RX_GPIO, 1); esp_rom_delay_us(60);
    // Hold high well past signal_range_max (20 ms) so the idle threshold
    // completes the frame; the model closes the last symbol at the
    // threshold (soc.rs rmt_rx test: high duration == idle thres).
    // Busy hold, not vTaskDelay: the frame must complete while main is
    // still blocked in rmt_receive.
    esp_rom_delay_us(25000);
    vTaskDelete(NULL);
}

void app_main(void)
{
    printf("RMT_BOOT\n");
    fflush(stdout);

    // --- TX: NeoPixel-shaped symbols on GPIO4, 2 payload bytes. ---
    rmt_channel_handle_t tx = NULL;
    const rmt_tx_channel_config_t tx_cfg = {
        .gpio_num = TX_GPIO,
        .clk_src = RMT_CLK_SRC_DEFAULT,
        .resolution_hz = 10 * 1000 * 1000,
        .mem_block_symbols = 64,
        .trans_queue_depth = 4,
        .intr_priority = 0,
        .flags.invert_out = 0,
        .flags.with_dma = 0,
        .flags.allow_pd = 0,
    };
    esp_err_t err = rmt_new_tx_channel(&tx_cfg, &tx);
    printf("RMT_TX_CH err=0x%" PRIx32 "\n", (uint32_t)err);
    fflush(stdout);

    if (err == ESP_OK) {
        const rmt_tx_event_callbacks_t cbs = { .on_trans_done = tx_done_cb };
        err = rmt_tx_register_event_callbacks(tx, &cbs, NULL);
        printf("RMT_TX_CB_REG err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }
    if (err == ESP_OK) {
        err = rmt_enable(tx);
        printf("RMT_TX_ENABLE err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }

    rmt_encoder_handle_t enc = NULL;
    if (err == ESP_OK) {
        const rmt_bytes_encoder_config_t enc_cfg = {
            .bit0 = { .level0 = 1, .duration0 = 4, .level1 = 0, .duration1 = 8 },
            .bit1 = { .level0 = 1, .duration0 = 8, .level1 = 0, .duration1 = 4 },
            .flags.msb_first = 1,
        };
        err = rmt_new_bytes_encoder(&enc_cfg, &enc);
        printf("RMT_TX_ENC err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }
    if (err == ESP_OK) {
        static const uint8_t payload[2] = { 0x80, 0x00 };
        const rmt_transmit_config_t txc = { .loop_count = 0, .flags.eot_level = 0, .flags.queue_nonblocking = 0 };
        err = rmt_transmit(tx, enc, payload, sizeof(payload), &txc);
        printf("RMT_TX_SEND err=0x%" PRIx32 " bytes=%u\n", (uint32_t)err, (unsigned)sizeof(payload));
        fflush(stdout);
    }
    if (err == ESP_OK) {
        err = rmt_tx_wait_all_done(tx, 1000);
        printf("RMT_TX_WAIT err=0x%" PRIx32 " cb=%d\n", (uint32_t)err, s_tx_done_count);
        fflush(stdout);
    }
    if (enc != NULL) {
        err = rmt_del_encoder(enc);
        printf("RMT_TX_DEL_ENC err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
        enc = NULL;
    }
    if (tx != NULL) {
        err = rmt_disable(tx);
        printf("RMT_TX_DISABLE err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
        err = rmt_del_channel(tx);
        printf("RMT_TX_DEL_CH err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
        tx = NULL;
    }

    // --- RX: pad-loopback capture on GPIO6. ---
    const gpio_config_t pin_cfg = {
        .pin_bit_mask = 1ULL << RX_GPIO,
        .mode = GPIO_MODE_INPUT_OUTPUT,
        .pull_up_en = GPIO_PULLUP_DISABLE,
        .pull_down_en = GPIO_PULLDOWN_DISABLE,
        .intr_type = GPIO_INTR_DISABLE,
    };
    err = gpio_config(&pin_cfg);
    printf("RMT_RX_PINCFG err=0x%" PRIx32 "\n", (uint32_t)err);
    fflush(stdout);
    gpio_set_level(RX_GPIO, 1); // idle high baseline

    rmt_channel_handle_t rx = NULL;
    if (err == ESP_OK) {
        const rmt_rx_channel_config_t rx_cfg = {
            .gpio_num = RX_GPIO,
            .clk_src = RMT_CLK_SRC_DEFAULT,
            .resolution_hz = 1000 * 1000,
            .mem_block_symbols = 64,
            .intr_priority = 0,
            .flags.invert_in = 0,
            .flags.with_dma = 0,
            .flags.allow_pd = 0,
        };
        err = rmt_new_rx_channel(&rx_cfg, &rx);
        printf("RMT_RX_CH err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
        // Diagnostic: which FUNC_IN_SEL_CFG word did the driver program?
        // (GPIO base 0x20583000 + 0x2f4 + 4*sig, gpio_reg.h; sigs 246-249.)
        for (uint32_t s = 246; s < 250; s++) {
            volatile uint32_t *sel = (volatile uint32_t *)(0x20583000u + 0x2f4u + 4u * s);
            printf("RMT_RX_SEL sig=%" PRIu32 " cfg=0x%08" PRIx32 "\n", s, *sel);
        }
        fflush(stdout);
    }
    if (err == ESP_OK) {
        s_rx_done_sem = xSemaphoreCreateBinary();
        const rmt_rx_event_callbacks_t rcbs = { .on_recv_done = rx_done_cb };
        err = rmt_rx_register_event_callbacks(rx, &rcbs, NULL);
        printf("RMT_RX_CB_REG err=0x%" PRIx32 " sem=%d\n", (uint32_t)err, s_rx_done_sem != NULL);
        fflush(stdout);
    }
    if (err == ESP_OK) {
        err = rmt_enable(rx);
        printf("RMT_RX_ENABLE err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }
    if (err == ESP_OK) {
        BaseType_t terr = xTaskCreate(rx_pulse_task, "rxpulse", 2048, NULL, 10, NULL);
        printf("RMT_RX_TASK created=%ld\n", (long)terr);
        fflush(stdout);
        if (terr != pdPASS) {
            err = ESP_FAIL;
        }
    }
    if (err == ESP_OK) {
        static rmt_symbol_word_t syms[64];
        const rmt_receive_config_t rcfg = {
            .signal_range_min_ns = 500,
            .signal_range_max_ns = 20000000,
            .flags.en_partial_rx = 0,
        };
        size_t n = 0;
        s_rx_armed = 1;
        // IDF v6.1 rmt_receive is NON-BLOCKING: it arms the RX, sets
        // FSM_RUN and returns (rmt_rx.c rmt_receive tail). The frame
        // lands via the ISR copy + done callback; wait on the semaphore.
        err = rmt_receive(rx, syms, sizeof(syms), &rcfg);
        printf("RMT_RX_RECV err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
        if (err == ESP_OK) {
            BaseType_t taken = xSemaphoreTake(s_rx_done_sem, pdMS_TO_TICKS(2000));
            printf("RMT_RX_WAIT taken=%ld cb=%d num=%" PRIu32 "\n",
                   (long)taken, s_rx_cb_count, (uint32_t)s_rx_num);
            fflush(stdout);
            if (taken != pdTRUE) {
                err = ESP_ERR_TIMEOUT;
            }
        }
        // Diagnostic: raw buffer words + engine RAM window (RMT base
        // 0x20355000, RAM at +0x800, RX ch0 block at word 192) + STATUS.
        for (uint32_t i = 0; i < 4; i++) {
            uint32_t w = 0;
            memcpy(&w, &syms[i], sizeof(w));
            printf("RMT_RX_RAW i=%" PRIu32 " w=0x%08" PRIx32 "\n", i, w);
        }
        fflush(stdout);
        {
            volatile uint32_t *ram = (volatile uint32_t *)(0x20355000u + 0x800u + 192u * 4u);
            volatile uint32_t *status = (volatile uint32_t *)(0x20355000u + 0x60u);
            printf("RMT_RX_RAM w0=0x%08" PRIx32 " w1=0x%08" PRIx32 " w2=0x%08" PRIx32 " w3=0x%08" PRIx32 "\n",
                   ram[0], ram[1], ram[2], ram[3]);
            printf("RMT_RX_STATUS=0x%08" PRIx32 "\n", *status);
            fflush(stdout);
        }
        if (err == ESP_OK) {
            n = s_rx_num;
            if (n > 64) n = 64;
            printf("RMT_RX_COUNT n=%" PRIu32 "\n", (uint32_t)n);
            fflush(stdout);
            for (size_t i = 0; i < n; i++) {
                printf("RMT_RX_SYM i=%" PRIu32 " l0=%u d0=%" PRIu32 " l1=%u d1=%" PRIu32 "\n",
                       (uint32_t)i, syms[i].level0, (uint32_t)syms[i].duration0,
                       syms[i].level1, (uint32_t)syms[i].duration1);
                fflush(stdout);
            }
        }
    }
    if (rx != NULL) {
        err = rmt_disable(rx);
        printf("RMT_RX_DISABLE err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
        err = rmt_del_channel(rx);
        printf("RMT_RX_DEL_CH err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }

    printf("RMT5_DONE\n");
    fflush(stdout);
    for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
}
