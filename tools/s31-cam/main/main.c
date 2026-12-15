// ESP32-S31 camera-probe stimulus (FIXEDBIN): IDF esp_driver_cam DVP
// controller creation/enable attempt (no sensor on SCCB — init-side only).
// SOC_LCDCAM_CAM_SUPPORTED=1 for esp32s31 at the v6.1 pin, and
// esp_driver_cam/CMakeLists.txt compiles dvp/src/esp_cam_ctlr_dvp_cam.c +
// esp_cam_ctlr_dvp_gdma.c under that cap. pin_dont_init=1 skips GPIO pin
// setup (no sensor wired in the emulator); h_res/v_res are nominal.
// LCDCAM base 0x20396000: CAM_CTRL +0x04, CAM_CTRL1 +0x08 (lcd_cam_reg.h;
// engine esp32s31/src/lcdcam.rs stores cam_ctrl/cam_ctrl1).
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "driver/gpio.h"
#include "esp_cam_ctlr.h"
#include "esp_cam_ctlr_dvp.h"
#include "esp_err.h"

static volatile uint32_t *const LCDCAM = (volatile uint32_t *)0x20396000u;
#define R(off) LCDCAM[(off) / 4]

void app_main(void)
{
    printf("CAM_CTRL_INIT=0x%08" PRIx32 " CAM_CTRL1_INIT=0x%08" PRIx32 "\n", R(0x04), R(0x08));
    fflush(stdout);

    esp_cam_ctlr_dvp_pin_config_t pin_cfg;
    memset(&pin_cfg, 0, sizeof(pin_cfg));
    pin_cfg.data_width = CAM_CTLR_DATA_WIDTH_8;
    for (int i = 0; i < ESP_CAM_CTLR_DVP_DATA_SIG_NUM; i++) pin_cfg.data_io[i] = GPIO_NUM_NC;
    pin_cfg.vsync_io = GPIO_NUM_NC;
    pin_cfg.de_io = GPIO_NUM_NC;
    pin_cfg.pclk_io = GPIO_NUM_NC;
    pin_cfg.xclk_io = GPIO_NUM_NC;

    esp_cam_ctlr_dvp_config_t cfg;
    memset(&cfg, 0, sizeof(cfg));
    cfg.ctlr_id = 0;
    cfg.clk_src = CAM_CLK_SRC_DEFAULT;
    cfg.h_res = 320;
    cfg.v_res = 240;
    cfg.input_data_color_type = CAM_CTLR_COLOR_RGB565;
    cfg.output_data_color_type = CAM_CTLR_COLOR_RGB565;
    cfg.cam_data_width = 8;
    cfg.pin_dont_init = 1;
    cfg.pin = &pin_cfg;
    cfg.bk_buffer_dis = 1;
    cfg.dma_burst_size = 128;
    cfg.xclk_freq = 20000000; // driver validates nonzero even with pin_dont_init

    esp_cam_ctlr_handle_t handle = NULL;
    esp_err_t err = esp_cam_new_dvp_ctlr(&cfg, &handle);
    printf("CAM_NEW err=0x%" PRIx32 " handle=%p\n", (uint32_t)err, (void *)handle);
    printf("CAM_CTRL_AFTER_NEW=0x%08" PRIx32 " CAM_CTRL1_AFTER=0x%08" PRIx32 "\n", R(0x04), R(0x08));
    fflush(stdout);

    if (err == ESP_OK && handle != NULL) {
        err = esp_cam_ctlr_enable(handle);
        printf("CAM_ENABLE err=0x%" PRIx32 "\n", (uint32_t)err);
        printf("CAM_CTRL_AFTER_EN=0x%08" PRIx32 " CAM_CTRL1_AFTER_EN=0x%08" PRIx32 "\n", R(0x04), R(0x08));
        fflush(stdout);
        printf("CAM_DONE\n");
    } else if (err == ESP_OK) {
        printf("CAM_DONE\n"); // created without handle (unexpected)
    } else {
        printf("CAM_BAD err=0x%" PRIx32 "\n", (uint32_t)err);
    }
    fflush(stdout);
    for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
}
