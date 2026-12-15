//! ESP32-H4 cache writeback (`SOC_CACHE_WRITEBACK_SUPPORTED 1`, IDF v5.5.4
//! soc/esp32h4/include/soc/soc_caps.h:156): SYNC_CTRL (+0x94, cache_reg.h:476-538) carries
//! INVALIDATE_ENA bit 0, CLEAN_ENA bit 1, WRITEBACK_ENA bit 2 and WRITEBACK_INVALIDATE_ENA
//! bit 3 — all R/W/SC, cleared by hardware when the operation finishes, SYNC_DONE bit 4.
//! The emulator has no dirty cache lines (the bus resolves memory directly), so writeback
//! completes instantly: the start bit self-clears and DONE reads 1. The H4 offsets are 4
//! below the C6 extmem map the clone used (SYNC_CTRL +0x94 not +0x98, LOCK_CTRL +0x84,
//! FREEZE_CTRL +0x28, PRELOAD_CTRL +0xd4, AUTOLOAD_CTRL +0x130).
use esp32h4::periph::Peripherals;

const CACHE: u32 = 0x6000_8000;

#[test]
fn h4_cache_sync_writeback_bits_self_clear_and_done_reads_one() {
    let mut p = Peripherals::new([0; 6]);
    for bit in [0u32, 1, 2, 3] {
        p.write32(CACHE + 0x94, 1 << bit);
        assert_eq!(p.read32(CACHE + 0x94), 1 << 4, "sync bit {bit} self-clears, SYNC_DONE set");
    }
    // The RGID field [8:5] beside the start bits stores as written.
    p.write32(CACHE + 0x94, (1 << 2) | (5 << 5));
    assert_eq!(p.read32(CACHE + 0x94), (5 << 5) | (1 << 4));
    // The whole sync window: map seeds at its header default 63, addr/size are storage.
    assert_eq!(p.read32(CACHE + 0x98), 0x3f, "SYNC_MAP reset (cache_reg.h:540-552)");
    p.write32(CACHE + 0x9c, 0x4081_0000);
    p.write32(CACHE + 0xa0, 0x1000);
    assert_eq!((p.read32(CACHE + 0x9c), p.read32(CACHE + 0xa0)), (0x4081_0000, 0x1000));
    // The old C6 offsets are ordinary registers on this chip now: +0x98 is SYNC_MAP (above),
    // and writing SYNC_CTRL through it must not kick a sync.
    p.write32(CACHE + 0x98, 0x3f);
    assert_eq!(p.read32(CACHE + 0x94), (5 << 5) | (1 << 4), "no sync kicked via the C6 map reg");
}

#[test]
fn h4_cache_operation_done_bits_live_at_c5_offsets() {
    let mut p = Peripherals::new([0; 6]);
    // LOCK_CTRL +0x84: LOCK_DONE bit 2 (default 1); LOCK_ENA/UNLOCK_ENA self-clear.
    p.write32(CACHE + 0x84, 3);
    assert_eq!(p.read32(CACHE + 0x84), 1 << 2);
    // FREEZE_CTRL +0x28: FREEZE_DONE bit 18 follows FREEZE_EN bit 16.
    assert_eq!(p.read32(CACHE + 0x28) & (1 << 18), 0);
    p.write32(CACHE + 0x28, 1 << 16);
    assert_eq!(p.read32(CACHE + 0x28) & (1 << 18), 1 << 18);
    // PRELOAD_CTRL +0xbc/+0xd4 and AUTOLOAD_CTRL +0x108/+0x130: DONE bit 1 reads 1,
    // PRELOAD_ENA self-clears, AUTOLOAD_ENA is plain R/W and stores.
    for off in [0xbc, 0xd4] {
        p.write32(CACHE + off, 1);
        assert_eq!(p.read32(CACHE + off), 1 << 1, "PRELOAD_CTRL +{off:#x}");
    }
    for off in [0x108, 0x130] {
        p.write32(CACHE + off, 1);
        assert_eq!(p.read32(CACHE + off), 1 | (1 << 1), "AUTOLOAD_CTRL +{off:#x}");
    }
    // The C6 preload/autoload *address* registers no longer carry DONE bits.
    assert_eq!(p.read32(CACHE + 0xd8), 0, "PRELOAD_ADDR is storage on the H4");
    assert_eq!(p.read32(CACHE + 0x134), 0, "AUTOLOAD_SCT0_ADDR is storage on the H4");
}

#[test]
fn h4_cache_sourced_reset_readbacks() {
    let mut p = Peripherals::new([0; 6]);
    // HRO one-hot size/blocksize confirmations (C5-cloned seeds — Deferred audit).
    assert_eq!(p.read32(CACHE + 0x10), 1 << 4, "ICACHE 4K");
    assert_eq!(p.read32(CACHE + 0x14), 1 << 3, "ICACHE block 64");
    assert_eq!(p.read32(CACHE + 0x18), 1 << 7, "DCACHE 32K");
    assert_eq!(p.read32(CACHE + 0x1c), 1 << 2, "DCACHE block 32");
    assert_eq!(p.read32(CACHE + 0x264), 612, "DEBUG_BUS constant (:1871-1889)");
    assert_eq!(p.read32(CACHE + 0x3fc), 37765696, "DATE default (cache_reg.h:2577-2584, IDF v5.5.4 esp32h4)");
}
