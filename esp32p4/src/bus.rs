//! ESP32-P4 memory map (IDF v5.5.3 components/soc/esp32p4/include/soc/soc.h and ext_mem_defs.h).
//!
//! L2MEM (768 KB at 0x4FF00000) holds code and data; the 128 KB mask ROM sits at 0x4FC00000, the
//! 8 KB TCM at 0x30100000, the LP ROM and LP RAM at 0x50100000 / 0x50108000. Flash
//! (0x40000000) and PSRAM (0x48000000) are 64 MB windows, each behind its own 1024-entry MMU of
//! 64 KB pages, programmed through the item index / content registers of the flash controller
//! (SPI_MEM_C) and of the PSRAM controller (SPI_MEM_S). Each of these has a non-cacheable alias
//! at +0x4000_0000 (SOC_NON_CACHEABLE_OFFSET); caches are not modelled, so both views are one.
//!
//! The bus versions the code it fetches (`Bus::page_versions`, laid out at `CODE_PAGES`), so the
//! cores run decoded blocks and their JIT (EX265, EX269).

use crate::periph::Peripherals;
use emu_core::Core as _;
use riscv_rv32::bus::{Bus, Fault};
use riscv_rv32::Cpu;

pub const ROM_LOW: u32 = 0x4FC0_0000;
pub const ROM_HIGH: u32 = 0x4FC2_0000;
pub const L2MEM_LOW: u32 = 0x4FF0_0000;
pub const L2MEM_HIGH: u32 = 0x4FFC_0000;
pub const TCM_LOW: u32 = 0x3010_0000;
pub const TCM_HIGH: u32 = 0x3010_2000;
pub const LP_ROM_LOW: u32 = 0x5010_0000;
pub const LP_ROM_HIGH: u32 = 0x5010_4000;
pub const LP_RAM_LOW: u32 = 0x5010_8000;
pub const LP_RAM_HIGH: u32 = 0x5011_0000;
/// The LP core's reset PC when no boot address is programmed: the 128-byte vector
/// table sits at the LP RAM base (`SOC_RTC_DRAM_LOW` 0x50108000, soc/esp32p4/include/soc/soc.h:173)
/// and `.text.vectors` (the reset vector) links at +0x80 (IDF v5.5.4
/// components/ulp/ld/lp_core_riscv.ld; `RESET_HANDLER_ADDR` = LP RAM base + 0x80 in
/// components/ulp/lp_core/lp_core.c). With the LP ROM in the boot path firmware
/// instead programs LP_SYSTEM_LP_CORE_BOOT_ADDR (+0x18, `lp_core_ll_set_boot_address`)
/// and this pump starts there; `ulp_lp_core_run` with `skip_lp_rom_boot` programs
/// exactly this address.
pub const LP_RESET_VECTOR: u32 = LP_RAM_LOW + 0x80;
/// The LP core clock: LP_FAST from the RC oscillator, budgeted at 16 MHz (IDF v5.5.4
/// components/ulp/lp_core/lp_core/lp_core_utils.c: LP_CORE_CPU_FREQUENCY_HZ 16000000 for
/// CONFIG_RTC_FAST_CLK_SRC_RC_FAST, the default). The pump runs one LP instruction per
/// CPU_HZ / LP_HZ HP cycles.
pub const LP_HZ: u64 = 16_000_000;
pub const FLASH_LOW: u32 = 0x4000_0000;
pub const FLASH_HIGH: u32 = 0x4400_0000;
pub const PSRAM_LOW: u32 = 0x4800_0000;
pub const PSRAM_HIGH: u32 = 0x4C00_0000;
pub const UNCACHED_OFFSET: u32 = 0x4000_0000;
pub const MMU_ENTRIES: usize = 1024;
pub const MMU_PAGE_SHIFT: u32 = 16;
/// Flash MMU entry: page in bits 10:0, VALID bit 12 (SENSITIVE bit 13 marks encrypted pages).
pub const MMU_FLASH_VALID: u32 = 1 << 12;
pub const MMU_FLASH_PAGE_MASK: u32 = 0x7ff;
/// PSRAM MMU entry: page in bits 9:0, ACCESS_PSRAM bit 10, VALID bit 11.
pub const MMU_PSRAM_VALID: u32 = 1 << 11;
pub const MMU_PSRAM_PAGE_MASK: u32 = 0x3ff;
/// The controllers the MMUs are reached through, and their item registers
/// (register/hw_ver1/soc/spi_mem_c_reg.h:2627-2654, spi_mem_s_reg.h).
pub const FLASH_SPI0: u32 = 0x5008_C000;
pub const PSRAM_MSPI0: u32 = 0x5008_E000;
pub const SPI_MMU_ITEM_CONTENT: u32 = 0x37c;
pub const SPI_MMU_ITEM_INDEX: u32 = 0x380;
/// Both cores' CLIC blocks (include/soc/clic_reg.h).
pub const CLIC_LOW: u32 = 0x2080_0000;
pub const CLIC_HIGH: u32 = 0x2082_0000;

/// Which MMU an item register belongs to.
#[derive(Clone, Copy)]
enum Mmu { Flash, Psram }

const CODE_PAGE_SHIFT: u32 = emu_core::bus::VPAGE_SHIFT;
const L2_CODE: usize = 0;
const TCM_CODE: usize = L2_CODE + ((L2MEM_HIGH - L2MEM_LOW) >> CODE_PAGE_SHIFT) as usize;
const LP_CODE: usize = TCM_CODE + ((TCM_HIGH - TCM_LOW) >> CODE_PAGE_SHIFT) as usize;
const ROM_CODE: usize = LP_CODE + ((LP_RAM_HIGH - LP_RAM_LOW) >> CODE_PAGE_SHIFT) as usize;
const FLASH_CODE: usize = ROM_CODE + 1;
const PSRAM_CODE: usize = FLASH_CODE + MMU_ENTRIES;
/// Decoded-code versions (`Bus::page_versions`, EX265), one array for both cores: one counter
/// per 256-byte page of L2MEM, TCM and LP RAM, one for both mask ROMs, one per 64 KB page of the
/// flash window (its MMU entry; the uncached alias shares it), then one per 256-byte physical
/// page of PSRAM (every virtual address of a page, through either alias, has one version), which
/// `SocBus::resize_psram` adds to these. Memory map: IDF v5.5.4
/// components/soc/esp32p4/include/soc/soc.h:152-182, the same for every revision; MMU entries:
/// ext_mem_defs.h:57-78.
const CODE_PAGES: usize = PSRAM_CODE;
/// The PSRAM array size a request sizes to, so the backing never falls short of
/// what the guest reads from MR2 (see `resize_psram`): the density codes exist
/// only for 4/8/16/32/64 MiB (`esp_periph::opi_psram_density`, the same AP-field
/// table the hex driver decodes). Zero stays absent.
pub(crate) fn coherent_psram_size(bytes: usize) -> usize {
    if bytes == 0 { return 0; }
    [4usize, 8, 16, 32, 64].iter().map(|mb| mb << 20).find(|&s| bytes <= s).unwrap_or(bytes)
}
/// Every bus starts its versions where no earlier bus's can still be.
static CODE_EPOCH: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// The code versions of `n` bytes written at offset `off` of the memory whose versions start at
/// `code`: its pages, and the page before when the write reaches into the first three bytes of
/// one (a four-byte instruction there starts on that page). Indices past the array have no
/// version: `code_page` never gives one out.
#[inline(always)]
fn bump(ver: &mut [u32], code: usize, off: usize, n: usize) {
    let first = code + (off.saturating_sub(emu_core::bus::PREV_PAGE_BYTES as usize) >> CODE_PAGE_SHIFT);
    let last = (code + ((off + n.max(1) - 1) >> CODE_PAGE_SHIFT)).min(ver.len() - 1);
    if let Some(pages) = ver.get_mut(first..=last) { for v in pages { *v = v.wrapping_add(1); } }
}
/// The flash array changed at `n` bytes from `off`: the version of every flash-window page whose
/// MMU entry maps them, or the three bytes before (`fetch` reads an instruction's bytes on from
/// where its first one is, so one ending a 64 KB page reads the next flash page).
fn bump_flash(ver: &mut [u32], mmu: &[u32; MMU_ENTRIES], off: usize, n: usize) {
    let (lo, hi) = (off.saturating_sub(emu_core::bus::PREV_PAGE_BYTES as usize), off + n.max(1));
    for (page, &e) in mmu.iter().enumerate() {
        let at = ((e & MMU_FLASH_PAGE_MASK) as usize) << MMU_PAGE_SHIFT;
        if e & MMU_FLASH_VALID != 0 && at < hi && lo < at + (1 << MMU_PAGE_SHIFT) { ver[FLASH_CODE + page] = ver[FLASH_CODE + page].wrapping_add(1); }
    }
}

/// What the SDMMC host's IDMAC and the USB-OTG core's DMA reach: L2MEM and PSRAM
/// (SOC_SDMMC_PSRAM_DMA_CAPABLE, SOC_PSRAM_DMA_CAPABLE, IDF v5.5.3 include/soc/soc_caps.h;
/// components/usb/hcd_dwc.c:50, the USB-DWC's DMA reaching external RAM on the P4), at
/// their cached or uncached addresses. Caches are not modelled, so a DMA access sees what the
/// cores wrote. A write moves the code versions of what it wrote (`ver`).
struct DmaView<'a> { l2mem: &'a mut [u8], psram: &'a mut [u8], mmu: &'a [u32; MMU_ENTRIES], ver: &'a mut [u32] }
/// HP UART0/1 FIFO registers (IDF v5.5.4 components/soc/esp32p4/register/soc/reg_base.h).
const UART_FIFOS: [u32; 2] = [0x500c_a000, 0x500c_b000];

impl DmaView<'_> {
    /// The memory at `addr` and how many bytes of it are contiguous there, with where its code
    /// versions start and its offset in that memory.
    fn span(&mut self, addr: u32) -> Result<(&mut [u8], usize, usize), Fault> {
        let a = if (0x8000_0000..0x9000_0000).contains(&addr) { addr - UNCACHED_OFFSET } else { addr };
        match a {
            L2MEM_LOW..=0x4FFB_FFFF => { let o = (a - L2MEM_LOW) as usize; Ok((&mut self.l2mem[o..], L2_CODE, o)) }
            PSRAM_LOW..=0x4BFF_FFFF => {
                let entry = self.mmu[((a - PSRAM_LOW) >> MMU_PAGE_SHIFT) as usize];
                if entry & MMU_PSRAM_VALID == 0 { return Err(Fault::Unmapped); }
                let off = (((entry & MMU_PSRAM_PAGE_MASK) as usize) << MMU_PAGE_SHIFT) | (a & 0xffff) as usize;
                let page_end = (off | 0xffff) + 1;
                self.psram.get_mut(off..page_end.min(self.psram.len())).filter(|s| !s.is_empty()).map(|s| (s, PSRAM_CODE, off)).ok_or(Fault::Unmapped)
            }
            _ => Err(Fault::Unmapped),
        }
    }
}
impl esp_periph::sdmmc::SdmmcMemory for DmaView<'_> {
    fn read(&mut self, mut addr: u32, mut buf: &mut [u8]) -> Result<(), Fault> {
        while !buf.is_empty() {
            let (s, _, _) = self.span(addr)?;
            let n = s.len().min(buf.len());
            buf[..n].copy_from_slice(&s[..n]);
            buf = &mut buf[n..];
            addr = addr.wrapping_add(n as u32);
        }
        Ok(())
    }
    /// A write that faults part-way has still changed, and versioned, the spans before the fault.
    fn write(&mut self, mut addr: u32, mut data: &[u8]) -> Result<(), Fault> {
        while !data.is_empty() {
            let (s, code, off) = self.span(addr)?;
            let n = s.len().min(data.len());
            s[..n].copy_from_slice(&data[..n]);
            bump(self.ver, code, off, n);
            data = &data[n..];
            addr = addr.wrapping_add(n as u32);
        }
        Ok(())
    }
}

/// An AXI-GDMA OUT channel's view of memory: descriptors and buffers in L2MEM or PSRAM.
struct AxiOut<'a> { mem: DmaView<'a>, channel: &'a mut esp_periph::gdma::GdmaOutCh }
impl esp_periph::gdma::OutMemory for AxiOut<'_> {
    fn out_channel(&mut self) -> &mut esp_periph::gdma::GdmaOutCh { self.channel }
    fn word(&mut self, address: u32) -> Result<u32, Fault> {
        let mut b = [0u8; 4];
        esp_periph::sdmmc::SdmmcMemory::read(&mut self.mem, address, &mut b)?;
        Ok(u32::from_le_bytes(b))
    }
    fn append(&mut self, address: u32, count: usize, out: &mut Vec<u8>) -> Result<(), (u32, Fault)> {
        let start = out.len();
        out.resize(start + count, 0);
        esp_periph::sdmmc::SdmmcMemory::read(&mut self.mem, address, &mut out[start..]).map_err(|f| { out.truncate(start); (address, f) })
    }
    fn writeback(&mut self, address: u32, value: u32) -> Result<(), Fault> {
        esp_periph::sdmmc::SdmmcMemory::write(&mut self.mem, address, &value.to_le_bytes())
    }
}

pub struct SocBus {
    pub rom: Vec<u8>,
    pub l2mem: Vec<u8>,
    pub tcm: Vec<u8>,
    pub lp_rom: Vec<u8>,
    pub lp_ram: Vec<u8>,
    pub flash: Vec<u8>,
    pub psram: Vec<u8>,
    /// Changing these or the memories above from outside the guest needs `invalidate_code`.
    pub mmu_flash: Box<[u32; MMU_ENTRIES]>,
    pub mmu_psram: Box<[u32; MMU_ENTRIES]>,
    /// `Bus::page_versions` (`CODE_PAGES`); it only grows, as the JIT's code requires
    code_ver: Vec<u32>,
    pub mmu_flash_index: u32,
    pub mmu_psram_index: u32,
    pub periph: Peripherals,
    /// wafer version the efuses report, kept across a reset
    pub wafer: (u32, u32),
    pub board: esp_soc::Board,
    pub cycles: u64,
    pub last_fault: Option<(u32, bool)>,
    /// a peripheral write may have moved an interrupt line: re-derive before the next instruction
    pub irq_dirty: bool,
    /// A UART interrupt enable was written: its level is presented after the delivery latency (see `periph_write`).
    ena_latency: esp_periph::uart::EnaLatency,
    /// Host input is queued on a UART or an INT_ENA latency is pending: the only time the tick and the idle
    /// deadline look at the UARTs, so an ordinary run pays one flag test for them.
    pub(crate) uart_busy: bool,
    pub gpio_events: Option<Vec<(u64, u8, bool)>>,
    pub debug: esp_soc::DebugFlags,
    /// the core the machine is running, for the core-local CLIC window (`Soc::select_core`)
    pub cur_core: usize,
    /// each hart's LR reservation (the word); a store by the other hart to it breaks it
    pub reservation: [Option<u32>; 2],
    /// the core whose store requested the pending software reset, and that store's PC
    pub reset_request: Option<(usize, u32)>,
    /// where each core was when the reset took effect (`SocBus::note_core_pcs`)
    pub core_pcs: [u32; 2],
    /// HP sleep state (sleep.rs): 0 awake, SLEEP_LIGHT/SLEEP_DEEP while the PMU
    /// SLP_WAKEUP_CNTL0.SLEEP_REQ sequence is parked, cleared by the wake that ends it.
    pub(crate) sleep_mode: u8,
    /// The LP core hart, pumped from `tick` at LP_HZ (see `pump_lp`), on the P4's
    /// RV32IMAC LP core (SOC_LP_CORE_SUPPORTED, soc_caps.h:50). `None` until the first
    /// PMU wake (HP comm trigger or LP-timer alarm with the source enabled in
    /// PWR2.wakeup_en); held in reset again by a chip reboot, where HP firmware
    /// reloads and re-runs it (`ulp_lp_core_load_binary` + `ulp_lp_core_run`).
    pub lp_cpu: Option<Cpu>,
    /// HP cycles accumulated toward LP instructions
    pub(crate) lp_acc: u64,
    /// The LP core asked PMU to sleep it (PWR1.sleep_req with slp_stall_en): not pumped
    /// until a wakeup source enabled in PWR2.wakeup_en fires.
    pub(crate) lp_asleep: bool,
    /// slp_reset_en sampled when the sleep was taken: wake restarts at the boot
    /// address instead of resuming after the sleep request.
    pub(crate) lp_sleep_reset: bool,
    /// LP instructions the pump has retired (the end-of-run report's LP figure;
    /// `Machine` counts only the HP cores).
    pub lp_steps: u64,
    /// EX133 virtual-quanta deferral: armed by the machine across a multi-quantum run; a
    /// non-plain access then stops the executor in front of the instruction instead of
    /// executing at stale device time.
    pub(crate) defer_mmio: bool,
    pub(crate) mmio_deferred: bool,
}

