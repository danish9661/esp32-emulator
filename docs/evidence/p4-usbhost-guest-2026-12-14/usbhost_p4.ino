#include <Arduino.h>
extern "C" {
#include "usb/usb_host.h"
#include "usb/usb_types_stack.h"
}
static usb_host_client_handle_t gClient = nullptr;
static bool gNoDevicePrinted = false;
static uint32_t gBootMs = 0;
static void IRAM_ATTR onTransferDone(usb_transfer_t *t) {
  if (!t) return;
  if (t->status == USB_TRANSFER_STATUS_COMPLETED) {
    int ctx = (int)(intptr_t)t->context;
    if (ctx == 2) { char buf[65]; int n = t->actual_num_bytes < 64 ? t->actual_num_bytes : 64; memcpy(buf, t->data_buffer, n); buf[n] = 0;
      Serial.printf("USBHOST_ECHO:%s\n", buf);
    } else { Serial.printf("USBHOST_CTRL_DONE ctx=%d bytes=%d\n", ctx, (int)t->actual_num_bytes); }
  } else { Serial.printf("USBHOST_XFER_ERR status=%d ctx=%d\n", (int)t->status, (int)(intptr_t)t->context); }
}
static void onClientEvent(const usb_host_client_event_msg_t *msg, void *arg) {
  (void)arg;
  if (msg->event == USB_HOST_CLIENT_EVENT_NEW_DEV) Serial.printf("USBHOST_NEW_DEV addr=%d\n", msg->new_dev.address);
  else if (msg->event == USB_HOST_CLIENT_EVENT_DEV_GONE) Serial.println("USBHOST_DEV_GONE");
}
static usb_transfer_t *allocXfer(size_t bufSize, int ctx, uint8_t epAddr, usb_device_handle_t dev, int numBytes) {
  usb_transfer_t *t = nullptr;
  if (usb_host_transfer_alloc(bufSize, 0, &t) != ESP_OK || !t) return nullptr;
  t->callback = onTransferDone; t->context = (void *)(intptr_t)ctx;
  t->device_handle = dev; t->bEndpointAddress = epAddr; t->num_bytes = numBytes;
  return t;
}
static void tryUseDevice(uint8_t addr) {
  usb_device_handle_t dev = nullptr;
  if (usb_host_device_open(gClient, addr, &dev) != ESP_OK || !dev) { Serial.println("USBHOST_OPEN_FAIL"); return; }
  const usb_device_desc_t *dd = nullptr;
  if (usb_host_get_device_descriptor(dev, &dd) == ESP_OK && dd) Serial.printf("USBHOST_ENUM:%04x:%04x\n", dd->idVendor, dd->idProduct);
  const usb_config_desc_t *cd = nullptr;
  if (usb_host_get_active_config_descriptor(dev, &cd) != ESP_OK || !cd) { Serial.println("USBHOST_NO_ACTIVE_CONFIG"); usb_host_device_close(gClient, dev); return; }
  uint8_t outEp = 0, inEp = 0; int ifaceClass = -1;
  const uint8_t *p = (const uint8_t *)cd; int remaining = cd->wTotalLength;
  while (remaining >= 2) {
    int len = p[0], type = p[1]; if (len < 2 || len > remaining) break;
    if (type == 4 && len >= 9) ifaceClass = p[5]; if (type == 5 && len >= 7 && ifaceClass == 0x0a) { uint8_t epAddr = p[2], attrs = p[3];
      if ((attrs & 3) == 2 && (epAddr & 0x80)) inEp = epAddr & 0x7f; if ((attrs & 3) == 2 && !(epAddr & 0x80)) outEp = epAddr & 0x7f; }
    p += len; remaining -= len;
  }
  Serial.printf("USBHOST_CDC outEp=%d inEp=%d\n", outEp, inEp);
  usb_host_interface_claim(gClient, dev, 0, 0); usb_host_interface_claim(gClient, dev, 1, 0);
  { usb_transfer_t *t = allocXfer(64, 1, 0, dev, 8 + 7);
    if (t) { uint8_t *b = t->data_buffer; memset(b, 0, 64); b[0] = 0x21; b[1] = 0x20; b[6] = 7;
      uint8_t lc[7] = {0x00, 0xc2, 0x01, 0x00, 0x00, 0x00, 0x08}; memcpy(b + 8, lc, 7);
      usb_host_transfer_submit_control(gClient, t); } }
  const char *payload = "USBHOSTCELL42"; int plen = strlen(payload);
  { usb_transfer_t *t = allocXfer(64, 3, outEp, dev, plen); if (t) { memcpy(t->data_buffer, payload, plen); usb_host_transfer_submit(t); } }
  { usb_transfer_t *t = allocXfer(64, 2, inEp | 0x80, dev, 64); if (t) usb_host_transfer_submit(t); }
  Serial.println("USBHOST_SUBMITTED");
}
void setup() {
  Serial.begin(115200); delay(500); gBootMs = millis();
  Serial.println("P4_USBHOST_READY");
  usb_host_config_t cfg = {};
  cfg.skip_phy_setup = false; cfg.root_port_unpowered = false; cfg.intr_flags = 0;
  cfg.enum_filter_cb = nullptr; memset(&cfg.fifo_settings_custom, 0, sizeof(cfg.fifo_settings_custom)); cfg.peripheral_map = 0;
  esp_err_t err = usb_host_install(&cfg); Serial.printf("USBHOST_INSTALL:%d\n", (int)err);
  if (err != ESP_OK) return;
  usb_host_client_config_t cconf = {}; cconf.is_synchronous = false; cconf.max_num_event_msg = 4;
  cconf.async.client_event_callback = onClientEvent; cconf.async.callback_arg = nullptr;
  err = usb_host_client_register(&cconf, &gClient); Serial.printf("USBHOST_CLIENT:%d\n", (int)err);
}
static bool gOpened = false;
void loop() {
  // IDF v5.5 async model: the library's own processing (hub/enum/usbh) runs only
  // inside usb_host_lib_handle_events(); usb_host_client_handle_events() just
  // drains this client's callbacks. Calling only the client call (the sweep-5
  // sketch) leaves the port forever in the post-connect debounce state.
  if (gClient) { usb_host_lib_handle_events(20, nullptr); usb_host_client_handle_events(gClient, 0); }
  if (!gOpened) {
    uint8_t addrs[4]; int n = 0;
    if (usb_host_device_addr_list_fill(4, addrs, &n) == ESP_OK && n > 0) { gOpened = true; tryUseDevice(addrs[0]); }
    else if (!gNoDevicePrinted && millis() - gBootMs > 20000) { gNoDevicePrinted = true; Serial.println("USBHOST_NO_DEVICE"); }
  }
  delay(10);
}
