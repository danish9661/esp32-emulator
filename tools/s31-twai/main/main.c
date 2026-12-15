// ESP32-S31 TWAI-FD stimulus (FIXEDBIN #6): on-chip TWAI node via
// the IDF v6.1 node API (esp_driver_twai: twai_new_node_onchip,
// esp_twai_onchip.h), FD frame, internal loopback + self-test.
// TX GPIO4 / RX GPIO5 (twai_network example Kconfig defaults for
// the transceiver pins; loopback never reaches them natively).
// Arbitration bitrate 1 Mbit/s, FD data bitrate 5 Mbit/s
// (data_timing set => FD timing valid; frame header fdf=1, brs=0).
// One 20-byte FD frame (DLC 11, id 0x123, payload i*3+5 — the same
// shape as the engine soc/bus test twai_fd_both_controllers_mmio_
// loopback_tx_and_peer_rx, which drives ILBP mode directly).
// Engine contract: esp32s31 TwaiS31 over the shared esp_periph
// TwaiFd model (periph.rs: offsets verified on the S31 tree,
// PCR gate TWAIN_CTRL0); loopback frames land in the RX FIFO and
// never reach take_tx (the wasm can-dispatch seam for S31 does not
// exist yet — FE peer dispatch is a follow-up lane, README).
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "freertos/FreeRTOS.h"
#include "freertos/semphr.h"
#include "freertos/task.h"
#include "esp_twai.h"
#include "esp_twai_onchip.h"
#include "esp_err.h"

#define TWAI_TX_GPIO 4
#define TWAI_RX_GPIO 5
#define TWAI_ID      0x123
#define PAYLOAD_LEN  20

static volatile int tx_cb_count;
static volatile int rx_cb_count;
static SemaphoreHandle_t rx_sem;
static twai_frame_t rx_frame;
static uint8_t rx_data[TWAIFD_FRAME_MAX_LEN];
static uint8_t tx_data[PAYLOAD_LEN];

static bool IRAM_ATTR on_tx_done(twai_node_handle_t handle,
                                 const twai_tx_done_event_data_t *edata, void *user_ctx)
{
    (void)handle; (void)edata; (void)user_ctx;
    tx_cb_count++;
    return false;
}

static bool IRAM_ATTR on_rx_done(twai_node_handle_t handle,
                                 const twai_rx_done_event_data_t *edata, void *user_ctx)
{
    (void)edata; (void)user_ctx;
    rx_frame.buffer = rx_data;
    rx_frame.buffer_len = sizeof(rx_data);
    if (twai_node_receive_from_isr(handle, &rx_frame) == ESP_OK) {
        rx_cb_count++;
        BaseType_t hp = pdFALSE;
        xSemaphoreGiveFromISR(rx_sem, &hp);
        return hp == pdTRUE;
    }
    return false;
}

void app_main(void)
{
    printf("TWAI6_BOOT\n");
    fflush(stdout);

    rx_sem = xSemaphoreCreateBinary();
    memset(&rx_frame, 0, sizeof(rx_frame));
    for (int i = 0; i < PAYLOAD_LEN; i++) tx_data[i] = (uint8_t)(i * 3 + 5);

    twai_onchip_node_config_t cfg;
    memset(&cfg, 0, sizeof(cfg));
    cfg.io_cfg.tx = TWAI_TX_GPIO;
    cfg.io_cfg.rx = TWAI_RX_GPIO;
    cfg.io_cfg.quanta_clk_out = GPIO_NUM_NC;
    cfg.io_cfg.bus_off_indicator = GPIO_NUM_NC;
    cfg.bit_timing.bitrate = 1000000;
    cfg.data_timing.bitrate = 5000000;
    cfg.fail_retry_cnt = 3;
    cfg.tx_queue_depth = 10;
    cfg.flags.enable_loopback = 1;
    cfg.flags.enable_self_test = 1;

    twai_node_handle_t node = NULL;
    esp_err_t err = twai_new_node_onchip(&cfg, &node);
    printf("TWAI6_NEW err=0x%" PRIx32 "\n", (uint32_t)err);
    fflush(stdout);

    if (err == ESP_OK) {
        const twai_event_callbacks_t cbs = {
            .on_tx_done = on_tx_done,
            .on_rx_done = on_rx_done,
        };
        err = twai_node_register_event_callbacks(node, &cbs, NULL);
        printf("TWAI6_CB_REG err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }
    if (err == ESP_OK) {
        err = twai_node_enable(node);
        printf("TWAI6_ENABLE err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }

    if (err == ESP_OK) {
        twai_frame_t frame;
        memset(&frame, 0, sizeof(frame));
        frame.header.id = TWAI_ID;
        frame.header.dlc = twaifd_len2dlc(PAYLOAD_LEN);
        frame.header.fdf = 1;
        frame.header.brs = 0;
        frame.buffer = tx_data;
        frame.buffer_len = PAYLOAD_LEN;
        err = twai_node_transmit(node, &frame, 1000);
        printf("TWAI6_TX err=0x%" PRIx32 " id=0x%x len=%d dlc=%d fdf=1\n",
               (uint32_t)err, TWAI_ID, PAYLOAD_LEN, (int)frame.header.dlc);
        fflush(stdout);
    }
    if (err == ESP_OK) {
        err = twai_node_transmit_wait_all_done(node, 1000);
        printf("TWAI6_TX_WAIT err=0x%" PRIx32 " tx_cb=%d\n", (uint32_t)err, tx_cb_count);
        fflush(stdout);
    }

    /* Loopback self-reception: wait for the RX callback semaphore. */
    int taken = 0;
    if (node != NULL) {
        taken = (xSemaphoreTake(rx_sem, pdMS_TO_TICKS(2000)) == pdTRUE);
    }
    printf("TWAI6_RX_WAIT taken=%d rx_cb=%d\n", taken, rx_cb_count);
    fflush(stdout);
    if (taken) {
        /* buffer_len is the caller capacity handed to receive_from_isr;
         * the received payload length comes from the FD DLC. */
        size_t actual = rx_frame.header.fdf ? twaifd_dlc2len(rx_frame.header.dlc)
                                             : rx_frame.buffer_len;
        printf("TWAI6_RX id=0x%" PRIx32 " len=%zu dlc=%d fdf=%u"
               " data=%02x%02x%02x%02x%02x%02x%02x%02x\n",
               rx_frame.header.id, actual, (int)rx_frame.header.dlc,
               (unsigned)rx_frame.header.fdf,
               rx_data[0], rx_data[1], rx_data[2], rx_data[3],
               rx_data[4], rx_data[5], rx_data[6], rx_data[7]);
        fflush(stdout);
        if (rx_frame.header.id == TWAI_ID && actual == PAYLOAD_LEN &&
            memcmp(rx_data, tx_data, PAYLOAD_LEN) == 0) {
            printf("TWAI6_RX_OK id=0x%x len=%d\n", TWAI_ID, PAYLOAD_LEN);
            fflush(stdout);
        }
    }

    if (node != NULL) {
        esp_err_t e2 = twai_node_disable(node);
        printf("TWAI6_DISABLE err=0x%" PRIx32 "\n", (uint32_t)e2);
        fflush(stdout);
        e2 = twai_node_delete(node);
        printf("TWAI6_DEL err=0x%" PRIx32 "\n", (uint32_t)e2);
        fflush(stdout);
    }

    printf("TWAI6_DONE\n");
    fflush(stdout);
    for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
}
