//! ESP32-S3 ULP RISC-V (LP) core: a second hart (RV32IMAC, `riscv_rv32::Cpu`) executing from
//! RTC slow memory, pumped from `SocBus::tick_impl` at the RTC fast clock.
//!
//! Sourcing (IDF v5.5.4):
//! - Start sequence: components/ulp/ulp_riscv/ulp_riscv.c `ulp_riscv_config_and_run` ESP32S3
//!   branch (:133): set COCPU_SHUT_RESET_EN, set COCPU_CLK_FO, clear ULP_CP_SLP_TIMER_EN,
//!   set COCPU_DONE_FORCE (:150-ish in that branch) + COCPU_CLKGATE_EN, then
//!   `ulp_riscv_config_wakeup_source` TIMER (:92): clear ULP_CP_FORCE_START_TOP, set
//!   SLP_TIMER_EN; only then clear COCPU_SEL (the IDF-4510 workaround) and clear the COCPU
//!   interrupt bits in RTC_CNTL_INT_CLR.
//! - Halt: `ulp_riscv_halt` (:192): timer-stop + set COCPU_DONE + set COCPU_SHUT_RESET_EN.
//!   Reset: `ulp_riscv_reset` (:203): clear SHUT|DONE, clear SHUT_RESET_EN, delay, set both.
//! - Binary load: `ulp_riscv_load_binary` (:212) memcpy to RTC_SLOW_MEM; linker script
//!   components/ulp/ld/ulp_riscv.ld:12 ORIGIN = 0 with ENTRY(reset_vector) (:8) and
//!   `.text.vectors` first in .text, reset_vector at offset 0
//!   (components/ulp/ulp_riscv/ulp_core/ulp_riscv_vectors.S:67-72). So the LP hart's reset PC
//!   is LP address 0 and RTC slow memory is based at LP 0 (HP view 0x5000_0000,
//!   soc/esp32s3/include/soc/soc.h:181-182 SOC_RTC_DATA_LOW/HIGH, an 8 KiB window).
//! - LP register window: ulp_core/include/ulp_riscv_register_ops.h:26 RISCV_REG_CONV maps an
//!   HP RTC address to the LP view `0x8000 | (addr & 0x1fff) | ((addr[11:10]) << 13)`; RTC
//!   memory needs no conversion (:17). The four RTC blocks sit within the first 0x2000 past
//!   DR_REG_RTCCNTL_BASE 0x6000_8000 (soc/esp32s3/register/soc/reg_base.h:14-17: RTC_CNTL
//!   +0x000, RTC_IO +0x400, SENS +0x800, RTC_I2C +0xc00), so the inverse used here is
//!   `0x6000_8000 + (lp_addr & 0x1fff)` for LP 0x8000..0xa000.
//! - Registers (soc/esp32s3/register/soc/rtc_cntl_reg.h): ULP_CP_TIMER +0xfc SLP_TIMER_EN
//!   bit 31 (:2676-2681) and PC_INIT [10:0] (:2694-2700, FSM only); ULP_CP_CTRL +0x100
//!   START_TOP bit 31 (:2702-2707), FORCE_START_TOP bit 30 (:2708-2713); COCPU_CTRL +0x104
//!   CLKGATE_EN bit 27 (:2746-2751), SW_INT_TRIGGER bit 26 (:2752-2757), DONE bit 25
//!   (:2758-2763), DONE_FORCE bit 24 (:2764-2769), SEL bit 23 (:2770-2775, 1 = old ULP FSM,
//!   0 = RISC-V), SHUT_RESET_EN bit 22 (:2776-2781), SHUT bit 13 (:2788-2793), CLK_FO bit 0
//!   (:2806-2810); INT_RAW +0x44 COCPU_INT_RAW bit 13 (:750-755); ULP_CP_TIMER_1 +0x134
//!   SLP_CYCLE [31:8] (:3225-3231, shared with the FSM restart timer).
//! - Clock: RTC_FAST_CLK = 17.5 MHz on ESP32-S3 (components/ulp/ulp_riscv/ulp_riscv_i2c.c:144).
//!
//! Model choices, mirroring the C5 LP pump (esp32c5/src/bus.rs `pump_lp`) where the registers
//! match and citing the S3 differences where they do not:
//! - The hart exists only while COCPU_SEL == 0 AND COCPU_DONE_FORCE == 1 (the pair
//!   `ulp_riscv_config_and_run` establishes; DONE_FORCE is what routes the RISC-V done signal
//!   to the timer, rtc_cntl_reg.h:2764). The erased/conventional FSM configuration has
//!   DONE_FORCE == 0, so an unused LP core costs the COCPU_CTRL read ulp_tick already pays.
//!   Selecting the FSM again drops the hart, as the silicon mux does.
//! - Start triggers (fresh hart at PC 0, DONE bit cleared): SLP_TIMER_EN rising edge;
//!   COCPU_SEL falling edge while SLP_TIMER_EN is already set (the IDF-4510 sequence enables
//!   the timer before selecting RISC-V); FORCE_START_TOP|START_TOP rising edge (SW start,
//!   same edge the FSM uses); and SLP_CYCLE expiry after COCPU_DONE parks the hart.
//! - COCPU_DONE (written by the LP program, or by `ulp_riscv_halt` from HP) parks the hart:
//!   the pump stops at the next chunk boundary and the SLP_CYCLE slow-tick timer restarts it
//!   from the reset vector if SLP_TIMER_EN is still set. This replaces the C5/C6 PMU
//!   `sleep_req` stall — the S3 has no PMU LP-core sleep register; DONE + SHUT_RESET_EN are
//!   its sourced halt pair. A SHUT_RESET_EN rising edge without DONE resets the hart in place
//!   (the `ulp_riscv_reset` pulse, minus its delay).
//! - COCPU_SW_INT_TRIGGER rising latches RTC_CNTL COCPU_INT_RAW bit 13 for HP and self-clears,
//!   as the WO bit behaves on silicon. LP-side interrupts are not presented: real ULP-RISC-V
//!   firmware takes them through Espressif custom q-register instructions (getq/retirq in
//!   ulp_riscv_vectors.S) that `riscv_rv32` does not decode; a program using them traps where
//!   a C5-style mtvec handler would run. WFI parks correctly (no line ever wakes it).
//! - CLK_FO/CLKGATE_EN/SHUT bits are storage only: the sourced config sets the clock bits
//!   before every start, and the pump runs on HP device time rather than a gated clock.
//! - The FSM (ulp.rs) is deliberately not gated on COCPU_SEL: its behaviour is frozen by its
//!   own test suite, and the erased ram reads SEL=0 there. In practice the two interpreters
//!   are configured exclusively; a timer start with SEL=0 also gives the FSM one slice, which
//!   traps immediately on RV32 encodings (opcode nibble 0) without storing.
//! - Chip reboot holds the hart (`lp_sync_prev` in soc.rs): edges are re-synced to current
//!   levels so a retrigger — not the surviving RTC ram — restarts it, as on the C5.
use crate::bus::{SocBus, RTC_SLOW_LOW};
use emu_core::Core as _;
use riscv_rv32::Cpu;

