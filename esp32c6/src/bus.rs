//! ESP32-C6 memory map.
//!
//! One address space for instructions and data: the 320 KB mask ROM at `0x4000_0000`, 512 KB of
//! HP SRAM at `0x4080_0000`, 16 KB of LP SRAM at `0x5000_0000`, and a single 16 MB flash cache
//! window at `0x4200_0000` behind a 256-entry MMU. The MMU is programmed through two SPI0
//! registers (item index / item content), not a memory-mapped table as on the C3.

use crate::periph::{Peripherals, CPU_SUB_BASE, CPU_SUB_END, PERIPH_BASE, PERIPH_END};
use emu_core::Core as _;
use riscv_rv32::bus::{Bus, Fault, PREV_PAGE_BYTES, VPAGE_SHIFT};
use riscv_rv32::Cpu;

/// GPIO matrix output signal of RMT TX channel 0 (soc/gpio_sig_map.h); channel n is this + n.
pub const RMT_SIG_OUT0: u32 = 71;
pub const ROM_LOW: u32 = 0x4000_0000;
pub const ROM_HIGH: u32 = 0x4005_0000;
pub const SRAM_LOW: u32 = 0x4080_0000;
pub const SRAM_HIGH: u32 = 0x4088_0000;
pub const LP_SRAM_LOW: u32 = 0x5000_0000;
pub const LP_SRAM_HIGH: u32 = 0x5000_4000;
/// The LP core's reset PC: the 128-byte vector table sits at the LP SRAM base and
/// `.text.vectors` (the reset vector) links at +0x80 (IDF v5.5.4
/// components/ulp/ld/lp_core_riscv.ld: "Default reset vector must link to offset 0x80";
/// ENTRY(reset_vector) in components/ulp/lp_core/lp_core/start.S). The C6 has no LP ROM
/// (components/esp_rom/esp32c6/esp_rom_caps.h defines no ESP_ROM_HAS_LP_ROM), so the HP core
/// loads the LP binary at the base and this is where the LP core starts.
pub const LP_RESET_VECTOR: u32 = LP_SRAM_LOW + 0x80;
/// The LP core clock: LP_FAST from the RC oscillator, budgeted at 16 MHz (IDF v5.5.4
/// components/ulp/lp_core/lp_core/lp_core_utils.c: LP_CORE_CPU_FREQUENCY_HZ 16000000 for
/// CONFIG_RTC_FAST_CLK_SRC_RC_FAST, the default). The pump runs one LP instruction per
/// CPU_HZ / LP_HZ = 10 HP cycles.
pub const LP_HZ: u64 = 16_000_000;
pub const FLASH_LOW: u32 = 0x4200_0000;
pub const FLASH_HIGH: u32 = 0x4300_0000;
pub const MMU_ENTRIES: usize = 256;
/// bit 9 marks an entry valid; bits 8:0 are the flash page
pub const MMU_VALID: u32 = 1 << 9;
/// SPI0 registers the MMU is driven through (IDF v5.5.4 soc/esp32c6/register/soc/spi_mem_reg.h:3002-3018)
pub const SPI_MMU_ITEM_CONTENT: u32 = 0x37c;
pub const SPI_MMU_ITEM_INDEX: u32 = 0x380;
pub const SPI_MMU_POWER_CTRL: u32 = 0x384;
/// Frames `radio154_take` may wait for a host: at ~1 ms of air time each, far more than
/// a host draining after every run slice can leave behind, and a bound on the queue a
/// host that never drains can grow.
const RADIO154_QUEUE: usize = 1024;

/// Decoded-code versions (`Bus::page_versions`, EX265): one counter per 256-byte page of HP SRAM,
/// then of LP SRAM, one for the mask ROM and one for everything the flash window shows. HP SRAM
/// has one address for instruction and data access (IDF v5.5.4 soc/esp32c6/include/soc/soc.h:162-165,
/// SOC_IRAM_LOW == SOC_DRAM_LOW), and so has LP SRAM (:166-168), so a page has one version.
pub(crate) const SRAM_PAGES: usize = ((SRAM_HIGH - SRAM_LOW) >> VPAGE_SHIFT) as usize;
const LP_PAGES: usize = ((LP_SRAM_HIGH - LP_SRAM_LOW) >> VPAGE_SHIFT) as usize;
const ROM_CODE: usize = SRAM_PAGES + LP_PAGES;
const FLASH_CODE: usize = ROM_CODE + 1;
const CODE_PAGES: usize = FLASH_CODE + 1;
/// Every bus starts its versions where no earlier bus's can still be.
static CODE_EPOCH: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// A write of `n` bytes at `addr` into the memory at `base` whose page versions are `ver`: move
/// the versions of the pages it touches, and of the page before when it reaches into its first
/// three bytes (a four-byte instruction there starts on that page). Addresses outside are ignored.
#[inline(always)]
pub(crate) fn bump_code(ver: &mut [u32], base: u32, addr: u32, n: usize) {
    let Some(off) = addr.checked_sub(base) else { return };
    let first = (off.saturating_sub(PREV_PAGE_BYTES) >> VPAGE_SHIFT) as usize;
    let last = ((off as usize).saturating_add(n.max(1) - 1)) >> VPAGE_SHIFT;
    for v in ver.iter_mut().take(last.saturating_add(1)).skip(first) { *v = v.wrapping_add(1); }
}

/// A GDMA OUT walk over HP SRAM whose descriptor write-backs move the code versions.
struct VersionedOut<'a> { out: esp_periph::gdma::SramOut<'a>, ver: &'a mut [u32] }
impl esp_periph::gdma::OutMemory for VersionedOut<'_> {
    fn out_channel(&mut self) -> &mut esp_periph::gdma::GdmaOutCh { self.out.out_channel() }
    fn word(&mut self, address: u32) -> Result<u32, Fault> { self.out.word(address) }
    fn append(&mut self, address: u32, count: usize, out: &mut Vec<u8>) -> Result<(), (u32, Fault)> { self.out.append(address, count, out) }
    fn writeback(&mut self, address: u32, value: u32) -> Result<(), Fault> {
        self.out.writeback(address, value)?;
        bump_code(self.ver, SRAM_LOW, address, 4);
        Ok(())
    }
}

pub struct SocBus {
    pub ble: crate::ble::Ble,
    pub rom: Vec<u8>,
    pub sram: Vec<u8>,
    pub lp_sram: Vec<u8>,
    pub flash: Vec<u8>,
    pub mmu: [u32; MMU_ENTRIES],
    pub mmu_index: u32,
    /// SPI_MEM_MMU_POWER_CTRL: bits 4:3 select the page size (0 = 64 KB, 1 = 32, 2 = 16, 3 = 8)
    pub mmu_power_ctrl: u32,
    pub periph: Peripherals,
    /// `Bus::page_versions`: see `CODE_PAGES`. Code that changes `sram`, `lp_sram`, `rom`,
    /// `flash` or `mmu` directly instead of through the bus calls `invalidate_code`.
    pub(crate) code_ver: Vec<u32>,
    /// a bare module: nothing on the pins
    pub board: esp_soc::Board,
    pub(crate) uart_pins: bool,
    pub cycles: u64,
    pub last_fault: Option<(u32, bool)>,
    /// a peripheral write may have moved an interrupt line: re-derive before the next instruction
    pub irq_dirty: bool,
    /// A UART interrupt enable was written: its level is presented after the delivery latency (see `periph_write`).
    ena_latency: esp_periph::uart::EnaLatency,
    /// Host input is queued on a UART or an INT_ENA latency is pending: the only time the tick and the idle
    /// deadline look at the UARTs, so an ordinary run pays one flag test for them.
    pub(crate) uart_busy: bool,
    /// GPIO edges for observers, while one wants them: (cycle, pin, level)
    pub gpio_events: Option<Vec<(u64, u8, bool)>>,
    /// IEEE 802.15.4 frames the radio started sending (guest TX and hardware ACKs, PSDU
    /// without FCS), queued at the cycle each starts for a host relay (`radio154_take`),
    /// each with the radio's channel (11..=26) captured at that start. Always on and
    /// capped: a host that never drains loses frames past the cap, never memory.
    /// `radio154_ack_seen` is the radio's `ack_tx_count` at the last ACK queued, so an
    /// ACK (which starts inside the radio tick) is queued once, in `devices`.
    radio154_tx: Vec<(u8, Vec<u8>)>,
    radio154_ack_seen: u64,
    pub debug: esp_soc::DebugFlags,
    board_edges: bool,
    /// The LP core hart, pumped from `tick` at LP_HZ (see `pump_lp`). `None` until the first
    /// PMU wake (HP trigger or LP-timer alarm with the source enabled in PWR1.wakeup_en);
    /// held in reset again by a chip reboot, where HP firmware reloads and re-runs it.
    pub lp_cpu: Option<Cpu>,
    /// HP cycles accumulated toward LP instructions (10 HP cycles = 1 LP cycle)
    pub(crate) lp_acc: u64,
    /// The LP core asked PMU to sleep it (PWR1.sleep_req with slp_stall_en): not pumped
    /// until a wakeup source enabled in PWR1.wakeup_en fires.
    pub(crate) lp_asleep: bool,
    /// slp_reset_en sampled when the sleep was taken: wake restarts at the reset vector
    /// instead of resuming after the sleep request.
    pub(crate) lp_sleep_reset: bool,
    /// HP sleep state (sleep.rs): 0 awake, 1 light, 2 deep; set at PMU
    /// SLP_WAKEUP_CNTL0.SLEEP_REQ, cleared by the wake that ends it.
    pub(crate) sleep_mode: u8,
    /// LP instructions the pump has retired (the end-of-run report's LP figure; `Machine`
    /// counts only the HP core, so goldens are untouched)
    pub lp_steps: u64,
    /// LP UART console stream (slot 3 of `console_take`) is at a line start: the next byte
    /// gets the `[lp] ` source tag (see `soc.rs`)
    pub(crate) lp_line_start: bool,
}

impl SocBus {
    /// Attach controller devices and restore inputs driven by the persistent board.
    pub fn attach_board_devices(&mut self) {
        if self.board.uses_gpio_waveform() {
            self.board.gpio_waveform_at(self.cycles, esp_soc::pins::ChipPins::C6.routes(&self.periph.gpio, &self.periph.io_mux));
        }
        self.uart_pins = self.board.uses_uart_pins();
        self.board_edges = self.board.uses_gpio_edges();
        for (bus, address, device) in self.board.i2c_devices() {
            if bus == 0 { self.periph.i2c.attach(address, device); }
        }
        for (pin, level) in self.board.input_levels() {
            self.irq_dirty |= self.periph.gpio.set_input(pin, level);
        }
        for pin in self.board.released_inputs() { esp_soc::SocBus::gpio_release_input(self, pin); }
    }

    pub fn new(flash_size: usize, mac: [u8; 6]) -> Self {
        SocBus {
            ble: Default::default(),
            rom: vec![0; (ROM_HIGH - ROM_LOW) as usize],
            sram: vec![0; (SRAM_HIGH - SRAM_LOW) as usize],
            lp_sram: vec![0; (LP_SRAM_HIGH - LP_SRAM_LOW) as usize],
            flash: vec![0xff; flash_size],
            mmu: [0; MMU_ENTRIES], mmu_index: 0, mmu_power_ctrl: 0,
            periph: Peripherals::new(mac), code_ver: vec![CODE_EPOCH.fetch_add(1 << 20, std::sync::atomic::Ordering::Relaxed); CODE_PAGES], board: Box::new(esp_soc::NoBoard), uart_pins: false,
            cycles: 0, last_fault: None, irq_dirty: true, ena_latency: Default::default(), uart_busy: false, gpio_events: None,
            radio154_tx: Vec::new(), radio154_ack_seen: 0, debug: Default::default(), board_edges: false,
            lp_cpu: None, lp_acc: 0, lp_asleep: false, lp_sleep_reset: false, sleep_mode: 0, lp_steps: 0, lp_line_start: true,
        }
    }

    /// A fresh LP hart at its reset vector: the same RV32IMAC core as the HP core (the LP
    /// toolchain is `-march=rv32imac_zicsr_zifencei`, IDF v5.5.4
    /// components/ulp/cmake/toolchain-lp-core-riscv.cmake), hartid 1.
    fn new_lp_cpu() -> Cpu {
        let mut c = Cpu::new_rv32imac();
        c.hartid = 1;
        c.vec_always = true;   // start.S writes mtvec mode 0; entry 30 is the IRQ handler anyway
        c.pc = LP_RESET_VECTOR;
        c
    }

    /// LP start/wake transitions, evaluated at pump boundaries: a PMU HP trigger (raw bit,
    /// PWR1.wakeup_en bit 0) or an LP-timer alarm (raw bit, wakeup_en bit 4) powers the core
    /// up from held, or wakes it from sleep — restarting at the reset vector when slp_reset_en
    /// was set at sleep entry, resuming in place otherwise. LP UART/IO/ETM wakeups have no
    /// modelled source yet.
    fn lp_wake_check(&mut self) {
        let pmu = &self.periph.pmu;
        let hp_wake = pmu.lp_wakeup_en & 1 != 0 && pmu.lp_int_raw & (1 << 31) != 0;
        let tim_wake = pmu.lp_wakeup_en & (1 << 4) != 0 && self.periph.lpsys.lp_raw & (1 << 31) != 0;
        if let Some(cpu) = &mut self.lp_cpu {
            if self.lp_asleep && (hp_wake || tim_wake) {
                self.lp_asleep = false;
                self.periph.pmu.lp_int_raw |= 1 << 20;   // LP_CPU_WAKEUP
                if self.lp_sleep_reset {
                    Cpu::reset(cpu);
                    cpu.pc = LP_RESET_VECTOR;
                }
            }
        } else if hp_wake || tim_wake {
            self.lp_cpu = Some(Self::new_lp_cpu());
            self.lp_asleep = false;
            self.periph.pmu.lp_int_raw |= 1 << 20;
        }
        self.periph.pmu.lp_stall = self.lp_asleep;
        self.periph.pmu.lp_waiti = self.lp_cpu.as_ref().is_some_and(|c| c.waiting);
    }

    /// Run the LP core for this tick's share of its 16 MHz clock: one LP instruction per
    /// CPU_HZ / LP_HZ HP cycles, with the fractional remainder carried across ticks. The
    /// hart is taken out of the bus for the pump (its own accesses re-enter through `Bus`)
    /// and put back before returning; a `sleep_req` the LP core writes mid-pump stops the
    /// pump at the next instruction boundary. Nothing here runs while the LP core is held
    /// or asleep, so an unused LP core costs one `Option` test per tick.
    fn pump_lp(&mut self, hp_cycles: u64) {
        self.lp_wake_check();
        if self.lp_cpu.is_none() || self.lp_asleep { return; }
        self.lp_acc += hp_cycles;
        let steps = self.lp_acc / (crate::periph::CPU_HZ / LP_HZ);
        self.lp_acc %= crate::periph::CPU_HZ / LP_HZ;
        let mut left = steps.min(u32::MAX as u64) as u32;
        let mut cpu = self.lp_cpu.take().unwrap();
        while left > 0 {
            // Single interrupt vector (SOC_LP_CORE_SINGLE_INTERRUPT_VECTOR, IDF v5.5.4
            // components/soc/esp32c6/include/soc/soc_caps.h): every LP source routes to
            // mtvec + 4*30. The core gates on mstatus.MIE itself; presentation additionally
            // requires mie bit 30, which is also what lets WFI wake on a pending source.
            let src = self.periph.lp_interrupt_source();
            cpu.set_irq(if src != 0 && cpu.mie & (1 << 30) != 0 { Some(30) } else { None });
            if cpu.waiting && cpu.irq.is_none() {
                // WFI with nothing pending: the LP clock runs on (mcycle keeps counting)
                // but no instruction retires.
                cpu.advance_cycles(left);
                break;
            }
            let before = cpu.insn_count;
            let slice = if src != 0 && cpu.irq.is_none() { 1 } else { left };
            let (used, _trap) = cpu.run(self, slice);
            self.lp_steps += cpu.insn_count - before;
            left -= used.min(left);
            if used == 0 { break; }
            if self.periph.pmu.sleep_req {
                self.periph.pmu.sleep_req = false;
                if self.periph.pmu.slp_stall_en() {
                    self.lp_asleep = true;
                    self.lp_sleep_reset = self.periph.pmu.slp_reset_en();
                    break;
                }
            }
        }
        self.periph.pmu.lp_waiti = cpu.waiting;
        self.periph.pmu.lp_stall = self.lp_asleep;
        self.lp_cpu = Some(cpu);
    }

