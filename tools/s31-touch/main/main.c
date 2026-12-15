// ESP32-S31 touch stimulus (FIXEDBIN): IDF esp_driver_touch_sens (v3 HW)
// minimal oneshot scan, then bare-register TOUCH_SENS readbacks.
// Driver path mirrors examples/peripherals/touch_sensor/touch_sens_basic:
// new_controller (3 sample configs, V3 defaults) -> new_channel(0,1) ->
// enable -> trigger_oneshot_scanning -> touch_channel_read_data(SMOOTH).
// Channel 0 = GPIO6, channel 1 = GPIO7 (touch_sensor_channel.h, esp32s31).
// Errors are printed, never ESP_ERROR_CHECK-aborted, so a driver/engine
// divergence shows verbatim and the bare-register section still runs.
// Bare registers: control in TOUCH_AON 0x20705000 (MUX0 +0x40 FSM_EN bit29 /
// START_FORCE bit31, MUX1 +0x44 TOUCH_START mask), results in TOUCH_SENS
// 0x20816000 (STATUS_n at +0x14+4n, CHN_STATUS +0x10). Untouched = 1000
// counts in the engine model (esp32s31/src/analog_sensors.rs TouchS31).
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "driver/touch_sens.h"
#include "esp_err.h"

static volatile uint32_t *const AON = (volatile uint32_t *)0x20705000u;
static volatile uint32_t *const SENS = (volatile uint32_t *)0x20816000u;
#define RA(off) AON[(off) / 4]
#define RS(off) SENS[(off) / 4]

static uint32_t measure(int pad)
{
    RA(0x44) = (1u << pad);
    RA(0x40) = (1u << 29) | (1u << 31); // TOUCH_FSM_EN | START_FORCE
    return RS(0x14 + 4 * pad) & 0xffffu;
}

static void driver_section(void)
{
    touch_sensor_handle_t sens = NULL;
    touch_channel_handle_t chan[2] = {NULL, NULL};

    touch_sensor_sample_config_t sample_cfg[TOUCH_SAMPLE_CFG_NUM] = {
        TOUCH_SENSOR_V3_DEFAULT_SAMPLE_CONFIG2(3, 29, 8, 3),
        TOUCH_SENSOR_V3_DEFAULT_SAMPLE_CONFIG2(2, 88, 31, 7),
        TOUCH_SENSOR_V3_DEFAULT_SAMPLE_CONFIG2(3, 10, 31, 7),
    };
    touch_sensor_config_t sens_cfg = TOUCH_SENSOR_DEFAULT_BASIC_CONFIG(TOUCH_SAMPLE_CFG_NUM, sample_cfg);
    esp_err_t err = touch_sensor_new_controller(&sens_cfg, &sens);
    printf("TOUCH_DRV new_controller err=0x%" PRIx32 "\n", (uint32_t)err);
    fflush(stdout);
    if (err != ESP_OK) {
        printf("TOUCH_DRIVER_BAD stage=new_controller\n");
        return;
    }

    touch_channel_config_t chan_cfg = { .active_thresh = {1000, 2500, 5000} };
    const touch_sensor_filter_config_t filt_cfg = TOUCH_SENSOR_DEFAULT_FILTER_CONFIG();
    err = touch_sensor_config_filter(sens, &filt_cfg);
    printf("TOUCH_DRV config_filter err=0x%" PRIx32 "\n", (uint32_t)err);

    for (int i = 0; i < 2; i++) {
        err = touch_sensor_new_channel(sens, i, &chan_cfg, &chan[i]);
        printf("TOUCH_DRV new_channel id=%d err=0x%" PRIx32 "\n", i, (uint32_t)err);
        fflush(stdout);
        if (err != ESP_OK) {
            printf("TOUCH_DRIVER_BAD stage=new_channel\n");
            return;
        }
    }

    err = touch_sensor_enable(sens);
    printf("TOUCH_DRV enable err=0x%" PRIx32 "\n", (uint32_t)err);
    fflush(stdout);
    if (err != ESP_OK) {
        printf("TOUCH_DRIVER_BAD stage=enable\n");
        return;
    }

    int drv_ok = 1;
    for (int rep = 0; rep < 3; rep++) {
        err = touch_sensor_trigger_oneshot_scanning(sens, 2000);
        uint32_t smooth[TOUCH_SAMPLE_CFG_NUM] = {0};
        uint32_t bench[TOUCH_SAMPLE_CFG_NUM] = {0};
        esp_err_t e0 = touch_channel_read_data(chan[0], TOUCH_CHAN_DATA_TYPE_SMOOTH, smooth);
        esp_err_t e1 = touch_channel_read_data(chan[1], TOUCH_CHAN_DATA_TYPE_BENCHMARK, bench);
        printf("TOUCH_RAW rep=%d trig_err=0x%" PRIx32 " ch0_read=0x%" PRIx32 " ch0_smooth0=%" PRIu32
               " ch1_bench_err=0x%" PRIx32 " ch1_bench0=%" PRIu32 "\n",
               rep, (uint32_t)err, (uint32_t)e0, smooth[0], (uint32_t)e1, bench[0]);
        fflush(stdout);
        if (err != ESP_OK || e0 != ESP_OK) drv_ok = 0;
    }
    touch_sensor_disable(sens);
    printf(drv_ok ? "TOUCH_DRIVER_OK\n" : "TOUCH_DRIVER_BAD stage=scan\n");
    fflush(stdout);
}

void app_main(void)
{
    driver_section();

    printf("TOUCH_AON_MUX0=0x%08" PRIx32 " MUX1=0x%08" PRIx32 "\n", RA(0x40), RA(0x44));
    printf("TOUCH_CHN_STATUS_INIT=0x%08" PRIx32 " INT_RAW_INIT=0x%08" PRIx32 "\n", RS(0x10), RS(0x00));
    for (int rep = 0; rep < 3; rep++) {
        uint32_t c0 = measure(0);
        uint32_t c1 = measure(1);
        printf("TOUCH_REG rep=%d pad0=%" PRIu32 " pad1=%" PRIu32 " chn=0x%08" PRIx32 " int_raw=0x%08" PRIx32 "\n",
               rep, c0, c1, RS(0x10), RS(0x00));
        RS(0x0c) = 0xffffffffu;
        fflush(stdout);
    }
    RA(0x44) = 0; // all pads
    RA(0x40) = (1u << 29) | (1u << 31);
    uint32_t first = RS(0x14) & 0xffffu;
    uint32_t last = RS(0x14 + 4 * 14) & 0xffffu;
    printf("TOUCH_ALL chn=0x%08" PRIx32 " int_raw=0x%08" PRIx32 " pad0=%" PRIu32 " pad14=%" PRIu32 "\n",
           RS(0x10), RS(0x00), first, last);

    int ok = (first == 1000 && last == 1000 && (RS(0x10) & (1u << 15)) != 0);
    printf(ok ? "TOUCH_DONE\n" : "TOUCH_BAD\n");
    fflush(stdout);
    for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
}
