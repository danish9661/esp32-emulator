// ESP32-C61 NimBLE peripheral IDF fixture (not Arduino): a minimal
// GATT server adapted from IDF v5.5.4
// examples/bluetooth/ble_get_started/nimble/NimBLE_GATT_Server
// (gap.c / gatt_svc.c shape, own single-file form; the example's LED
// strip + heart-rate tasks are dropped). Device name ESP32C61_BLE,
// primary service 0x181A with characteristic 0x2A6E (READ|NOTIFY);
// the 181A UUID is carried in the advertising fields so the virtual
// peer reports it the way the C5/H2 Bluedroid cells do
// (`advertising service=181a name="ESP32C61_BLE"`).
//
// This guest links the C61 embedded NimBLE controller transport
// (hci_transport_host_callback_register / r_ble_hci_trans_* /
// ble_transport_to_ll_*_impl): esp32c61/src/ble.rs installs its
// native NimBLE model on exactly those symbols plus the NPL/OS
// glue, gated on esp_app_desc.idf_ver v5.5.x. The symbol-only ELF
// (tools/make-ble-symbols-elf.py --c6) carries that set -- it is the
// C6 list verbatim (the C61 model is the C6 transport with C61
// TX-power params) plus the 160-byte esp_app_desc payload.
//
// Tokens: C61BLE_START, BLE_NVS, BLE_NIMBLE_INIT, BLE_GAP_INIT,
// BLE_GATT_INIT, BLE_HOST_TASK, then from the GAP sync callback the
// example's own "advertising started!" line, bracketed by
// BLE_ADV_START and C61BLE_DONE (printed once, after the first
// successful ble_gap_adv_start; restarts on disconnect/adv-complete
// reprint BLE_ADV_START only). Disconnect restarts advertising.
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "esp_err.h"
#include "esp_log.h"
#include "nvs_flash.h"
#include "nimble/nimble_port.h"
#include "nimble/nimble_port_freertos.h"
#include "host/ble_hs.h"
#include "host/ble_uuid.h"
#include "host/ble_gap.h"
#include "host/ble_gatt.h"
#include "host/util/util.h"
#include "services/gap/ble_svc_gap.h"
#include "services/gatt/ble_svc_gatt.h"

void ble_store_config_init(void);

static const char *TAG = "ESP32C61_BLE";
#define DEVICE_NAME "ESP32C61_BLE"

static uint8_t own_addr_type;
static uint8_t addr_val[6] = {0};
static int s_adv_done_printed;

/* --- GATT server: 181A / 2A6E ------------------------------------- */
static const ble_uuid16_t svc_uuid = BLE_UUID16_INIT(0x181A);
static const ble_uuid16_t chr_uuid = BLE_UUID16_INIT(0x2A6E);
static uint16_t chr_val_handle;
static uint8_t chr_val[2] = {0x2A, 0x00}; /* fixed payload, READ|NOTIFY */

static int chr_access(uint16_t conn_handle, uint16_t attr_handle,
                      struct ble_gatt_access_ctxt *ctxt, void *arg)
{
    (void)arg;
    switch (ctxt->op) {
    case BLE_GATT_ACCESS_OP_READ_CHR:
        if (attr_handle != chr_val_handle) {
            return BLE_ATT_ERR_UNLIKELY;
        }
        ESP_LOGI(TAG, "characteristic read; conn_handle=%d attr_handle=%d",
                 conn_handle, attr_handle);
        return os_mbuf_append(ctxt->om, chr_val, sizeof(chr_val)) == 0
                   ? 0
                   : BLE_ATT_ERR_INSUFFICIENT_RES;
    default:
        ESP_LOGE(TAG, "unexpected access operation to 2A6E characteristic, opcode: %d",
                 ctxt->op);
        return BLE_ATT_ERR_UNLIKELY;
    }
}

static const struct ble_gatt_svc_def gatt_svr_svcs[] = {
    {.type = BLE_GATT_SVC_TYPE_PRIMARY,
     .uuid = &svc_uuid.u,
     .characteristics =
         (struct ble_gatt_chr_def[]){
             {.uuid = &chr_uuid.u,
              .access_cb = chr_access,
              .flags = BLE_GATT_CHR_F_READ | BLE_GATT_CHR_F_NOTIFY,
              .val_handle = &chr_val_handle},
             {0}}},
    {0},
};

static void gatt_register_cb(struct ble_gatt_register_ctxt *ctxt, void *arg)
{
    (void)arg;
    char buf[BLE_UUID_STR_LEN];
    switch (ctxt->op) {
    case BLE_GATT_REGISTER_OP_SVC:
        ESP_LOGD(TAG, "registered service %s with handle=%d",
                 ble_uuid_to_str(ctxt->svc.svc_def->uuid, buf), ctxt->svc.handle);
        break;
    case BLE_GATT_REGISTER_OP_CHR:
        ESP_LOGD(TAG, "registering characteristic %s with def_handle=%d val_handle=%d",
                 ble_uuid_to_str(ctxt->chr.chr_def->uuid, buf),
                 ctxt->chr.def_handle, ctxt->chr.val_handle);
        break;
    case BLE_GATT_REGISTER_OP_DSC:
        ESP_LOGD(TAG, "registering descriptor %s with handle=%d",
                 ble_uuid_to_str(ctxt->dsc.dsc_def->uuid, buf), ctxt->dsc.handle);
        break;
    default:
        break;
    }
}