    /// Decoded code may no longer match anything: after changing memory or the MMU from outside
    /// the guest's own accesses.
    pub fn invalidate_code(&mut self) { for v in &mut self.code_ver { *v = v.wrapping_add(1); } }
    /// What the flash window shows may have changed: the array or the MMU.
    pub(crate) fn invalidate_flash_code(&mut self) { self.code_ver[FLASH_CODE] = self.code_ver[FLASH_CODE].wrapping_add(1); }
    /// `n` bytes at `addr` changed outside a guest store: move the versions of what they overlap.
    fn bump_range(&mut self, addr: u32, n: usize) {
        let end = u64::from(addr) + n.max(1) as u64;
        for (low, high, pages) in [(SRAM_LOW, SRAM_HIGH, 0..SRAM_PAGES), (LP_SRAM_LOW, LP_SRAM_HIGH, SRAM_PAGES..ROM_CODE), (ROM_LOW, ROM_HIGH, ROM_CODE..ROM_CODE + 1)] {
            if u64::from(low) >= end || addr >= high { continue; }
            let start = addr.max(low);
            if low == ROM_LOW { self.code_ver[ROM_CODE] = self.code_ver[ROM_CODE].wrapping_add(1); }
            else { bump_code(&mut self.code_ver[pages], low, start, (end.min(u64::from(high)) - u64::from(start)) as usize); }
        }
    }

    /// A guest store of the low `n` bytes of `v` to HP or LP SRAM, moving its pages' versions.
    /// False where there is no writable memory (the caller faults).
    #[inline(always)]
    fn store(&mut self, addr: u32, v: u32, n: usize) -> bool {
        let (mem, ver, base) = match addr {
            SRAM_LOW..SRAM_HIGH => (&mut self.sram[..], &mut self.code_ver[..SRAM_PAGES], SRAM_LOW),
            LP_SRAM_LOW..LP_SRAM_HIGH => (&mut self.lp_sram[..], &mut self.code_ver[SRAM_PAGES..ROM_CODE], LP_SRAM_LOW),
            _ => return false,
        };
        let o = (addr - base) as usize;
        let Some(dst) = mem.get_mut(o..o + n) else { return false };
        dst.copy_from_slice(&v.to_le_bytes()[..n]);
        bump_code(ver, base, addr, n);
        true
    }

    /// log2 of the MMU page size
    #[inline]
    pub fn page_shift(&self) -> u32 { 16 - ((self.mmu_power_ctrl >> 3) & 3) }

    /// Resolve to (buffer, offset, writable). The flash window goes through the MMU.
    fn resolve(&mut self, addr: u32) -> Option<(&mut Vec<u8>, usize, bool)> {
        match addr {
            SRAM_LOW..=0x4087_FFFF => Some((&mut self.sram, (addr - SRAM_LOW) as usize, true)),
            ROM_LOW..=0x4004_FFFF => Some((&mut self.rom, (addr - ROM_LOW) as usize, false)),
            LP_SRAM_LOW..=0x5000_3FFF => Some((&mut self.lp_sram, (addr - LP_SRAM_LOW) as usize, true)),
            FLASH_LOW..=0x42FF_FFFF => {
                let shift = self.page_shift();
                let idx = ((addr - FLASH_LOW) >> shift) as usize;
                if idx >= MMU_ENTRIES { return None; }
                let entry = self.mmu[idx];
                if entry & MMU_VALID == 0 { return None; }
                let off = (((entry & 0x1ff) as usize) << shift) + (addr & ((1 << shift) - 1)) as usize;
                if off < self.flash.len() { Some((&mut self.flash, off, false)) } else { None }
            }
            _ => None,
        }
    }

    /// The four bytes `fetch` returns at `pc`; past the end of a backing buffer they read as zero.
    /// One word read when the whole window is in the buffer.
    #[inline(always)]
    fn fetch_bytes(&mut self, pc: u32) -> Option<[u8; 4]> {
        match self.resolve(pc) {
            Some((b, o, _)) if o < b.len() => {
                if let Some(w) = b.get(o..o + 4) { return Some([w[0], w[1], w[2], w[3]]); }
                let mut r = [0u8; 4];
                for i in 0..4 { if o + i < b.len() { r[i] = b[o + i]; } }
                Some(r)
            }
            _ => None,
        }
    }

    #[inline]
    fn is_periph(addr: u32) -> bool { (PERIPH_BASE..PERIPH_END).contains(&addr) || (CPU_SUB_BASE..CPU_SUB_END).contains(&addr) }

    fn periph_read(&mut self, addr: u32, size: u32) -> u32 {
        // IDF v5.5.4 components/soc/esp32c6/register/soc/gpio_reg.h: GPIO_IN/IN1.
        if self.board_edges && matches!(addr & !3, 0x6009_103c | 0x6009_1040) { self.irq_dirty |= esp_soc::gpio::deliver_board_inputs(&mut *self.board, &mut self.periph.gpio, &mut self.gpio_events, self.cycles); }
        let w = if (CPU_SUB_BASE..CPU_SUB_END).contains(&addr) {
            self.periph.cpu_sub_read(addr - CPU_SUB_BASE)
        } else if (addr & !0xfff) == PERIPH_BASE + 0x2000 && matches!(addr & 0xfff, SPI_MMU_ITEM_CONTENT | SPI_MMU_ITEM_INDEX | SPI_MMU_POWER_CTRL) {
            match addr & 0xfff {
                SPI_MMU_ITEM_CONTENT => self.mmu[(self.mmu_index as usize) & (MMU_ENTRIES - 1)],
                SPI_MMU_ITEM_INDEX => self.mmu_index,
                _ => self.mmu_power_ctrl,
            }
        } else {
            // USB FIFO reads can present the next packet and raise RECV_PKT before tick.
            // IDF v5.5.4 components/soc/esp32c6/register/soc/usb_serial_jtag_reg.h:
            // EP1_REG (+0), SERIAL_OUT_RECV_PKT_INT_RAW (bit 2).
            self.irq_dirty |= addr & !3 == 0x6000_f000;
            let uart = match addr & !3 { 0x6000_0000 => Some(0), 0x6000_1000 => Some(1), _ => None };
            let before = uart.map(|i| self.periph.uart[i].irq());
            let w = self.periph.read32(addr & !3);
            // RXFIFO_FULL follows the FIFO level (`Uart::read`): the mask ROM's shared UART handler reads one FIFO and
            // never clears the interrupt, so a falling level must reach the CPU.
            if let (Some(i), Some(before)) = (uart, before) { self.irq_dirty |= self.periph.uart[i].irq() != before; }
            w
        };
        match size { 1 => (w >> ((addr & 3) * 8)) & 0xff, 2 => (w >> ((addr & 2) * 8)) & 0xffff, _ => w }
    }

    fn periph_write(&mut self, addr: u32, v: u32, size: u32) {
        let a = addr & !3;
        let merge = |old: u32| match size {
            4 => v,
            1 => { let sh = (addr & 3) * 8; (old & !(0xff << sh)) | ((v & 0xff) << sh) }
            _ => { let sh = (addr & 2) * 8; (old & !(0xffff << sh)) | ((v & 0xffff) << sh) }
        };
        if (CPU_SUB_BASE..CPU_SUB_END).contains(&a) {
            let old = self.periph.cpu_sub_read(a - CPU_SUB_BASE);
            self.periph.cpu_sub_write(a - CPU_SUB_BASE, merge(old));
            self.irq_dirty = true;
            return;
        }
        if (a & !0xfff) == PERIPH_BASE + 0x2000 {
            match a & 0xfff {
                // What the flash window shows changes with an entry or the page size.
                SPI_MMU_ITEM_CONTENT => {
                    let e = &mut self.mmu[(self.mmu_index as usize) & (MMU_ENTRIES - 1)];
                    let new = merge(*e) & 0x7ff;
                    if new != *e { *e = new; self.invalidate_flash_code(); }
                    return;
                }
                SPI_MMU_ITEM_INDEX => { self.mmu_index = merge(self.mmu_index) & 0xff; return; }
                SPI_MMU_POWER_CTRL => {
                    let new = merge(self.mmu_power_ctrl);
                    if new != self.mmu_power_ctrl { self.mmu_power_ctrl = new; self.invalidate_flash_code(); }
                    return;
                }
                _ => {}
            }
        }
        // A sub-word store to a UART FIFO must not read (pop) a received byte to merge into.
        let v = if size == 4 { v } else if matches!(a, 0x6000_0000 | 0x6000_1000) { merge(0) } else { merge(self.periph.read32(a)) };
        let ena_port = match a { 0x6000_000c => Some(0), 0x6000_100c => Some(1), _ => None };
        let old_ena = ena_port.map_or(0, |i| self.periph.uart[i].int_ena);
        let old_drive = (self.periph.gpio.enable, self.periph.gpio.out);
        self.periph.write32(a, v);
        // PMU HP_LP_CPU_COMM pulses (IDF v5.5.4 hal/lp_core_ll.h `lp_core_ll_hp_wake_lp` and
        // ulp_lp_core_utils.c `ulp_lp_core_wakeup_main_processor`): an HP trigger latches the
        // LP-side SW raw (the same bit that wakes a sleeping LP core from the pump's wake
        // check), an LP trigger latches the HP-side SW raw behind interrupt source 13. Both
        // cores share the raw latches; each side clears only its own through INT_CLR.
        if self.periph.pmu.hp_trigger { self.periph.pmu.hp_trigger = false; self.periph.pmu.lp_int_raw |= 1 << 31; }
        if self.periph.pmu.lp_trigger { self.periph.pmu.lp_trigger = false; self.periph.pmu.hp_int_raw |= 1 << 29; }
        // HP sleep-entry hook (sleep.rs): PMU SLP_WAKEUP_CNTL0.SLEEP_REQ write
        // (0x600B_0000 + 0x120 bit 31, pmu_reg.h:2257-2267), decode on write only
        if a == 0x600B_0120 && v & (1 << 31) != 0 { self.enter_sleep(); }
        if matches!(a & !0xfff, 0x6009_0000 | 0x6009_1000) && self.board.uses_gpio_waveform() {
            self.board.gpio_waveform_at(self.cycles, esp_soc::pins::ChipPins::C6.routes(&self.periph.gpio, &self.periph.io_mux));
        }
        if self.periph.sha.dma_pending { self.sha_dma_write(a); }
        if matches!(a >> 12, 0x60015 | 0x60080) || a == PERIPH_BASE + 0x960ac { self.parlio_dma_write(a); }
        if a >> 12 == 0x60017 { self.sdio_slc_write(); }
        if old_drive != (self.periph.gpio.enable, self.periph.gpio.out) {
            self.deliver_gpio_output();
        }
        if let Some(port) = match a { 0x60000000 => Some(0), 0x60001000 => Some(1), _ => None } {
            if self.uart_pins { self.board.uart_tx(self.cycles, self.periph.uart_route(port), v as u8); }
        }
        // A SPI flash command must complete before the guest reads its result (see the C3 notes:
        // running it at the quantum boundary loses the race and reads back zeros).
        if self.periph.spi_exec { self.run_spi(); }
        // TX_START / ENHACK_GENERATE_DONE_NOTIFY: the radio's DMA reads the frame now, at
        // the instruction that asked for it (the enhack fetch flags no start: the guest
        // ACK goes out at the turnaround, through the ACK path in `devices`)
        if self.periph.radio.tx_request.is_some() { self.radio_tx_fetch(); }
        if self.periph.radio.enhack_request.is_some() { self.radio_enhack_fetch(); }
        // A GP-SPI transfer reaches the board now, after the GPIO edges that preceded it: the
        // display's D/C line is a GPIO the driver sets right before each transaction.
        if self.periph.spi2.dma_tx_pending.is_some() { self.spi2_dma_tx(); }
        if self.periph.spi2.has_pending_transfer() || !self.periph.gpio.changes.is_empty() { self.deliver_board_events(); }
        if self.periph.spi2.slave_dma_busy() { self.spi2_slave_dma_step(); } // GP-SPI slave DMA (flagged): USR arm or link start
        // A GDMA write (block 0x80, 0x6008_0000) can be the last step before queued DIGI words
        // can move, as on the C3: drain into the trigger-8 channel in the same write.
        if a >> 12 == 0x60080 && self.periph.adc.digi_fifo_len() != 0 && self.periph.gdma.gdma.adc_in_armed() { self.adc_dma_step(); }
        // Interrupt delivery has latency on silicon. The mask ROM's uart_buff_switch enables a UART's interrupt just before
        // it stores which UART its handler serves; an immediate interrupt runs the handler for the previous one.
        match ena_port {
            Some(i) => { if self.ena_latency.on_write(old_ena, self.periph.uart[i].int_ena) { self.irq_dirty = true; } else { self.uart_busy = true; } }
            None => self.irq_dirty = true,
        }
    }

    /// SHA DMA after a write, out of line so idle MMIO writes test only `dma_pending`.
    /// IDF v5.5.5 components/soc/esp32c6/include/soc/gdma_channel.h:15: SHA trigger 7.
    /// Bases: the same version's register/soc/reg_base.h:39-42.
    /// SHA and GDMA writes are the only events that can make this transfer ready.
    #[cold]
    #[inline(never)]
    fn sha_dma_write(&mut self, a: u32) {
        if !matches!(a & !0xfff, 0x6008_9000 | 0x6008_0000) { return; }
        if let Some(ch) = self.periph.gdma.gdma.out_channel_for(7) {
            let out = esp_periph::gdma::SramOut { base: SRAM_LOW, bytes: &mut self.sram, channel: &mut self.periph.gdma.gdma.out[ch] };
            self.periph.sha.dma_step(&mut VersionedOut { out, ver: &mut self.code_ver[..SRAM_PAGES] });
        }
    }

    /// A word of SRAM for the DMA engines (descriptors and buffers live there).
    fn sram32(&self, addr: u32) -> u32 {
        let o = addr.wrapping_sub(SRAM_LOW) as usize;
        if o.checked_add(4).is_some_and(|end| end <= self.sram.len()) { u32::from_le_bytes(self.sram[o..o + 4].try_into().unwrap()) } else { 0 }
    }

    /// The 802.15.4 TX DMA: `buf[0]` is the PSDU length including the 2-byte FCS the hardware
    /// appends, `buf[1..]` the MAC frame. A buffer outside SRAM or a length under 2 is a driver
    /// bug on real silicon too; here it is reported and the transmission carries no bytes.
    /// `tx_loaded` runs the TX security engine over the fetched copy first (when
    /// `tx_security_en` is programmed) and holds the frame as it goes on the air in
    /// `tx_frame` — that, not the plaintext SRAM copy, is queued for the host; a
    /// security refusal leaves `tx_frame` empty and queues nothing.
    fn radio_tx_fetch(&mut self) {
        let Some(addr) = self.periph.radio.tx_request.take() else { return };
        let psdu = self.radio_fetch_at(addr);
        if psdu.is_empty() { eprintln!("[802.15.4] TX_START with an empty or unmapped frame at {:#010x}", addr); }
        self.periph.radio.tx_loaded(psdu);
        let on_air = self.periph.radio.tx_frame.clone();
        self.radio154_push(on_air);
    }

    /// The frame at a `DMA_TX_ADDR` (see `radio_tx_fetch` for the layout), for a normal TX
    /// and for a guest-generated enhanced ACK alike: the guest's length byte is taken as
    /// written, never trusted past the end of SRAM.
    fn radio_fetch_at(&self, addr: u32) -> Vec<u8> {
        let o = addr.wrapping_sub(SRAM_LOW) as usize;
        match self.sram.get(o) {
            Some(&len) => {
                let mac = (len & 0x7f).saturating_sub(2) as usize;
                if o.checked_add(1 + mac).is_some_and(|end| end <= self.sram.len()) { self.sram[o + 1..o + 1 + mac].to_vec() } else { Vec::new() }
            }
            None => Vec::new(),
        }
    }

