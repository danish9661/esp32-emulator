//! ESP32-H4 cache interrupt leftovers (IDF v5.5.4 cache_reg.h): SYNC_PRELOAD DONE bits
//! assert on the model's instant sync/preload completions (bits 2/4/6 at +0x23c RAW,
//! +0x234 ENA / +0x240 ST gating, +0x238 CLR; :1506-1700), are cleared by SYNC_RST /
//! PRELOAD_RST (+0x248/+0x24c), and reach ETS_CACHE_INTR_SOURCE 29 (interrupts.h:47)
//! when enabled. ACS_FAIL (+0x170/+0x174, bits 2/4; :1084-1160) has no fail source, so
//! RAW/ST and the RO fail-info regs (+0x21c..0x230) read 0. The tag/data debug-object
//! window (+0x258..0x264) is storage with sourced resets (0, DEBUG_BUS 612).
use esp32h4::periph::{src, Peripherals};

const CACHE: u32 = 0x6000_8000;

#[test]
fn sync_preload_done_bits_assert_on_instant_completions_and_clear() {
    let mut p = Peripherals::new([0; 6]);
    assert_eq!(p.read32(CACHE + 0x23c), 0, "SYNC_PRELOAD_INT_RAW reset 0");
    assert_eq!(p.read32(CACHE + 0x240), 0, "INT_ST reset 0");
    // A sync start completes instantly in this model: SYNC_DONE raw bit 6.
    p.write32(CACHE + 0x94, 1 << 2);
    assert_eq!(p.read32(CACHE + 0x23c) & (1 << 6), 1 << 6, "SYNC_DONE raw");
    assert_eq!(p.read32(CACHE + 0x240), 0, "ST gated off while ENA=0");
    assert_eq!(p.source_status()[src::CACHE / 32] & (1 << (src::CACHE % 32)), 0, "source 29 not published");
    p.write32(CACHE + 0x234, 1 << 6);
    assert_eq!(p.read32(CACHE + 0x240), 1 << 6, "ST follows ENA");
    assert_eq!(p.source_status()[src::CACHE / 32] & (1 << (src::CACHE % 32)), 1 << (src::CACHE % 32), "source 29 published");
    // Preload starts: ICache2 (+0xbc) -> bit 2, Cache (+0xd4) -> bit 4.
    p.write32(CACHE + 0xbc, 1);
    p.write32(CACHE + 0xd4, 1);
    assert_eq!(p.read32(CACHE + 0x23c) & 0x54, 0x54, "PLD_DONE bits 2 and 4");
    // ST/RAW registers are not writable storage: writes clear raw (WTC) / are ignored,
    // ENA masks to the defined bits {2,4,6,9,11,13}.
    p.write32(CACHE + 0x234, 0xffff_ffff);
    assert_eq!(p.read32(CACHE + 0x234), 0x2a54, "ENA masked to defined bits");
    assert_eq!(p.read32(CACHE + 0x240), 0x54, "ERR bits never assert: no error source");
    p.write32(CACHE + 0x240, 0xffff_ffff);
    assert_eq!(p.read32(CACHE + 0x23c) & 0x54, 0x54, "ST write ignored");
    p.write32(CACHE + 0x238, 1 << 4);
    assert_eq!(p.read32(CACHE + 0x23c) & 0x54, 0x44, "CLR clears CACHE_PLD_DONE only");
    // SYNC_RST / PRELOAD_RST clear their raw bits (and store as written).
    p.write32(CACHE + 0x248, 1 << 4);
    assert_eq!(p.read32(CACHE + 0x23c) & (1 << 6), 0, "SYNC_RST cleared SYNC_DONE");
    p.write32(CACHE + 0x94, 1);
    p.write32(CACHE + 0x24c, 1 << 2);
    assert_eq!(p.read32(CACHE + 0x23c) & ((1 << 2) | (1 << 6)), 1 << 6, "PRELOAD_RST cleared icache PLD_DONE, sync untouched");
    // EXCEPTION reads 0 (no error source).
    assert_eq!(p.read32(CACHE + 0x244), 0, "SYNC_PRELOAD_EXCEPTION");
}

#[test]
fn acs_fail_registers_read_zero_without_a_fail_source() {
    let mut p = Peripherals::new([0; 6]);
    p.write32(CACHE + 0x168, 0xffff_ffff);
    assert_eq!(p.read32(CACHE + 0x168), 0x14, "ACS_FAIL_INT_ENA masked to bits 2/4 (:1090-1102)");
    p.write32(CACHE + 0x164, 0xffff_ffff);
    assert_eq!(p.read32(CACHE + 0x164), 0x14, "ACS_FAIL_CTRL check modes masked (:1067-1082)");
    assert_eq!(p.read32(CACHE + 0x170), 0, "ACS_FAIL_INT_RAW: no fail source");
    assert_eq!(p.read32(CACHE + 0x174), 0, "ACS_FAIL_INT_ST");
    for off in [0x21c, 0x220, 0x22c, 0x230] {
        assert_eq!(p.read32(CACHE + off), 0, "+{off:#x} RO fail-info reset 0");
        p.write32(CACHE + off, 0xffff_ffff);
        assert_eq!(p.read32(CACHE + off), 0, "+{off:#x} ignores guest writes");
    }
}

#[test]
fn cache_debug_object_window_is_storage_with_sourced_resets() {
    let mut p = Peripherals::new([0; 6]);
    // OBJECT_CTRL/WAY/ADDR defaults are 0 (cache_reg.h:1814-1873); DEBUG_BUS defaults 612.
    assert_eq!(p.read32(CACHE + 0x258), 0);
    assert_eq!(p.read32(CACHE + 0x25c), 0);
    assert_eq!(p.read32(CACHE + 0x260), 0);
    assert_eq!(p.read32(CACHE + 0x264), 612);
    p.write32(CACHE + 0x258, (1 << 4) | (1 << 10));
    p.write32(CACHE + 0x25c, 5);
    p.write32(CACHE + 0x260, 0x4081_1000);
    p.write32(CACHE + 0x264, 0xdead_beef);
    assert_eq!(p.read32(CACHE + 0x258), (1 << 4) | (1 << 10), "TAG/MEM object onehot storage");
    assert_eq!(p.read32(CACHE + 0x25c), 5, "WAY_OBJECT storage");
    assert_eq!(p.read32(CACHE + 0x260), 0x4081_1000, "ADDR storage");
    assert_eq!(p.read32(CACHE + 0x264), 0xdead_beef, "DEBUG_BUS storage");
}
