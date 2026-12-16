// ESP32-C61 I2S media fixture (IDF v5.5.4, esp_driver_i2s std mode):
// one boot carrying the TX stage then the RX stage, because the FE
// cells (tests/e2e/esp32sim-c61-media.spec.js) are two separate
// boards sharing this one FIXEDBIN:
//   TX: port0 master 44.1 kHz/16-bit/stereo (i2s-chips txCode shape),
//       BCK=GPIO4 WS=GPIO5 DOUT=GPIO6 to openhw-max98357. Prints the
//       txCode tokens I2S_READY/NEW:1/INIT:1/EN:1/W:64/I2S_FRAMES_SENT
//       (each gated on the matching call succeeding) plus C61I_*
//       err-code lines.
//   RX: port0 master 16 kHz/16-bit/stereo (i2s-chips micCode shape),
//       BCK=GPIO4 WS=GPIO5 DIN=GPIO6 from openhw-inmp441,
//       dma_desc_num=6/dma_frame_num=64. Reads repeatedly and scans a
//       sliding window for the mic idle pattern
//       4660,-2345,22136,4369,-30000,30000,-1,1
//       (0x1234,0xf6d7,0x5678,0x1111,-30000,30000,-1,1), printing
//       MIC_RX_READY/MIC_NEW:1/MIC_INIT:1/MIC_EN:1/MIC_RX_OK:<PATTERN>
//       exactly. The stages are sequential simplex (not one duplex
//       channel) because GPIO6 is DOUT on the TX board and DIN on the
//       RX board, and the two FE recipes use different sample rates;
//       this mirrors the s31-i2s fixture's TX-then-RX boot order
//       (tools/s31-i2s). Native (--board none) has no mic stimulus:
//       the engine RX seam delivers silence, so reads return zeros
//       and the scan prints its first-8 verbatim before giving up.
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "driver/i2s_std.h"
#include "driver/gpio.h"
#include "esp_err.h"

#define PIN_BCK GPIO_NUM_4
#define PIN_WS  GPIO_NUM_5
#define PIN_TXD GPIO_NUM_6
#define PIN_RXD GPIO_NUM_6

static const int16_t k_pat[8] = {0x1234, -2345, 0x5678, 0x1111, -30000, 30000, -1, 1};

static void stage_tx(void)
{
    printf("I2S_READY\n");
    fflush(stdout);
    i2s_chan_handle_t tx = NULL;
    const i2s_chan_config_t chan_cfg = I2S_CHANNEL_DEFAULT_CONFIG(I2S_NUM_0, I2S_ROLE_MASTER);
    esp_err_t err = i2s_new_channel(&chan_cfg, &tx, NULL);
    printf("C61I_TX_NEW err=0x%" PRIx32 " handle=%d\n", (uint32_t)err, tx != NULL);
    printf("NEW:%d\n", err == ESP_OK && tx != NULL ? 1 : 0);
    fflush(stdout);
    if (err != ESP_OK || tx == NULL) {
        return;
    }
    const i2s_std_config_t std_cfg = {
        .clk_cfg = I2S_STD_CLK_DEFAULT_CONFIG(44100),
        .slot_cfg = I2S_STD_PHILIPS_SLOT_DEFAULT_CONFIG(I2S_DATA_BIT_WIDTH_16BIT, I2S_SLOT_MODE_STEREO),
        .gpio_cfg = {
            .mclk = I2S_GPIO_UNUSED,
            .bclk = PIN_BCK,
            .ws = PIN_WS,
            .dout = PIN_TXD,
            .din = I2S_GPIO_UNUSED,
            .invert_flags = {.mclk_inv = false, .bclk_inv = false, .ws_inv = false},
        },
    };
    err = i2s_channel_init_std_mode(tx, &std_cfg);
    printf("C61I_TX_INIT err=0x%" PRIx32 "\n", (uint32_t)err);
    printf("INIT:%d\n", err == ESP_OK ? 1 : 0);
    fflush(stdout);
    if (err == ESP_OK) {
        err = i2s_channel_enable(tx);
        printf("C61I_TX_ENABLE err=0x%" PRIx32 "\n", (uint32_t)err);
        printf("EN:%d\n", err == ESP_OK ? 1 : 0);
        fflush(stdout);
    }
    if (err == ESP_OK) {
        uint8_t pcm[64];
        for (int i = 0; i < 64; i++) {
            pcm[i] = (i & 1) ? 0x40 : 0x80;
        }
        size_t w = 0;
        int ok = 1;
        for (int f = 0; f < 16; f++) {
            w = 0;
            err = i2s_channel_write(tx, pcm, sizeof(pcm), &w, 1000);
            if (err != ESP_OK || w != sizeof(pcm)) {
                ok = 0;
                break;
            }
        }
        printf("C61I_TX_WRITE err=0x%" PRIx32 " bytes=%zu frames=%zu\n",
               (uint32_t)err, w, w / 4);
        printf("W:%d\n", (int)w);
        fflush(stdout);
        if (ok && err == ESP_OK) {
            printf("C61I_TX_OK writes=16\n");
            printf("I2S_FRAMES_SENT\n");
            fflush(stdout);
        }
    }
    if (tx != NULL) {
        esp_err_t e2 = i2s_channel_disable(tx);
        printf("C61I_TX_DISABLE err=0x%" PRIx32 "\n", (uint32_t)e2);
        fflush(stdout);
        e2 = i2s_del_channel(tx);
        printf("C61I_TX_DEL err=0x%" PRIx32 "\n", (uint32_t)e2);
        fflush(stdout);
    }
}