static int gatt_svc_init(void)
{
    int rc;
    ble_svc_gatt_init();
    rc = ble_gatts_count_cfg(gatt_svr_svcs);
    if (rc != 0) {
        return rc;
    }
    return ble_gatts_add_svcs(gatt_svr_svcs);
}

/* --- GAP advertising ---------------------------------------------- */
static int gap_event_handler(struct ble_gap_event *event, void *arg);

static void start_advertising(void)
{
    int rc;
    const char *name = ble_svc_gap_device_name();
    struct ble_hs_adv_fields adv_fields = {0};
    struct ble_gap_adv_params adv_params = {0};

    adv_fields.flags = BLE_HS_ADV_F_DISC_GEN | BLE_HS_ADV_F_BREDR_UNSUP;
    adv_fields.name = (uint8_t *)name;
    adv_fields.name_len = strlen(name);
    adv_fields.name_is_complete = 1;
    adv_fields.tx_pwr_lvl = BLE_HS_ADV_TX_PWR_LVL_AUTO;
    adv_fields.tx_pwr_lvl_is_present = 1;
    adv_fields.uuids16 = (ble_uuid16_t[]){BLE_UUID16_INIT(0x181A)};
    adv_fields.num_uuids16 = 1;
    adv_fields.uuids16_is_complete = 1;
    adv_fields.appearance = 0x0200; /* generic tag, as in the example */
    adv_fields.appearance_is_present = 1;
    adv_fields.le_role = 0x00; /* peripheral, as in the example */
    adv_fields.le_role_is_present = 1;

    rc = ble_gap_adv_set_fields(&adv_fields);
    printf("BLE_ADV_FIELDS rc=%d\n", rc);
    fflush(stdout);
    if (rc != 0) {
        ESP_LOGE(TAG, "failed to set advertising data, error code: %d", rc);
        return;
    }

    adv_params.conn_mode = BLE_GAP_CONN_MODE_UND;
    adv_params.disc_mode = BLE_GAP_DISC_MODE_GEN;
    adv_params.itvl_min = BLE_GAP_ADV_ITVL_MS(500);
    adv_params.itvl_max = BLE_GAP_ADV_ITVL_MS(510);

    rc = ble_gap_adv_start(own_addr_type, NULL, BLE_HS_FOREVER, &adv_params,
                           gap_event_handler, NULL);
    printf("BLE_ADV_START_CALL rc=%d\n", rc);
    fflush(stdout);
    if (rc != 0) {
        ESP_LOGE(TAG, "failed to start advertising, error code: %d", rc);
        return;
    }
    /* The example's verbatim success line, then our tokens. */
    ESP_LOGI(TAG, "advertising started!");
    printf("BLE_ADV_START name=%s svc=181a\n", DEVICE_NAME);
    if (!s_adv_done_printed) {
        s_adv_done_printed = 1;
        printf("C61BLE_DONE\n");
    }
    fflush(stdout);
}

static int gap_event_handler(struct ble_gap_event *event, void *arg)
{
    (void)arg;
    int rc = 0;
    struct ble_gap_conn_desc desc;
    switch (event->type) {
    case BLE_GAP_EVENT_CONNECT:
        ESP_LOGI(TAG, "connection %s; status=%d",
                 event->connect.status == 0 ? "established" : "failed",
                 event->connect.status);
        printf("BLE_CONNECT status=%d handle=%d\n", event->connect.status,
               event->connect.conn_handle);
        fflush(stdout);
        if (event->connect.status == 0) {
            rc = ble_gap_conn_find(event->connect.conn_handle, &desc);
            if (rc == 0) {
                struct ble_gap_upd_params params = {
                    .itvl_min = desc.conn_itvl,
                    .itvl_max = desc.conn_itvl,
                    .latency = 3,
                    .supervision_timeout = desc.supervision_timeout};
                rc = ble_gap_update_params(event->connect.conn_handle, &params);
            }
        } else {
            start_advertising();
        }
        return rc;
    case BLE_GAP_EVENT_DISCONNECT:
        ESP_LOGI(TAG, "disconnected from peer; reason=%d", event->disconnect.reason);
        printf("BLE_DISCONNECT reason=%d\n", event->disconnect.reason);
        fflush(stdout);
        start_advertising();
        return rc;
    case BLE_GAP_EVENT_CONN_UPDATE:
        ESP_LOGI(TAG, "connection updated; status=%d", event->conn_update.status);
        return rc;
    case BLE_GAP_EVENT_ADV_COMPLETE:
        ESP_LOGI(TAG, "advertise complete; reason=%d", event->adv_complete.reason);
        start_advertising();
        return rc;
    case BLE_GAP_EVENT_NOTIFY_TX:
        return rc;
    case BLE_GAP_EVENT_SUBSCRIBE:
        ESP_LOGI(TAG,
                 "subscribe event; conn_handle=%d attr_handle=%d reason=%d prevn=%d curn=%d previ=%d curi=%d",
                 event->subscribe.conn_handle, event->subscribe.attr_handle,
                 event->subscribe.reason, event->subscribe.prev_notify,
                 event->subscribe.cur_notify, event->subscribe.prev_indicate,
                 event->subscribe.cur_indicate);
        return rc;
    case BLE_GAP_EVENT_MTU:
        ESP_LOGI(TAG, "mtu update event; conn_handle=%d cid=%d mtu=%d",
                 event->mtu.conn_handle, event->mtu.channel_id, event->mtu.value);
        return rc;
    default:
        return rc;
    }
}

