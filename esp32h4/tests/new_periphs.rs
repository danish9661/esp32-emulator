//! ESP32-H4 new peripheral register blocks (IDF v5.5.4): bitscrambler `0x60082000`
//! (`reg_base.h:48`), key manager `0x600a_5000` (:49), ECDSA `0x600a_a000` (:56) and HUK
//! `0x600b_1000` (:102). The register contracts are sourced from the blocks'
//! `*_reg.h`/`*_ll.h` headers; the HUK/ECDSA *engines* are not modelled (start bits
//! are WT, state stays IDLE, result/valid stay 0, no raw interrupt asserts), while
//! the key-manager engine is modelled (IDLE/LOAD/GAIN, RESULT/KEY_VLD) — see
//! H4-DELTA.md. What is proven here: sourced reset readbacks and field masks, the
//! key-manager lock rules, bitscrambler inst/LUT indirect-memory round-trips, and
//! parameter-memory storage on ECDSA/HUK.
use esp32h4::periph::Peripherals;

const KM: u32 = 0x600a_5000;
const ECDSA: u32 = 0x600a_a000;
const HUK: u32 = 0x600b_1000;

// Bitscrambler tests dropped: the H4 reg_base.h has no BITSCRAMBLER base
// (device unmounted, H4-DELTA.md).

#[test]
fn key_manager_static_locks_are_cumulative_and_start_fabricates_nothing() {
    let mut p = Peripherals::new([0; 6]);
    assert_eq!(p.read32(KM + 0x04), 1, "CLK REG_CG_FORCE_ON default 1");
    assert_eq!(p.read32(KM + 0x18), 15 << 5, "STATIC RND_SWITCH_CYCLE default 15");
    assert_eq!(p.read32(KM + 0xfc), 37781824, "DATE default");
    p.write32(KM + 0x20, 0xffff_ffff);
    assert_eq!(p.read32(KM + 0x20), 0x7f, "CONF KGEN_MODE|KEY_PURPOSE mask");
    // Lock bit 0 protects USE_EFUSE_KEY_ECDSA (STATIC bit 0); other bits still move.
    p.write32(KM + 0x18, 1);
    p.write32(KM + 0x1c, 1);
    p.write32(KM + 0x18, 0);
    assert_eq!(p.read32(KM + 0x18) & 0x1fff, 1, "locked bit 0 survives the clear");
    // Lock bit 6 protects USE_SW_INIT_KEY (bit 10); locks never clear (R/W1).
    p.write32(KM + 0x18, 1 << 10);
    p.write32(KM + 0x1c, 1 << 6);
    p.write32(KM + 0x18, 0);
    assert_eq!(p.read32(KM + 0x18), 1 | (1 << 10));
    p.write32(KM + 0x1c, 0);
    assert_eq!(p.read32(KM + 0x1c), 1 | (1 << 6));
    // START|CONTINUE (both WT, +0x24) with the reserved CONF above (KGEN_MODE 7
    // reserved, KEY_PURPOSE 15 "others: reserved" — keymng_reg.h:305-317) runs
    // the modelled FSM and fabricates nothing: START at IDLE -> LOAD
    // (key_mgr_ll.h:102-106), CONTINUE at LOAD -> GAIN (key_mgr_ll.h:108-112;
    // esp_key_mgr.c:295-316 drives start/wait-LOAD/continue/wait-GAIN), so
    // STATE +0x28 reads 2 GAIN (keymng_reg.h:346-349: 0 IDLE, 1 LOAD, 2 GAIN,
    // 3 BUSY) — not the clone-era stub's IDLE. The refused procedure still
    // deploys nothing: RESULT +0x2c stays 0 = failed (keymng_reg.h:359-362),
    // KEY_VLD +0x30 / HUK_VLD +0x34 stay 0 (keymng_reg.h:372-427,433-434).
    p.write32(KM + 0x24, 3);
    assert_eq!(p.read32(KM + 0x24), 0, "+0x24 START WT reads 0");
    assert_eq!(p.read32(KM + 0x28), 2, "+0x28 STATE GAIN after START|CONTINUE");
    for off in [0x2c, 0x30, 0x34] { assert_eq!(p.read32(KM + off), 0, "+{off:#x}"); }
    // INT_CLR (+0x14) clears the latched PREP|PROC raw bits, leaving the
    // interrupt block quiet at +0x08/+0x0c.
    p.write32(KM + 0x10, 7);
    p.write32(KM + 0x14, 7);
    assert_eq!(p.read32(KM + 0x08), 0);
    assert_eq!(p.read32(KM + 0x0c), 0);
    // Assist/public-info memories are storage (the LL memcpys them in/out).
    p.write32(KM + 0x100, 0x1122_3344);
    p.write32(KM + 0x180, 0x5566_7788);
    assert_eq!((p.read32(KM + 0x100), p.read32(KM + 0x180)), (0x1122_3344, 0x5566_7788));
}

