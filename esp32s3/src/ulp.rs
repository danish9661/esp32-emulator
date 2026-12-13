//! ESP32-S3 ULP FSM coprocessor: timer/force start, interpreter subset, deep-sleep wake.
//!
//! Encoding source: ESP-IDF v5.5.4 components/ulp/ulp_fsm/include/esp32s3/ulp.h
//! (union ulp_insn layouts). The S3 encoding differs from classic ESP32 in the
//! sub-opcode fields: ALU/BRANCH/END sub-opcodes are 2 bits at [27:26] (classic
//! 3 bits at [27:25]), BRANCH sub values are B=0/BX=1/BS=2 (classic BX=0/B=1/BS=2),
//! B compares are 2 bits at [17:16] (L/G/E; classic 1 bit L/GE), BS reuses the B
//! layout with a 16-bit stage immediate (classic: 8-bit imm, cmp at [16:15]),
//! LD gains rd_upper at bit 27, and ST manual mode gains label/upper/wr_way at
//! [5:4]/[6]/[8:7] (sub_opcode still 3 bits at [27:25], SUB_OPCODE_ST=4).
//! Start path: components/ulp/ulp_fsm/ulp.c ulp_run non-ESP32 branch — pulse
//! RTC_CNTL_ULP_CP_RESET, clear RTC_CNTL_ULP_CP_SLP_TIMER_EN (ULP_CP_TIMER
//! +0xfc bit 31, soc/esp32s3/register/soc/rtc_cntl_reg.h:2675-2681), set
//! RTC_CNTL_ULP_CP_PC_INIT (same reg, bits [10:0], :2694-2700), set CLK_FO and
//! COCPU_CLKGATE_EN, clear FORCE_START_TOP (ULP_CP_CTRL +0x100 bit 30,
//! :2708-2713), then set SLP_TIMER_EN. The rising edge of SLP_TIMER_EN is the
//! start trigger here, latching PC_INIT from +0xfc (classic latches SENS_PC_INIT).
//! SW start is FORCE_START_TOP|START_TOP (CTRL bits 30/31, :2702-2713) rising.
//! Restart interval: the single RTC_CNTL_ULP_CP_TIMER_SLP_CYCLE at +0x134
//! bits [31:8] (:3225-3231), counted in RTC slow-clock ticks. There is no
//! I_SLEEP_CYCLE_SEL on S3 (the esp32s3/ulp.h END union has only the wakeup
//! form), so END sub != 0 traps by name instead of selecting SENS_SLEEP_CYCLES.
//! Relative-branch offset: ulp_macro.c:141 offset = label_addr - insn_addr.
//! Wake: RTC_ULP_TRIG_EN = BIT(9) (esp_hw_support/port/esp32s3/include/soc/
//! rtc.h:684); WAKEUP_ENA bitmap bit 9 sits at +0x3c bit 15+9 (rtc_cntl_reg.h
//! :571-577, shared SLEEP_REGS_S3). Classic's ULP_CP_WAKEUP_FORCE_EN has no S3
//! counterpart (sleep_modes.c arms non-classic FSM wake via the ULP interrupt
//! clear), so WAKE wakes whenever the bitmap bit is enabled; the MIN_SLP_VAL
//! delayed wake is not modelled (no wake latched for sub-form wakeup=0).
//! RD_REG/WR_REG (periph_sel 0..3 = RTC_CNTL/RTC_IO/SENS/RTC_I2C) go through the
//! shared RtcCntl device, whose ram covers the four blocks at +0x000/+0x400/
//! +0x800/+0xc00 (reg_base.h:14-17) including the SENS ADC/TSENS conversions.
//! ADC drives SENS_SAR_MEAS1/2_CTRL2 (+0x0c/+0x30: EN_PAD [30:19], START bit 17,
//! DONE bit 16, DATA [15:0]) through that device; TSENS reads SENS+0x50
//! (TSENS_READY bit 8, TSENS_OUT [7:0], sens_reg.h:512-523) whose shared stub
//! always reports ready with raw 0x80 (no host temperature seam on S3).
//! Deferred seams (named traps or documented no-ops, never invented values):
//! the RISC-V ULP/LP core (COCPU_SEL and friends) is a separate silicon core
//! and is NOT modelled here; OPCODE_I2C (esp32s3/ulp.h marks it "not
//! implemented yet", and S3 SENS has no I2C_DONE/RDATA fields) traps by name;
//! ST auto/offset modes (SUB_OPCODE_ST_AUTO/ST_OFFSET) trap by name;
//! DELAY/ADC/TSENS waits count 1 cycle = 1 RTC slow tick, suspending the
//! slice; LOW_POWER_ST (+0xd0) bit composition lives in the shared RTC model
//! (not done there), so RD_REG reads its storage as-is.
//! Model choices as classic: registers 16 bit; B compares unsigned; stage wraps.
use crate::bus::{SocBus, SRC_RTC_SLOW};
use esp_periph::rtc_cntl::SLEEP_REGS_S3;

