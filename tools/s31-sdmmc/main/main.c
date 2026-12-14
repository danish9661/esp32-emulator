// ESP32-S31 SDMMC stimulus (FIXEDBIN): bare-register identify sequence on slot 0.
// Base 0x20342000 (IDF v6.1 soc/esp32s31/register/soc/reg_base.h:10), clock word
// HP_SYS_CLKRST SDIO_HOST_CTRL0 at 0x205870c0 bit0 (hp_sys_clkrst_reg.h:2079).
// Register offsets/CMD bits mirror the engine model proven in
// esp32s31/src/sdmmc.rs tests (CMD0/8, ACMD41 poll, CMD2/3/7 to RCA 0xe624,
// CMD17-IDMAC block read) and esp-periph/src/sdmmc.rs (START 31, RESP 6,
// RESP_LONG 7, DATA 9, RINTSTS CMD_DONE 2 / DATA_OVER 3).
#include <inttypes.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

static volatile uint32_t *const SDMMC = (volatile uint32_t *)0x20342000u;
#define R(off) SDMMC[(off) / 4]
#define START (1u << 31)
#define RSP (1u << 6)
#define RSP_LONG ((1u << 6) | (1u << 7))
#define DATA (1u << 9)

static bool wait_bit(uint32_t bit)
{
    for (int i = 0; i < 200000; i++) {
        if (R(0x44) & bit) return true;
    }
    return false;
}

// Returns RINTSTS at CMD_DONE (or 0xffffffff-ish timeout value with bit2 clear).
static uint32_t send_cmd(uint32_t idx, uint32_t arg, uint32_t flags)
{
    R(0x44) = 0xffffffffu; // W1C clear
    R(0x28) = arg;          // CMDARG
    R(0x2c) = START | flags | idx;
    if (!wait_bit(1u << 2)) {
        printf("SDMMC_TIMEOUT idx=%u RINTSTS=0x%08" PRIx32 "\n", (unsigned)idx, R(0x44));
        fflush(stdout);
    }
    return R(0x44);
}

static __attribute__((aligned(8))) uint32_t desc[4];
static __attribute__((aligned(8))) uint32_t buf[128];

void app_main(void)
{
    bool bad = false;
    // Clock gate on (SDMMC_SYS_CLK_EN), then host reset strobes.
    *(volatile uint32_t *)0x205870c0u |= 1u;
    printf("SDMMC_VERID=0x%08" PRIx32 " CDETECT=0x%08" PRIx32 "\n", R(0x6c), R(0x50));
    R(0x00) = 7u; // CTRL FIFO/HW/SW reset strobes (self-clearing)
    for (int i = 0; i < 100000 && (R(0x00) & 7u); i++) {}
    R(0x10) = 1u; // CLKENA: card clock enable (engine bus is untimed; soc.rs attach note)
    R(0x18) = 0u; // CTYPE: 1-bit bus for identification

    uint32_t rint = send_cmd(0, 0, 0);
    printf("SDMMC_CMD0 RINTSTS=0x%08" PRIx32 "\n", rint);
    if (!(rint & (1u << 2))) bad = true;

    rint = send_cmd(8, 0x1aa, RSP);
    uint32_t resp0 = R(0x30);
    printf("SDMMC_CMD8 RESP0=0x%08" PRIx32 " RINTSTS=0x%08" PRIx32 "\n", resp0, rint);
    if (resp0 != 0x1aa) bad = true;

    uint32_t ocr = 0;
    int tries = 0;
    for (tries = 1; tries <= 1000; tries++) {
        send_cmd(55, 0, RSP);
        rint = send_cmd(41, 0x40300000u, RSP); // HCS + 3.0-3.3V window (engine card test arg)
        ocr = R(0x30);
        if (ocr & (1u << 31)) break;
    }
    printf("SDMMC_ACMD41 OCR=0x%08" PRIx32 " tries=%d RINTSTS=0x%08" PRIx32 "\n", ocr, tries, rint);
    if (!(ocr & (1u << 31))) bad = true;

    rint = send_cmd(58, 0, RSP);
    printf("SDMMC_CMD58 OCR=0x%08" PRIx32 " RINTSTS=0x%08" PRIx32 "\n", R(0x30), rint);

    send_cmd(2, 0, RSP_LONG);
    printf("SDMMC_CMD2 CID=0x%08" PRIx32 " 0x%08" PRIx32 " 0x%08" PRIx32 " 0x%08" PRIx32 "\n", R(0x30), R(0x34), R(0x38), R(0x3c));

    send_cmd(3, 0, RSP);
    uint32_t rca = R(0x30) >> 16;
    printf("SDMMC_CMD3 RCA=0x%04" PRIx32 " RESP0=0x%08" PRIx32 "\n", rca, R(0x30));
    if (rca == 0) bad = true;

    send_cmd(9, rca << 16, RSP_LONG);
    printf("SDMMC_CMD9 CSD=0x%08" PRIx32 " 0x%08" PRIx32 " 0x%08" PRIx32 " 0x%08" PRIx32 "\n", R(0x30), R(0x34), R(0x38), R(0x3c));

    rint = send_cmd(7, rca << 16, RSP);
    printf("SDMMC_CMD7 RESP0=0x%08" PRIx32 " RINTSTS=0x%08" PRIx32 "\n", R(0x30), rint);

    // CMD17 read block 0 through IDMAC (descriptor shape from esp32s31/src/sdmmc.rs test).
    desc[0] = (1u << 31) | (1u << 3) | (1u << 2); // OWN|FS|LD
    desc[1] = 512;
    desc[2] = (uint32_t)buf;
    desc[3] = (uint32_t)desc;
    R(0x1c) = 512; // BLKSIZ
    R(0x20) = 512; // BYTCNT
    R(0x80) = 1u << 7; // BMOD DE
    R(0x88) = (uint32_t)desc; // DBADDR
    R(0x00) = (1u << 25) | (1u << 4); // CTRL USE_INTERNAL_DMA | INT_ENABLE
    R(0x44) = 0xffffffffu;
    R(0x28) = 0; // CMDARG sector 0
    R(0x2c) = START | DATA | RSP | 17;
    bool data_ok = wait_bit(1u << 3);
    printf("SDMMC_CMD17 DATA_OVER=%d RINTSTS=0x%08" PRIx32 " DESC0=0x%08" PRIx32 " BUF0=0x%08" PRIx32 " BUF1=0x%08" PRIx32 " BUF2=0x%08" PRIx32 " BUF3=0x%08" PRIx32 "\n",
           data_ok ? 1 : 0, R(0x44), desc[0], buf[0], buf[1], buf[2], buf[3]);
    if (!data_ok || (desc[0] & (1u << 31))) bad = true;

    printf(bad ? "SDMMC_BAD\n" : "SDMMC_DONE\n");
    fflush(stdout);
    for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
}
