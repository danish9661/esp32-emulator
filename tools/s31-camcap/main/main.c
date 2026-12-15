// ESP32-S31 camera-capture-attempt stimulus (FIXEDBIN #3): extends the
// fixtures#2 s31-cam probe (tools/s31-cam/main/main.c, boot-proved:
// esp_cam_new_dvp_ctlr + enable err=0x0) with esp_cam_ctlr_start + one
// esp_cam_ctlr_receive attempt. No SCCB sensor / DVP signal source exists
// in the engine CLI (--cam-image refused on S31, cli/src/lib.rs
// setup_s31), so a receive timeout/short frame is expected evidence, not
// a pass. VERIFY-FIRST at resume: grep the IDF pin tree for the exact
// esp_cam_ctlr_receive / esp_cam_ctlr_trans_t signature (esp_cam_ctlr.h)
// before the first build. LCDCAM base 0x20396000: CAM_CTRL +0x04,
// CAM_CTRL1 +0x08.
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "driver/gpio.h"
#include "esp_cam_ctlr.h"
#include "esp_cam_ctlr_dvp.h"
#include "esp_err.h"

static volatile uint32_t *const LCDCAM = (volatile uint32_t *)0x20396000u;
#define R(off) LCDCAM[(off) / 4]

#define CAM_W 320
#define CAM_H 240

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
    cfg.h_res = CAM_W;
    cfg.v_res = CAM_H;
    cfg.input_data_color_type = CAM_CTLR_COLOR_RGB565;
    cfg.output_data_color_type = CAM_CTLR_COLOR_RGB565;
    cfg.cam_data_width = 8;
    cfg.pin_dont_init = 1;
    cfg.pin = &pin_cfg;
    cfg.bk_buffer_dis = 1;
    cfg.dma_burst_size = 128;
    cfg.xclk_freq = 20000000;

    esp_cam_ctlr_handle_t handle = NULL;
    esp_err_t err = esp_cam_new_dvp_ctlr(&cfg, &handle);
    printf("CAM_NEW err=0x%" PRIx32 " handle=%p\n", (uint32_t)err, (void *)handle);
    printf("CAM_CTRL_AFTER_NEW=0x%08" PRIx32 " CAM_CTRL1_AFTER=0x%08" PRIx32 "\n", R(0x04), R(0x08));
    fflush(stdout);
    if (err != ESP_OK || handle == NULL) {
        printf("CAMCAP_BAD stage=new err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
        for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
    }

    err = esp_cam_ctlr_enable(handle);
    printf("CAM_ENABLE err=0x%" PRIx32 "\n", (uint32_t)err);
    fflush(stdout);

    err = esp_cam_ctlr_start(handle);
    printf("CAM_START err=0x%" PRIx32 "\n", (uint32_t)err);
    printf("CAM_CTRL_AFTER_START=0x%08" PRIx32 " CAM_CTRL1_AFTER_START=0x%08" PRIx32 "\n", R(0x04), R(0x08));
    fflush(stdout);

    void *buf = malloc((size_t)CAM_W * CAM_H * 2);
    if (err == ESP_OK && buf != NULL) {
        esp_cam_ctlr_trans_t trans;
        memset(&trans, 0, sizeof(trans));
        trans.buffer = buf;
        trans.buflen = (size_t)CAM_W * CAM_H * 2;
        esp_err_t rerr = esp_cam_ctlr_receive(handle, &trans, 200);
        printf("CAM_RECV err=0x%" PRIx32 " recv_size=%u\n", (uint32_t)rerr, (unsigned)trans.recv_size);
        fflush(stdout);
        esp_err_t serr = esp_cam_ctlr_stop(handle);
        printf("CAM_STOP err=0x%" PRIx32 "\n", (uint32_t)serr);
    } else {
        printf("CAM_RECV skipped start_or_alloc_failed\n");
    }
    free(buf);
    printf("CAMCAP_DONE\n");
    fflush(stdout);
    for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
}
