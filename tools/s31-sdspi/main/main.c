// ESP32-S31 SD-over-SPI stimulus (FIXEDBIN): IDF spi_master on SPI2_HOST with a
// manual CS GPIO (held across the CMD17 frame + token reads, the framing the
// browser SPI-slave model re-arms on; wasm/src/host_bridge.rs CS-edge notes).
// Pins mirror the Mosaico QSPI wiring on GP-SPI2
// (esp32s31/src/board.rs: CLK 42, CS 50, D0 36, D1 51) repurposed as CLK/MOSI/
// MISO/CS. Card dialogue mirrors the engine SPI-slave SD model proven in
// wasm/src/host_bridge.rs spi_slave_sd_init17_24_and_wild_sector_rejected
// (CMD0->01, CMD8->01 000001aa, CMD41->00, CMD58 OCR 40ff8000, CMD17 token FE).
// CPU-mode transfers are chunked to <=32 bytes (no DMA).
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "driver/gpio.h"
#include "driver/spi_master.h"
#include "esp_err.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

#define PIN_CLK 42
#define PIN_MOSI 36
#define PIN_MISO 51
#define PIN_CS 50

static spi_device_handle_t dev;
static uint8_t txb[64];
static uint8_t rxb[64];

static void xfer(int len)
{
    spi_transaction_t t;
    memset(&t, 0, sizeof(t));
    t.length = (size_t)len * 8;
    t.tx_buffer = txb;
    t.rx_buffer = rxb;
    memset(rxb, 0, sizeof(rxb));
    spi_device_polling_transmit(dev, &t);
}

static void cs_low(void) { gpio_set_level((gpio_num_t)PIN_CS, 0); }
static void cs_high(void) { gpio_set_level((gpio_num_t)PIN_CS, 1); }

// Send a 6-byte command frame (caller holds CS), clock `extra` bytes after R1.
// Returns R1; response bytes after R1 land in resp (may be NULL).
static uint8_t cmd_frame(uint8_t idx, uint32_t arg, uint8_t crc, int extra, uint8_t *resp)
{
    int len = 7 + extra;
    memset(txb, 0xff, sizeof(txb));
    txb[0] = (uint8_t)(0x40 | idx);
    txb[1] = (uint8_t)(arg >> 24);
    txb[2] = (uint8_t)(arg >> 16);
    txb[3] = (uint8_t)(arg >> 8);
    txb[4] = (uint8_t)arg;
    txb[5] = crc;
    xfer(len);
    if (resp) memcpy(resp, &rxb[7], (size_t)extra);
    return rxb[6];
}

static uint8_t send_cmd(uint8_t idx, uint32_t arg, uint8_t crc, int extra, uint8_t *resp)
{
    cs_low();
    uint8_t r1 = cmd_frame(idx, arg, crc, extra, resp);
    cs_high();
    return r1;
}

void app_main(void)
{
    spi_bus_config_t bus = {
        .mosi_io_num = PIN_MOSI,
        .miso_io_num = PIN_MISO,
        .sclk_io_num = PIN_CLK,
        .quadwp_io_num = -1,
        .quadhd_io_num = -1,
        .max_transfer_sz = 64,
    };
    ESP_ERROR_CHECK(spi_bus_initialize(SPI2_HOST, &bus, SPI_DMA_DISABLED));
    spi_device_interface_config_t dc = {
        .clock_speed_hz = 400000,
        .mode = 0,
        .spics_io_num = -1, // manual CS GPIO (see header comment)
        .queue_size = 8,
    };
    ESP_ERROR_CHECK(spi_bus_add_device(SPI2_HOST, &dc, &dev));
    ESP_ERROR_CHECK(gpio_set_direction((gpio_num_t)PIN_CS, GPIO_MODE_OUTPUT));
    cs_high();

    uint8_t resp[8];
    memset(txb, 0xff, sizeof(txb));
    xfer(10); // >=74 idle clocks with CS high before CMD0

    uint8_t r1 = send_cmd(0, 0, 0x95, 0, NULL);
    printf("SDSPI_CMD0 R1=0x%02x\n", r1);
    fflush(stdout);
    bool init_ok = (r1 == 0x01);

    r1 = send_cmd(8, 0x1aa, 0xff, 4, resp);
    printf("SDSPI_CMD8 R1=0x%02x R7=%02x%02x%02x%02x\n", r1, resp[0], resp[1], resp[2], resp[3]);
    fflush(stdout);
    if (r1 != 0x01 || resp[3] != 0xaa) init_ok = false;

    r1 = send_cmd(55, 0, 0xff, 0, NULL);
    printf("SDSPI_CMD55 R1=0x%02x\n", r1);
    r1 = send_cmd(41, 0x40300000u, 0xff, 0, NULL);
    printf("SDSPI_ACMD41 R1=0x%02x\n", r1);
    fflush(stdout);
    if (r1 != 0x00) init_ok = false;

    r1 = send_cmd(58, 0, 0xff, 4, resp);
    printf("SDSPI_CMD58 R1=0x%02x OCR=%02x%02x%02x%02x\n", r1, resp[0], resp[1], resp[2], resp[3]);
    fflush(stdout);
    if (r1 != 0x00) init_ok = false;

    // CMD17 + token + first data chunk under one CS assertion.
    cs_low();
    r1 = cmd_frame(17, 0, 0xff, 0, NULL);
    printf("SDSPI_CMD17 R1=0x%02x\n", r1);
    fflush(stdout);

    uint8_t token = 0xff;
    bool tok_ok = false;
    for (int i = 0; i < 256; i++) {
        memset(txb, 0xff, sizeof(txb));
        xfer(1);
        token = rxb[0];
        if (token == 0xfe) { tok_ok = true; break; }
        if (token != 0xff) break; // data-error token
    }
    printf("SDSPI_TOKEN=0x%02x %s\n", token, tok_ok ? "TOK" : "BAD");
    fflush(stdout);
    if (tok_ok) {
        memset(txb, 0xff, sizeof(txb));
        xfer(32);
        printf("SDSPI_DATA0=");
        for (int i = 0; i < 32; i++) printf("%02x", rxb[i]);
        printf("\n");
    }
    cs_high();
    printf(init_ok && tok_ok ? "SDSPI_DONE\n" : "SDSPI_BAD init=%d tok=0x%02x\n", init_ok ? 1 : 0, token);
    fflush(stdout);
    for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
}
