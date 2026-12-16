// ESP32-S31 camera-capture CORRECTED stimulus (FIXEDBIN #7): the
// fixtures#3 s31-camcap guest fixed exactly per
// docs/evidence/s31-camcap-0x106/README.md ("What a corrected
// fixture needs"), whose pinpoint was:
//   1. CAM_START err=0x106 came from esp_cache_msync() in
//      esp_cam_ctlr_dvp_start_trans refusing the INTERNAL-SRAM
//      frame buffer: cache_ll_vaddr_to_cache_level_id is valid
//      only for SOC_DRAM_FLASH [0x40000000,0x44000000) or
//      SOC_DRAM_PSRAM [0x50000000,0x54000000). On S31 v6.1 the DVP
//      frame buffer therefore MUST be in PSRAM (or flash window).
//   2. pin_dont_init=1 without ever calling
//      esp_cam_ctlr_dvp_init meant cam_ll_enable_bus_clock never
//      ran, so LCDCAM stayed clock-gated (engine correctly dropped
//      the CAM_CTRL writes).
// Corrections applied here (evidence recipe, verbatim):
//   - Call esp_cam_ctlr_dvp_init(0, clk_src, &pin_cfg) BEFORE
//     esp_cam_new_dvp_ctlr (pin_dont_init stays 1, which is the
//     documented "users have called esp_cam_ctlr_dvp_init before"
//     combination, esp_cam_ctlr_dvp.h:75). The declaration lives
//     in the exported dvp/include/esp_private/esp_cam_dvp.h and
//     the impl enables the LCDCAM bus clock + selects the clock
//     source (esp_cam_ctlr_dvp_cam.c:322 ff; NC pins are skipped
//     by DVP_CAM_CONFIG_INPUT_PIN).
//   - Allocate the frame buffer with
//     esp_cam_ctlr_alloc_buffer(handle, size,
//     MALLOC_CAP_SPIRAM|MALLOC_CAP_DMA) -- the driver wrapper the
//     upstream dvp test app uses (test_dvp_ov2640.c:81); its impl
//     heap_caps_aligned_calloc's at the DMA ext-mem alignment.
//     Requires a PSRAM board at runtime (CONFIG_SPIRAM=y octal in
//     sdkconfig.defaults, boards: coreboard1 16 MiB die) so the
//     buffer address lands in the 0x50000000 PSRAM window and
//     esp_ptr_external_ram(buf)==1.
// Everything else (callbacks, bk_buffer_dis=1, enable/start) is the
// s31-camcap guest unchanged, except completion: esp_cam_ctlr_receive()
// is unsupported on the DVP driver (no base.receive installed), so this
// guest waits on on_trans_finished (GDMA EOF) instead — see s_frame_done.
// The engine supplies a synthetic DVP source at the armed descriptor
// capacity when the board has no sensor model (agent/s31-dvp-source).
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "freertos/semphr.h"
#include "driver/gpio.h"
#include "esp_attr.h"
#include "esp_cam_ctlr.h"
#include "esp_cam_ctlr_dvp.h"
#include "esp_err.h"
#include "esp_heap_caps.h"
#include "esp_memory_utils.h"
#include "esp_private/esp_cam_dvp.h"

static volatile uint32_t *const LCDCAM = (volatile uint32_t *)0x20396000u;
#define R(off) LCDCAM[(off) / 4]

#define CAM_W 320
#define CAM_H 240

static esp_cam_ctlr_trans_t s_user_trans;
static volatile int s_new_trans_count;
/* Frame-completion latch: the DVP driver installs no base.receive
 * (esp_cam_ctlr_dvp_cam.c base ops), so esp_cam_ctlr_receive() returns
 * ESP_ERR_NOT_SUPPORTED by design; the sourced completion path is
 * on_trans_finished, fired from the GDMA on_recv_eof ISR after
 * esp_cam_ctlr_dvp_start_trans re-arms the next buffer. */
