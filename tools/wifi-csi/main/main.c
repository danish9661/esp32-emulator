/* Wi-Fi CSI fixture: join the virtual AP, turn CSI on the stock way
 * (esp_wifi_set_csi_rx_cb + esp_wifi_set_csi_config + esp_wifi_set_csi(true),
 * IDF v5.5.4 components/esp_wifi/include/esp_wifi.h:1253,1266,1292), and print
 * every CSI callback's length, RSSI, source MAC and first bytes. The run ends
 * on the CSI-OK token once three callbacks landed (the CLI's --exit-on), or on
 * the caller's timeout. No emulator-specific API is used: the same image on
 * silicon receives measured CSI instead of the emulator's synthetic/replayed
 * channel estimate. */
#include <stdio.h>
#include <string.h>
#include "esp_err.h"
#include "esp_event.h"
#include "esp_log.h"
#include "esp_netif.h"
#include "esp_wifi.h"
#include "freertos/FreeRTOS.h"
#include "freertos/event_groups.h"
#include "nvs_flash.h"

static const char *TAG = "wifi-csi-fixture";
static volatile unsigned s_csi_count;

static void csi_cb(void *ctx, wifi_csi_info_t *data)
{
    (void)ctx;
    unsigned n = ++s_csi_count;
    unsigned b0 = data->len > 0 ? (unsigned)(uint8_t)data->buf[0] : 0;
    unsigned b1 = data->len > 1 ? (unsigned)(uint8_t)data->buf[1] : 0;
    unsigned b2 = data->len > 2 ? (unsigned)(uint8_t)data->buf[2] : 0;
    unsigned b3 = data->len > 3 ? (unsigned)(uint8_t)data->buf[3] : 0;
    printf("CSI n=%u len=%u rssi=%d mac=%02x:%02x first=%02x %02x %02x %02x\n",
           n, (unsigned)data->len, (int)data->rx_ctrl.rssi,
           (unsigned)data->mac[0], (unsigned)data->mac[1], b0, b1, b2, b3);
    fflush(stdout);
    if (n == 3) {
        printf("CSI-OK count=3\n");
        fflush(stdout);
    }
}

static void on_event(void *arg, esp_event_base_t base, int32_t id, void *data)
{
    (void)arg;
    (void)data;
    if (base == WIFI_EVENT && id == WIFI_EVENT_STA_CONNECTED) {
        printf("STA-CONNECTED\n");
    } else if (base == IP_EVENT && id == IP_EVENT_STA_GOT_IP) {
        printf("STA-GOT-IP\n");
    }
    fflush(stdout);
}

void app_main(void)
{
    esp_err_t err = nvs_flash_init();
    if (err == ESP_ERR_NVS_NO_FREE_PAGES || err == ESP_ERR_NVS_NEW_VERSION_FOUND) {
        ESP_ERROR_CHECK(nvs_flash_erase());
        err = nvs_flash_init();
    }
    ESP_ERROR_CHECK(err);
    ESP_ERROR_CHECK(esp_netif_init());
    ESP_ERROR_CHECK(esp_event_loop_create_default());
    esp_netif_create_default_wifi_sta();

    wifi_init_config_t init = WIFI_INIT_CONFIG_DEFAULT();
    ESP_ERROR_CHECK(esp_wifi_init(&init));

    wifi_config_t sta = { 0 };
    memcpy(sta.sta.ssid, "esp32sim", strlen("esp32sim"));
    sta.sta.threshold.authmode = WIFI_AUTH_OPEN;

    ESP_ERROR_CHECK(esp_wifi_set_mode(WIFI_MODE_STA));
    ESP_ERROR_CHECK(esp_wifi_set_config(WIFI_IF_STA, &sta));
    ESP_ERROR_CHECK(esp_wifi_start());

    /* The stock CSI sequence, before connecting so the scan/handshake frames
     * already carry CSI. Return codes are printed: dropping any of them (for
     * instance enabling before the driver started) must show in the log. */
    esp_err_t e_cb = esp_wifi_set_csi_rx_cb(csi_cb, NULL);
#if CONFIG_SOC_WIFI_HE_SUPPORT
    wifi_csi_config_t cfg = {
        .enable = 1,
        .acquire_csi_legacy = 1,
        .acquire_csi_ht20 = 1,
        .acquire_csi_ht40 = 1,
        .acquire_csi_su = 1,
        .acquire_csi_mu = 1,
        .acquire_csi_dcm = 1,
        .acquire_csi_beamformed = 1,
        .val_scale_cfg = 0,
        .dump_ack_en = 0,
    };
#else
    wifi_csi_config_t cfg = {
        .lltf_en = true,
        .htltf_en = true,
        .stbc_htltf2_en = true,
        .ltf_merge_en = true,
        .channel_filter_en = true,
        .manu_scale = false,
        .shift = 0,
        .dump_ack_en = false,
    };
#endif
    esp_err_t e_cfg = esp_wifi_set_csi_config(&cfg);
    esp_err_t e_en = esp_wifi_set_csi(true);
    printf("CSI-SETUP cb=%d cfg=%d en=%d\n", (int)e_cb, (int)e_cfg, (int)e_en);
    ESP_LOGI(TAG, "CSI-SETUP cb=%d cfg=%d en=%d", (int)e_cb, (int)e_cfg, (int)e_en);

    ESP_ERROR_CHECK(esp_event_handler_register(WIFI_EVENT, ESP_EVENT_ANY_ID, on_event, NULL));
    ESP_ERROR_CHECK(esp_event_handler_register(IP_EVENT, IP_EVENT_STA_GOT_IP, on_event, NULL));
    ESP_ERROR_CHECK(esp_wifi_connect());

    for (;;) {
        vTaskDelay(pdMS_TO_TICKS(1000));
        printf("CSI-PROGRESS n=%u\n", s_csi_count);
        fflush(stdout);
    }
}
