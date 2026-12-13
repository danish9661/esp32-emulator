//! ESP32-S3 ULP FSM (`esp32s3::ulp`): hand-encoded programs per the S3
//! encodings in IDF v5.5.4 components/ulp/ulp_fsm/include/esp32s3/ulp.h
//! (2-bit ALU/BRANCH/END sub-opcodes at [27:26], B cmp at [17:16], ST
//! wr_way at [8:7]), started through the S3 ulp_run path (RTC_CNTL
//! ULP_CP_TIMER +0xfc SLP_TIMER_EN bit 31 rising + PC_INIT [10:0]).
use esp32s3::bus::SocBus;
use esp32s3::ulp::{UlpState, UlpTrap};
use xtensa_lx7::bus::Bus as _;

const RTC: u32 = 0x6000_8000;
const SENS: u32 = 0x6000_8800;
const ULP_TIMER: u32 = RTC + 0xfc; // SLP_TIMER_EN bit 31, PC_INIT [10:0]
const ULP_CTRL: u32 = RTC + 0x100; // START_TOP bit 31, FORCE_START_TOP bit 30
const ULP_TIMER_1: u32 = RTC + 0x134; // SLP_CYCLE [31:8]
const MARKER_WORD: u32 = 200;

fn movi(d: u32, imm: u32) -> u32 {
    (7 << 28) | (1 << 26) | (4 << 21) | ((imm & 0xffff) << 4) | d
}
fn addi(d: u32, s: u32, imm: u32) -> u32 {
    (7 << 28) | (1 << 26) | ((imm & 0xffff) << 4) | (s << 2) | d
}
fn bl(off_from_insn: i32, imm: u32) -> u32 {
    // S3 B: sub=0 [27:26], sign[25], offset[24:18], cmp=L=0 [17:16], imm[15:0].
    let sign = u32::from(off_from_insn < 0);
    (8 << 28) | (sign << 25) | (off_from_insn.unsigned_abs() << 18) | (imm & 0xffff)
}
fn ld(d: u32, s: u32, off: u32) -> u32 {
    (13 << 28) | ((off & 0x7ff) << 10) | (s << 2) | d
}
fn st(d: u32, s: u32, off: u32) -> u32 {
    // I_ST manual: sub[27:25]=4, wr_way[8:7]=3 (low halfword, no label).
    (6 << 28) | (4 << 25) | ((off & 0x7ff) << 10) | (3 << 7) | (s << 2) | d
}
fn wake() -> u32 {
    (9 << 28) | 1
}
fn halt() -> u32 {
    11 << 28
}
fn rd_reg(sel: u32, word: u32, low: u32, high: u32) -> u32 {
    (2 << 28) | (high << 23) | (low << 18) | (sel << 8) | (word & 0xff)
}
fn wr_reg(sel: u32, word: u32, data: u32, low: u32, high: u32) -> u32 {
    (1 << 28) | (high << 23) | (low << 18) | ((data & 0xff) << 10) | (sel << 8) | (word & 0xff)
}
fn adc(d: u32, sar: u32, mux: u32) -> u32 {
    (5 << 28) | (sar << 6) | (mux << 2) | d
}
fn tsens(d: u32, wait_cycles: u32) -> u32 {
    (10 << 28) | ((wait_cycles & 0x3fff) << 2) | d
}
fn i2c_op() -> u32 {
    (3 << 28) | (1 << 22) // sel 0, rw=0 fields all zero except opcode
}

fn load(b: &mut SocBus, prog: &[u32]) {
    for (i, w) in prog.iter().enumerate() {
        b.write32(0x5000_0000 + 4 * i as u32, *w).unwrap();
    }
}
/// Mirror ulp_run() (ulp.c non-ESP32): clear SLP_TIMER_EN, set PC_INIT,
/// then set SLP_TIMER_EN (guest writes flush pending ticks first).
fn ulp_enable(b: &mut SocBus, entry: u32) {
    let cur = b.read32(ULP_TIMER).unwrap();
    b.write32(ULP_TIMER, (cur & !0x7ff & !(1 << 31)) | entry).unwrap();
    let cur = b.read32(ULP_TIMER).unwrap();
    b.write32(ULP_TIMER, cur | (1 << 31)).unwrap();
}
fn set_slp_cycle(b: &mut SocBus, cycles: u32) {
    b.write32(ULP_TIMER_1, cycles << 8).unwrap();
}
fn step(b: &mut SocBus) {
    b.tick(1);
    b.flush_ticks();
}
fn step_until(b: &mut SocBus, done: impl Fn(&mut SocBus) -> bool) {
    for _ in 0..200_000 {
        step(b);
        if done(b) {
            return;
        }
    }
}
fn marker(b: &mut SocBus) -> u32 {
    b.read32(0x5000_0000 + MARKER_WORD * 4).unwrap() & 0xffff
}
fn counting_prog() -> [u32; 7] {
    [
        movi(3, MARKER_WORD),
        movi(0, 0),
        addi(0, 0, 1),
        bl(-1, 3),
        st(0, 3, 0),
        wake(),
        halt(),
    ]
}