static SemaphoreHandle_t s_frame_done;
static volatile int s_finished_count;
static volatile uint32_t s_last_recv_size;
static volatile uint32_t s_frame_cksum;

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
    (void)user_data;
    /* FNV-1a over the completed frame (ISR context; buffer is stable here
     * because the engine scatters the next frame only on a later tick). */
    uint32_t h = 2166136261u;
    const uint8_t *p = trans->buffer;
    for (uint32_t i = 0; i < trans->received_size; i++) {
        h ^= p[i];
        h *= 16777619u;
    }
    s_frame_cksum = h;
    s_last_recv_size = trans->received_size;
    s_finished_count++;
    BaseType_t hpw = pdFALSE;
    if (s_frame_done) {
        xSemaphoreGiveFromISR(s_frame_done, &hpw);
    }
    return hpw == pdTRUE;
}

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

    /* Correction 2 (evidence recipe item 1): dvp_init before new. */
    esp_err_t derr = esp_cam_ctlr_dvp_init(0, CAM_CLK_SRC_DEFAULT, &pin_cfg);
    printf("CAM_DVP_INIT err=0x%" PRIx32 "\n", (uint32_t)derr);
    printf("CAM_CTRL_AFTER_DVP_INIT=0x%08" PRIx32 " CAM_CTRL1_AFTER_DVP_INIT=0x%08" PRIx32 "\n", R(0x04), R(0x08));
    fflush(stdout);

    esp_cam_ctlr_dvp_config_t cfg;
    memset(&cfg, 0, sizeof(cfg));
    cfg.ctlr_id = 0;
    cfg.clk_src = CAM_CLK_SRC_DEFAULT;
    cfg.h_res = CAM_W;
    cfg.v_res = CAM_H;
    cfg.input_data_color_type = CAM_CTLR_COLOR_RGB565;
    cfg.output_data_color_type = CAM_CTLR_COLOR_RGB565;
    cfg.cam_data_width = 8;
    cfg.pin_dont_init = 1; /* we called esp_cam_ctlr_dvp_init above */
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
        printf("CAMCAP2_BAD stage=new err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
        for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
    }

    /* Correction 1 (evidence recipe item 2): PSRAM|DMA frame buffer. */
    void *buf = esp_cam_ctlr_alloc_buffer(handle, (size_t)CAM_W * CAM_H * 2,
                                          MALLOC_CAP_SPIRAM | MALLOC_CAP_DMA);
    printf("CAM_BUF_PSRAM ptr=%p ext_ram=%d ok=%d\n", buf,
           buf != NULL ? (int)esp_ptr_external_ram(buf) : -1, buf != NULL ? 1 : 0);
    printf("CAM_BUF %s\n", buf != NULL ? "ok" : "null");
    fflush(stdout);
    if (buf == NULL) {
        printf("CAMCAP2_BAD stage=alloc_psram\n");
        fflush(stdout);
        for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
    }
    memset(&s_user_trans, 0, sizeof(s_user_trans));
    s_user_trans.buffer = buf;
    s_user_trans.buflen = (size_t)CAM_W * CAM_H * 2;
    s_frame_done = xSemaphoreCreateBinary();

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
        /* No esp_cam_ctlr_receive poll: DVP has no base.receive (see the
         * s_frame_done declaration). Wait for the GDMA-EOF completion
         * callback instead; 5 s covers the engine's 10 fps frame cadence
         * plus boot jitter, and a timeout prints CAM_FRAME_TIMEOUT. */
        BaseType_t got = xSemaphoreTake(s_frame_done, pdMS_TO_TICKS(5000));
        if (got == pdTRUE) {
            printf("CAM_FRAME count=%d recv_size=%u cksum=%08" PRIx32 " new_trans=%d\n",
                   s_finished_count, (unsigned)s_last_recv_size, s_frame_cksum, s_new_trans_count);
        } else {
            printf("CAM_FRAME_TIMEOUT count=%d new_trans=%d\n", s_finished_count, s_new_trans_count);
        }
        fflush(stdout);
        esp_err_t serr = esp_cam_ctlr_stop(handle);
        printf("CAM_STOP err=0x%" PRIx32 "\n", (uint32_t)serr);
    } else {
        printf("CAM_RECV skipped start_failed\n");
    }
    heap_caps_free(buf);
    printf("CAMCAP_DONE\nCAMCAP2_DONE\n");
    fflush(stdout);
    for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
}
