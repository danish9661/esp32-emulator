// ESP32-S31 Classic BR/EDR stimulus (FIXEDBIN): the minimal guest that
// proves (or pins the fault of) a Classic BTDM boot through the emulator
// VHCI mount. Modelled on the IDF v6.1 pin-tree example
// examples/bluetooth/bluedroid/classic_bt/bt_spp_acceptor (trimmed to
// controller init/enable in BR/EDR-only mode, Bluedroid host init/enable,
// SPP callback-mode enhanced init and server start), plus three
// deliberate probes that map the VHCI handshake expectations:
//   - BTC_CFG_MODE / BTC_CFG_SIZE: the bluetooth_mode byte and config
//     size the engine hook reads (expect 2 and 192 on the pin header,
//     esp_bt.h:151,176-323; CONFIG_MODE_OFFSET 180 must read 2).
//   - BTC_VHCI_AVAIL: esp_vhci_host_check_send_available() right after
//     controller enable (hci_driver_standard.c reports ENABLED only).
//   - BTC_TXPWR: esp_bredr_tx_power_range_get after SPP start (its
//     table lives in the closed BB library; under the VHCI hook the
//     real controller init never ran, so this may fault exactly like
//     the BLE fixture's esp_ble_tx_power_get did — placed last so a
//     fault cannot mask the SPP-ready evidence).
// Each step prints+flushes a token so a stall pinpoints the step.
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "esp_err.h"
#include "esp_log.h"
#include "nvs_flash.h"
#include "esp_bt.h"
#include "esp_bt_main.h"
#include "esp_bt_device.h"
#include "esp_gap_bt_api.h"
#include "esp_spp_api.h"

#define TAG "S31_BTC"
#define SPP_SERVER_NAME "SPP_SERVER"
#define DEVICE_NAME "ESP32S31_BTC"

static const esp_spp_sec_t s_sec_mask = ESP_SPP_SEC_AUTHENTICATE;
static const esp_spp_role_t s_role_slave = ESP_SPP_ROLE_SLAVE;

static void spp_cb(esp_spp_cb_event_t event, esp_spp_cb_param_t *param)
{
    switch (event) {
    case ESP_SPP_INIT_EVT:
        if (param->init.status == ESP_SPP_SUCCESS) {
            esp_err_t ret = esp_spp_start_srv(s_sec_mask, s_role_slave, 0, SPP_SERVER_NAME);
            printf("BTC_SPP_START_CALL err=0x%" PRIx32 "\n", (uint32_t)ret);
            fflush(stdout);
        } else {
            printf("BTC_SPP_INIT_FAIL status=%d\n", param->init.status);
            fflush(stdout);
        }
        break;
    case ESP_SPP_START_EVT:
        if (param->start.status == ESP_SPP_SUCCESS) {
            printf("BTC_SPP_STARTED handle=%" PRIu32 " sec_id=%d scn=%d\n",
                   param->start.handle, param->start.sec_id, param->start.scn);
            fflush(stdout);
            esp_bt_gap_set_device_name(DEVICE_NAME);
            esp_bt_gap_set_scan_mode(ESP_BT_CONNECTABLE, ESP_BT_GENERAL_DISCOVERABLE);
        } else {
            printf("BTC_SPP_START_FAIL status=%d\n", param->start.status);
            fflush(stdout);
        }
        break;
    case ESP_SPP_SRV_OPEN_EVT:
        printf("BTC_SPP_SRV_OPEN status=%d\n", param->srv_open.status);
        fflush(stdout);
        break;
    case ESP_SPP_CLOSE_EVT:
        printf("BTC_SPP_CLOSE status=%d\n", param->close.status);
        fflush(stdout);
        break;
    default:
        break;
    }
}

static void gap_cb(esp_bt_gap_cb_event_t event, esp_bt_gap_cb_param_t *param)
{
    (void)param;
    if (event == ESP_BT_GAP_AUTH_CMPL_EVT) {
        printf("BTC_GAP_AUTH_CMPL stat=%d\n", param->auth_cmpl.stat);
        fflush(stdout);
    }
}

/* Fatal-step exit: print the token, then park (diag stays on serial). */
static void park(void)
{
    for (;;) {
        vTaskDelay(pdMS_TO_TICKS(1000));
    }
}