// RTC_CNTL offsets inside the shared RtcCntl device (see module doc).
const RTC_ULP_CP_TIMER: u32 = 0xfc;
const RTC_ULP_CP_CTRL: u32 = 0x100;
const RTC_COCPU_CTRL: u32 = 0x104;
const RTC_ULP_CP_TIMER_1: u32 = 0x134;
const RTC_INT_RAW: u32 = 0x44;
const SLP_TIMER_EN: u32 = 1 << 31;
const START_TOP: u32 = 1 << 31;
const FORCE_START_TOP: u32 = 1 << 30;
const COCPU_SW_INT_TRIGGER: u32 = 1 << 26;
const COCPU_DONE: u32 = 1 << 25;
const COCPU_DONE_FORCE: u32 = 1 << 24;
const COCPU_SEL: u32 = 1 << 23;
const COCPU_SHUT_RESET_EN: u32 = 1 << 22;
const COCPU_INT_RAW_BIT: u32 = 1 << 13;

/// The LP hart's reset PC in its own address space: reset_vector links at RTC slow
/// memory offset 0 (ulp_riscv.ld ORIGIN 0, ulp_riscv_vectors.S:67-72).
pub const LP_RESET_PC: u32 = 0;
/// LP core clock: RTC fast clock, 17.5 MHz on ESP32-S3 (ulp_riscv_i2c.c:144).
pub const LP_HZ: u64 = 17_500_000;
/// LP-visible RTC slow memory window (soc.h SOC_RTC_DATA_LOW..HIGH, 8 KiB).
pub const LP_MEM_SIZE: u32 = 0x2000;
/// LP-visible base of the RTC register blocks (RISCV_REG_CONV of DR_REG_RTCCNTL_BASE).
pub const LP_RTC_REG_BASE: u32 = 0x8000;
const LP_RTC_REG_END: u32 = 0xa000;
const RTC_CNTL_BASE: u32 = 0x6000_8000;

/// LP-space to HP-space translation (module doc). `None` faults on the LP hart.
fn lp_translate(addr: u32) -> Option<u32> {
    if addr < LP_MEM_SIZE {
        Some(RTC_SLOW_LOW + addr)
    } else if (LP_RTC_REG_BASE..LP_RTC_REG_END).contains(&addr) {
        Some(RTC_CNTL_BASE + (addr & 0x1fff))
    } else {
        None
    }
}