static void adv_init(void)
{
    int rc;
    char addr_str[18] = {0};
    rc = ble_hs_util_ensure_addr(0);
    if (rc != 0) {
        ESP_LOGE(TAG, "device does not have any available bt address!");
        return;
    }
    rc = ble_hs_id_infer_auto(0, &own_addr_type);
    if (rc != 0) {
        ESP_LOGE(TAG, "failed to infer address type, error code: %d", rc);
        return;
    }
    rc = ble_hs_id_copy_addr(own_addr_type, addr_val, NULL);
    if (rc != 0) {
        ESP_LOGE(TAG, "failed to copy device address, error code: %d", rc);
        return;
    }
    snprintf(addr_str, sizeof(addr_str), "%02X:%02X:%02X:%02X:%02X:%02X",
             addr_val[0], addr_val[1], addr_val[2], addr_val[3], addr_val[4], addr_val[5]);
    ESP_LOGI(TAG, "device address: %s", addr_str);
    printf("BLE_SYNC addr=%s\n", addr_str);
    fflush(stdout);
    start_advertising();
}

/* --- Host task / stack callbacks ----------------------------------- */
static void on_stack_reset(int reason)
{
    ESP_LOGI(TAG, "nimble stack reset, reset reason: %d", reason);
}

static void on_stack_sync(void)
{
    printf("BLE_STACK_SYNC\n");
    fflush(stdout);
    adv_init();
}

static void nimble_host_config_init(void)
{
    ble_hs_cfg.reset_cb = on_stack_reset;
    ble_hs_cfg.sync_cb = on_stack_sync;
    ble_hs_cfg.gatts_register_cb = gatt_register_cb;
    ble_hs_cfg.store_status_cb = ble_store_util_status_rr;
    ble_store_config_init();
}

static void nimble_host_task(void *param)
{
    (void)param;
    ESP_LOGI(TAG, "nimble host task has been started!");
    nimble_port_run();
    vTaskDelete(NULL);
}

void app_main(void)
{
    esp_err_t ret;
    int rc;

    printf("C61BLE_START\n");
    fflush(stdout);

    ret = nvs_flash_init();
    if (ret == ESP_ERR_NVS_NO_FREE_PAGES || ret == ESP_ERR_NVS_NEW_VERSION_FOUND) {
        ret = nvs_flash_erase();
        if (ret == ESP_OK) {
            ret = nvs_flash_init();
        }
    }
    printf("BLE_NVS err=0x%" PRIx32 "\n", (uint32_t)ret);
    if (ret != ESP_OK) {
        ESP_LOGE(TAG, "failed to initialize nvs flash, error code: %d", (int)ret);
        printf("C61BLE_DONE\n");
        fflush(stdout);
        for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
    }

    ret = nimble_port_init();
    printf("BLE_NIMBLE_INIT err=0x%" PRIx32 "\n", (uint32_t)ret);
    fflush(stdout);
    if (ret != ESP_OK) {
        ESP_LOGE(TAG, "failed to initialize nimble stack, error code: %d", (int)ret);
    }

    ble_svc_gap_init();
    rc = ble_svc_gap_device_name_set(DEVICE_NAME);
    printf("BLE_GAP_INIT rc=%d name=%s\n", rc, DEVICE_NAME);

    rc = gatt_svc_init();
    printf("BLE_GATT_INIT rc=%d\n", rc);
    fflush(stdout);

    nimble_host_config_init();

    rc = xTaskCreate(nimble_host_task, "NimBLE Host", 4 * 1024, NULL, 5, NULL);
    printf("BLE_HOST_TASK rc=%d\n", (int)rc);
    fflush(stdout);
    if ((BaseType_t)rc != pdPASS) {
        ESP_LOGE(TAG, "failed to create NimBLE host task");
    }

    for (;;) {
        vTaskDelay(pdMS_TO_TICKS(1000));
    }
}
