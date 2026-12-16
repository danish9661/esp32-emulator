// ESP32-C61 bridge SPI-slave stimulus (FIXEDBIN): IDF spi_master on SPI2_HOST
// (GP-SPI2) with a manual CS GPIO held across each register frame, talking to
// the four synchronous bridge slave kinds the wasm host answers in-engine
// (wasm/src/host_bridge.rs SpiSlave::exchange, kinds MFRC522=1 / NRF24=2 /
// CC1101=3 / MCP3008=4, dispatch keyed (host,cs)). Pins are the proven C61
// GP-SPI2 native set (soc/spi_pins.h: CLK6 MOSI7 MISO2 CS8) — the exact
// board pins tools/c61-sdspi and the FE SD-over-SPI C61 cell wire repurposed
// as a shared SPI bus: one slave per FE circuit, this guest's stage for
// that slave reads exact values, the other stages clock garbage at it and
// print it verbatim. Framing per device mirrors the engine proofs and the
// S31 fixture (tools/s31-spislaves/main/main.c, token-for-token):
//  - MCP3008 (spi_slave_mcp3008_s31_per_byte_manual_cs_windows_rearm_framing):
//    3-byte window [0x28,0xFF,0xFF] (start + single-ended CH2), code =
//    (rx[1]<<2)|(rx[2]>>6).
//  - MFRC522 (spi_slave_mfrc522_*): addr byte ((reg<<1)&0x7E)|read_bit,
//    value on the second byte; VersionReg 0x37 read = 0xEE/0xFF -> 0x92;
//    soft reset = CommandReg 0x01 <- 0x0F (addr 0x02), VersionReg survives.
//  - NRF24 (spi_slave_nrf24_*): STATUS returned on the command byte;
//    R_REGISTER CONFIG 0x00 -> 0x08, STATUS reg 0x07 -> 0x0e.
//  - CC1101 (spi_slave_cc1101_*): read addr 0x80|reg, value on second byte;
//    VERSION 0x31 -> 0x14, MARCSTATE 0x35 -> 0x01 (IDLE).
// Every stage prints its spi err + raw tx/rx hex and CONTINUES on any
// value; with no slave attached (native CLI, --board none) MISO floats at
// 0xFF and the verbatim bytes are the proof of the master path.
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "driver/gpio.h"
#include "driver/spi_master.h"
#include "esp_err.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

#define PIN_CLK 6
#define PIN_MOSI 7
#define PIN_MISO 2
#define PIN_CS 8

static spi_device_handle_t dev;

static esp_err_t xfer_cs(const uint8_t *tx, int len, uint8_t *rx)
{
    spi_transaction_t t;
    memset(&t, 0, sizeof(t));
    t.length = (size_t)len * 8;
    t.tx_buffer = tx;
    t.rx_buffer = rx;
    memset(rx, 0, (size_t)len);
    gpio_set_level((gpio_num_t)PIN_CS, 0);
    esp_err_t err = spi_device_polling_transmit(dev, &t);
    gpio_set_level((gpio_num_t)PIN_CS, 1);
    vTaskDelay(pdMS_TO_TICKS(5));
    return err;
}

static void print_hex6(const char *tag, const uint8_t *b, int n)
{
    printf("%s=", tag);
    for (int i = 0; i < n; i++) printf("%02x", b[i]);
}

