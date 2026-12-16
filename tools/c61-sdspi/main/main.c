// ESP32-C61 SD-over-SPI media fixture (IDF v5.5.4, esp_driver_spi):
// raw SD dialogue on GP-SPI2_HOST (SPI2_HOST) with a manual CS GPIO
// held across each whole command/data frame (the framing the engine
// SPI-slave SD model re-arms on; wasm/src/host_bridge.rs sd_exec /
// cs_released discards a partial CMD24 block at CS release).
// Pins are the C61 GP-SPI2 native set (soc/spi_pins.h: CLK6 MOSI7
// MISO2 CS8), wired CLK=6 MOSI=7 MISO=2 CS=8 to openhw-sd-card.
// Byte-wise polling transfers mirror the proven FE sdCode recipe
// (esp32sim-sdspi-chips.spec.js): CMD0/8/55/41/58 init, CMD24 write
// block 1 (data bytes i&0xFF), CMD17 read block 1 back byte-exact.
// Tokens: FE-generic R0:/R8:/R41:/R58:/SD_INIT/R24:/DR:/SD_WROTE/
// R17:/TOK:FE/SD_BAD:<n>/SD_DONE plus SDSPI_* detail lines. Native
// (--board none) has no SD slave: MISO reads 0xFF, the dialogue
// completes cleanly and SD_BAD:9999 is printed verbatim.
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "driver/gpio.h"
#include "driver/spi_master.h"
#include "esp_err.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

#define PIN_CLK  6
#define PIN_MOSI 7
#define PIN_MISO 2
#define PIN_CS   8

static spi_device_handle_t dev;
static uint8_t txb[16];
static uint8_t rxb[16];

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

static uint8_t xfer1(uint8_t b)
{
    txb[0] = b;
    xfer(1);
    return rxb[0];
}

static void cs_low(void) { gpio_set_level((gpio_num_t)PIN_CS, 0); }
static void cs_high(void) { gpio_set_level((gpio_num_t)PIN_CS, 1); }

// Byte-wise command frame (caller holds CS): 6 command bytes, then
// poll 0xFF bytes until R1 != 0xFF (the sdCode cmd() shape).
static uint8_t cmd_poll(uint8_t idx, uint32_t arg, uint8_t crc)
{
    xfer1((uint8_t)(0x40u | idx));
    xfer1((uint8_t)(arg >> 24));
    xfer1((uint8_t)(arg >> 16));
    xfer1((uint8_t)(arg >> 8));
    xfer1((uint8_t)arg);
    xfer1(crc);
    uint8_t r = 0xff;
    for (int k = 0; k < 64 && r == 0xff; k++) {
        r = xfer1(0xff);
    }
    return r;
}