// Opcodes (esp32s3/ulp.h:37-108). Opcode is bits [31:28].
const OP_WR_REG: u32 = 1;
const OP_RD_REG: u32 = 2;
const OP_I2C: u32 = 3;
const OP_DELAY: u32 = 4;
const OP_ADC: u32 = 5;
const OP_ST: u32 = 6;
const OP_ALU: u32 = 7;
const OP_BRANCH: u32 = 8;
const OP_END: u32 = 9;
const OP_TSENS: u32 = 10;
const OP_HALT: u32 = 11;
const OP_LD: u32 = 13;

// RTC_CNTL ULP regs (offsets inside the shared RtcCntl device).
const RTC_ULP_CP_TIMER: u32 = 0xfc; // SLP_TIMER_EN bit 31, PC_INIT [10:0]
const RTC_ULP_CP_CTRL: u32 = 0x100; // START_TOP bit 31, FORCE_START_TOP bit 30
const RTC_ULP_CP_TIMER_1: u32 = 0x134; // SLP_CYCLE [31:8]
const SLP_TIMER_EN: u32 = 1 << 31;
const START_TOP: u32 = 1 << 31;
const FORCE_START_TOP: u32 = 1 << 30;
// Block bases inside the same device ram (reg_base.h:14-17).
const RTC_IO_BASE: u32 = 0x400;
const SENS_BASE: u32 = 0x800;
const RTC_I2C_BASE: u32 = 0xc00;
// SENS offsets (sens_reg.h): MEAS1_CTRL2 +0x0c, MEAS2_CTRL2 +0x30, TSENS_CTRL +0x50.
const SENS_ADC1_CTRL: u32 = 0x0c;
const SENS_ADC2_CTRL: u32 = 0x30;
const SENS_TSENS_CTRL: u32 = 0x50;
const SENS_TSENS_READY: u32 = 1 << 8;
const ADC_START: u32 = 1 << 17;
/// Instructions executed per wake slice at most; a program that never halts
/// stops on this budget (named trap) instead of spinning the emulator.
const ULP_BUDGET: u32 = 16_384;