#[test]
fn counting_loop_stores_marker_and_halts() {
    let mut b = SocBus::new(1024, 1024, [0; 6]);
    load(&mut b, &counting_prog());
    set_slp_cycle(&mut b, 10_000);
    ulp_enable(&mut b, 0);
    step(&mut b);
    assert_eq!(marker(&mut b), 3, "loop counted to 3 and ST stored it");
    assert_eq!(b.ulp.runs, 1);
    assert_eq!(b.ulp.state, UlpState::Waiting);
    assert_eq!(b.ulp.trap, None);
}

#[test]
fn slp_cycle_restart_increments_marker() {
    // Single S3 SLP_CYCLE (no cycle_sel): each run marker++ then HALT; the
    // timer restarts it after SLP_CYCLE slow ticks, not before.
    let prog = [movi(3, MARKER_WORD), ld(0, 3, 0), addi(0, 0, 1), st(0, 3, 0), halt()];
    let mut b = SocBus::new(1024, 1024, [0; 6]);
    load(&mut b, &prog);
    set_slp_cycle(&mut b, 5);
    ulp_enable(&mut b, 0);
    step(&mut b);
    assert_eq!(marker(&mut b), 1);
    let slow_at_halt = b.periph.rtc.slow_ticks;
    step_until(&mut b, |b| marker(b) == 2);
    assert_eq!(marker(&mut b), 2, "restarted by the SLP_CYCLE timer");
    assert_eq!(b.ulp.runs, 2);
    assert!(b.periph.rtc.slow_ticks - slow_at_halt >= 5, "restart not before 5 slow ticks");
}

#[test]
fn wr_reg_rd_reg_sens_roundtrip() {
    // WR_REG SENS word 4 (+0x10) bits [15:8] = 0xA5, RD_REG back to R0.
    let prog = [
        wr_reg(2, 4, 0xa5, 8, 15),
        rd_reg(2, 4, 8, 15),
        movi(3, MARKER_WORD),
        st(0, 3, 0),
        halt(),
    ];
    let mut b = SocBus::new(1024, 1024, [0; 6]);
    load(&mut b, &prog);
    set_slp_cycle(&mut b, 10_000);
    ulp_enable(&mut b, 0);
    step(&mut b);
    assert_eq!(marker(&mut b), 0xa5);
    assert_eq!((b.read32(SENS + 0x10).unwrap() >> 8) & 0xff, 0xa5, "landed in SENS +0x10");
    assert_eq!(b.ulp.trap, None);
}

#[test]
fn force_start_top_starts_program_without_timer() {
    // ULP_CP_CTRL FORCE_START_TOP|START_TOP (bits 30/31) with SLP_TIMER_EN
    // clear: SW start at PC_INIT, edge-triggered (held level must not retrigger).
    let prog = [movi(3, MARKER_WORD), ld(0, 3, 0), addi(0, 0, 1), st(0, 3, 0), halt()];
    let mut b = SocBus::new(1024, 1024, [0; 6]);
    load(&mut b, &prog);
    b.write32(ULP_TIMER, 0).unwrap(); // PC_INIT = 0, timer disabled
    b.write32(ULP_CTRL, (1 << 30) | (1 << 31)).unwrap();
    step(&mut b);
    assert_eq!(marker(&mut b), 1, "SW start ran the program");
    assert_eq!(b.ulp.runs, 1);
    for _ in 0..10 {
        step(&mut b);
    }
    assert_eq!(b.ulp.runs, 1, "held START_TOP level does not retrigger");
    b.write32(ULP_CTRL, 1 << 30).unwrap(); // drop START_TOP, FORCE stays
    step(&mut b);
    b.write32(ULP_CTRL, (1 << 30) | (1 << 31)).unwrap();
    step(&mut b);
    assert_eq!(b.ulp.runs, 2, "re-asserted edge starts again");
    assert_eq!(marker(&mut b), 2);
}