    /// `ENHACK_GENERATE_DONE_NOTIFY` (0x7c) in the radio's `TxAck` for a version-2 AR
    /// frame: fetch the guest's generated enhanced ACK at `DMA_TX_ADDR` into the ACK
    /// slot. It is neither queued nor flagged here — the radio sends it at the
    /// turnaround through the ACK path (`ack_tx_count`, tapped in `devices`), so exactly
    /// one ACK starts and `tx_started` still belongs to that start. An empty fetch
    /// keeps the synthesised ACK.
    fn radio_enhack_fetch(&mut self) {
        let Some(addr) = self.periph.radio.enhack_request.take() else { return };
        let psdu = self.radio_fetch_at(addr);
        if psdu.is_empty() { eprintln!("[802.15.4] ENHACK_GENERATE_DONE_NOTIFY with an empty or unmapped frame at {:#010x}: synthesised ACK kept", addr); return; }
        self.periph.radio.enhack_loaded(psdu);
    }

    /// The 802.15.4 RX DMA: the completed frame, RSSI and LQI go where `DMA_RX_ADDR` points.
    fn radio_rx_store(&mut self) {
        let Some((addr, buf)) = self.periph.radio.rx_write.take() else { return };
        let o = addr.wrapping_sub(SRAM_LOW) as usize;
        if o.checked_add(buf.len()).is_some_and(|end| end <= self.sram.len()) { self.sram[o..o + buf.len()].copy_from_slice(&buf); bump_code(&mut self.code_ver[..SRAM_PAGES], SRAM_LOW, addr, buf.len()); }
        else { eprintln!("[802.15.4] RX_DONE: DMA_RX_ADDR {:#010x} is not in SRAM, frame lost", addr); }
    }

    /// A frame from the medium (MAC header + payload, no FCS): started `Some(cycles)` ago (RX_DONE
    /// when its air time is up) or complete now (`None`; the buffer is written before the next
    /// instruction). Returns whether the radio took it; the interrupt lines are re-derived before
    /// the next instruction either way.
    pub fn radio_receive(&mut self, frame: &[u8], rssi: i8, lqi: u8, started_ago: Option<u64>) -> bool {
        let taken = self.periph.radio.receive(frame, rssi, lqi, started_ago);
        if self.periph.radio.rx_write.is_some() { self.radio_rx_store(); }
        self.irq_dirty = true;
        taken
    }

    /// Queue one started 802.15.4 frame for `radio154_take`, with the channel it started
    /// on (the radio's channel now): at most `RADIO154_QUEUE` wait (a host that never
    /// drains drops the excess, as the WiFi relay queues do).
    fn radio154_push(&mut self, frame: Vec<u8>) {
        if !frame.is_empty() && self.radio154_tx.len() < RADIO154_QUEUE {
            let ch = self.periph.radio.channel();
            self.radio154_tx.push((ch, frame));
        }
    }

    /// Inject one frame (MAC header + payload, no FCS) as if it started on the air now:
    /// `receive` with `started_ago = Some(0)`, so SFD and RX_DONE land at their air
    /// times after this cycle, as a transmission heard `now` would. Returns whether
    /// the radio took it (listening and past the address filter, or the awaited ACK).
    pub fn radio154_receive(&mut self, frame: &[u8], rssi: i8, lqi: u8) -> bool {
        self.radio_receive(frame, rssi, lqi, Some(0))
    }

    /// `radio154_receive` on one channel: 0 takes any channel (the radio's current one,
    /// as `radio154_receive` does); another channel is not delivered at all — no frame,
    /// no ACK — as on a real medium tuned elsewhere. Returns whether the radio took it.
    pub fn radio154_receive_ch(&mut self, frame: &[u8], rssi: i8, lqi: u8, channel: u8) -> bool {
        if channel != 0 && channel != self.periph.radio.channel() { return false; }
        self.radio154_receive(frame, rssi, lqi)
    }

    /// Drain the 802.15.4 frames the radio started sending since the last call, in
    /// transmit order (guest TX and hardware ACKs alike, PSDU without FCS), each with
    /// the channel it started on. The queue is also filled when nobody calls this, up
    /// to `RADIO154_QUEUE` frames.
    pub fn radio154_take(&mut self) -> Vec<(u8, Vec<u8>)> { std::mem::take(&mut self.radio154_tx) }

    /// GP-SPI2's MOSI data phase through the GDMA out-channel bound to it (trigger 0): walk the
    /// descriptor chain, hand the bytes to the SPI model, and complete the channel.
    /// Bytes of HP SRAM for the WiFi MAC's DMA, or nothing if the range is not all SRAM.
    fn sram_bytes(&self, addr: u32, len: usize) -> Option<&[u8]> {
        let o = addr.wrapping_sub(SRAM_LOW) as usize;
        o.checked_add(len).filter(|&end| end <= self.sram.len()).map(|end| &self.sram[o..end])
    }
    fn sram_store(&mut self, addr: u32, data: &[u8]) -> bool {
        let o = addr.wrapping_sub(SRAM_LOW) as usize;
        match o.checked_add(data.len()).filter(|&end| end <= self.sram.len()) {
            Some(end) => { self.sram[o..end].copy_from_slice(data); bump_code(&mut self.code_ver[..SRAM_PAGES], SRAM_LOW, addr, data.len()); true }
            None => false,
        }
    }
    fn now_us(&self) -> u64 { self.cycles / (crate::periph::CPU_HZ / 1_000_000) }
    /// CPU cycles until `now_us` reads `at_us`.
    pub(crate) fn cycles_until_us(&self, at_us: u64) -> u64 { at_us.saturating_mul(crate::periph::CPU_HZ / 1_000_000).saturating_sub(self.cycles) }

    /// WiFi transmit: the frames the library queued come out of their descriptors (word 0 bits
    /// 27:14 the packet's length, word 1 the packet), complete at once, and go to the access point; what
    /// it passes on as data goes to the network behind it.
    fn wifi_tx_step(&mut self) {
        let now_us = self.now_us();
        for (queue, low) in std::mem::take(&mut self.periph.wifi_mac.tx_pending) {
            let desc = self.periph.wifi_mac.addr(low);
            let (dw0, pkt) = (self.sram32(desc), self.sram32(desc.wrapping_add(4)));
            // The packet is an 8-byte hardware header (word 0 bits 13:0 the frame's length) and the frame.
            const TX_HEADER: usize = 8;
            let packet = self.sram_bytes(pkt, ((dw0 >> 14) & 0x3fff) as usize).unwrap_or_default();
            let len = packet.get(..4).map_or(0, |w| (u32::from_le_bytes(w.try_into().unwrap()) & 0x3fff) as usize);
            let frame = packet.get(TX_HEADER..TX_HEADER + len).unwrap_or_default().to_vec();
            if frame.is_empty() && !packet.is_empty() { eprintln!("[wifi] TX queue {}: a {}-byte packet whose header says {} bytes of frame; not sent", queue, packet.len(), len); }
            if self.periph.wifi_mac.log || self.debug.has("wifi-frames") { eprintln!("[wifi] TX queue {} desc {:#010x} {}", queue, desc, esp_soc::wifi::describe(&frame)); }
            let mac = &mut self.periph.wifi_mac;
            mac.tx_done(queue);
            mac.link.station_tx(&frame, now_us);
            self.irq_dirty = true;
        }
    }

    /// The virtual air: what the access point has due (beacons, responses) and what the network
    /// sends the station, one frame at a time into the RX ring, paced as on the other chips
    /// (`StationLink::next_rx`).
    fn wifi_air_step(&mut self) {
        let now_us = self.now_us();
        if self.periph.wifi_mac.link.nothing_due(now_us) { return; }
        let last_desc = self.periph.wifi_mac.link.last_rx_desc();
        let busy = last_desc != 0 && self.sram32(last_desc) & esp_soc::wifi::RX_DESC_HAS_DATA != 0;
        if let Some(frame) = self.periph.wifi_mac.link.next_rx(now_us, busy) { self.wifi_rx_deliver(&frame, now_us); }
    }

    /// One received frame into the next RX descriptor, behind the control header this MAC puts in
    /// front. The layout is the one `wDev_ProcessRxSucData` reads, which is not the public
    /// `esp_wifi_rxctrl_t`: 84 fixed bytes (byte 0 the RSSI, byte 3 bits 4 and 5 the address
    /// match, byte 8 the end state, bytes 12..15 the timestamp, bytes 33..34 bits 9:0 the length
    /// of a channel-estimate dump), that dump, then 8 bytes with the frame length (14 bits, FCS
    /// included) and the receive state, then the frame and its FCS. The library writes the
    /// channel into byte 21 itself.
    ///
    /// When the guest enabled CSI (`WifiMac::csi_enabled`), the dump is `StationLink`'s next
    /// record (synthetic or replayed), the length field and byte 39's low nibble (the
    /// reception format the library's CSI gate reads, HT) announce it, and the header's RSSI
    /// and noise floor are the record's; the guest library then strips the dump and calls the
    /// registered `wifi_csi_cb_t` itself. With CSI off the header is the 92 bytes it was.
    fn wifi_rx_deliver(&mut self, frame: &[u8], now_us: u64) {
        const RX_CTRL: usize = 92;
        let mac = &self.periph.wifi_mac;
        if mac.rx_next == 0 { self.periph.wifi_mac.link.drop_rx_unarmed(); return; }
        let desc = mac.addr(mac.rx_next);
        let log = mac.link.rx_log();
        let (dw0, buf, next) = (self.sram32(desc), self.sram32(desc.wrapping_add(4)), self.sram32(desc.wrapping_add(8)));
        let size = (dw0 & 0x3fff) as usize;
        let bare = RX_CTRL + frame.len() + 4;
        // hardware-owned, empty, and big enough (size is the low 14 bits)
        if dw0 & (1 << 31) == 0 || dw0 & (1 << 30) != 0 || size < bare { self.periph.wifi_mac.link.drop_rx(); return; }
        // the dump takes the room the descriptor leaves beside the bare frame, capped by the
        // 10-bit length field; a record that does not fit is not consumed (its frame goes bare)
        let csi = if self.periph.wifi_mac.csi_enabled() {
            let room = (size - bare).min(0x3ff);
            self.periph.wifi_mac.link.take_csi(room)
        } else { None };
        let dump_len = csi.as_ref().map_or(0, |d| d.buf.len());
        let aligned = (dump_len + 3) & !3;
        let total = bare + aligned;
        let mut words = [0u32; RX_CTRL / 4];
        let link = &self.periph.wifi_mac.link;
        let (rssi, noise) = csi.as_ref().map_or_else(|| (link.rx_meta(frame).1, -90), |d| (d.rssi, d.noise));
        words[0] = (rssi as u8 as u32) | link.rx_match(frame);   // rssi (-40 dBm for the access point; the CSI record's when CSI is on), 1 Mbps legacy; the address match (`StationLink::rx_match`)
        words[3] = now_us as u32;                                       // timestamp
        words[5] = noise as u8 as u32;                                  // noise floor (-90 dBm; the CSI record's when CSI is on)
        if dump_len > 0 {
            words[8] |= (dump_len as u32) << 8;                         // bytes 33..34: the dump length, bits 9:0
            words[9] |= 2 << 24;                                        // byte 39 low nibble: HT reception format
        }
        words[21] = (frame.len() as u32 + 4) & 0x3fff;                  // byte 84 (after any dump): the frame's length with its FCS
        words[22] = 0;                                                  // byte 88: receive state, 0 = good
        let mut b: Vec<u8> = words[..21].iter().flat_map(|w| w.to_le_bytes()).collect();
        if let Some(d) = &csi {
            b.extend_from_slice(&d.buf);
            b.resize(b.len() + aligned - dump_len, 0);
        }
        b.extend_from_slice(&words[21].to_le_bytes());                  // the frame's length with its FCS
        b.extend_from_slice(&words[22].to_le_bytes());                  // receive state, 0 = good
        b.extend_from_slice(frame);
        b.extend_from_slice(&esp_soc::wifi::fcs(frame).to_le_bytes());
        if !self.sram_store(buf, &b) { self.periph.wifi_mac.link.drop_rx(); return; }
        let filled = (dw0 & !(0x3fff << 14)) | (total as u32) << 14 | 1 << 30;           // length, has_data; size and owner stay
        self.sram_store(desc, &filled.to_le_bytes());
        self.periph.wifi_mac.rx_filled(desc, next);
        if log { eprintln!("[wifi] RX -> desc {:#010x} (was {:#010x}, next {:#010x}) buf {:#010x} {}{}", desc, dw0, next, buf, esp_soc::wifi::describe(frame), if dump_len > 0 { format!(" csi={dump_len}B") } else { String::new() }); }
        self.irq_dirty = true;
    }

    /// Finite SRAM-backed OUT transfers for SPI2, AES and PARLIO through the shared gather:
    /// one transaction per start, so the channel stops after it with OUT_TOTAL_EOF, or with
    /// OUT_DSCR_ERR on a descriptor fault. `out` keeps what was gathered before a fault.
    /// GDMA fields: IDF v5.5.4 soc/esp32c6/register/soc/gdma_reg.h:1665-1716.
    fn gather_dma_out(&mut self, ch: usize, limit: usize, out: &mut Vec<u8>) -> bool {
        let out_mem = esp_periph::gdma::SramOut { base: SRAM_LOW, bytes: &mut self.sram, channel: &mut self.periph.gdma.gdma.out[ch] };
        let result = esp_periph::gdma::gather_out(&mut VersionedOut { out: out_mem, ver: &mut self.code_ver[..SRAM_PAGES] }, limit, out);
        let c = &mut self.periph.gdma.gdma.out[ch];
        c.running = false; c.buf_pos = 0;
        match result {
            Ok(next) => { c.desc = next; c.int_raw |= 1 << 3; c.etm_fires[2] = c.etm_fires[2].saturating_add(1); }
            Err(_) => c.int_raw |= 1 << 2,
        }
        self.irq_dirty = true;
        result.is_ok()
    }

    fn spi2_dma_tx(&mut self) {
        let Some(bits) = self.periph.spi2.dma_tx_pending else { return };
        let want = (bits as usize).div_ceil(8);
        let Some(ch) = self.periph.gdma.gdma.out_channel_for(0) else { return };   // not started yet: the round's end retries
        // A malformed chain still completes the transfer with the bytes gathered before the
        // fault, as before the shared gather; GDMA additionally reports OUT_DSCR_ERR.
        let mut data = Vec::with_capacity(want);
        self.gather_dma_out(ch, want, &mut data);
        self.periph.spi2.complete_dma_tx(&data);
    }

    /// GP-SPI2 slave DMA pump (bus-level seam, mirroring the S3 `gpspi_slave_dma_one` and
    /// classic `spi_slave_dma_step`): at USR arm gather the GDMA OUT preset (trigger 0,
    /// through `gather_dma_out` like `spi2_dma_tx`) into the shared model, and after a DMA
    /// slave frame scatter the staged MOSI through the trigger-0 IN channel (`spi2_dma_rx`,
    /// with its length/SUC_EOF/owner write-back). Gated on the model's `slave_dma_busy`
    /// plus a running link per direction; a faulted gather stages an empty preset (the
    /// frame pads with ones) plus OUT_DSCR_ERR from `gather_dma_out`.
    #[cold]
    #[inline(never)]
    pub fn spi2_slave_dma_step(&mut self) {
        if self.periph.spi2.slave_dma_prepare_needed() {
            if let Some(ch) = self.periph.gdma.gdma.out_channel_for(0) {
                let want = self.periph.spi2.slave_dma_tx_len();
                if want == 0 {
                    self.periph.spi2.mark_slave_dma_prepared();
                } else {
                    let mut preset = Vec::with_capacity(want);
                    if self.gather_dma_out(ch, want, &mut preset) {
                        self.periph.spi2.stage_slave_dma_preset(preset);
                    } else {
                        self.periph.spi2.mark_slave_dma_prepared();
                    }
                }
            }
        }
        if let Some(rx) = self.periph.spi2.take_slave_dma_rx() {
            if self.periph.gdma.gdma.in_channel_for(0).is_some() {
                self.spi2_dma_rx(&rx);
            } else {
                self.periph.spi2.stage_slave_dma_rx(rx); // IN link not started: retry later
            }
        }
    }

