// ESP32-S31 ESP-NOW stimulus (FIXEDBIN #3): IDF esp_wifi STA + esp_now
// init, broadcast peer, one send, send-callback report. Receive callback
// prints ESPNOW_RX if a peer frame is injected (wasm bridge
// esp32sim_espnow_receive, wasm/src/espnow.rs:8; native CLI has no ESP-NOW
// injection — engine seam esp32s31/src/soc.rs:1016-1018, docked in
// fixtures3 evidence). Native proof = TX-ready + send-complete lines.
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "esp_err.h"
#include "esp_event.h"
#include "esp_netif.h"
#include "nvs_flash.h"
#include "esp_wifi.h"
#include "esp_now.h"

static volatile int s_send_cb_seen;
static volatile int s_send_status;

static void on_recv(const esp_now_recv_info_t *info, const uint8_t *data, int len)
{
    (void)info;
    printf("ESPNOW_RX len=%d first=0x%02x\n", len, len > 0 ? data[0] : 0);
    fflush(stdout);
}

/* Verify-first: v6.1 esp_now_send_cb_t is (const esp_now_send_info_t *,
 * esp_now_send_status_t) (esp_now.h:127). */
static void on_send(const esp_now_send_info_t *info, esp_now_send_status_t status)
{
    (void)info;
    s_send_status = (int)status;
    s_send_cb_seen = 1;
    printf("ESPNOW_SEND_CB status=%d\n", (int)status);
    fflush(stdout);
}

void app_main(void)
{
    esp_err_t err = nvs_flash_init();
    if (err == ESP_ERR_NVS_NO_FREE_PAGES || err == ESP_ERR_NVS_NEW_VERSION_FOUND) {
        ESP_ERROR_CHECK(nvs_flash_erase());
        err = nvs_flash_init();
    }
    printf("ESPNOW_NVS err=0x%" PRIx32 "\n", (uint32_t)err);

    err = esp_netif_init();
    printf("ESPNOW_NETIF err=0x%" PRIx32 "\n", (uint32_t)err);
    err = esp_event_loop_create_default();
    printf("ESPNOW_EVENTLOOP err=0x%" PRIx32 "\n", (uint32_t)err);

    wifi_init_config_t wcfg = WIFI_INIT_CONFIG_DEFAULT();
    err = esp_wifi_init(&wcfg);
    printf("ESPNOW_WIFI_INIT err=0x%" PRIx32 "\n", (uint32_t)err);
    err = esp_wifi_set_mode(WIFI_MODE_STA);
    printf("ESPNOW_WIFI_MODE err=0x%" PRIx32 "\n", (uint32_t)err);
    err = esp_wifi_start();
    printf("ESPNOW_WIFI_START err=0x%" PRIx32 "\n", (uint32_t)err);

    err = esp_now_init();
    printf("ESPNOW_INIT err=0x%" PRIx32 "\n", (uint32_t)err);
    err = esp_now_register_recv_cb(on_recv);
    printf("ESPNOW_RECV_CB err=0x%" PRIx32 "\n", (uint32_t)err);
    err = esp_now_register_send_cb(on_send);
    printf("ESPNOW_SEND_CB_REG err=0x%" PRIx32 "\n", (uint32_t)err);

    static const uint8_t bcast[6] = {0xff, 0xff, 0xff, 0xff, 0xff, 0xff};
    esp_now_peer_info_t peer;
    memset(&peer, 0, sizeof(peer));
    memcpy(peer.peer_addr, bcast, 6);
    peer.channel = 0;
    peer.encrypt = false;
    err = esp_now_add_peer(&peer);
    printf("ESPNOW_PEER err=0x%" PRIx32 "\n", (uint32_t)err);

    static const uint8_t payload[] = "S31ESPNOW";
    err = esp_now_send(bcast, payload, sizeof(payload) - 1);
    printf("ESPNOW_SEND err=0x%" PRIx32 "\n", (uint32_t)err);

    for (int i = 0; i < 50 && !s_send_cb_seen; i++) vTaskDelay(pdMS_TO_TICKS(10));
    printf("ESPNOW_TX cb_seen=%d status=%d\n", s_send_cb_seen, s_send_status);
    printf("ESPNOW_DONE\n");
    fflush(stdout);
    for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
}
