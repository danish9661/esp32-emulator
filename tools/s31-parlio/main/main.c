// ESP32-S31 PARLIO stimulus (FIXEDBIN #6): TX unit via the IDF
// esp_driver_parlio API, mirroring the working-chip C6 guest shape
// (FE esp32sim-parlio.spec.js: 8-bit bus GPIO4..11 data, GPIO12 clk,
// GPIO13 valid, 1 MHz output, 4 payload bytes = 32 payload bits,
// {0xA5,0x3C,0xFF,0x00}). Token vocabulary is kept byte-compatible
// with that cell (PARLIO_START / PARLIO_NEW:%d / PARLIO_EN:%d /
// PARLIO_TX:%d / PARLIO_WAIT:%d / PARLIO_DONE) and extended with
// distinct PARLIO6_* lines for this lane.
// Engine contract: esp32s31/src/parlio.rs (PARL_IO at 0x2038_e000,
// HP_SYS_CLKRST PARLIO_TX_CTRL0 gate; TX completes at the TX_START
// write when the FIFO is staged and latches TX_EOF, source 118).
// The model's DMA-staging seam is deferred (parlio.rs module docs:
// the S31 AXI-GDMA in-trigger for PARLIO is not wired), so if the
// driver transmit cannot complete natively the boot serial shows
// exactly which PARLIO_* line it reached — recorded verbatim in
// docs/evidence/s31-fixtures6/README.md. RX unit: TX-only here
// (engine RX registers are storage only; recipe note in README).
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "driver/parlio_tx.h"
#include "esp_err.h"

static volatile int tx_cb_count;

static bool IRAM_ATTR on_trans_done(parlio_tx_unit_handle_t unit,
                                   const parlio_tx_done_event_data_t *done, void *user_ctx)
{
    (void)unit; (void)done; (void)user_ctx;
    tx_cb_count++;
    return false;
}

void app_main(void)
{
    printf("PARLIO_START\n");
    printf("PARLIO6_BOOT\n");
    fflush(stdout);

    parlio_tx_unit_config_t cfg;
    memset(&cfg, 0, sizeof(cfg));
    cfg.clk_src = PARLIO_CLK_SRC_DEFAULT;
    cfg.clk_in_gpio_num = (gpio_num_t)-1;
    cfg.output_clk_freq_hz = 1000000;
    cfg.data_width = 8;
    for (int i = 0; i < 8; i++) cfg.data_gpio_nums[i] = (gpio_num_t)(4 + i);
    cfg.clk_out_gpio_num = (gpio_num_t)12;
    cfg.valid_gpio_num = (gpio_num_t)13;
    cfg.valid_start_delay = 0;
    cfg.valid_stop_delay = 0;
    cfg.trans_queue_depth = 4;
    cfg.max_transfer_size = 64;
    cfg.dma_burst_size = 16;
    cfg.shift_edge = PARLIO_SHIFT_EDGE_NEG;
    cfg.bit_pack_order = PARLIO_BIT_PACK_ORDER_LSB;

    parlio_tx_unit_handle_t unit = NULL;
    esp_err_t err = parlio_new_tx_unit(&cfg, &unit);
    printf("PARLIO_NEW:%d\n", (int)err);
    printf("PARLIO6_NEW err=0x%" PRIx32 "\n", (uint32_t)err);
    fflush(stdout);

    if (err == ESP_OK) {
        const parlio_tx_event_callbacks_t cbs = {.on_trans_done = on_trans_done};
        err = parlio_tx_unit_register_event_callbacks(unit, &cbs, NULL);
        printf("PARLIO6_CB_REG err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }
    if (err == ESP_OK) {
        err = parlio_tx_unit_enable(unit);
        printf("PARLIO_EN:%d\n", (int)err);
        printf("PARLIO6_ENABLE err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }
    if (err == ESP_OK) {
        uint8_t buf[4] = {0xA5, 0x3C, 0xFF, 0x00};
        parlio_transmit_config_t tc;
        memset(&tc, 0, sizeof(tc));
        err = parlio_tx_unit_transmit(unit, buf, 32, &tc);
        printf("PARLIO_TX:%d\n", (int)err);
        printf("PARLIO6_TX err=0x%" PRIx32 " bytes=4 bits=32 data=a53cff00\n", (uint32_t)err);
        fflush(stdout);
        if (err == ESP_OK) {
            printf("PARLIO6_TX_OK\n");
            fflush(stdout);
        }
    }
    if (err == ESP_OK) {
        err = parlio_tx_unit_wait_all_done(unit, 2000);
        printf("PARLIO_WAIT:%d\n", (int)err);
        printf("PARLIO6_WAIT err=0x%" PRIx32 " cb=%d\n", (uint32_t)err, tx_cb_count);
        fflush(stdout);
    }

    if (unit != NULL) {
        esp_err_t e2 = parlio_tx_unit_disable(unit);
        printf("PARLIO6_DISABLE err=0x%" PRIx32 "\n", (uint32_t)e2);
        fflush(stdout);
        e2 = parlio_del_tx_unit(unit);
        printf("PARLIO6_DEL err=0x%" PRIx32 "\n", (uint32_t)e2);
        fflush(stdout);
    }

    printf("PARLIO_DONE\n");
    printf("PARLIO6_DONE\n");
    fflush(stdout);
    for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
}