impl SocBus {
    pub fn new(flash_size: usize, mac: [u8; 6], wafer: (u32, u32)) -> Self {
        SocBus {
            rom: vec![0; (ROM_HIGH - ROM_LOW) as usize], l2mem: vec![0; (L2MEM_HIGH - L2MEM_LOW) as usize], tcm: vec![0; (TCM_HIGH - TCM_LOW) as usize],
            lp_rom: vec![0; (LP_ROM_HIGH - LP_ROM_LOW) as usize], lp_ram: vec![0; (LP_RAM_HIGH - LP_RAM_LOW) as usize],
            flash: vec![0xff; flash_size], psram: Vec::new(),
            mmu_flash: Box::new([0; MMU_ENTRIES]), mmu_psram: Box::new([0; MMU_ENTRIES]), mmu_flash_index: 0, mmu_psram_index: 0,
            code_ver: vec![CODE_EPOCH.fetch_add(1 << 20, std::sync::atomic::Ordering::Relaxed); CODE_PAGES],
            periph: Peripherals::new(mac, wafer), wafer, board: Box::new(esp_soc::NoBoard),
            cycles: 0, last_fault: None, irq_dirty: true, ena_latency: Default::default(), uart_busy: false, gpio_events: None, debug: Default::default(), cur_core: 0, reservation: [None; 2], reset_request: None, core_pcs: [0; 2], sleep_mode: 0,
            lp_cpu: None, lp_acc: 0, lp_asleep: false, lp_sleep_reset: false, lp_steps: 0,
            defer_mmio: false, mmio_deferred: false,
        }
    }

