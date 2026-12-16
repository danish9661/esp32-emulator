// ESP32-S31 DAC PDMA streaming stimulus: raw-register guest replicating
// the IDF master generic DAC-DMA driver sequence
// (components/esp_driver_dac/generic/dac_dma.c @ f4af9832, fetched
// 2026-12-16), because the driver itself only exists at IDF master
// (no CONFIG_SOC_DAC_SUPPORTED / generic/dac_dma.c at the v6.1 pin
// this fixture builds against):
//   - samples are unshifted u16 codes, 2 bytes/sample
//     (SOC_DAC_RESOLUTION 12 > 8; dac_continuous.c:503-522,584-592);
//   - LP-AHB GDMA TX on trigger DAC0 = 1 (gdma_channel.h:35,66;
//     dac_dma.c:112-114 gdma_new_lp_ahb_channel + gdma_connect);
//   - gdma_start FIRST, then dac_ll_dma_enable_timer(true) =
//     PDMA_TIMER_EN + PDMA_TRANS together (dac_dma.c:180-188,
//     dac_ll.h:546-555), after dac_ll_dma_reset_fifo() (dac_dma.c:170-178);
//   - completion is GDMA-side (OUT_TOTAL_EOF mirrors on_trans_total_eof).
// Registers: LP DAC 0x2081a000 (dac_reg.h: PDMA_CFG +0x8 ALTER0/
// RESET_FIFO1/TRANS2 :164-188, PDMA_TIMER_CFG +0xc TIMER_EN0/TARGET[24:1]
// :194-208, DATA_OUTPUT_CFG +0x10 PADn_DATA_SEL :214-229, PAD_CFG +0x0
// XPD_PADn bits1/8, INT_RAW +0x30 PDMA_EMPTY bit31 :400-406);
// LP-AHB-GDMA 0x20819000 v2 layout (ahb_dma_reg.h per esp_periph
// ahb_v2: OUT_INT block 0x50+0x10*n RAW/ST/ENA/CLR, OUT block per
// channel at 0x100+0x100*n+0x80: CONF0 +0x0, LINK +0x10 START bit1,
// LINK_ADDR +0x14, PERI_SEL +0x38).
// Readback: ADC2_CH0 (GPIO50) raw-register one-shot mirroring the HAL
// sequence the engine's hermetic test mirrors (pattern item0 ch0 at
// [23:18] of PATT_TAB1 +0x2c, PATT_LEN=0, TRIGGER_MODE=SW(2) [3:2],
// TRIGGER_START bit1; result in SAR2_DATA_STATUS +0x44 data[16:0]).
// The DAC output is read back through the engine's DAC->ADC2 loopback
// wire, so consecutive distinct codes are the streamed table in order.
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

static volatile uint32_t *const DAC = (volatile uint32_t *)0x2081a000u;
static volatile uint32_t *const LP_GDMA = (volatile uint32_t *)0x20819000u;
static volatile uint32_t *const ADC = (volatile uint32_t *)0x20815000u;
#define R(base, off) (base)[(off) / 4]

static uint16_t adc2_ch0_read(void)
{
    R(ADC, 0x2c) = 0; // PATT_TAB1 unit2: item0 = ch0<<2 at [23:18]
    uint32_t ctrl = R(ADC, 0x04);
    ctrl &= ~((0xfu << 14) | (3u << 2) | (1u << 23));
    ctrl |= (1u << 23) | (2u << 2); // PATT_P_CLEAR, TRIGGER_MODE=SW
    R(ADC, 0x04) = ctrl;
    R(ADC, 0x04) = ctrl | (1u << 1); // TRIGGER_START
    return (uint16_t)(R(ADC, 0x44) & 0x1ffffu);
}

__attribute__((aligned(16))) static uint16_t table[8] = {
    0x000, 0x400, 0x800, 0xfff, 0x123, 0x321, 0x222, 0x111,
};
typedef struct { uint32_t dw0, buf, next; } desc_t;
__attribute__((aligned(16))) static desc_t desc;

