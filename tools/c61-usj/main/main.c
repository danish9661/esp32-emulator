// ESP32-C61 USB Serial/JTAG register-TX media fixture (IDF v5.5.4):
// FE usbserial cell shape (tests/e2e/esp32sim-usbserial.spec.js,
// S3/C6 guest tokens) retargeted at the C61 USJ block, mirroring
// tools/s31-usj token-for-token. Register map (IDF v5.5.4
// soc/esp32c61/register/soc/usb_serial_jtag_reg.h + reg_base.h:21
// DR_REG_USB_SERIAL_JTAG_BASE 0x6000F000): EP1_REG +0x0, EP1_CONF
// +0x4 (WR_DONE bit0, SERIAL_IN_EP_DATA_FREE bit1), INT_RAW +0x8
// (SERIAL_IN_EMPTY/TX_DONE bit3), INT_ENA +0x10 (RECV_PKT bit2,
// IN_EMPTY bit3), CONF0 +0x18 (bit0 = USB_CONF0_UART_PHY_SEL-class
// enable written by the sketch, read back verbatim).
// Clock gate: PCR_USB_DEVICE_CONF at DR_REG_PCR_BASE 0x60096000
// (reg_base.h:40) + 0x80 = 0x60096080 (pcr_reg.h:975-999:
// USB_DEVICE_CLK_EN bit0 default 1, RST_EN bit1, READY bit2 RO).
// Guest sets CLK_EN and clears RST_EN before poking the block.
// Console traffic (printf) goes to UART0; the USJ-TX bytes
// ("USJ-HELLO-42") surface on the engine serial slot 0 via
// console_take, interleaving under --console both.
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

static volatile uint32_t *const USJ_EP1 = (volatile uint32_t *)(0x6000f000u + 0x0);
static volatile uint32_t *const USJ_EP1_CONF = (volatile uint32_t *)(0x6000f000u + 0x4);
static volatile uint32_t *const USJ_INT_RAW = (volatile uint32_t *)(0x6000f000u + 0x8);
static volatile uint32_t *const USJ_INT_ENA = (volatile uint32_t *)(0x6000f000u + 0x10);
static volatile uint32_t *const USJ_CONF0 = (volatile uint32_t *)(0x6000f000u + 0x18);
static volatile uint32_t *const USJ_PCR = (volatile uint32_t *)(0x60096000u + 0x80u);

void app_main(void)
{
    vTaskDelay(pdMS_TO_TICKS(300));
    printf("C61_USJ_READY\n");
    fflush(stdout);

    uint32_t pcr = *USJ_PCR;
    printf("USJ_PCR_INIT:%08" PRIx32 "\n", pcr);
    *USJ_PCR = (pcr | (1u << 0)) & ~(1u << 1); /* CLK_EN=1, RST_EN=0 */
    printf("USJ_PCR:%08" PRIx32 "\n", *USJ_PCR);
    fflush(stdout);

    *USJ_INT_ENA = (1 << 2) | (1 << 3);
    *USJ_CONF0 = 1;
    printf("USJ_CONF0:%08x\n", (unsigned)*USJ_CONF0);
    printf("USJ_FREE:%u\n", (unsigned)((*USJ_EP1_CONF >> 1) & 1));
    fflush(stdout);
    const char *msg = "USJ-HELLO-42";
    for (int i = 0; msg[i]; i++) *USJ_EP1 = (uint8_t)msg[i];
    *USJ_EP1_CONF = 1;
    vTaskDelay(pdMS_TO_TICKS(80));
    printf("USJ_TXDONE:%u\n", (unsigned)((*USJ_INT_RAW >> 3) & 1));
    printf("USJ_RAW:%08x\n", (unsigned)*USJ_INT_RAW);
    printf("USJ_DONE\n");
    printf("C61_USJ_DONE\n");
    fflush(stdout);
    for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
}
