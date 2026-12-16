// ESP32-C61 Wi-Fi STA IDF fixture (not Arduino): scan first, then join.
// Adapted from IDF v5.5.4 examples/wifi/getting_started/station +
// examples/wifi/scan. Target APs, in order:
//   1. "ESP-GUEST" open -- the FE gateway virtual AP (runner default
//      ssid when attrs.ssid is absent, esp32sc-runner.ts startGateway;
//      the esp32sim-wireless-chips C5 cell joins exactly this AP).
//   2. "esp32sim" / "esp32sim-pass" -- the engine internal virtual AP
//      (esp32sim_wifi 'ssid=esp32sim,psk=esp32sim-pass'), only tried
//      when attempt 1 got no IP AND a scan actually saw that SSID.
// Tokens mirror the wireless-chips C5 guest (SCAN n=, SCAN-SSID=,
// STATUS= (3 = WL_CONNECTED, 6 = WL_DISCONNECTED), IP=, SSID=) plus
// IDF station lines ("wifi station: got ip:", "connected to ap
// SSID:..."). Every stage continues on error and the app always ends
// at C61WIFI_DONE, so a native boot with no AP around still proves
// init + scan completion; the FE gateway cell proves join + DHCP
// (STATUS=3, IP=192.168.4.x). Scan runs BEFORE any connect attempt:
// post-association scans stall against the gateway AP (wireless-chips
// spec note).
#include <inttypes.h>
#include <stdint.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>
#include "freertos/FreeRTOS.h"
#include "freertos/event_groups.h"
#include "freertos/task.h"
#include "esp_err.h"
#include "esp_event.h"
#include "esp_log.h"
#include "esp_netif.h"
#include "esp_wifi.h"
#include "lwip/ip4_addr.h"
#include "nvs_flash.h"

#define WIFI_CONNECTED_BIT BIT0
#define WIFI_FAIL_BIT      BIT1
#define MAX_RETRY          2
#define SCAN_MAX_RECORDS   32
#define CONNECT_WAIT_MS    8000

static EventGroupHandle_t s_wifi_event_group;
static int s_retry_num;
static int s_scan_saw_esp32sim;

static void event_handler(void *arg, esp_event_base_t event_base,
                          int32_t event_id, void *event_data)
{
    if (event_base == WIFI_EVENT && event_id == WIFI_EVENT_STA_START) {
        esp_wifi_connect();
    } else if (event_base == WIFI_EVENT && event_id == WIFI_EVENT_STA_DISCONNECTED) {
        if (s_retry_num < MAX_RETRY) {
            esp_wifi_connect();
            s_retry_num++;
            ESP_LOGI("wifi station", "retry to connect to the AP");
        } else {
            xEventGroupSetBits(s_wifi_event_group, WIFI_FAIL_BIT);
        }
        ESP_LOGI("wifi station", "connect to the AP fail");
    } else if (event_base == IP_EVENT && event_id == IP_EVENT_STA_GOT_IP) {
        ip_event_got_ip_t *event = (ip_event_got_ip_t *)event_data;
        ESP_LOGI("wifi station", "got ip:" IPSTR, IP2STR(&event->ip_info.ip));
        printf("C61WIFI_GOT_IP ip=" IPSTR "\n", IP2STR(&event->ip_info.ip));
        fflush(stdout);
        s_retry_num = 0;
        xEventGroupSetBits(s_wifi_event_group, WIFI_CONNECTED_BIT);
    }
}

// One bounded connect attempt. Returns 1 when GOT_IP arrived.
static int attempt_connect(const char *ssid, const char *password, wifi_auth_mode_t threshold)
{
    wifi_config_t cfg = {0};
    strlcpy((char *)cfg.sta.ssid, ssid, sizeof(cfg.sta.ssid));
    strlcpy((char *)cfg.sta.password, password, sizeof(cfg.sta.password));
    cfg.sta.threshold.authmode = threshold;
    cfg.sta.sae_pwe_h2e = WPA3_SAE_PWE_BOTH;
    s_retry_num = 0;
    xEventGroupClearBits(s_wifi_event_group, WIFI_CONNECTED_BIT | WIFI_FAIL_BIT);
    esp_err_t err = esp_wifi_set_config(WIFI_IF_STA, &cfg);
    printf("C61WIFI_SETCFG ssid=%s err=0x%" PRIx32 "\n", ssid, (uint32_t)err);
    fflush(stdout);
    if (err != ESP_OK) {
        return 0;
    }
    err = esp_wifi_connect();
    printf("C61WIFI_CONNECT ssid=%s err=0x%" PRIx32 "\n", ssid, (uint32_t)err);
    fflush(stdout);
    EventBits_t bits = xEventGroupWaitBits(s_wifi_event_group,
                                           WIFI_CONNECTED_BIT | WIFI_FAIL_BIT,
                                           pdFALSE, pdFALSE,
                                           pdMS_TO_TICKS(CONNECT_WAIT_MS));
    printf("C61WIFI_WAIT ssid=%s bits=0x%" PRIx32 "\n", ssid, (uint32_t)bits);
    fflush(stdout);
    return (bits & WIFI_CONNECTED_BIT) != 0;
}