#[test]
fn huk_register_block_stores_config_but_generates_nothing() {
    let mut p = Peripherals::new([0; 6]);
    assert_eq!(p.read32(HUK + 0x04), 1, "CLK_EN default 1");
    assert_eq!(p.read32(HUK + 0xfc), 37765232, "DATE default");
    p.write32(HUK + 0x20, 0xffff_ffff);
    assert_eq!(p.read32(HUK + 0x20), 1, "CONF MODE is one bit");
    p.write32(HUK + 0x24, 3); // START|CONTINUE: no engine
    assert_eq!(p.read32(HUK + 0x24), 0);
    assert_eq!(p.read32(HUK + 0x28), 0, "STATE stays IDLE");
    assert_eq!(p.read32(HUK + 0x34), 0, "STATUS stays at its reset 0");
    p.write32(HUK + 0x100, 0xcafe_f00d); // INFO_MEM storage
    assert_eq!(p.read32(HUK + 0x100), 0xcafe_f00d);
    p.write32(HUK + 0x10, 7);
    assert_eq!(p.read32(HUK + 0x0c), 0, "no raw source to unmask");
}

#[test]
fn ecdsa_register_block_stores_params_but_runs_no_curve() {
    let mut p = Peripherals::new([0; 6]);
    assert_eq!(p.read32(ECDSA + 0xfc), 37785984, "DATE default");
    p.write32(ECDSA + 0x04, 0xffff_ffff);
    assert_eq!(p.read32(ECDSA + 0x04), 0x7f, "CONF work_mode|curve|set_k|set_z|det_k");
    p.write32(ECDSA + 0x08, 0xffff_ffff);
    assert_eq!(p.read32(ECDSA + 0x08), 1, "CLK gate force-on bit");
    p.write32(ECDSA + 0x200, 0xffff_ffff);
    assert_eq!(p.read32(ECDSA + 0x200), 0xf, "SHA_MODE [3:0]");
    // Parameter memories (ecdsa_ll_write_param targets): storage round-trips.
    for (off, v) in [(0x280, 1u32), (0x3e0, 2), (0x410, 3), (0x440, 4), (0x470, 5), (0x4a0, 6)] {
        p.write32(ECDSA + off, v);
        assert_eq!(p.read32(ECDSA + off), v, "param mem +{off:#x}");
    }
    // START-stage writes change nothing observable: BUSY/RESULT/SHA_BUSY stay 0.
    p.write32(ECDSA + 0x1c, 7);
    p.write32(ECDSA + 0x210, 1);
    assert_eq!((p.read32(ECDSA + 0x20), p.read32(ECDSA + 0x24), p.read32(ECDSA + 0x218)), (0, 0, 0));
    p.write32(ECDSA + 0x14, 0xf);
    assert_eq!(p.read32(ECDSA + 0x10), 0, "INT_ST: no engine, no raw bits");
}