/// Why a slice stopped early. Stored in the FSM state, never panicked on:
/// every field below is guest-controlled and masked/validated first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UlpTrap {
    UnknownOpcode(u32),
    BadSubOpcode { opcode: u32, sub: u32 },
    BadJumpType(u32),
    BadBranchCmp(u32),
    BadStageCmp(u32),
    BadStoreWay(u32),
    PcOutOfRange(u32),
    MemoryOutOfRange(u32),
    BudgetExhausted,
    BadPeriphSel(u32),
    TsensNoSeam,
    I2cDeferred,
    AdcMux(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UlpState {
    /// SLP_TIMER_EN is 0: the timer cannot restart the program (I_END state).
    Disabled,
    /// Halted; counting RTC slow ticks toward ULP_CP_TIMER_SLP_CYCLE.
    Waiting,
    /// Stopped on a trap; only a fresh SLP_TIMER_EN cycle (ulp_run) restarts.
    Trapped,
    /// Slice suspended inside DELAY/ADC/TSENS; resumes from pc when the
    /// slow-tick wait expires, without a reset_run.
    Delayed,
}

/// ULP FSM state. Zero allocation: fixed registers, no queues.
pub struct Ulp {
    pub regs: [u16; 4],
    pub stage: u32,
    pc: u32,
    entry: u32,
    alu_zero: bool,
    alu_ovf: bool,
    pub state: UlpState,
    pub trap: Option<UlpTrap>,
    /// RTC slow ticks counted since the last halt (restart timer).
    timer_count: u64,
    last_slow: u64,
    timer_prev: bool,
    /// Level of (FORCE_START_TOP|START_TOP) at the last tick (rising-edge SW start).
    force_prev: bool,
    /// Slow ticks left in a suspended DELAY/ADC/TSENS wait (Delayed state).
    delay_left: u64,
    /// (dreg, value) an ADC/TSENS opcode sampled now but landing on resume.
    pending: Option<(usize, u16)>,
    /// Slices run since creation (test/observability counter).
    pub runs: u64,
}

impl Default for Ulp {
    fn default() -> Self {
        Self {
            regs: [0; 4],
            stage: 0,
            pc: 0,
            entry: 0,
            alu_zero: false,
            alu_ovf: false,
            state: UlpState::Disabled,
            trap: None,
            timer_count: 0,
            last_slow: 0,
            timer_prev: false,
            force_prev: false,
            delay_left: 0,
            pending: None,
            runs: 0,
        }
    }
}

impl Ulp {
    fn reset_run(&mut self, entry: u32) {
        // Each (re)start resets the FSM context; programs keep state in RTC
        // slow memory (the pulse_cnt/adc examples reload everything with LD).
        self.regs = [0; 4];
        self.stage = 0;
        self.pc = entry;
        self.entry = entry;
        self.alu_zero = false;
        self.alu_ovf = false;
        self.trap = None;
        self.timer_count = 0;
        self.delay_left = 0;
        self.pending = None;
        self.state = UlpState::Waiting;
    }

    /// ALU reg/imm ops (esp32s3 ulp.h ALU_SEL_*). Sets the zero/overflow flags
    /// the BX_ZERO/BX_OVF jump types test. None = unknown sel (trap at call site).
    fn alu(&mut self, sel: u32, a: u32, b: u32) -> Option<u16> {
        let (result, ovf) = match sel {
            0 => (a.wrapping_add(b), a + b > 0xffff), // ADD
            1 => (a.wrapping_sub(b), a < b),          // SUB (borrow)
            2 => (a & b, false),                      // AND
            3 => (a | b, false),                      // OR
            4 => (a, false),                          // MOV: b ignored (reg form: treg; imm form: sreg=0)
            5 => (a << b.min(31), false),             // LSH, amount clamped so no shift panics
            6 => (a >> b.min(31), false),             // RSH
            _ => return None,
        };
        let result = (result & 0xffff) as u16;
        self.alu_zero = result == 0;
        self.alu_ovf = ovf;
        Some(result)
    }
}

impl SocBus {
    /// SENS-block access (rtc device ram at +0x800) with the analog-sampling
    /// clock refreshed first, as Peripherals::pre_access does for guest reads.
    fn ulp_sens_read(&mut self, off: u32) -> u32 {
        self.periph.rtc.now_cycles = self.periph.clock_cycles();
        esp_periph::Device::read(&mut self.periph.rtc, SENS_BASE + off)
    }

    fn ulp_sens_write(&mut self, off: u32, v: u32) {
        self.periph.rtc.now_cycles = self.periph.clock_cycles();
        esp_periph::Device::write(&mut self.periph.rtc, SENS_BASE + off, v);
    }

    fn ulp_rtc_read(&mut self, off: u32) -> u32 {
        esp_periph::Device::read(&mut self.periph.rtc, off)
    }

    /// RD_REG/WR_REG backing access by periph_sel (esp32s3/ulp.h:44-47):
    /// 0 RTC_CNTL, 1 RTC_IO, 2 SENS, 3 RTC_I2C — all inside the shared
    /// RtcCntl device ram at +0x000/+0x400/+0x800/+0xc00. The field is 2 bits
    /// wide, so None is defensive only (BadPeriphSel).
    fn ulp_reg_read(&mut self, sel: u32, off: u32) -> Option<u32> {
        match sel {
            0 => Some(self.ulp_rtc_read(off)),
            1 => Some(esp_periph::Device::read(&mut self.periph.rtc, RTC_IO_BASE + off)),
            2 => Some(self.ulp_sens_read(off)),
            3 => Some(esp_periph::Device::read(&mut self.periph.rtc, RTC_I2C_BASE + off)),
            _ => None,
        }
    }

    fn ulp_reg_write(&mut self, sel: u32, off: u32, v: u32) -> bool {
        match sel {
            0 => { esp_periph::Device::write(&mut self.periph.rtc, off, v); }
            1 => { esp_periph::Device::write(&mut self.periph.rtc, RTC_IO_BASE + off, v); }
            2 => self.ulp_sens_write(off, v),
            3 => { esp_periph::Device::write(&mut self.periph.rtc, RTC_I2C_BASE + off, v); }
            _ => return false,
        }
        true
    }

    /// ULP WAKE hook: called from a slice on END/wakeup=1. Wakes light/deep
    /// sleep only when the ULP source is enabled in WAKEUP_ENA bitmap bit 9
    /// (RTC_ULP_TRIG_EN at +0x3c bit 15+9); deep sleep goes through the reset
    /// path with cause 5, mirroring sleep.rs `wake` via record_wakeup.
    pub(crate) fn ulp_wake(&mut self) {
        if self.sleep_mode == 0 {
            return;
        }
        if self.periph.rtc.ram.read(0x3c) & (1 << (15 + 9)) == 0 {
            return;
        }
        let deep = self.sleep_mode == crate::sleep::SLEEP_DEEP;
        self.periph.rtc.record_wakeup(&SLEEP_REGS_S3, 1 << 9);
        self.sleep_mode = 0;
        if deep {
            self.periph.rtc.reset_cause = 5; // DEEPSLEEP_RESET, as sleep.rs
            self.periph.rtc.sw_reset = true;
        }
        self.irq_dirty = true;
    }

    fn ulp_trap(&mut self, trap: UlpTrap) {
        self.ulp.trap = Some(trap);
        self.ulp.state = UlpState::Trapped;
    }

    /// Bus tick hook (bus.rs tick_impl, after periph.tick advanced the slow
    /// clock): advance the restart timer and run the program on timer start
    /// (SLP_TIMER_EN rising edge, ulp_run), SW force start (FORCE_START_TOP|
    /// START_TOP rising edge, RTC_CNTL_ULP_CP_CTRL), or restart expiry. Runs
    /// while the main cores are asleep as well as awake — that is the ULP's job.
    pub(crate) fn ulp_tick(&mut self) {
        let slow = self.periph.rtc.slow_ticks;
        let delta = slow.saturating_sub(self.ulp.last_slow);
        self.ulp.last_slow = slow;
        let ctrl = self.ulp_rtc_read(RTC_ULP_CP_CTRL);
        let force_now = ctrl & (FORCE_START_TOP | START_TOP) == FORCE_START_TOP | START_TOP;
        let force_edge = force_now && !self.ulp.force_prev;
        self.ulp.force_prev = force_now;
        let timer_reg = self.ulp_rtc_read(RTC_ULP_CP_TIMER);
        let slp_en = timer_reg & SLP_TIMER_EN != 0;
        if force_edge {
            // SW start: same PC_INIT latch and fresh FSM context as a timer
            // (re)start (reset_run), independent of SLP_TIMER_EN.
            self.ulp.timer_prev = slp_en;
            self.ulp.reset_run(timer_reg & 0x7ff);
            self.ulp_run_slice();
            return;
        }
        if self.ulp.state == UlpState::Delayed {
            // A suspended slice resumes on wait expiry whatever SLP_TIMER_EN
            // is — a SW force-started program may never set it.
            self.ulp.delay_left = self.ulp.delay_left.saturating_sub(delta);
            if self.ulp.delay_left == 0 {
                if let Some((d, v)) = self.ulp.pending.take() {
                    self.ulp.regs[d] = v;
                }
                self.ulp_run_slice();
            }
            return;
        }
        if !slp_en {
            self.ulp.state = UlpState::Disabled;
            self.ulp.timer_prev = false;
            return;
        }
        if !self.ulp.timer_prev {
            // ulp_run() sequence completed (ulp.c non-ESP32 branch): latch
            // PC_INIT from ULP_CP_TIMER and run now.
            self.ulp.timer_prev = true;
            self.ulp.reset_run(timer_reg & 0x7ff);
            self.ulp_run_slice();
            return;
        }
        if self.ulp.state == UlpState::Waiting {
            self.ulp.timer_count = self.ulp.timer_count.saturating_add(delta);
            let cycles = u64::from((self.ulp_rtc_read(RTC_ULP_CP_TIMER_1) >> 8) & 0xffffff);
            if self.ulp.timer_count >= cycles {
                let entry = self.ulp.entry;
                self.ulp.reset_run(entry);
                self.ulp_run_slice();
            }
        }
    }

    fn ulp_halt(&mut self) {
        // HALT (and END wake=0): stop this slice; the timer restarts the
        // program from the entry point after SLP_CYCLE slow ticks. If the
        // program already cleared SLP_TIMER_EN (I_END via WR_REG), the next
        // tick disables.
        self.ulp.state = UlpState::Waiting;
        self.ulp.timer_count = 0;
    }

    fn ulp_run_slice(&mut self) {
        self.ulp.runs += 1;
        let words = (self.rtc_slow.len() / 4) as u32;
        let mut budget = ULP_BUDGET;
        loop {
            if budget == 0 {
                self.ulp_trap(UlpTrap::BudgetExhausted);
                return;
            }
            budget -= 1;
            let pc = self.ulp.pc;
            if pc >= words {
                self.ulp_trap(UlpTrap::PcOutOfRange(pc));
                return;
            }
            let at = pc as usize * 4;
            let insn = u32::from_le_bytes(self.rtc_slow[at..at + 4].try_into().unwrap());
            self.ulp.pc = pc + 1;
            let opcode = insn >> 28;
            let f = |lo: u32, bits: u32| (insn >> lo) & ((1 << bits) - 1);
            match opcode {
                OP_LD => {
                    // dreg[1:0] sreg[3:2] offset[20:10] rd_upper[27] (esp32s3 ulp.h ld);
                    // I_LD encodes rd_upper=0 = low halfword, I_LDH rd_upper=1 = high.
                    let addr = u32::from(self.ulp.regs[f(2, 2) as usize]) + f(10, 11);
                    if addr >= words {
                        self.ulp_trap(UlpTrap::MemoryOutOfRange(addr));
                        return;
                    }
                    let at = addr as usize * 4;
                    let word = u32::from_le_bytes(self.rtc_slow[at..at + 4].try_into().unwrap());
                    let d = f(0, 2) as usize;
                    self.ulp.regs[d] = if f(27, 1) == 1 { (word >> 16) as u16 } else { word as u16 };
                }
                OP_ST => {
                    // manual: dreg sreg label[5:4] upper[6] wr_way[8:7] offset[20:10]
                    // sub[27:25]=4 (esp32s3 ulp.h st, I_ST = wr_way 3 low halfword).
                    let sub = f(25, 3);
                    if sub != 4 {
                        // SUB_OPCODE_ST_AUTO/ST_OFFSET: deferred seam, see module doc.
                        self.ulp_trap(UlpTrap::BadSubOpcode { opcode, sub });
                        return;
                    }
                    let s = f(2, 2) as usize;
                    let addr = u32::from(self.ulp.regs[s]) + f(10, 11);
                    if addr >= words {
                        self.ulp_trap(UlpTrap::MemoryOutOfRange(addr));
                        return;
                    }
                    let d = f(0, 2) as usize;
                    let val = u32::from(self.ulp.regs[d]);
                    let at = addr as usize * 4;
                    let (off, len) = match f(7, 2) {
                        0 => {
                            let word = (pc << 21) | (f(4, 2) << 16) | val;
                            self.rtc_slow[at..at + 4].copy_from_slice(&word.to_le_bytes());
                            (at, 4)
                        }
                        1 | 3 => {
                            let half = if f(7, 2) == 1 {
                                (f(4, 2) << 14) | (val & 0x3fff)
                            } else {
                                val
                            } as u16;
                            let hoff = at + if f(6, 1) == 1 { 2 } else { 0 };
                            self.rtc_slow[hoff..hoff + 2].copy_from_slice(&half.to_le_bytes());
                            (hoff, 2)
                        }
                        way => {
                            self.ulp_trap(UlpTrap::BadStoreWay(way));
                            return;
                        }
                    };
                    self.note_written(SRC_RTC_SLOW, off, len);
                }
                OP_ALU => {
                    let sub = f(26, 2);
                    let sel = f(21, 4);
                    match sub {
                        0 => {
                            // alu_reg: dreg sreg treg sel (esp32s3 ulp.h); MOV takes sreg.
                            let (d, s, t) = (f(0, 2) as usize, f(2, 2) as usize, f(4, 2) as usize);
                            let Some(v) = self.ulp.alu(sel, u32::from(self.ulp.regs[s]), u32::from(self.ulp.regs[t])) else {
                                self.ulp_trap(UlpTrap::BadSubOpcode { opcode, sub: sel });
                                return;
                            };
                            self.ulp.regs[d] = v;
                        }
                        1 => {
                            // alu_imm: dreg sreg imm[19:4] sel; MOVI takes imm.
                            let (d, s) = (f(0, 2) as usize, f(2, 2) as usize);
                            let b = f(4, 16);
                            let a = if sel == 4 { b } else { u32::from(self.ulp.regs[s]) };
                            let Some(v) = self.ulp.alu(sel, a, b) else {
                                self.ulp_trap(UlpTrap::BadSubOpcode { opcode, sub: sel });
                                return;
                            };
                            self.ulp.regs[d] = v;
                        }
                        2 => {
                            // alu_cnt: imm[11:4], sel = stage inc/dec/rst (esp32s3 ulp.h)
                            let imm = f(4, 8);
                            match sel {
                                0 => self.ulp.stage = self.ulp.stage.wrapping_add(imm),
                                1 => self.ulp.stage = self.ulp.stage.wrapping_sub(imm),
                                2 => self.ulp.stage = 0,
                                _ => {
                                    self.ulp_trap(UlpTrap::BadSubOpcode { opcode, sub: sel });
                                    return;
                                }
                            }
                        }
                        _ => {
                            self.ulp_trap(UlpTrap::BadSubOpcode { opcode, sub });
                            return;
                        }
                    }
                }
                OP_BRANCH => {
                    let sub = f(26, 2);
                    // B and BS share the offset/sign layout (ulp_macro.c:135-151).
                    let rel = |pc: u32, insn: u32| -> u32 {
                        let off = (insn >> 18) & 0x7f;
                        (pc as i32 + if (insn >> 25) & 1 == 1 { -(off as i32) } else { off as i32 }) as u32
                    };
                    let taken_target: Option<u32> = match sub {
                        0 => {
                            // b: imm[15:0] cmp[17:16] offset[24:18] sign[25]; R0 vs imm.
                            let go = match f(16, 2) {
                                0 => self.ulp.regs[0] < f(0, 16) as u16,   // B_CMP_L
                                1 => self.ulp.regs[0] > f(0, 16) as u16,   // B_CMP_G
                                2 => self.ulp.regs[0] == f(0, 16) as u16,  // B_CMP_E
                                cmp => {
                                    self.ulp_trap(UlpTrap::BadBranchCmp(cmp));
                                    return;
                                }
                            };
                            go.then(|| rel(pc, insn))
                        }
                        1 => {
                            // bx: dreg addr[12:2] reg[21] type[24:22] (esp32s3 ulp.h)
                            let ty = f(22, 3);
                            let go = match ty {
                                0 => true,
                                1 => self.ulp.alu_zero,
                                2 => self.ulp.alu_ovf,
                                _ => {
                                    self.ulp_trap(UlpTrap::BadJumpType(ty));
                                    return;
                                }
                            };
                            go.then(|| {
                                if f(21, 1) == 1 {
                                    u32::from(self.ulp.regs[f(0, 2) as usize])
                                } else {
                                    f(2, 11)
                                }
                            })
                        }
                        2 => {
                            // bs (via .b layout): imm[15:0] cmp[17:16]; stage vs imm.
                            let cmp = f(16, 2);
                            let imm = f(0, 16);
                            let go = match cmp {
                                0 => self.ulp.stage < imm,   // BS_CMP_L
                                1 => self.ulp.stage >= imm,  // BS_CMP_GE
                                2 => self.ulp.stage <= imm,  // BS_CMP_LE
                                _ => {
                                    self.ulp_trap(UlpTrap::BadStageCmp(cmp));
                                    return;
                                }
                            };
                            go.then(|| rel(pc, insn))
                        }
                        _ => {
                            self.ulp_trap(UlpTrap::BadSubOpcode { opcode, sub });
                            return;
                        }
                    };
                    if let Some(target) = taken_target {
                        if target >= words {
                            self.ulp_trap(UlpTrap::PcOutOfRange(target));
                            return;
                        }
                        self.ulp.pc = target;
                    }
                }
                OP_END => {
                    // end: wakeup[0] sub[27:26]=0 (esp32s3 ulp.h end). WAKE does
                    // not stop the program (examples follow it with HALT).
                    if f(26, 2) != 0 {
                        self.ulp_trap(UlpTrap::BadSubOpcode { opcode, sub: f(26, 2) });
                        return;
                    }
                    if f(0, 1) == 1 {
                        self.ulp_wake();
                    } else {
                        self.ulp_halt();
                        return;
                    }
                }
                OP_HALT => {
                    self.ulp_halt();
                    return;
                }
                OP_DELAY => {
                    // cycles[15:0] (ulp.h delay): suspend for that many slow
                    // ticks (1 cycle = 1 slow tick, module doc); 0 falls through.
                    let n = u64::from(f(0, 16));
                    if n > 0 {
                        self.ulp.delay_left = n;
                        self.ulp.state = UlpState::Delayed;
                        return;
                    }
                }
                OP_WR_REG | OP_RD_REG => {
                    // wr_reg/rd_reg: addr[7:0] periph_sel[9:8] data[17:10]
                    // low[22:18] high[27:23] (esp32s3 ulp.h, same as classic).
                    // addr is the word index within the peripheral block.
                    let sel = f(8, 2);
                    let off = f(0, 8) * 4;
                    let low = f(18, 5).min(31);
                    let high = f(23, 5).max(low).min(31);
                    let width = high - low + 1;
                    let field_mask: u32 = ((1u64 << width) - 1) as u32;
                    if opcode == OP_RD_REG {
                        let Some(v) = self.ulp_reg_read(sel, off) else {
                            self.ulp_trap(UlpTrap::BadPeriphSel(sel));
                            return;
                        };
                        self.ulp.regs[0] = ((v >> low) & field_mask) as u16;
                    } else {
                        let Some(old) = self.ulp_reg_read(sel, off) else {
                            self.ulp_trap(UlpTrap::BadPeriphSel(sel));
                            return;
                        };
                        let merged = (old & !(field_mask << low)) | ((f(10, 8) & field_mask) << low);
                        if !self.ulp_reg_write(sel, off, merged) {
                            self.ulp_trap(UlpTrap::BadPeriphSel(sel));
                            return;
                        }
                    }
                }
                OP_ADC => {
                    // adc: dreg mux[5:2] sar_sel[6] cycles[23:8] (esp32s3 ulp.h).
                    // Driven through the SENS seam: EN_PAD bit, START rising
                    // converts in RtcCntl::sens_meas, DATA[15:0] result.
                    let mux = f(2, 4);
                    let Some(channel) = mux.checked_sub(1).filter(|c| *c < 10) else {
                        self.ulp_trap(UlpTrap::AdcMux(mux));
                        return;
                    };
                    let off = if f(6, 1) == 0 { SENS_ADC1_CTRL } else { SENS_ADC2_CTRL };
                    let base = 1u32 << (19 + channel);
                    self.ulp_sens_write(off, base);
                    self.ulp_sens_write(off, base | ADC_START);
                    let v = self.ulp_sens_read(off);
                    let d = f(0, 2) as usize;
                    let value = (v & 0xfff) as u16;
                    // cycles[23:8]; I_ADC encodes 0, so macro code lands
                    // instantly. Nonzero suspends like DELAY (landing on resume).
                    let cycles = u64::from(f(8, 16));
                    if cycles > 0 {
                        self.ulp.pending = Some((d, value));
                        self.ulp.delay_left = cycles;
                        self.ulp.state = UlpState::Delayed;
                        return;
                    }
                    self.ulp.regs[d] = value;
                }
                OP_TSENS => {
                    // tsens: dreg wait_delay[15:2] (esp32s3 ulp.h I_TSENS). The
                    // shared SENS readback reports TSENS_READY + raw8 stub;
                    // without ready there is no honest value (trap by name).
                    let v = self.ulp_sens_read(SENS_TSENS_CTRL);
                    if v & SENS_TSENS_READY == 0 {
                        self.ulp_trap(UlpTrap::TsensNoSeam);
                        return;
                    }
                    let d = f(0, 2) as usize;
                    let value = (v & 0xff) as u16;
                    let wait = u64::from(f(2, 14));
                    if wait > 0 {
                        self.ulp.pending = Some((d, value));
                        self.ulp.delay_left = wait;
                        self.ulp.state = UlpState::Delayed;
                        return;
                    }
                    self.ulp.regs[d] = value;
                }
                OP_I2C => {
                    // esp32s3/ulp.h marks OPCODE_I2C "not implemented yet" and
                    // S3 SENS has no I2C_DONE/RDATA latch: deferred seam.
                    self.ulp_trap(UlpTrap::I2cDeferred);
                    return;
                }
                other => {
                    self.ulp_trap(UlpTrap::UnknownOpcode(other));
                    return;
                }
            }
        }
    }
}
