// ESP32-C61 ADC continuous (DIGI/DMA) stimulus fixture: one-shot
// read on ADC1_CH0 (GPIO1) + continuous read on the same channel,
// via the IDF v5.5.4 esp_adc drivers (target esp32c61). Mirrors the
// S31 fixture#4 guest (tools/s31-adc/main/main.c, ADC_CONT stages):
// same 1-pattern / 20 kHz / TYPE1-request / 256-byte frame shape and
// the same ADC_DIGI_STATS token, prefixed C61_ and extended with
// eof= (successful conversion frames read; one adc_continuous_read
// return == one DMA frame == one EOF_NUM boundary).
//
// Channel/attenuation choices (IDF v5.5.4 esp32c61 headers):
// - ADC1_CH0 = GPIO1 (soc/esp32c61/include/soc/adc_channel.h:8-9;
//   the full map is CH0=GPIO1, CH1=GPIO3, CH2=GPIO4, CH3=GPIO5).
//   CH0 mirrors both the S31 continuous guest (ADC1_CH0) and the
//   c61-core one-shot stage (ADC1_CH0/GPIO1, already LIVE), and
//   GPIO1 is not a boot-strap pad (straps are GPIO3/4/8/9,
//   esp32c61/src/periph.rs STRAP_PINS), so a later FE potentiometer
//   on GPIO1 cannot disturb the reset strap word. GPIO1 is in the
//   FE runner's C61 adcPins [1,3,4,5] and the engine adc_set_raw
//   accept set {1,3,4,5} (esp32c61/src/soc.rs adc_set_raw).
// - Attenuation DB_12: SOC_ADC_ATTEN_NUM=4 on esp32c61
//   (soc/soc_caps.h:83), so DB_12 is valid for both the one-shot
//   and DIGI pattern paths (the S31 guest's DB_0 was forced by
//   SOC_ADC_ATTEN_NUM=1 there). DB_12 matches the c61-core
//   one-shot stage and the proven C3/C6 continuous guest shape.
// - bit_width = SOC_ADC_DIGI_MAX_BITWIDTH = 12 on esp32c61
//   (soc_caps.h:88), forced non-zero as IDF 5.5 requires.
//
// Engine contract (esp32c61/src/periph.rs:918 SarAdc::new_c61 ->
// esp-periph/src/sar_adc.rs): C61 reuses the C6 DIGI layout
// (DMA_CONF +0x50 EOF_NUM, PATT_TAB +0x18, DATA +0x2c, INT block
// +0x40..0x4c) with the C61 pin table adc_pin() (ch0->GPIO1).
// Conversions paced by TIMER_TARGET fill a 16-word FIFO that the
// bus drains into the GDMA IN channel of trigger 8
// (GDMA_TRIG_PERIPH_ADC0, esp32c61/src/bus.rs adc_dma_step),
// framed by DMA_CONF EOF_NUM (digi_eof_num). Native stimulus is
// the CLI --adc-raw 1=N seam (same approach as the S31 native
// boot --adc-raw 42=1234); unseeded, the undriven pad converts
// through the same analog seam with whatever default code the
// model yields. Stage errors and parsed samples are printed
// verbatim either way; the guest never aborts on error.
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
    printf("C61_ADC_BOOT\n");
    fflush(stdout);

    // --- One-shot: ADC1_CH0 = GPIO1, three conversions. ---
    adc_oneshot_unit_handle_t adc1 = NULL;
    const adc_oneshot_unit_init_cfg_t unit_cfg = {
        .unit_id = ADC_UNIT_1,
        .clk_src = ADC_DIGI_CLK_SRC_DEFAULT,
        .ulp_mode = ADC_ULP_MODE_DISABLE,
    };
    esp_err_t err = adc_oneshot_new_unit(&unit_cfg, &adc1);
    printf("C61_ADC_ONESHOT_UNIT err=0x%" PRIx32 "\n", (uint32_t)err);
    fflush(stdout);
    if (err == ESP_OK) {
        const adc_oneshot_chan_cfg_t chan_cfg = {
            .bitwidth = ADC_BITWIDTH_DEFAULT,
            .atten = ADC_ATTEN_DB_12,
        };
        err = adc_oneshot_config_channel(adc1, ADC_CHANNEL_0, &chan_cfg);
        printf("C61_ADC_ONESHOT_CHAN err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
        for (int i = 0; i < 3; i++) {
            int raw = -1;
            esp_err_t rerr = adc_oneshot_read(adc1, ADC_CHANNEL_0, &raw);
            printf("C61_ADC_ONESHOT i=%d err=0x%" PRIx32 " raw=%d\n", i, (uint32_t)rerr, raw);
            fflush(stdout);
        }
        err = adc_oneshot_del_unit(adc1);
        printf("C61_ADC_ONESHOT_DEL err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }

    // --- Continuous (DIGI + DMA): ADC_UNIT_1 CH0 pattern. ---
    adc_continuous_handle_t cont = NULL;
    const adc_continuous_handle_cfg_t hdl_cfg = {
        .max_store_buf_size = 1024,
        .conv_frame_size = CONT_BUF_BYTES,
    };
    err = adc_continuous_new_handle(&hdl_cfg, &cont);
    printf("C61_ADC_CONT_NEW err=0x%" PRIx32 "\n", (uint32_t)err);
    fflush(stdout);
    if (err == ESP_OK) {
        adc_digi_pattern_config_t pattern[1] = {0};
        pattern[0].atten = ADC_ATTEN_DB_12;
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
        printf("C61_ADC_CONT_CFG err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }
    if (err == ESP_OK) {
        err = adc_continuous_start(cont);
        printf("C61_ADC_CONT_START err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }
    if (err == ESP_OK) {
        uint8_t buf[CONT_BUF_BYTES];
        uint32_t total = 0, valid = 0, mn = 0xffffffffu, mx = 0, eof = 0;
        uint64_t sum = 0;
        for (int i = 0; i < 8 && total < 16; i++) {
            uint32_t ret = 0;
            esp_err_t rerr = adc_continuous_read(cont, buf, sizeof(buf), &ret, 500);
            printf("C61_ADC_CONT_READ i=%d err=0x%" PRIx32 " bytes=%" PRIu32 "\n",
                   i, (uint32_t)rerr, ret);
            fflush(stdout);
            if (rerr != ESP_OK || ret == 0) {
                continue;
            }
            eof++; // one successful read == one conversion frame (EOF_NUM boundary)
            adc_continuous_data_t parsed[CONT_BUF_BYTES / SOC_ADC_DIGI_RESULT_BYTES];
            uint32_t n = 0;
            esp_err_t perr = adc_continuous_parse_data(cont, buf, ret, parsed, &n);
            printf("C61_ADC_DIGI_PARSE err=0x%" PRIx32 " n=%" PRIu32 "\n", (uint32_t)perr, n);
            fflush(stdout);
            if (perr != ESP_OK) {
                continue;
            }
            for (uint32_t j = 0; j < n; j++) {
                if (j < 4) {
                    printf("C61_ADC_DIGI_SAMPLE j=%" PRIu32 " unit=%d chan=%d raw=%" PRIu32 " valid=%d\n",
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
                printf("C61_ADC_DIGI_STATS samples=%" PRIu32 " valid=%" PRIu32 " min=%" PRIu32 " max=%" PRIu32 " sum=%" PRIu64 " eof=%" PRIu32 "\n",
                       total, valid, mn, mx, sum, eof);
            } else {
                printf("C61_ADC_DIGI_STATS samples=%" PRIu32 " valid=0 eof=%" PRIu32 "\n", total, eof);
            }
            fflush(stdout);
        }
        err = adc_continuous_stop(cont);
        printf("C61_ADC_CONT_STOP err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }
    if (cont != NULL) {
        err = adc_continuous_deinit(cont);
        printf("C61_ADC_CONT_DEINIT err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }

    printf("C61_ADC_DONE\n");
    fflush(stdout);
    for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
}
