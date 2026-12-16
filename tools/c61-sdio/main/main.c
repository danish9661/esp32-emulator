/* ESP32-C61 SDIO-slave packet-echo firmware (ESP-IDF v5.5.4 sdio_slave driver).
 *
 * Adapted from the proven classic ESP32 guest (FE
 * public/firmware/esp32-sdio-slave-NOTICE.txt, itself reduced from the IDF
 * example examples/peripherals/sdio/slave, public domain / CC0), which the
 * browser cell tests/e2e/esp32-sdio-slave.spec.js proves end to end on the
 * classic chip. The C61 port keeps the classic flow and tokens verbatim:
 * initialize the SLC slave in packet mode, print SDIO_SLAVE_READY, then for
 * each host packet: print SDIO_SLAVE_RX len=<n>, hexdump the received
 * buffer(s) at INFO, send each buffer back verbatim, print
 * SDIO_SLAVE_ECHO_SENT len=<n>, and loop (the classic guest has no
 * deinit/DONE exit; the runner stops the emulator).
 *
 * C61 notes (all sourced, no engine change needed):
 * - SOC_SDIO_SLAVE_SUPPORTED=1 on esp32c61 (IDF v5.5.4
 *   components/soc/esp32c61/include/soc/soc_caps.h:62), and the IDF
 *   sdio_slave example lists ESP32-C61 as a supported target
 *   (examples/peripherals/sdio/slave/README.md).
 * - Packet mode like the c61-sec fixture's SDIO stage
 *   (tools/c61-sec/main/main.c stage_sdio): SDIO_SLAVE_SEND_PACKET.
 *   The classic guest leaves .timing zero-initialised, which is
 *   SDIO_SLAVE_TIMING_PSEND_PSAMPLE (hal/sdio_slave_types.h:30-35),
 *   the same value c61-sec passes explicitly.
 * - SLC/HINF/HOST bases 0x60016000/0x60017000/0x60018000
 *   (soc/esp32c61/register/soc/reg_base.h:25-27; HOST spelled
 *   DR_REG_HOST_BASE there) match the engine shared core's C6 bases,
 *   and every SLC/SLCHOST register offset the driver touches
 *   (TOKEN0 0x60, LEN_CONF 0xf4, LENGTH 0xf8, RX_LINK 0x3c, TX_LINK
 *   0x44, INTVEC_TOHOST 0x5c; HOST TOKEN_RDATA 0x44, INT_RAW 0x50,
 *   PKT_LEN 0x60, CONF_W7 0x8c, INT_CLR 0xd4) is identical between
 *   soc/esp32c6/register/soc/{sdio_slc_reg,sdio_slc_host_reg}.h and
 *   the esp32c61 copies in IDF v5.5.4 (only macro/field renames
 *   differ), so no guest-side workaround is required.
 */
#include <stdio.h>
#include "driver/sdio_slave.h"
#include "esp_log.h"
#include "freertos/task.h"
#include "sdkconfig.h"

#define SDIO_SLAVE_QUEUE_SIZE 11
#define BUFFER_SIZE 128
#define BUFFER_NUM 16

static const char TAG[] = "sdio_slave_echo";

DMA_ATTR uint8_t buffer[BUFFER_NUM][BUFFER_SIZE] = {};

static void event_cb(uint8_t pos)
{
    ESP_EARLY_LOGD(TAG, "event: %d", pos);
    if (pos == 0) {
        sdio_slave_write_reg(0, 0);
    }
}

void app_main(void)
{
    esp_err_t ret;
    sdio_slave_config_t config = {
        .sending_mode = SDIO_SLAVE_SEND_PACKET,
        .send_queue_size = SDIO_SLAVE_QUEUE_SIZE,
        .recv_buffer_size = BUFFER_SIZE,
        .event_cb = event_cb,
    };
#ifdef CONFIG_SDIO_DAT2_DISABLED
    config.flags |= SDIO_SLAVE_FLAG_DAT2_DISABLED;
#endif
    ret = sdio_slave_initialize(&config);
    ESP_ERROR_CHECK(ret);
    sdio_slave_write_reg(0, 0);
    for (int i = 0; i < BUFFER_NUM; i++) {
        sdio_slave_buf_handle_t handle = sdio_slave_recv_register_buf(buffer[i]);
        assert(handle != NULL);
        ret = sdio_slave_recv_load_buf(handle);
        ESP_ERROR_CHECK(ret);
    }
    sdio_slave_set_host_intena(SDIO_SLAVE_HOSTINT_SEND_NEW_PACKET);
    sdio_slave_start();
    printf("SDIO_SLAVE_READY\n");
    fflush(stdout);
    ESP_LOGI(TAG, "slave ready");
    for (;;) {
        const TickType_t non_blocking = 0, blocking = portMAX_DELAY;
        sdio_slave_buf_handle_t recv_queue[BUFFER_NUM];
        int packet_size = 0;
        sdio_slave_buf_handle_t handle;
        ret = sdio_slave_recv_packet(&handle, non_blocking);
        if (ret != ESP_ERR_TIMEOUT) {
            recv_queue[packet_size++] = handle;
            while (ret == ESP_ERR_NOT_FINISHED) {
                ret = sdio_slave_recv_packet(&handle, blocking);
                recv_queue[packet_size++] = handle;
            }
            ESP_ERROR_CHECK(ret);
            int packet_len = 0;
            for (int i = 0; i < packet_size; i++) {
                size_t buf_len;
                sdio_slave_recv_get_buf(recv_queue[i], &buf_len);
                packet_len += (int)buf_len;
            }
            printf("SDIO_SLAVE_RX len=%d\n", packet_len);
            fflush(stdout);
            for (int i = 0; i < packet_size; i++) {
                handle = recv_queue[i];
                size_t length;
                uint8_t *ptr = sdio_slave_recv_get_buf(handle, &length);
                ESP_LOG_BUFFER_HEXDUMP(TAG, ptr, length, ESP_LOG_INFO);
                void *send_args = handle;
                ret = sdio_slave_send_queue(ptr, length, send_args, non_blocking);
                if (ret == ESP_ERR_TIMEOUT) {
                    ESP_LOGE(TAG, "send_queue full, discard received.");
                    ret = sdio_slave_recv_load_buf(handle);
                }
                ESP_ERROR_CHECK(ret);
            }
            printf("SDIO_SLAVE_ECHO_SENT len=%d\n", packet_len);
            fflush(stdout);
        }
        for (;;) {
            void *send_args = NULL;
            ret = sdio_slave_send_get_finished(&send_args, 0);
            sdio_slave_buf_handle_t handle = (sdio_slave_buf_handle_t)send_args;
            if (ret == ESP_ERR_TIMEOUT) break;
            ESP_ERROR_CHECK(ret);
            ret = sdio_slave_recv_load_buf(handle);
            ESP_ERROR_CHECK(ret);
        }
        vTaskDelay(1);
    }
}
