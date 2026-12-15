// ESP32-S31 Bluedroid GATT-server stimulus (FIXEDBIN): the IDF-native
// equivalent of the Arduino BLEDevice sketch the FE cells compile for
// C3/C5/H2 (esp32sim-h2-ble.spec.js / esp32-virt-ble-c5.spec.js, and the
// reference BLE_S31_SKETCH in esp32sim-s31-ble.spec.js):
//   device name ESP32S31_BLE, service 181A, characteristic 2A6E
//   READ|NOTIFY (+ CCCD), advertising with the service UUID, restart
//   advertising on disconnect, and the marker line
//   "Advertising as ESP32S31_BLE..." once advertising actually starts.
// No Arduino-ESP32 FQBN exists for esp32s31 (arduino-esp32 3.3.10
// boards.txt), so this is a plain IDF v6.1 app_main guest modelled on
// examples/bluetooth/bluedroid/ble/gatt_server (one-by-one GATTS API).
//
// Controller mode: CONFIG_BTDM_CTRL_MODE_BTDM=y makes
// BT_CONTROLLER_INIT_CONFIG_DEFAULT() fill bluetooth_mode=ESP_BT_MODE_BTDM
// (esp_bt.h BTDM_CONTROLLER_MODE_EFF) and the emulator VHCI hook requires
// esp_bt_controller_enable's argument to equal it (esp32s31/src/ble.rs,
// CONFIG_MODE_OFFSET 196), so enable is called with ESP_BT_MODE_BTDM —
// the same pairing BLEDevice::init uses on dual-mode chips. HCI transport
// is VHCI/RAM (transport Kconfig default), compiling the standard VHCI
// driver (porting_btdm/transport/driver/vhci/hci_driver_standard.c:
// esp_vhci_host_register_callback / _send_packet / _check_send_available).
// esp_bt_controller_mem_release is deliberately not called: on S31 bt.c it
// only logs "not implement yet" (no memory is freed), and BLEDevice does
// not call it either.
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
#include "esp_gap_ble_api.h"
#include "esp_gatts_api.h"
#include "esp_gatt_common_api.h"

#define TAG "S31_BLE"
#define DEVICE_NAME "ESP32S31_BLE"
#define SERVICE_UUID16 0x181A
#define CHAR_UUID16 0x2A6E
#define PROFILE_APP_ID 0
#define NUM_HANDLE 4

static uint16_t s_service_handle;
static uint16_t s_char_handle;
static uint16_t s_descr_handle;
static uint16_t s_conn_id;
static uint16_t s_mtu = 23;

static uint8_t s_char_value[] = {'S', '3', '1', 'B', 'L', 'E'};
static uint16_t s_notify_enabled;

/* 128-bit service UUID 181A (Bluetooth base UUID), LSB-first.
 * IDF v6.1 esp_ble_gap_config_adv_data takes 128-bit UUID arrays
 * (service_uuid_len & 0xf must be 0); a 2-byte 16-bit form is
 * rejected with ESP_ERR_INVALID_ARG. */
static uint8_t s_service_uuid128[16] = {
    0xfb, 0x34, 0x9b, 0x5f, 0x80, 0x00, 0x00, 0x80,
    0x00, 0x10, 0x00, 0x00, 0x1a, 0x18, 0x00, 0x00,
};

static esp_ble_adv_params_t s_adv_params = {
    .adv_int_min = 0x20,
    .adv_int_max = 0x40,
    .adv_type = ADV_TYPE_IND,
    .own_addr_type = BLE_ADDR_TYPE_PUBLIC,
    .channel_map = ADV_CHNL_ALL,
    .adv_filter_policy = ADV_FILTER_ALLOW_SCAN_ANY_CON_ANY,
};

static esp_ble_adv_data_t s_adv_data = {
    .set_scan_rsp = false,
    .include_name = true,
    .include_txpower = false,
    .min_interval = ESP_BLE_GAP_CONN_ITVL_MS(7.5),
    .max_interval = ESP_BLE_GAP_CONN_ITVL_MS(20),
    .appearance = 0x00,
    .manufacturer_len = 0,
    .p_manufacturer_data = NULL,
    .service_data_len = 0,
    .p_service_data = NULL,
    .service_uuid_len = sizeof(s_service_uuid128),
    .p_service_uuid = s_service_uuid128,
    .flag = (ESP_BLE_ADV_FLAG_GEN_DISC | ESP_BLE_ADV_FLAG_BREDR_NOT_SPT),
};

