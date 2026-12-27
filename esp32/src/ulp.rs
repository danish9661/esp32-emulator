//! Classic ESP32 ULP FSM coprocessor: restart timer, interpreter subset, deep-sleep wake.
//!
//! Encoding source: ESP-IDF v5.5.4 components/ulp/ulp_fsm/include/esp32/ulp.h
//! (union ulp_insn field layouts and OPCODE_*/SUB_OPCODE_* defines).
//! Start path: components/ulp/ulp_fsm/ulp.c ulp_run ESP32 branch — clear
//! RTC_CNTL_ULP_CP_SLP_TIMER_EN (STATE0 bit 24, soc/esp32/register/soc/
//! rtc_cntl_reg.h:271), set SENS_PC_INIT (SENS_SAR_START_FORCE bits [21:11],
//! sens_reg.h:222-227), clear SENS_ULP_CP_FORCE_START_TOP, set SLP_TIMER_EN.
//! The rising edge of SLP_TIMER_EN is therefore the start trigger here.
//! Sleep intervals: SENS_SLEEP_CYCLES_S0..S4 (SENS+0x18..0x28, sens_reg.h:164-201),
//! selected by the END/SLEEP cycle_sel; counted in RTC slow-clock ticks
//! (RtcCntl slow_ticks, the same accumulator the sleep timer uses).
//! Relative-branch offset convention: components/ulp/ulp_fsm/ulp_macro.c:141
//! offset = label_addr - branch_insn_addr (from the branch instruction itself).
//! ST word format: ulp.h I_ST comment (PC in [31:21], sreg in [17:16], value low).
//! Wake: soc/rtc.h:593 RTC_ULP_TRIG_EN = BIT(9) (WAKEUP_CAUSE bit 9, ENA field
//! bit 11+9 at guest 0x38, rtc_cntl_reg.h:505-529); hal rtc_cntl_ll sets
//! RTC_CNTL_ULP_CP_WAKEUP_FORCE_EN (STATE0 bit 21, rtc_cntl_reg.h:289) when
//! esp_deep_sleep_enable_ulp_wakeup arms it (esp_hw_support sleep_modes.c).
//! Example shapes this must run: examples/system/ulp/ulp_fsm/ulp/main/ulp/
//! {wake_up,pulse_cnt}.S and ulp_adc/.../adc.S (WAKE then HALT, WR_REG clearing
//! SLP_TIMER_EN as I_END, LD/ST markers, ADC oversampling loop).
//!
//! The RTC_I2C block is storage in periph.rs (DR_REG_RTC_I2C_BASE 0x3ff48c00,
//! reg_base.h:24 / rtc_i2c_reg.h) and the RD_REG/WR_REG periph_sel 3 target.
//! The I2C opcode drives the attached-device seam (see ulp_i2c) on the pins
//! selected in RTC_IO_SAR_I2C_IO_REG (rtc_io_reg.h:0xc4) — the transaction is
//! atomic at tick granularity, so no per-bit SCL/SDA toggles are observable;
//! a slave with no device attached on the selected pair traps by name.
//! RD_REG sel 1 at RTC_GPIO_IN (+0x24, rtc_io_reg.h:83-89: RO,
//! RTC_GPIO_IN_NEXT [31:14], "GPIO0~17 input value") reads live pin levels,
//! composed in ulp_reg_read from the ClassicGpio input bitmask — the same
//! seam sleep.rs ext0_wake uses — in RTC-IO channel order (channel x drives
//! bit 14+x; hal/esp32 rtc_io_ll.h:130-133 rtcio_ll_get_level reads
//! `in >> rtcio_num`; channel->pin order is rtc_io_desc[0..17] in
//! soc/esp32/rtc_io_periph.c:54-73, the order adc.rs PADS uses). The
//! pulse_cnt.S example reads exactly this register (pulse_cnt.S:96-104,
//! io_number via rtc_io_number_get, ulp_example_main.c:67,82). The compose
//! helper is shared with the main-CPU MMIO read (adc.rs `rtc_gpio_in_value`;
//! periph.rs `pre_access` syncs it into the rtc_io storage word at page offset
//! 0x424 before dispatch), so both paths read live pins and a guest store to
//! +0x24 cannot forge levels on either. RTC_GPIO_OUT/ENABLE reflection is in
//! the shared compose (adc.rs): an enabled channel reads its driven level on
//! both paths, and WR_REG sel 1 folds W1TS/W1TC like the MMIO intercept.
//!
//! WAKE with ULP_CP_WAKEUP_FORCE_EN clear (STATE0 bit 21, rtc_cntl_reg.h:
//! 289-294): the wake is latched to MIN_SLP_VAL RTC slow ticks after deep
//! sleep entry — TIMER5_REG +0x2c bits [15:8] "minimal sleep cycles in
//! slow_clk_rtc" (rtc_cntl_reg.h:403-421), set to its minimum 128 by
//! ulp_run ("set time until wakeup is allowed to the smallest possible",
//! ulp_fsm/ulp.c:88-89; RTC_CNTL_MIN_SLP_VAL_MIN=128 for classic,
//! esp_hw_support/port/esp32/include/soc/rtc.h:551, rtc_sleep.c:123-124).
//! The delay is counted in slow ticks from sleep entry (the entry tick is
//! recorded in periph.rs ClassicRtc at the STATE0.SLEEP_EN rising edge —
//! the same origin RDY_FOR_WAKEUP windows from, below), NOT in
//! SENS_SLEEP_CYCLES — those select the ULP restart period
//! (sens_reg.h:164-201), a different timer. Model choice: the docs state
//! WAKE while RDY_FOR_WAKEUP=0 "has no effect"
//! (ulp_instruction_set.rst:1149) but do not state latch-vs-drop under
//! FORCE_EN=0; the latch is chosen so a non-polling WAKE still wakes at
//! window end, while RDY-polling programs (wake_up.S:23-29) see the same
//! net wake time. RDY_FOR_WAKEUP readback itself IS windowed (below), so
//! polling programs observe the sourced 0-in-window value.
//!
//! Named deferred seams (traps or documented no-ops, never invented values):
//! TSENS without the host temperature seam traps TsensNoSeam — confirmed
//! sourced dead-end, no fallback implemented: the result register is
//! SENS+0x44 TSENS_RDY_OUT bit 30 (RO, default 0) + TSENS_OUT [29:22]
//! (sens_reg.h:344-356), control SAR_TSENS_CTRL +0x4c (sens_reg.h:396-450);
//! with no host temperature set the ClassicAdc seam leaves the register
//! untouched (adc.rs read_sens +0x44 arm, temp_raw None), so RDY=0 is the
//! not-ready state and there is no sourced ambient value to return. The
//! adc.rs +0x50 0x180 boot stub is SAR_I2C_CTRL (sens_reg.h:452-470), not
//! a temperature register on classic (S3's +0x50 TSENS layout differs), so
//! it is not a fallback source. The only honest source is the host seam
//! ClassicAdc::set_temperature_celsius (adc.rs:101-111).
//! DELAY/ADC/TSENS waits count 1 cycle = 1 RTC slow tick (the ULP timer's
//! clock domain, the same ticks SLEEP_CYCLES counts), suspending the slice
//! at bus-tick granularity — slow ticks overshooting a wait within the
//! resuming tick are not credited to the restart timer (model choice);
//! LOW_POWER_ST RDY_FOR_WAKEUP (bit 19 at +0xc0, R/0 default 0,
//! rtc_cntl_reg.h:1816-1822: "1 if RTC controller is ready to execute WAKE
//! instruction, 0 otherwise") is windowed in the shared compose (periph.rs
//! ClassicRtc::read, the single point HP MMIO and ULP RD_REG both read):
//! 0 while awake and for MIN_SLP_VAL slow ticks after sleep entry, 1 after
//! (ulp_instruction_set.rst:1149 + ulp.c:88-89 "time until wakeup is
//! allowed"). This matters because the first timer slice runs immediately
//! on the SLP_TIMER_EN rising edge, while HP is still awake: adc.S reads
//! RDY=0 there and takes its exit path (retry next period); with RDY
//! always 1 it WAKEs awake, the wake is dropped (sleep.rs ulp_wake
//! `!deep_sleep`), and its WR_REG then clears SLP_TIMER_EN — frozen
//! forever (docs/evidence/ulp-s31-probe/README.md §A). A slice is
//! tick-atomic, so slow ticks cannot advance inside a RDY poll loop
//! (wake_up.S:23-29 shape): when a slice re-executes the same
//! LOW_POWER_ST RD_REG while RDY=0 and MAIN_STATE_IN_IDLE=0 (a poll loop),
//! the slice suspends at that instruction (Delayed) until the window
//! opens instead of budget-trapping; a first read in a slice is never
//! suspended, so adc.S-shape single checks keep their exact exit path.
//! ADC/TSENS results are sampled at the opcode through their seams and land
//! after their sourced wait cycles (ADC cycles[23:8] — I_ADC sets 0, so
//! macro-generated code stays instantaneous — and TSENS wait_delay[15:2]),
//! suspended like DELAY (see Delayed state).
//! LOW_POWER_ST bit 27 (MAIN_STATE_IN_IDLE) is composed in periph.rs from
//! STATE0.SLEEP_EN: 1 while the chip runs normally, 0 in sleep modes (TRM
//! LOW_POWER_ST table; the classic rtc_cntl_reg.h names only RDY_FOR_WAKEUP
//! bit 19 at +0xc0, rtc_cntl_reg.h:1816-1822 — wake_up.S reads bit 27 by
//! number on ESP32).
//! Model choices where silicon behaviour is not in the cited headers: ULP
//! registers are 16 bit; ALU overflow is the unsigned 16-bit carry/borrow;
//! B (R0 < / >= imm) compares unsigned; the stage counter wraps in u32.
use crate::bus::SocBus;

// Opcodes (ulp.h:39-99). Opcode is bits [31:28] of every instruction.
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

