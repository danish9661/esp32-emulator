// ESP32-S31 USB-host stimulus (FIXEDBIN #3): IDF usb_host_install +
// client register + lib_handle_events pump (the C2/S3/P4-proven guest
// shape, docs/evidence/p4-usbhost-guest-2026-12-14/usbhost_p4.ino:62-74).
// Enumeration needs a downstream gadget peer: wasm bridge
// esp32sim_usb_host_peer_attach (wasm/src/host_bridge.rs:2036) or the
// engine-test shape set_usb_host_peer(CdcGadgetPeer 0x303a:0x4001 FS);
// the native CLI has no gadget-peer flag (fixtures3 evidence), so a bare
// native boot proves INSTALL/CLIENT + USBHOST_NO_DEVICE. Prints
// USBHOST_ENUM:<vid>:<pid> when a device enumerates and opens.
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "esp_err.h"
#include "esp_timer.h"
#include "usb/usb_host.h"
#include "usb/usb_types_stack.h"

static usb_host_client_handle_t s_client;
static volatile int s_no_device_printed;
static volatile int s_enumerated;

static void on_client_event(const usb_host_client_event_msg_t *msg, void *arg)
{
    (void)arg;
    if (msg->event == USB_HOST_CLIENT_EVENT_NEW_DEV) {
        printf("USBHOST_NEW_DEV addr=%d\n", msg->new_dev.address);
    } else if (msg->event == USB_HOST_CLIENT_EVENT_DEV_GONE) {
        printf("USBHOST_DEV_GONE\n");
    }
    fflush(stdout);
}

static void try_device(uint8_t addr)
{
    usb_device_handle_t dev = NULL;
    if (usb_host_device_open(s_client, addr, &dev) != ESP_OK || dev == NULL) {
        printf("USBHOST_OPEN_FAIL addr=%d\n", addr);
        fflush(stdout);
        return;
    }
    const usb_device_desc_t *dd = NULL;
    if (usb_host_get_device_descriptor(dev, &dd) == ESP_OK && dd != NULL) {
        printf("USBHOST_ENUM:%04x:%04x\n", dd->idVendor, dd->idProduct);
        s_enumerated = 1;
    } else {
        printf("USBHOST_ENUM_FAIL addr=%d\n", addr);
    }
    fflush(stdout);
    usb_host_device_close(s_client, dev);
}

void app_main(void)
{
    printf("USBHOST_READY\n");
    fflush(stdout);
    int64_t t0 = esp_timer_get_time();

    usb_host_config_t cfg;
    memset(&cfg, 0, sizeof(cfg));
    cfg.skip_phy_setup = false;
    cfg.root_port_unpowered = false;
    cfg.intr_flags = 0;
    cfg.enum_filter_cb = NULL;
    cfg.peripheral_map = 0;
    esp_err_t err = usb_host_install(&cfg);
    printf("USBHOST_INSTALL:%d\n", (int)err);
    fflush(stdout);
    if (err != ESP_OK) {
        printf("USBHOST_DONE install_failed\n");
        fflush(stdout);
        for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
    }

    usb_host_client_config_t cconf;
    memset(&cconf, 0, sizeof(cconf));
    cconf.is_synchronous = false;
    cconf.max_num_event_msg = 4;
    cconf.async.client_event_callback = on_client_event;
    cconf.async.callback_arg = NULL;
    err = usb_host_client_register(&cconf, &s_client);
    printf("USBHOST_CLIENT:%d\n", (int)err);
    fflush(stdout);

    for (;;) {
        if (s_client != NULL) {
            usb_host_lib_handle_events(20, NULL);
            usb_host_client_handle_events(s_client, 0);
        }
        if (!s_enumerated) {
            uint8_t addrs[4];
            int n = 0;
            if (usb_host_device_addr_list_fill(4, addrs, &n) == ESP_OK && n > 0) {
                try_device(addrs[0]);
                printf("USBHOST_DONE enumerated\n");
                fflush(stdout);
            } else if (!s_no_device_printed && esp_timer_get_time() - t0 > 5000000) {
                s_no_device_printed = 1;
                printf("USBHOST_NO_DEVICE\nUSBHOST_DONE no_device\n");
                fflush(stdout);
            }
        }
        vTaskDelay(pdMS_TO_TICKS(10));
    }
}