    /// AES through GDMA (peripheral 6), which is the only way ESP-IDF's driver uses the block on
    /// this chip: the OUT chain is the input, the cipher is the shared model's, the result goes
    /// into the IN chain, each descriptor written back with its length, SUC_EOF on the last and
    /// the owner handed to the CPU. All of it happens in the round that set the trigger.
    /// Both chains are read through the shared walker (`gather_out`, `GdmaInCh::receive`).
    /// A chain that leaves SRAM or is otherwise malformed ends the input where it is: the driver
    /// sees the AES done with what was delivered (as before), and GDMA reports OUT_DSCR_ERR.
    /// A malformed or short IN chain receives the result that fits and GDMA reports IN_DSCR_ERR
    /// (with IN_DSCR_EMPTY when it ran out). Each channel stops after the transaction.
    fn aes_dma_step(&mut self) {
        self.periph.aes.dma_pending = false;
        let (out_ch, in_ch) = { let g = &self.periph.gdma.gdma; (g.out_channel_for(6), g.in_channel_for(6)) };
        if let (Some(out_ch), Some(in_ch)) = (out_ch, in_ch) {
            let mut input = Vec::new();
            self.gather_dma_out(out_ch, usize::MAX, &mut input);

            let output = self.periph.aes.transform_blocks(&input);
            let mut channel = self.periph.gdma.gdma.inp[in_ch];
            let mut irq_changed = false;
            if channel.receive(self, &output, Some(output.len() as u32), false, Self::is_periph, &mut irq_changed) {
                channel.running = false; channel.desc = 0;
            }
            self.periph.gdma.gdma.inp[in_ch] = channel;
        }
        self.periph.aes.state = 2;                                       // DONE
        self.periph.aes.int_raw |= 1;
        self.irq_dirty = true;
    }

    fn deliver_gpio_output(&mut self) {
        let ch = &self.periph.gpio.changes;
        if let Some(ev) = &mut self.gpio_events { for &(pin, level) in ch { ev.push((self.cycles, pin, level)); } }
        self.board.gpio_output_at(self.cycles, ch, self.periph.gpio.enable, self.periph.gpio.out);
        self.periph.gpio.changes.clear();
    }

    /// GPIO edges precede SPI transfers and completed RMT frames.
    fn deliver_board_events(&mut self) {
        if !self.periph.gpio.changes.is_empty() { self.deliver_gpio_output(); }
        if let Some(transfer) = self.periph.spi2.take_transfer() {
            let rx = if self.board.uses_spi_pins() {
                // IDF v5.5.4 components/soc/esp32c6/include/soc/gpio_sig_map.h:115-126,197-209;
                // register/soc/io_mux_reg.h:182-209,243-272 gives native function 2 and pins.
                let pins = esp_soc::pins::ChipPins::C6.routes(&self.periph.gpio, &self.periph.io_mux)
                    .spi_pins(&self.periph.spi2, [63, 64, 65, 68, 101, 102, 103, 104, 105], 128, &[(2, 6, 7, 2, &[16, 17, 18, 19, 20, 21])]);
                self.board.spi_transfer_pins(2, pins, &transfer.tx, transfer.rx_len)
            } else {
                self.board.spi_transfer(2, &transfer.tx, transfer.rx_len)
            };
            self.periph.spi2.finish_transfer(transfer, &rx);
            if let Some(data) = self.periph.spi2.dma_rx.take() { self.spi2_dma_rx(&data); }
        }
        if !self.periph.rmt.rmt.done.is_empty() { self.deliver_rmt_frames(); }
    }

    /// MISO of a GP-SPI2 transfer with DMA_CONF.DMA_RX_ENA (bit 27) into the GDMA IN channel of
    /// trigger 0 (IDF v5.5.5 soc/esp32c6 gdma_channel.h:11), ended with SUC_EOF: a master's inlink
    /// EOF is its transfer's end, whether SPI_RX_EOF_EN counts the bytes or waits for TRANS_DONE
    /// (register/soc/spi_reg.h:917-933). Without a running IN channel the bytes are dropped. A MISO
    /// phase longer than the chain fills the chain and raises IN_DSCR_EMPTY, plus the shared
    /// scatter's IN_DSCR_ERR (see the S3's `gpspi_dma_rx`).
    #[cold]
    #[inline(never)]
    fn spi2_dma_rx(&mut self, data: &[u8]) {
        let Some(ch) = self.periph.gdma.gdma.in_channel_for(0) else {
            if self.periph.spi2.log { eprintln!("[spi2] {} MISO bytes by DMA, but no GDMA IN channel on trigger 0 runs", data.len()); }
            return;
        };
        let mut channel = self.periph.gdma.gdma.inp[ch];
        let mut irq_changed = false;
        let _ = channel.receive(self, data, Some(data.len() as u32), false, Self::is_periph, &mut irq_changed);
        self.irq_dirty |= irq_changed;
        self.periph.gdma.gdma.inp[ch] = channel;
    }

    /// DIGI continuous words into the GDMA IN channel of trigger 8
    /// (SOC_GDMA_TRIG_PERIPH_ADC0, IDF v5.5.4 components/soc/esp32c6/include/soc/gdma_channel.h:18;
    /// `esp_periph::gdma::GDMA_TRIG_PERIPH_ADC0`), mirroring the C3 bus hook: one service
    /// opportunity drains the ADC's fixed 16-word FIFO into a stack buffer (no allocation,
    /// no work when it is empty) and scatters it streaming -- a descriptor closes when full
    /// (IN_DONE), and IN_SUC_EOF follows at each EOF_NUM frame boundary. Without a running
    /// trigger-8 channel the words stay queued for a later arm.
    #[cold]
    #[inline(never)]
    fn adc_dma_step(&mut self) {
        let Some(ch) = self.periph.gdma.gdma.in_channel_for(esp_periph::gdma::GDMA_TRIG_PERIPH_ADC0) else { self.periph.gdma.gdma.refresh_adc_in_armed(); return };
        let mut bytes = [0u8; 64];
        let mut n = 0usize;
        while n < 16 {
            let Some(word) = self.periph.adc.digi_next() else { break };
            bytes[n * 4..n * 4 + 4].copy_from_slice(&word.to_le_bytes());
            n += 1;
        }
        if n == 0 { return; }
        let mut channel = self.periph.gdma.gdma.inp[ch];
        let mut irq_changed = false;
        let _ = channel.receive_adc_frame(self, &bytes[..n * 4], self.periph.adc.digi_eof_num() * 4, Self::is_periph, &mut irq_changed);
        self.irq_dirty |= irq_changed;
        self.periph.gdma.gdma.inp[ch] = channel;
        self.periph.gdma.gdma.refresh_adc_in_armed();
    }

    /// Every routed pin of a completed transmitter receives its frame (mirrored strips).
    #[cold]
    #[inline(never)]
    fn deliver_rmt_frames(&mut self) {
        for (ch, bits) in std::mem::take(&mut self.periph.rmt.rmt.done) {
            for pin in esp_soc::pins::ChipPins::C6.routes(&self.periph.gpio, &self.periph.io_mux).output_pins(RMT_SIG_OUT0 + ch as u32) { self.board.rmt_frame(pin, &bits); }
        }
        self.irq_dirty = true;
    }

    /// Execute a pending SPI1 command against the flash image.
    fn run_spi(&mut self) {
        self.periph.spi_exec = false;
        let mut no_psram = Vec::new();
        self.periph.spi1.0.execute(&mut self.flash, &mut no_psram);
        // Only a program or erase (a dirty range) changes what the flash window shows.
        if !self.periph.spi1.0.dirty.is_empty() { self.invalidate_flash_code(); }
        self.periph.spi1.0.dirty.clear();
        self.periph.refresh_work();
    }

    /// Write straight into flash (image loaders, not the guest).
    pub fn write_flash(&mut self, offset: usize, data: &[u8]) -> Result<(), String> {
        esp_soc::ble::write_around_patch(&mut self.ble.original_flash, &mut self.flash, offset, data)?;
        self.invalidate_flash_code();
        Ok(())
    }

    pub(crate) fn flash_off(&mut self, addr: u32) -> Option<usize> {
        if !(FLASH_LOW..FLASH_HIGH).contains(&addr) { return None; }
        self.resolve(addr).map(|(_, off, _)| off)
    }

    pub fn load_bytes(&mut self, addr: u32, data: &[u8]) -> Result<(), String> {
        // The mask ROM ELF links its .eh_frame at the flash window; nothing ever reads it.
        if (FLASH_LOW..FLASH_HIGH).contains(&addr) { return Ok(()); }
        self.bump_range(addr, data.len());
        for (i, b) in data.iter().enumerate() {
            let a = addr.wrapping_add(i as u32);
            match self.resolve(a) {
                Some((buf, off, _)) if off < buf.len() => buf[off] = *b,
                _ => return Err(format!("load: address {:#010x} not mapped", a)),
            }
        }
        Ok(())
    }

    /// IDF v5.5.4 components/soc/esp32c6/include/soc/gdma_channel.h:17: trigger 9.
    /// GDMA controls: register/soc/gdma_reg.h:1665-1716; interrupts:699-732.
    /// Descriptor fields: components/hal/include/hal/dma_types.h:23-32.
    /// PARLIO, PCR PARL_CLK_TX_CONF and writes to a running trigger-9 GDMA OUT channel
    /// stage the transaction; everything else stays off the write path.
    #[cold]
    #[inline(never)]
    fn parlio_dma_write(&mut self, a: u32) {
        if a >> 12 == 0x60080 {
            let Some(off) = crate::periph::GdmaC6::map_c6(a & 0xfff) else { return };
            let channel = (off / esp_periph::GDMA_CH_STRIDE) as usize;
            if !self.periph.gdma.gdma.out.get(channel).is_some_and(|c| c.running && c.peri_sel == 9) { return; }
        }
        self.stage_parlio_dma();
    }

    /// Stage finite PARLIO DMA transfers at MMIO boundaries, including clock-off prefill.
    fn stage_parlio_dma(&mut self) {
        if let Some(ch) = self.periph.gdma.gdma.out_channel_for(9) {
            let limit = 65535usize.saturating_sub(self.periph.optional.parlio.tx().fifo.len());
            let mut data = Vec::new();
            match self.gather_dma_out(ch, limit + 1, &mut data) {
                true if data.len() <= limit => self.periph.optional.parlio.tx().fifo.extend(data),
                _ => {
                    let c = &mut self.periph.gdma.gdma.out[ch];
                    c.running = false; c.int_raw = (c.int_raw & !8) | 4;
                    self.periph.optional.parlio.tx().fifo.clear();
                }
            }
            self.irq_dirty = true;
        }
        // PCR PARL_CLK_TX_CONF (clock and TX reset) is applied here, never at the PCR write,
        // so IDF start-up clock writes do not allocate an unused transmitter.
        let clock = self.periph.pcr.read(0xac);
        let Some(tx) = self.periph.optional.parlio.tx.as_mut() else { return };
        tx.set_clock(clock);
        tx.complete();
        if let Some(frame) = tx.done.take() {
            // IDF v5.5.4 components/soc/esp32c6/include/soc/gpio_sig_map.h:84: DATA0=47.
            let routes = esp_soc::pins::ChipPins::C6.routes(&self.periph.gpio, &self.periph.io_mux);
            let pins = (0..tx.width()).flat_map(|lane| routes.output_pins(47 + u32::from(lane)).map(move |pin| (pin, lane)));
            esp_soc::devices::ws2812::parallel_output(&mut *self.board, pins, &frame, tx.clock_hz);
            esp_periph::Dispatch::refresh_optional(&mut self.periph, 0x15);
            self.irq_dirty = true;
        }
    }

    /// Run the SPI1 controller if the guest just kicked it, advance device time, deliver what
    /// the devices produced to the board.
    /// Bus cycles at which the current peripheral clock started.
    pub(crate) fn peripheral_clock_offset(&self) -> u64 { self.cycles - self.periph.clock_cycles() }

    /// I2S0 TX through GDMA OUT trigger 3 (SOC_GDMA_TRIG_PERIPH_I2S0,
    /// IDF v5.5.4 components/soc/esp32c6/include/soc/gdma_channel.h:13),
    /// mirroring esp32c5's `i2s_tx_step` / esp32s3's `dma_i2s_one`: at the
    /// configured sample rate, walk the OUT descriptor chain from the
    /// channel's current position (so a ring of descriptors streams across
    /// ticks, unlike the finite `gather_dma_out`), extract the first
    /// channel's sample per frame, and capture it into the I2s pcm sink
    /// (`capture`/`frames_out`, read back through `SocBus::audio`).
    /// Descriptor completion raises OUT_DONE (bit 0), OUT_EOF (bit 1) on a
    /// suc_eof descriptor and OUT_TOTAL_EOF (bit 3) at a null link, with
    /// OUT_AUTO_WRBACK (conf0 bit 2) returning the descriptor to the CPU;
    /// a descriptor or buffer outside HP SRAM raises OUT_DSCR_ERR (bit 2)
    /// and stops the channel. Buffers are read from HP SRAM (the only DMA
    /// memory `gather_dma_out`'s SramOut covers on the C6; I2S TX buffers
    /// in IDF are internal-SRAM DMA buffers).
    #[cold]
    #[inline(never)]
    fn i2s_tx_step(&mut self, cycles: u64) {
        let (frames, bpf, sample_bytes) = { let i2s = &mut self.periph.optional.i2s0; (i2s.frames_due(cycles), i2s.bytes_per_frame as usize, i2s.sample_bytes()) };
        if frames == 0 || bpf == 0 { return; }
        let Some(ch) = self.periph.gdma.gdma.out_channel_for(3) else { return };
        let mut need = frames as usize * bpf;
        let mut samples: Vec<i16> = Vec::new();
        let mut steps = 0usize;
        'transfer: while need > 0 {
            steps += 1;
            if steps > esp_periph::gdma::GDMA_DESCRIPTOR_STEP_BUDGET { self.i2s_tx_fail(ch); break; }
            let (desc_addr, buf_pos, conf0) = { let c = &self.periph.gdma.gdma.out[ch]; if !c.running || c.desc == 0 { break; } (c.desc, c.buf_pos, c.conf0) };
            if !(SRAM_LOW..SRAM_HIGH - 12).contains(&desc_addr) || desc_addr & 3 != 0 { self.i2s_tx_fail(ch); break; }
            let d = esp_periph::gdma::read_desc(&|a| self.sram32(a), desc_addr);
            if d.length > d.size { self.i2s_tx_fail(ch); break; }
            let remaining = d.length.saturating_sub(buf_pos) as usize;
            if remaining == 0 {
                if conf0 & (1 << 2) != 0 { let dw0 = self.sram32(desc_addr) & !(1 << 31); self.sram_store(desc_addr, &dw0.to_le_bytes()); }
                let c = &mut self.periph.gdma.gdma.out[ch];
                self.irq_dirty = true;
                c.int_raw |= 1; // OUT_DONE
                if d.eof { c.int_raw |= 1 << 1; c.eof_desc = desc_addr; } // OUT_EOF
                if d.next == 0 { c.running = false; c.desc = 0; c.int_raw |= 1 << 3; c.etm_fires[2] = c.etm_fires[2].saturating_add(1); break 'transfer; } // OUT_TOTAL_EOF
                c.desc = d.next; c.buf_pos = 0;
                continue;
            }
            let take = remaining.min(need);
            let start = d.buf.wrapping_add(buf_pos);
            let Some(bytes) = self.sram_bytes(start, take).map(<[u8]>::to_vec) else { self.i2s_tx_fail(ch); break };
            let mut i = 0usize;
            while i + bpf <= take {
                let sample = if sample_bytes == 1 {
                    (bytes[i] as i8 as i16) << 8
                } else {
                    let o = i + (sample_bytes - 2);
                    i16::from_le_bytes([bytes[o], bytes[o + 1]])
                };
                samples.push(sample);
                i += bpf;
            }
            self.periph.gdma.gdma.out[ch].buf_pos += take as u32;
            need -= take;
        }
        if !samples.is_empty() { self.periph.optional.i2s0.capture(&samples); }
    }

    fn i2s_tx_fail(&mut self, ch: usize) {
        self.periph.gdma.gdma.out[ch].running = false;
        self.periph.gdma.gdma.out[ch].int_raw |= 1 << 2; // OUT_DSCR_ERR
        self.irq_dirty = true;
    }

    // ESP-IDF v5.5.5 components/soc/esp32c6/include/soc/gdma_channel.h:13, I2S0 trigger 3.
    fn i2s_rx_step(&mut self, cycles: u64) {
        let Some(ch) = self.periph.gdma.gdma.in_channel_for(3) else { return };
        self.periph.optional.i2s0.rx_pcr_clock(self.periph.pcr.read(0x78), self.periph.pcr.read(0x7c));
        let bytes = self.i2s_receive(cycles);
        let eof = self.periph.optional.i2s0.read(0x64);
        let mut channel = self.periph.gdma.gdma.inp[ch];
        let mut irq_changed = false;
        let _ = channel.receive(self, &bytes, Some(eof), false, Self::is_periph, &mut irq_changed);
        self.periph.optional.i2s0.recycle_rx_buffer(bytes);
        self.irq_dirty |= irq_changed;
        self.periph.gdma.gdma.inp[ch] = channel;
    }