void app_main(void)
{
    printf("DACPDMA_START\n");
    // Descriptor: owner DMA, SUC_EOF, size=length=16 bytes, next=NULL.
    desc.dw0 = (1u << 31) | (1u << 30) | (16u << 12) | 16u;
    desc.buf = (uint32_t)(uintptr_t)table;
    desc.next = 0;

    // dac_priv_dma_enable: reset FIFO (dac_dma.c:170-173).
    R(DAC, 0x08) = (1u << 1); // PDMA_RESET_FIFO (WT)
    // Timer target 4000 (slow enough that the ADC poll loop catches
    // every held sample several times; dac_dma.c:61-92 output rate =
    // HS_CLK / max(target,1)).
    R(DAC, 0x0c) = (4000u << 1); // PDMA_TIMER_TARGET, TIMER_EN still 0
    // Both pads powered; pad0 takes the PDMA path, pad1 SINTX.
    R(DAC, 0x00) = (1u << 1) | (1u << 8); // XPD_PAD0 | XPD_PAD1
    R(DAC, 0x10) = 1u;                    // PAD_0_DATA_SEL=PDMA

    // LP-AHB GDMA OUT ch0: DAC0 trigger 1, AUTO_WRBACK (strategy
    // auto_update_desc, dac_dma.c:123-129), DONE|EOF|TOTAL_EOF enables.
    R(LP_GDMA, 0x1b8) = 1u;      // OUT_PERI_SEL_CH0 = DAC0 (trigger 1)
    R(LP_GDMA, 0x180) = 1u << 2; // OUT_CONF0_CH0 AUTO_WRBACK
    R(LP_GDMA, 0x58) = 0xfu;     // OUT_INT_ENA_CH0 DONE|EOF|DSCR|TOTAL_EOF
    R(LP_GDMA, 0x194) = (uint32_t)(uintptr_t)&desc; // OUT_LINK_ADDR_CH0
    R(LP_GDMA, 0x190) = 1u << 1; // OUT_LINK_CH0 START (gdma_start)

    // dac_priv_dma_trans_start tail: enable timer+trans (dac_dma.c:187).
    R(DAC, 0x0c) = (4000u << 1) | 1u; // TIMER_EN
    R(DAC, 0x08) = (1u << 2);         // TRANS

    // Poll ADC2_CH0, recording distinct consecutive codes, until the
    // FIFO has drained (PDMA_EMPTY, DAC INT_RAW bit31) and the final
    // table sample is the held output. OUT_TOTAL_EOF only means the
    // GDMA chain was consumed into the FIFO, so it cannot end the loop.
    uint16_t seq[32];
    int n = 0;
    uint32_t guard = 0;
    for (;;) {
        uint16_t v = adc2_ch0_read();
        if (n == 0 || v != seq[n - 1]) {
            if (n < 32) seq[n++] = v;
        }
        int saw_empty = (R(DAC, 0x30) & (1u << 31)) != 0;
        if (saw_empty && n > 0 && seq[n - 1] == 0x111) break;
        if (++guard > 5000000u) break;
    }
    uint32_t crc = 2166136261u;
    for (int i = 0; i < n; i++) {
        crc ^= seq[i];
        crc *= 16777619u;
        printf("DACPDMA_SEQ i=%d code=0x%03" PRIx16 "\n", i, seq[i]);
    }
    printf("DACPDMA_STREAM n=%d first=0x%03" PRIx16 " last=0x%03" PRIx16
           " crc=0x%08" PRIx32 " gdma_raw=0x%" PRIx32 " dac_int_raw=0x%" PRIx32 "\n",
           n, n ? seq[0] : 0, n ? seq[n - 1] : 0, crc,
           R(LP_GDMA, 0x50), R(DAC, 0x30));
    fflush(stdout);
    printf("DACPDMA_DONE\n");
    fflush(stdout);
    for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
}