static void stage_rx(void)
{
    printf("MIC_RX_READY\n");
    fflush(stdout);
    i2s_chan_handle_t rx = NULL;
    i2s_chan_config_t chan_cfg = I2S_CHANNEL_DEFAULT_CONFIG(I2S_NUM_0, I2S_ROLE_MASTER);
    chan_cfg.dma_desc_num = 6;
    chan_cfg.dma_frame_num = 64;
    esp_err_t err = i2s_new_channel(&chan_cfg, NULL, &rx);
    printf("C61I_RX_NEW err=0x%" PRIx32 " handle=%d\n", (uint32_t)err, rx != NULL);
    printf("MIC_NEW:%d\n", err == ESP_OK && rx != NULL ? 1 : 0);
    fflush(stdout);
    if (err != ESP_OK || rx == NULL) {
        return;
    }
    i2s_std_config_t std_cfg = {
        .clk_cfg = I2S_STD_CLK_DEFAULT_CONFIG(16000),
        .slot_cfg = I2S_STD_PHILIPS_SLOT_DEFAULT_CONFIG(I2S_DATA_BIT_WIDTH_16BIT, I2S_SLOT_MODE_STEREO),
        .gpio_cfg = {
            .mclk = I2S_GPIO_UNUSED,
            .bclk = PIN_BCK,
            .ws = PIN_WS,
            .dout = I2S_GPIO_UNUSED,
            .din = PIN_RXD,
            .invert_flags = {.mclk_inv = false, .bclk_inv = false, .ws_inv = false},
        },
    };
    std_cfg.slot_cfg.slot_mask = I2S_STD_SLOT_BOTH;
    err = i2s_channel_init_std_mode(rx, &std_cfg);
    printf("C61I_RX_INIT err=0x%" PRIx32 "\n", (uint32_t)err);
    printf("MIC_INIT:%d\n", err == ESP_OK ? 1 : 0);
    fflush(stdout);
    if (err == ESP_OK) {
        err = i2s_channel_enable(rx);
        printf("C61I_RX_ENABLE err=0x%" PRIx32 "\n", (uint32_t)err);
        printf("MIC_EN:%d\n", err == ESP_OK ? 1 : 0);
        fflush(stdout);
    }
    int matched = 0;
    int shown_first8 = 0;
    static int16_t mic_buf[128];
    static int16_t scan[7 + 128];
    int16_t tail[7] = {0};
    int tail_len = 0;
    for (int attempt = 0; err == ESP_OK && attempt < 120 && !matched; attempt++) {
        size_t got = 0;
        esp_err_t rerr = i2s_channel_read(rx, mic_buf, sizeof(mic_buf), &got, 200);
        if (rerr != ESP_OK || got == 0) {
            if (attempt < 3 || attempt % 20 == 19) {
                printf("C61I_RX_READ attempt=%d err=0x%" PRIx32 " bytes=%zu\n",
                       attempt, (uint32_t)rerr, got);
                printf("MIC_READ:%d:%d\n", rerr == ESP_OK ? 1 : 0, (int)got);
                fflush(stdout);
            }
            continue;
        }
        int n = (int)(got / 2);
        if (n > 128) {
            n = 128;
        }
        if (!shown_first8 && n >= 8) {
            shown_first8 = 1;
            printf("C61I_RX_FIRST8:");
            for (int k = 0; k < 8; k++) {
                printf("%s%d", k ? "," : "", (int)mic_buf[k]);
            }
            printf("\n");
            fflush(stdout);
        }
        memcpy(scan, tail, (size_t)tail_len * sizeof(int16_t));
        memcpy(scan + tail_len, mic_buf, (size_t)n * sizeof(int16_t));
        int total = tail_len + n;
        for (int i = 0; i + 8 <= total && !matched; i++) {
            int ok = 1;
            for (int k = 0; k < 8; k++) {
                if (scan[i + k] != k_pat[k]) {
                    ok = 0;
                    break;
                }
            }
            if (ok) {
                matched = 1;
                printf("MIC_RX_OK:");
                for (int k = 0; k < 8; k++) {
                    printf("%s%d", k ? "," : "", (int)scan[i + k]);
                }
                printf("\n");
                fflush(stdout);
            }
        }
        if (n >= 7) {
            tail_len = 7;
            memcpy(tail, mic_buf + n - 7, 7 * sizeof(int16_t));
        } else if (n > 0) {
            memmove(tail, tail + n, (size_t)(tail_len - n) * sizeof(int16_t));
            memcpy(tail + tail_len - n, mic_buf, (size_t)n * sizeof(int16_t));
            tail_len += n;
            if (tail_len > 7) {
                tail_len = 7;
            }
        }
        if (attempt < 3 || attempt % 20 == 19) {
            printf("C61I_RX_READ attempt=%d err=0x%" PRIx32 " bytes=%zu words=%d\n",
                   attempt, (uint32_t)rerr, got, n);
            fflush(stdout);
        }
    }
    if (!matched) {
        printf("C61I_RX_NOMATCH attempts=120 first8_shown=%d\n", shown_first8);
        fflush(stdout);
    }
    esp_err_t e2 = i2s_channel_disable(rx);
    printf("C61I_RX_DISABLE err=0x%" PRIx32 "\n", (uint32_t)e2);
    fflush(stdout);
    e2 = i2s_del_channel(rx);
    printf("C61I_RX_DEL err=0x%" PRIx32 "\n", (uint32_t)e2);
    fflush(stdout);
}

void app_main(void)
{
    printf("C61I_BOOT\n");
    fflush(stdout);
    stage_tx();
    stage_rx();
    printf("C61I_DONE\n");
    fflush(stdout);
    for (;;) {
        vTaskDelay(pdMS_TO_TICKS(1000));
    }
}