#[test]
fn adc_opcode_uses_s3_sens_seam() {
    // ADC1 ch0 (GPIO1) at 1.65 V, atten 3 at SENS_ATTEN1 bits [1:0]
    // (rtc_cntl sens_meas seam); expect the S3 ADC1 transfer code.
    let prog = [adc(0, 0, 1), movi(3, MARKER_WORD), st(0, 3, 0), halt()];
    let mut b = SocBus::new(1024, 1024, [0; 6]);
    b.periph.rtc.analog.set(1, esp_periph::AnalogSource::Const(1.650));
    b.write32(SENS + 0x14, 3).unwrap(); // SAR_ATTEN1 ch0 = 3
    load(&mut b, &prog);
    set_slp_cycle(&mut b, 10_000);
    ulp_enable(&mut b, 0);
    step(&mut b);
    let want = esp_periph::RtcCntl::s3_adc_code(1.650, 3);
    assert!(want > 0);
    assert_eq!(marker(&mut b), want, "ADC opcode converted through the SENS seam");
    assert_eq!(b.ulp.trap, None);
}

#[test]
fn tsens_opcode_uses_shared_readback_after_wait() {
    // Shared stub: TSENS_READY + raw 0x80. wait_delay 4 suspends the slice.
    let prog = [tsens(0, 4), movi(3, MARKER_WORD), st(0, 3, 0), halt()];
    let mut b = SocBus::new(1024, 1024, [0; 6]);
    load(&mut b, &prog);
    set_slp_cycle(&mut b, 10_000);
    ulp_enable(&mut b, 0);
    step(&mut b);
    assert_eq!(b.ulp.state, UlpState::Delayed);
    step_until(&mut b, |b| marker(b) != 0);
    assert_eq!(marker(&mut b), 0x80);
    assert_eq!(b.ulp.trap, None);
}

#[test]
fn wake_from_deep_sleep_latches_ulp_cause() {
    let mut b = SocBus::new(1024, 1024, [0; 6]);
    load(&mut b, &counting_prog());
    set_slp_cycle(&mut b, 2);
    // WAKEUP_ENA: ULP bitmap bit 9 at shift 15 (RTC_ULP_TRIG_EN).
    b.write32(RTC + 0x3c, 1 << (15 + 9)).unwrap();
    ulp_enable(&mut b, 0);
    step(&mut b);
    assert_eq!(marker(&mut b), 3);
    assert!(!b.periph.rtc.sw_reset);
    // Deep sleep: DG_WRAP_PD_EN (+0x90 bit 31), then STATE0.SLEEP_EN.
    b.write32(RTC + 0x90, 1 << 31).unwrap();
    b.write32(RTC + 0x18, 1 << 31).unwrap();
    step_until(&mut b, |b| b.periph.rtc.sw_reset);
    assert_eq!(b.periph.rtc.reset_cause, 5);
    assert_eq!(b.read32(RTC + 0x130).unwrap() & 0x1ffff, 1 << 9, "WAKEUP_CAUSE = ULP");
    assert_eq!(marker(&mut b), 3, "program ran (and stored) before waking");
}

#[test]
fn i2c_opcode_and_unknown_opcode_trap_by_name() {
    let mut b = SocBus::new(1024, 1024, [0; 6]);
    load(&mut b, &[i2c_op(), halt()]);
    ulp_enable(&mut b, 0);
    step(&mut b);
    assert_eq!(b.ulp.state, UlpState::Trapped);
    assert_eq!(b.ulp.trap, Some(UlpTrap::I2cDeferred), "S3 I2C opcode is the deferred seam");

    let mut b = SocBus::new(1024, 1024, [0; 6]);
    load(&mut b, &[0]); // opcode 0: no such instruction
    ulp_enable(&mut b, 0);
    step(&mut b);
    assert_eq!(b.ulp.trap, Some(UlpTrap::UnknownOpcode(0)));
}
