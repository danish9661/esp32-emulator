// ESP32-S31 DAC latch stimulus (FIXEDBIN): LP DAC DC latch + ADC2 readback.
// LP DAC base 0x2081a000 (dac_reg.h): PAD_CFG +0x00 (XPD_PAD1 bit1,
// XPD_PAD2 bit8), DATA_OUTPUT_CFG +0x10 (PADn_DATA_SEL bits 0/1), SINTX_DATA
// +0x1c (DC_1 [11:0], DC_2 [23:12]), INT_RAW +0x30, DATE +0x3fc.
// At the IDF v6.1 pin the engine model (esp32s31/src/analog_sensors.rs
// DacS31) is a sourced register latch: writes stick, sintx_dc() exposes the
// latched codes; PDMA streaming stays blocked (see evidence doc). The IDF
// dac_oneshot driver is audited in the evidence doc; the latch written here
// is the register the oneshot path ultimately programs.
// ADC2 readback uses the IDF adc_oneshot driver on ADC2_CH0 (GPIO50). The
// engine does not feed the DAC latch into the SARADC analog inputs, so the
// ADC2 code reads the undriven pad (0) — printed verbatim either way.
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "esp_adc/adc_oneshot.h"
#include "esp_err.h"

static volatile uint32_t *const DAC = (volatile uint32_t *)0x2081a000u;
#define R(off) DAC[(off) / 4]

void app_main(void)
{
    printf("DAC_DATE=0x%08" PRIx32 " INT_RAW_INIT=0x%08" PRIx32 "\n", R(0x3fc), R(0x30));

    R(0x00) = (1u << 1) | (1u << 8); // PAD_CFG: XPD_PAD1 | XPD_PAD2
    R(0x10) = 0;                     // DATA_OUTPUT_CFG: SINTX (DC) data select
    printf("DAC_PAD_CFG=0x%08" PRIx32 " DATA_OUTPUT_CFG=0x%08" PRIx32 "\n", R(0x00), R(0x10));

    // Latch DC_1=0x800, DC_2=0x123 (the engine unit-test vector).
    R(0x1c) = 0x800u | (0x123u << 12);
    uint32_t rb = R(0x1c);
    printf("DAC_LATCH1 val=0x%08" PRIx32 " dc1=0x%" PRIx32 " dc2=0x%" PRIx32 "\n", rb, rb & 0xfffu, (rb >> 12) & 0xfffu);

    // Latch DC_1=0, DC_2=0xfff and confirm the latch follows.
    R(0x1c) = (0xfffu << 12);
    rb = R(0x1c);
    printf("DAC_LATCH2 val=0x%08" PRIx32 " dc1=0x%" PRIx32 " dc2=0x%" PRIx32 "\n", rb, rb & 0xfffu, (rb >> 12) & 0xfffu);

    // Restore mid-scale on DC_1 for the ADC2 readback below.
    R(0x1c) = 0x800u;
    printf("DAC_LATCH3 val=0x%08" PRIx32 "\n", R(0x1c));

    // ADC2 oneshot readback (GPIO50 = ADC2_CH0), three conversions.
    adc_oneshot_unit_handle_t adc2 = NULL;
    const adc_oneshot_unit_init_cfg_t unit_cfg = { .unit_id = ADC_UNIT_2, .clk_src = ADC_DIGI_CLK_SRC_DEFAULT, .ulp_mode = ADC_ULP_MODE_DISABLE };
    esp_err_t err = adc_oneshot_new_unit(&unit_cfg, &adc2);
    printf("ADC2_UNIT err=0x%" PRIx32 "\n", (uint32_t)err);
    if (err == ESP_OK) {
        const adc_oneshot_chan_cfg_t chan_cfg = { .bitwidth = ADC_BITWIDTH_DEFAULT, .atten = ADC_ATTEN_DB_0 };
        err = adc_oneshot_config_channel(adc2, ADC_CHANNEL_0, &chan_cfg);
        printf("ADC2_CHAN err=0x%" PRIx32 "\n", (uint32_t)err);
        for (int i = 0; i < 3; i++) {
            int raw = -1;
            esp_err_t rerr = adc_oneshot_read(adc2, ADC_CHANNEL_0, &raw);
            printf("ADC2_RAW i=%d err=0x%" PRIx32 " raw=%d\n", i, (uint32_t)rerr, raw);
            fflush(stdout);
        }
    }

    int ok = ((R(0x1c) & 0xfffu) == 0x800u);
    printf(ok ? "DAC_DONE\n" : "DAC_BAD\n");
    fflush(stdout);
    for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
}