    /// PCM for one RX interval: pin-routed sources when a bank is attached, else controller input.
    /// Kept out of line so the RX DMA pump keeps the EX214 call shape.
    #[inline(never)]
    fn i2s_receive(&mut self, cycles: u64) -> Vec<u8> {
        let signals = esp_periph::i2s::RxSignals { data: 15, clock: [16, 17], input_select_bit: 7, output_mask: 0x1ff };
        let mut bank = self.periph.optional.i2s0.take_pcm_bank();
        let bytes = self.periph.optional.i2s0.receive(cycles, self.cycles, false, &self.periph.gpio, signals, bank.as_deref_mut());
        self.periph.optional.i2s0.restore_pcm_bank(bank);
        bytes
    }

    #[inline(never)]
    fn pending_work(&mut self, cycles: u32) {
        if self.periph.spi_exec { self.run_spi(); }
        if self.periph.optional.i2s0.poll_active() { self.i2s_tx_step(u64::from(cycles)); }
        if self.periph.optional.i2s0.rx_running() { self.i2s_rx_step(u64::from(cycles)); }
    }

    /// Each UART's configured baud rate, for pacing queued host input.
    fn uart_bauds(&self) -> [Option<u32>; 2] { std::array::from_fn(|port| self.periph.uart_route(port).baud) }
    /// Release host bytes queued by `uart_input` at the configured baud rate.
    #[cold]
    #[inline(never)]
    fn pace_uart_input(&mut self, cycles: u32) {
        let bauds = self.uart_bauds();
        self.irq_dirty |= esp_periph::uart::pace_input(self.periph.uart.iter_mut().zip(bauds), cycles as u64, crate::periph::CPU_HZ);
        self.uart_busy = self.ena_latency.pending() || self.periph.uart.iter().any(|u| u.has_queued());
    }
    /// Cycles an idle core may skip before queued UART input or a pending INT_ENA level is due.
    #[cold]
    #[inline(never)]
    pub(crate) fn uart_deadline(&self) -> Option<u64> {
        if !self.uart_busy { return None; }
        let input = if self.periph.uart.iter().any(|u| u.has_queued()) {
            esp_periph::uart::input_deadline(self.periph.uart.iter().zip(self.uart_bauds()), crate::periph::CPU_HZ)
        } else { None };
        input.into_iter().chain(self.ena_latency.deadline()).min()
    }

    /// GPIO input edges reach the pulse counter. Its table entry is static: the source is read when
    /// the lines are refreshed, and a static entry keeps the optional devices' tick and refresh
    /// dispatch (hot while the LEDC runs) as it was.
    #[cold]
    #[inline(never)]
    fn pcnt_edges(&mut self) {
        let before = self.periph.pcnt.irq();
        self.periph.pcnt.matrix_edges_at(&mut self.periph.gpio, self.cycles);
        if before != self.periph.pcnt.irq() { self.irq_dirty = true; }
    }

    fn devices(&mut self, cycles: u32) {
        if self.periph.work_pending { self.pending_work(cycles); }
        // Board time advances before peripheral callbacks; inputs are delivered after them.
        if self.board_edges { self.board.advance_to(self.cycles); }
        // RMT RX sampling seam (mirrors esp32s3 bus): an enabled RX channel
        // samples its routed matrix input (RMT_SIG_IN0=71, gpio_sig_map.h:131)
        // over the ticks Dispatch::tick is about to advance. Gated on rx_active.
        if self.periph.rmt.rmt.rx_active() {
            let levels = {
                let routes = esp_soc::pins::ChipPins::C6.routes(&self.periph.gpio, &self.periph.io_mux);
                std::array::from_fn(|i| routes.input_pin(71 + i).map(|pin| self.periph.gpio.level(pin) ^ (self.periph.gpio.func_in_sel[71 + i] & (esp_soc::pins::ChipPins::C6.input_select >> 1) != 0)))
            };
            self.periph.rmt.set_rx_levels(levels);
        }
        // Dispatch already compares clocked sources before/after ticking, including
        // optional devices. Preserve write/board/DMA invalidations and refresh only
        // when a source can have moved; time still advances on every round.
        // Light sleep gates the HP/APB clocks in silicon while the LP clock
        // keeps running: deliver only the RTC-slow delta (sleep.rs,
        // mirroring classic). One predictable branch while awake; deep sleep
        // keeps the full tick path unchanged.
        self.irq_dirty |= if self.sleep_mode == crate::sleep::SLEEP_LIGHT { self.periph.tick_rtc_slow(cycles as u64); false } else { esp_periph::Dispatch::tick(&mut self.periph, cycles as u64) };
        // A hardware ACK started in that tick (`ack_tx_count` moved, `tx_frame` is the ACK):
        // queue it for the host relay, without touching `tx_started`, which
        // `take_host_event` still owes a lock-step medium (`net`, `--cooja`).
        let ack = self.periph.radio.ack_tx_count;
        if ack > self.radio154_ack_seen {
            self.radio154_ack_seen = ack;
            let frame = self.periph.radio.tx_frame.clone();
            self.radio154_push(frame);
        } else if ack < self.radio154_ack_seen {
            self.radio154_ack_seen = ack;   // a chip reset recreated the radio and its counters
        }
        if self.uart_busy { self.pace_uart_input(cycles); }
        if self.periph.etm.any_enabled() { self.irq_dirty |= self.periph.etm_dispatch(); }
        if !self.periph.gpio.input_changes.is_empty() { self.pcnt_edges(); }
        if self.board_edges { self.irq_dirty |= esp_soc::gpio::drain_board_inputs(&mut *self.board, &mut self.periph.gpio, &mut self.gpio_events, self.cycles); }
        if self.uart_pins {
            for input in self.board.uart_rx(self.cycles) {
                self.periph.uart_pin_input(&input);
                self.irq_dirty = true;
            }
        }
        if self.periph.radio.rx_write.is_some() { self.radio_rx_store(); }
        // DIGI conversions queued by this tick move into SRAM in the same round (empty FIFO:
        // one length test), ahead of the SPI2/AES pumps as on the C3.
        if self.periph.adc.digi_fifo_len() != 0 && self.periph.gdma.gdma.adc_in_armed() { self.adc_dma_step(); }
        if self.periph.spi2.dma_tx_pending.is_some() { self.spi2_dma_tx(); }
        if self.periph.spi2.slave_dma_busy() { self.spi2_slave_dma_step(); } // staged slave MOSI drains in this round
        if self.periph.aes.dma_pending { self.aes_dma_step(); }
        if !self.periph.wifi_mac.tx_pending.is_empty() { self.wifi_tx_step(); }
        if self.periph.wifi_mac.link.on_air() { self.wifi_air_step(); let now_us = self.now_us(); self.periph.wifi_mac.link.net_step(now_us); }
        self.deliver_board_events();
    }
}

macro_rules! rd {
    ($self:ident, $addr:expr, $n:expr, $conv:expr) => {{
        let addr = $addr;
        match $self.resolve(addr) {
            Some((b, o, _)) if b.len().saturating_sub(o) >= $n => Ok($conv(&b[o..o + $n])),
            _ => { $self.last_fault = Some((addr, false)); Err(Fault::Unmapped) }
        }
    }};
}

impl Bus for SocBus {
    fn read8(&mut self, addr: u32) -> Result<u8, Fault> {
        if Self::is_periph(addr) { return Ok(self.periph_read(addr, 1) as u8); }
        rd!(self, addr, 1, |b: &[u8]| b[0])
    }
    fn read16(&mut self, addr: u32) -> Result<u16, Fault> {
        if Self::is_periph(addr) { return Ok(self.periph_read(addr, 2) as u16); }
        rd!(self, addr, 2, |b: &[u8]| u16::from_le_bytes(b.try_into().unwrap()))
    }
    fn read32(&mut self, addr: u32) -> Result<u32, Fault> {
        if Self::is_periph(addr) { return Ok(self.periph_read(addr, 4)); }
        rd!(self, addr, 4, |b: &[u8]| u32::from_le_bytes(b.try_into().unwrap()))
    }
    // Only HP and LP SRAM are writable (`resolve`); the mask ROM and the flash window fault.
    fn write8(&mut self, addr: u32, v: u8) -> Result<(), Fault> {
        if Self::is_periph(addr) { self.periph_write(addr, v as u32, 1); return Ok(()); }
        if self.store(addr, v as u32, 1) { Ok(()) } else { self.last_fault = Some((addr, true)); Err(Fault::Prohibited) }
    }
    fn write16(&mut self, addr: u32, v: u16) -> Result<(), Fault> {
        if Self::is_periph(addr) { self.periph_write(addr, v as u32, 2); return Ok(()); }
        if self.store(addr, v as u32, 2) { Ok(()) } else { self.last_fault = Some((addr, true)); Err(Fault::Prohibited) }
    }
    fn write32(&mut self, addr: u32, v: u32) -> Result<(), Fault> {
        if Self::is_periph(addr) { self.periph_write(addr, v, 4); return Ok(()); }
        if self.store(addr, v, 4) { Ok(()) } else { self.last_fault = Some((addr, true)); Err(Fault::Prohibited) }
    }
    /// Every instruction comes through here: inlined into the step, and one word read when the
    /// whole window is in the buffer. The bytes past a buffer's end still read as zero.
    #[inline(always)]
    fn fetch(&mut self, pc: u32) -> Result<[u8; 4], Fault> {
        match self.fetch_bytes(pc) {
            Some(r) => Ok(r),
            None => { self.last_fault = Some((pc, false)); Err(Fault::Unmapped) }
        }
    }
    /// `fetch` without its fault record.
    #[inline(always)]
    fn fetch_ahead(&mut self, pc: u32) -> Option<[u8; 4]> { self.fetch_bytes(pc) }
    fn note_code_page(&mut self, _vidx: u32) {} // Every write that can change code moves its version.
    #[inline(always)]
    fn page_versions(&self) -> &[u32] { &self.code_ver }
    /// `CODE_PAGES`; `u32::MAX` (no version) outside SRAM, LP SRAM, the ROM and the flash window.
    #[inline(always)]
    fn code_page(&mut self, pc: u32) -> u32 {
        match pc {
            SRAM_LOW..SRAM_HIGH => (pc - SRAM_LOW) >> VPAGE_SHIFT,
            LP_SRAM_LOW..LP_SRAM_HIGH => SRAM_PAGES as u32 + ((pc - LP_SRAM_LOW) >> VPAGE_SHIFT),
            ROM_LOW..ROM_HIGH => ROM_CODE as u32,
            FLASH_LOW..FLASH_HIGH => FLASH_CODE as u32,
            _ => u32::MAX,
        }
    }
    fn tick(&mut self, cycles: u32) -> u32 {
        self.cycles += cycles as u64;
        if self.uart_busy && self.ena_latency.tick(cycles as u64) { self.irq_dirty = true; }
        self.devices(cycles);
        if self.sleep_mode != 0 { self.timer_wake(); } // sleep.rs: no work while awake
        // The LP core runs on the device time this tick just delivered (alarms latched in
        // `devices` are visible to it, and anything it raises reaches the HP core through
        // the irq_dirty return below).
        self.pump_lp(cycles as u64);
        u32::from(self.irq_dirty)
    }
    #[inline(always)]
    fn note_pc(&mut self, pc: u32) { self.periph.misc.cur_pc = pc; }
    /// a peripheral write may have moved a line: the core's run stops so the machine re-derives it
    #[inline(always)]
    fn block_break(&self) -> bool { self.irq_dirty }
}

