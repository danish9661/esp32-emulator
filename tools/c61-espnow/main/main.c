// ESP32-C61 ESP-NOW IDF fixture (not Arduino): IDF esp_wifi STA +
// esp_now init, channel 6, broadcast peer, one send of "C61ESPNOW",
// send-callback report. Adapted from tools/s31-espnow (IDF v6.1
// shape; the v5.5.4 esp_now.h:120,127 callback types are the same
// (esp_now_recv_info_t*) / (esp_now_send_info_t*, status) forms).
//
// Tokens mirror the wireless-chips ESP-NOW guest + s31-espnow:
// ESPNOW_INIT err=0x0, ESPNOW_CHAN err=0x0, ESPNOW_PEER err=0x0,
// ESPNOW_SEND_BEGIN, ESPNOW_SEND_CB status=0, ESPNOW_SEND err=0x0,
// ESPNOW_TX cb_seen=1, ESPNOW_DONE. The receive callback prints
// ESPNOW_RX len=<n> first=0x43 payload=C61ESPNOW. Native proof is
// the TX side (the CLI has no ESP-NOW injection flag); RX is the FE
// espnowLoopback cell (esp32sim_espnow_receive reinjects the guest's
// own TX frame). To give that reinjection a window, the app waits
// up to 5 s for an RX after the TX callback before printing DONE,
// and keeps running afterwards so late callbacks still print.
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "esp_err.h"
#include "esp_event.h"
#include "esp_netif.h"
#include "esp_wifi.h"
#include "esp_now.h"
#include "nvs_flash.h"

static volatile int s_send_cb_seen;
static volatile int s_send_status;
static volatile int s_recv_seen;

static void on_recv(const esp_now_recv_info_t *info, const uint8_t *data, int len)
{
    (void)info;
    char payload[64];
    int n = len < (int)sizeof(payload) - 1 ? len : (int)sizeof(payload) - 1;
    if (n < 0) n = 0;
    memcpy(payload, data, n);
    payload[n] = '\0';
    s_recv_seen = 1;
    printf("ESPNOW_RX len=%d first=0x%02x payload=%s\n", len,
           len > 0 ? data[0] : 0, payload);
    fflush(stdout);
}

/* v5.5.4 esp_now.h:127: (const esp_now_send_info_t *, esp_now_send_status_t). */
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
    printf("C61ESPNOW_START\n");
    fflush(stdout);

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
    err = esp_wifi_set_channel(6, WIFI_SECOND_CHAN_NONE);
    printf("ESPNOW_CHAN err=0x%" PRIx32 " chan=6\n", (uint32_t)err);
    err = esp_now_register_recv_cb(on_recv);
    printf("ESPNOW_RECV_CB err=0x%" PRIx32 "\n", (uint32_t)err);
    err = esp_now_register_send_cb(on_send);
    printf("ESPNOW_SEND_CB_REG err=0x%" PRIx32 "\n", (uint32_t)err);

    static const uint8_t bcast[6] = {0xff, 0xff, 0xff, 0xff, 0xff, 0xff};
    esp_now_peer_info_t peer;
    memset(&peer, 0, sizeof(peer));
    memcpy(peer.peer_addr, bcast, 6);
    peer.channel = 6;
    peer.encrypt = false;
    err = esp_now_add_peer(&peer);
    printf("ESPNOW_PEER err=0x%" PRIx32 "\n", (uint32_t)err);

    static const uint8_t payload[] = "C61ESPNOW"; /* 9 bytes, first=0x43 'C' */
    printf("ESPNOW_SEND_BEGIN\n");
    fflush(stdout);
    err = esp_now_send(bcast, payload, sizeof(payload) - 1);
    printf("ESPNOW_SEND err=0x%" PRIx32 "\n", (uint32_t)err);
    fflush(stdout);

    for (int i = 0; i < 50 && !s_send_cb_seen; i++) vTaskDelay(pdMS_TO_TICKS(10));
    printf("ESPNOW_TX cb_seen=%d status=%d\n", s_send_cb_seen, s_send_status);
    fflush(stdout);

    /* RX window for the FE espnowLoopback reinjection (native: none). */
    for (int i = 0; i < 50 && !s_recv_seen; i++) vTaskDelay(pdMS_TO_TICKS(100));
    printf("ESPNOW_RX_WAIT seen=%d\n", s_recv_seen);
    printf("ESPNOW_DONE\n");
    fflush(stdout);
    for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
}
