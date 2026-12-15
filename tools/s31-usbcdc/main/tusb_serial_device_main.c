/*
 * ESP32-S31 USB-OTG TinyUSB CDC-ACM device stimulus (FIXEDBIN #7).
 *
 * Adapted from the upstream IDF v6.1 example at
 * examples/peripherals/usb/device/tusb_serial_device (the v6.1 home
 * of the former examples/usb/device/tinyusb virtual-comport example;
 * its README lists ESP32-S31 as a supported target and the pytest
 * parametrizes esp32s31). Upstream flow is preserved: queue create,
 * tinyusb_driver_install(TINYUSB_DEFAULT_CONFIG()), cdcacm_init on
 * TINYUSB_CDC_ACM_0, line-state callback registration, echo loop.
 * Adaptations for this fixture: project/binary name s31_usbcdc,
 * captured esp_err_t printed as USBCDC_* tokens on UART0 (upstream
 * uses ESP_ERROR_CHECK aborts), and the same echo behaviour. The
 * upstream ESP_LOGI lines (TAG "example") are kept verbatim.
 *
 * Engine contract: DWC2 HS core at DR_REG_USB_OTGHS_BASE 0x20300000
 * (esp32s31 bus.rs, Dwc2::esp32p4_hs config). S31 has only the USB
 * 2.0 PHY on dedicated pins 44/45 (upstream usb README pin table),
 * so no GPIO PHY remapping is configured. Native CLI boot has no
 * USB host to enumerate against: the proof here is driver install +
 * CDC init tokens with no fault loop; enumeration needs the FE
 * usbAttach/gadget cell (see docs/evidence/s31-fixtures7/README.md).
 */
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "esp_log.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "freertos/queue.h"
#include "tinyusb.h"
#include "tinyusb_default_config.h"
#include "tinyusb_cdc_acm.h"
#include "sdkconfig.h"

static const char *TAG = "example";
static uint8_t rx_buf[CONFIG_TINYUSB_CDC_RX_BUFSIZE + 1];

/**
 * @brief Application Queue
 */
static QueueHandle_t app_queue;
typedef struct {
    uint8_t buf[CONFIG_TINYUSB_CDC_RX_BUFSIZE + 1];     // Data buffer
    size_t buf_len;                                     // Number of bytes received
    uint8_t itf;                                        // Index of CDC device interface
} app_message_t;

/**
 * @brief CDC device RX callback
 *
 * CDC device signals, that new data were received
 *
 * @param[in] itf   CDC device index
 * @param[in] event CDC event type
 */
void tinyusb_cdc_rx_callback(int itf, cdcacm_event_t *event)
{
    /* initialization */
    size_t rx_size = 0;

    /* read */
    esp_err_t ret = tinyusb_cdcacm_read(itf, rx_buf, CONFIG_TINYUSB_CDC_RX_BUFSIZE, &rx_size);
    if (ret == ESP_OK) {

        app_message_t tx_msg = {
            .buf_len = rx_size,
            .itf = itf,
        };

        memcpy(tx_msg.buf, rx_buf, rx_size);
        xQueueSend(app_queue, &tx_msg, 0);
    } else {
        ESP_LOGE(TAG, "Read Error");
    }
}

/**
 * @brief CDC device line change callback
 *
 * CDC device signals, that the DTR, RTS states changed
 *
 * @param[in] itf   CDC device index
 * @param[in] event CDC event type
 */
void tinyusb_cdc_line_state_changed_callback(int itf, cdcacm_event_t *event)
{
    int dtr = event->line_state_changed_data.dtr;
    int rts = event->line_state_changed_data.rts;
    ESP_LOGI(TAG, "Line state changed on channel %d: DTR:%d, RTS:%d", itf, dtr, rts);
    printf("USBCDC_LINE itf=%d dtr=%d rts=%d\n", itf, dtr, rts);
    fflush(stdout);
}

void app_main(void)
{
    printf("USBCDC_BOOT\n");
    fflush(stdout);
    // Create FreeRTOS primitives
    app_queue = xQueueCreate(5, sizeof(app_message_t));
    assert(app_queue);
    app_message_t msg;

    ESP_LOGI(TAG, "USB initialization");
    const tinyusb_config_t tusb_cfg = TINYUSB_DEFAULT_CONFIG();
    esp_err_t err = tinyusb_driver_install(&tusb_cfg);
    printf("USBCDC_INSTALL err=0x%x\n", (unsigned)err);
    fflush(stdout);
    if (err != ESP_OK) {
        printf("USBCDC_BAD stage=install err=0x%x\n", (unsigned)err);
        fflush(stdout);
        for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
    }

    tinyusb_config_cdcacm_t acm_cfg = {
        .cdc_port = TINYUSB_CDC_ACM_0,
        .callback_rx = &tinyusb_cdc_rx_callback, // the first way to register a callback
        .callback_rx_wanted_char = NULL,
        .callback_line_state_changed = NULL,
        .callback_line_coding_changed = NULL
    };

    err = tinyusb_cdcacm_init(&acm_cfg);
    printf("USBCDC_ACM_INIT err=0x%x\n", (unsigned)err);
    fflush(stdout);
    if (err != ESP_OK) {
        printf("USBCDC_BAD stage=acm_init err=0x%x\n", (unsigned)err);
        fflush(stdout);
        for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
    }
    /* the second way to register a callback */
    err = tinyusb_cdcacm_register_callback(
                        TINYUSB_CDC_ACM_0,
                        CDC_EVENT_LINE_STATE_CHANGED,
                        &tinyusb_cdc_line_state_changed_callback);
    printf("USBCDC_CB_REG err=0x%x\n", (unsigned)err);
    fflush(stdout);

#if (CONFIG_TINYUSB_CDC_COUNT > 1)
    acm_cfg.cdc_port = TINYUSB_CDC_ACM_1;
    ESP_ERROR_CHECK(tinyusb_cdcacm_init(&acm_cfg));
    ESP_ERROR_CHECK(tinyusb_cdcacm_register_callback(
                        TINYUSB_CDC_ACM_1,
                        CDC_EVENT_LINE_STATE_CHANGED,
                        &tinyusb_cdc_line_state_changed_callback));
#endif

    ESP_LOGI(TAG, "USB initialization DONE");
    printf("USBCDC_INIT_DONE\nUSBCDC_DONE_INIT_ONLY_NO_HOST\n");
    fflush(stdout);
    while (1) {
        if (xQueueReceive(app_queue, &msg, portMAX_DELAY)) {
            if (msg.buf_len) {

                /* Print received data*/
                ESP_LOGI(TAG, "Data from channel %d:", msg.itf);
                ESP_LOG_BUFFER_HEXDUMP(TAG, msg.buf, msg.buf_len, ESP_LOG_INFO);
                printf("USBCDC_RX itf=%d len=%u\n", msg.itf, (unsigned)msg.buf_len);
                fflush(stdout);

                /* write back */
                tinyusb_cdcacm_write_queue(msg.itf, msg.buf, msg.buf_len);
                esp_err_t werr = tinyusb_cdcacm_write_flush(msg.itf, 0);
                printf("USBCDC_ECHO_FLUSH err=0x%x\n", (unsigned)werr);
                fflush(stdout);
                if (werr != ESP_OK) {
                    ESP_LOGE(TAG, "CDC ACM write flush error: %s", esp_err_to_name(werr));
                }
            }
        }
    }
}
