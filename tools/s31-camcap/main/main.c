// ESP32-S31 camera-capture-attempt stimulus (FIXEDBIN #3): extends the
// fixtures#2 s31-cam probe (tools/s31-cam/main/main.c, boot-proved:
// esp_cam_new_dvp_ctlr + enable err=0x0) with start + one receive attempt.
// No SCCB sensor / DVP signal source exists in the engine CLI
// (--cam-image refused on S31, cli/src/lib.rs setup_s31), so a receive
// timeout/short frame is expected evidence, not a pass. LCDCAM base
// 0x20396000: CAM_CTRL +0x04, CAM_CTRL1 +0x08.
//
// Verify-first (resume lane, IDF v6.1 tree):
//  - esp_cam_ctlr_receive(handle, trans, timeout_ms) (esp_cam_ctlr.h:80);
//    trans fields buffer/buflen/received_size (esp_cam_ctlr_types.h:34).
//  - start_trans asserts "no new buffer, and no driver internal buffer"
//    (dvp/src/esp_cam_ctlr_dvp_cam.c:178) when bk_buffer_dis=1 and no
//    on_get_new_trans callback supplies a buffer; with bk_buffer_dis=0
//    esp_cam_new_dvp_ctlr fails ESP_ERR_NO_MEM allocating the internal
//    backup buffer on this heap. The driver-intended path (test_apps/dvp
//    test_dvp_ov2640.c:20-28,110-117) is: register event callbacks whose
//    on_get_new_trans hands the driver a user buffer, then enable+start.
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "driver/gpio.h"
#include "esp_attr.h"
#include "esp_cam_ctlr.h"
#include "esp_cam_ctlr_dvp.h"
#include "esp_err.h"

static volatile uint32_t *const LCDCAM = (volatile uint32_t *)0x20396000u;
#define R(off) LCDCAM[(off) / 4]

#define CAM_W 320
#define CAM_H 240

static esp_cam_ctlr_trans_t s_user_trans;
static volatile int s_new_trans_count;

static bool IRAM_ATTR on_get_new_trans(esp_cam_ctlr_handle_t handle, esp_cam_ctlr_trans_t *trans, void *user_data)
{
    (void)handle;
    esp_cam_ctlr_trans_t *src = (esp_cam_ctlr_trans_t *)user_data;
    trans->buffer = src->buffer;
    trans->buflen = src->buflen;
    s_new_trans_count++;
    return false;
}

static bool IRAM_ATTR on_trans_finished(esp_cam_ctlr_handle_t handle, esp_cam_ctlr_trans_t *trans, void *user_data)
{
    (void)handle;
    (void)trans;
    (void)user_data;
    return false;
}

void app_main(void)
{
    printf("CAM_CTRL_INIT=0x%08" PRIx32 " CAM_CTRL1_INIT=0x%08" PRIx32 "\n", R(0x04), R(0x08));
    fflush(stdout);

    void *buf = malloc((size_t)CAM_W * CAM_H * 2);
    printf("CAM_BUF %s\n", buf != NULL ? "ok" : "null");
    fflush(stdout);
    if (buf == NULL) {
        printf("CAMCAP_BAD stage=alloc\n");
        fflush(stdout);
        for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
    }
    memset(&s_user_trans, 0, sizeof(s_user_trans));
    s_user_trans.buffer = buf;
    s_user_trans.buflen = (size_t)CAM_W * CAM_H * 2;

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
    cfg.bk_buffer_dis = 1; /* user buffer via on_get_new_trans (see header) */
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

    esp_cam_ctlr_evt_cbs_t cbs = {
        .on_get_new_trans = on_get_new_trans,
        .on_trans_finished = on_trans_finished,
    };
    err = esp_cam_ctlr_register_event_callbacks(handle, &cbs, &s_user_trans);
    printf("CAM_CBS err=0x%" PRIx32 "\n", (uint32_t)err);
    fflush(stdout);

    err = esp_cam_ctlr_enable(handle);
    printf("CAM_ENABLE err=0x%" PRIx32 "\n", (uint32_t)err);
    fflush(stdout);

    err = esp_cam_ctlr_start(handle);
    printf("CAM_START err=0x%" PRIx32 " new_trans=%d\n", (uint32_t)err, s_new_trans_count);
    printf("CAM_CTRL_AFTER_START=0x%08" PRIx32 " CAM_CTRL1_AFTER_START=0x%08" PRIx32 "\n", R(0x04), R(0x08));
    fflush(stdout);

    if (err == ESP_OK) {
        esp_cam_ctlr_trans_t trans;
        memset(&trans, 0, sizeof(trans));
        trans.buffer = buf;
        trans.buflen = (size_t)CAM_W * CAM_H * 2;
        esp_err_t rerr = esp_cam_ctlr_receive(handle, &trans, 200);
        printf("CAM_RECV err=0x%" PRIx32 " recv_size=%u new_trans=%d\n",
               (uint32_t)rerr, (unsigned)trans.received_size, s_new_trans_count);
        fflush(stdout);
        esp_err_t serr = esp_cam_ctlr_stop(handle);
        printf("CAM_STOP err=0x%" PRIx32 "\n", (uint32_t)serr);
    } else {
        printf("CAM_RECV skipped start_failed\n");
    }
    free(buf);
    printf("CAMCAP_DONE\n");
    fflush(stdout);
    for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
}