static esp_ble_adv_data_t s_scan_rsp_data = {
    .set_scan_rsp = true,
    .include_name = true,
    /* false: true makes btc_to_bta_adv_data call esp_ble_tx_power_get,
     * which is unhooked on S31 (closed controller lib, Abi.tx_power=None)
     * and faults on uninitialized BSS under the VHCI hook. */
    .include_txpower = false,
    .appearance = 0x00,
    .manufacturer_len = 0,
    .p_manufacturer_data = NULL,
    .service_data_len = 0,
    .p_service_data = NULL,
    .service_uuid_len = 0,
    .p_service_uuid = NULL,
    .flag = (ESP_BLE_ADV_FLAG_GEN_DISC | ESP_BLE_ADV_FLAG_BREDR_NOT_SPT),
};

static void start_advertising(void)
{
    esp_err_t ret = esp_ble_gap_start_advertising(&s_adv_params);
    printf("BLE_ADV_START_CALL err=0x%" PRIx32 "\n", (uint32_t)ret);
    fflush(stdout);
    if (ret != ESP_OK) {
        ESP_LOGE(TAG, "start advertising failed: %s", esp_err_to_name(ret));
    }
}

static void gap_event_handler(esp_gap_ble_cb_event_t event, esp_ble_gap_cb_param_t *param)
{
    switch (event) {
    case ESP_GAP_BLE_ADV_DATA_SET_COMPLETE_EVT: {
        esp_err_t ret = esp_ble_gap_config_adv_data(&s_scan_rsp_data);
        printf("BLE_SCANRSP_CFG err=0x%" PRIx32 " status=%d\n", (uint32_t)ret, param->adv_data_cmpl.status);
        fflush(stdout);
        break;
    }
    case ESP_GAP_BLE_SCAN_RSP_DATA_SET_COMPLETE_EVT: {
        esp_err_t ret = (param->scan_rsp_data_cmpl.status == ESP_BT_STATUS_SUCCESS) ? ESP_OK : ESP_FAIL;
        printf("BLE_SCANRSP_DONE status=%d\n", param->scan_rsp_data_cmpl.status);
        fflush(stdout);
        if (ret == ESP_OK) {
            start_advertising();
        }
        break;
    }
    case ESP_GAP_BLE_ADV_START_COMPLETE_EVT:
        if (param->adv_start_cmpl.status == ESP_BT_STATUS_SUCCESS) {
            printf("Advertising as ESP32S31_BLE...\n");
            fflush(stdout);
            ESP_LOGI(TAG, "Advertising start successfully");
        } else {
            printf("BLE_ADV_START_FAIL status=%d\n", param->adv_start_cmpl.status);
            fflush(stdout);
            ESP_LOGE(TAG, "Advertising start failed, status %d", param->adv_start_cmpl.status);
        }
        break;
    case ESP_GAP_BLE_ADV_STOP_COMPLETE_EVT:
        ESP_LOGI(TAG, "Advertising stop, status %d", param->adv_stop_cmpl.status);
        break;
    case ESP_GAP_BLE_UPDATE_CONN_PARAMS_EVT:
        ESP_LOGI(TAG, "Connection params update, status %d, conn_int %d, latency %d, timeout %d",
                 param->update_conn_params.status,
                 param->update_conn_params.min_int,
                 param->update_conn_params.latency,
                 param->update_conn_params.timeout);
        break;
    default:
        break;
    }
}