static void print_status(const char *ssid, int connected)
{
    esp_netif_t *netif = esp_netif_get_handle_from_ifkey("WIFI_STA_DEF");
    ip4_addr_t ip = {0};
    if (netif) {
        esp_netif_ip_info_t info;
        if (esp_netif_get_ip_info(netif, &info) == ESP_OK) {
            ip.addr = info.ip.addr;
        }
    }
    printf("STATUS=%d\n", connected ? 3 : 6);
    printf("IP=" IPSTR "\n", IP2STR(&ip));
    printf("SSID=%s\n", ssid);
    fflush(stdout);
}

void app_main(void)
{
    printf("C61WIFI_START\n");
    fflush(stdout);

    esp_err_t err = nvs_flash_init();
    if (err == ESP_ERR_NVS_NO_FREE_PAGES || err == ESP_ERR_NVS_NEW_VERSION_FOUND) {
        ESP_ERROR_CHECK(nvs_flash_erase());
        err = nvs_flash_init();
    }
    printf("C61WIFI_NVS err=0x%" PRIx32 "\n", (uint32_t)err);

    err = esp_netif_init();
    printf("C61WIFI_NETIF err=0x%" PRIx32 "\n", (uint32_t)err);
    err = esp_event_loop_create_default();
    printf("C61WIFI_EVENTLOOP err=0x%" PRIx32 "\n", (uint32_t)err);
    esp_netif_create_default_wifi_sta();

    s_wifi_event_group = xEventGroupCreate();
    wifi_init_config_t wcfg = WIFI_INIT_CONFIG_DEFAULT();
    err = esp_wifi_init(&wcfg);
    printf("C61WIFI_INIT err=0x%" PRIx32 "\n", (uint32_t)err);
    esp_event_handler_instance_t inst_any = NULL, inst_ip = NULL;
    err = esp_event_handler_instance_register(WIFI_EVENT, ESP_EVENT_ANY_ID,
                                              event_handler, NULL, &inst_any);
    printf("C61WIFI_EVT_WIFI err=0x%" PRIx32 "\n", (uint32_t)err);
    err = esp_event_handler_instance_register(IP_EVENT, ESP_EVENT_ANY_ID,
                                              event_handler, NULL, &inst_ip);
    printf("C61WIFI_EVT_IP err=0x%" PRIx32 "\n", (uint32_t)err);
    err = esp_wifi_set_mode(WIFI_MODE_STA);
    printf("C61WIFI_MODE err=0x%" PRIx32 "\n", (uint32_t)err);
    err = esp_wifi_start();
    printf("C61WIFI_WIFI_START err=0x%" PRIx32 "\n", (uint32_t)err);
    fflush(stdout);

    // Scan BEFORE joining (bounded blocking scan), exactly like the
    // wireless-chips guest: SCAN n= then one SCAN-SSID= per record.
    err = esp_wifi_scan_start(NULL, true);
    printf("SCAN_START err=0x%" PRIx32 "\n", (uint32_t)err);
    fflush(stdout);
    uint16_t ap_count = 0;
    err = esp_wifi_scan_get_ap_num(&ap_count);
    printf("SCAN_GETNUM err=0x%" PRIx32 "\n", (uint32_t)err);
    printf("SCAN n=%u\n", (unsigned)ap_count);
    fflush(stdout);
    if (err == ESP_OK && ap_count > 0) {
        uint16_t want = ap_count < SCAN_MAX_RECORDS ? ap_count : SCAN_MAX_RECORDS;
        wifi_ap_record_t *records = calloc(want, sizeof(wifi_ap_record_t));
        if (records) {
            uint16_t got = want;
            err = esp_wifi_scan_get_ap_records(&got, records);
            printf("SCAN_GETREC err=0x%" PRIx32 " got=%u\n", (uint32_t)err, (unsigned)got);
            for (uint16_t i = 0; i < got; i++) {
                printf("SCAN-SSID=%s\n", (char *)records[i].ssid);
                if (strcmp((char *)records[i].ssid, "esp32sim") == 0) {
                    s_scan_saw_esp32sim = 1;
                }
            }
            fflush(stdout);
            free(records);
        }
    }

    int connected = attempt_connect("ESP-GUEST", "", WIFI_AUTH_OPEN);
    const char *who = "ESP-GUEST";
    if (!connected && s_scan_saw_esp32sim) {
        connected = attempt_connect("esp32sim", "esp32sim-pass", WIFI_AUTH_WPA2_PSK);
        who = "esp32sim";
    }
    if (connected) {
        ESP_LOGI("wifi station", "connected to ap SSID:%s", who);
    } else {
        ESP_LOGI("wifi station", "Failed to connect to SSID:ESP-GUEST");
    }
    print_status(who, connected);

    printf("C61WIFI_DONE\n");
    fflush(stdout);
    for (;;) {
        vTaskDelay(pdMS_TO_TICKS(1000));
    }
}