/// The bus the LP hart runs on: the same SocBus accessors the HP cores use, with the
/// LP address translation applied (as the C5 pump runs its hart on its SocBus directly).
struct LpBus<'a>(&'a mut SocBus);

macro_rules! lp_access {
    ($name:ident, $ret:ty, $method:ident) => {
        fn $name(&mut self, addr: u32) -> Result<$ret, emu_core::Fault> {
            match lp_translate(addr) {
                Some(a) => <SocBus as emu_core::Bus>::$method(self.0, a),
                None => Err(emu_core::Fault::Unmapped),
            }
        }
    };
}
macro_rules! lp_store {
    ($name:ident, $val:ty, $method:ident) => {
        fn $name(&mut self, addr: u32, v: $val) -> Result<(), emu_core::Fault> {
            match lp_translate(addr) {
                Some(a) => <SocBus as emu_core::Bus>::$method(self.0, a, v),
                None => Err(emu_core::Fault::Unmapped),
            }
        }
    };
}

impl emu_core::Bus for LpBus<'_> {
    lp_access!(read8, u8, read8_unpriced);
    lp_access!(read16, u16, read16_unpriced);
    lp_access!(read32, u32, read32_unpriced);
    lp_store!(write8, u8, write8_unpriced);
    lp_store!(write16, u16, write16_unpriced);
    lp_store!(write32, u32, write32_unpriced);
    fn fetch(&mut self, pc: u32) -> Result<[u8; 4], emu_core::Fault> {
        match lp_translate(pc) {
            Some(a) => <SocBus as emu_core::Bus>::fetch(self.0, a),
            None => Err(emu_core::Fault::Unmapped),
        }
    }
    fn page_versions(&self) -> &[u32] { <SocBus as emu_core::Bus>::page_versions(self.0) }
    fn code_page(&mut self, pc: u32) -> u32 {
        match lp_translate(pc) {
            Some(a) => <SocBus as emu_core::Bus>::code_page(self.0, a),
            None => u32::MAX,
        }
    }
    fn note_code_page(&mut self, vidx: u32) { <SocBus as emu_core::Bus>::note_code_page(self.0, vidx); }
    // No fast_mem/defer/tick forwarding: the LP hart runs on HP device time handed to
    // `pump_lp`, forces the interpreter/block slow path, and must never re-enter tick.
}

impl SocBus {
    /// Fresh LP hart at the reset vector; the DONE bit is cleared as a start does.
    fn lp_start(&mut self) {
        let mut c = Cpu::new_rv32imac();
        c.pc = LP_RESET_PC;
        self.lp_cpu = Some(c);
        self.lp_done = false;
        self.lp_done_ticks = 0;
        self.lp_acc = 0;
        let cur = self.periph.rtc.ram.read(RTC_COCPU_CTRL);
        self.periph.rtc.ram.write(RTC_COCPU_CTRL, cur & !COCPU_DONE);
    }

    /// Re-sync edge trackers to the current register levels (chip reboot, soc.rs):
    /// the RTC ram survives a reboot here, so without this the surviving SLP_TIMER_EN=1
    /// would retrigger the hart immediately instead of holding it for a fresh start.
    pub(crate) fn lp_sync_prev(&mut self) {
        let cocpu = self.periph.rtc.ram.read(RTC_COCPU_CTRL);
        self.lp_sw_trig_prev = cocpu & COCPU_SW_INT_TRIGGER != 0;
        self.lp_sel_prev = cocpu & COCPU_SEL == 0 && cocpu & COCPU_DONE_FORCE != 0;
        self.lp_shut_reset_prev = cocpu & COCPU_SHUT_RESET_EN != 0;
        let ctrl = self.periph.rtc.ram.read(RTC_ULP_CP_CTRL);
        self.lp_force_prev = ctrl & (FORCE_START_TOP | START_TOP) == FORCE_START_TOP | START_TOP;
        self.lp_timer_prev = self.periph.rtc.ram.read(RTC_ULP_CP_TIMER) & SLP_TIMER_EN != 0;
        self.lp_last_slow = self.periph.rtc.slow_ticks;
    }