// RTC_CNTL STATE0 (guest offset 0x18, rtc_cntl_reg.h:246,271,289).
const STATE0_SLP_TIMER_EN: u32 = 1 << 24;
const STATE0_WAKEUP_FORCE_EN: u32 = 1 << 21;
/// TIMER5 MIN_SLP_VAL is read in periph.rs ClassicRtc (guest +0x2c bits
/// [15:8], rtc_cntl_reg.h:416-421), where the RDY window deadline lives.
/// STATE0_WAKEUP_FORCE_EN set takes the immediate sleep.rs ulp_wake path;
/// clear takes the delayed latch on that same deadline.
// SENS block offsets (sens_reg.h:164-201,222-246) and SAR_MEAS controls
// (the ClassicAdc write_sens seam in adc.rs uses the same offsets/bits).
const SENS_SLEEP_CYCLES: u32 = 0x18; // S0..S4 at +4 each
const SENS_SAR_START_FORCE: u32 = 0x2c;
const SENS_ULP_CP_START_TOP: u32 = 1 << 9; // sens_reg.h:230-235 (with FORCE_START_TOP below)
const SENS_ULP_CP_FORCE_START_TOP: u32 = 1 << 8; // sens_reg.h:241-246
const SENS_ADC1_CTRL: u32 = 0x54;
const SENS_ADC2_CTRL: u32 = 0x94;
const SENS_TSENS_OUT: u32 = 0x44; // TSENS_RDY_OUT bit 30 + TSENS_OUT [29:22] (adc.rs seam)
/// RTC-IO channel -> GPIO pin, rtc_io_desc[0..17] order
/// (soc/esp32/rtc_io_periph.c:54-73; same order as adc.rs PADS). Test fixture
/// only: production composition lives in adc.rs `rtc_gpio_in_value` (PADS order).
#[cfg(test)]
const RTC_IO_PINS: [u8; 18] = [36, 37, 38, 39, 34, 35, 25, 26, 33, 32, 4, 0, 2, 15, 13, 12, 14, 27];
const ADC_START: u32 = 1 << 17;
const ADC_START_FORCE: u32 = 1 << 18;
const ADC_PAD_FORCE: u32 = 1 << 31;
/// Instructions executed per wake slice at most; a program that never halts
/// stops on this budget (named trap) instead of spinning the emulator.
const ULP_BUDGET: u32 = 16_384;

/// Why a slice stopped early. Stored in the FSM state, never panicked on:
/// every field below is guest-controlled and masked/validated first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UlpTrap {
    UnknownOpcode(u32),
    BadSubOpcode { opcode: u32, sub: u32 },
    BadCycleSel(u32),
    BadJumpType(u32),
    BadStageCmp(u32),
    PcOutOfRange(u32),
    MemoryOutOfRange(u32),
    BudgetExhausted,
    I2cBadSel(u32),
    I2cNoAck(u32),
    BadPeriphSel(u32),
    TsensNoSeam,
    AdcMux(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UlpState {
    /// SLP_TIMER_EN is 0: the timer cannot restart the program (I_END state).
    Disabled,
    /// Halted; counting RTC slow ticks toward SENS_SLEEP_CYCLES[cycle_sel].
    Waiting,
    /// Stopped on a trap; only a fresh SLP_TIMER_EN cycle (ulp_run) restarts.
    Trapped,
    /// Slice suspended inside DELAY (pc already past it); resumes from pc
    /// when the slow-tick wait expires, without a reset_run.
    Delayed,
}

/// ULP FSM state. Zero allocation: fixed registers, no queues.
pub struct Ulp {
    pub regs: [u16; 4],
    pub stage: u32,
    pc: u32,
    entry: u32,
    cycle_sel: u32,
    alu_zero: bool,
    alu_ovf: bool,
    pub state: UlpState,
    pub trap: Option<UlpTrap>,
    /// RTC slow ticks counted since the last halt (restart timer).
    timer_count: u64,
    last_slow: u64,
    timer_prev: bool,
    /// Level of (FORCE_START_TOP|START_TOP) at the last tick: SW start is
    /// rising-edge triggered, sampled at tick granularity like the timer.
    force_prev: bool,
    /// Slow ticks left in a suspended DELAY wait (Delayed state).
    delay_left: u64,
    /// (dreg, value) an ADC/TSENS opcode sampled now but must land only when
    /// its wait expires; applied on resume, cleared by reset_run.
    pending: Option<(usize, u16)>,
    /// Slow tick at which a FORCE_EN-clear WAKE latch must fire, counted
    /// as sleep-entry plus MIN_SLP_VAL (entry recorded in ClassicRtc,
    /// periph.rs). The latch survives reset_run (RTC-controller side) and
    /// is cleared when it fires or when the chip leaves deep sleep.
    wake_at: Option<u64>,
    /// PC of the first LOW_POWER_ST RD_REG this slice read while the RDY
    /// window was closed (RDY=0 and MAIN_STATE_IN_IDLE=0): re-executing
    /// that PC in the same slice means a poll loop, which suspends until
    /// the window opens (module doc). Cleared by reset_run and on suspend.
    rdy_poll_pc: Option<u32>,
    /// Previous tick's deep_sleep level (idle-gate edge + latch clearing).
    deep_prev: bool,
    /// Cached "a start source is live" (FORCE_START bits or SLP_TIMER_EN) for
    /// `ulp_tick`'s idle gate: refreshed by the bus write hook on SENS/STATE0
    /// writes (the only guest arming paths) and re-derived on every full tick.
    armed: bool,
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
            cycle_sel: 0,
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
            wake_at: None,
            rdy_poll_pc: None,
            deep_prev: false,
            armed: false,
            runs: 0,
        }
    }
}

impl Ulp {
    pub(crate) fn is_active(&self) -> bool {
        self.state != UlpState::Disabled || self.wake_at.is_some() || self.armed || self.force_prev || self.timer_prev
    }
    fn reset_run(&mut self, entry: u32) {
        // Each (re)start resets the FSM context; programs keep state in RTC
        // slow memory (the pulse_cnt/adc examples reload everything with LD).
        self.regs = [0; 4];
        self.stage = 0;
        self.pc = entry;
        self.entry = entry;
        self.cycle_sel = 0;
        self.alu_zero = false;
        self.alu_ovf = false;
        self.trap = None;
        self.timer_count = 0;
        self.delay_left = 0;
        self.pending = None;
        self.rdy_poll_pc = None;
        self.state = UlpState::Waiting;
    }

    /// ALU reg/imm ops (ulp.h ALU_SEL_*). Sets the zero/overflow flags the
    /// BX_ZERO/BX_OVF jump types test. None = unknown sel (trap at call site).
    fn alu(&mut self, sel: u32, a: u32, b: u32) -> Option<u16> {
        let (result, ovf) = match sel {
            0 => (a.wrapping_add(b), a + b > 0xffff), // ADD
            1 => (a.wrapping_sub(b), a < b),          // SUB (borrow)
            2 => (a & b, false),                      // AND
            3 => (a | b, false),                      // OR
            4 => (a, false),                          // MOV: b ignored (reg form: treg; imm form: sreg=0)
            5 => (a << b.min(31), false),             // LSH, amount masked by the min, result masked below
            6 => (a >> b.min(31), false),             // RSH
            _ => return None,
        };
        // Shifts of a 16-bit value by >=16 fall out of the mask; amounts are
        // clamped at 31 above so no shift panics on guest values.
        let result = (result & 0xffff) as u16;
        self.alu_zero = result == 0;
        self.alu_ovf = ovf;
        Some(result)
    }
}

impl SocBus {
    fn ulp_sens_read(&mut self, off: u32) -> u32 {
        self.periph.adc.read_sens(off)
    }

    fn ulp_state0(&mut self) -> u32 {
        // Guest RTC_CNTL offset 0x18; ClassicRtc applies its offset remap.
        esp_periph::Device::read(&mut self.periph.rtc, 0x18)
    }

    /// RD_REG/WR_REG backing access by periph_sel (ulp.h:43-46,119-125):
    /// 0 RTC_CNTL, 1 RTC_IO (ClassicAdc rtc_io storage), 2 SENS (ClassicAdc),
    /// 3 RTC_I2C (periph.rs RegRam at 0x3ff48c00, rtc_i2c_reg.h offsets).
    /// The field is 2 bits wide, so None is defensive only (BadPeriphSel).
    /// Live RTC_GPIO_IN_NEXT value (rtc_io_reg.h:83-89): bit 14+channel for
    /// each RTC-IO channel whose pad reads high — host/board drive from the
    /// ClassicGpio input bitmask (sleep.rs ext0_wake precedent, sleep.rs:93),
    /// or the RTC_GPIO_OUT level for ENABLED channels (adc.rs compose doc).
    /// No input-enable gate, matching rtcio_ll_get_level (rtc_io_ll.h:130-133).
    /// Shared compose lives in adc.rs (`rtc_gpio_in_value`, PADS order) so the
    /// main-CPU MMIO read in periph.rs sees the identical value.
    fn ulp_rtc_gpio_in(&self) -> u32 {
        crate::adc::rtc_gpio_in_value(self.periph.gpio.gpio.input, &self.periph.adc.rtc_io)
    }

    fn ulp_reg_read(&mut self, sel: u32, off: u32) -> Option<u32> {
        match sel {
            0 => Some(esp_periph::Device::read(&mut self.periph.rtc, off)),
            // RTC_GPIO_IN (+0x24) is RO live pad state, not storage (see doc).
            1 if off == crate::adc::RTC_GPIO_IN_OFF => {
                // Reading IN also latches STATUS edges (adc.rs sync doc).
                self.periph.adc.rtc_gpio_sync_status(self.periph.gpio.gpio.input);
                Some(self.ulp_rtc_gpio_in())
            }
            // RTC_GPIO_STATUS (+0x18, TRM v5.9 Reg 6.41): sync the latch
            // against the pads before reading storage, as on MMIO.
            1 if off == crate::adc::RTC_GPIO_STATUS_OFF => {
                self.periph.adc.rtc_gpio_sync_status(self.periph.gpio.gpio.input);
                Some(self.periph.adc.rtc_io.read(off))
            }
            1 => Some(self.periph.adc.rtc_io.read(off)),
            2 => Some(self.periph.adc.read_sens(off)),
            3 => Some(self.periph.rtc_i2c.read(off)),
            _ => None,
        }
    }

    fn ulp_reg_write(&mut self, sel: u32, off: u32, v: u32) -> bool {
        match sel {
            0 => { esp_periph::Device::write(&mut self.periph.rtc, off, v); }
            // adc.rs `rtc_io_write`: same OUT/ENABLE W1TS/W1TC folding as the
            // MMIO intercept, so a ULP WR_REG set/clear reflects into IN_NEXT.
            1 => self.periph.adc.rtc_io_write(off, v),
            2 => self.periph.adc.write_sens(off, v),
            3 => self.periph.rtc_i2c.write(off, v),
            _ => return false,
        }
        true
    }

