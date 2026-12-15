//! PCR clock-tree readbacks at the H4 header values: SYSCLK_CONF reports the
//! 32 MHz XTAL and HS_DIV_NUM default, BUS_CLK_UPDATE self-clears, the APB
//! decrease-divider fields read back as written, PLL_DIV_CLK_EN resets to its
//! header defaults, SYSCLK_FREQ_QUERY_0 reports PLL 96/FOSC 8, and the
//! per-peripheral READY bits read 1 (cloned offsets — Deferred, see
//! H4-DELTA.md). The C5's EFUSE_XTAL_48M_SEL test is gone: the H4 XTAL is
//! 32 MHz only (`SOC_XTAL_SUPPORT_32M`, soc_caps.h:85).
use esp32h4::periph::{Pcr, Peripherals};

const PCR: u32 = 0x6009_4000;
const SYSCLK_CONF: u32 = PCR + 0x114;
const APB_FREQ_CONF: u32 = PCR + 0x124;
const BUS_CLK_UPDATE: u32 = PCR + 0x148;

#[test]
fn xtal_freq_and_hs_div_reset_readbacks() {
    let mut p = Peripherals::new([0; 6]);
    // Reset: SOC_CLK_SEL 0 (XTAL), HS_DIV_NUM header default 2, CLK_XTAL_FREQ 32
    // (pcr_reg.h:1994,2003,2021; clk_tree_defs.h:114).
    let conf = p.read32(SYSCLK_CONF);
    assert_eq!((conf >> 16) & 3, 0, "reset SOC_CLK_SEL is XTAL");
    assert_eq!((conf >> 8) & 0xff, 2, "reset HS_DIV_NUM default 2 (pcr_reg.h:2003)");
    assert_eq!((conf >> 24) & 0x7f, 32, "CLK_XTAL_FREQ 32 MHz (32 MHz-only XTAL)");
    // The modelled HS_DIV_NUM is the header HRO default regardless of the
    // guest-written SOC_CLK_SEL (the C5's SPLL divider table does not exist
    // on the H4 — PLL is XTAL x3 fixed); the sel itself is preserved.
    for sel in [0u32, 1, 2] {
        let mut p = Peripherals::new([0; 6]);
        p.write32(SYSCLK_CONF, sel << 16);
        let conf = p.read32(SYSCLK_CONF);
        assert_eq!((conf >> 16) & 3, sel, "guest SOC_CLK_SEL preserved");
        assert_eq!((conf >> 8) & 0xff, 2, "sel {sel}: HS_DIV_NUM stays at the header default (Deferred)");
        assert_eq!((conf >> 24) & 0x7f, 32);
    }
}

#[test]
fn bus_clk_update_self_clears() {
    let mut p = Peripherals::new([0; 6]);
    // clk_ll_bus_update writes 1 then polls until hardware clears it
    // (R/W/WTC bit 0 at +0x148, pcr_reg.h:2385-2386).
    p.write32(BUS_CLK_UPDATE, 1);
    assert_eq!(p.read32(BUS_CLK_UPDATE) & 1, 0);
    p.write32(BUS_CLK_UPDATE, 0);
    assert_eq!(p.read32(BUS_CLK_UPDATE) & 1, 0);
}

#[test]
fn apb_freq_conf_decrease_and_divider_read_back() {
    let mut p = Peripherals::new([0; 6]);
    // APB_FREQ_CONF (+0x124, pcr_reg.h:2103): the register path stores the
    // decrease configuration as written; the idle-bus frequency drop itself
    // needs a runtime divider in the shared ClockTree (Deferred).
    p.write32(APB_FREQ_CONF, 3 | 1 << 8);
    assert_eq!(p.read32(APB_FREQ_CONF) & 0xff, 3, "APB_DECREASE_DIV_NUM");
    assert_eq!((p.read32(APB_FREQ_CONF) >> 8) & 0xff, 1, "APB_DIV_NUM");
    p.write32(APB_FREQ_CONF, 0);
    assert_eq!(p.read32(APB_FREQ_CONF), 0, "decrease disabled at reset-shaped 0");
}

#[test]
fn pll_div_clk_en_and_freq_query_reset_readbacks() {
    let pcr = Pcr::new();
    // PLL_DIV_CLK_EN +0x12c: PLL_{96,64,48,32,16,8}M_CLK_EN bits 0..5 each
    // default 1 (pcr_reg.h:2149-2189), so 0x3f.
    assert_eq!(pcr.read(0x12c), 0x3f);
    // SYSCLK_FREQ_QUERY_0 +0x128: PLL_FREQ default 96, FOSC_FREQ default 8
    // (pcr_reg.h:2130,2137) — header defaults.
    assert_eq!(pcr.read(0x128), 96 << 8 | 8);
}

#[test]
fn pcr_ready_bits_read_one() {
    let p = Peripherals::new([0; 6]);
    // Spot-check the RO default-1 READY fields across the conf blocks (pcr_reg.h lines in
    // periph.rs Pcr::read): MSPI bit 3, TG0 bits 2-4, I2S bits 2-3, LEDC/LEDC-adjacent bit 2.
    // Offsets are the C5 clone's (Deferred audit against the H4 pcr_reg.h map).
    let cases = [(0x00u32, 1 << 2), (0x18, 1 << 3), (0x48, 1 << 2), (0x54, 0b1_1100), (0x60, 0b1_1100), (0x74, 0b1100), (0x164, 1 << 2), (0x170, 1 << 2)];
    for (off, bits) in cases {
        assert_eq!(p.pcr.read(off) & bits, bits, "PCR +{off:#x} READY bits {bits:b}");
    }
}