    /// Bus tick hook (bus.rs tick_impl, after ulp_tick): COCPU_SW_INT_TRIGGER latching,
    /// start/halt edge detection, then the pump. Runs awake or asleep like the FSM.
    pub(crate) fn lp_tick(&mut self, hp_cycles: u64) {
        if self.lp_pumping {
            return;
        }
        let slow = self.periph.rtc.slow_ticks;
        let delta = slow.saturating_sub(self.lp_last_slow);
        self.lp_last_slow = slow;
        let mut cocpu = self.periph.rtc.ram.read(RTC_COCPU_CTRL);
        // HP doorbell: latch COCPU_INT_RAW and self-clear the WO trigger bit.
        if cocpu & COCPU_SW_INT_TRIGGER != 0 && !self.lp_sw_trig_prev {
            let raw = self.periph.rtc.ram.read(RTC_INT_RAW);
            self.periph.rtc.ram.write(RTC_INT_RAW, raw | COCPU_INT_RAW_BIT);
            cocpu &= !COCPU_SW_INT_TRIGGER;
            self.periph.rtc.ram.write(RTC_COCPU_CTRL, cocpu);
            self.irq_dirty = true;
        }
        self.lp_sw_trig_prev = cocpu & COCPU_SW_INT_TRIGGER != 0;
        let riscv_sel = cocpu & COCPU_SEL == 0 && cocpu & COCPU_DONE_FORCE != 0;
        let ctrl = self.periph.rtc.ram.read(RTC_ULP_CP_CTRL);
        let force_now = ctrl & (FORCE_START_TOP | START_TOP) == FORCE_START_TOP | START_TOP;
        let force_edge = force_now && !self.lp_force_prev;
        self.lp_force_prev = force_now;
        let slp_en = self.periph.rtc.ram.read(RTC_ULP_CP_TIMER) & SLP_TIMER_EN != 0;
        let timer_edge = slp_en && !self.lp_timer_prev;
        self.lp_timer_prev = slp_en;
        let sel_edge = riscv_sel && !self.lp_sel_prev;
        self.lp_sel_prev = riscv_sel;
        let shut_reset = cocpu & COCPU_SHUT_RESET_EN != 0;
        let sr_edge = shut_reset && !self.lp_shut_reset_prev;
        self.lp_shut_reset_prev = shut_reset;
        if !riscv_sel {
            // FSM selected (or never configured): the mux parks the RISC-V hart.
            self.lp_cpu = None;
            self.lp_done = false;
            return;
        }
        if cocpu & COCPU_DONE != 0 && !self.lp_done {
            self.lp_done = true;
            self.lp_done_ticks = 0;
        }
        if force_edge {
            self.lp_start();
        } else if self.lp_done {
            self.lp_done_ticks = self.lp_done_ticks.saturating_add(delta);
            let cycles = u64::from((self.periph.rtc.ram.read(RTC_ULP_CP_TIMER_1) >> 8) & 0xffffff);
            if !(slp_en && self.lp_done_ticks >= cycles) {
                return;
            }
            self.lp_start();
        } else if sr_edge && self.lp_cpu.is_some() {
            self.lp_start();
        }
        if self.lp_cpu.is_none() && !self.lp_done {
            if force_edge || timer_edge || (sel_edge && slp_en) {
                self.lp_start();
            } else {
                return;
            }
        }
        self.pump_lp(hp_cycles);
    }

    /// Run the LP hart for this tick's share of its 17.5 MHz clock, carrying the
    /// fractional HP-cycle remainder across ticks (240 MHz/17.5 MHz is not integral,
    /// unlike the C5's 15). The hart is taken out of the bus for the pump, as on the C5;
    /// a COCPU_DONE the program writes stops the pump at the next chunk boundary.
    fn pump_lp(&mut self, hp_cycles: u64) {
        if self.lp_cpu.is_none() || self.lp_done {
            return;
        }
        self.lp_acc = self.lp_acc.saturating_add(hp_cycles.saturating_mul(LP_HZ));
        let mut left = (self.lp_acc / crate::periph::CPU_HZ).min(u32::MAX as u64) as u32;
        self.lp_acc %= crate::periph::CPU_HZ;
        if left == 0 {
            return;
        }
        self.lp_pumping = true;
        let mut cpu = self.lp_cpu.take().unwrap();
        {
            let mut bus = LpBus(self);
            while left > 0 {
                if cpu.waiting {
                    // WFI with no modelled wake line: cycles pass, nothing retires.
                    cpu.advance_cycles(left);
                    break;
                }
                let before = cpu.insn_count;
                let (used, _trap) = cpu.run(&mut bus, left);
                bus.0.lp_steps += cpu.insn_count - before;
                left -= used.min(left);
                if used == 0 {
                    break;
                }
                let cocpu = bus.0.periph.rtc.ram.read(RTC_COCPU_CTRL);
                if cocpu & COCPU_DONE_FORCE != 0 && cocpu & COCPU_DONE != 0 {
                    bus.0.lp_done = true;
                    bus.0.lp_done_ticks = 0;
                    break;
                }
            }
        }
        self.lp_cpu = Some(cpu);
        self.lp_pumping = false;
    }
}
