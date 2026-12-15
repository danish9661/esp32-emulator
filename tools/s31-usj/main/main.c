// ESP32-S31 USB Serial/JTAG register-TX stimulus (FIXEDBIN #7): the
// FE usbserial cell shape (tests/e2e/esp32sim-usbserial.spec.js,
// S3/C6 guest tokens verbatim) retargeted at the S31 USJ block.
// Register map (IDF v6.1 fff9895c, soc/esp32s31/register/soc/
// usb_serial_jtag_reg.h + reg_base.h:38 DR_REG_USB_SERIAL_JTAG_BASE
// 0x20391000): EP1_REG +0x0, EP1_CONF +0x4 (WR_DONE bit0,
// SERIAL_IN_EP_DATA_FREE bit1), INT_RAW +0x8 (TX_DONE bit3), INT_ENA
// +0x10, INT_CLR +0x14, CONF0 +0x18. Offsets/bit positions are the
// shared UsbSerialJtag map (esp_periph usb_serial_jtag.rs).
// Clock/reset gate: HP_SYS_CLKRST USB_DEVICE_CTRL0 @ 0x20587144
// (BASE 0x20587000 + 0x144, hp_sys_clkrst_reg.h:3263: APB_CLK_EN
// bit0 default 1, RST_EN bit1) -- engine USB_CLOCK (periph.rs:30),
// clock_write masks bit0. Guest explicitly sets APB_CLK_EN and
// clears RST_EN before poking the block, mirroring how the S3/C6
// Arduino HWCDC path relies on the ROM/IDF having clocked USJ.
// Console traffic (printf) goes to UART0; the USJ-TX bytes
// ("USJ-HELLO-42") surface on the engine serial slot 0 via
// console_take (soc.rs merges UsbS31 host_receive into slot 0).
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

static volatile uint32_t *const USJ_EP1 = (volatile uint32_t *)(0x20391000u + 0x0);
static volatile uint32_t *const USJ_EP1_CONF = (volatile uint32_t *)(0x20391000u + 0x4);
static volatile uint32_t *const USJ_INT_RAW = (volatile uint32_t *)(0x20391000u + 0x8);
static volatile uint32_t *const USJ_INT_ENA = (volatile uint32_t *)(0x20391000u + 0x10);
static volatile uint32_t *const USJ_CONF0 = (volatile uint32_t *)(0x20391000u + 0x18);
static volatile uint32_t *const USJ_PCR = (volatile uint32_t *)0x20587144u; /* HP_SYS_CLKRST USB_DEVICE_CTRL0 */

void app_main(void)
{
    vTaskDelay(pdMS_TO_TICKS(300));
    printf("S31_USJ_READY\n");
    fflush(stdout);

    uint32_t pcr = *USJ_PCR;
    printf("USJ_PCR_INIT:%08" PRIx32 "\n", pcr);
    *USJ_PCR = (pcr | (1u << 0)) & ~(1u << 1); /* APB_CLK_EN=1, RST_EN=0 */
    printf("USJ_PCR:%08" PRIx32 "\n", *USJ_PCR);
    fflush(stdout);

    *USJ_INT_ENA = (1 << 2) | (1 << 3);
    *USJ_CONF0 = 1;
    printf("USJ_CONF0:%08x\n", (unsigned)*USJ_CONF0);
    printf("USJ_FREE:%u\n", (unsigned)((*USJ_EP1_CONF >> 1) & 1));
    const char *msg = "USJ-HELLO-42";
    for (int i = 0; msg[i]; i++) *USJ_EP1 = (uint8_t)msg[i];
    *USJ_EP1_CONF = 1;
    vTaskDelay(pdMS_TO_TICKS(80));
    printf("USJ_TXDONE:%u\n", (unsigned)((*USJ_INT_RAW >> 3) & 1));
    printf("USJ_RAW:%08x\n", (unsigned)*USJ_INT_RAW);
    printf("USJ_DONE\n");
    printf("USJ7_DONE\n");
    fflush(stdout);
    for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
}