void app_main(void)
{
    printf("SD_READY\n");
    fflush(stdout);
    spi_bus_config_t bus = {
        .mosi_io_num = PIN_MOSI,
        .miso_io_num = PIN_MISO,
        .sclk_io_num = PIN_CLK,
        .quadwp_io_num = -1,
        .quadhd_io_num = -1,
        .max_transfer_sz = 16,
    };
    // CPU (polling) transfers only: mirrors tools/c61-core's SPI2
    // stage on C61 (engine GDMA is the cloned v1 set; polling
    // exercises the same GPSPI2 CMD/USR registers to completion).
    esp_err_t err = spi_bus_initialize(SPI2_HOST, &bus, SPI_DMA_DISABLED);
    printf("SDSPI_BUS err=0x%" PRIx32 " host=2 clk=%d mosi=%d miso=%d\n",
           (uint32_t)err, PIN_CLK, PIN_MOSI, PIN_MISO);
    fflush(stdout);
    if (err != ESP_OK) {
        printf("SD_BAD:9999\nSD_DONE\n");
        fflush(stdout);
        for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
    }
    spi_device_interface_config_t dc = {
        .clock_speed_hz = 400000,
        .mode = 0,
        .spics_io_num = -1, // manual CS GPIO (held across frames)
        .queue_size = 8,
    };
    err = spi_bus_add_device(SPI2_HOST, &dc, &dev);
    printf("SDSPI_DEV err=0x%" PRIx32 " cs=%d\n", (uint32_t)err, PIN_CS);
    fflush(stdout);
    if (err != ESP_OK) {
        printf("SD_BAD:9999\nSD_DONE\n");
        fflush(stdout);
        for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
    }
    gpio_set_direction((gpio_num_t)PIN_CS, GPIO_MODE_OUTPUT);
    cs_high();
    vTaskDelay(pdMS_TO_TICKS(5));

    for (int i = 0; i < 10; i++) {
        xfer1(0xff); // >=74 idle clocks with CS high before CMD0
    }
    cs_low();
    xfer1(0xff);
    vTaskDelay(pdMS_TO_TICKS(5));

    uint8_t r = 0xff;
    for (int t = 0; t < 10 && r == 0xff; t++) {
        r = cmd_poll(0, 0, 0x95);
        if (r == 0xff) {
            cs_high();
            xfer1(0xff);
            cs_low();
            xfer1(0xff);
        }
    }
    printf("R0:%X\n", r);
    printf("SDSPI_CMD0 R1=0x%02x\n", r);
    fflush(stdout);
    int init_ok = (r == 0x01);

    uint8_t resp[4] = {0, 0, 0, 0};
    r = cmd_poll(8, 0x1aa, 0x87);
    for (int i = 0; i < 4; i++) {
        resp[i] = xfer1(0xff);
    }
    printf("R8:%X\n", r);
    printf("SDSPI_CMD8 R1=0x%02x R7=%02x%02x%02x%02x\n", r, resp[0], resp[1], resp[2], resp[3]);
    fflush(stdout);
    if (r != 0x01 || resp[3] != 0xaa) init_ok = 0;

    r = 0xff;
    for (int t = 0; t < 100; t++) {
        cmd_poll(55, 0, 0xff);
        r = cmd_poll(41, 0x40000000u, 0xff);
        if (r == 0x00) break;
    }
    printf("R41:%X\n", r);
    printf("SDSPI_ACMD41 R1=0x%02x\n", r);
    fflush(stdout);
    if (r != 0x00) init_ok = 0;

    r = cmd_poll(58, 0, 0xff);
    for (int i = 0; i < 4; i++) {
        resp[i] = xfer1(0xff);
    }
    printf("R58:%X\n", r);
    printf("SDSPI_CMD58 R1=0x%02x OCR=%02x%02x%02x%02x\n", r, resp[0], resp[1], resp[2], resp[3]);
    fflush(stdout);
    if (r != 0x00) init_ok = 0;
    cs_high();
    xfer1(0xff);
    printf("SD_INIT\n");
    fflush(stdout);

    // CMD24: write block 1 (bytes i&0xFF), CS held across the frame.
    cs_low();
    r = cmd_poll(24, 1, 0xff);
    printf("R24:%X\n", r);
    printf("SDSPI_CMD24 R1=0x%02x\n", r);
    fflush(stdout);
    xfer1(0xff);
    xfer1(0xfe);
    for (int i = 0; i < 512; i++) {
        xfer1((uint8_t)(i & 0xff));
    }
    xfer1(0xff);
    xfer1(0xff);
    uint8_t dr = 0xff;
    for (int k = 0; k < 64 && dr == 0xff; k++) {
        dr = xfer1(0xff);
    }
    printf("DR:%X\n", dr);
    printf("SDSPI_CMD24_DR resp=0x%02x\n", dr);
    fflush(stdout);
    for (int k = 0; k < 1000; k++) {
        if (xfer1(0xff) != 0x00) break; // busy zeros, then ready 0xFF
    }
    cs_high();
    xfer1(0xff);
    printf("SD_WROTE\n");
    fflush(stdout);

    // CMD17: read block 1 back, CS held across token+data+CRC.
    cs_low();
    r = cmd_poll(17, 1, 0xff);
    printf("R17:%X\n", r);
    printf("SDSPI_CMD17 R1=0x%02x\n", r);
    fflush(stdout);
    uint8_t tok = 0xff;
    for (int k = 0; k < 1000 && tok == 0xff; k++) {
        tok = xfer1(0xff);
    }
    if (tok == 0xFE) {
        printf("TOK:FE\n");
    } else {
        printf("TOK:%02X\n", tok);
    }
    printf("SDSPI_TOKEN=0x%02x\n", tok);
    fflush(stdout);
    int bad = 0;
    if (tok == 0xFE) {
        for (int i = 0; i < 512; i++) {
            uint8_t b = xfer1(0xff);
            if (b != (uint8_t)(i & 0xff)) bad++;
        }
        xfer1(0xff);
        xfer1(0xff);
    } else {
        bad = 9999;
    }
    cs_high();
    xfer1(0xff);
    printf("SD_BAD:%d\n", bad);
    printf("SDSPI_BAD=%d init=%d tok=0x%02x\n", bad, init_ok, tok);
    printf("SD_DONE\n");
    fflush(stdout);
    for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
}