    /// Where the LP core starts: LP_SYSTEM_LP_CORE_BOOT_ADDR (+0x18) when firmware
    /// programmed it (the LP-ROM path programs LP ROM base, the
    /// `skip_lp_rom_boot` path `LP_RESET_VECTOR`), else the reset vector. A boot
    /// address inside the LP ROM whose word is zero means no LP ROM was loaded
    /// (the rev300 ROM ELF carries no LP-ROM segment): the LP-ROM bootloader is
    /// then trampolined to the app boot address firmware left in
    /// LP_SYSTEM_BOOT_ADDR_HP_LP_REG (+0x28, `lp_core_ll_set_app_boot_address`),
    /// its documented jump target (IDF v5.5.4 lp_core.c:73-89, lp_core_ll.h:134-142).
    /// A loaded (nonzero) LP ROM word executes in place.
    fn lp_boot_addr(&self) -> u32 {
        let boot = self.periph.lp.lp_boot_addr();
        if (LP_ROM_LOW..LP_ROM_HIGH).contains(&boot) {
            let off = (boot - LP_ROM_LOW) as usize;
            let word = self.lp_rom.get(off..off + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()));
            if word == 0 {
                let app = self.periph.lp.lp_app_boot_addr();
                return if app != 0 { app } else { LP_RESET_VECTOR };
            }
        }
        if boot != 0 { boot } else { LP_RESET_VECTOR }
    }

    /// A fresh LP hart at its boot address: RV32IMAC (the LP toolchain is
    /// `-march=rv32imac_zicsr_zifencei`, IDF v5.5.4
    /// components/ulp/cmake/toolchain-lp-core-riscv.cmake), hartid 1 (the HP
    /// cores are 0 and 1 on this chip; no P4 header names a different LP hart id,
    /// mirroring the C5/S31 LP harts).
    fn new_lp_cpu(boot: u32) -> Cpu {
        let mut c = Cpu::new_rv32imac();
        c.hartid = 1;
        c.vec_always = true;   // start.S writes mtvec mode 0; the P4 vector table is per-cause jumps anyway
        c.pc = boot;
        c
    }

    /// LP start/wake transitions, evaluated at pump boundaries: a PMU comm HP
    /// trigger (LP_INT_RAW bit 31, wakeup_en LP_CORE_LL_WAKEUP_SOURCE_HP_CPU bit 22,
    /// hal/esp32p4/include/hal/lp_core_ll.h) or an LP-timer-1 alarm (LP_TIMER LP raw
    /// bit 31, wakeup_en bit 18, the `LP_CORE_LL_WAKEUP_SOURCE_LP_TIMER` normal
    /// wakeup timer) powers the core up from held, or wakes it from sleep —
    /// restarting at the boot address when slp_reset_en was set at sleep entry,
    /// resuming in place otherwise. LP UART/IO/ETM/VAD wakeups have no modelled
    /// source yet (named seams, as on the C5).
    fn lp_wake_check(&mut self) {
        let en = self.periph.pmu.lp_wakeup_en;
        let hp_wake = en & (1 << 22) != 0 && self.periph.pmu.lp_int_raw & (1 << 31) != 0;
        let tim_wake = en & (1 << 18) != 0 && self.periph.lp.lp_timer_lp_raw & (1 << 31) != 0;
        let boot = self.lp_boot_addr();
        if let Some(cpu) = &mut self.lp_cpu {
            if self.lp_asleep && (hp_wake || tim_wake) {
                self.lp_asleep = false;
                self.periph.pmu.lp_int_raw |= 1 << 26;   // LP_CPU_WAKEUP_INT_RAW (pmu_reg.h:3250)
                self.periph.pmu.lp_wakeup_cause = (hp_wake as u32) << 22 | (tim_wake as u32) << 18; // PWR3
                if self.lp_sleep_reset {
                    Cpu::reset(cpu);
                    cpu.pc = boot;
                }
            }
        } else if hp_wake || tim_wake {
            self.lp_cpu = Some(Self::new_lp_cpu(boot));
            self.lp_asleep = false;
            self.periph.pmu.lp_int_raw |= 1 << 26;
            self.periph.pmu.lp_wakeup_cause = (hp_wake as u32) << 22 | (tim_wake as u32) << 18;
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
        let div = (crate::periph::CPU_HZ / LP_HZ).max(1);
        let steps = self.lp_acc / div;
        self.lp_acc %= div;
        let mut left = steps.min(u32::MAX as u64) as u32;
        let mut cpu = self.lp_cpu.take().unwrap();
        while left > 0 {
            // The P4 LP core is not single-vector (no SOC_LP_CORE_SINGLE_INTERRUPT_VECTOR
            // in soc/esp32p4/include/soc/soc_caps.h): each source presents its own cause,
            // the index of its jump in IDF's esp32p4 vector table
            // (components/ulp/lp_core/lp_core/port/esp32p4/vector_table.S) — PMU SW
            // trigger cause 3 (`ulp_lp_lp_core_sw_intr_handler`), PMU generic cause 25,
            // LP_TIMER cause 27 — gated by the matching mie bit, which is also what lets
            // WFI wake on a pending source. Sources with no model here (LP UART, SPI,
            // I2C, IO, ADC, ...) never present.
            let pmu_st = self.periph.pmu.lp_st();
            let src = if pmu_st & (1 << 31) != 0 && cpu.mie & (1 << 3) != 0 { Some(3) }
                else if pmu_st & !(1 << 31) != 0 && cpu.mie & (1 << 25) != 0 { Some(25) }
                else if self.periph.lp.lp_timer_st() != 0 && cpu.mie & (1 << 27) != 0 { Some(27) }
                else { None };
            cpu.set_irq(src);
            if cpu.waiting && cpu.irq.is_none() {
                cpu.advance_cycles(left);
                break;
            }
            let pending = pmu_st != 0 || self.periph.lp.lp_timer_st() != 0;
            let before = cpu.insn_count;
            let slice = if pending && cpu.irq.is_none() { 1 } else { left };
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

    /// Resolve to (buffer, offset, where the code versions of a writable buffer start). The flash
    /// and PSRAM windows go through their MMUs.
    #[inline(always)]
    fn resolve(&mut self, addr: u32) -> Option<(&mut Vec<u8>, usize, Option<usize>)> {
        let a = if (0x8000_0000..0x9000_0000).contains(&addr) { addr - UNCACHED_OFFSET } else { addr };
        match a {
            L2MEM_LOW..=0x4FFB_FFFF => Some((&mut self.l2mem, (a - L2MEM_LOW) as usize, Some(L2_CODE))),
            FLASH_LOW..=0x43FF_FFFF => {
                let entry = self.mmu_flash[((a - FLASH_LOW) >> MMU_PAGE_SHIFT) as usize];
                if entry & MMU_FLASH_VALID == 0 { return None; }
                let off = (((entry & MMU_FLASH_PAGE_MASK) as usize) << MMU_PAGE_SHIFT) | (a & 0xffff) as usize;
                if off < self.flash.len() { Some((&mut self.flash, off, None)) } else { None }
            }
            PSRAM_LOW..=0x4BFF_FFFF => {
                let off = self.psram_phys(a)?;
                Some((&mut self.psram, off, Some(PSRAM_CODE)))
            }
            ROM_LOW..=0x4FC1_FFFF => Some((&mut self.rom, (a - ROM_LOW) as usize, None)),
            TCM_LOW..=0x3010_1FFF => Some((&mut self.tcm, (a - TCM_LOW) as usize, Some(TCM_CODE))),
            LP_RAM_LOW..=0x5010_FFFF => Some((&mut self.lp_ram, (a - LP_RAM_LOW) as usize, Some(LP_CODE))),
            LP_ROM_LOW..=0x5010_3FFF => Some((&mut self.lp_rom, (a - LP_ROM_LOW) as usize, None)),
            _ => None,
        }
    }

    /// The PSRAM offset a (cached) PSRAM-window address maps to, if it is mapped and backed.
    #[inline(always)]
    fn psram_phys(&self, a: u32) -> Option<usize> {
        let entry = self.mmu_psram[((a - PSRAM_LOW) >> MMU_PAGE_SHIFT) as usize];
        if entry & MMU_PSRAM_VALID == 0 { return None; }
        let off = (((entry & MMU_PSRAM_PAGE_MASK) as usize) << MMU_PAGE_SHIFT) | (a & 0xffff) as usize;
        (off < self.psram.len()).then_some(off)
    }

    /// Decoded code may no longer match anything: after loading or changing memory, the MMUs or
    /// the memory sizes from outside the guest's own accesses.
    pub fn invalidate_code(&mut self) { for v in &mut self.code_ver { *v = v.wrapping_add(1); } }

    /// `bytes` of PSRAM (0 = none), zeroed, with a code version per page. The versions never
    /// shrink: compiled code reads them without a bounds check.
    ///
    /// The fitted size is coerced to a density the hex PSRAM's MR2 can report and
    /// MR2 is reprogrammed to match: ESP-IDF sizes the chip from MR2's density
    /// field alone (IDF v5.5.4 `esp_psram_impl_ap_hex.c`:466-470 — codes 1/3/5/7/6
    /// for 32/64/128/256/512 Mbit), so leaving the reset density 7 (32 MiB) over
    /// an 8 MiB array made the guest map 32 MiB and fault storing at physical
    /// offset 8 MiB in `s_test_psram` (mirrors the S3 `coherent_psram_size` fix).
    /// A nonzero request with no code rounds up to the smallest coded chip; a
    /// request above the largest code keeps its size (MR2 then understates it,
    /// and `SpiMem::set_psram_size` leaves the field), as on the S3.
    pub(crate) fn resize_psram(&mut self, bytes: usize) {
        let bytes = coherent_psram_size(bytes);
        self.psram = vec![0; bytes];
        self.periph.psram1.set_psram_size(bytes);
        let pages = CODE_PAGES + bytes.div_ceil(1 << CODE_PAGE_SHIFT);
        if pages > self.code_ver.len() { let epoch = self.code_ver[0]; self.code_ver.resize(pages, epoch); }
        self.invalidate_code();
    }

    /// The bytes `fetch` reads at `pc`, or `None` where it faults.
    #[inline(always)]
    fn fetch_bytes(&mut self, pc: u32) -> Option<[u8; 4]> {
        match self.resolve(pc) {
            Some((b, o, _)) if o < b.len() => {
                let mut r = [0u8; 4];
                for (i, x) in r.iter_mut().enumerate() { if let Some(&v) = b.get(o + i) { *x = v; } }
                Some(r)
            }
            _ => None,
        }
    }

    /// A CPU store of `v` at `addr` to memory, moving the code versions of what it wrote.
    #[inline(always)]
    fn store<const N: usize>(&mut self, addr: u32, v: [u8; N]) -> Result<(), Fault> {
        self.break_reservation(addr);
        match self.resolve(addr) {
            Some((b, o, Some(code))) if o + N <= b.len() => { b[o..o + N].copy_from_slice(&v); bump(&mut self.code_ver, code, o, N); Ok(()) }
            _ => { self.last_fault = Some((addr, true)); Err(Fault::Prohibited) }
        }
    }

    /// Plain memory for EX133 deferral: the `resolve` ranges (the uncached alias
    /// unsigned first). Their contents do not depend on device time, except written by a
    /// progress device, which `progress_active` covers.
    #[inline]
    fn plain_memory(addr: u32) -> bool {
        let a = if (0x8000_0000..0x9000_0000).contains(&addr) { addr - UNCACHED_OFFSET } else { addr };
        matches!(a, L2MEM_LOW..=0x4FFB_FFFF | FLASH_LOW..=0x43FF_FFFF | PSRAM_LOW..=0x4BFF_FFFF
            | ROM_LOW..=0x4FC1_FFFF | TCM_LOW..=0x3010_1FFF | LP_RAM_LOW..=0x5010_FFFF | LP_ROM_LOW..=0x5010_3FFF)
    }

    /// A device whose progress inside `tick`/`devices` can change memory or a register the
    /// guest may read next without an MMIO access of its own (the `devices()` gates): while
    /// one is active, even plain accesses defer, so a multi-quantum run cannot span its
    /// completion unseen.
    #[inline]
    pub(crate) fn progress_active(&self) -> bool {
        self.periph.spi_exec
            || self.uart_busy
            || !self.periph.rmt.rmt.done.is_empty()
            || (self.periph.adc.digi_fifo_len() != 0 && self.periph.ahb_dma.gdma.adc_in_armed())
            || self.periph.spi2.dma_tx_pending.is_some()
            || self.periph.aes.dma_pending
            || self.periph.emac.active()
            || self.periph.i2s0.active()
            || self.periph.i2s1.active()
            || self.periph.usb_otg.pending()
            || self.periph.sdmmc.timed
            || self.periph.etm.any_enabled()
            || (self.lp_cpu.is_some() && !self.lp_asleep)
    }

    /// The CPU-subsystem window (CLIC, debug), the CPU peripherals (cache, ASSIST_DEBUG) and the
    /// HP and LP peripherals; the LP ROM and RAM between the last two are memory.
    #[inline]
    fn is_periph(addr: u32) -> bool {
        match addr >> 28 {
            0x2 => true,
            0x3 => (0x3FF0_0000..0x3FF2_0000).contains(&addr),
            0x5 => addr < 0x5010_0000 || (0x5011_0000..0x5013_0000).contains(&addr),
            _ => false,
        }
    }

    fn mmu_reg(a: u32) -> Option<(Mmu, u32)> {
        let o = a & 0xfff;
        if o != SPI_MMU_ITEM_CONTENT && o != SPI_MMU_ITEM_INDEX { return None; }
        match a & !0xfff { FLASH_SPI0 => Some((Mmu::Flash, o)), PSRAM_MSPI0 => Some((Mmu::Psram, o)), _ => None }
    }

    fn mmu_read(&self, m: Mmu, o: u32) -> u32 {
        match (m, o) {
            (Mmu::Flash, SPI_MMU_ITEM_INDEX) => self.mmu_flash_index,
            (Mmu::Flash, _) => self.mmu_flash[self.mmu_flash_index as usize % MMU_ENTRIES],
            (Mmu::Psram, SPI_MMU_ITEM_INDEX) => self.mmu_psram_index,
            (Mmu::Psram, _) => self.mmu_psram[self.mmu_psram_index as usize % MMU_ENTRIES],
        }
    }

    /// An entry that changes moves the code versions of what the window showed through it: the
    /// flash page's version, or those of the PSRAM page it mapped (the code versioned there was
    /// fetched through this entry).
    fn mmu_write(&mut self, m: Mmu, o: u32, v: u32) {
        match (m, o) {
            (Mmu::Flash, SPI_MMU_ITEM_INDEX) => self.mmu_flash_index = v & 0x3ff,
            (Mmu::Flash, _) => {
                let i = self.mmu_flash_index as usize % MMU_ENTRIES;
                if self.mmu_flash[i] != v & 0x3fff { self.mmu_flash[i] = v & 0x3fff; self.code_ver[FLASH_CODE + i] = self.code_ver[FLASH_CODE + i].wrapping_add(1); }
            }
            (Mmu::Psram, SPI_MMU_ITEM_INDEX) => self.mmu_psram_index = v & 0x3ff,
            (Mmu::Psram, _) => {
                let i = self.mmu_psram_index as usize % MMU_ENTRIES;
                let old = std::mem::replace(&mut self.mmu_psram[i], v & 0x1fff);
                if old != v & 0x1fff && old & MMU_PSRAM_VALID != 0 { bump(&mut self.code_ver, PSRAM_CODE, ((old & MMU_PSRAM_PAGE_MASK) as usize) << MMU_PAGE_SHIFT, 1 << MMU_PAGE_SHIFT); }
            }
        }
    }

    /// The CLIC window is per core: the running core's own block at 0x20800000, the other core's
    /// at 0x20810000 (include/soc/interrupt_reg.h, INTERRUPT_CURRENT/OTHER_CORE_INT_THRESH_REG).
    #[inline]
    fn clic_view(&self, a: u32) -> u32 { if self.cur_core == 1 && (CLIC_LOW..CLIC_HIGH).contains(&a) { a ^ 0x1_0000 } else { a } }

    fn periph_read(&mut self, addr: u32, size: u32) -> u32 {
        let a = self.clic_view(addr & !3);
        let uart = UART_FIFOS.iter().position(|&f| f == a);
        let before = uart.map(|i| self.periph.uart[i].irq());
        let w = match Self::mmu_reg(a) { Some((m, o)) => self.mmu_read(m, o), None => self.periph.read32(a) };
        // RXFIFO_FULL follows the FIFO level (`Uart::read`): the mask ROM's shared UART handler reads one FIFO and never
        // clears the interrupt, so a falling level must reach the CPU.
        if let (Some(i), Some(before)) = (uart, before) { self.irq_dirty |= self.periph.uart[i].irq() != before; }
        // A STATUS read can raise the SDMMC's busy-clear interrupt.
        if a >> 12 == 0x50083 && self.periph.sdmmc.take_read_irq() { self.irq_dirty = true; }
        match size { 1 => (w >> ((addr & 3) * 8)) & 0xff, 2 => (w >> ((addr & 2) * 8)) & 0xffff, _ => w }
    }

    fn periph_write(&mut self, addr: u32, v: u32, size: u32) {
        let a = self.clic_view(addr & !3);
        let merge = |old: u32| match size {
            4 => v,
            1 => { let sh = (addr & 3) * 8; (old & !(0xff << sh)) | ((v & 0xff) << sh) }
            _ => { let sh = (addr & 2) * 8; (old & !(0xffff << sh)) | ((v & 0xffff) << sh) }
        };
        if let Some((m, o)) = Self::mmu_reg(a) { let old = self.mmu_read(m, o); self.mmu_write(m, o, merge(old)); return; }
        // The CLIC's control words are four byte registers: a byte write touches its own only.
        if (CLIC_LOW..CLIC_HIGH).contains(&a) {
            let lanes = match size { 4 => 0xf, 1 => 1 << (addr & 3), _ => 3 << (addr & 2) };
            self.periph.clic.write_lanes(a - CLIC_LOW, merge(0), lanes);
            self.irq_dirty = true;
            return;
        }
        // A sub-word store to a UART FIFO must not read (pop) a received byte to merge into.
        let v = if size == 4 { v } else if UART_FIFOS.contains(&a) { merge(0) } else { merge(self.periph.read32(a)) };
        let ena_port = UART_FIFOS.iter().position(|&f| f + 0xc == a);
        let old_ena = ena_port.map_or(0, |i| self.periph.uart[i].int_ena);
        let resetting = self.periph.lp.sw_reset;
        self.periph.write32(a, v);
        // the store that asks for a software reset is where ASSIST_DEBUG finds this core
        if !resetting && self.periph.lp.sw_reset { self.reset_request = Some((self.cur_core, self.periph.misc.cur_pc)); }
        // PMU HP_LP_CPU_COMM pulses (PMU+0x19c; IDF v5.5.4 hal/esp32p4/include/hal/lp_core_ll.h
        // `lp_core_ll_hp_wake_lp`): an HP trigger latches the LP-side SW raw
        // (HP_SW_TRIGGER_INT_RAW bit 31, the same bit that wakes a sleeping LP core
        // from the pump's wake check), an LP trigger latches the HP-side SW raw
        // (PMU_SW_INT_RAW bit 29) behind the PMU0 interrupt source. Both cores share
        // the raw latches; each side clears only its own through INT_CLR.
        if self.periph.pmu.hp_trigger { self.periph.pmu.hp_trigger = false; self.periph.pmu.lp_int_raw |= 1 << 31; }
        if self.periph.pmu.lp_trigger { self.periph.pmu.lp_trigger = false; self.periph.pmu.hp_int_raw |= 1 << 29; }
        // HP sleep-entry hook (sleep.rs): PMU SLP_WAKEUP_CNTL0.SLEEP_REQ write
        // (0x50115000 + 0x120 bit 31, pmu_reg.h:2341-2348), decode on write only
        if a == 0x5011_5120 && v & (1 << 31) != 0 { self.enter_sleep(); }
        if self.periph.spi_exec { self.run_spi(); }
        if self.periph.psram_exec { self.run_psram(); }
        if self.periph.sdmmc.pending() { self.run_sdmmc(); }
        // A GP-SPI transfer reaches the board now, after the GPIO edges before it (a panel's D/C
        // line is a GPIO the driver sets right before each transaction).
        if self.periph.spi2.dma_tx_pending.is_some() { self.spi2_dma_tx(); }
        if self.periph.spi2.has_pending_transfer() || !self.periph.gpio.g.changes.is_empty() { self.deliver_board_events(); }
        // An AHB-GDMA write (block 0x50085, 0x50085000) can be the last step before queued DIGI
        // words can move: drain into the trigger-8 channel in the same write, as on the C6.
        if a >> 12 == 0x50085 && self.periph.adc.digi_fifo_len() != 0 && self.periph.ahb_dma.gdma.adc_in_armed() { self.adc_dma_step(); }
        // PPA (0x50087) / DMA2D (0x50088) writes can complete the last channel a started
        // operation was waiting for (the S31 run_dma2d pattern).
        if (a >> 12 == 0x50087 || a >> 12 == 0x50088) && self.run_dma2d() { self.irq_dirty = true; }
        // Interrupt delivery has latency on silicon. The mask ROM's uart_buff_switch enables a UART's interrupt just before
        // it stores which UART its handler serves; an immediate interrupt runs the handler for the previous one.
        // Only newly enabled sources wait (`EnaLatency::on_write`); a mask takes effect at once.
        match ena_port {
            Some(i) => { if self.ena_latency.on_write(old_ena, self.periph.uart[i].int_ena) { self.irq_dirty = true; } else { self.uart_busy = true; } }
            None => self.irq_dirty = true,
        }
    }

    /// The board's I2C devices: bus 0 on I2C1 (the convention existing P4 boards return,
    /// e.g. the Waveshare touch/codec), bus 1 on I2C0 (both HP controllers now mounted).
    /// No gpio-waveform/uart-pins/board-edge caching as on the C5/H2: this bus has no
    /// `ChipPins::P4` routes and no `uart_pins`/`board_edges` consumers, so those
    /// BoardModel opt-ins stay inert here; released inputs are restored like the C5/H2.
    pub fn attach_board_devices(&mut self) {
        for (bus, address, device) in self.board.i2c_devices() {
            match bus {
                0 => self.periph.i2c1.attach(address, device),
                1 => self.periph.i2c0.attach(address, device),
                _ => {}
            }
        }
        for (pin, level) in self.board.input_levels() { self.irq_dirty |= self.periph.gpio.g.set_input(pin, level); }
        for pin in self.board.released_inputs() { esp_soc::SocBus::gpio_release_input(self, pin); }
    }

    /// The TX port with the most frames captured (the S3's choice between its two ports):
    /// the bridge's audio sink follows whichever controller the guest transmits on.
    pub(crate) fn audio_i2s(&self) -> &esp_periph::I2s {
        let p = &self.periph;
        if p.i2s2.frames_out > p.i2s0.frames_out && p.i2s2.frames_out > p.i2s1.frames_out { &p.i2s2 }
        else if p.i2s0.frames_out > p.i2s1.frames_out { &p.i2s0 }
        else { &p.i2s1 }
    }

    /// One I2S controller by port (0, 1, 2 = I2S0, I2S1, I2S2).
    fn i2s_port(&mut self, port: usize) -> &mut esp_periph::I2s {
        match port { 0 => &mut self.periph.i2s0, 2 => &mut self.periph.i2s2, _ => &mut self.periph.i2s1 }
    }

    /// I2Sn's transmit DMA through the AHB-GDMA (triggers 3-5, SOC_GDMA_TRIG_PERIPH_I2S0-2,
    /// gdma_channel.h:13-15), paced by the frame rate: the frames due since the last call are
    /// taken from the OUT chain, a descriptor at a time, each one written back to the CPU when
    /// AUTO_WRBACK is set, with OUT_DONE, OUT_EOF on a SUC_EOF one and OUT_TOTAL_EOF when that
    /// one ends the chain, as the S3's pump does (esp32s3/src/bus/dma.rs). Descriptors are read
    /// through the shared `DescriptorWalk`, with its step budget. The first slot of each frame
    /// goes to the audio sink. IDF's I2S driver keeps a ring of descriptors, so the stream
    /// runs as long as it refills them.
    fn i2s_tx(&mut self, port: usize, cycles: u64) {
        let (frames, bpf, sample_bytes) = { let i = self.i2s_port(port); (i.frames_due(cycles), i.bytes_per_frame as usize, i.sample_bytes()) };
        if frames == 0 || bpf == 0 { return; }
        let Some(ch) = self.periph.ahb_dma.gdma.out_channel_for(3 + port as u32) else { return };
        let mut need = frames as usize * bpf;
        // the bytes of every descriptor taken, so a frame split between two stays whole
        let mut stream: Vec<u8> = Vec::with_capacity(need);
        let mut mem = DmaView { l2mem: &mut self.l2mem, psram: &mut self.psram, mmu: &self.mmu_psram, ver: &mut self.code_ver };
        let mut walk = esp_periph::gdma::DescriptorWalk::new(esp_periph::gdma::GDMA_DESCRIPTOR_STEP_BUDGET);
        loop {
            if need == 0 { break; }
            let c = self.periph.ahb_dma.gdma.out[ch];
            if !c.running || c.desc == 0 { break; }
            let read = walk.read_with(c.desc, |a| { let mut b = [0u8; 4]; esp_periph::sdmmc::SdmmcMemory::read(&mut mem, a, &mut b).map(|_| u32::from_le_bytes(b)) });
            let (dw0, d) = match read {
                Ok(read) => read,
                Err(esp_periph::gdma::DmaDescriptorFault::StepBudgetExceeded { .. }) => break,   // the rest at the next call
                Err(_) => { let c = &mut self.periph.ahb_dma.gdma.out[ch]; c.running = false; c.int_raw |= 1 << 2; break; }   // OUT_DSCR_ERR
            };
            let (buf, next) = (d.buf, d.next);
            let remaining = d.length.saturating_sub(c.buf_pos) as usize;
            if remaining == 0 {
                if c.conf0 & (1 << 2) != 0 { let _ = esp_periph::sdmmc::SdmmcMemory::write(&mut mem, c.desc, &(dw0 & !(1 << 31)).to_le_bytes()); }   // AUTO_WRBACK: owner -> CPU
                let c = &mut self.periph.ahb_dma.gdma.out[ch];
                c.int_raw |= 1 << 0;                                                    // OUT_DONE
                if dw0 & (1 << 30) != 0 { c.int_raw |= 1 << 1; c.eof_desc = c.desc; }   // OUT_EOF
                if next == 0 { c.running = false; c.desc = 0; if d.eof { c.int_raw |= 1 << 3; } break; }   // OUT_TOTAL_EOF
                c.desc = next; c.buf_pos = 0;
                continue;
            }
            let take = remaining.min(need);
            let start = stream.len();
            stream.resize(start + take, 0);
            if esp_periph::sdmmc::SdmmcMemory::read(&mut mem, buf.wrapping_add(c.buf_pos), &mut stream[start..]).is_err() {
                stream.truncate(start);
                let c = &mut self.periph.ahb_dma.gdma.out[ch]; c.running = false; c.int_raw |= 1 << 2; break;
            }
            self.periph.ahb_dma.gdma.out[ch].buf_pos += take as u32;
            need -= take;
        }
        self.irq_dirty = true;
        // a frame cut short by the chain's end, an error or the step budget is dropped
        let samples: Vec<i16> = stream.chunks_exact(bpf)
            .map(|f| if sample_bytes == 1 { (f[0] as i8 as i16) << 8 } else { i16::from_le_bytes([f[sample_bytes - 2], f[sample_bytes - 1]]) })
            .collect();
        if !samples.is_empty() { self.i2s_port(port).capture(&samples); }
    }
    /// I2S1's transmit step (the tests' entry; `i2s_tx` above is the general form).
    #[cfg(test)]
    fn i2s1_tx(&mut self, cycles: u64) { self.i2s_tx(1, cycles); }

    /// I2Sn's receive DMA through the AHB-GDMA (triggers 3-5): the frames due since the last
    /// call (the RX clock, or the TX clock for a full-duplex slave) from the controller's
    /// `rx_input` (the bridge feed, `--i2s-tone`, `--mic-wav`; silence beyond it) into the IN
    /// channel bound to the trigger, through the shared scatter: IN_DONE per filled
    /// descriptor, IN_SUC_EOF every RX_EOF_NUM bytes. Input pauses while no IN channel runs,
    /// so an unarmed guest loses no fed frames. As the S31's pump (esp32s31/src/bus.rs).
    fn i2s_rx(&mut self, port: usize, cycles: u64) {
        let Some(ch) = self.periph.ahb_dma.gdma.in_channel_for(3 + port as u32) else { return };
        let bytes = self.i2s_port(port).receive_input(cycles, false);
        if bytes.is_empty() { self.i2s_port(port).recycle_rx_buffer(bytes); return; }
        let eof = self.i2s_port(port).read(0x64) & 0xfff;
        let mut channel = self.periph.ahb_dma.gdma.inp[ch];
        let mut changed = false;
        let _ = channel.receive(self, &bytes, Some(eof), false, Self::is_periph, &mut changed);
        self.periph.ahb_dma.gdma.inp[ch] = channel;
        if changed { self.irq_dirty = true; }
        let i = self.i2s_port(port);
        i.bytes_in += bytes.len() as u64;
        i.recycle_rx_buffer(bytes);
    }

    /// DIGI continuous words into the AHB-GDMA IN channel of trigger 8
    /// (SOC_GDMA_TRIG_PERIPH_ADC0 = 8 on the AHB bus, IDF v5.5.4
    /// components/soc/esp32p4/include/soc/gdma_channel.h:16,36; the esp_adc GDMA
    /// shim allocates an AHB channel for it, components/esp_adc/gdma/adc_dma.c:
    /// 37-47, GDMA_TRIG_PERIPH_ADC0 = the shared model's 8), mirroring the C6
    /// bus hook: one service opportunity drains the ADC's fixed 16-word FIFO
    /// into a stack buffer (no allocation, no work when it is empty) and
    /// scatters it framed by DMA_CONF.EOF_NUM (`receive_adc_frame`): a
    /// descriptor closes when full (IN_DONE), IN_SUC_EOF follows at each
    /// EOF_NUM frame boundary (the guest builds descriptors with suc_eof=0,
    /// hal adc_hal.c adc_hal_digi_dma_link:215-222, so the streaming
    /// suc_eof-bit rule alone never EOFs a real guest). Without a running
    /// trigger-8 channel the words stay queued for a later arm.
    #[cold]
    #[inline(never)]
    fn adc_dma_step(&mut self) {
        let Some(ch) = self.periph.ahb_dma.gdma.in_channel_for(esp_periph::gdma::GDMA_TRIG_PERIPH_ADC0) else { self.periph.ahb_dma.gdma.refresh_adc_in_armed(); return };
        let mut bytes = [0u8; 64];
        let mut n = 0usize;
        while n < 16 {
            let Some(word) = self.periph.adc.digi_next() else { break };
            bytes[n * 4..n * 4 + 4].copy_from_slice(&word.to_le_bytes());
            n += 1;
        }
        if n == 0 { return; }
        let mut channel = self.periph.ahb_dma.gdma.inp[ch];
        let mut irq_changed = false;
        let _ = channel.receive_adc_frame(self, &bytes[..n * 4], self.periph.adc.digi_eof_num() * 4, Self::is_periph, &mut irq_changed);
        self.irq_dirty |= irq_changed;
        self.periph.ahb_dma.gdma.inp[ch] = channel;
        self.periph.ahb_dma.gdma.refresh_adc_in_armed();
    }

    /// GPSPI2's transmit DMA through the AXI-GDMA (trigger 1): one finite gather per transaction,
    /// the channel stopping after it with OUT_TOTAL_EOF, or OUT_DSCR_ERR on a descriptor fault
    /// (the transfer then completes with what was gathered, as on the C6).
    fn spi2_dma_tx(&mut self) {
        let Some(bits) = self.periph.spi2.dma_tx_pending else { return };
        let Some(ch) = self.periph.axi_dma.gdma.out_channel_for(1) else { return };   // not started yet: the round's end retries
        let mut data = Vec::with_capacity((bits as usize).div_ceil(8));
        let mut memory = AxiOut { mem: DmaView { l2mem: &mut self.l2mem, psram: &mut self.psram, mmu: &self.mmu_psram, ver: &mut self.code_ver }, channel: &mut self.periph.axi_dma.gdma.out[ch] };
        let result = esp_periph::gdma::gather_out(&mut memory, (bits as usize).div_ceil(8), &mut data);
        let c = &mut self.periph.axi_dma.gdma.out[ch];
        c.running = false; c.buf_pos = 0;
        match result { Ok(next) => { c.desc = next; c.int_raw |= 1 << 3; } Err(_) => c.int_raw |= 1 << 2 }
        self.periph.spi2.complete_dma_tx(&data);
        self.irq_dirty = true;
    }

    /// AES through the AXI-GDMA (trigger 4, SOC_GDMA_TRIG_PERIPH_AES0,
    /// include/soc/gdma_channel.h:23; bus AXI, :43), the only way IDF's driver uses the
    /// block on this chip (SOC_AES_SUPPORT_DMA/SOC_AES_GDMA, soc_caps.h:115,119;
    /// mbedtls port/aes/dma/esp_aes_dma_core.c `esp_aes_process_dma`): the OUT chain is the
    /// input, the cipher is the shared model's, the result goes into the IN chain, each
    /// descriptor written back with its length, SUC_EOF on the last and the owner handed
    /// to the CPU (the C6/H2 `aes_dma_step`, on the AXI-GDMA layout). The guest then polls
    /// AES STATE == DONE (`aes_hal_wait_done`, hal/aes_hal.c) and the IN channel's raw
    /// IN_DONE bit (`esp_crypto_shared_gdma_done`, port/crypto_shared_gdma/
    /// esp_crypto_shared_gdma.c:250, `axi_dma_ll_rx_get_interrupt_status(..., true) & 1`),
    /// both set here. A malformed chain ends the input where it is, with OUT_DSCR_ERR.
    fn aes_dma_step(&mut self) {
        self.periph.aes.dma_pending = false;
        let (out_ch, in_ch) = { let g = &self.periph.axi_dma.gdma; (g.out_channel_for(4), g.in_channel_for(4)) };
        if let (Some(out_ch), Some(in_ch)) = (out_ch, in_ch) {
            let mut input = Vec::new();
            {
                let mut memory = AxiOut { mem: DmaView { l2mem: &mut self.l2mem, psram: &mut self.psram, mmu: &self.mmu_psram, ver: &mut self.code_ver }, channel: &mut self.periph.axi_dma.gdma.out[out_ch] };
                let result = esp_periph::gdma::gather_out(&mut memory, usize::MAX, &mut input);
                let c = &mut self.periph.axi_dma.gdma.out[out_ch];
                c.running = false; c.buf_pos = 0;
                match result { Ok(next) => { c.desc = next; c.int_raw |= 1 << 3; } Err(_) => c.int_raw |= 1 << 2 }
            }
            let output = self.periph.aes.transform_blocks(&input);
            let mut channel = self.periph.axi_dma.gdma.inp[in_ch];
            let mut irq_changed = false;
            if channel.receive(self, &output, Some(output.len() as u32), false, Self::is_periph, &mut irq_changed) {
                channel.running = false; channel.desc = 0;
            }
            self.periph.axi_dma.gdma.inp[in_ch] = channel;
        }
        self.periph.aes.state = 2;                                       // DONE
        self.periph.aes.int_raw |= 1;
        self.irq_dirty = true;
    }

    /// The EMAC DMA memory view (L2MEM direct, PSRAM through its MMU), as
    /// `run_sdmmc`'s; a faulting range stops the walk with nothing delivered
    /// for the incomplete frame (eth.rs). The guest driver allocates its
    /// descriptor rings and buffers from internal RAM, which this covers.
    pub(crate) fn eth_dma_read(&mut self, address: u32, buf: &mut [u8]) -> Result<(), Fault> {
        let mut mem = DmaView { l2mem: &mut self.l2mem, psram: &mut self.psram, mmu: &self.mmu_psram, ver: &mut self.code_ver };
        esp_periph::sdmmc::SdmmcMemory::read(&mut mem, address, buf)
    }

    pub(crate) fn eth_dma_write(&mut self, address: u32, data: &[u8]) -> Result<(), Fault> {
        let mut mem = DmaView { l2mem: &mut self.l2mem, psram: &mut self.psram, mmu: &self.mmu_psram, ver: &mut self.code_ver };
        esp_periph::sdmmc::SdmmcMemory::write(&mut mem, address, data)
    }

    /// Physical routes of a GP-SPI2 transaction, decoded from the pads the way
    /// `esp_soc::pins::PinRoutes::spi_pins` does for the shared-pad chips (the P4 has no
    /// `ChipPins` entry and its matrix input select differs, so the decode runs locally over
    /// `GpioP4`/`io_mux`). Signals: SPI2_CK/Q/D/CS0..5 = 53/54/55/62..67 and
    /// SIG_GPIO_OUT = 256 (IDF v5.5.4 components/soc/esp32p4/include/soc/gpio_sig_map.h
    /// SPI2_*_PAD_OUT_IDX / SIG_GPIO_OUT_IDX). Native IO_MUX SPI2 is function 3 on
    /// CLK 9 / MOSI 8 / MISO 10 / CS0 7 (soc/spi_pins.h SPI2_FUNC_NUM /
    /// SPI2_IOMUX_PIN_NUM_*). FUNCn_OUT_SEL_CFG carries OUT_SEL bits 8:0, OUT_INV_SEL
    /// bit 9, OE_SEL bit 10 and OEN_INV_SEL bit 11 (IDF v5.5.4
    /// register/hw_ver1/soc/gpio_reg.h), the mask `PinRoutes::matrix_output` applies.
    /// MISO follows `GpioP4::in_signal`: FUNCn_IN_SEL_CFG bits 5:0 pick a pin or a
    /// constant (0x3F high, 0x3E low), bit 6 inverts; an inverted route reports no pin.
    fn spi_pins(&self) -> esp_soc::board::SpiPins {
        const SIGNALS: [u32; 9] = [53, 54, 55, 62, 63, 64, 65, 66, 67];
        let g = &self.periph.gpio.g;
        let mux = |pin: usize| self.periph.io_mux.read(4 + 4 * pin as u32);
        let function = |pin: usize, f: u32| pin < 57 && mux(pin) & (7 << 12) == f << 12;
        let matrix_output = |pin: usize, signal: u32| {
            if !function(pin, 1) { return false; }
            let sel = g.func_out_sel[pin];
            sel & 0xbff == signal && (sel & 0x400 == 0 || g.enable & (1u64 << pin) != 0)
        };
        let user = self.periph.spi2.read(0x10);
        let mut pins = esp_soc::board::SpiPins::default();
        for pin in 0..57usize {
            if matrix_output(pin, SIGNALS[0]) || (pin == 9 && function(pin, 3)) { pins.sclk |= 1 << pin; }
            if user & (1 << 31 | 1 << 30 | 1 << 27) != 0 && (matrix_output(pin, SIGNALS[2]) || (pin == 8 && function(pin, 3))) { pins.mosi |= 1 << pin; }
            // A software-output pin driving low is an asserted manual chip select.
            if matrix_output(pin, 256) && g.enable & (1u64 << pin) != 0 && g.out & (1u64 << pin) == 0 { pins.cs |= 1 << pin; }
            for cs in 0..6 {
                if self.periph.spi2.read(0x20) & ((1 << cs) | (1 << (cs + 7))) == 0
                    && (matrix_output(pin, SIGNALS[3 + cs]) || (cs == 0 && pin == 7 && function(pin, 3))) { pins.cs |= 1 << pin; }
            }
        }
        if user & (1 << 28) != 0 {
            let sel = g.func_in_sel[SIGNALS[1] as usize];
            let pin = (sel & 0x3f) as usize;
            pins.miso = (sel & 0x40 == 0 && pin < 57 && mux(pin) & (1 << 9) != 0 && function(pin, 1))
                .then_some(pin as u8)
                .or_else(|| (pin >= 0x3e && function(10, 3) && mux(10) & (1 << 9) != 0).then_some(10));
        }
        pins
    }

    /// GPIO edges, then a finished GP-SPI transaction, to the board. A board that opts into
    /// pin routes (the host bridge once a slave registers) receives the transaction through
    /// `spi_transfer_pins` with the routed pins, so its CS-keyed slaves can answer; every
    /// other board keeps the plain `spi_transfer` (FD) delivery unchanged. The DMA TX phase
    /// (`spi2_dma_tx` -> `complete_dma_tx`) lands in this same pending transfer, so DMA
    /// streaming takes the pins variant too.
    fn deliver_board_events(&mut self) {
        let changes = std::mem::take(&mut self.periph.gpio.g.changes);
        if !changes.is_empty() {
            if let Some(ev) = &mut self.gpio_events { for &(pin, level) in &changes { ev.push((self.cycles, pin, level)); } }
            self.board.gpio_output_at(self.cycles, &changes, self.periph.gpio.g.enable, self.periph.gpio.g.out);
        }
        if let Some(transfer) = self.periph.spi2.take_transfer() {
            // Routed unconditionally: a shared MOSI/MISO pad echoes even without a pin board.
            let pins = self.spi_pins();
            let rx = esp_soc::board::master_miso(&mut *self.board, 2, pins, &transfer.tx, transfer.data_len, transfer.rx_len);
            self.periph.spi2.finish_transfer(transfer, &rx);
            self.irq_dirty = true;
        }
    }

    /// Every routed pin of a completed RMT transmitter receives its frame (mirrored strips),
    /// flipped where the pin's FUNC_OUT_SEL sets OUT_INV_SEL (gpio_reg.h bit 9).
    #[cold]
    #[inline(never)]
    fn deliver_rmt_frames(&mut self) {
        for (ch, bits) in std::mem::take(&mut self.periph.rmt.rmt.done) {
            for (pin, invert) in self.periph.rmt_tx_pins(ch) {
                if invert { self.board.rmt_frame(pin, &bits.iter().map(|b| !b).collect::<Vec<_>>()); }
                else { self.board.rmt_frame(pin, &bits); }
            }
        }
        self.irq_dirty = true;
    }

    /// Carry out the SDMMC command or IDMAC resume the last write started, on the slots'
    /// current pin routing.
    fn run_sdmmc(&mut self) {
        self.periph.sdmmc.route = self.periph.sd_routes();
        let mut dma = DmaView { l2mem: &mut self.l2mem, psram: &mut self.psram, mmu: &self.mmu_psram, ver: &mut self.code_ver };
        self.periph.sdmmc.run(&mut dma);
        if self.periph.has_sdio { self.sync_sdio(); }
    }

    /// An SDIO function's DAT1 after a command or at the co-simulation's slice end.
    #[cold]
    #[inline(never)]
    pub fn sync_sdio(&mut self) {
        if self.periph.sync_sdio() { self.irq_dirty = true; }
    }

    /// Put an SDIO function on the bus at `pins` (the co-processor at `periph::SdPins::HOSTED`).
    pub fn attach_sdio(&mut self, pins: crate::periph::SdPins, dev: Box<dyn esp_periph::sdmmc::SdDevice>) {
        self.periph.attach_sd(pins, dev);
        self.sync_sdio();
    }

    /// Plug a downstream device function on the DWC2 host port (`Dwc2::set_host_peer`),
    /// mirroring the S3 bus's inherent seam and the S31 one's one-liner: this bus ticks
    /// the DWC2 every slice (`devices` -> `periph.tick`, then `pending()` -> `run_usb`),
    /// so installing the peer is enough to have it driven, and the refresh plus dirty
    /// flag (as in `attach_usb_host`) present a connect edge the install itself makes
    /// (FHMOD already set) on the interrupt lines at once. The S3 setter's cycle flush
    /// and tick flag have no P4 analogue: there is no deferred tick queue or budget to
    /// flush here (every `tick` slice runs `devices` synchronously), and `pending()`
    /// is already checked unconditionally.
    pub fn set_usb_host_peer(&mut self, peer: Box<dyn esp_periph::usb_otg::UsbHostPeer>, speed: esp_periph::usb_otg::Speed) {
        self.periph.usb_otg.set_host_peer(peer, speed);
        esp_periph::Dispatch::refresh_optional(&mut self.periph, crate::periph::USB_OTG_BLOCK);
        self.irq_dirty = true;
    }
    /// A downstream device function is installed on the DWC2 host port.
    pub fn has_usb_host_peer(&self) -> bool { self.periph.usb_otg.has_host_peer() }

    /// Let the USB host on the cable carry out what is due, its transactions moving data through
    /// the core's DMA.
    fn run_usb(&mut self) {
        let mut dma = DmaView { l2mem: &mut self.l2mem, psram: &mut self.psram, mmu: &self.mmu_psram, ver: &mut self.code_ver };
        self.periph.usb_otg.run(&mut dma);
        esp_periph::Dispatch::refresh_optional(&mut self.periph, crate::periph::USB_OTG_BLOCK);
        self.irq_dirty = true;
    }

    /// Execute a pending SPI1 command against the flash image.
    fn run_spi(&mut self) {
        self.periph.spi_exec = false;
        self.periph.spi1.execute(&mut self.flash, &mut []);
        for &(_, off, n) in &self.periph.spi1.dirty { bump_flash(&mut self.code_ver, &self.mmu_flash, off, n); }
        self.periph.spi1.dirty.clear();
    }

    /// Execute a pending PSRAM controller command against the PSRAM array.
    fn run_psram(&mut self) {
        self.periph.psram_exec = false;
        self.periph.psram1.execute(&mut [], &mut self.psram);
        for &(_, off, n) in &self.periph.psram1.dirty { bump(&mut self.code_ver, PSRAM_CODE, off, n); }
        self.periph.psram1.dirty.clear();
    }

    /// The device deadline `timer` (CPU cycles, `u32::MAX` for none) or a timed SD bus's next event.
    #[cold]
    #[inline(never)]
    pub(crate) fn timed_sd_deadline(&self, timer: u32) -> Option<u64> {
        let mut c = timer as u64;
        if let Some(t) = self.periph.sdmmc.next_event_ns() {
            let ns = t.saturating_sub(self.periph.now_ns());
            c = c.min((ns as u128 * crate::periph::CPU_HZ as u128).div_ceil(1_000_000_000) as u64);
        }
        if c >= u32::MAX as u64 { None } else { Some(c.max(1)) }
    }

    /// Write straight into flash (image loaders, not the guest).
    pub fn write_flash(&mut self, offset: usize, data: &[u8]) -> Result<(), String> {
        self.invalidate_code();
        let target = self.flash.get_mut(offset..).and_then(|tail| tail.get_mut(..data.len())).ok_or("flash image too large")?;
        target.copy_from_slice(data);
        Ok(())
    }

    pub fn load_bytes(&mut self, addr: u32, data: &[u8]) -> Result<(), String> {
        self.invalidate_code();
        // The mask ROM ELF links its .eh_frame at the flash window; nothing ever reads it.
        if (FLASH_LOW..FLASH_HIGH).contains(&addr) { return Ok(()); }
        for (i, b) in data.iter().enumerate() {
            let a = addr.wrapping_add(i as u32);
            match self.resolve(a) {
                Some((buf, off, _)) if off < buf.len() => buf[off] = *b,
                _ => return Err(format!("load: address {:#010x} not mapped", a)),
            }
        }
        Ok(())
    }


    /// Release host bytes queued by `uart_input` at the line rate. The P4's UART clock select lives in HP_SYS_CLKRST,
    /// which this model does not decode; the rate comes from CLKDIV with the 40 MHz XTAL source the ROM and the esptool
    /// stub run the UART on (`baud`'s source select 3), so it follows esptool's baud change.
    #[cold]
    #[inline(never)]
    fn pace_uart_input(&mut self, cycles: u32) {
        let bauds = self.periph.uart.each_ref().map(|u| u.baud(3 << 20, 0));
        self.irq_dirty |= esp_periph::uart::pace_input(self.periph.uart.iter_mut().zip(bauds), cycles as u64, crate::periph::CPU_HZ);
        self.uart_busy = self.ena_latency.pending() || self.periph.uart.iter().any(|u| u.has_queued());
    }
    /// Cycles an idle core may skip before queued UART input or a pending INT_ENA level is due.
    #[cold]
    #[inline(never)]
    pub(crate) fn uart_deadline(&self) -> Option<u64> {
        if !self.uart_busy { return None; }
        let input = if self.periph.uart.iter().any(|u| u.has_queued()) {
            esp_periph::uart::input_deadline(self.periph.uart.iter().map(|u| (u, u.baud(3 << 20, 0))), crate::periph::CPU_HZ)
        } else { None };
        input.into_iter().chain(self.ena_latency.deadline()).min()
    }

    /// GPIO input edges reach the pulse counter; its interrupt is cached like any optional device's.
    #[cold]
    #[inline(never)]
    fn pcnt_edges(&mut self) {
        let before = self.periph.pcnt.irq();
        self.periph.pcnt.matrix_edges_at(&mut self.periph.gpio.g, self.cycles);
        if before != self.periph.pcnt.irq() { esp_periph::Dispatch::refresh_optional(&mut self.periph, 0x500c9); self.irq_dirty = true; }
    }

    fn devices(&mut self, cycles: u32) {
        if self.periph.spi_exec { self.run_spi(); }
        // board time first, its input edges after the peripherals (as the S3 bus does)
        let edges = self.board.uses_gpio_edges();
        if edges { self.board.advance_to(self.cycles); }
        // RMT RX sampling seam (mirrors the C6/C5 buses): an enabled RX channel samples its
        // routed matrix input (RMT_SIG_PAD_IN0 = 246, gpio_sig_map.h:461) over the ticks
        // Dispatch::tick is about to advance. Gated on rx_active, so idle rounds pay one test.
        if self.periph.rmt.rmt.rx_active() { let levels = self.periph.rmt_rx_levels(); self.periph.rmt.set_rx_levels(levels); }
        // Dispatch already compares clocked sources before/after ticking (including
        // optional devices); preserve it in irq_dirty so the machine refreshes the
        // lines only when a source can have moved (the C6 bus's pattern). Every
        // other step below sets irq_dirty itself when it may move a line.
        self.irq_dirty |= self.periph.tick(cycles as u64);
        if !self.periph.rmt.rmt.done.is_empty() { self.deliver_rmt_frames(); }
        // DIGI conversions queued by this tick move into L2MEM in the same round (empty FIFO:
        // one length test), as on the C6 bus.
        if self.periph.adc.digi_fifo_len() != 0 && self.periph.ahb_dma.gdma.adc_in_armed() { self.adc_dma_step(); }
        if self.uart_busy { self.pace_uart_input(cycles); }
        if self.periph.etm.any_enabled() { self.irq_dirty |= self.periph.etm_dispatch(); }
        if !self.periph.gpio.g.input_changes.is_empty() { self.pcnt_edges(); }
        if edges { self.irq_dirty |= esp_soc::gpio::drain_board_inputs(&mut *self.board, &mut self.periph.gpio.g, &mut self.gpio_events, self.cycles); }
        if self.periph.spi2.dma_tx_pending.is_some() { self.spi2_dma_tx(); }
        if self.periph.aes.dma_pending { self.aes_dma_step(); }
        // GMAC descriptor walks (eth.rs): one flag test while idle (the DMA
        // opmode word), the walk itself gated on the EMAC clock inside.
        if self.periph.emac.active() { self.eth_step(); }
        if self.periph.spi2.has_pending_transfer() || !self.periph.gpio.g.changes.is_empty() { self.deliver_board_events(); }
        if self.periph.i2s0.poll_active() { self.i2s_tx(0, cycles as u64); self.i2s_rx(0, cycles as u64); }
        if self.periph.i2s1.poll_active() { self.i2s_tx(1, cycles as u64); self.i2s_rx(1, cycles as u64); }
        if self.periph.i2s2.poll_active() { self.i2s_tx(2, cycles as u64); self.i2s_rx(2, cycles as u64); }
        if self.periph.usb_otg.pending() { self.run_usb(); }
        if self.periph.sdmmc.timed { self.sd_time(); }
        // PPA/DMA2D service round (M2M + channel-fed blends); gated on pending work.
        if (!self.periph.ppa.pending().is_empty() || self.periph.dma2d.out.iter().any(|c| c.running) || self.periph.dma2d.inp.iter().any(|c| c.running)) && self.run_dma2d() {
            self.irq_dirty = true;
        }
    }

    /// Run the 2D-DMA transfers (M2M, PPA) whose channels are all started, over the
    /// L2MEM/PSRAM view (the `DmaView` the AXI DMA uses). True when anything moved.
    fn run_dma2d(&mut self) -> bool {
        let mut mem = DmaView { l2mem: &mut self.l2mem, psram: &mut self.psram, mmu: &self.mmu_psram, ver: &mut self.code_ver };
        let before_ppa = self.periph.ppa.irq();
        // Refusals (CSC/YUV on this core) complete the channel as errors inside
        // `service`; the guest sees them through the channel interrupt state.
        let _refused = self.periph.dma2d.service(&mut self.periph.ppa, &mut mem);
        self.periph.ppa.irq() != before_ppa
    }

    /// A timed SD bus raises what has come due.
    #[cold]
    #[inline(never)]
    fn sd_time(&mut self) {
        let now = self.periph.now_ns();
        if self.periph.sdmmc.next_event_ns().is_some_and(|t| t <= now) && self.periph.sdmmc.advance(now) { self.irq_dirty = true; }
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

impl SocBus {
    /// A store by the running hart breaks the other hart's reservation of the same word.
    #[inline(always)]
    fn break_reservation(&mut self, addr: u32) {
        let other = &mut self.reservation[self.cur_core ^ 1];
        if *other == Some(addr & !3) { *other = None; }
    }
}

impl Bus for SocBus {
    fn note_code_page(&mut self, _vidx: u32) {} // Every write that can change code moves its version.
    #[inline(always)]
    fn page_versions(&self) -> &[u32] { &self.code_ver }
    /// `CODE_PAGES`; `u32::MAX` (no version) outside the memories `fetch` reads and for a PSRAM
    /// address its MMU does not map. A flash-window pc has its MMU page's version, a PSRAM one
    /// its physical page's under the current mapping.
    fn code_page(&mut self, pc: u32) -> u32 {
        let a = if (0x8000_0000..0x9000_0000).contains(&pc) { pc - UNCACHED_OFFSET } else { pc };
        let page = |low: u32| ((a - low) >> CODE_PAGE_SHIFT) as usize;
        let i = match a {
            L2MEM_LOW..=0x4FFB_FFFF => L2_CODE + page(L2MEM_LOW),
            FLASH_LOW..=0x43FF_FFFF => FLASH_CODE + ((a - FLASH_LOW) >> MMU_PAGE_SHIFT) as usize,
            PSRAM_LOW..=0x4BFF_FFFF => match self.psram_phys(a) { Some(off) => PSRAM_CODE + (off >> CODE_PAGE_SHIFT), None => return u32::MAX },
            ROM_LOW..=0x4FC1_FFFF | LP_ROM_LOW..=0x5010_3FFF => ROM_CODE,
            TCM_LOW..=0x3010_1FFF => TCM_CODE + page(TCM_LOW),
            LP_RAM_LOW..=0x5010_FFFF => LP_CODE + page(LP_RAM_LOW),
            _ => return u32::MAX,
        };
        if i < self.code_ver.len() { i as u32 } else { u32::MAX }
    }
    /// `fetch` without its fault record.
    #[inline(always)]
    fn fetch_ahead(&mut self, pc: u32) -> Option<[u8; 4]> { self.fetch_bytes(pc) }
    fn reserve(&mut self, addr: u32) { self.reservation[self.cur_core] = Some(addr & !3); }
    fn reservation_held(&mut self, addr: u32) -> bool { self.reservation[self.cur_core].take() == Some(addr & !3) }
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
    fn write8(&mut self, addr: u32, v: u8) -> Result<(), Fault> {
        if Self::is_periph(addr) { self.periph_write(addr, v as u32, 1); return Ok(()); }
        self.store(addr, [v])
    }
    fn write16(&mut self, addr: u32, v: u16) -> Result<(), Fault> {
        if Self::is_periph(addr) { self.periph_write(addr, v as u32, 2); return Ok(()); }
        self.store(addr, v.to_le_bytes())
    }
    fn write32(&mut self, addr: u32, v: u32) -> Result<(), Fault> {
        if Self::is_periph(addr) { self.periph_write(addr, v, 4); return Ok(()); }
        self.store(addr, v.to_le_bytes())
    }
    fn fetch(&mut self, pc: u32) -> Result<[u8; 4], Fault> {
        match self.fetch_bytes(pc) { Some(r) => Ok(r), None => { self.last_fault = Some((pc, false)); Err(Fault::Unmapped) } }
    }
    fn tick(&mut self, cycles: u32) -> u32 {
        self.cycles += cycles as u64;
        if self.uart_busy && self.ena_latency.tick(cycles as u64) { self.irq_dirty = true; }
        // The PMU's HP_SLEEP state gates the timer groups' APB clock on silicon
        // (guest-programmed icg_func, pmu_sleep_digital_init): the MWDT ladder —
        // esp. the 300 ms interrupt watchdog — cannot expire mid-sleep-poll.
        // Freeze TIMG for exactly the modelled sleep (sleep.rs; the H2 pattern).
        if self.sleep_mode != 0 { for g in &mut self.periph.timg { g.frozen = true; } }
        self.devices(cycles);
        if self.sleep_mode == 0 { for g in &mut self.periph.timg { g.frozen = false; } }
        if self.sleep_mode != 0 { self.timer_wake(); } // sleep.rs: no work while awake
        // The LP core runs on the device time this tick just delivered (alarms latched
        // in `devices` are visible to it, and anything it raises reaches the HP cores
        // through the irq_dirty return below).
        self.pump_lp(cycles as u64);
        // Only when a line may have moved: an unconditional 1 made the machine
        // re-derive every interrupt line after every round (the C6 pattern).
        // `devices` and the LP pump set `irq_dirty` for every change they make
        // (an LP peripheral write ends in `periph_write`'s dirty flag, a sleep
        // wake in `wake`), and the clocked tick's own result is folded in above.
        u32::from(self.irq_dirty)
    }
    #[inline(always)]
    fn defer_armed(&self) -> bool { self.defer_mmio }
    fn defer_access(&mut self, addr: u32) -> bool {
        if !self.defer_mmio { return false; }
        if Self::plain_memory(addr) && !self.progress_active() { return false; }
        self.mmio_deferred = true;
        true
    }
    #[inline(always)]
    fn deferred(&self) -> bool { self.mmio_deferred }
    #[inline(always)]
    fn note_pc(&mut self, pc: u32) { self.periph.misc.cur_pc = pc; }
    #[inline(always)]
    fn block_break(&self) -> bool { self.irq_dirty }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// EX133 deferral on the P4 bus: while armed, a peripheral access defers (and is
    /// remembered); plain memory does not, unless a progress device is in flight;
    /// disarmed, nothing defers.
    #[test]
    fn defer_access_armed_periph_and_progress_device() {
        let mut b = SocBus::new(0x1000, [0; 6], (3, 1));
        assert!(!b.defer_access(0x2f80_0000));   // CPU-subsystem periph window, disarmed
        b.defer_mmio = true;
        assert!(b.defer_access(0x2f80_0000));    // periph: defers
        assert!(b.deferred());
        b.mmio_deferred = false;
        assert!(!b.defer_access(L2MEM_LOW));     // plain L2MEM, no progress device
        assert!(!b.defer_access(L2MEM_LOW + UNCACHED_OFFSET)); // uncached alias of L2MEM
        assert!(!b.deferred());
        b.periph.aes.dma_pending = true;         // a progress device in flight
        assert!(b.defer_access(L2MEM_LOW));      // plain now defers too
        b.periph.aes.dma_pending = false;
        assert!(!b.defer_access(FLASH_LOW + UNCACHED_OFFSET)); // uncached alias of flash: plain
        assert!(b.defer_access(0xffff_0000));    // unmapped hole: defers (safe)
    }

    /// I2S1's transmit chain read from a guest-chosen descriptor address: one at the top of the
    /// address space reads unmapped words, an OUT_DSCR_ERR, not an overflow (a panic in a debug
    /// build); a chain of descriptors that loops ends at the walk's step budget, with no frames.
    #[test]
    fn i2s1_descriptors_at_any_address_end_in_an_error_not_a_panic() {
        let mut b = SocBus::new(0x1000, [0; 6], (3, 1));
        b.periph.i2s1.write(0x24, 1 << 2);                            // TX_START
        let ch = &mut b.periph.ahb_dma.gdma.out[0];
        (ch.peri_sel, ch.running, ch.desc) = (4, true, 0xffff_fffc);
        b.i2s1_tx(crate::periph::CPU_HZ);
        let ch = b.periph.ahb_dma.gdma.out[0];
        assert!(!ch.running && ch.int_raw & 1 << 2 != 0, "OUT_DSCR_ERR: {:#x}", ch.int_raw);
        // An owned descriptor of length 0 pointing at itself, in L2MEM.
        let d = 0x4ff4_0000;
        for (o, v) in [(0, 1u32 << 31), (4, d), (8, d)] { b.write32(d + o, v).unwrap(); }
        let ch = &mut b.periph.ahb_dma.gdma.out[0];
        (ch.running, ch.desc, ch.int_raw) = (true, d, 0);
        b.i2s1_tx(crate::periph::CPU_HZ);
        assert!(b.periph.i2s1.pcm.is_empty());
        assert_eq!(b.periph.ahb_dma.gdma.out[0].int_raw & 1 << 3, 0, "no OUT_TOTAL_EOF");
    }

    /// A frame split between two descriptors (16-bit stereo, 6 bytes and then 2) is one frame,
    /// not a frame and a dropped tail.
    #[test]
    fn i2s1_a_frame_split_between_descriptors_stays_whole() {
        let mut b = SocBus::new(0x1000, [0; 6], (3, 1));
        b.periph.i2s1.write(0x24, 1 << 2);                            // TX_START
        (b.periph.i2s1.tx_conf1, b.periph.i2s1.bytes_per_frame) = (15 << 14, 4);   // 16-bit samples (BITS_MOD 18:14), two slots
        let (d1, d2) = (0x4ff4_0000, 0x4ff4_0010);
        for (o, v) in [(0, 1u32 << 31 | 6 << 12 | 6), (4, d1 + 0x100), (8, d2)] { b.write32(d1 + o, v).unwrap(); }
        for (o, v) in [(0, 1u32 << 31 | 1 << 30 | 2 << 12 | 2), (4, d1 + 0x200), (8, 0)] { b.write32(d2 + o, v).unwrap(); }
        for (a, v) in [(d1 + 0x100, 0x2222_1111), (d1 + 0x104, 0x3333), (d1 + 0x200, 0x4444)] { b.write32(a, v).unwrap(); }
        let ch = &mut b.periph.ahb_dma.gdma.out[0];
        (ch.peri_sel, ch.running, ch.desc) = (4, true, d1);
        b.i2s1_tx(crate::periph::CPU_HZ);
        assert_eq!(b.periph.i2s1.pcm, [0x1111, 0x3333], "the first slot of each frame");
        assert!(b.periph.ahb_dma.gdma.out[0].int_raw & 1 << 3 != 0, "OUT_TOTAL_EOF");
    }

    /// The sweep-C2 crypto guest sequence (FE esp32-sweepc2.spec.js CRYPTO_CODE:
    /// mbedtls_aes_setkey_enc(key 00..0f, 128) + mbedtls_aes_crypt_ecb(ENCRYPT) on
    /// 00112233..ff, expecting 69c4e0d8...) through the registers IDF v5.5.4 drives on
    /// the P4: AXI-GDMA TX/RX channels at trigger 4 started first
    /// (`esp_crypto_shared_gdma_start_axi_ahb`, port/crypto_shared_gdma/
    /// esp_crypto_shared_gdma.c:184), then `aes_hal_transform_dma_start`
    /// (dma_enable, block num, block mode ECB via `aes_hal_mode_init`, trigger;
    /// hal/aes_hal.c, hal/esp32p4/include/hal/aes_ll.h). Completion is what the guest
    /// polls: AES STATE == DONE (0x4c) and the RX channel's raw IN_DONE bit
    /// (`esp_crypto_shared_gdma_done`). Before the AES block was mounted at
    /// 0x50090000 every write landed in register RAM, STATE never left idle and the
    /// guest spun forever after its (working) SHA-256 print.
    #[test]
    fn aes_dma_trigger4_encrypts_the_fips197_vector() {
        let mut b = SocBus::new(0x1000, [0; 6], (1, 0));
        const AES: u32 = 0x5009_0000;
        const AXI: u32 = 0x5008_A000;
        let (desc_out, desc_in, pt, ct) = (0x4ff4_0000u32, 0x4ff4_0010, 0x4ff4_0100, 0x4ff4_0200);
        let dw0 = |eof: u32| (1 << 31) | eof | (16 << 12) | 16;   // owner, size=length=16
        for (a, v) in [(desc_out, dw0(1 << 30)), (desc_out + 4, pt), (desc_out + 8, 0),
                       (desc_in, dw0(1 << 30)), (desc_in + 4, ct), (desc_in + 8, 0)] { b.write32(a, v).unwrap(); }
        let plain: [u8; 16] = [0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff];
        for (i, x) in plain.iter().enumerate() { b.write8(pt + i as u32, *x).unwrap(); }
        // AXI-GDMA channel 0 both directions: PERI_SEL 4 (AES0), LINK2 = chain head,
        // LINK1 START (IN block at +0x00: LINK1 0x20 bit 2, LINK2 0x24; OUT at +0x138:
        // LINK1 0x158 bit 1, LINK2 0x15c; PERI_SEL at +0x44 in each block).
        for (a, v) in [(AXI + 0x44, 4), (AXI + 0x138 + 0x44, 4),
                       (AXI + 0x24, desc_in), (AXI + 0x15c, desc_out),
                       (AXI + 0x158, 1 << 1), (AXI + 0x20, 1 << 2)] { b.write32(a, v).unwrap(); }
        // aes_hal_setkey(ENC, 16 bytes): mode 0, key words; mode_init ECB; dma start.
        for i in 0..4u32 { b.write32(AES + 4 * i, u32::from_le_bytes([(4 * i) as u8, (4 * i + 1) as u8, (4 * i + 2) as u8, (4 * i + 3) as u8])).unwrap(); }
        b.write32(AES + 0x40, 0).unwrap();        // MODE: encrypt, 128-bit
        b.write32(AES + 0x94, 0).unwrap();        // BLOCK_MODE: ECB
        b.write32(AES + 0x90, 1).unwrap();        // DMA_ENABLE
        b.write32(AES + 0x98, 1).unwrap();        // BLOCK_NUM
        b.write32(AES + 0x48, 1).unwrap();        // TRIGGER
        assert!(b.periph.aes.dma_pending);
        b.tick(64);
        assert_eq!(b.read32(AES + 0x4c).unwrap(), 2, "STATE DONE, as aes_hal_wait_done polls");
        assert_ne!(b.periph.aes.int_raw & 1, 0, "AES transform-done interrupt raw");
        assert_ne!(b.read32(AXI).unwrap() & 1, 0, "IN INT_RAW IN_DONE, as esp_crypto_shared_gdma_done polls");
        let got: Vec<u8> = (0..16).map(|i| b.read8(ct + i).unwrap()).collect();
        assert_eq!(got, [0x69, 0xc4, 0xe0, 0xd8, 0x6a, 0x7b, 0x04, 0x30, 0xd8, 0xcd, 0xb7, 0x80, 0x70, 0xb4, 0xc5, 0x5a],
                   "FIPS-197 AES-128 KAT (the sweep sketch's 69c4e0d8... vector)");
        // DMA_EXIT + DMA release, as aes_hal_transform_dma_finish issues them.
        b.write32(AES + 0xb8, 0).unwrap();
        b.write32(AES + 0x90, 0).unwrap();
        assert_eq!(b.read32(AES + 0x4c).unwrap(), 0, "STATE idle after DMA_EXIT");
    }

    #[test]
    fn flash_window_and_its_uncached_alias_go_through_the_mmu() {
        let mut b = SocBus::new(0x40000, [0; 6], (1, 0));
        b.flash[0x2_0010..0x2_0014].copy_from_slice(&[1, 2, 3, 4]);
        assert!(b.read32(0x4001_0010).is_err());
        b.write32(FLASH_SPI0 + SPI_MMU_ITEM_INDEX, 1).unwrap();
        b.write32(FLASH_SPI0 + SPI_MMU_ITEM_CONTENT, MMU_FLASH_VALID | 2).unwrap();
        assert_eq!(b.read32(FLASH_SPI0 + SPI_MMU_ITEM_CONTENT).unwrap(), MMU_FLASH_VALID | 2);
        assert_eq!(b.read32(0x4001_0010).unwrap(), 0x0403_0201);
        assert_eq!(b.read32(0x8001_0010).unwrap(), 0x0403_0201);
        assert!(b.write32(0x4001_0010, 0).is_err());
    }

    #[test]
    fn psram_window_is_writable_through_its_own_mmu() {
        let mut b = SocBus::new(0x1000, [0; 6], (1, 0));
        b.psram = vec![0; 0x20000];
        b.write32(PSRAM_MSPI0 + SPI_MMU_ITEM_INDEX, 3).unwrap();
        b.write32(PSRAM_MSPI0 + SPI_MMU_ITEM_CONTENT, MMU_PSRAM_VALID | 1 << 10 | 1).unwrap();
        b.write32(0x4803_0004, 0xdead_beef).unwrap();
        assert_eq!(&b.psram[0x1_0004..0x1_0008], &0xdead_beefu32.to_le_bytes());
        assert_eq!(b.read32(0x8803_0004).unwrap(), 0xdead_beef);
        assert_eq!(b.read32(FLASH_SPI0 + SPI_MMU_ITEM_CONTENT).unwrap(), 0);
    }

    #[test]
    fn l2mem_tcm_and_lp_ram_are_one_store_per_alias() {
        let mut b = SocBus::new(0x1000, [0; 6], (1, 0));
        b.write32(0x4FF4_0000, 0x1234_5678).unwrap();
        assert_eq!(b.read32(0x8FF4_0000).unwrap(), 0x1234_5678);
        b.write8(0x3010_1FFF, 0xab).unwrap();
        assert_eq!(b.read8(0x3010_1FFF).unwrap(), 0xab);
        b.write16(0x5010_FFFE, 0xcdef).unwrap();
        assert_eq!(b.read16(0x5010_FFFE).unwrap(), 0xcdef);
        assert!(b.write32(ROM_LOW, 0).is_err());
        assert!(b.read32(0x4FFC_0000).is_err());
    }

    /// A user command on the PSRAM controller's command side, as psram_ctrlr_ll_common_transaction
    /// issues it: 16-bit command, 32-bit address, CS1 (IDF v5.5.3 hal/esp32p4/include/hal/psram_ctrlr_ll.h:754-798).
    fn psram_cmd(b: &mut SocBus, cmd: u32, addr: u32, mosi: Option<u32>, miso_bits: u32) -> u32 {
        const BASE: u32 = 0x5008_F000;
        let user = 1 << 31 | 1 << 30 | if mosi.is_some() { 1 << 27 } else { 0 } | if miso_bits > 0 { 1 << 28 } else { 0 };
        for (o, v) in [(0x34, 1), (0x18, user), (0x1c, 31 << 26), (0x20, 15 << 28 | cmd), (0x04, addr), (0x24, 31), (0x28, miso_bits.saturating_sub(1))] { b.write32(BASE + o, v).unwrap(); }
        if let Some(v) = mosi { b.write32(BASE + 0x58, v).unwrap(); }
        b.write32(BASE, 1 << 18).unwrap();
        assert_eq!(b.read32(BASE).unwrap(), 0, "USR clears when the command is done");
        b.read32(BASE + 0x58).unwrap()
    }

    #[test]
    fn hex_psram_answers_its_mode_registers_and_shares_the_window() {
        let mut b = SocBus::new(0x1000, [0; 6], (1, 0));
        b.psram = vec![0; 0x20000];
        assert_eq!(psram_cmd(&mut b, 0x4040, 0, None, 16) & 0xffff, 0x0d30);   // MR0, MR1 vendor AP
        assert_eq!(psram_cmd(&mut b, 0x4040, 2, None, 16) & 0xffff, 0x20df);   // MR2 256 Mbit, MR3 slow refresh
        psram_cmd(&mut b, 0x8080, 0x1_0004, Some(0x5a6b_7c8d), 0);
        assert_eq!(psram_cmd(&mut b, 0x0000, 0x1_0004, None, 32), 0x5a6b_7c8d);
        b.write32(PSRAM_MSPI0 + SPI_MMU_ITEM_INDEX, 0).unwrap();
        b.write32(PSRAM_MSPI0 + SPI_MMU_ITEM_CONTENT, MMU_PSRAM_VALID | 1 << 10 | 1).unwrap();
        assert_eq!(b.read32(PSRAM_LOW + 4).unwrap(), 0x5a6b_7c8d);
    }

    /// Two harts on one bus: any store by the other hart to the reserved word makes the SC fail
    /// (word, half and byte stores, an AMO, the other hart's own successful SC); a store elsewhere
    /// or by the same hart does not (RISC-V unprivileged ISA, "Zalrsc").
    #[test]
    fn a_store_from_the_other_hart_breaks_a_reservation() {
        use riscv_rv32::{step, Cpu};
        #[derive(Clone, Copy)]
        enum Store { None, Word(usize, u32), Half(u32), Byte(u32), Amo, Sc }
        let mut b = SocBus::new(0x1000, [0; 6], (1, 0));
        let (prog, other, data) = (L2MEM_LOW + 0x100, L2MEM_LOW + 0x180, L2MEM_LOW + 0x200);
        // lr.w a0,(a1); sc.w a2,a3,(a1)
        for (k, w) in [0x1005_a52fu32, 0x18d5_a62f].iter().enumerate() { b.write32(prog + 4 * k as u32, *w).unwrap(); }
        // amoadd.w a4,a3,(a1); lr.w a5,(a1); sc.w a4,a3,(a1)
        for (k, w) in [0x00d5_a72fu32, 0x1005_a7af, 0x18d5_a72f].iter().enumerate() { b.write32(other + 4 * k as u32, *w).unwrap(); }
        let sc_after = |b: &mut SocBus, store: Store| {
            let mut c = Cpu::new_esp32p4();
            c.pc = prog; c.x[11] = data; c.x[13] = 0x55;
            b.cur_core = 0;
            step(&mut c, b).unwrap();
            b.cur_core = 1;
            let mut h1 = Cpu::new_esp32p4();
            h1.hartid = 1; h1.x[11] = data; h1.x[13] = 3;
            match store {
                Store::None => {}
                Store::Word(hart, addr) => { b.cur_core = hart; b.write32(addr, 7).unwrap(); }
                Store::Half(addr) => b.write16(addr, 7).unwrap(),
                Store::Byte(addr) => b.write8(addr, 7).unwrap(),
                Store::Amo => { h1.pc = other; step(&mut h1, b).unwrap(); }
                Store::Sc => { h1.pc = other + 4; step(&mut h1, b).unwrap(); step(&mut h1, b).unwrap(); assert_eq!(h1.x[14], 0, "hart 1's own SC succeeds"); }
            }
            b.cur_core = 0;
            step(&mut c, b).unwrap();
            c.x[12]
        };
        assert_eq!(sc_after(&mut b, Store::None), 0);
        assert_eq!(sc_after(&mut b, Store::Word(1, data)), 1, "core 1 stored to the word");
        assert_eq!(sc_after(&mut b, Store::Half(data + 2)), 1, "a halfword of it");
        assert_eq!(sc_after(&mut b, Store::Byte(data + 3)), 1, "a byte of it");
        assert_eq!(sc_after(&mut b, Store::Amo), 1, "an AMO");
        assert_eq!(sc_after(&mut b, Store::Sc), 1, "core 1's SC");
        assert_eq!(sc_after(&mut b, Store::Word(1, data + 4)), 0, "the next word");
        assert_eq!(sc_after(&mut b, Store::Word(0, data)), 0, "the same hart's store");
        b.cur_core = 1;
        b.reserve(data);
        b.cur_core = 0;
        assert!(!b.reservation_held(data), "core 0 holds no reservation of its own");
        b.cur_core = 1;
        assert!(b.reservation_held(data));
    }

    /// The IDMAC reaches L2MEM at both addresses and PSRAM through its MMU, page by page.
    #[test]
    fn the_sdmmc_dma_reaches_l2mem_and_psram() {
        use esp_periph::sdmmc::SdmmcMemory;
        let mut b = SocBus::new(0x1000, [0; 6], (1, 0));
        b.psram = vec![0; 0x20000];
        b.mmu_psram[0] = MMU_PSRAM_VALID | 1 << 10 | 1;
        b.mmu_psram[1] = MMU_PSRAM_VALID | 1 << 10;
        let mut d = DmaView { l2mem: &mut b.l2mem, psram: &mut b.psram, mmu: &b.mmu_psram, ver: &mut b.code_ver };
        d.write(0x8FF4_0000, &[1, 2, 3, 4]).unwrap();
        let mut r = [0u8; 4];
        d.read(0x4FF4_0000, &mut r).unwrap();
        assert_eq!(r, [1, 2, 3, 4]);
        d.write(0x4800_fffe, &[5, 6, 7, 8]).unwrap();
        assert_eq!((&b.psram[0x1_fffe..], &b.psram[..2]), (&[5u8, 6][..], &[7u8, 8][..]), "split across the page boundary as mapped");
        let mut d = DmaView { l2mem: &mut b.l2mem, psram: &mut b.psram, mmu: &b.mmu_psram, ver: &mut b.code_ver };
        assert!(d.read(0x4802_0000, &mut r).is_err(), "an unmapped PSRAM page");
        assert!(d.read(0x4FFB_FFFE, &mut r).is_err(), "past the end of L2MEM");
        assert!(d.write(0x3010_0000, &r).is_err(), "TCM is out of its reach");
    }

    /// A command through the bus: the CMD write is carried out before the next access.
    #[test]
    fn an_sdmmc_command_completes_within_its_register_write() {
        let mut b = SocBus::new(0x1000, [0; 6], (1, 0));
        esp_soc::SocBus::attach_sd_card(&mut b, Box::new(esp_periph::sdmmc::MemStore(vec![0; 1 << 20])), Default::default()).unwrap();
        b.write32(0x5008_3028, 0x1aa).unwrap();
        b.write32(0x5008_302c, 1 << 31 | 1 << 6 | 8).unwrap();
        assert_eq!(b.read32(0x5008_302c).unwrap() >> 31, 0, "taken");
        assert_eq!((b.read32(0x5008_3030).unwrap(), b.read32(0x5008_3044).unwrap()), (0x1aa, 1 << 2), "R7 and CMD_DONE");
        b.write32(0x5008_3024, 1 << 2).unwrap();
        b.write32(0x5008_3000, 1 << 4).unwrap();
        b.periph.refresh_lines();
        assert_eq!(b.periph.source_status()[0] >> crate::periph::src::SDIO_HOST & 1, 1, "source 23 asserted");
    }

    /// A chip reset keeps the USB cable and its VBUS; the host sees the reset core's pull-up go.
    #[test]
    fn a_chip_reset_keeps_the_usb_cable() {
        use esp_periph::usb_otg::Request;
        let mut b = SocBus::new(0x1000, [0; 6], (1, 0));
        esp_soc::SocBus::attach_usb_host(&mut b, Default::default()).unwrap();
        esp_soc::SocBus::usb_link(&mut b).unwrap().submit(Request::Attach).unwrap();
        b.tick(64);
        assert!(esp_soc::SocBus::usb_link(&mut b).unwrap().take_completion().is_some(), "VBUS on at the next device tick");
        assert_eq!(b.read32(0x5000_0000).unwrap() >> 19 & 1, 1, "GOTGCTL.BSESVLD");
        b.write32(0x5000_0804, 0).unwrap();
        assert!(esp_soc::SocBus::usb_link(&mut b).unwrap().port().connected, "DCTL.SDIS cleared: D+ pulled up");
        esp_soc::SocBus::reboot(&mut b, [0; 6]);
        let p = esp_soc::SocBus::usb_link(&mut b).unwrap().port();
        assert!(p.power && !p.connected, "VBUS stays, the reset core is soft-disconnected");
        assert_eq!(b.read32(0x5000_0000).unwrap() >> 19 & 1, 1, "and sees the session");
        b.write32(0x5000_0804, 0).unwrap();
        assert!(esp_soc::SocBus::usb_link(&mut b).unwrap().port().connected);
    }

    /// Core 1 sees its own CLIC block at 0x20800000 and core 0's at 0x20810000.
    #[test]
    fn the_clic_window_is_per_core() {
        let mut b = SocBus::new(0x1000, [0; 6], (1, 0));
        b.cur_core = 1;
        b.write32(0x2080_0008, 0x7f << 24).unwrap();
        b.write8(0x2081_1000 + 4 * 20 + 1, 1).unwrap();
        assert_eq!((b.periph.clic.core[1].thresh, b.periph.clic.core[0].thresh), (0x7f << 24, 0));
        assert!(b.periph.clic.core[0].enabled(20) && !b.periph.clic.core[1].enabled(20));
        b.cur_core = 0;
        assert_eq!((b.read32(0x2080_0008).unwrap(), b.read32(0x2081_0008).unwrap()), (0, 0x7f << 24));
    }

    /// The analog blocks behind regi2c keep their registers through a chip reset (a CPLL
    /// divider here, block 0x67 register 2).
    #[test]
    fn a_chip_reset_keeps_the_analog_registers() {
        let mut b = SocBus::new(0x1000, [0; 6], (1, 0));
        b.write32(0x5012_4000, 0x67 | 2 << 8 | 1 << 24 | 0x5a << 16).unwrap();
        esp_soc::SocBus::reboot(&mut b, [0; 6]);
        b.write32(0x5012_4000, 0x67 | 2 << 8).unwrap();
        assert_eq!(b.read32(0x5012_4000).unwrap() >> 16 & 0xff, 0x5a);
    }

    /// EX265: `fetch_ahead` returns exactly what `fetch` returns where it succeeds, `None` where
    /// it faults, and records no fault itself.
    #[test]
    fn fetch_ahead_is_fetch_without_its_fault_record() {
        let mut b = SocBus::new(0x40000, [0; 6], (3, 1));
        b.resize_psram(0x20000);
        for (i, x) in b.flash.iter_mut().enumerate() { *x = i as u8 ^ 0x5a; }
        for (i, x) in b.psram.iter_mut().enumerate() { *x = (i >> 3) as u8; }
        for (i, x) in b.l2mem.iter_mut().enumerate() { *x = i as u8; }
        for (i, x) in b.rom.iter_mut().chain(b.tcm.iter_mut()).chain(b.lp_ram.iter_mut()).chain(b.lp_rom.iter_mut()).enumerate() { *x = (i * 7) as u8; }
        b.mmu_flash[1] = MMU_FLASH_VALID | 3;                         // past the 256 KB flash
        b.mmu_flash[2] = MMU_FLASH_VALID | 1;
        b.mmu_psram[0] = MMU_PSRAM_VALID | 1 << 10 | 1;
        b.mmu_psram[1] = MMU_PSRAM_VALID | 1 << 10 | 2;               // past the 128 KB PSRAM
        b.invalidate_code();
        for pc in [L2MEM_LOW, L2MEM_LOW + 6, L2MEM_HIGH - 2, L2MEM_HIGH, 0x8FF0_0010, 0x8FFB_FFFE, ROM_LOW + 0x40, 0x8FC0_0040, ROM_HIGH - 2,
                   TCM_LOW, TCM_HIGH - 2, TCM_HIGH, LP_RAM_LOW + 8, LP_RAM_HIGH - 2, LP_ROM_LOW + 2, LP_ROM_HIGH - 2,
                   FLASH_LOW, 0x4001_0000, 0x4002_fffe, 0x8002_0010, FLASH_HIGH - 4, PSRAM_LOW + 2, PSRAM_LOW + 0xfffe, 0x8800_0100, 0x4801_0000, 0x4802_0000,
                   0x5000_0000, CLIC_LOW, 0x1000_0000, 0x7010_0000, u32::MAX - 1] {
            b.last_fault = None;
            let ahead = b.fetch_ahead(pc);
            assert_eq!(b.last_fault, None, "{pc:#x}: fetch_ahead recorded a fault");
            assert_eq!(ahead, b.fetch(pc).ok(), "{pc:#x}");
        }
    }

    /// Whether `f` moved the code version a block at `pc` remembers (`Bus::page_versions`, EX265):
    /// that of the page `pc` was on before.
    fn moves(b: &mut SocBus, pc: u32, f: impl FnOnce(&mut SocBus)) -> bool {
        let i = b.code_page(pc) as usize;
        let v = *b.page_versions().get(i).unwrap_or_else(|| panic!("{pc:#x} has no version"));
        f(b);
        b.page_versions()[i] != v
    }

    /// A sector erase (0x20) or page program (0x02, one word) by SPI1, as `flash_cmd` in
    /// esp-periph's spi_mem tests issues it, through the bus.
    fn spi1_cmd(b: &mut SocBus, cmd: u32, addr: u32, word: Option<u32>) {
        const BASE: u32 = 0x5008_D000;
        let user = 1 << 31 | 1 << 30 | if word.is_some() { 1 << 27 } else { 0 };
        for (o, v) in [(0x34, 0), (0x18, user), (0x1c, 23 << 26), (0x20, 7 << 28 | cmd), (0x04, addr), (0x24, if word.is_some() { 31 } else { 0 }), (0x28, 0)] { b.write32(BASE + o, v).unwrap(); }
        if let Some(w) = word { b.write32(BASE + 0x58, w).unwrap(); }
        b.write32(BASE, 1 << 18).unwrap();
    }

    /// EX265: what moves the code versions and what leaves them alone, for each memory `fetch`
    /// reads and each way it can change: CPU stores through every alias, every DMA path, SPI1 and
    /// the PSRAM controller changing their arrays, the MMUs, loading and a chip reset.
    #[test]
    fn code_versions_move_with_every_write_that_can_change_fetched_code() {
        let mut b = SocBus::new(0x40000, [0; 6], (3, 1));
        b.resize_psram(0x40000);
        let pc = L2MEM_LOW + 0x4_1000;
        assert_eq!(b.code_page(pc), b.code_page(pc + UNCACHED_OFFSET), "both views of L2MEM share a version");
        assert!(moves(&mut b, pc, |b| b.write32(pc + 8, 1).unwrap()), "a store on the page");
        assert!(moves(&mut b, pc, |b| b.write8(pc + UNCACHED_OFFSET + 0xff, 1).unwrap()), "a byte store through the uncached alias");
        assert!(moves(&mut b, pc, |b| b.write16(pc + 0x102, 1).unwrap()), "a store into the first three bytes of the next page");
        assert!(!moves(&mut b, pc, |b| b.write32(pc + 0x104, 1).unwrap()), "a store past them");
        assert!(!moves(&mut b, pc, |b| b.write32(pc - 4, 1).unwrap()), "a store on the page before");
        assert!(moves(&mut b, pc, |b| { b.cur_core = 1; b.write32(pc, 1).unwrap(); b.cur_core = 0; }), "core 1's store");
        assert!(!moves(&mut b, pc, |b| b.write32(0x500c_a000 + 0x24, 1).unwrap()), "a peripheral register");
        for p in [TCM_LOW + 0x100, LP_RAM_LOW + 0x7f00] {
            assert!(moves(&mut b, p, |b| b.write32(p + 4, 1).unwrap()), "{p:#x}: a store");
            assert!(!moves(&mut b, p, |b| b.write32(pc, 1).unwrap()), "{p:#x}: an L2MEM store");
        }
        assert_eq!(b.code_page(ROM_LOW), b.code_page(LP_ROM_LOW));
        assert!(!moves(&mut b, ROM_LOW, |b| { let _ = b.write32(ROM_LOW, 1); }), "a refused ROM store");
        // DMA (the SDMMC IDMAC's and the USB-OTG core's view), into L2MEM through either address
        // and into PSRAM through its MMU; a write that faults part-way versions what it wrote
        b.mmu_psram[0] = MMU_PSRAM_VALID | 1 << 10 | 3;
        b.mmu_psram[1] = MMU_PSRAM_VALID | 1 << 10;
        b.invalidate_code();
        let dma = |b: &mut SocBus, a: u32, n: usize| { use esp_periph::sdmmc::SdmmcMemory; let _ = DmaView { l2mem: &mut b.l2mem, psram: &mut b.psram, mmu: &b.mmu_psram, ver: &mut b.code_ver }.write(a, &vec![0x13; n]); };
        assert!(moves(&mut b, pc, |b| dma(b, pc + UNCACHED_OFFSET + 0x80, 4)), "DMA into L2MEM");
        assert!(!moves(&mut b, pc, |b| dma(b, pc + 0x200, 4)), "DMA elsewhere");
        let ps = PSRAM_LOW + 0xff00;
        assert_eq!(b.code_page(ps), b.code_page(ps + UNCACHED_OFFSET));
        assert!(moves(&mut b, ps, |b| dma(b, PSRAM_LOW + 0xfffe, 4)), "DMA into PSRAM across an MMU page");
        assert!(moves(&mut b, PSRAM_LOW + 0x1_0000, |b| dma(b, PSRAM_LOW + 0xfffe, 4)), "and the next one");
        b.mmu_psram[1] = 0;
        assert!(moves(&mut b, ps, |b| dma(b, ps + 0xfc, 0x200)), "a DMA write cut short by an unmapped page");
        assert!(moves(&mut b, ps, |b| b.write32(ps + 0x10, 1).unwrap()), "a CPU store to PSRAM");
        // the PSRAM MMU: remapping a page moves the versions of the page it showed
        b.write32(PSRAM_MSPI0 + SPI_MMU_ITEM_INDEX, 0).unwrap();
        assert!(!moves(&mut b, ps, |b| b.write32(PSRAM_MSPI0 + SPI_MMU_ITEM_CONTENT, MMU_PSRAM_VALID | 1 << 10 | 3).unwrap()), "the same entry again");
        assert!(moves(&mut b, ps, |b| b.write32(PSRAM_MSPI0 + SPI_MMU_ITEM_CONTENT, MMU_PSRAM_VALID | 1 << 10 | 2).unwrap()), "a new mapping");
        b.write32(PSRAM_MSPI0 + SPI_MMU_ITEM_INDEX, 2).unwrap();
        assert!(!moves(&mut b, ps, |b| b.write32(PSRAM_MSPI0 + SPI_MMU_ITEM_CONTENT, MMU_PSRAM_VALID | 1 << 10 | 2).unwrap()), "another entry");
        // the PSRAM controller writing its array (psram_cmd's 0x8080 sync write)
        assert!(moves(&mut b, ps, |b| { psram_cmd(b, 0x8080, 0x2_ff10, Some(1), 0); }), "a PSRAM controller write");
        assert!(!moves(&mut b, ps, |b| { psram_cmd(b, 0x8080, 0x3_ff10, Some(1), 0); }), "one to another page");
        assert!(!moves(&mut b, ps, |b| { psram_cmd(b, 0x0000, 0x2_ff10, None, 32); }), "a read");
        // the flash window: one version per MMU page, moved by its entry and by SPI1 changing
        // the flash it maps, or the three bytes after it
        b.write32(FLASH_SPI0 + SPI_MMU_ITEM_INDEX, 0).unwrap();
        b.write32(FLASH_SPI0 + SPI_MMU_ITEM_CONTENT, MMU_FLASH_VALID | 1).unwrap();
        b.write32(FLASH_SPI0 + SPI_MMU_ITEM_INDEX, 2).unwrap();
        b.write32(FLASH_SPI0 + SPI_MMU_ITEM_CONTENT, MMU_FLASH_VALID | 3).unwrap();
        let (f0, f2) = (FLASH_LOW + 0x100, FLASH_LOW + 0x2_0100);
        assert_eq!(b.code_page(f0), b.code_page(f0 + UNCACHED_OFFSET));
        assert!(moves(&mut b, f0, |b| spi1_cmd(b, 0x20, 0x1_f000, None)), "an erase of the flash it maps");
        assert!(b.flash[0x1_f000..0x2_0000].iter().all(|&x| x == 0xff));
        assert!(!moves(&mut b, f2, |b| spi1_cmd(b, 0x20, 0x1_f000, None)), "not another page's");
        assert!(moves(&mut b, f0, |b| spi1_cmd(b, 0x02, 0x2_0000, Some(0)), ), "a program of the first bytes after it");
        assert_eq!(b.flash[0x2_0000], 0);
        assert!(!moves(&mut b, f0, |b| spi1_cmd(b, 0x02, 0x2_0004, Some(0))), "past them");
        assert!(moves(&mut b, f2, |b| spi1_cmd(b, 0x02, 0x3_8000, Some(0))), "a program of page 3");
        assert!(!moves(&mut b, f0, |b| spi1_cmd(b, 0x03, 0x1_0000, None)), "a read");
        assert!(!moves(&mut b, f0, |b| spi1_cmd(b, 0x20, 0x0, None)), "an erase of unmapped flash");
        b.write32(FLASH_SPI0 + SPI_MMU_ITEM_INDEX, 0).unwrap();
        assert!(!moves(&mut b, f0, |b| b.write32(FLASH_SPI0 + SPI_MMU_ITEM_CONTENT, MMU_FLASH_VALID | 1).unwrap()), "the same entry again");
        assert!(moves(&mut b, f0, |b| b.write32(FLASH_SPI0 + SPI_MMU_ITEM_CONTENT, MMU_FLASH_VALID | 2).unwrap()), "a flash MMU entry");
        assert!(!moves(&mut b, f2, |b| b.write32(FLASH_SPI0 + SPI_MMU_ITEM_CONTENT, MMU_FLASH_VALID | 1).unwrap()), "another entry");
        assert!(!moves(&mut b, f0, |b| b.write32(pc, 1).unwrap()), "an L2MEM store");
        // from outside the guest
        for p in [pc, TCM_LOW, ROM_LOW, f0, ps] {
            assert!(moves(&mut b, p, |b| b.load_bytes(L2MEM_LOW, &[1]).unwrap()), "{p:#x}: loading");
            assert!(moves(&mut b, p, |b| b.write_flash(0, &[1]).unwrap()), "{p:#x}: writing the flash image");
            assert!(moves(&mut b, p, |b| { esp_soc::SocBus::reboot(b, [0; 6]); b.mmu_flash[0] = MMU_FLASH_VALID | 2; b.mmu_psram[0] = MMU_PSRAM_VALID | 1 << 10 | 3; }), "{p:#x}: a chip reset");
        }
        // a direct boot maps the app's flash segment (here vpage 1 to flash page 1)
        let mut image = vec![0xe9, 1, 0, 0, 0, 0, 0, 0]; image.resize(24, 0);
        image.extend(0x4001_0020u32.to_le_bytes().iter().chain(&4u32.to_le_bytes()).chain(&[0x13, 0, 0, 0]));
        b.write_flash(0x1_0000, &image).unwrap();
        assert!(moves(&mut b, FLASH_LOW + 0x1_0020, |b| { esp_soc::SocBus::boot_app(b, 0x1_0000).unwrap(); }), "a direct boot's flash mapping");
        assert_eq!(b.fetch(FLASH_LOW + 0x1_0020), Ok([0x13, 0, 0, 0]));
        assert_eq!((b.code_page(0x5000_0000), b.code_page(L2MEM_HIGH), b.code_page(PSRAM_LOW + 0x3_0000)), (u32::MAX, u32::MAX, u32::MAX), "no version outside fetchable memory");
        let n = b.page_versions().len();
        b.resize_psram(0);   // a nonzero request now coheres up to the smallest coded chip (4 MiB)
        assert_eq!(b.page_versions().len(), n, "the versions never shrink");
        assert_eq!(b.code_page(PSRAM_LOW), u32::MAX, "nor give a version to PSRAM that is gone");
    }

    /// The I2S1 AHB-GDMA's and the GP-SPI2 AXI-GDMA's descriptor write-back (OUT_AUTO_WRBACK)
    /// moves the code version of the descriptor's page.
    #[test]
    fn gdma_descriptor_write_back_moves_code_versions() {
        let mut b = SocBus::new(0x1000, [0; 6], (3, 1));
        b.periph.i2s1.write(0x24, 1 << 2);                            // TX_START
        (b.periph.i2s1.tx_conf1, b.periph.i2s1.bytes_per_frame) = (15 << 14, 4);
        let d = 0x4ff4_0000;
        for (o, v) in [(0, 1u32 << 31 | 1 << 30 | 4 << 12 | 4), (4, d + 0x100), (8, 0)] { b.write32(d + o, v).unwrap(); }
        let ch = &mut b.periph.ahb_dma.gdma.out[0];
        (ch.peri_sel, ch.running, ch.desc, ch.conf0) = (4, true, d, 1 << 2);
        assert!(moves(&mut b, d, |b| b.i2s1_tx(crate::periph::CPU_HZ)), "AHB-GDMA write-back");
        assert_eq!(b.read32(d).unwrap() >> 31, 0, "owner: CPU");
        let d = 0x4ff4_1000;
        for (o, v) in [(0, 1u32 << 31 | 1 << 30 | 4 << 12 | 4), (4, d + 0x100), (8, 0)] { b.write32(d + o, v).unwrap(); }
        let ch = &mut b.periph.axi_dma.gdma.out[0];
        (ch.peri_sel, ch.running, ch.desc, ch.conf0) = (1, true, d, 1 << 2);
        b.periph.spi2.dma_tx_pending = Some(32);
        assert!(moves(&mut b, d, |b| b.spi2_dma_tx()), "AXI-GDMA write-back");
        assert_eq!(b.read32(d).unwrap() >> 31, 0, "owner: CPU");
    }

    /// ADC DIGI continuous (DMA-pattern) mode into the AHB-GDMA, guest-shaped
    /// (IDF v5.5.4 adc_hal.c `adc_hal_digi_dma_link`:213-222): every descriptor
    /// suc_eof=0, owner=1, in a circle; frame completion comes from the ADC's
    /// DMA_CONF.EOF_NUM (components/soc/esp32p4/register/hw_ver1/soc/adc_reg.h:
    /// 693-703, EOF_NUM [15:0] at +0x60; hal/esp32p4 adc_ll.h:437-443), not a
    /// descriptor SUC_EOF bit. The ADC0 trigger is 8 on the AHB bus
    /// (components/soc/esp32p4/include/soc/gdma_channel.h:16,36;
    /// components/esp_adc/gdma/adc_dma.c:37-47 allocates an AHB channel,
    /// owner_check on). Timer-paced conversions (CTRL2 TIMER_EN/TIMER_TARGET,
    /// adc_reg.h:164-177) fed through the bridge raw seam (ADC1 ch0 = GPIO16,
    /// ch1 = GPIO17, soc/esp32p4 adc_channel.h) must land in the ring in
    /// conversion order and raise IN_DONE|IN_SUC_EOF at each EOF_NUM frame,
    /// frame after frame (the FE guest timed out with AC_READ_ERR:263 on
    /// every read while the FIFO was never drained).
    #[test]
    fn adc_continuous_guest_ring_eofs_each_frame_on_eof_num() {
        const ADC: u32 = 0x500d_e000;
        let (desc, buf) = (0x4ff4_0000, 0x4ff4_1000);
        let mut b = SocBus::new(0x1000, [0; 6], (3, 1));
        assert!(esp_soc::SocBus::adc_set_raw(&mut b, 16, 0x800), "ADC1 ch0 = GPIO16");
        assert!(esp_soc::SocBus::adc_set_raw(&mut b, 17, 0x400), "ADC1 ch1 = GPIO17");
        b.write32(ADC + 0x18, (3 << 18) | (6 << 12)).unwrap(); // SAR1 items: atten3 ch0, atten2 ch1
        b.write32(ADC, 1 << 14).unwrap(); // SAR1_PATT_LEN=1 -> 2 items (adc_reg.h CTRL [17:14])
        b.write32(ADC + 0x60, (1 << 31) | 4).unwrap(); // DMA_CONF: TRANS | EOF_NUM=4 words/frame
        b.write32(ADC + 0x04, (1 << 24) | (2 << 12)).unwrap(); // CTRL2: TIMER_EN | TIMER_TARGET=2
        // Three 16-byte descriptors in a circle, suc_eof=0 on all (guest shape).
        for i in 0..3u32 {
            b.write32(desc + 12 * i, (1 << 31) | 16).unwrap();
            b.write32(desc + 12 * i + 4, buf + 16 * i).unwrap();
            b.write32(desc + 12 * i + 8, desc + 12 * ((i + 1) % 3)).unwrap();
        }
        { let c = &mut b.periph.ahb_dma.gdma.inp[0];
          c.peri_sel = esp_periph::gdma::GDMA_TRIG_PERIPH_ADC0; // trigger 8, AHB bus
          c.conf1 = 1 << 12; // CHECK_OWNER (adc_dma.c owner_check)
          c.desc = desc; c.running = true; }
        b.periph.ahb_dma.gdma.refresh_adc_in_armed();
        let want = [0x800, 0x400 | (1 << 13), 0x800, 0x400 | (1 << 13)]; // P4 type2 FIFO words (ch<<13, unit<<17=0; adc_types.h:208-226)
        let run_frame = |b: &mut SocBus| {
            for _ in 0..1000 {
                if b.periph.ahb_dma.gdma.inp[0].int_raw & 0b10 != 0 { return true; }
                b.tick(16);
            }
            b.periph.ahb_dma.gdma.inp[0].int_raw & 0b10 != 0
        };
        assert!(run_frame(&mut b), "first EOF_NUM frame EOFs (IN_SUC_EOF), guest read would not time out");
        for (i, w) in want.iter().enumerate() {
            assert_eq!(b.read32(buf + 4 * i as u32).unwrap(), *w, "frame word {i} in conversion order");
        }
        let c = &b.periph.ahb_dma.gdma.inp[0];
        assert_eq!(c.int_raw & 0b11, 0b11, "IN_DONE|IN_SUC_EOF at EOF_NUM words, no suc_eof bit needed");
        assert_eq!(c.eof_desc, desc, "EOF descriptor is the frame's descriptor");
        assert!(c.running, "circular ring keeps running");
        assert_eq!(b.periph.adc.digi_fifo_len(), 0, "the FIFO drained");
        assert_eq!(b.read32(desc).unwrap() >> 31, 0, "completed descriptor handed back to the CPU");
        // ISR: copy out (modelled) and re-own the completed descriptor, clear the EOF ints.
        let dw0 = b.read32(desc).unwrap();
        b.write32(desc, dw0 | (1 << 31)).unwrap();
        b.periph.ahb_dma.gdma.inp[0].int_raw &= !0b11;
        assert!(run_frame(&mut b), "second frame EOFs: conversions continue past the first EOF");
        let c = &b.periph.ahb_dma.gdma.inp[0];
        assert_eq!(c.eof_desc, desc + 12, "second frame EOFs on the second descriptor");
        for (i, w) in want.iter().enumerate() {
            assert_eq!(b.read32(buf + 16 + 4 * i as u32).unwrap(), *w, "second frame word {i}");
        }
    }

    /// Words converted before any trigger-8 AHB channel runs stay queued in
    /// the FIFO (zero-cost-when-inactive: nothing drains, nothing is stored),
    /// and the AHB-GDMA register writes that arm the IN link (peri sel, link
    /// address, LINK START in the P4 AHB layout) drain them in that write,
    /// as on the C6 bus's GDMA-write hook.
    #[test]
    fn adc_words_queued_before_arm_drain_on_ahb_link_start() {
        const ADC: u32 = 0x500d_e000;
        const AHB: u32 = 0x5008_5000;
        let (desc, buf) = (0x4ff4_0000, 0x4ff4_1000);
        let mut b = SocBus::new(0x1000, [0; 6], (3, 1));
        assert!(esp_soc::SocBus::adc_set_raw(&mut b, 16, 0x800));
        assert!(esp_soc::SocBus::adc_set_raw(&mut b, 17, 0x400));
        b.write32(ADC + 0x18, (3 << 18) | (6 << 12)).unwrap();
        b.write32(ADC + 0x60, (1 << 31) | 4).unwrap(); // TRANS | EOF_NUM=4
        // Two START passes (2 pattern items each) queue exactly one frame.
        for _ in 0..2 {
            b.write32(ADC, (1 << 14) | (1 << 1)).unwrap(); // SAR1_PATT_LEN=1, START rises
            b.write32(ADC, 1 << 14).unwrap(); // START falls
        }
        assert_eq!(b.periph.adc.digi_fifo_len(), 4, "queued: no trigger-8 channel ran");
        assert_eq!(b.read32(buf).unwrap(), 0, "nothing stored yet");
        // Guest ring: three 16-byte descriptors in a circle, suc_eof=0.
        for i in 0..3u32 {
            b.write32(desc + 12 * i, (1 << 31) | 16).unwrap();
            b.write32(desc + 12 * i + 4, buf + 16 * i).unwrap();
            b.write32(desc + 12 * i + 8, desc + 12 * ((i + 1) % 3)).unwrap();
        }
        // Arm AHB-GDMA IN ch0 through its registers: CONF1 CHECK_OWNER,
        // PERI_SEL 8, IN_LINK_ADDR, then IN_LINK START (bit 2).
        b.write32(AHB + 0x74, 1 << 12).unwrap();
        b.write32(AHB + 0xa0, esp_periph::gdma::GDMA_TRIG_PERIPH_ADC0).unwrap();
        b.write32(AHB + 0x3ac, desc).unwrap();
        b.write32(AHB + 0x80, 1 << 2).unwrap();
        assert_eq!(b.periph.adc.digi_fifo_len(), 0, "drained by the AHB-GDMA write");
        let want = [0x800, 0x400 | (1 << 13), 0x800, 0x400 | (1 << 13)]; // P4 type2: 4-bit channel [16:13] (adc_types.h:208-226)
        for (i, w) in want.iter().enumerate() {
            assert_eq!(b.read32(buf + 4 * i as u32).unwrap(), *w, "word {i} in conversion order");
        }
        let c = &b.periph.ahb_dma.gdma.inp[0];
        assert_eq!(c.int_raw & 0b11, 0b11, "IN_DONE|IN_SUC_EOF at EOF_NUM words");
        assert_eq!(c.eof_desc, desc, "EOF descriptor is the frame's descriptor");
        assert!(c.running, "circular ring keeps running");
    }

    /// Guest-parse view of a P4 type2 FIFO word (IDF v5.5.4 hal adc_types.h:208-226,
    /// S3||P4 branch): data [11:0], reserved bit12, channel [16:13], unit bit17.
    /// Packing ch<<12|unit<<16 parses ADC1 ch1 as channel 0 and ADC2's unit bit
    /// inside the channel field, so guest loops filtering on their configured
    /// channel/unit silence-drop every sample (mirrors esp32s3/tests/adc_gdma.rs).
    #[test]
    fn adc_digi_type2_words_parse_channel_and_unit_at_16_13_bit17() {
        const ADC: u32 = 0x500d_e000;
        let mut b = SocBus::new(0x1000, [0; 6], (3, 1));
        assert!(esp_soc::SocBus::adc_set_raw(&mut b, 16, 0x800), "ADC1 ch0 = GPIO16");
        assert!(esp_soc::SocBus::adc_set_raw(&mut b, 17, 0x400), "ADC1 ch1 = GPIO17");
        assert!(esp_soc::SocBus::adc_set_raw(&mut b, 50, 0x600), "ADC2 ch1 = GPIO50");
        b.write32(ADC + 0x18, (3 << 18) | (6 << 12)).unwrap(); // SAR1 items: atten3 ch0, atten2 ch1
        // SAR2 item0: atten3 | ((ch1 + 2) << 2) = 0xf at [23:18]; the +2 pattern
        // channel field for ADC2 is adc_ll.h:371 (adc_ll_digi_set_pattern_table).
        b.write32(ADC + 0x28, 0xf << 18).unwrap();
        // CTRL: SAR1_PATT_LEN=1 [17:14], SAR2_PATT_LEN=0 [21:18], WORK_MODE=1
        // (both units, pass SAR1 then SAR2) [3:2], START bit1 rising edge.
        b.write32(ADC, (1 << 14) | (1 << 2) | (1 << 1)).unwrap();
        let guest_parse = |w: u32| (w & 0xfff, (w >> 13) & 0xf, (w >> 17) & 1);
        let w0 = b.periph.adc.digi_next().expect("ADC1 ch0 conversion queued");
        let w1 = b.periph.adc.digi_next().expect("ADC1 ch1 conversion queued");
        let w2 = b.periph.adc.digi_next().expect("ADC2 ch1 conversion queued");
        assert_eq!(guest_parse(w0), (0x800, 0, 0), "ADC1 ch0 word {w0:#x} parses ch0/unit0");
        assert_eq!(guest_parse(w1), (0x400, 1, 0), "ADC1 ch1 word {w1:#x} parses ch1/unit0 (adc_types.h:218,221)");
        assert_eq!(guest_parse(w2), (0x600, 1, 1), "ADC2 ch1 word {w2:#x} parses ch1/unit1 at bit17");
        assert_eq!(b.periph.adc.digi_next(), None, "exactly the three programmed conversions");
    }

    /// Self-modifying code on the decoded blocks and their JIT (EX265, EX269): a block core 0
    /// has run (and compiled, where there is a JIT) must not run again once its bytes change,
    /// whether core 0 stores them through the uncached alias, core 1 stores them, or DMA writes
    /// them. `addi a0, zero, k; j .` at `T`, rewritten to another `k` each time.
    #[test]
    fn rewritten_code_runs_new_on_either_core_and_after_dma() {
        use riscv_rv32::{Core, Cpu};
        let addi = |k: u32| k << 20 | 10 << 7 | 0x13;                  // addi a0, zero, k
        let mut b = SocBus::new(0x20000, [0; 6], (3, 1));
        b.irq_dirty = false;   // the machine's interrupt refresh: a pending one ends every run at once
        let (t, p) = (L2MEM_LOW + 0x4_0100, L2MEM_LOW + 0x4_0000);
        for (k, w) in [addi(1), 0x0000_006f].iter().enumerate() { b.write32(t + 4 * k as u32, *w).unwrap(); }
        // lui t0, 0x8ff40 ; sw t1, 0x100(t0) ; j t (the store goes through the uncached alias)
        for (k, w) in [0x8ff4_02b7u32, 0x1062_a023, 0x0f80_006f].iter().enumerate() { b.write32(p + 4 * k as u32, *w).unwrap(); }
        let mut c0 = Cpu::new_esp32p4();
        let mut c1 = Cpu::new_esp32p4(); c1.hartid = 1;
        let run_t = |c: &mut Cpu, b: &mut SocBus| { b.cur_core = 0; c.pc = t; assert_eq!(c.run(b, 1000), (1000, None)); c.x[10] };
        assert_eq!(run_t(&mut c0, &mut b), 1);
        assert!(c0.blocks.builds > 0, "blocks ran");
        let jit = c0.code_cache_stats().unwrap().2 > 0;
        assert_eq!(jit, riscv_rv32::jit::AVAILABLE && std::env::var_os("RV32_JIT").is_none_or(|v| v != "0"), "the loop was compiled where there is a JIT");
        // core 0 rewrites its own code and jumps to it
        c0.x[6] = addi(2); c0.pc = p; c0.run(&mut b, 1000);
        assert_eq!((c0.x[10], c0.pc), (2, t + 4), "core 0's own store");
        // core 1 rewrites it
        b.cur_core = 1; c1.x[6] = addi(3); c1.pc = p; c1.run(&mut b, 3);
        assert_eq!(run_t(&mut c0, &mut b), 3, "core 1's store");
        // DMA rewrites it
        { use esp_periph::sdmmc::SdmmcMemory; DmaView { l2mem: &mut b.l2mem, psram: &mut b.psram, mmu: &b.mmu_psram, ver: &mut b.code_ver }.write(t, &addi(4).to_le_bytes()).unwrap(); }
        assert_eq!(run_t(&mut c0, &mut b), 4, "a DMA write");
        // the flash window: SPI1 programs the instruction's bits away (addi a0, zero, 1 -> 0)
        b.write_flash(0x1_0000, &[addi(1), 0x0000_006f].iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<_>>()).unwrap();
        b.mmu_flash[0] = MMU_FLASH_VALID | 1; b.invalidate_code();
        c0.pc = FLASH_LOW; c0.run(&mut b, 1000);
        assert_eq!(c0.x[10], 1);
        spi1_cmd(&mut b, 0x02, 0x1_0000, Some(addi(0)));
        b.irq_dirty = false;
        c0.pc = FLASH_LOW; c0.run(&mut b, 1000);
        assert_eq!(c0.x[10], 0, "a flash program");
        // PSRAM: its virtual page 0 remapped from physical page 1 to page 2, other code
        b.resize_psram(0x30000);
        for (page, k) in [(1usize, 5u32), (2, 6)] { b.psram[page << 16..][..8].copy_from_slice(&[addi(k), 0x0000_006f].iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<_>>()); }
        b.invalidate_code();
        for (page, k) in [(1, 5), (2, 6)] {
            b.write32(PSRAM_MSPI0 + SPI_MMU_ITEM_CONTENT, MMU_PSRAM_VALID | 1 << 10 | page).unwrap();
            c0.pc = PSRAM_LOW; c0.run(&mut b, 1000);
            assert_eq!(c0.x[10], k, "PSRAM page {page}");
        }
    }

    /// EX265/EX269 on the P4's hardware loops: a loop whose body is a block, inside an outer
    /// loop that gets hot, runs as the interpreter runs it (registers, counts, the loop state),
    /// cut anywhere by the budget.
    #[test]
    fn hardware_loops_run_on_blocks_as_on_the_interpreter() {
        use riscv_rv32::{Core, Cpu};
        // esp.lp.setupi 0, count 200, end = pc + 12 ; addi a0,a0,1 ; addi a1,a1,2 ; addi a2,a2,3 ;
        // addi a3,a3,1 ; j pc
        let prog = [0x0000_502bu32 | 200 << 20 | (12 >> 1) << 15, 0x0015_0513, 0x0025_8593, 0x0036_0613, 0x0016_8693, 0xfedf_f06f];
        let state = |c: &Cpu| (c.pc, c.x, c.insn_count, c.retired_count, c.hwlp_count, c.hwlp_state);
        let mut runs = Vec::new();
        for jit in [true, false] {
            let mut b = SocBus::new(0x1000, [0; 6], (3, 1));
            for (k, w) in prog.iter().enumerate() { b.write32(L2MEM_LOW + 0x100 + 4 * k as u32, *w).unwrap(); }
            b.irq_dirty = false;
            let mut c = Cpu::new_esp32p4_rev3(); c.pc = L2MEM_LOW + 0x100; c.set_hwlp_state(1); c.set_jit(jit);
            let mut trace = Vec::new();
            for budget in (0..400).map(|i| 1 + (i * 37) % 523) { c.run(&mut b, budget); trace.push(state(&c)); }
            assert_eq!(c.blocks.builds > 0, jit);
            runs.push((trace, c.code_cache_stats().unwrap().2));
        }
        assert_eq!(runs[0].0, runs[1].0);
        assert_eq!(runs[0].1 > 0, riscv_rv32::jit::AVAILABLE && std::env::var_os("RV32_JIT").is_none_or(|v| v != "0"), "the outer loop was compiled where there is a JIT");
    }

    #[test]
    fn byte_writes_merge_into_clic_control_words() {
        let mut b = SocBus::new(0x1000, [0; 6], (1, 0));
        let ctrl = 0x2080_1000 + 4 * 20;
        b.write8(ctrl + 1, 1).unwrap();                               // IE, as esprv_intc_int_enable writes it
        b.write8(ctrl + 3, 2 << 5).unwrap();                          // priority 2
        assert_eq!(b.read32(ctrl).unwrap(), 0x40c0_0100);
        assert_eq!(b.read8(ctrl + 3).unwrap(), 0x40);
    }

    /// A board opting into pin routes receives GP-SPI2 transfers through
    /// `spi_transfer_pins` with the decoded pads (matrix CLK/MOSI/MISO and a
    /// software-low manual CS); a board that does not opt in keeps the plain
    /// `spi_transfer` delivery unchanged.
    #[test]
    fn gp_spi2_delivers_through_spi_transfer_pins_when_the_board_opts_in() {
        use std::cell::{Cell, RefCell};
        use std::rc::Rc;
        type Seen = Rc<RefCell<Option<esp_soc::board::SpiPins>>>;
        struct Recording { gated: bool, pins: Seen, plain: Rc<Cell<usize>> }
        impl esp_soc::BoardModel for Recording {
            fn name(&self) -> &'static str { "recording" }
            fn uses_spi_pins(&self) -> bool { self.gated }
            fn spi_transfer(&mut self, _host: u8, _tx: &[u8], rx_len: usize) -> Vec<u8> { self.plain.set(self.plain.get() + 1); vec![0xa5; rx_len] }
            fn spi_transfer_pins(&mut self, _host: u8, pins: esp_soc::board::SpiPins, _tx: &[u8], rx_len: usize) -> Vec<u8> { *self.pins.borrow_mut() = Some(pins); vec![0x5a; rx_len] }
        }
        const SPI2: u32 = 0x500d_0000;
        fn setup(gated: bool) -> (SocBus, Seen, Rc<Cell<usize>>) {
            let pins = Rc::new(RefCell::new(None));
            let plain = Rc::new(Cell::new(0));
            let mut b = SocBus::new(0x1000, [0; 6], (1, 0));
            b.board = Box::new(Recording { gated, pins: pins.clone(), plain: plain.clone() });
            // CLK signal 53 -> pin 20, MOSI 55 -> pin 21 (GPIO function 1 pads).
            for (pin, signal) in [(20usize, 53u32), (21, 55)] {
                b.periph.io_mux.write(4 + 4 * pin as u32, 1 << 12 | 1 << 9);
                b.periph.gpio.g.func_out_sel[pin] = signal;
            }
            // MISO signal 54 <- pin 22.
            b.periph.io_mux.write(4 + 4 * 22, 1 << 12 | 1 << 9);
            b.periph.gpio.g.func_in_sel[54] = 22;
            // Manual CS: pin 10 a software output (reset OUT_SEL 256) enabled, driven low.
            b.periph.io_mux.write(4 + 4 * 10, 1 << 12 | 1 << 9);
            b.periph.gpio.g.enable |= 1 << 10;
            (b, pins, plain)
        }
        fn byte(b: &mut SocBus) -> u32 {
            b.write32(SPI2 + 0x10, (1 << 27) | (1 << 28)).unwrap();
            b.write32(SPI2 + 0x1c, 7).unwrap();
            b.write32(SPI2 + 0x98, 0xa5).unwrap();
            b.write32(SPI2, 1 << 24).unwrap();
            b.read32(SPI2 + 0x98).unwrap() & 0xff
        }
        let (mut b, pins, plain) = setup(true);
        assert_eq!(byte(&mut b), 0x5a, "the pins-variant reply lands in W0");
        let p = pins.borrow().expect("spi_transfer_pins ran");
        assert_eq!((p.sclk >> 20) & 1, 1, "CLK pin 20");
        assert_eq!((p.mosi >> 21) & 1, 1, "MOSI pin 21");
        assert_eq!(p.miso, Some(22), "MISO pin 22");
        assert_eq!((p.cs >> 10) & 1, 1, "manual CS pin 10 asserted low");
        assert_eq!(plain.get(), 0, "plain path untouched when gated");
        let (mut b, pins, plain) = setup(false);
        assert_eq!(byte(&mut b), 0xa5, "the plain reply lands in W0 unchanged");
        assert_eq!(plain.get(), 1);
        assert!(pins.borrow().is_none(), "no route decode without the opt-in");
    }
}