#[cfg(test)]
mod parlio_dma_tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    type Frames = Arc<Mutex<Vec<(u8, Vec<bool>)>>>;
    struct Board(Frames);
    impl esp_soc::BoardModel for Board {
        fn name(&self) -> &'static str { "parlio-test" }
        fn rmt_frame(&mut self, pin: u8, bits: &[bool]) { self.0.lock().unwrap().push((pin, bits.to_vec())); }
    }
    #[test]
    fn unused_parlio_has_no_storage_clock_or_active_tick_entry() {
        use esp_periph::Device;
        let mut bus = SocBus::new(1024, [0; 6]);
        assert_eq!(size_of::<crate::parlio::Parlio>(), size_of::<usize>());
        assert_eq!(size_of::<Box<crate::periph::OptionalPeripherals>>(), size_of::<usize>());
        // IDF start-up may configure the PARLIO TX clock long before PARLIO is used.
        bus.write32(0x6009_60ac, (1 << 18) | (1 << 16) | 74).unwrap();
        bus.write32(0x6009_60ac, (1 << 18) | (1 << 19)).unwrap();
        for _ in 0..8 {
            bus.write32(0x6009_1008, 1).unwrap();
            bus.tick(64);
            bus.periph.refresh_lines();
            assert!(bus.periph.optional.parlio.tx.is_none());
            assert_eq!(bus.periph.optional.parlio.clock(), None);
            assert!(bus.periph.misc.active_optional.is_empty());
            assert_eq!(bus.periph.source_status()[1] & (1 << 31), 0);
        }
        bus.periph.write32(0x6001_5008, (1 << 19) | (1 << 2));
        assert!(bus.periph.optional.parlio.tx.is_some());
        assert!(bus.periph.optional.parlio.tx().running());
        assert_eq!(bus.periph.optional.parlio.clock(), None);
        bus.periph.tick(64);
        assert!(bus.periph.misc.active_optional.is_empty());
    }

    /// GDMA trigger 8 (SOC_GDMA_TRIG_PERIPH_ADC0, IDF v5.5.4 soc/esp32c6 gdma_channel.h:18),
    /// mirroring the C3 bus test: timed DIGI conversions drain into the IN ring and the
    /// SUC_EOF descriptor raises IN_DONE|IN_SUC_EOF; an empty FIFO arm does nothing.
    #[test]
    fn gdma_adc_trigger_drains_digi_words_in_order_and_eofs() {
        const ADC: u32 = 0x6000_e000; // APB_SARADC block 0x0e
        let (desc, buf) = (SRAM_LOW + 0x100, SRAM_LOW + 0x200);
        fn arm(bus: &mut SocBus, desc: u32, buf: u32) {
            bus.write32(desc, (1 << 31) | 8).unwrap();
            bus.write32(desc + 4, buf).unwrap();
            bus.write32(desc + 8, desc + 12).unwrap();
            bus.write32(desc + 12, (1 << 31) | (1 << 30) | 8).unwrap();
            bus.write32(desc + 16, buf + 8).unwrap();
            bus.write32(desc + 20, 0).unwrap();
            let c = &mut bus.periph.gdma.gdma.inp[0];
            c.peri_sel = esp_periph::gdma::GDMA_TRIG_PERIPH_ADC0;
            c.conf1 = 1 << 12; // CHECK_OWNER
            c.desc = desc;
            c.running = true;
            // Direct arming bypasses `Gdma::write`; sync the drain gate's cache.
            bus.periph.gdma.gdma.refresh_adc_in_armed();
        }
        let mut idle = SocBus::new(1024, [0; 6]);
        arm(&mut idle, desc, buf);
        idle.tick(64);
        assert_eq!(idle.read32(buf).unwrap(), 0, "no words, no stores");
        assert_eq!(idle.periph.gdma.gdma.inp[0].int_raw, 0);
        assert!(idle.periph.gdma.gdma.inp[0].running, "the armed channel survives an empty service");

        let mut bus = SocBus::new(1024, [0; 6]);
        bus.periph.adc.analog.set_raw(0, 0x800);
        bus.periph.adc.analog.set_raw(1, 0x400);
        bus.write32(ADC + 0x18, (3 << 18) | (6 << 12)).unwrap(); // atten3 ch0, atten2 ch1 (unit0)
        bus.write32(ADC, 1 << 15).unwrap();
        bus.write32(ADC + 0x50, (1 << 31) | 4).unwrap();
        bus.write32(ADC + 0x04, (1 << 24) | (2 << 12)).unwrap(); // TIMER_EN | target 2 APB ticks
        arm(&mut bus, desc, buf);
        bus.tick(16); // 8 APB ticks -> 4 conversions in order
        let want = [0x800, 0x400 | (1 << 13), 0x800, 0x400 | (1 << 13)]; // C6 type2: 4-bit channel [16:13] (adc_types.h:228,236-238)
        for (i, w) in want.iter().enumerate() {
            assert_eq!(bus.read32(buf + 4 * i as u32).unwrap(), *w, "word {i} in conversion order");
        }
        let c = &bus.periph.gdma.gdma.inp[0];
        assert_eq!(c.int_raw & 0b11, 0b11, "IN_DONE on both descriptors, IN_SUC_EOF on the last");
        assert_eq!(c.eof_desc, desc + 12);
        assert!(!c.running, "the chain ends at the null link");
        assert_eq!(bus.periph.adc.digi_fifo_len(), 0, "the FIFO drained");
    }

    /// Guest-shaped ADC continuous ring (IDF v5.5.4 adc_hal.c
    /// `adc_hal_digi_dma_link`): every descriptor is built with
    /// `dw0.suc_eof = 0` and `owner = 1`, linked in a circle; frame EOF
    /// comes from the ADC's DMA_CONF.EOF_NUM (conversions per frame), not
    /// from a descriptor SUC_EOF bit. The driver ISR keys on IN_SUC_EOF
    /// with `eof_desc` naming the frame's last descriptor, copies the
    /// frame out and re-owns it (`adc_hal_get_reading_result` sets
    /// owner=1). Before this, the streaming scatter only raised
    /// IN_SUC_EOF for suc_eof=1 descriptors the guest never writes, so
    /// `adc_continuous_read_parse` timed out on every call (ACDIAG 263).
    #[test]
    fn guest_shaped_adc_ring_eofs_on_eof_num_without_suc_eof_bits() {
        const ADC: u32 = 0x6000_e000;
        let (desc, buf) = (SRAM_LOW + 0x100, SRAM_LOW + 0x200);
        let mut bus = SocBus::new(1024, [0; 6]);
        bus.periph.adc.analog.set_raw(0, 0x800);
        bus.periph.adc.analog.set_raw(1, 0x400);
        bus.write32(ADC + 0x18, (3 << 18) | (6 << 12)).unwrap(); // atten3 ch0, atten2 ch1 (unit0)
        bus.write32(ADC, 1 << 15).unwrap(); // SAR_PATT_LEN=1 -> 2 items
        bus.write32(ADC + 0x50, (1 << 31) | 4).unwrap(); // TRANS | EOF_NUM=4 words per frame
        bus.write32(ADC + 0x04, (1 << 24) | (2 << 12)).unwrap(); // TIMER_EN | target 2 APB ticks
        // Three 16-byte descriptors in a circle, suc_eof=0 on all (guest shape).
        for i in 0..3u32 {
            bus.write32(desc + 12 * i, (1 << 31) | 16).unwrap();
            bus.write32(desc + 12 * i + 4, buf + 16 * i).unwrap();
            bus.write32(desc + 12 * i + 8, desc + 12 * ((i + 1) % 3)).unwrap();
        }
        let c = &mut bus.periph.gdma.gdma.inp[0];
        c.peri_sel = esp_periph::gdma::GDMA_TRIG_PERIPH_ADC0;
        c.conf1 = 1 << 12; // CHECK_OWNER
        c.desc = desc;
        c.running = true;
        bus.periph.gdma.gdma.refresh_adc_in_armed();
        bus.tick(16); // 8 APB ticks -> 4 conversions = first frame
        let want = [0x800, 0x400 | (1 << 13), 0x800, 0x400 | (1 << 13)]; // C6 type2: 4-bit channel [16:13] (adc_types.h:228,236-238)
        for (i, w) in want.iter().enumerate() {
            assert_eq!(bus.read32(buf + 4 * i as u32).unwrap(), *w, "frame word {i} in conversion order");
        }
        let c = &bus.periph.gdma.gdma.inp[0];
        assert_eq!(c.int_raw & 0b11, 0b11, "IN_DONE|IN_SUC_EOF at EOF_NUM words, no suc_eof bit needed");
        assert_eq!(c.eof_desc, desc, "EOF descriptor is the frame's descriptor");
        assert!(c.running, "circular ring keeps running");
        // ISR: copy out (modelled) and re-own the completed descriptor.
        let dw0 = bus.read32(desc).unwrap();
        bus.write32(desc, dw0 | (1 << 31)).unwrap();
        bus.tick(16); // second frame into the next descriptor
        let c = &bus.periph.gdma.gdma.inp[0];
        assert_eq!(c.eof_desc, desc + 12, "second frame EOFs on the second descriptor");
        for (i, w) in want.iter().enumerate() {
            assert_eq!(bus.read32(buf + 16 + 4 * i as u32).unwrap(), *w, "second frame word {i}");
        }
    }

    #[test]
    fn unrelated_gdma_channel_does_not_allocate_or_stage_parlio() {
        let mut bus = SocBus::new(1024, [0; 6]);
        let desc = SRAM_LOW + 32;
        for (addr, word) in [(desc, (1 << 31) | (1 << 30) | (1 << 12) | 1),
            (desc + 4, SRAM_LOW + 64), (desc + 8, 0)] {
            bus.write32(addr, word).unwrap();
        }
        let c = &mut bus.periph.gdma.gdma.out[0];
        c.running = true; c.desc = desc; c.peri_sel = 9;
        bus.write32(0x6008_004c, u32::MAX).unwrap();
        assert!(bus.periph.optional.parlio.tx.is_none());
        assert!(bus.periph.gdma.gdma.out[0].running);
        bus.write32(0x6008_003c, u32::MAX).unwrap();
        assert_eq!(bus.periph.optional.parlio.tx().fifo.len(), 1);
        assert!(!bus.periph.gdma.gdma.out[0].running);
    }

    #[test]
    fn parlio_start_write_completes_staged_payload() {
        let mut bus = SocBus::new(1024, [0; 6]);
        let frames = Frames::default();
        bus.board = Box::new(Board(frames.clone()));
        bus.write32(0x6009_0014, 1 << 12).unwrap();
        bus.write32(0x6009_1564, 47).unwrap();
        bus.write32(0x6009_60ac, (1 << 18) | (1 << 16) | 74).unwrap();
        let desc = SRAM_LOW + 32;
        let data = SRAM_LOW + 64;
        bus.write32(desc, (1 << 31) | (1 << 30) | (24 << 12) | 24).unwrap();
        bus.write32(desc + 4, data).unwrap();
        bus.write32(desc + 8, 0).unwrap();
        for i in 0..24 { bus.write8(data + i, 0b00_00_10_11).unwrap(); }
        let c = &mut bus.periph.gdma.gdma.out[0];
        c.running = true; c.desc = desc; c.peri_sel = 9; c.conf1 = 1 << 12;
        bus.write32(0x6008_003c, u32::MAX).unwrap();
        assert_eq!(bus.periph.optional.parlio.tx().fifo.len(), 24);
        assert!(frames.lock().unwrap().is_empty());
        bus.write32(0x6001_5008, (24 << 2) | (1 << 19) | (3 << 27)).unwrap();
        assert_eq!(*frames.lock().unwrap(), [(4, vec![false; 24])]);
    }

    /// MISO with DMA_CONF.DMA_RX_ENA (bit 27) goes to the GDMA IN channel of trigger 0 (IDF v5.5.5
    /// soc/esp32c6 gdma_channel.h:11; IN_PERI_SEL_CH0 0xa0, IN_LINK_CH0 0x80 with INLINK_START bit
    /// 22, register/soc/gdma_reg.h:1486-1513,1636): two 4-byte descriptors take 6 bytes, the
    /// second comes back with length 2 and SUC_EOF, and W0..W15 keep their contents.
    #[test]
    fn spi2_miso_by_dma_fills_the_in_chain_of_trigger_0() {
        struct Miso;
        impl crate::board::BoardModel for Miso {
            fn name(&self) -> &'static str { "miso" }
            fn spi_transfer(&mut self, _: u8, _: &[u8], n: usize) -> Vec<u8> { (0..n).map(|i| 0x50 + i as u8).collect() }
        }
        const SPI2: u32 = 0x6008_1000;
        let mut bus = SocBus::new(1024, [0; 6]);
        bus.board = Box::new(Miso);
        let (desc, buf) = (SRAM_LOW + 32, SRAM_LOW + 128);
        for i in 0..2 {
            bus.write32(desc + 12 * i, (1 << 31) | 4).unwrap();
            bus.write32(desc + 12 * i + 4, buf + 4 * i).unwrap();
            bus.write32(desc + 12 * i + 8, if i == 0 { desc + 12 } else { 0 }).unwrap();
        }
        bus.write32(0x6008_00a0, 0).unwrap();
        bus.write32(0x6008_0080, (1 << 22) | (desc & 0xfffff)).unwrap();
        for (reg, value) in [(0x98, 0x1234_5678), (0x10, 1 << 28), (0x1c, 6 * 8 - 1), (0x30, 1 << 27), (0, 1 << 24)] {
            bus.write32(SPI2 + reg, value).unwrap();
        }
        assert_eq!((bus.sram32(buf), bus.sram32(buf + 4) & 0xffff), (0x5352_5150, 0x5554));
        assert_eq!(bus.sram32(desc), (4 << 12) | 4, "full, owner CPU, no EOF");
        assert_eq!(bus.sram32(desc + 12), (1 << 30) | (2 << 12) | 4, "length 2, SUC_EOF");
        assert_eq!(bus.periph.gdma.gdma.inp[0].int_raw & 3, 3, "IN_DONE, IN_SUC_EOF");
        assert_eq!(bus.read32(SPI2 + 0x98).unwrap(), 0x1234_5678, "W0 untouched");
        assert_eq!(bus.read32(SPI2 + 0x3c).unwrap() & (1 << 12), 1 << 12, "TRANS_DONE");
    }

    /// GP-SPI2 slave DMA frame through GDMA descriptors on trigger 0 (channel state set
    /// directly, as the MMIO link-start offsets are pinned by the master test above): USR
    /// arm stages the OUT preset, the host frame returns it verbatim, and the tick
    /// scatters MOSI into the IN buffer with length/SUC_EOF/owner write-back.
    #[test]
    fn spi2_slave_dma_frame_streams_through_gdma_descriptors() {
        const SPI2: u32 = 0x6008_1000;
        let mut bus = SocBus::new(1024, [0; 6]);
        let (txd, txb, rxd, rxb) = (SRAM_LOW + 0x1000, SRAM_LOW + 0x1100, SRAM_LOW + 0x1200, SRAM_LOW + 0x1300);
        for i in 0..256 { bus.write8(txb + i as u32, (i as u8) ^ 0x5a).unwrap(); }
        for (at, dw0, buf) in [(txd, 256 | (256 << 12) | (1 << 30) | (1 << 31), txb), (rxd, 256 | (1 << 31), rxb)] {
            bus.write32(at, dw0).unwrap(); bus.write32(at + 4, buf).unwrap(); bus.write32(at + 8, 0).unwrap();
        }
        { let c = &mut bus.periph.gdma.gdma.out[0]; c.peri_sel = 0; c.desc = txd; c.running = true; c.conf0 = 1 << 2; }
        { let c = &mut bus.periph.gdma.gdma.inp[0]; c.peri_sel = 0; c.desc = rxd; c.running = true; }
        bus.write32(SPI2 + 0x30, (1 << 28) | (1 << 27)).unwrap(); // DMA_CONF TX|RX ENA
        bus.write32(SPI2 + 0x1c, 256 * 8 - 1).unwrap();
        bus.write32(SPI2 + 0xe0, 1 << 26).unwrap(); // SLAVE_MODE
        bus.write32(SPI2, 1 << 24).unwrap(); // USR arm: write-path pump stages the preset
        assert!(!bus.periph.spi2.slave_dma_prepare_needed(), "preset staged at USR arm");
        let frame: Vec<u8> = (0..256).map(|i| (i as u8).wrapping_mul(7).wrapping_add(1)).collect();
        let miso = bus.periph.spi2.slave_host_transfer(&frame).unwrap();
        assert_eq!(miso, (0..256).map(|i| (i as u8) ^ 0x5a).collect::<Vec<_>>(), "preset MISO verbatim");
        assert_ne!(bus.periph.spi2.int_raw & ((1 << 12) | (1 << 9) | (1 << 8)), 0, "TRANS_DONE|WR_DMA|RD_DMA");
        bus.tick(64);
        assert_eq!((0..256).map(|i| bus.read8(rxb + i as u32).unwrap()).collect::<Vec<_>>(), frame, "MOSI in the IN buffer");
        let rxw0 = bus.sram32(rxd);
        assert_eq!((rxw0 >> 31, (rxw0 >> 12) & 0xfff), (0, 256), "IN descriptor handed back with length");
        assert_ne!(rxw0 & (1 << 30), 0, "IN SUC_EOF writeback");
    }

    #[test]
    fn shared_gather_preserves_spi_payload_and_aes_ciphertext() {
        for trigger in [0, 6] {
            for auto in [0, 4] {
                let mut bus = SocBus::new(1024, [0; 6]);
                let desc = SRAM_LOW + 32;
                let input = SRAM_LOW + 128;
                let dest = SRAM_LOW + 160;
                for (addr, word) in [(desc, (1 << 31) | (1 << 30) | (16 << 12) | 16),
                    (desc + 4, input), (desc + 8, 0), (desc + 16, (1 << 31) | 16),
                    (desc + 20, dest), (desc + 24, 0)] {
                    assert!(bus.sram_store(addr, &word.to_le_bytes()));
                }
                assert!(bus.sram_store(input, &[0; 16]));
                let c = &mut bus.periph.gdma.gdma.out[0];
                c.running = true; c.desc = desc; c.peri_sel = trigger;
                c.conf0 = auto; c.conf1 = 1 << 12;
                bus.irq_dirty = false;
                if trigger == 0 {
                    for (reg, value) in [(0x30, 1 << 28), (0x10, 1 << 27), (0x1c, 127), (0, 1 << 24)] {
                        bus.periph.spi2.write(reg, value);
                    }
                    bus.spi2_dma_tx();
                    assert_eq!(bus.periph.spi2.take_transfer().unwrap().tx, [0; 16]);
                } else {
                    let c = &mut bus.periph.gdma.gdma.inp[0];
                    c.running = true; c.desc = desc + 16; c.peri_sel = 6;
                    bus.aes_dma_step();
                    assert_eq!(bus.sram_bytes(dest, 16).unwrap(),
                        &[0x66, 0xe9, 0x4b, 0xd4, 0xef, 0x8a, 0x2c, 0x3b, 0x88, 0x4c, 0xfa, 0x59, 0xca, 0x34, 0x2b, 0x2e]);
                    assert_eq!(bus.periph.aes.state, 2);
                }
                assert!(bus.irq_dirty);
                assert_eq!(bus.sram32(desc) >> 31, u32::from(auto == 0));
                let c = &bus.periph.gdma.gdma.out[0];
                assert!(!c.running);
                assert_eq!((c.int_raw & 15, c.eof_desc), (11, desc));
            }
        }
    }

    #[test]
    fn malformed_out_chain_still_completes_spi_and_aes_with_gathered_bytes() {
        for trigger in [0, 6] {
            let mut bus = SocBus::new(1024, [0; 6]);
            let desc = SRAM_LOW + 32;
            let input = SRAM_LOW + 128;
            // 16 good bytes, then a descriptor whose buffer leaves SRAM.
            for (addr, word) in [(desc, (1 << 31) | (16 << 12) | 16), (desc + 4, input), (desc + 8, desc + 16),
                (desc + 16, (1 << 31) | (1 << 30) | (16 << 12) | 16), (desc + 20, 0x5000_0000), (desc + 24, 0),
                (desc + 32, (1 << 31) | 32), (desc + 36, SRAM_LOW + 192), (desc + 40, 0)] {
                assert!(bus.sram_store(addr, &word.to_le_bytes()));
            }
            assert!(bus.sram_store(input, &[7; 16]));
            let c = &mut bus.periph.gdma.gdma.out[0];
            c.running = true; c.desc = desc; c.peri_sel = trigger; c.conf0 = 4; c.conf1 = 1 << 12;
            if trigger == 0 {
                for (reg, value) in [(0x30, 1 << 28), (0x10, 1 << 27), (0x1c, 255), (0, 1 << 24)] {
                    bus.periph.spi2.write(reg, value);
                }
                bus.spi2_dma_tx();
                assert_eq!(bus.periph.spi2.take_transfer().unwrap().tx[..16], [7; 16]);
            } else {
                let c = &mut bus.periph.gdma.gdma.inp[0];
                c.running = true; c.desc = desc + 32; c.peri_sel = 6;
                bus.aes_dma_step();
                assert_eq!(bus.periph.aes.state, 2);
            }
            let c = &bus.periph.gdma.gdma.out[0];
            assert!(!c.running);
            assert_eq!(c.int_raw & 12, 4, "OUT_DSCR_ERR, no OUT_TOTAL_EOF");
        }
    }

    #[test]
    fn pcr_tx_reset_clears_an_allocated_transmitter() {
        let mut bus = SocBus::new(1024, [0; 6]);
        bus.periph.optional.parlio.tx().fifo.extend([1, 2, 3]);
        bus.write32(0x6009_60ac, 1 << 18).unwrap();
        assert_eq!(bus.periph.optional.parlio.tx().fifo.len(), 3);
        bus.write32(0x6009_60ac, (1 << 18) | (1 << 19)).unwrap();
        assert!(bus.periph.optional.parlio.tx().fifo.is_empty());
    }

    #[test]
    fn parlio_clock_off_prefill_mirrored_lanes_and_eof() {
        for auto in [0, 4] {
        let mut bus = SocBus::new(1024, [0; 6]);
        let frames = Frames::default();
        bus.board = Box::new(Board(frames.clone()));
        for (pin, signal) in [(4, 47), (5, 48), (6, 47)] {
            bus.write32(0x6009_0004 + pin * 4, 1 << 12).unwrap();
            bus.write32(0x6009_1554 + pin * 4, signal).unwrap();
        }
        let desc = SRAM_LOW + 32;
        let data = SRAM_LOW + 64;
        bus.write32(desc, (1 << 31) | (12 << 12) | 12).unwrap();
        bus.write32(desc + 4, data).unwrap(); bus.write32(desc + 8, desc + 16).unwrap();
        bus.write32(desc + 16, (1 << 31) | (1 << 30) | (12 << 12) | 12).unwrap();
        bus.write32(desc + 20, data + 12).unwrap(); bus.write32(desc + 24, 0).unwrap();
        for i in 0..24 { bus.write8(data + i, 0b00_00_10_11).unwrap(); }
        let c = &mut bus.periph.gdma.gdma.out[0];
        c.running = true; c.desc = desc; c.peri_sel = 9; c.conf0 = auto; c.conf1 = 1 << 12;
        bus.write32(0x6009_60ac, 0).unwrap();
        assert_eq!(bus.read32(0x6001_5010).unwrap(), 1 << 31);
        assert_eq!(bus.periph.gdma.gdma.out[0].int_raw & 15, 11);
        assert!(!bus.periph.gdma.gdma.out[0].running);
        assert_eq!(bus.read32(desc).unwrap() >> 31, u32::from(auto == 0));
        bus.write32(0x6001_5014, 4).unwrap();
        bus.write32(0x6001_5008, (24 << 2) | (1 << 19) | (3 << 27)).unwrap();
        assert!(frames.lock().unwrap().is_empty());
        bus.write32(0x6009_60ac, (1 << 18) | (1 << 16) | 74).unwrap();
        assert_eq!(*frames.lock().unwrap(), [(4, vec![false; 24]), (6, vec![false; 24]), (5, vec![true; 24])]);
        assert_eq!(bus.periph.source_status()[1] & (1 << 31), 1 << 31);
        bus.periph.intmtx.map[63] = 3;
        bus.periph.refresh_lines();
        assert_eq!(bus.periph.intc.lines.level, 1 << 3);
        bus.write32(0x6001_5020, 4).unwrap();
        assert_eq!(bus.periph.source_status()[1] & (1 << 31), 0);
        bus.periph.refresh_lines();
        assert_eq!(bus.periph.intc.lines.level, 0);
        assert!(bus.periph.misc.active_optional.is_empty());
    }
    }
    #[test]
    fn parlio_bad_descriptor_never_publishes_data() {
        for case in 0..6 {
            let mut bus = SocBus::new(1024, [0; 6]);
            let desc = SRAM_LOW + 32;
            let data = SRAM_LOW + 64;
            bus.write32(desc, match case { 0 => 4 | (4 << 12), 1 => (1 << 31) | 3 | (4 << 12), 3 => 1 << 31, _ => (1 << 31) | 4 | (4 << 12) }).unwrap();
            bus.write32(desc + 4, if case == 2 { 0xffff_fffc } else { data }).unwrap();
            bus.write32(desc + 8, if case == 3 { desc } else { 0 }).unwrap();
            let c = &mut bus.periph.gdma.gdma.out[0];
            c.running = true; c.desc = if case == 4 { desc + 1 } else { desc }; c.peri_sel = 9; c.conf1 = 1 << 12;
            if case == 5 { bus.periph.optional.parlio.tx().fifo.resize(65535, 1); }
            bus.stage_parlio_dma();
            assert!(bus.periph.optional.parlio.tx().fifo.is_empty());
            assert_eq!(bus.periph.gdma.gdma.out[0].int_raw & 4, 4, "case {case}");
            assert!(!bus.periph.gdma.gdma.out[0].running);
        }
    }
}