void app_main(void)
{
    printf("SPISLAVE_BOOT\n");
    fflush(stdout);
    spi_bus_config_t bus = {
        .mosi_io_num = PIN_MOSI,
        .miso_io_num = PIN_MISO,
        .sclk_io_num = PIN_CLK,
        .quadwp_io_num = -1,
        .quadhd_io_num = -1,
        .max_transfer_sz = 16,
    };
    esp_err_t err = spi_bus_initialize(SPI2_HOST, &bus, SPI_DMA_DISABLED);
    printf("SPISLAVE_BUS err=0x%x\n", (unsigned)err);
    fflush(stdout);
    if (err == ESP_OK) {
        spi_device_interface_config_t dc = {
            .clock_speed_hz = 1000000,
            .mode = 0,
            .spics_io_num = -1, // manual CS GPIO (see header comment)
            .queue_size = 8,
        };
        err = spi_bus_add_device(SPI2_HOST, &dc, &dev);
        printf("SPISLAVE_DEV err=0x%x\n", (unsigned)err);
        fflush(stdout);
    }
    if (err == ESP_OK) err = gpio_set_direction((gpio_num_t)PIN_CS, GPIO_MODE_OUTPUT);
    if (err == ESP_OK) {
        gpio_set_level((gpio_num_t)PIN_CS, 1);
    } else {
        printf("SPISLAVE_BAD err=0x%x\n", (unsigned)err);
        fflush(stdout);
        printf("SPISLAVE_DONE\n");
        fflush(stdout);
        for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
    }

    // --- MCP3008: CH2 single-ended, two windows (re-arm proof) ---
    printf("MCP3_RDY\n");
    fflush(stdout);
    unsigned codes[2] = {0, 0};
    for (int r = 0; r < 2; r++) {
        uint8_t tx[3] = {0x28, 0xff, 0xff};
        uint8_t rx[3] = {0, 0, 0};
        esp_err_t e = xfer_cs(tx, 3, rx);
        codes[r] = ((unsigned)rx[1] << 2) | ((unsigned)rx[2] >> 6);
        printf("MCP3_RDY err=0x%x ", (unsigned)e);
        print_hex6("tx", tx, 3);
        printf(" ");
        print_hex6("rx", rx, 3);
        printf(" code=%u\n", codes[r]);
        fflush(stdout);
    }
    printf("MCP3008_1:%u\n", codes[0]);
    printf("MCP3008:%u\n", codes[1]);
    fflush(stdout);

    // --- MFRC522: VersionReg read, soft reset, readback ---
    {
        uint8_t tx[2] = {0xee, 0xff};
        uint8_t rx[2] = {0, 0};
        esp_err_t e = xfer_cs(tx, 2, rx);
        printf("MFRC_VER err=0x%x ", (unsigned)e);
        print_hex6("tx", tx, 2);
        printf(" ");
        print_hex6("rx", rx, 2);
        printf(" ver=0x%02x\n", rx[1]);
        printf("MFRC_VER:%02x\n", rx[1]);
        fflush(stdout);
    }
    {
        uint8_t tx[2] = {0x02, 0x0f}; // CommandReg 0x01 <- SoftReset
        uint8_t rx[2] = {0, 0};
        esp_err_t e = xfer_cs(tx, 2, rx);
        printf("MFRC_RST err=0x%x ", (unsigned)e);
        print_hex6("tx", tx, 2);
        printf(" ");
        print_hex6("rx", rx, 2);
        printf("\n");
        fflush(stdout);
        vTaskDelay(pdMS_TO_TICKS(20));
    }
    {
        uint8_t tx[2] = {0xee, 0xff};
        uint8_t rx[2] = {0, 0};
        esp_err_t e = xfer_cs(tx, 2, rx);
        printf("MFRC_RST_VER err=0x%x ", (unsigned)e);
        print_hex6("tx", tx, 2);
        printf(" ");
        print_hex6("rx", rx, 2);
        printf(" ver=0x%02x\n", rx[1]);
        printf("MFRC_RST_VER:%02x\n", rx[1]);
        fflush(stdout);
    }

    // --- NRF24L01: STATUS on cmd byte, CONFIG + STATUS reg reads ---
    {
        uint8_t tx[2] = {0x00, 0xff}; // R_REGISTER CONFIG
        uint8_t rx[2] = {0, 0};
        esp_err_t e = xfer_cs(tx, 2, rx);
        printf("NRF_CFG err=0x%x ", (unsigned)e);
        print_hex6("tx", tx, 2);
        printf(" ");
        print_hex6("rx", rx, 2);
        printf(" stat=0x%02x cfg=0x%02x\n", rx[0], rx[1]);
        printf("NRF_STATUS:%02x\n", rx[0]);
        printf("NRF_CFG:%02x\n", rx[1]);
        fflush(stdout);
    }
    {
        uint8_t tx[2] = {0x07, 0xff}; // R_REGISTER STATUS
        uint8_t rx[2] = {0, 0};
        esp_err_t e = xfer_cs(tx, 2, rx);
        printf("NRF_STAT07 err=0x%x ", (unsigned)e);
        print_hex6("tx", tx, 2);
        printf(" ");
        print_hex6("rx", rx, 2);
        printf(" stat=0x%02x reg07=0x%02x\n", rx[0], rx[1]);
        printf("NRF_STAT07:%02x\n", rx[1]);
        fflush(stdout);
    }

    // --- CC1101: VERSION + MARCSTATE reads ---
    {
        uint8_t tx[2] = {0xb1, 0xff}; // read VERSION 0x31
        uint8_t rx[2] = {0, 0};
        esp_err_t e = xfer_cs(tx, 2, rx);
        printf("CC_VERSION err=0x%x ", (unsigned)e);
        print_hex6("tx", tx, 2);
        printf(" ");
        print_hex6("rx", rx, 2);
        printf(" ver=0x%02x\n", rx[1]);
        printf("CC_VERSION:%02x\n", rx[1]);
        fflush(stdout);
    }
    {
        uint8_t tx[2] = {0xb5, 0xff}; // read MARCSTATE 0x35
        uint8_t rx[2] = {0, 0};
        esp_err_t e = xfer_cs(tx, 2, rx);
        printf("CC_MARC err=0x%x ", (unsigned)e);
        print_hex6("tx", tx, 2);
        printf(" ");
        print_hex6("rx", rx, 2);
        printf(" marc=0x%02x\n", rx[1]);
        printf("CC_MARC:%02x\n", rx[1]);
        fflush(stdout);
    }

    printf("SPISLAVE_DONE\n");
    fflush(stdout);
    for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
}