static void gatts_event_handler(esp_gatts_cb_event_t event, esp_gatt_if_t gatts_if, esp_ble_gatts_cb_param_t *param)
{
    switch (event) {
    case ESP_GATTS_REG_EVT: {
        printf("BLE_GATTS_REG status=%d app_id=%d\n", param->reg.status, param->reg.app_id);
        fflush(stdout);
        if (param->reg.status == ESP_GATT_OK) {
            esp_err_t ret = esp_ble_gap_set_device_name(DEVICE_NAME);
            printf("BLE_SET_NAME err=0x%" PRIx32 "\n", (uint32_t)ret);
            fflush(stdout);
            esp_gatt_srvc_id_t service_id = {
                .is_primary = true,
                .id.inst_id = 0x00,
                .id.uuid.len = ESP_UUID_LEN_16,
                .id.uuid.uuid.uuid16 = SERVICE_UUID16,
            };
            ret = esp_ble_gatts_create_service(gatts_if, &service_id, NUM_HANDLE);
            printf("BLE_CREATE_SERVICE err=0x%" PRIx32 "\n", (uint32_t)ret);
            fflush(stdout);
        }
        break;
    }
    case ESP_GATTS_CREATE_EVT: {
        printf("BLE_SERVICE_CREATE status=%d handle=%d\n", param->create.status, param->create.service_handle);
        fflush(stdout);
        s_service_handle = param->create.service_handle;
        esp_bt_uuid_t char_uuid = {.len = ESP_UUID_LEN_16, .uuid.uuid16 = CHAR_UUID16};
        esp_attr_value_t char_val = {
            .attr_max_len = sizeof(s_char_value),
            .attr_len = sizeof(s_char_value),
            .attr_value = s_char_value,
        };
        esp_gatt_char_prop_t property = ESP_GATT_CHAR_PROP_BIT_READ | ESP_GATT_CHAR_PROP_BIT_NOTIFY;
        esp_err_t ret = esp_ble_gatts_add_char(s_service_handle, &char_uuid,
                                               ESP_GATT_PERM_READ, property, &char_val, NULL);
        printf("BLE_ADD_CHAR err=0x%" PRIx32 "\n", (uint32_t)ret);
        fflush(stdout);
        break;
    }
    case ESP_GATTS_ADD_CHAR_EVT: {
        printf("BLE_CHAR_ADD status=%d handle=%d\n", param->add_char.status, param->add_char.attr_handle);
        fflush(stdout);
        s_char_handle = param->add_char.attr_handle;
        esp_bt_uuid_t descr_uuid = {.len = ESP_UUID_LEN_16, .uuid.uuid16 = ESP_GATT_UUID_CHAR_CLIENT_CONFIG};
        esp_err_t ret = esp_ble_gatts_add_char_descr(s_service_handle, &descr_uuid,
                                                     ESP_GATT_PERM_READ | ESP_GATT_PERM_WRITE, NULL, NULL);
        printf("BLE_ADD_DESCR err=0x%" PRIx32 "\n", (uint32_t)ret);
        fflush(stdout);
        break;
    }
    case ESP_GATTS_ADD_CHAR_DESCR_EVT:
        printf("BLE_DESCR_ADD status=%d handle=%d\n", param->add_char_descr.status, param->add_char_descr.attr_handle);
        fflush(stdout);
        s_descr_handle = param->add_char_descr.attr_handle;
        esp_err_t ret = esp_ble_gatts_start_service(s_service_handle);
        printf("BLE_START_SERVICE err=0x%" PRIx32 "\n", (uint32_t)ret);
        fflush(stdout);
        break;
    case ESP_GATTS_START_EVT:
        printf("BLE_SERVICE_START status=%d handle=%d\n", param->start.status, param->start.service_handle);
        fflush(stdout);
        ret = esp_ble_gap_config_adv_data(&s_adv_data);
        printf("BLE_ADV_CFG err=0x%" PRIx32 " bt_state=%d\n", (uint32_t)ret,
               (int)esp_bluedroid_get_status());
        fflush(stdout);
        if (ret != ESP_OK) {
            ESP_LOGE(TAG, "config adv data failed: %s", esp_err_to_name(ret));
        }
        break;
    case ESP_GATTS_READ_EVT: {
        esp_gatt_rsp_t rsp;
        memset(&rsp, 0, sizeof(rsp));
        rsp.attr_value.handle = param->read.handle;
        uint16_t max_len = s_mtu - 1;
        uint16_t len = sizeof(s_char_value);
        if (param->read.offset >= len) {
            rsp.attr_value.len = 0;
        } else {
            uint16_t avail = len - param->read.offset;
            rsp.attr_value.len = avail < max_len ? avail : max_len;
            memcpy(rsp.attr_value.value, s_char_value + param->read.offset, rsp.attr_value.len);
        }
        esp_ble_gatts_send_response(gatts_if, param->read.conn_id, param->read.trans_id, ESP_GATT_OK, &rsp);
        printf("BLE_READ handle=%d offset=%d\n", param->read.handle, param->read.offset);
        fflush(stdout);
        break;
    }
    case ESP_GATTS_WRITE_EVT: {
        printf("BLE_WRITE handle=%d len=%d need_rsp=%d\n", param->write.handle, param->write.len, param->write.need_rsp);
        fflush(stdout);
        if (param->write.handle == s_descr_handle && param->write.len == 2) {
            s_notify_enabled = (uint16_t)param->write.value[0] | ((uint16_t)param->write.value[1] << 8);
            printf("BLE_NOTIFY %s\n", s_notify_enabled ? "enable" : "disable");
            fflush(stdout);
        }
        if (param->write.need_rsp) {
            esp_ble_gatts_send_response(gatts_if, param->write.conn_id, param->write.trans_id, ESP_GATT_OK, NULL);
        }
        break;
    }
    case ESP_GATTS_CONNECT_EVT:
        s_conn_id = param->connect.conn_id;
        printf("BLE_CONNECTED conn_id=%d\n", s_conn_id);
        fflush(stdout);
        ESP_LOGI(TAG, "Connected, conn_id %d, remote " ESP_BD_ADDR_STR, param->connect.conn_id,
                 ESP_BD_ADDR_HEX(param->connect.remote_bda));
        break;
    case ESP_GATTS_DISCONNECT_EVT:
        printf("BLE_DISCONNECTED conn_id=%d reason=0x%x\n", param->disconnect.conn_id, param->disconnect.reason);
        fflush(stdout);
        s_notify_enabled = 0;
        /* Mirror the Arduino sketch's onDisconnect: restart advertising. */
        start_advertising();
        break;
    case ESP_GATTS_MTU_EVT:
        s_mtu = param->mtu.mtu;
        printf("BLE_MTU mtu=%d\n", s_mtu);
        fflush(stdout);
        break;
    default:
        break;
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
    printf("BLE_BOOT\n");
    fflush(stdout);

    esp_err_t ret = nvs_flash_init();
    if (ret == ESP_ERR_NVS_NO_FREE_PAGES || ret == ESP_ERR_NVS_NEW_VERSION_FOUND) {
        ESP_ERROR_CHECK(nvs_flash_erase());
        ret = nvs_flash_init();
    }
    printf("BLE_NVS err=0x%" PRIx32 "\n", (uint32_t)ret);
    fflush(stdout);
    if (ret != ESP_OK) {
        park();
    }

    esp_bt_controller_config_t bt_cfg = BT_CONTROLLER_INIT_CONFIG_DEFAULT();
    printf("BLE_CFG_MODE %u\n", bt_cfg.btdm.bluetooth_mode);
    fflush(stdout);
    ret = esp_bt_controller_init(&bt_cfg);
    printf("BLE_CTRL_INIT err=0x%" PRIx32 "\n", (uint32_t)ret);
    fflush(stdout);
    if (ret != ESP_OK) {
        ESP_LOGE(TAG, "esp_bt_controller_init failed: %s", esp_err_to_name(ret));
        park();
    }

    ret = esp_bt_controller_enable(ESP_BT_MODE_BTDM);
    printf("BLE_CTRL_ENABLE err=0x%" PRIx32 "\n", (uint32_t)ret);
    fflush(stdout);
    if (ret != ESP_OK) {
        ESP_LOGE(TAG, "esp_bt_controller_enable failed: %s", esp_err_to_name(ret));
        park();
    }

    esp_bluedroid_config_t cfg = BT_BLUEDROID_INIT_CONFIG_DEFAULT();
    ret = esp_bluedroid_init_with_cfg(&cfg);
    printf("BLE_HOST_INIT err=0x%" PRIx32 "\n", (uint32_t)ret);
    fflush(stdout);
    if (ret != ESP_OK) {
        ESP_LOGE(TAG, "esp_bluedroid_init failed: %s", esp_err_to_name(ret));
        park();
    }

    ret = esp_bluedroid_enable();
    printf("BLE_HOST_ENABLE err=0x%" PRIx32 "\n", (uint32_t)ret);
    fflush(stdout);
    if (ret != ESP_OK) {
        ESP_LOGE(TAG, "esp_bluedroid_enable failed: %s", esp_err_to_name(ret));
        park();
    }

    ret = esp_ble_gatts_register_callback(gatts_event_handler);
    printf("BLE_GATTS_CB err=0x%" PRIx32 "\n", (uint32_t)ret);
    fflush(stdout);
    ret = esp_ble_gap_register_callback(gap_event_handler);
    printf("BLE_GAP_CB err=0x%" PRIx32 "\n", (uint32_t)ret);
    fflush(stdout);
    ret = esp_ble_gatts_app_register(PROFILE_APP_ID);
    printf("BLE_GATTS_APP_REGISTER err=0x%" PRIx32 "\n", (uint32_t)ret);
    printf("BLE_READY\n");
    fflush(stdout);
    if (ret != ESP_OK) {
        park();
    }

    for (;;) {
        vTaskDelay(pdMS_TO_TICKS(1000));
    }
}
