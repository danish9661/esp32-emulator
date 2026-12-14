// ESP32-S31 LCD stimulus (FIXEDBIN): bare-register LCDCAM i80/RGB init + readback.
// Base 0x20396000, clock word HP_SYS_CLKRST LCDCAM_CTRL0 at 0x2058714c
// (APB_CLK_EN bit0 | SYS_CLK_EN bit2). Offsets/fields mirror the engine model in
// esp32s31/src/lcdcam.rs (IDF v6.1 lcd_cam_reg.h): LCD_CLOCK 0x00, LCD_USER 0x14
// (START 27, CMD 26, RESET 28 WT, UPDATE_REG 21 SC, BYTE_MODE[20:19],
// CMD_2_CYCLE_EN 31), LCD_MISC 0x18 (RGB_MODE_EN bit3), RGB timing 0x1c/0x20/0x24/
// 0x28 as 16-bit value-minus-one fields, FIRST_CMD_VAL 0x2c, LATTER_CMD_VAL 0x30.
#include <inttypes.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

static volatile uint32_t *const LCD = (volatile uint32_t *)0x20396000u;
#define R(off) LCD[(off) / 4]
static int fails;

static void rb(const char *name, uint32_t off, uint32_t exp, uint32_t mask)
{
    uint32_t got = R(off);
    bool ok = ((got & mask) == (exp & mask));
    if (!ok) fails++;
    printf("LCD_RB %s off=0x%02x got=0x%08" PRIx32 " exp=0x%08" PRIx32 " %s\n", name, (unsigned)off, got, exp & mask,
           ok ? "OK" : "BAD");
    fflush(stdout);
}

void app_main(void)
{
    // Gated read proof: with APB_CLK_EN=0 the register file reads zero (engine clock gate).
    printf("LCD_GATED FIRST=0x%08" PRIx32 "\n", R(0x2c));
    fflush(stdout);
    *(volatile uint32_t *)0x2058714cu = 0b101u; // APB_CLK_EN | SYS_CLK_EN, no reset bits
    printf("LCD_DATE=0x%08" PRIx32 "\n", R(0xfc)); // LC_DATE default 38814224 (lcdcam.rs model)

    R(0x00) = (1u << 31) | (2u << 29) | (4u << 9) | 3u; // CLK_EN, CLK_SEL=2, DIV_NUM=4, CLKCNT_N=3
    rb("CLOCK", 0x00, (1u << 31) | (2u << 29) | (4u << 9) | 3u, 0xffffffffu);

    R(0x1c) = 319u | (339u << 16);  // VERTICAL: VA-1 | VT-1
    R(0x20) = 479u | (527u << 16);  // HORIZONTAL: HA-1 | HT-1
    R(0x24) = 45u | (19u << 16);    // BLANK: HB-1 | VB-1
    R(0x28) = 1u | (2u << 16);      // RGB_CTRL sync fields
    rb("VERTICAL", 0x1c, 319u | (339u << 16), 0xffffffffu);
    rb("HORIZONTAL", 0x20, 479u | (527u << 16), 0xffffffffu);
    rb("BLANK", 0x24, 45u | (19u << 16), 0xffffffffu);
    rb("RGB_CTRL", 0x28, 1u | (2u << 16), 0xffffffffu);

    R(0x18) = 1u << 3; // MISC RGB_MODE_EN (S31 position; S3 had it in CTRL)
    rb("MISC", 0x18, 1u << 3, 1u << 3);

    // i80 command phase: FIRST/LATTER then START+CMD rising edge (2-cycle variant,
    // the shape of esp32s31/src/lcdcam.rs lcd_i80_command_phase_emits_cmd_then_data).
    R(0x2c) = 0x11; // FIRST_CMD_VAL (SLPOUT-style command byte)
    R(0x30) = 0x00; // LATTER_CMD_VAL
    rb("FIRST_CMD", 0x2c, 0x11, 0xffffffffu);
    rb("LATTER_CMD", 0x30, 0x00, 0xffffffffu);
    R(0x14) = (1u << 31) | (1u << 26); // CMD_2_CYCLE_EN | CMD, no START yet
    rb("USER_NOSTART", 0x14, (1u << 31) | (1u << 26), (1u << 31) | (1u << 27) | (1u << 26));
    R(0x14) = (1u << 27) | (1u << 26) | (1u << 31) | (1u << 19); // START|CMD|2CYC|BYTE_MODE=1
    rb("USER_I80", 0x14, (1u << 27) | (1u << 26) | (1u << 31) | (1u << 19),
       (1u << 31) | (1u << 27) | (1u << 26) | (3u << 19));

    // RGB running: START with MISC RGB_MODE_EN completes lcd_running in the model.
    R(0x14) = (1u << 27) | (1u << 19);
    rb("USER_RGB", 0x14, (1u << 27) | (1u << 19), (1u << 31) | (1u << 27) | (1u << 26) | (3u << 19));

    // RESET strobe reads back cleared (bits 28/21 are WT/SC).
    R(0x14) = (1u << 28) | (1u << 21);
    rb("USER_RESET", 0x14, 0, (1u << 28) | (1u << 21));

    R(0x64) = 1u << 1; // LC_DMA_INT_ENA TRANS_DONE
    rb("INT_ENA", 0x64, 1u << 1, 0xffffffffu);
    printf("LCD_INT_ST=0x%08" PRIx32 " LCD_INT_RAW=0x%08" PRIx32 "\n", R(0x6c), R(0x68));

    printf(fails ? "LCD_BAD fails=%d\n" : "LCD_DONE\n", fails);
    fflush(stdout);
    for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
}