#[cfg(test)]
mod pcnt_tests {
    use super::*;
    use emu_core::Bus;

    /// Rising edges on a pin routed to PCNT unit 0 reach its threshold; source 62 asserts and
    /// clears with INT_CLR (pcnt_reg.h: CONF0 POS_MODE 19:18, THR_THRES0_EN 14; INT_ENA 0x48).
    #[test]
    fn pulse_counter_interrupt_reaches_the_source_status() {
        let mut bus = SocBus::new(0x1_0003, [0; 6]);
        bus.write32(0x6009_1154 + 4 * 101, 0x80 | 5).unwrap();         // PCNT_SIG_CH0_IN0 from GPIO5
        bus.write32(0x6001_2000, (1 << 18) | (1 << 14)).unwrap();
        bus.write32(0x6001_2004, 2).unwrap();
        bus.write32(0x6001_2048, 1).unwrap();
        for level in [false, true, false, true] { esp_soc::SocBus::gpio_set_input(&mut bus, 5, level); bus.tick(64); }
        assert_eq!(bus.periph.pcnt.cnt[0], 2);
        assert_eq!(bus.periph.source_status()[1] & (1 << 30), 1 << 30);
        bus.write32(0x6001_204c, 1).unwrap();
        assert_eq!(bus.periph.source_status()[1] & (1 << 30), 0);
    }
}

#[cfg(test)]
mod fetch_tests {
    use super::*;
    use emu_core::Bus;

    /// The four-byte window, whole or cut short by the end of a backing buffer.
    #[test]
    fn fetch_reads_the_window_and_zero_fills_past_the_buffer() {
        let mut b = SocBus::new(0x1_0003, [0; 6]);
        b.sram[0x100..0x106].copy_from_slice(&[1, 2, 3, 4, 5, 6]);
        assert_eq!(b.fetch(SRAM_LOW + 0x100), Ok([1, 2, 3, 4]));
        assert_eq!(b.fetch(SRAM_LOW + 0x102), Ok([3, 4, 5, 6]));
        let n = b.sram.len();
        b.sram[n - 3..].copy_from_slice(&[7, 8, 9]);
        assert_eq!(b.fetch(SRAM_HIGH - 4), Ok([0, 7, 8, 9]));
        assert_eq!(b.fetch(SRAM_HIGH - 3), Ok([7, 8, 9, 0]));
        assert_eq!(b.fetch(SRAM_HIGH - 2), Ok([8, 9, 0, 0]));
        b.rom[..4].copy_from_slice(&[0x13, 0, 0, 0]);
        assert_eq!(b.fetch(ROM_LOW), Ok([0x13, 0, 0, 0]));
        let r = b.rom.len();
        b.rom[r - 1] = 0x82;
        assert_eq!(b.fetch(ROM_HIGH - 1), Ok([0x82, 0, 0, 0]));
        let l = b.lp_sram.len();
        b.lp_sram[l - 2..].copy_from_slice(&[0x42, 0x73]);
        assert_eq!(b.fetch(LP_SRAM_HIGH - 2), Ok([0x42, 0x73, 0, 0]));
        // The flash image ends three bytes into physical page 1.
        b.flash[0x1_0000..].copy_from_slice(&[0xa1, 0xb2, 0xc3]);
        b.mmu[0] = MMU_VALID | 1;
        assert_eq!(b.fetch(FLASH_LOW), Ok([0xa1, 0xb2, 0xc3, 0]));
        assert_eq!(b.fetch(FLASH_LOW + 2), Ok([0xc3, 0, 0, 0]));
        assert_eq!(b.fetch(FLASH_LOW + 3), Err(Fault::Unmapped));
        assert_eq!(b.last_fault, Some((FLASH_LOW + 3, false)));
    }
}

#[cfg(test)]
mod code_version_tests {
    use super::*;
    use emu_core::{Bus, Core};

    fn ver(b: &mut SocBus, pc: u32) -> u32 { let i = b.code_page(pc); b.page_versions()[i as usize] }
    fn moves(b: &mut SocBus, pc: u32, f: impl FnOnce(&mut SocBus)) -> bool { let v = ver(b, pc); f(b); ver(b, pc) != v }

    /// EX265: `fetch_ahead` returns exactly what `fetch` returns where it succeeds, `None` where
    /// it faults, and records no fault itself.
    #[test]
    fn fetch_ahead_is_fetch_without_its_fault_records() {
        let mut b = SocBus::new(0x2_0000, [0; 6]);
        for (i, v) in b.sram.iter_mut().enumerate() { *v = i as u8; }
        for (i, v) in b.lp_sram.iter_mut().enumerate() { *v = !(i as u8); }
        for (i, v) in b.rom.iter_mut().enumerate() { *v = (i >> 3) as u8; }
        for (i, v) in b.flash.iter_mut().enumerate() { *v = (i * 7) as u8; }
        b.mmu[0] = MMU_VALID | 1;
        b.mmu[2] = MMU_VALID | 5;   // beyond the flash image
        for pc in [SRAM_LOW, SRAM_LOW + 6, SRAM_LOW + 0xff, SRAM_HIGH - 4, SRAM_HIGH - 2, SRAM_HIGH, LP_SRAM_LOW + 8, LP_SRAM_HIGH - 1, LP_SRAM_HIGH,
                   ROM_LOW, ROM_HIGH - 3, ROM_HIGH, FLASH_LOW, FLASH_LOW + 0xfffe, FLASH_LOW + 0xffff, FLASH_LOW + 0x1_0000, FLASH_LOW + 0x2_0000,
                   FLASH_HIGH, 0x6000_0000, 0x3fff_fffe, u32::MAX - 1] {
            b.last_fault = None;
            let ahead = b.fetch_ahead(pc);
            assert_eq!(b.last_fault, None, "{pc:#x}: fetch_ahead recorded a fault");
            assert_eq!(ahead, b.fetch(pc).ok(), "{pc:#x}");
        }
    }

    /// EX265: the version layout; `u32::MAX` where nothing can be fetched.
    #[test]
    fn code_pages_index_physical_memory() {
        let mut b = SocBus::new(0x1_0000, [0; 6]);
        assert_eq!(b.page_versions().len(), CODE_PAGES);
        assert_eq!(b.code_page(SRAM_LOW), 0);
        assert_eq!(b.code_page(SRAM_LOW + 0x1ff), 1);
        assert_eq!(b.code_page(SRAM_HIGH - 1), SRAM_PAGES as u32 - 1);
        assert_eq!(b.code_page(LP_SRAM_LOW), SRAM_PAGES as u32);
        assert_eq!(b.code_page(LP_SRAM_HIGH - 1), ROM_CODE as u32 - 1);
        assert_eq!((b.code_page(ROM_LOW), b.code_page(ROM_HIGH - 1)), (ROM_CODE as u32, ROM_CODE as u32));
        assert_eq!((b.code_page(FLASH_LOW), b.code_page(FLASH_HIGH - 1)), (FLASH_CODE as u32, FLASH_CODE as u32));
        for pc in [SRAM_HIGH, LP_SRAM_HIGH, ROM_HIGH, FLASH_HIGH, 0x6000_0000, 0, u32::MAX] { assert_eq!(b.code_page(pc), u32::MAX, "{pc:#x}"); }
    }

    /// EX265: what moves the code versions and what leaves them alone: CPU stores to HP and LP
    /// SRAM, every DMA that writes SRAM, loaders, the flash array and the MMU.
    #[test]
    fn code_versions_move_with_every_write_that_can_change_fetched_code() {
        let mut b = SocBus::new(0x4_0000, [0; 6]);
        let pc = SRAM_LOW + 0x1000;
        // CPU stores
        assert!(moves(&mut b, pc, |b| b.write32(pc + 8, 1).unwrap()), "a word store on the page");
        assert!(moves(&mut b, pc, |b| b.write16(pc + 0xfe, 1).unwrap()), "a halfword store on the page");
        assert!(moves(&mut b, pc, |b| b.write8(pc + 0x102, 1).unwrap()), "a store in the first three bytes of the next page");
        assert!(!moves(&mut b, pc, |b| b.write8(pc + 0x103, 1).unwrap()), "a store past them");
        assert!(!moves(&mut b, pc, |b| b.write32(pc + 0x400, 1).unwrap()), "a store elsewhere");
        assert!(!moves(&mut b, pc, |b| b.write32(LP_SRAM_LOW, 1).unwrap()), "an LP SRAM store");
        assert!(moves(&mut b, LP_SRAM_LOW + 0x40, |b| b.write32(LP_SRAM_LOW + 0x44, 1).unwrap()), "an LP SRAM store on the page");
        assert!(!moves(&mut b, pc, |b| { let _ = b.write32(ROM_LOW, 1); let _ = b.write32(FLASH_LOW, 1); }), "faulting stores");
        assert!(!moves(&mut b, pc, |b| b.write32(0x6000_0004, 1).unwrap()), "a peripheral write");
        // DMA: 802.15.4 RX, WiFi RX, SDIO
        assert!(moves(&mut b, pc, |b| { b.periph.radio.rx_write = Some((pc + 0x10, vec![1, 2, 3])); b.radio_rx_store(); }), "802.15.4 RX DMA");
        assert!(moves(&mut b, pc, |b| assert!(b.sram_store(pc + 0xf0, &[1; 32]))), "WiFi RX DMA");
        assert!(moves(&mut b, pc + 0x100, |b| assert!(b.sram_store(pc + 0xf0, &[1; 32]))), "WiFi RX DMA, the second page");
        assert!(moves(&mut b, pc, |b| {
            let mut m = crate::sdio::Sram { base: SRAM_LOW, bytes: &mut b.sram, ver: &mut b.code_ver[..SRAM_PAGES] };
            crate::sdio::DmaMem::write(&mut m, pc + 0x20, &[1; 8]).unwrap();
        }), "SDIO SLC DMA");
        // loaders
        assert!(moves(&mut b, pc, |b| b.load_bytes(pc + 0x80, &[0x13]).unwrap()), "loading SRAM");
        assert!(moves(&mut b, ROM_LOW + 0x40, |b| b.load_bytes(ROM_HIGH - 8, &[0x13]).unwrap()), "loading the ROM");
        assert!(!moves(&mut b, ROM_LOW, |b| b.write32(pc, 1).unwrap()), "an SRAM store leaves the ROM");
        // the flash window
        assert!(!moves(&mut b, FLASH_LOW, |b| b.write32(pc, 1).unwrap()), "an SRAM store leaves the flash");
        assert!(moves(&mut b, FLASH_LOW, |b| b.write_flash(0x1000, &[0x13]).unwrap()), "writing the flash image");
        assert!(moves(&mut b, FLASH_LOW, |b| esp_soc::SocBus::set_flash_size(b, 0x4_0000)), "a new flash image");
        let spi0 = PERIPH_BASE + 0x2000;
        assert!(!moves(&mut b, FLASH_LOW, |b| b.write32(spi0 + SPI_MMU_ITEM_INDEX, 3).unwrap()), "an MMU index write");
        assert!(moves(&mut b, FLASH_LOW, |b| b.write32(spi0 + SPI_MMU_ITEM_CONTENT, MMU_VALID | 2).unwrap()), "an MMU entry write");
        assert!(!moves(&mut b, FLASH_LOW, |b| b.write32(spi0 + SPI_MMU_ITEM_CONTENT, MMU_VALID | 2).unwrap()), "the same MMU entry again");
        assert!(moves(&mut b, FLASH_LOW, |b| b.write32(spi0 + SPI_MMU_POWER_CTRL, 1 << 3).unwrap()), "an MMU page size write");
        assert!(moves(&mut b, FLASH_LOW, |b| { esp_soc::SocBus::reboot(b, [0; 6]); }), "a reset clears the MMU");
        // SPI1 (IDF v5.5.4 soc/esp32c6/register/soc/spi_mem_reg.h: CMD 0x0 bit 24 FLASH_SE, bit 18 USR; ADDR 0x4):
        // a sector erase changes the array, a status read does not.
        let spi1 = PERIPH_BASE + 0x3000;
        b.write32(spi1 + 4, 0x1000).unwrap();
        assert!(moves(&mut b, FLASH_LOW, |b| b.write32(spi1, 1 << 24).unwrap()), "a sector erase");
        assert!(!moves(&mut b, FLASH_LOW, |b| b.write32(spi1, 1 << 30).unwrap()), "a write enable");
        assert!(!moves(&mut b, FLASH_LOW, |b| b.write32(spi1, 1 << 27).unwrap()), "a status read (FLASH_RDSR)");
        assert!(!moves(&mut b, pc, |b| b.write32(spi1, 1 << 24).unwrap()), "a sector erase leaves SRAM");
    }

