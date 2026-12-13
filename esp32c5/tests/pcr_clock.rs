//! PCR clock-tree readbacks at the C5 header values: HS_DIV_NUM follows SOC_CLK_SEL,
//! BUS_CLK_UPDATE self-clears, the APB decrease-divider fields read back as written,
//! PLL_DIV_CLK_EN resets to its header defaults, per-peripheral READY bits read 1,
//! and the seeded EFUSE_XTAL_48M_SEL agrees with PCR CLK_XTAL_FREQ = 48 MHz.
use esp32c5::periph::{Pcr, Peripherals};

const PCR: u32 = 0x6009_6000;
const SYSCLK_CONF: u32 = PCR + 0x110;
const APB_FREQ_CONF: u32 = PCR + 0x120;
const BUS_CLK_UPDATE: u32 = PCR + 0x144;

#[test]
fn hs_div_num_follows_soc_clk_sel() {
    let mut p = Peripherals::new([0; 6]);
    // Reset: SOC_CLK_SEL 0 (XTAL), HS_DIV_NUM header default 2, CLK_XTAL_FREQ 48.
    let conf = p.read32(SYSCLK_CONF);
    assert_eq!((conf >> 16) & 3, 0, "reset SOC_CLK_SEL is XTAL (pcr_reg.h:1920)");
    assert_eq!((conf >> 8) & 0xff, 2, "reset HS_DIV_NUM default 2 (pcr_reg.h:1913)");
    assert_eq!((conf >> 24) & 0x7f, 48, "CLK_XTAL_FREQ 48 MHz (clk_tree_ll.h:216)");
    // PLL_F240M (sel 3) is SPLL/2 (clk_tree_defs.h:89): HS_DIV_NUM reads divider-1 = 1.
    p.write32(SYSCLK_CONF, 3 << 16);
    assert_eq!((p.read32(SYSCLK_CONF) >> 8) & 0xff, 1, "240 MHz root: HS_DIV_NUM 1");
    // PLL_F160M (sel 2) is SPLL/3 (clk_tree_defs.h:87): HS_DIV_NUM reads 2.
    p.write32(SYSCLK_CONF, 2 << 16);
    assert_eq!((p.read32(SYSCLK_CONF) >> 8) & 0xff, 2, "160 MHz root: HS_DIV_NUM 2");
    // Low-speed sels keep the header default; the guest-written sel itself is preserved.
    for sel in [0u32, 1] {
        p.write32(SYSCLK_CONF, sel << 16);
        let conf = p.read32(SYSCLK_CONF);
        assert_eq!((conf >> 16) & 3, sel);
        assert_eq!((conf >> 8) & 0xff, 2, "sel {sel}: HS_DIV_NUM stays at the default");
        assert_eq!((conf >> 24) & 0x7f, 48);
    }
}

#[test]
fn bus_clk_update_self_clears() {
    let mut p = Peripherals::new([0; 6]);
    // clk_ll_bus_update writes 1 then polls until hardware clears it (clk_tree_ll.h:303-307;
    // R/W/WTC bit, pcr_reg.h:2306) — the applied update must not read back set.
    p.write32(BUS_CLK_UPDATE, 1);
    assert_eq!(p.read32(BUS_CLK_UPDATE) & 1, 0);
    p.write32(BUS_CLK_UPDATE, 0);
    assert_eq!(p.read32(BUS_CLK_UPDATE) & 1, 0);
}

#[test]
fn apb_freq_conf_decrease_and_divider_read_back() {
    let mut p = Peripherals::new([0; 6]);
    // APB_FREQ_CONF (pcr_reg.h:1999-2022): APB_DECREASE_DIV_NUM [7:0], APB_DIV_NUM [15:8],
    // both R/W — the register path stores the decrease configuration as written. The
    // idle-bus frequency drop itself needs a runtime divider in the shared ClockTree
    // (static const table), so it stays deferred; see C5-DELTA.md.
    p.write32(APB_FREQ_CONF, 3 | 1 << 8);
    assert_eq!(p.read32(APB_FREQ_CONF) & 0xff, 3, "APB_DECREASE_DIV_NUM");
    assert_eq!((p.read32(APB_FREQ_CONF) >> 8) & 0xff, 1, "APB_DIV_NUM");
    p.write32(APB_FREQ_CONF, 0);
    assert_eq!(p.read32(APB_FREQ_CONF), 0, "decrease disabled at reset-shaped 0");
}

#[test]
fn pll_div_clk_en_and_freq_query_reset_readbacks() {
    let pcr = Pcr::new();
    // PLL_DIV_CLK_EN bits 0..8 each default 1 (pcr_reg.h:2045-2109).
    assert_eq!(pcr.read(0x128), 0x1ff);
    // SYSCLK_FREQ_QUERY_0: PLL_FREQ 480 (fixed SPLL, clk_tree_defs.h:90), FOSC_FREQ 20.
    assert_eq!(pcr.read(0x124), 480 << 8 | 20);
}

#[test]
fn pcr_ready_bits_read_one() {
    let p = Peripherals::new([0; 6]);
    // Spot-check the RO default-1 READY fields across the conf blocks (pcr_reg.h lines in
    // periph.rs Pcr::read): MSPI bit 3, TG0 bits 2-4, I2S bits 2-3, LEDC/LEDC-adjacent bit 2.
    let cases = [(0x00u32, 1 << 2), (0x18, 1 << 3), (0x48, 1 << 2), (0x54, 0b1_1100), (0x60, 0b1_1100), (0x74, 0b1100), (0x164, 1 << 2), (0x170, 1 << 2)];
    for (off, bits) in cases {
        assert_eq!(p.pcr.read(off) & bits, bits, "PCR +{off:#x} READY bits {bits:b}");
    }
}

#[test]
fn efuse_xtal_48m_sel_matches_pcr_xtal_freq() {
    let mut p = Peripherals::new([0; 6]);
    // EFUSE_RD_REPEAT_DATA4 at EFUSE base +0x40 (efuse_reg.h:740): XTAL_48M_SEL [11:9] = 001,
    // odd parity = 48 MHz (:750-756). The same word backs PCR CLK_XTAL_FREQ 48.
    let word = p.read32(0x600b_4800 + 0x40);
    assert_eq!((word >> 9) & 7, 1, "XTAL_48M_SEL odd-parity 48 MHz selection");
    assert_eq!((p.read32(SYSCLK_CONF) >> 24) & 0x7f, 48);
    let _ = &mut p;
}