void app_main(void)
{
    printf("BTC_BOOT\n");
    fflush(stdout);

    esp_err_t ret = nvs_flash_init();
    if (ret == ESP_ERR_NVS_NO_FREE_PAGES || ret == ESP_ERR_NVS_NEW_VERSION_FOUND) {
        ESP_ERROR_CHECK(nvs_flash_erase());
        ret = nvs_flash_init();
    }
    printf("BTC_NVS err=0x%" PRIx32 "\n", (uint32_t)ret);
    fflush(stdout);
    if (ret != ESP_OK) {
        park();
    }

    esp_bt_controller_config_t bt_cfg = BT_CONTROLLER_INIT_CONFIG_DEFAULT();
    printf("BTC_CFG_MODE %u\n", bt_cfg.btdm.bluetooth_mode);
    printf("BTC_CFG_SIZE %u\n", (unsigned)sizeof(bt_cfg));
    fflush(stdout);
    ret = esp_bt_controller_init(&bt_cfg);
    printf("BTC_CTRL_INIT err=0x%" PRIx32 "\n", (uint32_t)ret);
    fflush(stdout);
    if (ret != ESP_OK) {
        ESP_LOGE(TAG, "esp_bt_controller_init failed: %s", esp_err_to_name(ret));
        park();
    }

    ret = esp_bt_controller_enable(ESP_BT_MODE_CLASSIC_BT);
    printf("BTC_CTRL_ENABLE err=0x%" PRIx32 "\n", (uint32_t)ret);
    printf("BTC_VHCI_AVAIL %d\n", esp_vhci_host_check_send_available() ? 1 : 0);
    fflush(stdout);
    if (ret != ESP_OK) {
        ESP_LOGE(TAG, "esp_bt_controller_enable failed: %s", esp_err_to_name(ret));
        park();
    }

    esp_bluedroid_config_t cfg = BT_BLUEDROID_INIT_CONFIG_DEFAULT();
    ret = esp_bluedroid_init_with_cfg(&cfg);
    printf("BTC_HOST_INIT err=0x%" PRIx32 "\n", (uint32_t)ret);
    fflush(stdout);
    if (ret != ESP_OK) {
        ESP_LOGE(TAG, "esp_bluedroid_init failed: %s", esp_err_to_name(ret));
        park();
    }

    ret = esp_bluedroid_enable();
    printf("BTC_HOST_ENABLE err=0x%" PRIx32 "\n", (uint32_t)ret);
    printf("BTC_VHCI_AVAIL2 %d\n", esp_vhci_host_check_send_available() ? 1 : 0);
    fflush(stdout);
    if (ret != ESP_OK) {
        ESP_LOGE(TAG, "esp_bluedroid_enable failed: %s", esp_err_to_name(ret));
        park();
    }

    ret = esp_bt_gap_register_callback(gap_cb);
    printf("BTC_GAP_CB err=0x%" PRIx32 "\n", (uint32_t)ret);
    fflush(stdout);
    ret = esp_spp_register_callback(spp_cb);
    printf("BTC_SPP_CB_REG err=0x%" PRIx32 "\n", (uint32_t)ret);
    fflush(stdout);

    /* Pin-example shape (bt_spp_acceptor main.c:250-254 at fff9895c):
     * BT_SPP_DEFAULT_CONFIG() is VFS mode; CB mode is the literal. */
    esp_spp_cfg_t spp_cfg = {
        .mode = ESP_SPP_MODE_CB,
        .enable_l2cap_ertm = true,
        .tx_buffer_size = 0, /* Only used for ESP_SPP_MODE_VFS mode */
    };
    ret = esp_spp_enhanced_init(&spp_cfg);
    printf("BTC_SPP_INIT err=0x%" PRIx32 "\n", (uint32_t)ret);
    fflush(stdout);
    if (ret != ESP_OK) {
        ESP_LOGE(TAG, "esp_spp_enhanced_init failed: %s", esp_err_to_name(ret));
        park();
    }

    printf("BTC_READY\n");
    fflush(stdout);

    /* SPP start completes asynchronously (BTC_SPP_STARTED via callback);
     * give the btc task time to run it before the TX-power probe. */
    vTaskDelay(pdMS_TO_TICKS(2000));

    int8_t tx_min = 0, tx_max = 0;
    ret = esp_bredr_tx_power_range_get(&tx_min, &tx_max);
    printf("BTC_TXPWR err=0x%" PRIx32 " min=%d max=%d\n", (uint32_t)ret, tx_min, tx_max);
    fflush(stdout);

    park();
}