    /// I2C opcode transaction (ulp.h i2c struct [7:0] sub_addr, [15:8] data,
    /// [18:16] low_bits, [21:19] high_bits, [25:22] i2c_sel, [27] rw;
    /// I_I2C_READ/WRITE at ulp.h:1012,1019). The 7-bit slave address is the
    /// SENS_I2C_SLAVE_ADDRx field x=i2c_sel (sens_reg.h:310-394: ADDR pairs in
    /// +0x3c/+0x40/+0x44/+0x48, even sel at [21:11], odd at [10:0]). A write
    /// sends sub_addr then data masked to [high:low]; a read sends sub_addr,
    /// restarts, and clocks one byte into R0 (ulp.h I_I2C_RW docs).
    /// Seam choice: rtc_i2c_reg.h's preamble says the ULP uses the RTC_I2C
    /// controller for these instructions, and rtc_io_reg.h:0xc4
    /// RTC_IO_SAR_I2C_IO_REG selects its pins (SDA_SEL[31:30]: 0 = TOUCH_PAD1
    /// GPIO0, 1 = TOUCH_PAD3 GPIO15; SCL_SEL[29:28]: 0 = TOUCH_PAD0 GPIO4,
    /// 1 = TOUCH_PAD2 GPIO2 — touch-pad order per adc.rs TOUCH_PINS). The
    /// transaction runs on the attached-device seam — I2C0 if a device is
    /// attached at the address, else I2C1 — with that controller's pins set
    /// to the selected pair, by programming its classic CMD list
    /// (hal/esp32 i2c_ll.h: op RSTART 0/WRITE 1/READ 2/STOP 3/END 4 in bits
    /// [13:11], byte_num [7:0], ack_en [8], ack_val [10]; esp-periph runs
    /// classic lists synchronously and ACKs only unpinned devices or ones
    /// pinned to the controller's current pair). Atomic at tick granularity:
    /// no SCL/SDA toggle sequence is observable mid-transaction. No ACK
    /// traps by name. On success SENS_I2C_DONE/RDATA (+0x48 bits 30/[29:22])
    /// latch, and RTC_I2C_DATA (+0x1c) on a read.
    fn ulp_i2c(&mut self, sel: u32, sub: u32, data: u32, low: u32, high: u32, rw: u32) -> Result<Option<u8>, UlpTrap> {
        if sel > 7 {
            return Err(UlpTrap::I2cBadSel(sel));
        }
        if rw == 1 && high < low {
            return Err(UlpTrap::BadSubOpcode { opcode: OP_I2C, sub: (high << 3) | low });
        }
        let word = self.ulp_sens_read(0x3c + (sel / 2) * 4);
        let addr = if sel.is_multiple_of(2) { (word >> 11) & 0x7ff } else { word & 0x7ff };
        if addr > 0x7f {
            return Err(UlpTrap::I2cNoAck(addr));
        }
        let bus = if self.periph.i2c[0].has_device(addr as u8) {
            0
        } else if self.periph.i2c[1].has_device(addr as u8) {
            1
        } else {
            return Err(UlpTrap::I2cNoAck(addr));
        };
        // RTC_IO_SAR_I2C_IO_REG (+0xc4): only value 1 selects the second pad
        // pair; 2/3 are undefined in the header and take the 0 pair.
        let sar_i2c_io = self.periph.adc.rtc_io.read(0xc4);
        let sda = if (sar_i2c_io >> 30) & 3 == 1 { 15 } else { 0 };
        let scl = if (sar_i2c_io >> 28) & 3 == 1 { 2 } else { 4 };
        let wire = ((addr as u8) << 1) | u8::try_from(rw).unwrap_or(0);
        let field_mask = if high >= low { (0xffu32 >> (7 - (high - low))) << low } else { 0 };
        let (tx, cmds): (&[u8], &[u32]) = if rw == 1 {
            (&[wire, sub as u8, (data & field_mask) as u8],
             &[0, (1 << 11) | (1 << 8) | 3, 3 << 11]) // RSTART, WRITE 3 ack_check, STOP
        } else {
            (&[wire & !1, sub as u8, wire],
             &[0, (1 << 11) | (1 << 8) | 2, 0, (1 << 11) | (1 << 8) | 1, (2 << 11) | (1 << 10) | 1, 3 << 11])
             // (leading 0 = RSTART of the write phase)
             // WRITE 2 ack_check, RSTART, WRITE 1 ack_check, READ 1 ack_val=1, STOP
        };
        let byte = {
            let i2c = &mut self.periph.i2c[bus];
            i2c.set_pins(Some((sda, scl)));
            i2c.write(0x18, (1 << 13) | (1 << 12)); // FIFO_CONF: TX/RX FIFO reset
            for &b in tx {
                i2c.write(0x1c, u32::from(b));
            }
            for (i, c) in cmds.iter().enumerate() {
                i2c.write(0x58 + 4 * i as u32, *c);
            }
            i2c.write(0x58 + 4 * cmds.len() as u32, 4 << 11); // END terminator slot
            let ctr = i2c.read(0x04);
            i2c.write(0x04, ctr | (1 << 4) | (1 << 5)); // MS_MODE | TRANS_START
            if i2c.int_raw & esp_periph::i2c::INT_NACK != 0 || i2c.int_raw & esp_periph::i2c::INT_TRANS_COMPLETE == 0 {
                return Err(UlpTrap::I2cNoAck(addr));
            }
            if rw == 0 { i2c.read(0x1c) as u8 } else { 0 } // RX FIFO DATA
        };
        if rw == 0 {
            self.periph.rtc_i2c.write(0x1c, u32::from(byte));
        }
        let old = self.periph.adc.read_sens(0x48);
        let mut done = (old & !((0xff << 22) | (1 << 30))) | (1 << 30);
        if rw == 0 {
            done |= u32::from(byte) << 22;
        }
        self.periph.adc.write_sens(0x48, done);
        Ok((rw == 0).then_some(byte))
    }

    fn ulp_trap(&mut self, trap: UlpTrap) {
        self.ulp.trap = Some(trap);
        self.ulp.state = UlpState::Trapped;
    }

    /// Bus tick hook (bus.rs tick): advance the restart timer by the RTC
    /// slow ticks accumulated since the last tick, and run the program on
    /// timer start (SLP_TIMER_EN rising edge), software force start
    /// (SENS_ULP_CP_FORCE_START_TOP|START_TOP rising edge, sens_reg.h:230-246:
    /// START_TOP starts the coprocessor only while FORCE_START_TOP selects SW
    /// over the timer), or restart expiry. Runs while the main cores are
    /// asleep as well as awake — that is the ULP's job.
    /// Re-derive the idle-gate cache from the live start registers (bus write
    /// hook on SENS/STATE0 writes; guest MMIO is the only arming path while the
    /// FSM is Disabled — a running program's own WR_REG writes land while the
    /// gate is open on state).
    pub(crate) fn ulp_refresh_armed(&mut self) {
        let force = self.ulp_sens_read(SENS_SAR_START_FORCE);
        let force_now = force & (SENS_ULP_CP_FORCE_START_TOP | SENS_ULP_CP_START_TOP)
            == SENS_ULP_CP_FORCE_START_TOP | SENS_ULP_CP_START_TOP;
        self.ulp.armed = force_now || self.ulp_state0() & STATE0_SLP_TIMER_EN != 0;
    }

