// ESP32-S31 ADC stimulus (FIXEDBIN #4): one-shot read on ADC1_CH0
// (GPIO42) + continuous (DIGI/DMA) read on the same channel, via the
// IDF esp_adc drivers. Engine contract (esp32s31/src/analog_sensors.rs
// SarAdcS31, IDF v6.1 adc_reg.h/adc_ll.h): one-shot = SW-triggered
// single pattern item landing in SAR1_DATA_STATUS +0x40 {channel[21:17],
// data[16:0]} with INT_RAW SAR1_DONE; paced DIGI steps feed a 16-word
// FIFO drained by the bus into the LP-AHB-GDMA IN channel (trigger 0),
// framed by DMA_CONF EOF_NUM. A host count seeded via the adc_set_raw
// seam (native CLI --adc-raw 42=N) is what the guest reads back
// verbatim (engine test adc_set_raw_feeds_the_saradc_guest_reads:
// seed 1234 -> SAR1_DATA_STATUS data == 1234). Continuous drain
// end-to-end (GDMA -> driver pool) is exactly what this fixture probes:
// stage errors and parsed samples are printed verbatim either way.
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "esp_adc/adc_continuous.h"
#include "esp_adc/adc_oneshot.h"
#include "esp_err.h"

#define CONT_BUF_BYTES 256

void app_main(void)
{
    printf("ADC_BOOT\n");
    fflush(stdout);

    // --- One-shot: ADC1_CH0 = GPIO42, three conversions. ---
    adc_oneshot_unit_handle_t adc1 = NULL;
    const adc_oneshot_unit_init_cfg_t unit_cfg = {
        .unit_id = ADC_UNIT_1,
        .clk_src = ADC_DIGI_CLK_SRC_DEFAULT,
        .ulp_mode = ADC_ULP_MODE_DISABLE,
    };
    esp_err_t err = adc_oneshot_new_unit(&unit_cfg, &adc1);
    printf("ADC_ONESHOT_UNIT err=0x%" PRIx32 "\n", (uint32_t)err);
    fflush(stdout);
    if (err == ESP_OK) {
        const adc_oneshot_chan_cfg_t chan_cfg = {
            .bitwidth = ADC_BITWIDTH_DEFAULT,
            .atten = ADC_ATTEN_DB_0,
        };
        err = adc_oneshot_config_channel(adc1, ADC_CHANNEL_0, &chan_cfg);
        printf("ADC_ONESHOT_CHAN err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
        for (int i = 0; i < 3; i++) {
            int raw = -1;
            esp_err_t rerr = adc_oneshot_read(adc1, ADC_CHANNEL_0, &raw);
            printf("ADC_ONESHOT i=%d err=0x%" PRIx32 " raw=%d\n", i, (uint32_t)rerr, raw);
            fflush(stdout);
        }
        err = adc_oneshot_del_unit(adc1);
        printf("ADC_ONESHOT_DEL err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }

    // --- Continuous (DIGI + DMA): ADC_UNIT_1 CH0 pattern. ---
    adc_continuous_handle_t cont = NULL;
    const adc_continuous_handle_cfg_t hdl_cfg = {
        .max_store_buf_size = 1024,
        .conv_frame_size = CONT_BUF_BYTES,
    };
    err = adc_continuous_new_handle(&hdl_cfg, &cont);
    printf("ADC_CONT_NEW err=0x%" PRIx32 "\n", (uint32_t)err);
    fflush(stdout);
    if (err == ESP_OK) {
        adc_digi_pattern_config_t pattern[1] = {0};
        pattern[0].atten = ADC_ATTEN_DB_0; // SOC_ADC_ATTEN_NUM=1 on esp32s31: DB_12 rejected at adc_continuous_config
        pattern[0].channel = ADC_CHANNEL_0;
        pattern[0].unit = ADC_UNIT_1;
        pattern[0].bit_width = SOC_ADC_DIGI_MAX_BITWIDTH;
        const adc_continuous_config_t dig_cfg = {
            .pattern_num = 1,
            .adc_pattern = pattern,
            .sample_freq_hz = 20 * 1000,
            .conv_mode = ADC_CONV_SINGLE_UNIT_1,
            .format = ADC_DIGI_OUTPUT_FORMAT_TYPE1,
        };
        err = adc_continuous_config(cont, &dig_cfg);
        printf("ADC_CONT_CFG err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }
    if (err == ESP_OK) {
        err = adc_continuous_start(cont);
        printf("ADC_CONT_START err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }
    if (err == ESP_OK) {
        uint8_t buf[CONT_BUF_BYTES];
        uint32_t total = 0, valid = 0, mn = 0xffffffffu, mx = 0;
        uint64_t sum = 0;
        for (int i = 0; i < 8 && total < 16; i++) {
            uint32_t ret = 0;
            esp_err_t rerr = adc_continuous_read(cont, buf, sizeof(buf), &ret, 500);
            printf("ADC_CONT_READ i=%d err=0x%" PRIx32 " bytes=%" PRIu32 "\n",
                   i, (uint32_t)rerr, ret);
            fflush(stdout);
            if (rerr != ESP_OK || ret == 0) {
                continue;
            }
            adc_continuous_data_t parsed[CONT_BUF_BYTES / SOC_ADC_DIGI_RESULT_BYTES];
            uint32_t n = 0;
            esp_err_t perr = adc_continuous_parse_data(cont, buf, ret, parsed, &n);
            printf("ADC_DIGI_PARSE err=0x%" PRIx32 " n=%" PRIu32 "\n", (uint32_t)perr, n);
            fflush(stdout);
            if (perr != ESP_OK) {
                continue;
            }
            for (uint32_t j = 0; j < n; j++) {
                if (j < 4) {
                    printf("ADC_DIGI_SAMPLE j=%" PRIu32 " unit=%d chan=%d raw=%" PRIu32 " valid=%d\n",
                           j, (int)parsed[j].unit, (int)parsed[j].channel,
                           parsed[j].raw_data, parsed[j].valid ? 1 : 0);
                }
                if (parsed[j].valid) {
                    valid++;
                    sum += parsed[j].raw_data;
                    if (parsed[j].raw_data < mn) mn = parsed[j].raw_data;
                    if (parsed[j].raw_data > mx) mx = parsed[j].raw_data;
                }
                total++;
            }
            if (valid > 0) {
                printf("ADC_DIGI_STATS samples=%" PRIu32 " valid=%" PRIu32 " min=%" PRIu32 " max=%" PRIu32 " sum=%" PRIu64 "\n",
                       total, valid, mn, mx, sum);
            } else {
                printf("ADC_DIGI_STATS samples=%" PRIu32 " valid=0\n", total);
            }
            fflush(stdout);
        }
        err = adc_continuous_stop(cont);
        printf("ADC_CONT_STOP err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }
    if (cont != NULL) {
        err = adc_continuous_deinit(cont);
        printf("ADC_CONT_DEINIT err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }

    printf("ADC_DONE\n");
    fflush(stdout);
    for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
}