    /// GDMA: OUT descriptor write-backs (SPI2/AES/PARLIO through `gather_dma_out`, SHA) and the IN
    /// scatter of AES (and I2S RX: the same `GdmaInCh::receive` through the bus's stores).
    #[test]
    fn gdma_write_backs_and_scatter_move_code_versions() {
        // OUT_AUTO_WRBACK (conf0 bit 2) hands the descriptor back: a write to SRAM.
        let setup = |b: &mut SocBus, peri: u32, desc: u32, data: u32, len: u32| {
            for (a, w) in [(desc, (1 << 31) | (1 << 30) | (len << 12) | len), (desc + 4, data), (desc + 8, 0)] { b.write32(a, w).unwrap(); }
            let c = &mut b.periph.gdma.gdma.out[0];
            c.running = true; c.desc = desc; c.peri_sel = peri; c.conf0 = 4; c.conf1 = 1 << 12;
        };
        let mut b = SocBus::new(0x1_0000, [0; 6]);
        let desc = SRAM_LOW + 0x2000;
        setup(&mut b, 0, desc, SRAM_LOW + 0x3000, 16);
        assert!(moves(&mut b, desc, |b| { b.gather_dma_out(0, 16, &mut Vec::new()); }), "an OUT write-back");
        assert_eq!(b.sram32(desc) >> 31, 0);
        assert!(!moves(&mut b, SRAM_LOW + 0x3000, |b| { setup(b, 0, desc, SRAM_LOW + 0x3000, 16); b.gather_dma_out(0, 16, &mut Vec::new()); }), "the OUT buffer is only read");

        // SHA-256 of one block through trigger 7 (sha_reg.h: MODE 0x0, DMA_BLOCK_NUM 0xc, DMA_START 0x1c).
        let mut b = SocBus::new(0x1_0000, [0; 6]);
        setup(&mut b, 7, desc, SRAM_LOW + 0x3000, 64);
        b.write32(0x6008_9000, 2).unwrap();
        b.write32(0x6008_900c, 1).unwrap();
        assert!(moves(&mut b, desc, |b| b.write32(0x6008_901c, 1).unwrap()), "a SHA write-back");
        assert_eq!(b.sram32(desc) >> 31, 0);

        // AES: the result lands in the IN chain's buffer.
        let mut b = SocBus::new(0x1_0000, [0; 6]);
        let dest = SRAM_LOW + 0x5000;
        setup(&mut b, 6, desc, SRAM_LOW + 0x3000, 16);
        for (a, w) in [(desc + 16, (1 << 31) | 16), (desc + 20, dest), (desc + 24, 0)] { b.write32(a, w).unwrap(); }
        let c = &mut b.periph.gdma.gdma.inp[0];
        c.running = true; c.desc = desc + 16; c.peri_sel = 6;
        assert!(moves(&mut b, dest, |b| b.aes_dma_step()), "the AES IN scatter");
    }

    // RV32IMAC encodings (RISC-V unprivileged ISA, RV32I base): addi a0, zero, n; jal zero, 0.
    const fn li_a0(n: u32) -> u32 { (n << 20) | 0x513 }
    const J_SELF: u32 = 0x0000_006f;

    /// Run `pc` for `budget` instructions, many times over so that its blocks are built and,
    /// where there is a JIT backend, compiled; return a0 after each.
    fn run_at(b: &mut SocBus, cpu: &mut riscv_rv32::Cpu, pc: u32, budget: u32) -> u32 {
        let mut a0 = None;
        for _ in 0..80 {
            cpu.pc = pc; cpu.x[10] = 0;
            b.irq_dirty = false;   // nothing refreshes the lines here: a pending break would stop each run
            let (_, trap) = cpu.run(b, budget);
            assert_eq!(trap, None);
            assert!(a0.is_none_or(|v| v == cpu.x[10]));
            a0 = Some(cpu.x[10]);
        }
        a0.unwrap()
    }

    /// Self-modifying code (EX265 correctness): code rewritten by a CPU store inside its own
    /// block, by DMA, by an SPI1 program and by an MMU change runs as the new code. On the
    /// interpreter alone every case holds trivially; here blocks (and the JIT) must notice.
    #[test]
    fn rewritten_code_runs_as_rewritten() {
        let mut b = SocBus::new(0x2_0000, [0; 6]);
        let mut cpu = riscv_rv32::Cpu::new_rv32imac();
        let a = SRAM_LOW + 0x1000;
        // a CPU store to an instruction later in the same block
        let prog = [0x4080_12b7, 0x0020_0337, 0x5133_0313, 0x0062_a823, li_a0(1), J_SELF];   // lui t0,0x40801; lui t1,0x200; addi t1,t1,0x513; sw t1,16(t0); li a0,1; j .
        for _ in 0..3 {
            for (i, w) in prog.iter().enumerate() { b.write32(a + 4 * i as u32, *w).unwrap(); }
            assert_eq!(run_at(&mut b, &mut cpu, a, 8), 2, "the store rewrote `li a0, 1`");
        }
        // DMA (WiFi RX) over code that has run as blocks
        for (i, w) in [li_a0(3), J_SELF].iter().enumerate() { b.write32(a + 0x200 + 4 * i as u32, *w).unwrap(); }
        assert_eq!(run_at(&mut b, &mut cpu, a + 0x200, 4), 3);
        assert!(b.sram_store(a + 0x200, &li_a0(4).to_le_bytes()));
        assert_eq!(run_at(&mut b, &mut cpu, a + 0x200, 4), 4, "DMA rewrote the block");
        // LP SRAM
        for (i, w) in [li_a0(5), J_SELF].iter().enumerate() { b.write32(LP_SRAM_LOW + 4 * i as u32, *w).unwrap(); }
        assert_eq!(run_at(&mut b, &mut cpu, LP_SRAM_LOW, 4), 5);
        b.write32(LP_SRAM_LOW, li_a0(6)).unwrap();
        assert_eq!(run_at(&mut b, &mut cpu, LP_SRAM_LOW, 4), 6, "a store rewrote LP SRAM code");
        // flash: two 64 KB pages with different code, mapped in turn, then page 1 erased and programmed
        for (page, n) in [(0usize, 7), (1, 8)] {
            for (i, w) in [li_a0(n), J_SELF].iter().enumerate() { b.flash[(page << 16) + 4 * i..][..4].copy_from_slice(&w.to_le_bytes()); }
        }
        b.invalidate_code();
        let spi0 = PERIPH_BASE + 0x2000;
        b.write32(spi0 + SPI_MMU_ITEM_INDEX, 0).unwrap();
        b.write32(spi0 + SPI_MMU_ITEM_CONTENT, MMU_VALID).unwrap();
        assert_eq!(run_at(&mut b, &mut cpu, FLASH_LOW, 4), 7);
        b.write32(spi0 + SPI_MMU_ITEM_CONTENT, MMU_VALID | 1).unwrap();
        assert_eq!(run_at(&mut b, &mut cpu, FLASH_LOW, 4), 8, "the MMU remapped the window");
        // SPI1 (spi_mem_reg.h: CMD 0x0, ADDR 0x4, W0 0x58): a sector erase (FLASH_SE, bit 24) of
        // the mapped sector leaves all ones (not code), then a page program (FLASH_PP, bit 25; the
        // byte count in ADDR bits 31:24) writes `li a0, 9; j .`.
        let spi1 = PERIPH_BASE + 0x3000;
        b.write32(spi1 + 4, 0x1_0000).unwrap();
        b.write32(spi1, 1 << 24).unwrap();
        assert_eq!(b.fetch(FLASH_LOW), Ok([0xff; 4]));
        b.write32(spi1 + 0x58, li_a0(9)).unwrap();
        b.write32(spi1 + 0x5c, J_SELF).unwrap();
        b.write32(spi1 + 4, 0x1_0000 | 8 << 24).unwrap();
        b.write32(spi1, 1 << 25).unwrap();
        assert_eq!(b.fetch(FLASH_LOW), Ok(li_a0(9).to_le_bytes()), "the page program reached the array");
        assert_eq!(run_at(&mut b, &mut cpu, FLASH_LOW, 4), 9, "SPI1 rewrote flash code");
        let (builds, _, compiled, _) = cpu.code_cache_stats().unwrap();
        assert!(builds > 0, "blocks ran");
        if riscv_rv32::jit::AVAILABLE && std::env::var_os("RV32_JIT").is_none_or(|v| v != "0") { assert!(compiled > 0, "the JIT ran"); }
    }
}

#[cfg(test)]
mod radio154_tests {
    use super::*;
    use esp_periph::Device;

    /// The host relay queue: a guest TX is queued at its TX_START fetch, and a hardware
    /// ACK is queued when its turnaround expires in the tick, each once, oldest first.
    #[test]
    fn tx_and_ack_starts_are_queued_once_for_the_host() {
        let mut bus = SocBus::new(1024, [0; 6]);
        // A guest TX: SRAM holds [PSDU length incl. FCS][MAC frame], TX_START fetches it.
        let mac = [0x41u8, 0xd8, 0x01, 0xaa, 0xbb];
        bus.sram[0x100] = (mac.len() + 2) as u8;
        bus.sram[0x101..0x101 + mac.len()].copy_from_slice(&mac);
        bus.periph.radio.write(0xd0, SRAM_LOW + 0x100);
        bus.periph.radio.write(0x00, crate::radio::CMD_TX_START);
        bus.radio_tx_fetch();
        assert_eq!(bus.radio154_take(), vec![(11, mac.to_vec())]);
        assert!(bus.radio154_take().is_empty(), "drained");

        // A hardware ACK: promiscuous with auto-ACK, an AR frame reported complete,
        // the ACK starts one turnaround (192 µs = 30720 cycles at 160 MHz) later.
        let mut bus = SocBus::new(1024, [0; 6]);
        bus.periph.radio.write(0x04, crate::radio::CONF_AUTO_ACK_TX | crate::radio::CONF_PROMISCUOUS);
        bus.periph.radio.write(0xe0, SRAM_LOW + 0x200);
        bus.periph.radio.write(0x00, crate::radio::CMD_RX_START);
        let unicast_ar = [0x61u8, 0xd8, 0x2d, 0xcd, 0xab, 0x02, 0x00, 0x01, 0x01, 0x01, 0x00, 0x01, 0x74, 0x12, 0x00, 0xaa, 0xbb];
        assert!(bus.radio_receive(&unicast_ar, -60, 200, None));
        assert!(bus.radio154_take().is_empty(), "the ACK is not on the air yet");
        bus.tick(30_720);
        assert_eq!(bus.radio154_take(), vec![(11, vec![0x02, 0x10, 0x2d])]);
        assert!(bus.radio154_take().is_empty(), "queued once, not per tick");
    }

    /// The same paths driven through the mounted MMIO registers at the
    /// IEEE802154 base 0x600A3000 (block 0xa3, radio.rs:1) instead of direct
    /// `radio.write` calls: CMD_RX_START arms RX, a frame reported complete
    /// lands in SRAM at DMA_RX_ADDR with RX_SFD_DONE|RX_DONE in EVENT_STATUS
    /// (0x64) and the ZB_MAC source raised, W1C clears it; then CMD_TX_START
    /// queues the frame for the host and TX_DONE returns the radio to Idle.
    #[test]
    fn mmio_rx_and_tx_state_transitions_raise_events() {
        const BASE: u32 = 0x600a_3000;
        const BROADCAST: [u8; 19] = [0x41, 0xd8, 0x01, 0xcd, 0xab, 0xff, 0xff, 0x01, 0x01, 0x01, 0x00, 0x01, 0x74, 0x12, 0x00, 0x07, 0, 0, 0];
        let mut bus = SocBus::new(1024, [0; 6]);
        bus.write32(BASE + 0x04, crate::radio::CONF_AUTO_ACK_TX | crate::radio::CONF_AUTO_ACK_RX | 1 << 28).unwrap();
        bus.write32(BASE + 0x08, 0x0002).unwrap(); bus.write32(BASE + 0x0c, 0xabcd).unwrap();
        bus.write32(BASE + 0x10, u32::from_le_bytes([0x02, 0x00, 0x00, 0xfe])).unwrap();
        bus.write32(BASE + 0x14, u32::from_le_bytes([0xff, 0x00, 0x00, 0x02])).unwrap();
        bus.write32(BASE + 0x60, 0x1fff).unwrap(); bus.write32(BASE + 0x68, 0x7fff_ffff).unwrap(); bus.write32(BASE + 0x78, 0x7fff_ffff).unwrap();
        bus.write32(BASE + 0xe0, SRAM_LOW + 0x200).unwrap(); // DMA_RX_ADDR
        bus.write32(BASE, crate::radio::CMD_RX_START).unwrap();
        assert_eq!(bus.periph.radio.state, crate::radio::RadioState::Rx, "CMD_RX_START armed RX");
        assert!(bus.radio_receive(&BROADCAST, -60, 200, None), "complete frame taken");
        assert_eq!(bus.periph.radio.state, crate::radio::RadioState::Idle, "RX_DONE returns to idle (no AR)");
        let events = bus.read32(BASE + 0x64).unwrap();
        assert_eq!(events & (crate::radio::EVENT_RX_SFD_DONE | crate::radio::EVENT_RX_DONE),
            crate::radio::EVENT_RX_SFD_DONE | crate::radio::EVENT_RX_DONE, "EVENT_STATUS 0x64");
        assert_ne!(Device::irq_sources(&bus.periph.radio), 0, "ZB_MAC source raised");
        assert_eq!(bus.read32(BASE + 0xa4).unwrap(), 21, "RX_LENGTH incl. FCS");
        assert_eq!(bus.sram[0x200], 21);
        assert_eq!(&bus.sram[0x201..0x201 + BROADCAST.len()], &BROADCAST[..], "frame in SRAM at DMA_RX_ADDR");
        assert_eq!((bus.sram[0x200 + 20], bus.sram[0x200 + 21]), ((-60i8) as u8, 200), "RSSI, LQI trail the frame");
        bus.write32(BASE + 0x64, crate::radio::EVENT_RX_SFD_DONE | crate::radio::EVENT_RX_DONE).unwrap(); // W1C
        assert_eq!(Device::irq_sources(&bus.periph.radio), 0, "W1C drops the source");
        // TX through MMIO: DMA_TX_ADDR + CMD_TX_START fetch and queue the frame.
        let mac = [0x41u8, 0xd8, 0x01, 0xaa, 0xbb];
        bus.sram[0x100] = (mac.len() + 2) as u8;
        bus.sram[0x101..0x101 + mac.len()].copy_from_slice(&mac);
        bus.write32(BASE + 0xd0, SRAM_LOW + 0x100).unwrap();
        bus.write32(BASE, crate::radio::CMD_TX_START).unwrap();
        assert_eq!(bus.periph.radio.state, crate::radio::RadioState::Tx);
        assert_eq!(bus.radio154_take(), vec![(11, mac.to_vec())], "fetch queued the frame");
        // The bus tick fast-forwards to the next radio deadline per call (SFD,
        // then TX_DONE), so pump until the air time has elapsed.
        for _ in 0..20 {
            bus.tick(100_000);
            if bus.periph.radio.state == crate::radio::RadioState::Idle { break; }
        }
        assert_eq!(bus.periph.radio.state, crate::radio::RadioState::Idle, "TX_DONE (no AR) returns to idle");
        assert_ne!(bus.read32(BASE + 0x64).unwrap() & crate::radio::EVENT_TX_DONE, 0);
    }
}