    pub(crate) fn ulp_tick(&mut self) {
        // Zero-cost while the ULP was never armed: Disabled, no wake latch due,
        // no live start source (cached, refreshed on SENS/STATE0 writes), and
        // no deep-sleep entry edge to bookkeep this tick.
        if self.ulp.state == UlpState::Disabled && self.ulp.wake_at.is_none() && !self.ulp.armed && !self.ulp.force_prev && !self.ulp.timer_prev && self.deep_sleep == self.ulp.deep_prev { return; }
        let slow = self.periph.rtc.0.slow_ticks;
        let delta = slow.saturating_sub(self.ulp.last_slow);
        self.ulp.last_slow = slow;
        // FORCE_EN-clear WAKE latch bookkeeping (module doc): the sleep
        // entry tick itself is recorded in ClassicRtc at the SLEEP_EN edge
        // (periph.rs); here drop any latch when the chip is awake (woken by
        // another source) and fire a due latch before any slice.
        if !self.deep_sleep {
            self.ulp.wake_at = None;
        }
        self.ulp.deep_prev = self.deep_sleep;
        if let Some(at) = self.ulp.wake_at {
            if slow >= at {
                self.ulp.wake_at = None;
                self.ulp_wake_when_ready();
            }
        }
        let start_force = self.ulp_sens_read(SENS_SAR_START_FORCE);
        let force_now = start_force & (SENS_ULP_CP_FORCE_START_TOP | SENS_ULP_CP_START_TOP)
            == SENS_ULP_CP_FORCE_START_TOP | SENS_ULP_CP_START_TOP;
        let force_edge = force_now && !self.ulp.force_prev;
        self.ulp.force_prev = force_now;
        let slp_en = self.ulp_state0() & STATE0_SLP_TIMER_EN != 0;
        self.ulp.armed = force_now || slp_en;
        if force_edge {
            // SW start: same PC_INIT latch and fresh FSM context as a timer
            // (re)start (reset_run), independent of SLP_TIMER_EN.
            self.ulp.timer_prev = slp_en;
            let entry = (start_force >> 11) & 0x7ff;
            self.ulp.reset_run(entry);
            self.ulp_run_slice();
            return;
        }
        if self.ulp.state == UlpState::Delayed {
            // A suspended slice resumes on wait expiry whatever SLP_TIMER_EN
            // is — a SW force-started program (Item 3) may never set it.
            self.ulp.delay_left = self.ulp.delay_left.saturating_sub(delta);
            if self.ulp.delay_left == 0 {
                // Resume the same slice from pc (no reset_run); overshoot
                // ticks in this bus tick are not credited to the restart timer.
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
            // ulp_run() sequence completed (ulp.c): latch PC_INIT and run now.
            self.ulp.timer_prev = true;
            let entry = (self.ulp_sens_read(SENS_SAR_START_FORCE) >> 11) & 0x7ff;
            self.ulp.reset_run(entry);
            self.ulp_run_slice();
            return;
        }
        if self.ulp.state == UlpState::Waiting {
            self.ulp.timer_count = self.ulp.timer_count.saturating_add(delta);
            let cycles = u64::from(self.ulp_sens_read(SENS_SLEEP_CYCLES + 4 * self.ulp.cycle_sel));
            if self.ulp.timer_count >= cycles {
                let entry = self.ulp.entry;
                self.ulp.reset_run(entry);
                self.ulp_run_slice();
            }
        }
    }

    /// END/wakeup=1 (I_WAKE, ulp.h): FORCE_EN set wakes deep sleep
    /// immediately via sleep.rs ulp_wake (WAKEUP_ENA-gated there). Clear:
    /// wake only once MIN_SLP_VAL slow ticks have elapsed since sleep
    /// entry — immediately if already elapsed, else latched for ulp_tick
    /// (module doc cites). Awake (not deep sleep) keeps the no-op path.
    fn ulp_wake_op(&mut self) {
        if !self.deep_sleep || self.ulp_state0() & STATE0_WAKEUP_FORCE_EN != 0 {
            self.ulp_wake();
            return;
        }
        // Same deadline RDY_FOR_WAKEUP windows from (ClassicRtc: entry tick
        // at the SLEEP_EN edge plus TIMER5 MIN_SLP_VAL) — one origin.
        let deadline = self.periph.rtc.rdy_ready_at();
        if self.periph.rtc.0.slow_ticks >= deadline {
            self.ulp_wake_when_ready();
        } else {
            self.ulp.wake_at = Some(deadline);
        }
    }

    fn ulp_halt(&mut self) {
        // HALT (and END wake=0): stop this slice; the timer restarts the
        // program from the entry point after SLEEP_CYCLES[cycle_sel] slow
        // ticks (ulp.h I_HALT/I_SLEEP_CYCLE_SEL docs). If the program already
        // cleared SLP_TIMER_EN (I_END via WR_REG), the next tick disables.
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
                    // dreg[1:0] sreg[3:2] offset[20:10] (ulp.h ld)
                    let addr = u32::from(self.ulp.regs[f(2, 2) as usize]) + f(10, 11);
                    if addr >= words {
                        self.ulp_trap(UlpTrap::MemoryOutOfRange(addr));
                        return;
                    }
                    let at = addr as usize * 4;
                    let word = u32::from_le_bytes(self.rtc_slow[at..at + 4].try_into().unwrap());
                    let d = f(0, 2) as usize;
                    self.ulp.regs[d] = (word & 0xffff) as u16;
                }
                OP_ST => {
                    // dreg[1:0] sreg[3:2] offset[20:10] sub[27:25]=4 (ulp.h st)
                    if f(25, 3) != 4 {
                        self.ulp_trap(UlpTrap::BadSubOpcode { opcode, sub: f(25, 3) });
                        return;
                    }
                    let s = f(2, 2) as usize;
                    let addr = u32::from(self.ulp.regs[s]) + f(10, 11);
                    if addr >= words {
                        self.ulp_trap(UlpTrap::MemoryOutOfRange(addr));
                        return;
                    }
                    let d = f(0, 2) as usize;
                    // ulp.h I_ST: {PC[10:0]<<21, 3'b0, sreg<<16, reg_val[15:0]}
                    let word = (pc << 21) | ((s as u32) << 16) | u32::from(self.ulp.regs[d]);
                    let at = addr as usize * 4;
                    self.rtc_slow[at..at + 4].copy_from_slice(&word.to_le_bytes());
                    self.written(0x5000_0000 + addr * 4, 4);
                }
                OP_ALU => {
                    let sub = f(25, 3);
                    let sel = f(21, 4);
                    match sub {
                        0 => {
                            // alu_reg: dreg sreg treg sel (ulp.h); MOV takes sreg.
                            let (d, s, t) = (f(0, 2) as usize, f(2, 2) as usize, f(4, 2) as usize);
                            let Some(v) = self.ulp.alu(sel, u32::from(self.ulp.regs[s]), u32::from(self.ulp.regs[t])) else {
                                self.ulp_trap(UlpTrap::BadSubOpcode { opcode, sub: sel });
                                return;
                            };
                            self.ulp.regs[d] = v;
                        }
                        1 => {
                            // alu_imm: dreg sreg imm[19:4] sel (ulp.h); MOVI takes imm.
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
                            // alu_reg_s: stage counter op with imm[11:4] (ulp.h)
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
                    let sub = f(25, 3);
                    let taken_target: Option<u32> = match sub {
                        0 => {
                            // bx: dreg addr[12:2] reg[21] type[24:22] (ulp.h)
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
                        1 => {
                            // b: imm[15:0] cmp[16] offset[23:17] sign[24] (ulp.h); R0 vs imm.
                            let go = if f(16, 1) == 0 {
                                u32::from(self.ulp.regs[0]) < f(0, 16)
                            } else {
                                u32::from(self.ulp.regs[0]) >= f(0, 16)
                            };
                            go.then(|| {
                                let off = f(17, 7) as i32;
                                (pc as i32 + if f(24, 1) == 1 { -off } else { off }) as u32
                            })
                        }
                        2 => {
                            // bs: imm[7:0] cmp[16:15] offset sign (ulp.h); stage vs imm.
                            let cmp = f(15, 2);
                            let imm = f(0, 8);
                            let go = match cmp {
                                0 => self.ulp.stage < imm,
                                1 => self.ulp.stage >= imm,
                                2 => self.ulp.stage <= imm,
                                _ => {
                                    self.ulp_trap(UlpTrap::BadStageCmp(cmp));
                                    return;
                                }
                            };
                            go.then(|| {
                                let off = f(17, 7) as i32;
                                (pc as i32 + if f(24, 1) == 1 { -off } else { off }) as u32
                            })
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
                    let sub = f(25, 3);
                    match sub {
                        0 => {
                            // end/wake: wakeup bit 0 (ulp.h I_WAKE). WAKE does not
                            // stop the program (examples follow it with HALT);
                            // FORCE_EN-clear deep-sleep wakes latch (ulp_wake_op).
                            if f(0, 1) == 1 {
                                self.ulp_wake_op();
                            } else {
                                self.ulp_halt();
                                return;
                            }
                        }
                        1 => {
                            // sleep: cycle_sel[3:0] (ulp.h I_SLEEP_CYCLE_SEL).
                            // Selects the restart interval; execution continues
                            // until HALT (ulp.h docs), it does not stop here.
                            let sel = f(0, 4);
                            if sel > 4 {
                                self.ulp_trap(UlpTrap::BadCycleSel(sel));
                                return;
                            }
                            self.ulp.cycle_sel = sel;
                        }
                        _ => {
                            self.ulp_trap(UlpTrap::BadSubOpcode { opcode, sub });
                            return;
                        }
                    }
                }
                OP_HALT => {
                    self.ulp_halt();
                    return;
                }
                OP_DELAY => {
                    // cycles[15:0] (ulp.h delay struct): suspend the slice for
                    // that many slow ticks (1 cycle = 1 slow tick, the model
                    // choice in the module doc); DELAY 0 falls through.
                    let n = u64::from(f(0, 16));
                    if n > 0 {
                        self.ulp.delay_left = n;
                        self.ulp.state = UlpState::Delayed;
                        return;
                    }
                }
                OP_WR_REG | OP_RD_REG => {
                    // wr_reg/rd_reg: addr[7:0] periph_sel[9:8] data[17:10]
                    // low[22:18] high[27:23] (ulp.h). addr is the word index
                    // within the peripheral block (reg/4, I_WR_REG macro).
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
                        // RDY poll-loop suspension (module doc): a slice is
                        // tick-atomic, so slow ticks cannot advance inside a
                        // LOW_POWER_ST (sel 0, +0xc0) poll loop while the RDY
                        // window is closed (bit 19 RDY=0, bit 27
                        // MAIN_STATE_IN_IDLE=0). First such read in a slice
                        // passes through (adc.S single-check exit path);
                        // re-executing the same PC means the guest is polling
                        // (wake_up.S shape) — suspend at this instruction
                        // until the window opens and re-execute the read.
                        if sel == 0 && off == 0xc0 && v & (1 << 19) == 0 && v & (1 << 27) == 0 {
                            match self.ulp.rdy_poll_pc {
                                Some(p) if p == pc => {
                                    self.ulp.pc = pc;
                                    self.ulp.rdy_poll_pc = None;
                                    self.ulp.delay_left = self.periph.rtc.ticks_until_rdy().max(1);
                                    self.ulp.state = UlpState::Delayed;
                                    return;
                                }
                                None => self.ulp.rdy_poll_pc = Some(pc),
                                Some(_) => {}
                            }
                        }
                        // R0 = reg[high:low] (ulp.h I_RD_REG)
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
                    // adc: dreg mux[5:2] sar_sel[6] (ulp.h I_ADC: mux = pad_idx+1).
                    // Driven through the ClassicAdc SENS seam (adc.rs sample path):
                    // START_FORCE|PAD_FORCE write, then START, then read DONE|data.
                    let mux = f(2, 4);
                    let Some(channel) = mux.checked_sub(1).filter(|c| *c < 8) else {
                        self.ulp_trap(UlpTrap::AdcMux(mux));
                        return;
                    };
                    let off = if f(6, 1) == 0 { SENS_ADC1_CTRL } else { SENS_ADC2_CTRL };
                    let base = ADC_PAD_FORCE | ADC_START_FORCE | (1 << (19 + channel));
                    self.periph.adc.write_sens(off, base);
                    self.periph.adc.write_sens(off, base | ADC_START);
                    let v = self.periph.adc.read_sens(off);
                    let d = f(0, 2) as usize;
                    let value = (v & 0x0fff) as u16;
                    // cycles[23:8] "cycles used for measurement" (ulp.h adc
                    // struct); I_ADC always encodes 0, so macro code lands
                    // instantly. A nonzero operand suspends the slice like
                    // DELAY and the sampled result lands on resume.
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
                    // tsens: dreg wait_delay[15:2] (ulp.h I_TSENS). The result is
                    // the ClassicAdc temperature seam raw8 (SENS+0x44 [29:22],
                    // RDY bit 30, sens_reg.h:344-356); without a host-set
                    // temperature RDY stays 0 and there is no sourced value
                    // to return (module doc), so the slice traps by name.
                    let v = self.periph.adc.read_sens(SENS_TSENS_OUT);
                    if v & (1 << 30) == 0 {
                        self.ulp_trap(UlpTrap::TsensNoSeam);
                        return;
                    }
                    let d = f(0, 2) as usize;
                    let value = ((v >> 22) & 0xff) as u16;
                    // wait_delay[15:2]: "Cycles to wait after measurement is
                    // done" (ulp.h I_TSENS, 1..16383 for resolution). The seam
                    // value is sampled now and lands after that many slow
                    // ticks, suspending the slice like DELAY.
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
                    match self.ulp_i2c(f(22, 4), f(0, 8), f(8, 8), f(16, 3), f(19, 3), f(27, 1)) {
                        Err(t) => {
                            self.ulp_trap(t);
                            return;
                        }
                        Ok(Some(b)) => self.ulp.regs[0] = u16::from(b),
                        Ok(None) => {}
                    }
                }
                other => {
                    self.ulp_trap(UlpTrap::UnknownOpcode(other));
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emu_core::Bus as _;

    // Hand encoders from the ulp.h union layouts cited in the module doc:
    // opcode [31:28]; alu_imm sel[24:21] sub=1[27:25] imm[19:4] dreg[1:0];
    // b imm[15:0] cmp[16] offset[23:17] sign[24] sub=1; ld/st offset[20:10];
    // rd/wr_reg addr[7:0] sel[9:8] data[17:10] low[22:18] high[27:23];
    // adc dreg mux[5:2] sar_sel[6]; tsens dreg wait[15:2];
    // end wakeup[0] sub[27:25]; sleep cycle_sel[3:0] sub=1.
    fn movi(d: u32, imm: u32) -> u32 {
        (7 << 28) | (1 << 25) | (4 << 21) | ((imm & 0xffff) << 4) | d
    }
    fn addi(d: u32, s: u32, imm: u32) -> u32 {
        (7 << 28) | (1 << 25) | ((imm & 0xffff) << 4) | (s << 2) | d
    }
    fn bl(off_from_insn: i32, imm: u32) -> u32 {
        // I_BL: R0 < imm -> pc + off_from_insn (sign bit 1 = negative).
        let sign = u32::from(off_from_insn < 0);
        let off = off_from_insn.unsigned_abs();
        (8 << 28) | (1 << 25) | (sign << 24) | (off << 17) | (imm & 0xffff)
    }
    fn ld(d: u32, s: u32, off: u32) -> u32 {
        (13 << 28) | ((off & 0x7ff) << 10) | (s << 2) | d
    }
    fn st(d: u32, s: u32, off: u32) -> u32 {
        (6 << 28) | (4 << 25) | ((off & 0x7ff) << 10) | (s << 2) | d
    }
    fn wake() -> u32 {
        (9 << 28) | 1
    }
    fn sleep_sel(sel: u32) -> u32 {
        (9 << 28) | (1 << 25) | (sel & 0xf)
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
    fn delay(cycles: u32) -> u32 {
        (4 << 28) | (cycles & 0xffff)
    }
    fn sub_reg(d: u32, s: u32, t: u32) -> u32 {
        // alu_reg sel=1 (SUB): sub[27:25]=0 sel[24:21] treg[5:4] sreg[3:2] dreg[1:0]
        (7 << 28) | (1 << 21) | (t << 4) | (s << 2) | d
    }
    fn or_reg(d: u32, s: u32, t: u32) -> u32 {
        // alu_reg sel=3 (OR), same layout as sub_reg.
        (7 << 28) | (3 << 21) | (t << 4) | (s << 2) | d
    }
    fn bx_ovf(target: u32) -> u32 {
        // bx type=2 (OVF), reg=0: sub[27:25]=0 type[24:22]=2 addr[12:2]
        (8 << 28) | (2 << 22) | ((target & 0x7ff) << 2)
    }
    fn i2c_op(sub: u32, data: u32, low: u32, high: u32, sel: u32, rw: u32) -> u32 {
        // ulp.h i2c: sub[7:0] data[15:8] low[18:16] high[21:19] sel[25:22] rw[27]
        (3 << 28) | (rw << 27) | (sel << 22) | (high << 19) | (low << 16) | ((data & 0xff) << 8) | (sub & 0xff)
    }

    const MARKER_WORD: u32 = 200;

    fn load(b: &mut SocBus, prog: &[u32]) {
        for (i, w) in prog.iter().enumerate() {
            b.write32(0x5000_0000 + 4 * i as u32, *w).unwrap();
        }
    }

    /// Mirror the ulp_run() register sequence (ulp.c ESP32 branch): PC_INIT
    /// into SENS_SAR_START_FORCE bits [21:11] via REG_SET_FIELD (the same
    /// word holds ADC width bits, so a full-word write would clobber them),
    /// then SLP_TIMER_EN in STATE0.
    fn ulp_enable(b: &mut SocBus, entry: u32) {
        let cur = b.read32(0x3ff4_882c).unwrap();
        b.write32(0x3ff4_882c, (cur & !(0x7ff << 11)) | (entry << 11)).unwrap();
        let cur = b.read32(0x3ff4_8018).unwrap();
        b.write32(0x3ff4_8018, cur | (1 << 24)).unwrap();
    }

    fn marker(b: &mut SocBus) -> u32 {
        b.read32(0x5000_0000 + MARKER_WORD * 4).unwrap() & 0xffff
    }

    fn counting_prog() -> [u32; 7] {
        // r3 = marker addr; r0 = 0; loop: r0++; while r0 < 3 loop at pc2
        // (offset = 2 - 3 = -1); store r0; WAKE; HALT.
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
        let mut b = SocBus::new(0, [0; 6]);
        load(&mut b, &counting_prog());
        b.write32(0x3ff4_8818, 10_000).unwrap(); // SENS_SLEEP_CYCLES_S0
        ulp_enable(&mut b, 0);
        b.tick(1);
        assert_eq!(marker(&mut b), 3, "loop counted to 3 and ST stored it");
        assert_eq!(b.ulp.runs, 1);
        assert_eq!(b.ulp.state, UlpState::Waiting);
        assert_eq!(b.ulp.trap, None);
    }

    #[test]
    fn sleep_cycles_restart_increments_marker() {
        // Each run: marker++ in RTC slow memory, select S0, halt. The timer
        // must restart it after SLEEP_CYCLES_S0 slow ticks, not before.
        let prog = [
            movi(3, MARKER_WORD),
            ld(0, 3, 0),
            addi(0, 0, 1),
            st(0, 3, 0),
            sleep_sel(0),
            halt(),
        ];
        let mut b = SocBus::new(4 << 20, [0; 6]);
        load(&mut b, &prog);
        b.write32(0x3ff4_8818, 5).unwrap(); // SENS_SLEEP_CYCLES_S0 = 5
        ulp_enable(&mut b, 0);
        b.tick(1);
        assert_eq!(marker(&mut b), 1);
        let slow_at_halt = b.periph.rtc.0.slow_ticks;
        for _ in 0..10_000 {
            b.tick(1);
            if marker(&mut b) == 2 {
                break;
            }
        }
        assert_eq!(marker(&mut b), 2, "restarted by the sleep-cycle timer");
        assert_eq!(b.ulp.runs, 2);
        assert!(
            b.periph.rtc.0.slow_ticks - slow_at_halt >= 5,
            "restart not before 5 slow ticks elapsed"
        );
    }

    #[test]
    fn clearing_slp_timer_en_stops_restarts() {
        // I_END-equivalent: with SLP_TIMER_EN clear the timer never restarts.
        let prog = [movi(3, MARKER_WORD), ld(0, 3, 0), addi(0, 0, 1), st(0, 3, 0), halt()];
        let mut b = SocBus::new(0, [0; 6]);
        load(&mut b, &prog);
        b.write32(0x3ff4_8818, 1).unwrap();
        ulp_enable(&mut b, 0);
        b.tick(1);
        assert_eq!(marker(&mut b), 1);
        b.write32(0x3ff4_8018, 0).unwrap(); // clear SLP_TIMER_EN
        for _ in 0..100 {
            b.tick(1);
        }
        assert_eq!(marker(&mut b), 1, "no restart while the timer is disabled");
        assert_eq!(b.ulp.state, UlpState::Disabled);
        assert_eq!(b.ulp.runs, 1);
    }

    #[test]
    fn force_start_top_starts_program_without_timer() {
        // SENS_ULP_CP_FORCE_START_TOP|START_TOP (sens +0x2c bits 8/9) with
        // SLP_TIMER_EN clear: SW start at PC_INIT, edge-triggered, so a held
        // level does not retrigger and a re-asserted edge runs it again.
        let prog = [movi(3, MARKER_WORD), ld(0, 3, 0), addi(0, 0, 1), st(0, 3, 0), halt()];
        let mut b = SocBus::new(0, [0; 6]);
        load(&mut b, &prog);
        let force = (1 << 8) | (1 << 9);
        b.write32(0x3ff4_882c, force).unwrap(); // PC_INIT = 0 in the same word
        b.tick(1);
        assert_eq!(marker(&mut b), 1, "SW start ran the program");
        assert_eq!(b.ulp.runs, 1);
        assert_eq!(b.ulp.trap, None);
        for _ in 0..10 {
            b.tick(1);
        }
        assert_eq!(b.ulp.runs, 1, "held START_TOP level does not retrigger");
        assert_eq!(marker(&mut b), 1);
        b.write32(0x3ff4_882c, 1 << 8).unwrap(); // drop START_TOP, FORCE stays
        b.tick(1);
        b.write32(0x3ff4_882c, force).unwrap();
        b.tick(1);
        assert_eq!(b.ulp.runs, 2, "re-asserted edge starts again");
        assert_eq!(marker(&mut b), 2);
    }

    #[test]
    fn sw_started_delay_resumes_with_timer_disabled() {
        // FORCE_START_TOP start never sets SLP_TIMER_EN; a DELAY inside such
        // a program must still suspend and resume, not be discarded as
        // Disabled on the next tick.
        let prog = [movi(0, 66), delay(3), movi(3, MARKER_WORD), st(0, 3, 0), halt()];
        let mut b = SocBus::new(0, [0; 6]);
        load(&mut b, &prog);
        b.write32(0x3ff4_882c, (1 << 8) | (1 << 9)).unwrap();
        b.tick(1);
        assert_eq!(b.ulp.state, UlpState::Delayed);
        assert_eq!(marker(&mut b), 0);
        for _ in 0..100_000 {
            b.tick(1);
            if marker(&mut b) != 0 {
                break;
            }
        }
        assert_eq!(marker(&mut b), 66, "DELAY resumed and stored with SLP_TIMER_EN clear");
        assert_eq!(b.ulp.trap, None);
    }

    #[test]
    fn start_top_without_force_start_top_does_not_start() {
        // sens_reg.h:230-235: START_TOP is active only when FORCE_START_TOP=1.
        let mut b = SocBus::new(0, [0; 6]);
        load(&mut b, &counting_prog());
        b.write32(0x3ff4_882c, 1 << 9).unwrap();
        b.tick(1);
        assert_eq!(b.ulp.runs, 0);
        assert_eq!(marker(&mut b), 0);
    }

    #[test]
    fn wake_from_deep_sleep_latches_ulp_cause() {
        let mut b = SocBus::new(4 << 20, [0; 6]);
        load(&mut b, &counting_prog());
        b.write32(0x3ff4_8818, 10_000).unwrap(); // SENS_SLEEP_CYCLES_S0
        // WAKEUP_ENA: ULP source (bit 9 of the bitmap -> overall bit 11+9).
        b.write32(0x3ff4_8038, 1 << (11 + 9)).unwrap();
        // PC_INIT = 0, then STATE0 with SLP_TIMER_EN + ULP_CP_WAKEUP_FORCE_EN.
        b.write32(0x3ff4_882c, 0).unwrap();
        b.write32(0x3ff4_8018, (1 << 24) | (1 << 21)).unwrap();
        // Deep sleep: DG_WRAP_PD_EN (0x84 bit 31), then SLEEP_EN with the
        // ULP bits kept set, exactly as firmware configures before sleeping.
        b.write32(0x3ff4_8084, 1 << 31).unwrap();
        b.write32(0x3ff4_8018, (1 << 31) | (1 << 24) | (1 << 21)).unwrap();
        assert!(b.deep_sleep);
        assert!(!b.periph.rtc.0.sw_reset, "ULP has not run yet");
        b.tick(1);
        assert!(b.periph.rtc.0.sw_reset, "WAKE woke the chip from deep sleep");
        assert_eq!(b.periph.rtc.0.reset_cause, 5);
        assert_eq!(b.read32(0x3ff4_8038).unwrap() & 0x7ff, 1 << 9, "WAKEUP_CAUSE = ULP");
        assert_eq!(marker(&mut b), 3, "program ran (and stored) before waking");
    }

    #[test]
    fn wake_with_force_en_clear_delays_until_min_slp_val() {
        // As wake_from_deep_sleep_latches_ulp_cause, but STATE0 bit 21
        // (ULP_CP_WAKEUP_FORCE_EN, rtc_cntl_reg.h:289) clear and TIMER5
        // MIN_SLP_VAL=5 (guest +0x2c bits [15:8], rtc_cntl_reg.h:416-421):
        // WAKE must latch and fire only once 5 slow ticks have elapsed
        // since deep-sleep entry, not in the executing tick.
        let mut b = SocBus::new(4 << 20, [0; 6]);
        load(&mut b, &counting_prog());
        b.write32(0x3ff4_8818, 10_000).unwrap(); // SENS_SLEEP_CYCLES_S0 (not the delay source)
        b.write32(0x3ff4_8038, 1 << (11 + 9)).unwrap(); // WAKEUP_ENA ULP source
        b.write32(0x3ff4_802c, 5 << 8).unwrap(); // RTC_CNTL_TIMER5 MIN_SLP_VAL=5
        b.write32(0x3ff4_882c, 0).unwrap(); // PC_INIT = 0
        b.write32(0x3ff4_8018, 1 << 24).unwrap(); // SLP_TIMER_EN, FORCE_EN clear
        b.write32(0x3ff4_8084, 1 << 31).unwrap(); // DG_WRAP_PD_EN
        b.write32(0x3ff4_8018, (1 << 31) | (1 << 24)).unwrap(); // SLEEP_EN | SLP_TIMER_EN
        assert!(b.deep_sleep);
        b.tick(1);
        assert_eq!(marker(&mut b), 3, "program ran (and stored) before WAKE");
        assert!(!b.periph.rtc.0.sw_reset, "FORCE_EN-clear WAKE did not wake in its tick");
        assert!(b.deep_sleep);
        let slow_at_run = b.periph.rtc.0.slow_ticks;
        let mut elapsed = 0;
        for _ in 0..100_000 {
            b.tick(1);
            elapsed = b.periph.rtc.0.slow_ticks.saturating_sub(slow_at_run);
            if b.periph.rtc.0.sw_reset {
                break;
            }
        }
        assert!(b.periph.rtc.0.sw_reset, "latched WAKE fired after the MIN_SLP_VAL window");
        assert!(elapsed >= 5, "woke {elapsed} slow ticks after the WAKE tick, window is 5");
        assert_eq!(b.periph.rtc.0.reset_cause, 5);
        assert_eq!(b.read32(0x3ff4_8038).unwrap() & 0x7ff, 1 << 9, "WAKEUP_CAUSE = ULP");

        // MIN_SLP_VAL unwritten (field 0 in this model): window already
        // elapsed at WAKE time, so the FORCE_EN-clear wake is immediate.
        let mut b = SocBus::new(4 << 20, [0; 6]);
        load(&mut b, &counting_prog());
        b.write32(0x3ff4_8818, 10_000).unwrap();
        b.write32(0x3ff4_8038, 1 << (11 + 9)).unwrap();
        b.write32(0x3ff4_882c, 0).unwrap();
        b.write32(0x3ff4_8018, 1 << 24).unwrap();
        b.write32(0x3ff4_8084, 1 << 31).unwrap();
        b.write32(0x3ff4_8018, (1 << 31) | (1 << 24)).unwrap();
        assert!(b.deep_sleep);
        b.tick(1);
        assert!(b.periph.rtc.0.sw_reset, "zero MIN_SLP_VAL window wakes at once");
        assert_eq!(marker(&mut b), 3);
    }

    #[test]
    fn low_power_st_main_state_in_idle_tracks_sleep() {
        // RD_REG RTC_CNTL word 0x30 (+0xc0 LOW_POWER_ST) bit 27 -> marker.
        // Awake/idle reads 1; after SLEEP_EN deep-sleep entry the ULP
        // restart reads 0 (wake_up.S polls exactly these two bits).
        let prog = [rd_reg(0, 0x30, 27, 27), movi(3, MARKER_WORD), st(0, 3, 0), halt()];
        let mut b = SocBus::new(4 << 20, [0; 6]);
        load(&mut b, &prog);
        b.write32(0x3ff4_8818, 1).unwrap(); // SENS_SLEEP_CYCLES_S0 = 1
        ulp_enable(&mut b, 0);
        b.tick(1);
        assert_eq!(marker(&mut b), 1, "MAIN_STATE_IN_IDLE set while running normally");
        let st = b.read32(0x3ff4_80c0).unwrap();
        assert_ne!(st & (1 << 27), 0);
        // BEHAVIOUR CHANGE (justified): RDY_FOR_WAKEUP was pinned at 1 here
        // (the old always-ready model). Silicon holds it 0 while the chip
        // runs normally — header R/0 default 0 (rtc_cntl_reg.h:1817-1822),
        // "1 if RTC controller is ready to execute WAKE instruction" — and
        // ulp_instruction_set.rst:1149 makes WAKE at RDY=0 a no-op. The
        // always-1 readback made adc.S WAKE on its first (awake) slice, the
        // wake dropped in sleep.rs, and its SLP_TIMER_EN clear froze the
        // ULP forever (docs/evidence/ulp-s31-probe/README.md §A).
        assert_eq!(st & (1 << 19), 0, "RDY_FOR_WAKEUP=0 while awake");
        b.write32(0x3ff4_802c, 5 << 8).unwrap(); // TIMER5 MIN_SLP_VAL=5
        b.write32(0x3ff4_8084, 1 << 31).unwrap(); // DG_WRAP_PD_EN
        b.write32(0x3ff4_8018, (1 << 31) | (1 << 24)).unwrap(); // SLEEP_EN | SLP_TIMER_EN
        assert!(b.deep_sleep);
        let st = b.read32(0x3ff4_80c0).unwrap();
        assert_eq!(st & (1 << 27), 0, "bit 27 clear in sleep");
        assert_eq!(st & (1 << 19), 0, "RDY_FOR_WAKEUP=0 inside the MIN_SLP_VAL window");
        for _ in 0..100_000 {
            b.tick(1);
            if marker(&mut b) == 0 {
                break;
            }
        }
        assert_eq!(marker(&mut b), 0, "ULP restart in deep sleep read bit 27 = 0");
        assert!(b.ulp.runs >= 2);
        assert_eq!(b.ulp.trap, None);
        // RDY asserts once MIN_SLP_VAL=5 slow ticks elapse from entry.
        for _ in 0..100_000 {
            b.tick(1);
            if b.read32(0x3ff4_80c0).unwrap() & (1 << 19) != 0 {
                break;
            }
        }
        assert_ne!(b.read32(0x3ff4_80c0).unwrap() & (1 << 19), 0, "RDY_FOR_WAKEUP=1 after the window");
    }

    /// adc.S shape (ulp_adc/main/ulp/adc.S): increment sample_counter, stub
    /// the ADC result at 7 (< low_thr 1500, so the wake_up path is taken),
    /// read RDY_FOR_WAKEUP; at 0 exit-and-retry, else WAKE + clear
    /// SLP_TIMER_EN + halt. Regression for the RDY seam
    /// (docs/evidence/ulp-s31-probe/README.md §A): the first slice runs
    /// awake on the SLP_TIMER_EN rising edge — with RDY pinned at 1 it
    /// WAKEs awake (dropped), clears the timer, and never runs again.
    #[test]
    fn adc_shape_exits_awake_then_wakes_from_sleep_after_rdy_window() {
        const COUNTER: u32 = 200;
        const LOW_THR: u32 = 201;
        let prog = [
            movi(3, COUNTER), ld(2, 3, 0), addi(2, 2, 1), st(2, 3, 0), // counter++
            movi(0, 7),                                               // stub result
            movi(3, LOW_THR), ld(3, 3, 0), sub_reg(3, 0, 3),          // r3 = result - low_thr
            bx_ovf(10),                                               // borrow -> wake_up
            halt(),                                                   // in range: exit
            rd_reg(0, 0x30, 19, 19),                                  // wake_up: RDY_FOR_WAKEUP
            bl(4, 1),                                                 // R0 == 0 -> exit (pc15)
            wake(),
            wr_reg(0, 6, 0, 24, 24),                                  // clear SLP_TIMER_EN
            halt(),
            halt(),                                                   // exit
        ];
        let counter = |b: &mut SocBus| b.read32(0x5000_0000 + COUNTER * 4).unwrap() & 0xffff;
        let mut b = SocBus::new(4 << 20, [0; 6]);
        load(&mut b, &prog);
        b.write32(0x5000_0000 + LOW_THR * 4, 1500).unwrap();
        b.write32(0x3ff4_8818, 10).unwrap(); // SENS_SLEEP_CYCLES_S0 = 10 slow ticks
        // ulp_run writes MIN_SLP_VAL_MIN=128 (ulp.c:88-89); scaled to 20 for
        // test speed — same window shape, two S0 periods inside it.
        b.write32(0x3ff4_802c, 20 << 8).unwrap(); // TIMER5 MIN_SLP_VAL=20
        b.write32(0x3ff4_8038, 1 << (11 + 9)).unwrap(); // WAKEUP_ENA ULP source
        b.write32(0x3ff4_882c, 0).unwrap(); // PC_INIT = 0
        b.write32(0x3ff4_8018, (1 << 24) | (1 << 21)).unwrap(); // SLP_TIMER_EN | FORCE_EN
        b.tick(1); // first slice, still awake (ulp_run -> esp_deep_sleep_start gap)
        assert_eq!(counter(&mut b), 1, "awake slice ran and counted");
        assert_eq!(b.ulp.state, UlpState::Waiting, "RDY=0 awake -> exit path halt");
        assert_eq!(b.ulp.trap, None);
        assert!(!b.periph.rtc.0.sw_reset, "no wake while awake");
        assert_ne!(b.ulp_state0() & (1 << 24), 0, "SLP_TIMER_EN survives the awake exit");
        // Deep sleep exactly as firmware enters it.
        b.write32(0x3ff4_8084, 1 << 31).unwrap(); // DG_WRAP_PD_EN
        b.write32(0x3ff4_8018, (1 << 31) | (1 << 24) | (1 << 21)).unwrap();
        assert!(b.deep_sleep);
        let entry = b.periph.rtc.sleep_entry_slow();
        let mut saw_window_run = false;
        for _ in 0..1_000_000 {
            b.tick(1);
            if b.periph.rtc.0.slow_ticks < entry + 20 && counter(&mut b) >= 2 {
                saw_window_run = true; // asleep run inside the window: counted, exited, no wake
            }
            if b.periph.rtc.0.sw_reset {
                break;
            }
        }
        assert!(saw_window_run, "a restart inside the RDY window ran the exit path");
        assert!(b.periph.rtc.0.sw_reset, "window-open run WAKEs the chip from deep sleep");
        assert_eq!(b.periph.rtc.0.reset_cause, 5);
        assert_eq!(b.read32(0x3ff4_8038).unwrap() & 0x7ff, 1 << 9, "WAKEUP_CAUSE = ULP");
        assert!(counter(&mut b) >= 3, "counter kept incrementing across periods en route to the wake");
        assert_eq!(b.ulp_state0() & (1 << 24), 0, "WR_REG cleared SLP_TIMER_EN after WAKE");
        assert_eq!(b.ulp.trap, None);
    }

    /// wake_up.S shape (ulp/main/ulp/wake_up.S, ESP32 arm): poll
    /// MAIN_STATE_IN_IDLE|RDY_FOR_WAKEUP until either reads 1, then WAKE.
    /// Entered asleep inside the RDY window, the poll must suspend until
    /// the window opens (tick-atomic slices cannot spin-advance slow
    /// ticks) instead of budget-trapping.
    #[test]
    fn wake_up_shape_rdy_poll_suspends_until_window_opens() {
        let prog = [
            rd_reg(0, 0x30, 27, 27), // MAIN_STATE_IN_IDLE -> R0
            addi(1, 0, 0),           // move r1, r0
            rd_reg(0, 0x30, 19, 19), // RDY_FOR_WAKEUP -> R0
            or_reg(0, 0, 1),         // or r0, r0, r1
            bl(-4, 1),               // both 0 -> loop to pc0
            wake(),
            halt(),
        ];
        let mut b = SocBus::new(4 << 20, [0; 6]);
        load(&mut b, &prog);
        b.write32(0x3ff4_8038, 1 << (11 + 9)).unwrap(); // WAKEUP_ENA ULP source
        b.write32(0x3ff4_802c, 20 << 8).unwrap(); // TIMER5 MIN_SLP_VAL=20
        b.write32(0x3ff4_8084, 1 << 31).unwrap(); // DG_WRAP_PD_EN
        // SLEEP_EN | SLP_TIMER_EN | FORCE_EN in one write: the chip is
        // asleep before the first slice runs.
        b.write32(0x3ff4_8018, (1 << 31) | (1 << 24) | (1 << 21)).unwrap();
        assert!(b.deep_sleep);
        let entry = b.periph.rtc.sleep_entry_slow();
        b.tick(1);
        assert_eq!(b.ulp.state, UlpState::Delayed, "RDY poll suspended inside the window");
        assert_eq!(b.ulp.trap, None, "poll must not budget-trap");
        assert!(!b.periph.rtc.0.sw_reset);
        for _ in 0..1_000_000 {
            b.tick(1);
            if b.periph.rtc.0.sw_reset {
                break;
            }
        }
        assert!(b.periph.rtc.0.sw_reset, "resumed poll saw RDY=1 and WAKE fired");
        assert!(b.periph.rtc.0.slow_ticks >= entry + 20, "wake not before the MIN_SLP_VAL window");
        assert_eq!(b.periph.rtc.0.reset_cause, 5);
        assert_eq!(b.read32(0x3ff4_8038).unwrap() & 0x7ff, 1 << 9, "WAKEUP_CAUSE = ULP");
        assert!(b.ulp.runs >= 2, "resume re-entered the slice runner");
        assert_eq!(b.ulp.trap, None);
    }

    #[test]
    fn wr_reg_rd_reg_sens_roundtrip() {
        // WR_REG SENS word 4 (offset 0x10) bits [15:8] = 0xA5, RD_REG back to
        // R0, store R0 at the marker. Sel 2 = SENS (ulp.h RD_REG_PERIPH_SENS).
        let prog = [
            wr_reg(2, 4, 0xa5, 8, 15),
            rd_reg(2, 4, 8, 15),
            movi(3, MARKER_WORD),
            st(0, 3, 0),
            halt(),
        ];
        let mut b = SocBus::new(0, [0; 6]);
        load(&mut b, &prog);
        ulp_enable(&mut b, 0);
        b.tick(1);
        assert_eq!(marker(&mut b), 0xa5);
        assert_eq!((b.read32(0x3ff48810).unwrap() >> 8) & 0xff, 0xa5, "landed in the SENS register");
    }

    #[test]
    fn wr_reg_rd_reg_rtc_i2c_roundtrip() {
        // Sel 3 = RTC_I2C (ulp.h RD_REG_PERIPH_RTC_I2C): WR_REG word 0
        // (RTC_I2C_SCL_LOW_PERIOD, +0x00) bits [7:0] = 0xA5, RD_REG back to R0.
        let prog = [
            wr_reg(3, 0, 0xa5, 0, 7),
            rd_reg(3, 0, 0, 7),
            movi(3, MARKER_WORD),
            st(0, 3, 0),
            halt(),
        ];
        let mut b = SocBus::new(0, [0; 6]);
        load(&mut b, &prog);
        ulp_enable(&mut b, 0);
        b.tick(1);
        assert_eq!(marker(&mut b), 0xa5);
        assert_eq!(b.read32(0x3ff4_8c00).unwrap() & 0xff, 0xa5, "landed in RTC_I2C +0x00");
        assert_eq!(b.ulp.trap, None);
    }

    #[test]
    fn rd_reg_rtc_gpio_in_reads_live_pin_levels() {
        // RD_REG sel 1 (RTC_IO) word 9 (+0x24 RTC_GPIO_IN) bits [29:14] ->
        // R0 bit (14+chan-14): GPIO36 is RTC-IO chan 0 -> R0 bit 0; GPIO0 is
        // chan 11 (rtc_io_periph.c rtc_io_desc order) -> R0 bit 11.
        let prog = [rd_reg(1, 9, 14, 29), movi(3, MARKER_WORD), st(0, 3, 0), halt()];

        let mut b = SocBus::new(0, [0; 6]);
        // Boot input bitmask is all-ones (idle high): drive every RTC pad
        // low first so only the two raised channels read back.
        for &pin in &RTC_IO_PINS { b.periph.gpio.set_input(pin, false); }
        b.periph.gpio.set_input(36, true);
        b.periph.gpio.set_input(0, true);
        load(&mut b, &prog);
        ulp_enable(&mut b, 0);
        b.tick(1);
        assert_eq!(b.ulp.trap, None);
        assert_eq!(marker(&mut b), (1 << 11) | 1, "GPIO0 (chan 11) + GPIO36 (chan 0) live high");

        // No pad driven: reads 0 even with the rtc_io storage word forged to
        // all-ones (RTC_GPIO_IN is RO live state, rtc_io_reg.h:84).
        let mut b = SocBus::new(0, [0; 6]);
        for &pin in &RTC_IO_PINS { b.periph.gpio.set_input(pin, false); }
        b.periph.adc.rtc_io.write(0x24, u32::MAX);
        load(&mut b, &prog);
        ulp_enable(&mut b, 0);
        b.tick(1);
        assert_eq!(b.ulp.runs, 1);
        assert_eq!(marker(&mut b), 0, "storage cannot forge live pin levels");

        // Level follows the seam both ways (pulse counting shape).
        let mut b = SocBus::new(0, [0; 6]);
        for &pin in &RTC_IO_PINS { b.periph.gpio.set_input(pin, false); }
        b.periph.gpio.set_input(0, true);
        load(&mut b, &prog);
        ulp_enable(&mut b, 0);
        b.periph.gpio.set_input(0, false);
        b.tick(1);
        assert_eq!(marker(&mut b), 0, "released input reads low");
    }

    #[test]
    fn adc_opcode_uses_classic_adc_seam() {
        // ADC1 channel 6 (GPIO34) at 1.65 V, with the same register setup
        // adc.rs sample() proves code 1872 for (attenuation 3, non-inverted):
        // SENS_ATTEN1 ch6 bits [13:12] = 3, SENS_SAR_MEAS1_CTRL bit 28 set.
        let prog = [adc(0, 0, 7), movi(3, MARKER_WORD), st(0, 3, 0), halt()];
        let mut b = SocBus::new(0, [0; 6]);
        b.periph.adc.analog.set(34, esp_periph::AnalogSource::Const(1.650));
        b.write32(0x3ff48834, 3 << 12).unwrap();
        b.write32(0x3ff48800, 1 << 28).unwrap();
        load(&mut b, &prog);
        ulp_enable(&mut b, 0);
        b.tick(1);
        assert_eq!(marker(&mut b), 1872);
    }

    #[test]
    fn tsens_opcode_uses_temperature_seam() {
        // 25 C anchors the adc.rs seam at raw8 = 77 = round(32 + 1.8*25).
        // wait_delay 4 suspends the slice (see the timed test below), so tick until it lands.
        let prog = [tsens(0, 4), movi(3, MARKER_WORD), st(0, 3, 0), halt()];
        let mut b = SocBus::new(0, [0; 6]);
        assert!(b.periph.adc.set_temperature_celsius(25.0));
        load(&mut b, &prog);
        ulp_enable(&mut b, 0);
        for _ in 0..100_000 {
            b.tick(1);
            if marker(&mut b) != 0 {
                break;
            }
        }
        assert_eq!(marker(&mut b), 77);
    }

    fn adc_cycles(d: u32, sar: u32, mux: u32, cycles: u32) -> u32 {
        (5 << 28) | ((cycles & 0xffff) << 8) | (sar << 6) | (mux << 2) | d
    }

    #[test]
    fn tsens_wait_and_adc_cycles_land_after_slow_ticks() {
        // TSENS wait_delay 5: marker absent before 5 slow ticks from the
        // suspending tick, then the seam value (77 at 25 C) lands.
        let prog = [tsens(0, 5), movi(3, MARKER_WORD), st(0, 3, 0), halt()];
        let mut b = SocBus::new(0, [0; 6]);
        assert!(b.periph.adc.set_temperature_celsius(25.0));
        load(&mut b, &prog);
        ulp_enable(&mut b, 0);
        b.tick(1);
        assert_eq!(b.ulp.state, UlpState::Delayed);
        let slow_at_wait = b.periph.rtc.0.slow_ticks;
        let mut elapsed = 0;
        for _ in 0..100_000 {
            b.tick(1);
            elapsed = b.periph.rtc.0.slow_ticks - slow_at_wait;
            if elapsed < 5 {
                assert_eq!(marker(&mut b), 0, "TSENS result not landed early");
            }
            if marker(&mut b) != 0 {
                break;
            }
        }
        assert_eq!(marker(&mut b), 77);
        assert!(elapsed >= 5);

        // ADC cycles 5 (I_ADC encodes 0; hand-encoded here): same suspension,
        // seam value 1872 for GPIO34 at 1.65 V as in adc_opcode_uses_classic_adc_seam.
        let prog = [adc_cycles(0, 0, 7, 5), movi(3, MARKER_WORD), st(0, 3, 0), halt()];
        let mut b = SocBus::new(0, [0; 6]);
        b.periph.adc.analog.set(34, esp_periph::AnalogSource::Const(1.650));
        b.write32(0x3ff48834, 3 << 12).unwrap();
        b.write32(0x3ff48800, 1 << 28).unwrap();
        load(&mut b, &prog);
        ulp_enable(&mut b, 0);
        b.tick(1);
        assert_eq!(b.ulp.state, UlpState::Delayed);
        assert_eq!(marker(&mut b), 0, "ADC result pending");
        let slow_at_wait = b.periph.rtc.0.slow_ticks;
        for _ in 0..100_000 {
            b.tick(1);
            if b.periph.rtc.0.slow_ticks - slow_at_wait < 5 {
                assert_eq!(marker(&mut b), 0, "ADC result not landed early");
            }
            if marker(&mut b) != 0 {
                break;
            }
        }
        assert_eq!(marker(&mut b), 1872);
    }

    #[test]
    fn tsens_without_seam_traps_by_name() {
        let prog = [tsens(0, 4), halt()];
        let mut b = SocBus::new(0, [0; 6]);
        load(&mut b, &prog);
        ulp_enable(&mut b, 0);
        b.tick(1);
        assert_eq!(b.ulp.state, UlpState::Trapped);
        assert_eq!(b.ulp.trap, Some(UlpTrap::TsensNoSeam));
    }

    #[test]
    fn i2c_opcode_write_then_read_via_attached_device() {
        // SENS_I2C_SLAVE_ADDR0 = 0x42 (sens +0x3c [21:11]); I2C_WRITE sub 0x20
        // val 0xa5, then I2C_READ sub 0x20 -> R0, stored at the marker.
        let prog = [
            i2c_op(0x20, 0xa5, 0, 7, 0, 1),
            i2c_op(0x20, 0, 0, 0, 0, 0),
            movi(3, MARKER_WORD),
            st(0, 3, 0),
            halt(),
        ];
        let mut b = SocBus::new(0, [0; 6]);
        b.periph.i2c[0].attach(0x42, Box::new(esp_periph::i2c::Reg8Device::new("ulp", &[])));
        b.write32(0x3ff4_883c, 0x42 << 11).unwrap();
        load(&mut b, &prog);
        ulp_enable(&mut b, 0);
        b.tick(1);
        assert_eq!(b.ulp.trap, None);
        assert_eq!(marker(&mut b), 0xa5, "write landed in the slave, read returned it to R0");
        let done = b.read32(0x3ff4_8848).unwrap(); // SENS_SAR_SLAVE_ADDR4 +0x48
        assert_ne!(done & (1 << 30), 0, "SENS_I2C_DONE latched");
        assert_eq!((done >> 22) & 0xff, 0xa5, "SENS_I2C_RDATA latched");
        assert_eq!(b.read32(0x3ff4_8c1c).unwrap() & 0xff, 0xa5, "RTC_I2C_DATA latched");
    }

    #[test]
    fn i2c_opcode_write_masks_data_to_low_high() {
        // val 0xff at [5:2] only: wire byte 0x3c, read back as stored.
        let prog = [
            i2c_op(0x21, 0xff, 2, 5, 1, 1),
            i2c_op(0x21, 0, 0, 0, 1, 0),
            movi(3, MARKER_WORD),
            st(0, 3, 0),
            halt(),
        ];
        let mut b = SocBus::new(0, [0; 6]);
        b.periph.i2c[1].attach(0x43, Box::new(esp_periph::i2c::Reg8Device::new("ulp", &[])));
        b.write32(0x3ff4_883c, 0x43).unwrap(); // SENS_I2C_SLAVE_ADDR1 [10:0], sel 1
        load(&mut b, &prog);
        ulp_enable(&mut b, 0);
        b.tick(1);
        assert_eq!(b.ulp.trap, None);
        assert_eq!(marker(&mut b), 0x3c);
    }

    #[test]
    fn i2c_opcode_no_ack_and_bad_sel_trap_by_name() {
        let mut b = SocBus::new(0, [0; 6]);
        b.write32(0x3ff4_883c, 0x42 << 11).unwrap();
        load(&mut b, &[i2c_op(0x20, 0xa5, 0, 7, 0, 1), halt()]);
        ulp_enable(&mut b, 0);
        b.tick(1);
        assert_eq!(b.ulp.trap, Some(UlpTrap::I2cNoAck(0x42)), "no slave attached at 0x42");

        let mut b = SocBus::new(0, [0; 6]);
        load(&mut b, &[i2c_op(0x20, 0, 0, 0, 8, 0), halt()]);
        ulp_enable(&mut b, 0);
        b.tick(1);
        assert_eq!(b.ulp.trap, Some(UlpTrap::I2cBadSel(8)), "only ADDR0..7 exist");
    }

    /// Reg8Device pinned to a physical (SDA, SCL) pair, for SAR_I2C_IO tests.
    struct PinnedReg8 {
        inner: esp_periph::i2c::Reg8Device,
        pins: (u8, u8),
    }
    impl esp_periph::i2c::I2cDevice for PinnedReg8 {
        fn pins(&self) -> Option<(u8, u8)> {
            Some(self.pins)
        }
        fn start(&mut self, read: bool) -> bool {
            self.inner.start(read)
        }
        fn write(&mut self, b: u8) -> bool {
            self.inner.write(b)
        }
        fn read(&mut self) -> u8 {
            self.inner.read()
        }
    }

    #[test]
    fn i2c_opcode_honours_sar_i2c_io_pin_selection() {
        // RTC_IO_SAR_I2C_IO_REG (+0xc4, rtc_io_reg.h): SDA_SEL[31:30]=1 ->
        // TOUCH_PAD3 GPIO15, SCL_SEL[29:28]=1 -> TOUCH_PAD2 GPIO2. A slave
        // pinned to (15, 2) ACKs only under that selection; with the 0 pair
        // (GPIO0/GPIO4) selected the same transfer NACKs by name.
        let prog = [
            i2c_op(0x30, 0x5a, 0, 7, 0, 1),
            i2c_op(0x30, 0, 0, 0, 0, 0),
            movi(3, MARKER_WORD),
            st(0, 3, 0),
            halt(),
        ];
        let mut b = SocBus::new(0, [0; 6]);
        b.periph.i2c[1].attach(
            0x44,
            Box::new(PinnedReg8 { inner: esp_periph::i2c::Reg8Device::new("ulp", &[]), pins: (15, 2) }),
        );
        b.write32(0x3ff4_883c, 0x44 << 11).unwrap(); // SENS_I2C_SLAVE_ADDR0
        b.write32(0x3ff4_84c4, (1 << 30) | (1 << 28)).unwrap(); // SAR_I2C_IO sel pair 1
        load(&mut b, &prog);
        ulp_enable(&mut b, 0);
        b.tick(1);
        assert_eq!(b.ulp.trap, None);
        assert_eq!(marker(&mut b), 0x5a, "selected (15,2) pair reached the pinned slave");

        let mut b = SocBus::new(0, [0; 6]);
        b.periph.i2c[1].attach(
            0x44,
            Box::new(PinnedReg8 { inner: esp_periph::i2c::Reg8Device::new("ulp", &[]), pins: (15, 2) }),
        );
        b.write32(0x3ff4_883c, 0x44 << 11).unwrap();
        b.write32(0x3ff4_84c4, 0).unwrap(); // sel pair 0: GPIO0/GPIO4, slave not there
        load(&mut b, &prog);
        ulp_enable(&mut b, 0);
        b.tick(1);
        assert_eq!(b.ulp.trap, Some(UlpTrap::I2cNoAck(0x44)), "slave pinned to the unselected pair NACKs");
    }

    #[test]
    fn delay_suspends_slice_for_operand_slow_ticks() {
        // DELAY 5 then store 77: the marker must stay 0 until 5 slow ticks
        // have elapsed since the slice suspended, then land in the same run.
        let prog = [movi(0, 77), delay(5), movi(3, MARKER_WORD), st(0, 3, 0), halt()];
        let mut b = SocBus::new(0, [0; 6]);
        load(&mut b, &prog);
        ulp_enable(&mut b, 0);
        b.tick(1);
        assert_eq!(marker(&mut b), 0, "suspended at DELAY");
        assert_eq!(b.ulp.state, UlpState::Delayed);
        let slow_at_delay = b.periph.rtc.0.slow_ticks;
        let mut elapsed = 0;
        for _ in 0..100_000 {
            b.tick(1);
            elapsed = b.periph.rtc.0.slow_ticks - slow_at_delay;
            if elapsed < 5 {
                assert_eq!(marker(&mut b), 0, "next instruction not executed early");
            }
            if marker(&mut b) != 0 {
                break;
            }
        }
        assert_eq!(marker(&mut b), 77, "resumed and stored after the wait");
        assert!(elapsed >= 5, "waited {elapsed} slow ticks");
        assert_eq!(b.ulp.runs, 2, "resume re-enters the slice runner once, from pc past DELAY");
        assert_eq!(b.ulp.state, UlpState::Waiting);

        // DELAY 0 never suspends.
        let mut b = SocBus::new(0, [0; 6]);
        load(&mut b, &[movi(0, 9), delay(0), movi(3, MARKER_WORD), st(0, 3, 0), halt()]);
        ulp_enable(&mut b, 0);
        b.tick(1);
        assert_eq!(marker(&mut b), 9);
    }

    #[test]
    fn unknown_opcode_and_budget_trap_by_name() {

        let mut b = SocBus::new(0, [0; 6]);
        load(&mut b, &[0]); // opcode 0: no such instruction
        ulp_enable(&mut b, 0);
        b.tick(1);
        assert_eq!(b.ulp.trap, Some(UlpTrap::UnknownOpcode(0)));

        let mut b = SocBus::new(0, [0; 6]);
        load(&mut b, &[8 << 28]); // BX to self with no HALT: budget must stop it
        ulp_enable(&mut b, 0);
        b.tick(1);
        assert_eq!(b.ulp.trap, Some(UlpTrap::BudgetExhausted));
    }
}
