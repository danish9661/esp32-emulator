// ESP32-S31 I2S stimulus (FIXEDBIN #6): duplex standard-mode I2S0
// (IDF v6.1 esp_driver_i2s, i2s_std example shape for esp32s31:
// BCLK GPIO2 / WS GPIO3 / DOUT GPIO4 / DIN GPIO5, i2s_example_pins.h
// ESP32S3||ESP32S31 block), 16 kHz / 16-bit / stereo.
// TX (primary native proof): write one 256-frame sine-table buffer
// via i2s_channel_write; print err + written bytes/frames.
// RX: enable the RX channel and attempt one i2s_channel_read with
// its result printed verbatim. Native boot has no mic stimulus:
// the engine RX seam (esp_periph i2s receive_input, "silence by
// default") delivers zero samples, so a native read returns zeros.
// On the FE board the stimulus of record is the mic/audio component
// wired to DIN (GPIO5) — see docs/evidence/s31-fixtures6/README.md.
// Engine contract: esp32s31 bus.rs i2s_tx/i2s_rx over the AHB-GDMA
// (I2S0 triggers 1-4 / 5-8), I2s::new_v2 register/clock model.
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "driver/i2s_std.h"
#include "driver/gpio.h"
#include "esp_err.h"

#define I2S_BCLK_GPIO GPIO_NUM_2
#define I2S_WS_GPIO   GPIO_NUM_3
#define I2S_DOUT_GPIO GPIO_NUM_4
#define I2S_DIN_GPIO  GPIO_NUM_5
#define N_FRAMES      256
#define FRAME_BYTES   4 /* stereo 16-bit */

static const int16_t sine16[16] = {
    0, 382, 707, 924, 1000, 924, 707, 382,
    0, -382, -707, -924, -1000, -924, -707, -382,
};

void app_main(void)
{
    printf("I2S6_BOOT\n");
    fflush(stdout);

    i2s_chan_handle_t tx_chan = NULL;
    i2s_chan_handle_t rx_chan = NULL;
    const i2s_chan_config_t chan_cfg = I2S_CHANNEL_DEFAULT_CONFIG(I2S_NUM_AUTO, I2S_ROLE_MASTER);
    esp_err_t err = i2s_new_channel(&chan_cfg, &tx_chan, &rx_chan);
    printf("I2S6_NEW err=0x%" PRIx32 " tx=%d rx=%d\n", (uint32_t)err,
           tx_chan != NULL, rx_chan != NULL);
    fflush(stdout);

    const i2s_std_config_t std_cfg = {
        .clk_cfg = I2S_STD_CLK_DEFAULT_CONFIG(16000),
        .slot_cfg = I2S_STD_MSB_SLOT_DEFAULT_CONFIG(I2S_DATA_BIT_WIDTH_16BIT, I2S_SLOT_MODE_STEREO),
        .gpio_cfg = {
            .mclk = I2S_GPIO_UNUSED,
            .bclk = I2S_BCLK_GPIO,
            .ws = I2S_WS_GPIO,
            .dout = I2S_DOUT_GPIO,
            .din = I2S_DIN_GPIO,
            .invert_flags = {.mclk_inv = false, .bclk_inv = false, .ws_inv = false},
        },
    };
    if (err == ESP_OK) {
        err = i2s_channel_init_std_mode(tx_chan, &std_cfg);
        printf("I2S6_TX_INIT err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }
    if (err == ESP_OK) {
        err = i2s_channel_init_std_mode(rx_chan, &std_cfg);
        printf("I2S6_RX_INIT err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }

    /* TX: one tone frame buffer, written once (primary native proof). */
    static int16_t tone[N_FRAMES * 2];
    for (int i = 0; i < N_FRAMES; i++) {
        int16_t v = (int16_t)(sine16[i & 15] * 12);
        tone[2 * i] = v;
        tone[2 * i + 1] = v;
    }
    if (err == ESP_OK) {
        err = i2s_channel_enable(tx_chan);
        printf("I2S6_TX_ENABLE err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }
    if (err == ESP_OK) {
        size_t written = 0;
        err = i2s_channel_write(tx_chan, tone, sizeof(tone), &written, 1000);
        printf("I2S6_TX_WRITE err=0x%" PRIx32 " bytes=%zu frames=%zu\n",
               (uint32_t)err, written, written / FRAME_BYTES);
        fflush(stdout);
        if (err == ESP_OK && written == sizeof(tone)) {
            printf("I2S6_TX_OK frames=%d bytes=%zu\n", N_FRAMES, sizeof(tone));
            fflush(stdout);
        }
    }

    /* RX: init/enable are proven above; the read result is verbatim. */
    if (tx_chan != NULL && rx_chan != NULL) {
        esp_err_t e2 = i2s_channel_enable(rx_chan);
        printf("I2S6_RX_ENABLE err=0x%" PRIx32 "\n", (uint32_t)e2);
        fflush(stdout);
        if (e2 == ESP_OK) {
            static uint8_t rbuf[N_FRAMES * FRAME_BYTES];
            memset(rbuf, 0, sizeof(rbuf));
            size_t got = 0;
            e2 = i2s_channel_read(rx_chan, rbuf, sizeof(rbuf), &got, 1000);
            const uint16_t *w = (const uint16_t *)rbuf;
            printf("I2S6_RX_READ err=0x%" PRIx32 " bytes=%zu frames=%zu w0=0x%04x w1=0x%04x w2=0x%04x w3=0x%04x\n",
                   (uint32_t)e2, got, got / FRAME_BYTES, w[0], w[1], w[2], w[3]);
            fflush(stdout);
            if (e2 == ESP_OK) {
                printf("I2S6_RX_OK bytes=%zu\n", got);
                fflush(stdout);
            }
        }
    }

    if (tx_chan != NULL) {
        esp_err_t e2 = i2s_channel_disable(tx_chan);
        printf("I2S6_TX_DISABLE err=0x%" PRIx32 "\n", (uint32_t)e2);
        fflush(stdout);
    }
    if (rx_chan != NULL) {
        esp_err_t e2 = i2s_channel_disable(rx_chan);
        printf("I2S6_RX_DISABLE err=0x%" PRIx32 "\n", (uint32_t)e2);
        fflush(stdout);
    }
    if (tx_chan != NULL || rx_chan != NULL) {
        esp_err_t e2 = i2s_del_channel(tx_chan);
        printf("I2S6_DEL err=0x%" PRIx32 "\n", (uint32_t)e2);
        fflush(stdout);
    }

    printf("I2S6_DONE\n");
    fflush(stdout);
    for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
}
