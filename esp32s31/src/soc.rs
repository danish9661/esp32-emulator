//! ESP32-S31 as an `esp_soc::Soc`: dual-hart Machine path (same review surface as C3/C6/P4).
//!
//! Mask-ROM and Flash-MMU `--boot app` work on this path. Shared DeviceSet IP covers UART /
//! Systimer / USJ / TimerGroup(+local MWDT stages) / Efuse. GPIO pads and the interrupt matrix
//! stay local after map check (not shared `Gpio` / not `intmtx::Lines`); see `pads` /
//! `interrupts` / `periph` module notes for the irreducible remainder.

use crate::bus::{self, S31Bus};
use crate::interrupts;
use emu_core::{Bus, Fault};
use esp_periph::clic::CLIC_EXT_OFFSET;
use esp_periph::Misc;
use esp_soc::{BoardModel, CoreState, GpioState, NoBoard, Soc};
use riscv_rv32::Cpu;

/// Mask ROM reset / cold-boot vector (IDF v6.1 `SOC_IROM_MASK_LOW` for S31).
pub const RESET_VECTOR: u32 = bus::ROM_BASE;
/// Stack the ROM leaves the bootloader (IDF v6.1 `SOC_ROM_STACK_START`).
pub const ROM_STACK: u32 = 0x2f07_cfb0;
/// Default XTAL-rooted CPU rate before guest clock configuration (`Clocks::default`).
pub const CPU_HZ: u64 = crate::periph::CPU_HZ;

pub struct S31;
pub type Machine = esp_soc::Machine<S31>;

pub fn machine(mac: [u8; 6], flash_size: usize) -> Machine {
    let mut m = Machine::new(mac, SocBus::new(flash_size, mac));
    m.set_debug(&esp_soc::DebugFlags::from_env());
    m
}

/// The machine's time base: one cycle is one tick of `periph::CPU_HZ` (320 MHz), whatever CPU
/// clock the firmware selects. Timers, the board and the peripherals advance by emulated time, so a
/// firmware still in the 40 MHz ROM/bootloader clock runs faster than on silicon, not with a faster clock: its delays,
/// timeouts and FreeRTOS ticks keep their length.
const TIME_HZ: u64 = crate::periph::CPU_HZ;
/// Modem TSF timer latch request (bits 0-3); the latched value follows at +0xC/+0x10.
const TSF_LATCH: u32 = 0x2010_d814;
/// `SocBus::timed`: an LEDC duty change runs (`Ledc::running`).
const LEDC_RUNS: u8 = 1;
/// `SocBus::timed`: a TIMG T0/T1 counts (`TimgS31::counting`) or a TIMG
/// watchdog counts (`TimgS31::wdt_counting`, XTAL-fed in `advance_cpu`).
const TIMG_COUNTS: u8 = 2;
#[cfg(test)]
use crate::ledc::BASE as LEDC_BASE;

impl Soc for S31 {
    type Core = Cpu;
    type Bus = SocBus;
    const NAME: &'static str = "esp32s31";
    /// IDF v6.1 bootloader Kconfig default for this target family.
    const BOOTLOADER_OFFSET: usize = 0x2000;
    const ROM_ELF: &'static str = "esp32s31_rev0_rom.elf";
    const CPU_HZ: u64 = CPU_HZ;
    const CORES: usize = 2;
    /// Idle rounds are bounded by `next_deadline` (systimer/board/timed) and core wake
    /// timers in `idle_budget`; this cap additionally bounds how late a progress-based
    /// wakeup (GDMA/I2C completion, no deadline entry) can be presented: the chunk ends
    /// at the cap, so such an IRQ lands up to a cap late. 64 made every idle round pay a
    /// full device tick; the largest cap that keeps guest-visible timing bit-identical
    /// on the mosaico demo (esp_timer ms stamps) is measured in its evidence receipt.
    /// (P4 lane independently measured 512 safe — same cap, both chips.)
    const IDLE_CHUNK: u64 = 512;
    const ROM_BOOT_DEFAULT: bool = true;
    /// 12-byte (dst_start, dst_end, rom_src) entries, as reconstructed by `rom::image`.
    const ROM_DATA_TABLE: &'static [&'static str] = &["_data_table_start"];
    const ROM_DATA_TABLE_END: &'static [&'static str] = &["_data_table_end"];
    const ROM_DATA_TABLE_STRIDE: u32 = 12;

    fn new_core(i: usize) -> Cpu {
        let mut c = Cpu::new_esp32s31();
        c.hartid = i as u32;
        c.pc = RESET_VECTOR;
        c
    }

    fn reset_core(c: &mut Cpu, _i: usize) {
        Cpu::reset(c);
        c.pc = RESET_VECTOR;
        // Match the ROM stack the IDF hello path / load_mask_rom leave for core 0.
        c.x[2] = ROM_STACK;
    }

    fn reset_core_with_bus(c: &mut Cpu, bus: &mut SocBus, i: usize) {
        Self::reset_core(c, i);
        bus.inner.reset_hart(i);
        bus.irq_dirty = true;
        // the core's input is gone until the machine presents it again
        bus.presented = None;
    }

    fn boot_core(c: &mut Cpu, entry: u32) {
        Self::reset_core(c, 0);
        c.pc = entry;
        c.x[2] = ROM_STACK;
    }

    /// The VHCI guest transport (`ble.rs`): the shared virtual controller's
    /// function hooks, as on the C3.
    fn function_hooks(bus: &SocBus) -> &[u32] { &bus.inner.ble.hooks }
    fn function_hook(core: &mut Cpu, bus: &mut SocBus) -> bool { crate::ble::intercept(core, bus) }

    /// Each core's CLIC candidate in `clic_std` packing (`riscv_rv32::exec::CLIC_IRQ_*`).
    fn irqs(bus: &SocBus, out: &mut [Option<u32>]) {
        let irqs = bus.core_irqs();
        for (o, irq) in out.iter_mut().zip(irqs) { *o = irq; }
    }

    fn interrupt_taken(bus: &mut SocBus, core: usize, line: u32) {
        bus.inner.set_hart(core);
        bus.inner.interrupt_taken(line);
        bus.irq_dirty = true;
    }

    fn select_core(bus: &mut SocBus, core: usize) {
        bus.inner.set_hart(core);
        // Whatever the machine or the host did since the last dispatch may have moved a line.
        bus.dev_dirty = true;
    }

    fn core_state(bus: &SocBus, core: usize) -> CoreState {
        if bus.inner.cores.running(core) {
            CoreState::Running
        } else {
            CoreState::Reset
        }
    }

    fn peripheral_event(bus: &SocBus, cores: &mut [Cpu]) {
        // Deep sleep only (sleep.rs, as S3/C3/C6/C5): park the cores on the idle
        // path, so no HP instruction retires while asleep. Light sleep keeps the
        // poll loop `pmu_sleep_start` spins in on silicon.
        if bus.inner.sleep_mode == crate::sleep::SLEEP_DEEP {
            for core in cores { core.waiting = true; core.irq = None; }
        }
    }
}

/// Machine-facing bus: flash + Misc + cycle/IRQ bookkeeping around the existing `S31Bus`.
pub struct SocBus {
    pub inner: S31Bus,
    pub flash: Vec<u8>,
    pub misc: Misc,
    pub board: esp_soc::Board,
    pub cycles: u64,
    /// emulated nanoseconds the board has been advanced to, and the sub-nanosecond remainder
    board_ns: u64, board_ns_frac: u64,
    pub last_fault: Option<(u32, bool)>,
    pub irq_dirty: bool,
    /// The devices that run on emulated time only once firmware starts them, `LEDC_RUNS` and
    /// `TIMG_COUNTS`: `tick` and `next_deadline` test this once on every round, and visit only the
    /// devices whose bit is set. The bits follow each store to either block or to a TIMG clock word
    /// (`note_timed_write`), and `LEDC_RUNS` an advance that ends the last change (`advance_timed`).
    /// An idle IDF hello_world paid 5.6 % of its host instructions for asking the LEDC's 16
    /// channels on every round instead, and 3 % of its host time for reading the four TnCONFIG
    /// words; a counting timer that made the LEDC be asked each round cost esp-rtos firmware 3.4 %.
    timed: u8,
    pub gpio_events: Option<Vec<(u64, u8, bool)>>,
    pub debug: esp_soc::DebugFlags,
    pub reset_cause: u32,
    pub sw_reset: bool,
    pub mac: [u8; 6],
    /// Reconstructed mask-ROM image; ROM is not reset-volatile, so `reboot` reloads it.
    rom_image: Option<Vec<u8>>,
    /// Board-level inputs replayed after every chip reset (they model the PCB, not the SoC).
    pub board_inputs: Option<BoardInputs>,
    /// The pad levels last given to the board (`Pads::board_levels`).
    pin_levels: u64,
    /// Pins the GPIO matrix routes from an LEDC channel (`routed_signal` + `ledc_output`), kept
    /// at every pad write so an LEDC write re-evaluates only these.
    ledc_pins: u64,
    /// Pad input levels sampled at the last matrix-edge step (routed pins only), None until
    /// the first step establishes the baseline.
    sampled: Option<[u32; 2]>,
    /// Pins the GPIO matrix routes somewhere (FUNC_IN_SEL_CFG with its select bit), per bank:
    /// the only pins the per-tick edge sampler must resolve. Unrouted pins cannot reach a
    /// PCNT/RMT input, so their sampled bits stay at the previous word and replay no edges.
    in_mask: [u32; 2],
    /// A FUNC_IN_SEL_CFG write since the mask was built; the next sample rebuilds it (and
    /// rebaselines newly routed pins so routing replays no edge).
    in_mask_dirty: bool,
    /// Pins the GPIO matrix routes from an MCPWM generator (`mcpwm_pins` beside `ledc_pins`).
    mcpwm_pins: u64,
    /// Device state may differ from what the last interrupt refresh saw: set at every dispatch
    /// (`select_core`) and by every access that is not plain memory or that faults; cleared by a
    /// refresh. See `memory_written`.
    dev_dirty: bool,
    /// What the machine last presented to each core (`Soc::irqs` after `refresh_irq`), until a
    /// core reset drops it.
    presented: Option<[Option<u32>; 2]>,
    /// EX133 virtual-quanta deferral: armed by the machine across a multi-quantum run; a
    /// non-plain access then stops the executor in front of the instruction instead of
    /// executing at stale device time. `vq_violations` counts modelled accesses that still
    /// executed while armed (a missed instruction class), reported once.
    defer_mmio: bool,
    mmio_deferred: bool,
    vq_violations: u64,
}

/// Explicit board-level inputs needed to run an IDF v6.1 image from the mask ROM. None of
/// these are SoC reset values: they describe the attached flash part, the analog/regi2c
/// readback seeds a host must choose, the SPLL/BBPLL source rate, and the pad levels a
/// board presents. `devkit_w25q128` is one such documented choice, not silicon truth.
#[derive(Clone, Debug)]
pub struct BoardInputs {
    /// JEDEC ID (manufacturer, type, capacity) answered by the SPI NOR model.
    pub flash_id: [u8; 3],
    /// SFDP bytes returned by READ_SFDP (0x5a) from offset 0.
    pub sfdp: Vec<u8>,
    /// regi2c readback seeds: BIAS[2], PERIF glitch, DIG_REG[4], BOD. Host choices.
    pub bias: [u8; 2], pub perif_glitch: u8, pub dig_reg: [u8; 4], pub bod: u8,
    /// Rate fed to the MSPI SPLL/BBPLL consumer (Hz).
    pub bbpll_hz: u64,
    /// Level sampled for every GPIO that has no driver (`None` keeps them unresolved).
    pub idle_level: Option<bool>,
    /// Explicit per-pin input levels applied after `idle_level`.
    pub inputs: Vec<(usize, bool)>,
    /// In-package PSRAM behind the MSPI (0 = none).
    pub psram_bytes: usize,
    /// NOR status registers 1-2 at power-up (SR2 bit 1 = QE is non-volatile on GigaDevice/Winbond).
    pub flash_status: u16,
    /// eFuse read-register values (register offset, value) the board was programmed with at the
    /// factory, e.g. USER_DATA word 0 at 0x88 where a board records its revision. Empty = blank chip.
    pub efuse: Vec<(u32, u32)>,
    /// The PSRAM die's mode registers MR0,MR1,MR2,MR3,MR4,MR8 (`PsramController::attach_mode`);
    /// `None` leaves the die unattached, as IDF's flows tolerate.
    pub psram_mode: Option<[u8; 6]>,
}

impl BoardInputs {
    /// Winbond W25Q128JV (0xef4018) with its SFDP header, zero regi2c seeds, a 480 MHz
    /// SPLL input, idle-low pads and GPIO36 high. pmu_init.c reads GPIO36 as the flash
    /// LDO strap; high selects the internal flash supply path a 3.3 V devkit uses.
    pub fn devkit_w25q128() -> Self {
        let mut sfdp = vec![0x53, 0x46, 0x44, 0x50, 0x05, 0x01, 0x00, 0xff, 0x00, 0x05, 0x01, 0x10, 0x80, 0x00, 0x00, 0xff];
        sfdp.extend([0xff; 0x70]);
        Self { flash_id: [0xef, 0x40, 0x18], sfdp, bias: [0; 2], perif_glitch: 0, dig_reg: [0; 4], bod: 0,
            bbpll_hz: 480_000_000, idle_level: Some(false), inputs: vec![(36, true)], psram_bytes: 0, flash_status: 0, efuse: Vec::new(), psram_mode: None }
    }

    /// Winbond W25Q16 (0xef4015) — 2 MiB, matching the IDF hello_world image header
    /// (`flash_size = 2MB`). Prefer this for BoardInputs + Machine flash sizing so the
    /// image-header / modelled-flash mismatch warning does not fire.
    pub fn hello_w25q16() -> Self { Self::devkit_sized(2 << 20).expect("2 MiB is a W25Q part") }

    /// The devkit's inputs with the Winbond W25Q part of `bytes` capacity: W25Q80 (1 MiB) to
    /// W25Q128 (16 MiB), JEDEC 0xef40nn where nn = log2(bytes). `None` for any other size.
    pub fn devkit_sized(bytes: usize) -> Option<Self> {
        if !bytes.is_power_of_two() || !(1 << 20..=16 << 20).contains(&bytes) { return None; }
        let mut inputs = Self::devkit_w25q128();
        inputs.flash_id[2] = bytes.trailing_zeros() as u8;
        Some(inputs)
    }
    /// ESP-Mosaico CoreBoard: GigaDevice GD25Q128E (JEDEC 0xc84018, read from the board with
    /// esptool 5.6.0 `flash-id`), 16 MiB, and the ESP32-S31NRV16's 16 MiB in-package PSRAM. The
    /// SFDP header and the regi2c, SPLL and GPIO36 choices are the devkit's until the board's
    /// own are measured.
    pub fn mosaico_gd25q128() -> Self {
        // Read from the user's board (2026-11-11, esptool 5.6.0): flash status 0x0200 (QE set),
        // eFuse USER_DATA word 0 = 0x0102.
        // No GPIO36 strap: on the Mosaico GPIO36 is the CO5300's QSPI D1 (driven by GP-SPI2), and a
        // board driver on it would contend with the panel bus.
        Self { flash_id: [0xc8, 0x40, 0x18], psram_bytes: 16 << 20, flash_status: 0x0200, inputs: Vec::new(),
            efuse: vec![
                // USER_DATA (0x88) = 0x0102: board v1.2 as esp-mosaico-bsp reads it (onboard/esp_mosaico.c).
                (0x88, 0x0102),
                // RD_DIS (0x30 bits 0-6) bit 1: key block 5 (KEY1) is read-protected, and
                // KEY_PURPOSE_1 (0x38 bits 5-9) = 8, HMAC_UP. The factory app's
                // trial_provider_validate_hmac_efuse_key() requires both (HMAC key ID 1).
                (0x30, 1 << 1), (0x38, 8 << 5),
            ], ..Self::devkit_w25q128() }
    }
    /// ESP32-S31-Function-CoreBoard-1: 16 MiB NOR (the devkit's W25Q128 model) and the
    /// ESP32-S31's 16 MiB in-package AP Memory octal PSRAM, whose MR2 density code 5 is 16 MiB
    /// in the U-Boot SPL's decode (Espressif U-Boot integration/v2024.07-esp32s31
    /// board/espressif/esp32s31/spl_psram.c). The other mode bytes are the model's AP defaults.
    pub fn function_coreboard_1() -> Self {
        Self { psram_bytes: 16 << 20, psram_mode: Some([0x0c, 0x0d, 0xdd, 0x80, 0x20, 5]), ..Self::devkit_w25q128() }
    }
    pub fn apply(&self, b: &mut S31Bus, mac: [u8; 6]) -> Result<(), String> {
        let a = &mut b.analog; a.set_bias(self.bias); a.set_perif_glitch(self.perif_glitch); a.set_dig_reg(self.dig_reg); a.set_bod_register(self.bod);
        b.mspi.attach_flash(self.flash_id, self.flash_status).map_err(|e| format!("{e:?}"))?;
        b.mspi.attach_sfdp(0, &self.sfdp).map_err(|e| format!("{e:?}"))?;
        if let Some(level) = self.idle_level { for pin in 0..62 { let _ = b.pads.set_unresolved_sample(pin, Some(level)); } }
        for &(pin, level) in &self.inputs { b.pads.set_input(pin, Some(level)).map_err(|e| format!("{e:?}"))?; }
        b.mspi.set_bbpll_input(Some(self.bbpll_hz)).map_err(|e| format!("{e:?}"))?;
        if self.psram_bytes != 0 { b.set_psram_size(self.psram_bytes)?; }
        if let Some(mode) = self.psram_mode { b.psram_controller.attach_mode(mode).map_err(|e| format!("{e:?}"))?; }
        {
            // The shadow words start at RD_WR_DIS0 (0x2c): register `off` is word (off - 0x2c) / 4.
            // The image is loaded unconditionally: silicon always carries the factory MAC in
            // BLOCK1, and guests read it back through esp_efuse_mac_get_default (the 802.15.4
            // extended address derives from it — a zero MAC makes ESP-Zigbee-SDK v2 abort in
            // formation at nwk_address_update, nwk_formation.c:232). Board `efuse` words are
            // extra programmed bits on top of the blank development image, never a gate on it.
            let mut image = crate::efuse::ReadImage::blank_development();
            for &(off, value) in &self.efuse {
                let word = off.checked_sub(0x2c).map(|d| d as usize / 4).filter(|&w| w < image.words.len() && off % 4 == 0)
                    .ok_or_else(|| format!("eFuse register {off:#x} is not a read register"))?;
                image.words[word] |= value;
            }
            // BLOCK1 MAC (efuse_reg.h RD_MAC_SYS0/1, 0x50/0x54): bytes 2-5 big-endian, then bytes 0-1
            // and MAC_EXT ff:fe, as the C6 model and esp_efuse_mac_get_default read them. The address
            // is the run's (--mac), never the board's own.
            image.words[(0x50 - 0x2c) / 4] = u32::from_be_bytes([mac[2], mac[3], mac[4], mac[5]]);
            image.words[(0x54 - 0x2c) / 4] = u32::from(mac[0]) << 8 | u32::from(mac[1]) | 0xfffe << 16;
            b.periph.efuse.set_read_image(image)?;
        }
        Ok(())
    }
}

impl SocBus {
    /// The I2S controller that has sent the most frames (the Mosaico's speaker codec is on I2S0).
    fn audio_i2s(&self) -> &esp_periph::I2s { let i = &self.inner.i2s; if i[1].frames_out > i[0].frames_out { &i[1] } else { &i[0] } }
    pub fn new(flash_size: usize, mac: [u8; 6]) -> Self {
        let mut inner = S31Bus::new();
        // USB console peer so Machine can drain EP1 IN packets like a connected host.
        inner.periph.usb.attach_host(true);
        SocBus {
            inner,
            flash: vec![0xff; flash_size],
            misc: Misc::new(),
            board: Box::new(NoBoard),
            cycles: 0, board_ns: 0, board_ns_frac: 0,
            last_fault: None,
            irq_dirty: true,
            timed: 0,
            dev_dirty: true,
            presented: None,
            gpio_events: None,
            debug: Default::default(),
            // POWERON (reset_reasons.h); mirrors the POR latch in `Interrupts::default`.
            reset_cause: 1,
            sw_reset: false,
            mac,
            rom_image: None,
            board_inputs: None,
            pin_levels: !0,
            ledc_pins: 0,
            sampled: None,
            in_mask: [0; 2],
            in_mask_dirty: true,
            mcpwm_pins: 0,
            defer_mmio: false,
            mmio_deferred: false,
            vq_violations: 0,
        }
    }

    pub fn write_flash(&mut self, offset: usize, data: &[u8]) -> Result<(), String> {
        let target = self
            .flash
            .get_mut(offset..)
            .and_then(|tail| tail.get_mut(..data.len()))
            .ok_or("flash image too large")?;
        target.copy_from_slice(data);
        self.inner.invalidate_code();
        // SPI0 cache reads and SPI1 commands see the same NOR array.
        self.inner.cache.set_flash(&self.flash)
    }

    /// Load the real S31 mask ROM, reconstructing its ROM-side initializer payloads via
    /// `rom::image` (same result as `Machine::load_rom` after eh_frame skip + ROM snapshot).
    pub fn load_mask_rom(&mut self, bytes: &[u8]) -> Result<(), String> {
        let elf = esp_soc::elf::parse(bytes)?;
        if elf.entry != bus::ROM_BASE { return Err("S31 ROM reset entry must be 0x2f800000".into()); }
        let image = crate::rom::image(&elf)?;
        // The 20251218 mask ROM's SPI_init read-modify-writes SPI0 +0x24/+0x28 (legacy
        // MISO/MOSI length words, reserved in the v6.1 headers); keep them as plain storage.
        self.inner.mspi.enable_legacy_rom_lengths();
        self.inner.load(bus::ROM_BASE, &image, image.len())?;
        self.rom_image = Some(image);
        Ok(())
    }

    /// Install board inputs now and after every reset.
    /// The board's I2C devices: bus 0 on I2C0, bus 1 on I2C1.
    pub fn attach_board_devices(&mut self) {
        for (pin, level) in self.board.input_levels() { let _ = self.inner.pads.set_input(usize::from(pin), Some(level)); }
        for i in &mut self.inner.i2c { i.clear_devices(); }
        for (bus, address, device) in self.board.i2c_devices() {
            if let Some(i) = self.inner.i2c.get_mut(bus as usize) { i.attach(address, device); }
        }
    }
    pub fn set_board_inputs(&mut self, inputs: BoardInputs) -> Result<(), String> {
        inputs.apply(&mut self.inner, self.mac)?;
        self.board_inputs = Some(inputs);
        Ok(())
    }

    pub fn load_bytes(&mut self, addr: u32, data: &[u8]) -> Result<(), String> {
        // Debugger-only .eh_frame at vaddr 0 (Machine::load_rom); nothing reads it (P4 pattern).
        if addr == 0 {
            return Ok(());
        }
        // Keep a ROM snapshot for reboot() when Machine::load_rom writes the mask ROM window.
        if addr >= bus::ROM_BASE {
            let off = (addr - bus::ROM_BASE) as usize;
            let end = off
                .checked_add(data.len())
                .filter(|&e| e <= bus::ROM_SIZE)
                .ok_or_else(|| format!("load: ROM address {:#010x} out of range", addr))?;
            self.inner.mspi.enable_legacy_rom_lengths();
            let image = self.rom_image.get_or_insert_with(|| vec![0u8; bus::ROM_SIZE]);
            image[off..end].copy_from_slice(data);
        }
        self.inner.load(addr, data, data.len())
    }

    fn note_access_fault(&mut self, write: bool) {
        if let Some(f) = &self.inner.first_fault {
            self.last_fault = Some((f.address, write || f.write));
        }
    }

    /// After a store: pad level changes, then a finished GP-SPI2 transaction, to the board. Only
    /// GPIO stores and a started transfer do any work here.
    fn deliver_board_events(&mut self, address: u32) {
        if address >> 24 != 0x20 { return; }
        if address & !3 == TSF_LATCH { self.latch_tsf(); }
        if crate::pads::Pads::is_mmio(address) { self.deliver_pin_levels(); self.irq_dirty = true; }
        else if crate::ledc::group(address).is_some() && self.ledc_pins != 0 { self.deliver_ledc_levels(); }
        // MCPWM PCR clock words are unmodelled storage; sync the group clock
        // (RST_EN resets it first), and refresh routed generator pins after a
        // compare/action write.
        if let Some(n) = crate::counters::MCPWM_CTRL.iter().position(|&c| address & !3 == c) {
            let ctrl = self.inner.unmodelled.get(&(address & !3)).copied().unwrap_or(0);
            if ctrl & 2 != 0 { self.inner.mcpwm[n] = Default::default(); }
            self.inner.mcpwm[n].sync_clock(ctrl, self.inner.clocks.rc_fast_hz());
            self.deliver_pin_levels(); // the routed mask depends on the clock being on
        } else if crate::counters::MCPWM.iter().any(|&b| (b..b + 0x1000).contains(&address)) && self.mcpwm_pins != 0 {
            self.deliver_mcpwm_levels();
        }
        self.deliver_spi();
    }

    /// Physical routes of a GP-SPI transaction, decoded from the pads the way
    /// `esp_soc::pins::PinRoutes::spi_pins` does for the shared-pad chips (the S31 pads are a
    /// local model, so the decode runs over `Pads::routed_signal`/`drive` instead). Signals:
    /// SPI2_CK/Q/D/CS0..5 = 53/54/55/62..67 and SPI3_CK/Q/D/CS0/CS1/CS2 = 47/48/49/52/46/45
    /// (IDF master components/soc/esp32s31/include/soc/gpio_sig_map.h SPI2_*_PAD_OUT_IDX /
    /// SPI3_*_PAD_OUT_IDX; SPI3 has no CS3..5 signals, as on the S3). Native IO_MUX SPI
    /// functions are not decoded (no S31 native-pin table in-tree); matrix routes and
    /// software-GPIO chip selects cover the bridge-slave dispatch. MISO follows the same
    /// FUNC_IN_SEL_CFG word `counters::route_level` reads (SIG_IN_SEL bit 9, pin bits 7:0;
    /// an inverted route reports no pin, as `PinRoutes::input_pin` does).
    fn spi_pins(&self, host: u8) -> esp_soc::board::SpiPins {
        const NO_SIGNAL: u32 = u32::MAX;
        // CLK, MISO(Q), MOSI(D), CS0..5 matrix signals per host.
        let signals: [u32; 9] = if host == 2 { [53, 54, 55, 62, 63, 64, 65, 66, 67] } else { [47, 48, 49, 52, 46, 45, NO_SIGNAL, NO_SIGNAL, NO_SIGNAL] };
        let spi = if host == 2 { &self.inner.spi2 } else { &self.inner.spi3 };
        let user = spi.read(0x10);
        let mut pins = esp_soc::board::SpiPins::default();
        for pin in 0..62usize {
            if let Some((signal, _)) = self.inner.pads.routed_signal(pin) {
                if signal == signals[0] { pins.sclk |= 1 << pin; }
                if user & (1 << 31 | 1 << 30 | 1 << 27) != 0 && signal == signals[2] { pins.mosi |= 1 << pin; }
                for cs in 0..6 {
                    if signals[3 + cs] == signal && spi.read(0x20) & ((1 << cs) | (1 << (cs + 7))) == 0 { pins.cs |= 1 << pin; }
                }
            }
            // A software-output pin driving low is an asserted manual chip select.
            if self.inner.pads.drive(pin) == Ok(crate::pads::Drive::Low) { pins.cs |= 1 << pin; }
        }
        if user & (1 << 28) != 0 {
            let key = crate::pads::GPIO_BASE + 0x2f4 + 4 * signals[1];
            if let Some(&cfg) = self.inner.unmodelled.get(&key) {
                let pin = cfg & 0xff;
                if cfg & (1 << 9) != 0 && cfg & (1 << 8) == 0 && self.inner.pads.programmed_state(pin as usize).is_some() {
                    pins.miso = Some(pin as u8);
                }
            }
        }
        pins
    }

    /// GP-SPI2 and GP-SPI3 transactions: the DMA data phase first (when the channel runs), then the board.
    /// A board that opts into pin routes (the host bridge once a slave registers) receives the
    /// transaction through `spi_transfer_pins` with the routed pins, so its CS-keyed slaves can
    /// answer; every other board keeps the plain `spi_transfer` (FD) delivery unchanged.
    fn deliver_spi(&mut self) {
        if self.inner.spi2.dma_tx_pending.is_some() && self.inner.spi_dma_tx(2) { self.irq_dirty = true; }
        if self.inner.spi3.dma_tx_pending.is_some() && self.inner.spi_dma_tx(3) { self.irq_dirty = true; }
        if let Some(transfer) = self.inner.spi2.take_transfer() {
            // Pins routed unconditionally: a shared MOSI/MISO pad echoes the data phase.
            let pins = self.spi_pins(2);
            let rx = esp_soc::board::master_miso(&mut *self.board, 2, pins, &transfer.tx, transfer.data_len, transfer.rx_len);
            self.inner.spi2.finish_transfer(transfer, &rx);
            self.irq_dirty = true;
        }
        if let Some(transfer) = self.inner.spi3.take_transfer() {
            let pins = self.spi_pins(3);
            let rx = esp_soc::board::master_miso(&mut *self.board, 3, pins, &transfer.tx, transfer.data_len, transfer.rx_len);
            self.inner.spi3.finish_transfer(transfer, &rx);
            self.irq_dirty = true;
        }
        for host in [2u8, 3] {
            let spi = if host == 2 { &mut self.inner.spi2 } else { &mut self.inner.spi3 };
            if let Some(data) = spi.dma_rx.take() { self.spi_dma_rx(host, &data); }
        }
    }

    /// LCD_CAM i80 burst delivery (`lcdcam.rs`, mirroring the S3 `dma_lcd_i80_step`
    /// including its DMA topping on the AXI-GDMA trigger LCD0=0): emit each pending
    /// command byte once (DC=0, before any data byte of this step), top the FIFO
    /// from the trigger-0 OUT channel (`S31Bus::lcd_dma_top`), then clock FIFO
    /// bytes out as data (DC=1) via the board's `lcd_i80` hook at the panel
    /// cadence: bytes due from `lcd_acc` and the panel geometry leave in
    /// 512-byte batches, at most `due` per batch. Caller gates on the i80
    /// running state, so an idle LCD costs a couple of flag reads per tick.
    fn lcdcam_i80_step(&mut self, cycles: u64) {
        while self.inner.periph.lcdcam.lcd_cmd_sent < self.inner.periph.lcdcam.lcd_cmds.len() {
            let sent = self.inner.periph.lcdcam.lcd_cmd_sent;
            let byte = self.inner.periph.lcdcam.lcd_cmds[sent];
            self.inner.periph.lcdcam.lcd_cmd_sent += 1;
            self.board.lcd_i80(byte, false);
        }
        self.inner.periph.lcdcam.lcd_cmd_phase = false;
        let (ha, va, bpp, frame_cycles) = self.inner.periph.lcdcam.lcd_geometry();
        let frame_bytes = (ha * va * bpp) as usize;
        if frame_bytes == 0 {
            return;
        }
        self.inner.periph.lcdcam.lcd_acc += cycles;
        let due = (self.inner.periph.lcdcam.lcd_acc as u128 * frame_bytes as u128 / frame_cycles.max(1) as u128) as usize;
        if due < 512 {
            return;
        }
        self.inner.periph.lcdcam.lcd_acc = 0;
        // Top the FIFO up from DMA so that it holds `due` + lookahead bytes, as RGB.
        const FIFO_BYTES: usize = 17 * 2;
        let want = (due + FIFO_BYTES).saturating_sub(self.inner.periph.lcdcam.lcd_fifo.len());
        if self.inner.lcd_dma_top(want) { self.irq_dirty = true; }
        let n = due.min(self.inner.periph.lcdcam.lcd_fifo.len());
        for _ in 0..n {
            let b = self.inner.periph.lcdcam.lcd_fifo.pop_front().unwrap();
            self.board.lcd_i80(b, true);
        }
    }

    /// LCD_CAM RGB output (`lcdcam.rs`, mirroring the S3 RGB branch of
    /// `dma_lcd_step` including its trigger-0 DMA topping): top the FIFO up
    /// from DMA, consume `due` FIFO bytes at the panel cadence into the line
    /// buffer, publish each completed frame to the board via `lcd_frame`, and
    /// raise LCD_VSYNC (INT_RAW bit 0) per frame.
    fn lcdcam_rgb_step(&mut self, cycles: u64) {
        let (ha, va, bpp, frame_cycles) = self.inner.periph.lcdcam.lcd_geometry();
        let frame_bytes = (ha * va * bpp) as usize;
        if frame_bytes == 0 {
            return;
        }
        self.inner.periph.lcdcam.lcd_acc += cycles;
        let due = (self.inner.periph.lcdcam.lcd_acc as u128 * frame_bytes as u128 / frame_cycles.max(1) as u128) as usize;
        if due < 512 {
            return;
        }
        self.inner.periph.lcdcam.lcd_acc = 0;
        // Top the FIFO up from DMA so that it holds `due` + lookahead bytes, as i80.
        const FIFO_BYTES: usize = 17 * 2;
        let want = (due + FIFO_BYTES).saturating_sub(self.inner.periph.lcdcam.lcd_fifo.len());
        if self.inner.lcd_dma_top(want) { self.irq_dirty = true; }
        let n = due.min(self.inner.periph.lcdcam.lcd_fifo.len());
        for _ in 0..n {
            let b = self.inner.periph.lcdcam.lcd_fifo.pop_front().unwrap();
            self.inner.periph.lcdcam.lcd_line.push(b);
        }
        while self.inner.periph.lcdcam.lcd_line.len() >= frame_bytes {
            let frame = std::mem::take(&mut self.inner.periph.lcdcam.lcd_line);
            self.board.lcd_frame(ha, va, &frame[..frame_bytes]);
            if frame.len() > frame_bytes {
                self.inner.periph.lcdcam.lcd_line.extend_from_slice(&frame[frame_bytes..]);
            }
            self.inner.periph.lcdcam.lcd_frames += 1;
            self.inner.periph.lcdcam.int_raw |= 1; // LCD_VSYNC_INT
            self.irq_dirty = true;
        }
    }

    /// DVP camera delivery (`lcdcam.rs`, mirroring the S3 `dma_cam_step`):
    /// sensor VSYNC precedes capture, so the driver can arm GDMA during
    /// blanking. On each frame period (`frame_due`) the board's next frame is
    /// staged and CAM_VSYNC (INT_RAW bit 2) raised; while running, the staged
    /// frame scatters into the AXI-GDMA IN channel of trigger 0 (CAM0,
    /// gdma_channel.h:27,59) at the DVP cadence (5% blanking, then half a
    /// period of active pixels). Field semantics are the S3-identical S31
    /// positions: BIT_ORDER (CAM_CTRL bit 6, lcd_cam_reg.h:114-118),
    /// VS_EOF_EN (bit 8, :129-133), REC_DATA_BYTELEN[15:0] (CAM_CTRL1,
    /// :170-173, encoded length - 1), 2BYTE_EN (bit 24, :198-201) and
    /// VH_DE_MODE_EN (bit 28, :226-230, unsupported orderings drop the frame).
    /// Caller gates on `cam_clock_active`, so an idle camera costs one flag
    /// read per tick and the board is never queried while untouched.
    fn cam_step(&mut self, cycles: u64) {
        if !self.inner.periph.lcdcam.cam_clock_active() { return; }
        let before = self.inner.periph.lcdcam.acc;
        if self.inner.periph.lcdcam.frame_due(cycles) {
            if self.inner.periph.lcdcam.cam_ctrl & (1 << 8) != 0 {
                if let Some(ch) = self.inner.axi_dma.gdma.in_channel_for(0) {
                    if self.inner.camera_dma_in(ch, &[], None, true) { self.irq_dirty = true; }
                }
            }
            let mut frame = if self.inner.periph.lcdcam.cam_active() { self.board.camera_frame().map(|(_, _, f)| f) } else { None };
            // Sourced fallback (S3 precedent: a configured sensor with no host
            // picture still delivers frames, esp_soc::camera HostFrameSource):
            // an S31 board carries no SCCB sensor model and the v6.1 DVP guest
            // does no SCCB init, so without this the capture can never complete
            // a frame. Stage the deterministic synthetic frame sized to the
            // guest's armed IN descriptor chain; a board sensor frame, when
            // present, always wins above.
            if frame.is_none() && self.inner.periph.lcdcam.cam_active() {
                if let Some(ch) = self.inner.axi_dma.gdma.in_channel_for(0) {
                    if let Some(capacity) = self.inner.camera_in_capacity(ch) {
                        frame = Some(crate::lcdcam::LcdCam::synthetic_cam_frame(capacity));
                    }
                }
            }
            let cam = &mut self.inner.periph.lcdcam;
            cam.set_cam_frame(frame);
            cam.frame_dropped = false;
            if cam.cam_frame().is_some() {
                cam.int_raw |= 1 << 2; // CAM_VSYNC_INT
                cam.frames += 1;
                self.irq_dirty = true;
            }
            return;
        }
        if !self.inner.periph.lcdcam.running() { return; }
        let Some(frame) = self.inner.periph.lcdcam.cam_frame().cloned() else { return };
        let (cam_ctrl, cam_ctrl1, frame_cycles, frame_start, acc) = {
            let cam = &self.inner.periph.lcdcam;
            (cam.cam_ctrl, cam.cam_ctrl1, cam.frame_cycles, cam.frame_start, cam.acc)
        };
        // Approximate DVP: 5% blanking, then half a period of active pixels.
        let position = |phase: u64| ((phase.saturating_sub(frame_start.saturating_add(frame_cycles / 20)) as u128 * frame.len() as u128 * 2) / frame_cycles.max(1) as u128).min(frame.len() as u128) as usize;
        let end = position(acc);
        // `before` is monotonic in `acc` (frame_due only wraps on the early
        // return above), so start already cannot exceed end.
        let start = position(before).min(end);
        if start == end { return; }
        let ch = self.inner.axi_dma.gdma.in_channel_for(0);
        if cam_ctrl1 & ((1 << 24) | (1 << 28)) != 0 || ch.is_none() {
            let cam = &mut self.inner.periph.lcdcam;
            if !cam.frame_dropped { cam.dropped += 1; cam.frame_dropped = true; }
            return;
        }
        let eof = (cam_ctrl & (1 << 8) == 0).then_some((cam_ctrl1 & 0xffff) + 1);
        let reversed;
        let bytes = if cam_ctrl & (1 << 6) != 0 {
            reversed = frame[start..end].iter().map(|b| b.reverse_bits()).collect::<Vec<_>>();
            &reversed[..]
        } else { &frame[start..end] };
        if self.inner.camera_dma_in(ch.unwrap(), bytes, eof, false) { self.irq_dirty = true; }
    }

    /// MISO bytes of a DMA-receiving GP-SPI transfer into its AXI-GDMA IN channel (SPI2 trigger 1,
    /// SPI3 trigger 2), ended with SUC_EOF on the descriptor holding the last byte, as the SPI's
    /// RX EOF does.
    fn spi_dma_rx(&mut self, host: u8, data: &[u8]) {
        let trigger = u32::from(host - 1);
        let Some(ch) = self.inner.axi_dma.gdma.in_channel_for(trigger) else {
            let running: Vec<(usize, u32)> = (0..3).filter(|&i| self.inner.axi_dma.gdma.inp[i].running).map(|i| (i, self.inner.axi_dma.gdma.inp[i].peri_sel)).collect();
            eprintln!("[spi{host}] {} MISO bytes by DMA, but no AXI-GDMA IN channel on trigger {trigger} runs (running: {running:?})", data.len());
            return;
        };
        let mut channel = self.inner.axi_dma.gdma.inp[ch];
        let mut irq_changed = false;
        let _ = channel.receive(self, data, Some(data.len() as u32), false, |a| a >> 24 == 0x20, &mut irq_changed);
        self.inner.axi_dma.gdma.inp[ch] = channel;
        self.irq_dirty = true;
    }

    /// The level an LEDC channel puts on its GPIO-matrix output (LEDCn_LS_SIG_OUT_PAD_OUTm_IDX,
    /// 126-133 and 230-237; soc/esp32s31 ledc_reg.h): with SIG_OUT_EN (CONF0 bit 2) high while
    /// the duty in effect (DUTY_R, `ledc.rs`, integer part bits 24:4) is above zero and the
    /// channel's timer (CONF0 TIMER_SEL bits 1:0) neither paused (TIMERn_CONF bit 23) nor held
    /// in reset (bit 24), and the idle level (CONF0 bit 3) otherwise. The waveform itself is not
    /// modelled: a board sees PWM as on or off. None for other signals.
    fn ledc_output(&self, signal: u32) -> Option<bool> {
        let (group, channel) = match signal { 126..=133 => (0, signal - 126), 230..=237 => (1, signal - 230), _ => return None };
        let g = &self.inner.ledc.groups[group];
        let conf0 = g.read(channel * 0x14);
        let running = g.read(0xa0 + (conf0 & 3) * 8) & (3 << 23) == 0;
        Some(if conf0 & 1 << 2 != 0 && running { g.read(channel * 0x14 + 0x10) >> 4 & 0x1f_ffff != 0 } else { conf0 & 1 << 3 != 0 })
    }
    /// Host PWM snapshot for a matrix-routed MCPWM generator (the `pwm_output`
    /// bridge contract, as the C5/P4 serve it beside their LEDC): the shared
    /// model's generator snapshot (frequency, duty normalized to 65535 through
    /// the matrix invert) for the routed generator signal
    /// (gpio_sig_map.h PWMn_CH{m}_{A,B}_PAD_OUT_IDX, `counters::MCPWM_SIGNALS`).
    /// None unless the pin routes to a running generator the model can
    /// describe as a plain pulse.
    fn mcpwm_pwm_snapshot(&self, pin: u8) -> Option<(f64, u32)> {
        let (signal, invert) = self.inner.pads.routed_signal(pin as usize)?;
        let (inst, ch) = crate::counters::mcpwm_channel(signal)?;
        self.inner.mcpwm[inst].output(ch, invert)
    }

    /// Host PWM snapshot for a matrix-routed LEDC channel (the `pwm_output`
    /// bridge contract other chips serve): frequency from the channel's
    /// timer (source clock, divider, duty resolution as in `ledc.rs`
    /// `period_cycles`) and the in-effect duty normalized to 65535, through
    /// the matrix invert. None unless the pin routes to an LEDC channel with
    /// SIG_OUT_EN set on a running timer -- the same gate `ledc_output`
    /// applies to levels.
    fn ledc_pwm_snapshot(&self, pin: u8) -> Option<(f64, u32)> {
        let (signal, invert) = self.inner.pads.routed_signal(pin as usize)?;
        let (group, ch) = match signal { 126..=133 => (0, signal - 126), 230..=237 => (1, signal - 230), _ => return None };
        let g = &self.inner.ledc.groups[group];
        let conf0 = g.read(ch * 0x14);
        if conf0 & 1 << 2 == 0 { return None; }
        let tconf = g.read(0xa0 + (conf0 & 3) * 8);
        if tconf & (3 << 23) != 0 { return None; }
        let (res, div) = (tconf & 0x1f, u64::from((tconf >> 5) & 0x3_ffff));
        if res == 0 || div < 256 { return None; }
        let hz = self.ledc_source_hz()[group];
        if hz == 0 { return None; }
        let period = 1u64 << res;
        let full = period * 16;
        let duty_r = u64::from(g.read(ch * 0x14 + 0x10)).min(full);
        let mut duty = ((duty_r * 65535 + full / 2) / full) as u32;
        if invert { duty = 65535 - duty; }
        Some((hz as f64 * 256.0 / div as f64 / period as f64, duty))
    }

    /// The LEDC groups' source clocks (HP_SYS_CLKRST LEDC_CTRL0, register storage here).
    fn ledc_source_hz(&self) -> [u64; 2] {
        let ctrl = self.inner.unmodelled.get(&crate::ledc::CLK_CTRL).copied().unwrap_or(0);
        let rc = self.inner.clocks.rc_fast_hz();
        [crate::ledc::Ledc::source_hz(0, ctrl, rc), crate::ledc::Ledc::source_hz(1, ctrl, rc)]
    }
    /// Runs the LEDC duty changes (`advance_timed`, while `LEDC_RUNS`); the pins they drive follow,
    /// and an ended change may interrupt.
    fn advance_ledc(&mut self, cycles: u64) {
        let hz = self.ledc_source_hz();
        let before: [[u32; 8]; 2] = std::array::from_fn(|g| std::array::from_fn(|ch| self.inner.ledc.groups[g].read(ch as u32 * 0x14 + 0x10)));
        let mut ended = false;
        for g in 0..2 { ended |= self.inner.ledc.groups[g].advance(cycles, hz[g], TIME_HZ); }
        if ended { self.irq_dirty = true; }
        let moved = (0..2).any(|g| (0..8).any(|ch| self.inner.ledc.groups[g].read(ch as u32 * 0x14 + 0x10) != before[g][ch]));
        if moved && self.ledc_pins != 0 { self.deliver_ledc_levels(); }
    }

    /// After a store: a duty change starts only on one to the LEDC (CONF1.DUTY_START, any width),
    /// and TnCONFIG.EN changes only through a TIMG register or RST_EN in a TIMERGRPn_CTRL0.
    #[inline(always)]
    fn note_timed_write(&mut self, a: u32) {
        if crate::ledc::group(a).is_some() || matches!(a >> 12, 0x20580 | 0x20581) || matches!(a & !3, crate::periph::TIMG0_CLOCK | crate::periph::TIMG1_CLOCK) { self.renew_timed(); }
    }
    fn renew_timed(&mut self) {
        let ledc = if self.inner.ledc.running() { LEDC_RUNS } else { 0 };
        let timg = if self.inner.periph.timg.iter().any(|g| g.counting() || g.wdt_counting()) { TIMG_COUNTS } else { 0 };
        self.timed = ledc | timg;
    }
    /// The LEDC duty changes, then TIMG T0/T1 (GPTimer; esp-hal's alarm timers, esp-rtos's time
    /// driver), each timer from the clock its TIMERGRPn_CTRL0 selects. `tick` calls this only while
    /// one runs (`timed`; IDF apps leave the timers off), and out of line, so that the rounds of
    /// every other firmware pay one test for both. A timer's EN changes only on a store, so only
    /// the LEDC's bit is renewed here.
    #[inline(never)]
    fn advance_timed(&mut self, cycles: u64) {
        if self.timed & LEDC_RUNS != 0 {
            self.advance_ledc(cycles);
            if !self.inner.ledc.running() { self.timed &= !LEDC_RUNS; }
        }
        if self.timed & TIMG_COUNTS != 0 {
            let rc_fast_hz = self.inner.clocks.rc_fast_hz();
            for g in &mut self.inner.periph.timg { if g.advance_cpu(cycles, TIME_HZ, rc_fast_hz) { self.irq_dirty = true; } }
        }
    }
    /// CPU cycles to the next LEDC duty step (a change's end interrupt, or a pin's level) or the
    /// earliest armed T0/T1 alarm, at least 1 (`next_deadline`, only while `timed`).
    #[inline(never)]
    fn timed_deadline(&self) -> Option<u64> {
        let ledc = if self.timed & LEDC_RUNS != 0 {
            let hz = self.ledc_source_hz();
            (0..2).filter_map(|g| self.inner.ledc.groups[g].cycles_until_step(hz[g], TIME_HZ)).min()
        } else { None };
        let timg = if self.timed & TIMG_COUNTS != 0 {
            let rc_fast_hz = self.inner.clocks.rc_fast_hz();
            // Each group's earlier of its armed T0/T1 alarm and its watchdog
            // stage boundary, so an idle skip never jumps over a TWDT bite.
            self.inner.periph.timg.iter().filter_map(|g| {
                let (alarm, wdt) = (g.cycles_until_alarm(TIME_HZ, rc_fast_hz), g.cycles_until_wdt_stage(TIME_HZ));
                match (alarm, wdt) { (Some(a), Some(b)) => Some(a.min(b)), (a, b) => a.or(b) }.map(|c| c.max(1))
            }).min()
        } else { None };
        match (ledc, timg) { (Some(a), Some(b)) => Some(a.min(b)), (a, b) => a.or(b) }
    }

    /// The modem's TSF timers (802.11 timing synchronization, microseconds). The Wi-Fi library
    /// reads timer n (0-3) by setting bit n of 0x2010D814, reading the latched value from
    /// 0x2010D820 (low) and 0x2010D824 (high), then clearing the bit (`hal_get_tsf_time`). With the block as plain storage the latch never moved, so every
    /// caller waiting for time to pass spun on it (half the host time of a Wi-Fi session). A
    /// request bit latches emulated time; the four timers share one count (no per-timer offset or
    /// TSF adjustment is modelled).
    fn latch_tsf(&mut self) {
        let req = self.inner.unmodelled.get(&TSF_LATCH).copied().unwrap_or(0);
        if req & 0xf == 0 { return; }
        let us = self.now_us();
        self.inner.unmodelled.insert(TSF_LATCH + 0xc, us as u32);
        self.inner.unmodelled.insert(TSF_LATCH + 0x10, (us >> 32) as u32);
    }

    /// The FUNC_IN_SEL_CFG range (bus.rs's matrix_in trigger): a write there may have
    /// routed a pin, so the sample mask is rebuilt before the next sample.
    fn note_matrix_write(&mut self, address: u32) {
        if (crate::pads::GPIO_BASE + 0x2f4..crate::pads::GPIO_BASE + 0x2f4 + 4 * 256).contains(&(address & !3)) { self.in_mask_dirty = true; }
    }

    /// Rebuild the routed-pin mask from FUNC_IN_SEL_CFG (the `route_level` decode: select
    /// bit 9, pin in bits 7:0, constants 0x80/0xc0 are not pins). Pins newly routed are
    /// rebaselined to their current level in the previous sample, so connecting one does
    /// not replay its pre-existing level as an edge; pins unrouted keep their last bit but
    /// are no longer sampled or replayed.
    fn rebuild_in_mask(&mut self) {
        self.in_mask_dirty = false;
        let mut mask = [0u32; 2];
        for sig in 0..256u32 {
            let Some(&cfg) = self.inner.unmodelled.get(&(crate::pads::GPIO_BASE + 0x2f4 + 4 * sig)) else { continue };
            if cfg & (1 << 9) == 0 { continue; }
            let pin = cfg & 0xff;
            if pin < 62 { mask[(pin / 32) as usize] |= 1 << (pin % 32); }
        }
        let added = [mask[0] & !self.in_mask[0], mask[1] & !self.in_mask[1]];
        self.in_mask = mask;
        if added == [0; 2] { return; }
        if let Some(prev) = &mut self.sampled {
            for bank in 0..2 {
                let mut m = added[bank];
                while m != 0 {
                    let bit = m.trailing_zeros(); m &= m - 1;
                    if let Ok(v) = self.inner.pads.sample(bank * 32 + bit as usize) {
                        prev[bank] = (prev[bank] & !(1 << bit)) | ((v as u32) << bit);
                    }
                }
            }
        }
    }

    /// The routed pads' sampled input levels (both banks); unrouted pins keep their
    /// previous bits, and a bank whose routed pin cannot be sampled
    /// (contention/unresolved) keeps its previous word, so it yields no edges this step.
    fn sampled_words(&mut self) -> [u32; 2] {
        if self.in_mask_dirty { self.rebuild_in_mask(); }
        let prev = self.sampled.unwrap_or([0; 2]);
        let mut out = prev;
        for bank in 0..2 {
            let mut word = prev[bank] & !self.in_mask[bank];
            let mut m = self.in_mask[bank];
            let mut ok = true;
            while m != 0 {
                let bit = m.trailing_zeros(); m &= m - 1;
                match self.inner.pads.sample(bank * 32 + bit as usize) {
                    Ok(true) => word |= 1 << bit,
                    Ok(false) => {}
                    Err(_) => { ok = false; break; }
                }
            }
            if ok { out[bank] = word; }
        }
        out
    }
    /// Replay pad-input changes since the last tick into the PCNT matrix
    /// inputs, in pin order, each edge seeing the other pins as of its replay
    /// point (the C6 matrix drain's contract, at tick granularity).
    fn matrix_edges_step(&mut self) {
        let now = self.sampled_words();
        let Some(prev) = self.sampled else { self.sampled = Some(now); return };
        let mut at = prev;
        for bank in 0..2 {
            let mut m = self.in_mask[bank] & (prev[bank] ^ now[bank]);
            while m != 0 {
                let bit = m.trailing_zeros(); m &= m - 1;
                let mask = 1u32 << bit;
                at[bank] = (at[bank] & !mask) | (now[bank] & mask);
                if self.inner.pcnt_edge((bank * 32 + bit as usize) as u8, now[bank] & mask != 0, self.cycles, &at) { self.irq_dirty = true; }
            }
        }
        self.sampled = Some(now);
    }
    /// The level an MCPWM generator puts on its matrix output, in the S31
    /// LEDC convention (soc.rs `ledc_output`): a shared-model duty (counters
    /// `output`) above zero reads high, zero reads low; the waveform itself is
    /// not modelled. None for other signals.
    fn mcpwm_output(&self, signal: u32, invert: bool) -> Option<bool> {
        let (inst, ch) = crate::counters::mcpwm_channel(signal)?;
        self.inner.mcpwm[inst].output(ch, invert).map(|(_, duty)| duty > 0)
    }
    fn mcpwm_levels(&self, mut levels: u64) -> u64 {
        let mut pins = self.mcpwm_pins;
        while pins != 0 {
            let pin = pins.trailing_zeros() as usize; pins &= pins - 1;
            let Some((signal, invert)) = self.inner.pads.routed_signal(pin) else { continue };
            let Some(level) = self.mcpwm_output(signal, invert) else { continue };
            if level { levels |= 1 << pin; } else { levels &= !(1u64 << pin); }
        }
        levels
    }
    /// After an MCPWM write or tick: only the MCPWM-routed pins can change.
    fn deliver_mcpwm_levels(&mut self) { self.apply_pin_levels(self.mcpwm_levels(self.ledc_levels(self.pin_levels))); }
    /// Every routed pin of a completed RMT transmitter receives its frame
    /// (mirrored strips), through the matrix output invert when set.
    fn deliver_rmt_frames(&mut self) {
        for (ch, bits) in std::mem::take(&mut self.inner.rmt.done) {
            for pin in 0..62usize {
                let Some((signal, invert)) = self.inner.pads.routed_signal(pin) else { continue };
                if signal != crate::counters::RMT_SIG0 + ch as u32 { continue; }
                if invert {
                    let flipped: Vec<bool> = bits.iter().map(|b| !b).collect();
                    self.board.rmt_frame(pin as u8, &flipped);
                } else {
                    self.board.rmt_frame(pin as u8, &bits);
                }
            }
        }
        self.irq_dirty = true;
    }
    fn deliver_pin_levels(&mut self) {
        let levels = self.inner.pads.board_levels(self.board.pull_downs());
        self.ledc_pins = (0..62).filter(|&p| self.inner.pads.routed_signal(p).is_some_and(|(s, _)| self.ledc_output(s).is_some())).fold(0, |m, p| m | 1 << p);
        self.mcpwm_pins = (0..62).filter(|&p| self.inner.pads.routed_signal(p).is_some_and(|(s, inv)| self.mcpwm_output(s, inv).is_some())).fold(0, |m, p| m | 1 << p);
        self.apply_pin_levels(self.mcpwm_levels(self.ledc_levels(levels)));
    }
    /// After an LEDC write: only the LEDC-routed pins can change (`ledc_pins`).
    fn deliver_ledc_levels(&mut self) { self.apply_pin_levels(self.ledc_levels(self.pin_levels)); }
    /// `levels` with each LEDC-routed pin set to its channel's output, through the matrix's
    /// output invert (FUNC_OUT_SEL_CFG bit 9).
    fn ledc_levels(&self, mut levels: u64) -> u64 {
        let mut pins = self.ledc_pins;
        while pins != 0 {
            let pin = pins.trailing_zeros() as usize; pins &= pins - 1;
            let Some((signal, invert)) = self.inner.pads.routed_signal(pin) else { continue };
            let Some(level) = self.ledc_output(signal) else { continue };
            if level ^ invert { levels |= 1 << pin; } else { levels &= !(1u64 << pin); }
        }
        levels
    }
    fn apply_pin_levels(&mut self, levels: u64) {
        let diff = levels ^ self.pin_levels;
        if diff == 0 { return; }
        self.pin_levels = levels;
        let changes: Vec<(u8, bool)> = (0..64u8).filter(|&p| diff >> p & 1 != 0).map(|p| (p, levels >> p & 1 != 0)).collect();
        if let Some(ev) = &mut self.gpio_events { for &(pin, level) in &changes { ev.push((self.cycles, pin, level)); } }
        self.board.gpio_changes(&changes);
    }

    /// Emulated microseconds, on the run's time base (`cycles` at `periph::CPU_HZ`).
    fn now_us(&self) -> u64 { self.cycles / (crate::periph::CPU_HZ / 1_000_000) }
    /// The WiFi MAC's queued transmissions, then the virtual air and the network (`wifi.rs`).
    fn wifi_step(&mut self) {
        let now_us = self.now_us();
        if !self.inner.wifi_mac.tx_pending.is_empty() {
            let frames = self.debug.has("wifi-frames");
            self.inner.wifi_tx_step(now_us, frames);
            self.irq_dirty = true;
        }
        if self.inner.wifi_mac.link.on_air() {
            if self.inner.wifi_air_step(now_us) { self.irq_dirty = true; }
            self.inner.wifi_mac.link.net_step(now_us);
        }
    }

    /// Each core's CLIC candidate in `clic_std` packing (`riscv_rv32::exec::CLIC_IRQ_*`):
    /// the best M-mode interrupt, else the best S-mode one (`CLIC_IRQ_SMODE`).
    fn core_irqs(&self) -> [Option<u32>; 2] {
        std::array::from_fn(|core| {
            if !self.inner.cores.clic_on(core) { return None; }
            interrupts::pack(&self.inner.interrupts.clic[core])
        })
    }

    /// After a store to plain memory (SRAM, LP RAM, the cache windows). It used to set
    /// `irq_dirty` like any store, which ended every dispatch at every store so the machine could
    /// refresh the interrupt lines (about a third of a Mosaico run). A memory store changes no
    /// device, so the refresh the machine would make now sees what the last one saw unless some
    /// device access, the host or the machine moved something since (`dev_dirty`); then it is
    /// made here, from the same state, and the dispatch ends only if what the machine would
    /// present differs from what it presented. Unchanged, its present is a no-op.
    #[inline]
    fn memory_written(&mut self) {
        if !self.dev_dirty { return; }
        self.refresh_clic_inputs();
        self.dev_dirty = false;
        if self.presented != Some(self.core_irqs()) { self.irq_dirty = true; }
    }

    /// Plain memory, which no device sees on a CPU access (`memory_written`).
    #[inline(always)]
    fn plain_memory(address: u32) -> bool {
        address >> 24 != 0x20 && (bus::S31Bus::is_ram_or_rom(address) || crate::cache::Cache::is_memory(address))
    }

    /// EX133 backstop: a modelled access executing while deferral is armed saw stale device
    /// time. The executor stops in front of every load/store class, so this fires only on a
    /// missed class; counted and reported once.
    #[inline]
    fn vq_backstop(&mut self, addr: u32) {
        if self.defer_mmio {
            self.vq_violations += 1;
            if self.vq_violations == 1 { eprintln!("[emu] EX133: undeferred device access at {addr:#x}, pc {:#x}", self.misc.cur_pc); }
        }
    }

    fn refresh_clic_inputs(&mut self) {
        let irq = self.inner.peripheral_irqs();
        // Threshold 0: `clic_std` CPUs apply `mintthresh` themselves (same as P4 rev ≥ 3).
        self.inner.interrupts.refresh_inputs(irq);
    }

    fn poll_chip_reset(&mut self) {
        // Latch the reset *cause* the ROM reads from HPCORE0_RESET_CAUSE before the
        // Machine consumes `sw_reset`. Soft reboot (esp_restart → esp_cpu_reset →
        // LP_AONCLKRST_HPCOREn_SW_RESET) must report RESET_REASON_CPU_SW (0x0c),
        // matching silicon — not POWERON.
        if self.inner.deep_wake {
            self.inner.deep_wake = false;
            self.reset_cause = 5; // RESET_REASON_CORE_DEEP_SLEEP (sleep.rs)
            self.sw_reset = true;
        } else if self.inner.reset.request.is_some() {
            self.reset_cause = esp_periph::RST_SW_CPU;
            self.sw_reset = true;
        } else if self.inner.power.reset_request.is_some() {
            self.reset_cause = 0x0f; // RESET_REASON_SYS_BROWN_OUT
            self.sw_reset = true;
        } else if self.inner.rtc_wdt.reset_request.is_some() {
            self.reset_cause = esp_periph::RST_RTCWDT_SYS;
            self.sw_reset = true;
        } else if self.inner.periph.timg.iter().any(|t| t.wdt.reset.is_some()) {
            self.reset_cause = 0x07; // RESET_REASON_CORE_MWDT0
            self.sw_reset = true;
        }
        for (core, reset) in self.inner.cores.take_resets().into_iter().enumerate() {
            if reset {
                // Core-local lockup / exception reset: keep chip up, report Lockup.
                self.reset_cause = 0x1a; // RESET_REASON_CPU_LOCKUP
                self.inner.reset_hart(core);
                self.irq_dirty = true;
            }
        }
    }

}

impl esp_soc::SocBus for SocBus {
    fn pwm_output(&self, pin: u8) -> Option<(f64, u32)> { self.ledc_pwm_snapshot(pin).or_else(|| self.mcpwm_pwm_snapshot(pin)) }

    fn i2s_input(&mut self, port: usize) -> Option<&mut esp_periph::i2s::PcmInput> { self.inner.i2s.get_mut(port).map(|i| i.rx_input()) }
    fn cycles(&self) -> u64 {
        self.cycles
    }

    fn next_deadline(&self) -> Option<u64> {
        // Convert SYSTIMER ticks-until-IRQ into CPU cycles so Machine idle_advance
        // can skip FreeRTOS vTaskDelay (hello_world's 10 s countdown) instead of
        // burning one cycle per idle round when next_deadline is None.
        let stalled = self.inner.cores.stalled();
        let hz = TIME_HZ;
        // The board's next input edge (the Mosaico's TE), in emulated nanoseconds.
        let board = self.board.next_deadline().map(|ns| {
            let dt = u128::from(ns.saturating_sub(self.board_ns)) * u128::from(hz);
            (dt.div_ceil(1_000_000_000).min(u128::from(u64::MAX)) as u64).max(1)
        });
        // The next LEDC duty step (a change's end interrupt, or a pin's level) or TIMG T0/T1 alarm
        // (esp-rtos sleeps in `wfi` until it, with SYSTIMER idle). Unconditional: the timed bits
        // follow stores, but a timer keeps counting (and its alarm keeps waking the guest) also
        // when its enable store preceded the last renewal; an idle skip must stop at that alarm
        // exactly, or the guest's timers read late by up to a chunk.
        let timed = self.timed_deadline();
        let board = match (board, timed) { (Some(a), Some(b)) => Some(a.min(b)), (a, b) => a.or(b) };
        let Some(ticks) = self.inner.periph.systimer.ticks_until_irq(stalled) else { return board };
        if ticks == 0 { return Some(1); }
        let source = if self.inner.periph.systimer.source_rc_fast() {
            self.inner.clocks.rc_fast_hz().max(1)
        } else {
            40_000_000
        };
        // Inverse of Systimer::advance_cpu: ticks ≈ cycles * source * 2 / (cpu_hz * 5)
        // => cycles ≈ ticks * cpu_hz * 5 / (source * 2), ceil.
        let cycles = match ticks.checked_mul(hz * 5) {
            Some(num) => u128::from(num.div_ceil(source * 2)),
            None => (u128::from(ticks) * u128::from(hz) * 5).div_ceil(u128::from(source) * 2),
        };
        let timer = cycles.min(u128::from(u64::MAX)).max(1) as u64;
        Some(board.map_or(timer, |b| b.min(timer)))
    }

    /// EX283: skip idle time to `next_deadline` when every active device on S31 is bounded.
    fn idle_skip_limit(&self) -> u64 {
        let s = &self.inner;
        let air = s.wifi_mac.link.on_air();
        if (air && s.wifi_mac.link.host_may_answer())
            || s.i2c.iter().any(|i| i.is_active())
            || s.adc.timer_on()
            || s.adc.digi_fifo_len() != 0
            || s.dac.timer_running()
            || s.spi2.dma_tx_pending.is_some()
            || s.spi3.dma_tx_pending.is_some()
            || s.i2s.iter().any(|i| i.rx_running() || i.tx_running())
            || s.mcpwm.iter().any(|m| m.clock_on())
            || s.rmt.is_running()
            || s.rmt.rx_active()
            || s.usb_otg.pending()
            || s.sleep_mode != 0
            || s.emac.clock_on() && s.emac.active()
            || s.periph.etm.any_enabled()
            || s.matrix_in
            || (s.lp_cpu.is_some() && !s.lp_asleep)
            || (s.power.policy.lp_wakeup_en() & 1 != 0 && s.power.policy.lp_int_raw() & (1 << 31) != 0)
        {
            return 0;
        }
        let mut limit = u64::from(u32::MAX >> 1);
        if air {
            limit = limit.min(s.wifi_mac.link.quiet_until().saturating_mul(TIME_HZ / 1_000_000).saturating_sub(self.cycles));
        }
        if let Some(due) = s.periph.usb.usj.sof_due() {
            limit = limit.min(due);
        }
        esp_periph::whole_chunks_before(limit, <crate::soc::S31 as Soc>::IDLE_CHUNK)
    }

    fn irq_dirty(&mut self) -> &mut bool {
        &mut self.irq_dirty
    }
    // EX133 virtual quanta: the RISC-V executor stops in front of a non-plain access
    // while armed (exec::defer_stop), so a core runs across quanta at exact device time.
    fn can_defer(&self) -> bool { true }
    fn set_defer(&mut self, on: bool) { self.defer_mmio = on; self.mmio_deferred = false; }
    fn take_deferred(&mut self) -> bool { std::mem::take(&mut self.mmio_deferred) }
    fn set_net_tap(&mut self, tap: esp_soc::netcap::NetTap) -> Result<(), String> {
        self.inner.wifi_mac.link.set_tap(tap);
        Ok(())
    }
    fn set_ethernet_relay(&mut self, enabled: bool) -> Result<(), String> {
        self.inner.wifi_mac.link.set_relay(enabled);
        self.inner.emac.relay = enabled;
        Ok(())
    }
    fn take_ethernet_frames(&mut self) -> Vec<Vec<u8>> {
        // One host seam for both relay sources, as on classic: Wi-Fi station
        // frames, plus GMAC TX frames (`eth.rs`).
        let mut frames = self.inner.wifi_mac.link.take_relay_frames();
        frames.extend(self.inner.emac.take_tx());
        frames
    }
    fn receive_ethernet_frame(&mut self, frame: &[u8]) -> Result<(), String> {
        // A running GMAC RX DMA takes the frame itself; otherwise the Wi-Fi relay
        // path keeps its existing behaviour and errors.
        if self.inner.emac.rx_armed_pub() {
            if self.inner.emac.push_rx(frame) {
                return Ok(());
            }
            return Err("Ethernet receive queue full or frame outside 14..=1518 bytes".into());
        }
        self.inner.wifi_mac.link.receive_relay_frame(frame)
    }
    fn add_wifi_ap(&mut self, cfg: esp_soc::wifi::ApConfig) -> Result<(), String> {
        self.inner.wifi_mac.link.add_ap(cfg, &self.debug)
    }
    fn attach_wifi(&mut self, cfg: esp_soc::wifi::ApConfig, nat: Option<esp_soc::nat::Nat>) -> Result<(), String> {
        self.inner.wifi_mac.link.attach_new(cfg, nat, &self.debug);
        Ok(())
    }
    fn set_wifi_csi_replay(&mut self, records: Vec<esp_soc::wifi::csi::CsiRecord>, loop_: bool) -> Result<(), String> {
        self.inner.wifi_mac.link.set_csi_replay(records, loop_);
        Ok(())
    }
    fn attach_wifi_station(&mut self, cfg: esp_soc::wifi::sta::StaConfig) -> Result<(), String> {
        let log = self.debug.has("wifi-frames");
        self.inner.wifi_mac.link.attach_station(esp_soc::wifi::sta::VirtualSta::new(cfg, log))
    }
    fn set_wifi_radius(&mut self, enabled: bool) -> Result<(), String> {
        self.inner.wifi_mac.link.set_radius_enabled(enabled)
    }
    fn take_wifi_radius_packets(&mut self) -> Vec<Vec<u8>> {
        self.inner.wifi_mac.link.take_radius_packets()
    }
    fn receive_wifi_radius_packet(&mut self, packet: &[u8]) -> Result<(), String> {
        self.inner.wifi_mac.link.receive_radius_packet(packet)
    }
    fn deliver_wifi_radius_pmk(&mut self, pmk: &[u8; 32]) -> Result<(), String> {
        self.inner.wifi_mac.link.deliver_radius_pmk(pmk)
    }
    fn set_wifi_radius_client(&mut self, client: esp_soc::wifi::radius::RadiusClient) -> Result<(), String> {
        self.inner.wifi_mac.link.set_radius_client(Some(client))
    }
    fn attach_nat(&mut self, nat: Option<esp_soc::nat::Nat>, local_ntp: bool) -> Result<(), String> { self.inner.wifi_mac.link.set_nat(nat, local_ntp) }
    // ESP-NOW rides the same StationLink queues as the classic ESP32's
    // (`esp32/src/soc.rs`): action frames the guest sends land in
    // `espnow_tx`, host frames queue into `espnow_rx` for the RX ring.
    fn take_espnow_frames(&mut self) -> Vec<Vec<u8>> { self.inner.wifi_mac.link.take_espnow_frames() }
    fn receive_espnow_frame(&mut self, frame: &[u8]) -> Result<(), String> {
        self.inner.wifi_mac.link.receive_espnow_frame(frame)
    }
    fn set_phy_link(&mut self, up: bool) -> Result<(), String> {
        self.inner.emac.set_phy_link(up);
        Ok(())
    }
    // Bluetooth host side, by way of the shared virtual controller (`ble.rs`):
    // the sourced VHCI packet seam, mounted like the C3's.
    fn enable_ble(&mut self, elf: &esp_soc::elf::Elf) -> Result<(), String> {
        self.inner.ble.enable(&elf.by_name, elf.symbol_sizes.get("esp_bt_controller_init").copied().unwrap_or(0), &<Self as esp_soc::ble::vhci::VhciBus>::abi())
    }
    fn ble_enabled(&self) -> bool { !self.inner.ble.hooks.is_empty() }
    fn ble_pending_commands(&self) -> usize { self.inner.ble.session.pending_commands() }
    fn ble_command(&mut self, command: &str) -> Result<(), String> { self.inner.ble.command(command, self.cycles, CPU_HZ) }
    fn ble_keep_log(&mut self) { self.inner.ble.lines.keep(); }
    fn ble_log_take(&mut self) -> Option<String> { self.inner.ble.lines.take() }
    fn ble_att_claim(&mut self) { self.inner.ble.session.claim_att(); }
    fn ble_att_deliver(&mut self, deliver: &mut dyn FnMut(&esp_soc::ble::peer::AttEvent) -> bool) { self.inner.ble.session.deliver_att(deliver) }
    fn ble_nearby(&mut self, list: Vec<esp_soc::ble::peer::Nearby>) -> Result<(), String> { self.inner.ble.set_nearby(list, self.cycles, CPU_HZ) }
    fn ble_hci_forward(&mut self, enabled: bool) -> Result<(), String> {
        if self.inner.ble.hooks.is_empty() { return Err("BLE HCI forwarding requires the virtual BLE controller and the application ELF".into()); }
        if enabled { self.inner.ble.session.forward_hci(); } else { self.inner.ble.session.stop_forwarding(); }
        Ok(())
    }
    fn ble_hci_forward_mode(&mut self, mode: u32) -> Result<(), String> {
        if self.inner.ble.hooks.is_empty() { return Err("BLE HCI forwarding requires the virtual BLE controller and the application ELF".into()); }
        match mode {
            0 => self.inner.ble.session.stop_forwarding(),
            1 | 2 => self.inner.ble.session.forward_hci_mode(mode - 1),
            _ => return Err(format!("BLE HCI forwarding mode {mode} is not supported")),
        }
        Ok(())
    }
    fn ble_hci_forwarding(&self) -> bool { self.inner.ble.session.is_forwarding() }
    fn ble_hci_take(&mut self) -> Vec<Vec<u8>> { self.inner.ble.session.take_hci() }
    fn ble_hci_rx_push(&mut self, packet: &[u8]) -> Result<(), String> { self.inner.ble.session.push_hci(packet) }
    fn ble_hci_rx_fragments(&self) -> u64 { self.inner.ble.session.hci_rx_fragments() }
    /// The host on the other end of the high-speed USB-OTG port (DR_REG_USB_OTGHS_BASE).
    fn attach_usb_host(&mut self, timing: esp_periph::usb_otg::UsbTiming) -> Result<(), String> {
        let now = self.cycles;
        let mut link = esp_periph::usb_otg::UsbLink::new(timing, crate::periph::CPU_HZ, now);
        link.log = self.inner.usb_otg.logging();
        self.inner.usb_otg.attach(now, link);
        self.irq_dirty = true;
        Ok(())
    }
    fn usb_link(&mut self) -> Option<&mut esp_periph::usb_otg::UsbLink> { self.inner.usb_otg.link.as_deref_mut() }
    /// The downstream device function on the DWC2 host port: delegates to the inherent
    /// `S31Bus::set_usb_host_peer` on the mounted DWC2.
    fn set_usb_host_peer(&mut self, peer: Box<dyn esp_periph::usb_otg::UsbHostPeer>, speed: esp_periph::usb_otg::Speed) -> Result<(), String> {
        self.inner.set_usb_host_peer(peer, speed);
        self.irq_dirty = true;
        Ok(())
    }
    /// The S31's one DWC2 is the high-speed instance (`Dwc2Config::esp32p4_hs`).
    fn usb_host_ports(&self) -> &'static [esp_soc::UsbHostPortInfo] {
        &[esp_soc::UsbHostPortInfo { index: 0, high_speed: true }]
    }
    /// The card goes in slot 0's socket (IOMUX pads, `SOC_SDMMC_USE_IOMUX`;
    /// `SdmmcS31::attach`). The bus runs untimed — the S31 SDMMC clock rate is
    /// not decoded (`sdmmc.rs` header) — so `--sd-timing` is refused, as on the S3.
    fn attach_sd_card(&mut self, image: Box<dyn esp_periph::sdmmc::SdStore>, config: esp_periph::sdmmc::SdCardConfig) -> Result<String, String> {
        if config.timed_bus { return Err("a timed SD bus needs the SDMMC clock tree, which the ESP32-S31 model does not decode".into()); }
        let mut card = esp_periph::sdmmc::SdCard::with_config(image, config)?;
        let what = format!("{}, {} blocks ({}), serial {:08x}, programming {} us, on slot 0", card.describe(), card.blocks(),
                           if card.sdxc() { "SDXC" } else { "SDHC" }, card.serial(), card.config.prg_ns / 1000);
        esp_periph::sdmmc::SdDevice::set_log(&mut card, self.inner.sdmmc.host.logging());
        self.inner.sdmmc.host.devices.clear();
        self.inner.sdmmc.host.route = [None; esp_periph::sdmmc::SLOTS];
        self.inner.sdmmc.attach(0, Box::new(card));
        Ok(what)
    }
    fn detach_sd_card(&mut self) -> bool {
        let had = !self.inner.sdmmc.host.devices.is_empty();
        self.inner.sdmmc.host.eject();
        had
    }

    fn refresh_irq(&mut self) -> bool {
        self.refresh_clic_inputs();
        self.dev_dirty = false;
        self.presented = Some(self.core_irqs());
        true
    }

    fn misc(&mut self) -> &mut Misc {
        &mut self.misc
    }

    fn load_bytes(&mut self, addr: u32, data: &[u8]) -> Result<(), String> {
        // The flash window is read-only for guest loaders (SRAM/ROM segments), but the
        // emulator's own VHCI trampoline patch writes there through the programmed flash
        // MMU (`ble.rs`): one contiguous physical run, into both flash copies.
        if (crate::cache::FLASH_VADDR..crate::cache::PSRAM_VADDR).contains(&addr) {
            let off = self.inner.cache.flash_offset(addr).ok_or_else(|| format!("load: flash address {addr:#010x} unmapped"))?;
            let end = addr.checked_add(data.len() as u32).ok_or("load: flash address overflow")?;
            if self.inner.cache.flash_offset(end.saturating_sub(1)) != Some(off + data.len().saturating_sub(1)) {
                return Err("load: flash patch crosses a noncontiguous flash mapping".into());
            }
            return SocBus::write_flash(self, off, data);
        }
        SocBus::load_bytes(self, addr, data)
    }

    fn flash_patch(&self) -> Option<(usize, &[u8])> { self.inner.ble.original_flash.as_ref().map(|(off, bytes)| (*off, bytes.as_slice())) }

    fn write_flash(&mut self, offset: usize, data: &[u8]) -> Result<(), String> {
        SocBus::write_flash(self, offset, data)
    }

    fn read_flash(&self, offset: usize, len: usize) -> Option<&[u8]> {
        self.flash.get(offset..).and_then(|tail| tail.get(..len))
    }

    fn flash_len(&self) -> usize { self.flash.len() }

    fn boot_app(&mut self, app_off: usize) -> Result<u32, String> {
        // Skip mask ROM: parse the IDF image, program Flash MMU (32 KiB pages, same as
        // the 2nd-stage bootloader), open SPI0 AXI, map flash-resident segments and
        // copy SRAM/RTC ones. Entry is ESP_IMAGE_HEADER.entry (often in SRAM).
        use crate::cache::{FLASH_MMU, FLASH_VADDR};
        const PAGE_SHIFT: u32 = 15; // 32 KiB
        let image = self.flash.get(app_off..).ok_or("app offset beyond flash")?;
        let img = esp_soc::image::parse(image)?;
        // Page size + AXI enable (bootloader writes SPI_MEM_AXI_CTRL / MMU page_size).
        self.write32(FLASH_MMU + 0x384, 3 << 3)
            .map_err(|e| format!("boot_app page_size: {e:?}"))?;
        self.write32(FLASH_MMU + 0x3c, 0x4000_0001)
            .map_err(|e| format!("boot_app axi: {e:?}"))?;
        // Clear a 4 MiB DROM/IROM window (128 × 32 KiB).
        for idx in 0..0x80u32 {
            self.write32(FLASH_MMU + 0x380, idx)
                .map_err(|e| format!("boot_app mmu idx: {e:?}"))?;
            self.write32(FLASH_MMU + 0x37c, 0)
                .map_err(|e| format!("boot_app mmu clr: {e:?}"))?;
        }
        let mask = (1u32 << PAGE_SHIFT) - 1;
        for s in &img.segments {
            let start = app_off + s.file_off as usize;
            let end = start + s.len as usize;
            if end > self.flash.len() {
                return Err("segment beyond flash".into());
            }
            if (FLASH_VADDR..FLASH_VADDR + 0x1000_0000).contains(&s.load_addr) {
                if (s.load_addr & mask) != (start as u32 & mask) {
                    return Err(format!(
                        "segment {:#x} not page-aligned with flash offset {:#x}",
                        s.load_addr, start
                    ));
                }
                let first_page = (start as u32) >> PAGE_SHIFT;
                let npages = ((s.load_addr & mask) + s.len + mask) >> PAGE_SHIFT;
                for i in 0..npages {
                    let idx = ((s.load_addr - FLASH_VADDR) >> PAGE_SHIFT) + i;
                    self.write32(FLASH_MMU + 0x380, idx)
                        .map_err(|e| format!("boot_app mmu idx: {e:?}"))?;
                    // valid (bit12) | physical page — page_size lives in MMU power, not the entry
                    self.write32(FLASH_MMU + 0x37c, (1 << 12) | (first_page + i))
                        .map_err(|e| format!("boot_app mmu map: {e:?}"))?;
                }
            } else {
                let data = self.flash[start..end].to_vec();
                SocBus::load_bytes(self, s.load_addr, &data)?;
            }
        }
        Ok(img.entry)
    }

    fn reboot(&mut self, mac: [u8; 6]) -> u32 {
        let cause = self.reset_cause;
        let efuse = self.inner.periph.efuse.clone();
        let strap = self.inner.pads.strap;
        let usb_attached = true;
        let log_unknown = self.misc.log_unknown;
        let log_all = self.misc.log_all;
        let mut inner = S31Bus::new();
        inner.periph.efuse = efuse;
        inner.pads.strap = strap;
        inner.periph.usb.attach_host(usb_attached);
        inner.periph.usb.usj.rx_dropped = self.inner.periph.usb.usj.rx_dropped; // counted for the whole run
        inner.spi2.log = self.inner.spi2.log;
        // Publish the cause the ROM reads (HPCOREn_RESET_CAUSE[6:1]).
        inner.interrupts.reset_cause = [cause << 1; 2];
        // The deep-sleep wakeup cause survives the reboot it triggered: STATUS0
        // is carried across (sleep.rs), as firmware reads it via WAKEUP_CAUSE.
        inner.power.policy.set_wakeup_cause(self.inner.power.policy.wakeup_cause());
        // The LP domain is not reset by an HP chip reset: LP RAM and the RTC
        // timer keep their state, as on the C6 (soc.rs reboot). On a
        // CORE_DEEP_SLEEP wake the 2nd-stage bootloader additionally skips
        // reloading RTC segments (esp_image_format.c should_load), which is
        // what makes RTC_NOINIT_ATTR staging words survive deep sleep on
        // silicon; on other resets the bootloader reloads them as usual.
        inner.lp = std::mem::take(&mut self.inner.lp);
        inner.rtc_timer = std::mem::take(&mut self.inner.rtc_timer);
        // The Bluetooth mount survives like the C6 mount's hooks: the host's
        // `--ble` stays armed, the session's links end (`Ble::reset`); its VHCI
        // trampoline bytes come back out of the NOR array first (`ble.rs`).
        let mut ble = std::mem::take(&mut self.inner.ble);
        // Non-volatile across a chip reset: NOR contents (with guest writes), mask ROM, PCB.
        let mut nor = self.inner.cache.take_flash();
        ble.restore_flash(&mut nor);
        if !nor.is_empty() { self.flash = nor; }
        let _ = inner.cache.set_flash(&self.flash);
        if let Some(image) = &self.rom_image {
            inner.mspi.enable_legacy_rom_lengths();
            let _ = inner.load(bus::ROM_BASE, image, image.len());
        }
        if let Some(b) = &self.board_inputs { let _ = b.apply(&mut inner, mac); }
        // the host's audio is not the chip's: keep the capture continuous, as the S3 and P4 do
        for (i, old) in inner.i2s.iter_mut().zip(self.inner.i2s.iter_mut()) { i.take_capture(old); }
        // The virtual AP is outside the chip: it survives the reset, as on the C6 (surviving_reboot).
        inner.wifi_mac.link = std::mem::take(&mut self.inner.wifi_mac.link).surviving_reboot();
        { let cycles = self.cycles; ble.reset(cycles, CPU_HZ); inner.ble = ble; }
        // The Ethernet relay selection is host-side too (classic EMAC reset keeps it).
        inner.emac.relay = self.inner.emac.relay;
        // The host ambient temperature is host-side too: it survives the reset.
        if let Some(t) = self.inner.tsens.temperature_celsius() { inner.tsens.set_temperature_celsius(t); }
        // The card in the socket and its counters are host-side too: they survive
        // the reset, route included, as on the S3 and classic.
        inner.sdmmc.host.devices = std::mem::take(&mut self.inner.sdmmc.host.devices);
        inner.sdmmc.host.stats = self.inner.sdmmc.host.stats;
        inner.sdmmc.host.route = self.inner.sdmmc.host.route;
        self.inner = inner;
        self.timed = 0;
        self.board.guest_reset(self.board_ns, cause);    // the board's clock here is emulated ns
        self.attach_board_devices();                     // the board's I2C devices, on the new controllers
        self.deliver_pin_levels();                       // the pads are back to their reset state
        self.mac = mac;
        self.misc.log_unknown = log_unknown;
        self.misc.log_all = log_all;
        self.sw_reset = false;
        self.irq_dirty = true;
        self.dev_dirty = true;
        self.presented = None;
        self.last_fault = None;
        cause
    }

    fn sw_reset(&self) -> bool {
        self.sw_reset
    }

    fn request_reset(&mut self, cause: u32) {
        self.sw_reset = true;
        self.reset_cause = cause;
    }

    fn reset_cause(&self) -> u32 {
        self.reset_cause
    }

    fn last_fault(&self) -> Option<(u32, bool)> {
        self.last_fault
    }

    fn console_take(&mut self) -> [Vec<u8>; 4] {
        let mut usb = Vec::new();
        while let Some(p) = self.inner.periph.usb.host_receive() {
            usb.extend(p);
        }
        [
            usb,
            std::mem::take(&mut self.inner.periph.uart0.tx_out),
            Vec::new(),
            Vec::new(),
        ]
    }

    fn serial_input(&mut self, data: &[u8]) {
        self.inner.periph.usb.attach_host(true);
        if data.is_empty() {
            return;
        }
        if self.inner.periph.usb.host_send(data).is_ok() {
            self.irq_dirty = true;
        } else {
            // the guest has the controller's clock off: nothing takes the bytes, and they are counted
            self.inner.periph.usb.usj.rx_dropped += data.len() as u64;
        }
    }

    fn uart_input(&mut self, n: usize, data: &[u8]) {
        if n != 0 {
            return;
        }
        let before = self.inner.periph.uart0.irq();
        let _ = self.inner.uart_input(data);
        self.irq_dirty |= before != self.inner.periph.uart0.irq();
    }

    fn gpio_set_input(&mut self, pin: u8, level: bool) {
        let _ = self.inner.pads.set_input(pin as usize, Some(level));
        if let Some(ev) = &mut self.gpio_events {
            ev.push((self.cycles, pin, level));
        }
        self.irq_dirty = true;
    }

    fn gpio_release_input(&mut self, pin: u8) {
        let _ = self.inner.pads.set_input(pin as usize, None);
        self.irq_dirty = true;
    }

    fn analog_set(&mut self, pin: u8, src: esp_periph::AnalogSource) { self.inner.adc.analog.set(pin, src); }
    // ADC1 ch0..7 = GPIO42..49, ADC2 ch0..7 = GPIO50..57 (`adc_pin`, analog_sensors.rs, citing
    // IDF v6.1 soc/esp32s31/include/soc/adc_channel.h ADC1_GPIO42_CHANNEL 0 .. ADC2_GPIO57_CHANNEL 7).
    fn adc_set_raw(&mut self, pin: u8, raw: u16) -> bool { (42..=57).contains(&pin) && self.inner.adc.analog.set_raw(pin, raw) }
    fn temp_set(&mut self, millidegrees: i32) -> bool { self.inner.tsens.set_temperature_celsius(millidegrees as f32 / 1000.0) }
    // Touch pads are channels 0..13 on GPIO6..19 (IDF v6.1
    // esp_hal_touch_sens/esp32s31/include/hal/touch_sensor_channel.h:
    // TOUCH_PAD_GPIO6_CHANNEL 0 .. TOUCH_PAD_GPIO19_CHANNEL 13, channel n =
    // GPIO 6+n). The seam takes the GPIO number, like the S3's
    // (`esp32s3/src/soc.rs` set_touch_input/has_touch_pad), and forwards to
    // the TouchS31 pad index. GPIO20+ are not touch pads (GPIO20 is SDIO
    // data), however many STATUS registers the touch model exposes.
    fn set_touch_input(&mut self, pin: u8, touched: bool) { if (6..=19).contains(&pin) { self.inner.touch.set_touch_input(pin - 6, touched); } }
    fn has_touch_pad(&self, pin: u8) -> bool { (6..=19).contains(&pin) }
    fn adc_observation(&self, pin: u8) -> Option<esp_periph::AdcObservation> {
        ((42..=57).contains(&pin)).then(|| self.inner.adc.analog.observation(pin))
    }

    fn gpio_input(&self) -> u64 {
        // Functional snapshot; unresolved/gated pins read as zero in the pad model.
        self.inner.pads.input_word(0).unwrap_or(0) as u64
            | (self.inner.pads.input_word(1).unwrap_or(0) as u64) << 32
    }

    fn gpio_state(&self, pin: u8) -> Option<GpioState> {
        let (output, enable, pull_up, pull_down) = self.inner.pads.programmed_state(pin as usize)?;
        Some(GpioState::new(output, enable, pull_up, pull_down))
    }

    fn observe_gpio(&mut self, on: bool) {
        self.gpio_events = if on { Some(Vec::new()) } else { None };
    }

    fn take_gpio_events(&mut self) -> Vec<(u64, u8, bool)> {
        self.gpio_events.as_mut().map(std::mem::take).unwrap_or_default()
    }

    fn board(&mut self) -> &mut dyn BoardModel {
        &mut *self.board
    }

    fn board_ref(&self) -> &dyn BoardModel {
        &*self.board
    }
    fn replace_board(&mut self, board: Box<dyn BoardModel>) -> Option<Box<dyn BoardModel>> { Some(std::mem::replace(&mut self.board, board)) }

    fn audio(&self) -> (&[i16], u32) { let a = self.audio_i2s(); (&a.pcm, a.sample_rate) }
    fn audio_frames(&self) -> u64 { self.audio_i2s().frames_out }
    fn keep_audio(&mut self) { for i in &mut self.inner.i2s { i.keep_pcm = true; } }

    fn irq_sources_of(&self, core: usize, line: u32) -> Vec<usize> {
        let id = line + CLIC_EXT_OFFSET;
        (0..interrupts::SOURCE_COUNT)
            .filter(|&s| self.inner.interrupts.map_id(core, s) == id)
            .collect()
    }

    fn set_debug(&mut self, f: &esp_soc::DebugFlags) {
        self.debug = f.clone();
        self.misc.log_all = f.has("mmio");
        self.misc.log_unknown = f.has("mmio");
        self.inner.spi2.log = f.has("spi"); self.inner.spi3.log = f.has("spi");
        esp_periph::Device::debug(&mut self.inner.axi_dma, f.has("dma"));
        esp_periph::Device::debug(&mut self.inner.dma2d, f.has("dma2d")); esp_periph::Device::debug(&mut self.inner.ppa, f.has("ppa"));
        for i in &mut self.inner.i2c { i.log = f.has("i2c"); }
        esp_periph::Device::debug(&mut self.inner.wifi_mac, f.has("wifi"));
    }

    fn set_flash_size(&mut self, bytes: usize) {
        self.flash = vec![0xff; bytes];
    }

    fn set_strap(&mut self, v: u32) {
        self.inner.pads.strap = v as u16;
    }

    fn set_reset_cause(&mut self, cause: u32) {
        self.reset_cause = cause;
        self.inner.interrupts.reset_cause = [cause << 1; 2];
    }

    fn report(&self) -> String {
        let board = self.board.report();
        let wifi = self.inner.wifi_mac.link.report();
        let u = &self.inner.unmodelled;
        let list: Vec<String> = u.iter().take(48).map(|(a, v)| format!("{a:#010x}={v:#x}")).collect();
        format!(
            "esp32s31: cycles={} flash={}KiB CLI Machine path (ROM boot + --boot app MMU map)\nesp32s31: {} unmodelled peripheral registers used as storage{}{}\nesp32s31: {} peripheral registers whose model refused an access (dropped; last value written): {}",
            self.cycles,
            self.flash.len() / 1024,
            u.len(),
            if u.is_empty() { "" } else { ": " },
            list.join(" "),
            self.inner.refused.len(),
            self.inner.refused.iter().take(48).map(|(a, (n, v))| format!("{a:#010x}x{n}(last write {v:#x})")).collect::<Vec<_>>().join(" ")
        ) + &format!("\nesp32s31: GP-SPI2 {} transfers", self.inner.spi2.transfers) + &self.inner.i2s.iter().enumerate().filter(|(_, i)| i.frames_out != 0 || i.bytes_in != 0 || i.rx_running())
            .map(|(n, i)| format!("\nesp32s31: I2S{n} TX {} frames at {} Hz, RX {} bytes to DMA (RX rate {:?}, RX_CONF {:#x}, RX_CONF1 {:#x})", i.frames_out, i.sample_rate, i.bytes_in, i.rx_rate(), i.read(0x20), i.read(0x28))).collect::<String>() + if board.is_empty() { "" } else { "\n" } + &board
            + if wifi.is_empty() { "" } else { "\n" } + &wifi
            + &self.inner.periph.usb.usj.report().map_or(String::new(), |u| format!("\n{u}"))
            + &if !self.inner.sdmmc.host.devices.is_empty() || self.inner.sdmmc.host.stats.commands > 0 {
                let sd = &self.inner.sdmmc.host.stats;
                format!("\nesp32s31: SDMMC {} commands ({} unanswered), {} bytes read, {} written", sd.commands, sd.timeouts, sd.bytes_read, sd.bytes_written)
            } else { String::new() }
    }
}

impl Bus for SocBus {
    fn reserve(&mut self, address: u32) {
        self.inner.reserve(address);
    }
    fn reservation_held(&mut self, address: u32) -> bool {
        self.inner.reservation_held(address)
    }
    fn note_pc(&mut self, pc: u32) {
        self.misc.cur_pc = pc;
        self.inner.note_pc(pc);
    }
    fn note_code_page(&mut self, vidx: u32) {
        self.inner.note_code_page(vidx);
    }
    #[inline(always)]
    fn page_versions(&self) -> &[u32] {
        self.inner.page_versions()
    }
    #[inline(always)]
    fn code_page(&mut self, pc: u32) -> u32 {
        self.inner.code_page(pc)
    }
    fn fetch_ahead(&mut self, pc: u32) -> Option<[u8; 4]> {
        self.inner.fetch_ahead(pc)
    }
    fn read8(&mut self, a: u32) -> Result<u8, Fault> {
        if !Self::plain_memory(a) { self.dev_dirty = true; self.vq_backstop(a); }
        match self.inner.read8(a) {
            Ok(v) => Ok(v),
            Err(e) => {
                self.dev_dirty = true;
                self.note_access_fault(false);
                Err(e)
            }
        }
    }
    fn read16(&mut self, a: u32) -> Result<u16, Fault> {
        if !Self::plain_memory(a) { self.dev_dirty = true; self.vq_backstop(a); }
        match self.inner.read16(a) {
            Ok(v) => Ok(v),
            Err(e) => {
                self.dev_dirty = true;
                self.note_access_fault(false);
                Err(e)
            }
        }
    }
    fn read32(&mut self, a: u32) -> Result<u32, Fault> {
        if !Self::plain_memory(a) { self.dev_dirty = true; self.vq_backstop(a); }
        match self.inner.read32(a) {
            Ok(v) => Ok(v),
            Err(e) => {
                self.dev_dirty = true;
                self.note_access_fault(false);
                Err(e)
            }
        }
    }
    fn write8(&mut self, a: u32, v: u8) -> Result<(), Fault> {
        if !Self::plain_memory(a) { self.vq_backstop(a); }
        match self.inner.write8(a, v) {
            Ok(()) if Self::plain_memory(a) => {
                self.memory_written();
                Ok(())
            }
            Ok(()) => {
                self.deliver_board_events(a);
                self.note_timed_write(a);
                self.note_matrix_write(a);
                self.irq_dirty = true;
                self.dev_dirty = true;
                Ok(())
            }
            Err(e) => {
                self.dev_dirty = true;
                self.note_access_fault(true);
                Err(e)
            }
        }
    }
    fn write16(&mut self, a: u32, v: u16) -> Result<(), Fault> {
        if !Self::plain_memory(a) { self.vq_backstop(a); }
        match self.inner.write16(a, v) {
            Ok(()) if Self::plain_memory(a) => {
                self.memory_written();
                Ok(())
            }
            Ok(()) => {
                self.deliver_board_events(a);
                self.note_timed_write(a);
                self.note_matrix_write(a);
                self.irq_dirty = true;
                self.dev_dirty = true;
                Ok(())
            }
            Err(e) => {
                self.dev_dirty = true;
                self.note_access_fault(true);
                Err(e)
            }
        }
    }
    fn write32(&mut self, a: u32, v: u32) -> Result<(), Fault> {
        if !Self::plain_memory(a) { self.vq_backstop(a); }
        match self.inner.write32(a, v) {
            Ok(()) if Self::plain_memory(a) => {
                self.memory_written();
                Ok(())
            }
            Ok(()) => {
                self.deliver_board_events(a);
                self.note_timed_write(a);
                self.note_matrix_write(a);
                self.irq_dirty = true;
                self.dev_dirty = true;
                Ok(())
            }
            Err(e) => {
                self.dev_dirty = true;
                self.note_access_fault(true);
                Err(e)
            }
        }
    }
    fn fetch(&mut self, pc: u32) -> Result<[u8; 4], Fault> {
        match self.inner.fetch(pc) {
            Ok(v) => Ok(v),
            Err(e) => {
                self.dev_dirty = true;
                self.note_access_fault(false);
                Err(e)
            }
        }
    }
    fn tick(&mut self, cycles: u32) -> u32 {
        self.cycles += cycles as u64;
        // The lines the models advanced here can raise without flagging `irq_dirty` themselves.
        let lines = |b: &S31Bus| (b.usb_otg.irq(), b.rtc_wdt.irq(), b.periph.timg[0].irq_wdt(), b.periph.timg[1].irq_wdt(), b.periph.usb.irq());
        let lines_before = lines(&self.inner);
        let hz = TIME_HZ;
        let before = self.inner.periph.systimer.irqs();
        self.inner.periph.systimer.advance_cpu(
            cycles as u64,
            hz,
            self.inner.clocks.rc_fast_hz(),
            self.inner.cores.stalled(),
        );
        if self.inner.periph.systimer.irqs() != before {
            self.irq_dirty = true;
        }
        // No analog-master/modem-clock condition: the S31 MPLL is "fully digital — no regi2c"
        // (Espressif U-Boot integration/v2024.07-esp32s31 board/espressif/esp32s31/spl_psram.c),
        // and that SPL calibrates it on silicon without enabling either. PMU power
        // (Mpll::set_power) still gates advancement inside the model.
        self.inner.clocks.mpll.advance(cycles);
        self.inner.clocks.advance_calibration(cycles);
        if self.inner.i2c.iter().any(|i| i.is_active()) {
            // The controllers count their source clock (XTAL, 40 MHz) in CLK_CONF's divider.
            let t = u64::from(cycles) * 40_000_000 + self.inner.i2c_frac;
            let (ticks, frac) = (t / hz, t % hz);
            self.inner.i2c_frac = frac;
            for i in &mut self.inner.i2c { if i.is_active() { esp_periph::Device::tick(i, ticks); } }
            self.irq_dirty = true;
        }
        if self.inner.adc.timer_on() { self.inner.adc.tick(u64::from(cycles)); self.irq_dirty = true; }
        // DIGI words queued by this tick (or an earlier START pass) move into SRAM in the
        // same round when a trigger-0 LP-GDMA IN channel runs (empty FIFO: one length test).
        if self.inner.adc.digi_fifo_len() != 0 { self.inner.adc_dma_step(); }
        // DAC PDMA timer pops (and GDMA refills) run while TIMER_EN+TRANS are up.
        if self.inner.dac.timer_running() { self.inner.dac_step(u64::from(cycles)); self.irq_dirty = true; }
        if self.inner.spi2.dma_tx_pending.is_some() || self.inner.spi3.dma_tx_pending.is_some() { self.deliver_spi(); }
        for n in 0..2 {
            if self.inner.i2s[n].poll_active() {
                let mut changed = self.inner.i2s_tx(n, u64::from(cycles));
                if self.inner.i2s[n].rx_running() { changed |= self.inner.i2s_rx(n, u64::from(cycles)); }
                if changed { self.irq_dirty = true; }
            }
        }
        // Light sleep gates the HP/APB clocks in silicon (the guest programs the
        // PMU HP_SLEEP clock gates before SLEEP_REQ, and IDF re-adjusts esp_timer
        // after wake because the APB timers stopped): freeze the timed set
        // (TIMG0/1 counters + MWDT stages, LEDC duty changes) for the whole
        // sleep, as on C6/S3 (5afe25d7). The RTC-timer wake path below still
        // advances on its slow clock; awake and deep-sleep ticks are unchanged.
        if self.timed != 0 && self.inner.sleep_mode != crate::sleep::SLEEP_LIGHT { self.advance_timed(u64::from(cycles)); }
        if self.inner.mcpwm.iter().any(|m| m.clock_on()) {
            let before: [bool; 4] = std::array::from_fn(|n| self.inner.mcpwm[n].irq());
            for m in &mut self.inner.mcpwm { m.advance(u64::from(cycles), hz); }
            if std::array::from_fn(|n| self.inner.mcpwm[n].irq()) != before { self.irq_dirty = true; }
            if self.mcpwm_pins != 0 { self.deliver_mcpwm_levels(); }
        }
        // Emulated time for the board (TE), in nanoseconds. `cycles` is a u32
        // and the fraction is below `hz`, so the scaled total fits a u64.
        let t = u64::from(cycles) * 1_000_000_000 + self.board_ns_frac;
        self.board_ns += t / hz; self.board_ns_frac = t % hz;
        self.board.advance_to(self.board_ns);
        let edges = self.board.take_edges();
        if !edges.is_empty() {
            for e in edges { let _ = self.inner.pads.set_input(usize::from(e.pin), Some(e.level)); }
            self.irq_dirty = true;
        }
        // Matrix input edges (PCNT pulse/control, sampled here because `Pads`
        // keeps no input-change queue): once firmware routes a FUNC_IN_SEL_CFG,
        // each tick compares the pads' sampled input levels with the last
        // tick's and replays every change in pin order.
        if self.inner.matrix_in { self.matrix_edges_step(); }
        // RMT: RX channels sample their routed matrix inputs over the ticks
        // about to advance (the C6 bus seam); TX completions go to the board
        // pins the matrix routes them to.
        if self.inner.rmt.is_running() || self.inner.rmt.rx_active() {
            if self.inner.rmt.rx_active() {
                let sampled = self.sampled_words();
                let levels = std::array::from_fn(|i| crate::counters::route_level(&self.inner.unmodelled, crate::counters::RMT_SIG0 + i as u32, &sampled).map(|(_, l)| l));
                self.inner.rmt.set_rx_levels(levels);
            }
            let before = self.inner.rmt.irq();
            self.inner.rmt.tick(u64::from(cycles));
            if self.inner.rmt.irq() != before { self.irq_dirty = true; }
            if !self.inner.rmt.done.is_empty() { self.deliver_rmt_frames(); }
        }
        // USB Serial/JTAG: the attached host's SOF. IDF's connection monitor clears SOF_INT_RAW on
        // every FreeRTOS tick and stops console output once it has seen none for 3 ms.
        esp_periph::Device::tick(&mut self.inner.periph.usb, u64::from(cycles));
        esp_periph::Device::tick(&mut self.inner.usb_otg, u64::from(cycles));
        if self.inner.usb_otg.pending() { self.inner.run_usb_otg(); }
        // Machine time drives the RTC domains (timer + calibration) that were formerly opt-in:
        // TIMG0 RTC_CALI counter both count from the modeled source rates.
        self.inner.rtc_timer.advance_cpu_cycles(cycles as u64, hz, self.inner.clocks.rtc_slow_hz());
        if self.inner.sleep_mode != 0 { self.inner.timer_wake(); } // sleep.rs: no HP wake while awake
        // The LP core runs on the device time this tick just delivered (alarms
        // latched above are visible to it; anything it raises reaches the HP
        // cores through the irq_dirty check at the end of the tick).
        self.inner.pump_lp(u64::from(cycles));
        self.inner.check_psram_fetch();
        let source = self.inner.clocks.calibration_hz(self.inner.rtc_calibration.source());
        let group = self.inner.periph.timg[0].wdt.clock_read();
        self.inner.rtc_calibration.advance_cpu(cycles as u64, hz, source, group);
        self.wifi_step();
        // The Bluetooth session's paced completions (BR/EDR paging and inquiry,
        // `ble.rs`) fire on the machine clock, as its deadlines are counted.
        crate::ble::advance(&mut self.inner.ble, self.cycles);
        // The 802.15.4 radio's air-time countdowns (gated inside: an idle
        // radio is not ticked at all).
        self.inner.radio_tick(u64::from(cycles));
        // GMAC descriptor walks, only while its clock gate is on and a DMA
        // direction runs (one opmode read otherwise, as the timed set gates LEDC).
        if self.inner.emac.clock_on() && self.inner.emac.active() {
            let before = self.inner.emac.irq();
            self.inner.eth_step();
            if before != self.inner.emac.irq() {
                self.irq_dirty = true;
            }
        }
        // ETM: fire this round's timer/systimer/GPIO events at the tasks wired to
        // them (the C6 `etm_dispatch` placement). A task may start a stopped timer,
        // so renew the timed set afterwards.
        if self.inner.periph.etm.any_enabled() {
            if self.inner.etm_dispatch() {
                self.irq_dirty = true;
            }
            // A start task may have begun a stopped timer (`changed` only reports
            // GPIO output moves), so refresh the timed set whenever ETM ran.
            self.renew_timed();
        }
        // DVP camera frames scatter into guest buffers (see `cam_step`); gated
        // on the cached clock+select+run enable so an idle camera is one read.
        if self.inner.periph.lcdcam.clock_on() && self.inner.periph.lcdcam.cam_clock_active() {
            self.cam_step(u64::from(cycles));
        }
        // LCD_CAM i80 bursts / RGB frames clock out to the board (see
        // `lcdcam_i80_step` / `lcdcam_rgb_step`); gated on the running state so an
        // idle LCD costs nothing per round.
        if self.inner.periph.lcdcam.clock_on() && self.inner.periph.lcdcam.lcd_i80_running() {
            self.lcdcam_i80_step(u64::from(cycles));
        } else if self.inner.periph.lcdcam.clock_on() && self.inner.periph.lcdcam.lcd_running() {
            self.lcdcam_rgb_step(u64::from(cycles));
        }
        self.poll_chip_reset();
        // Non-zero only when an interrupt line may have moved (emu_core Bus::tick): every other
        // change sets `irq_dirty`, which the machine checks too. Returning 1 unconditionally made
        // the machine re-derive every line after every round (about 60 % of a Mosaico run).
        u32::from(lines(&self.inner) != lines_before || self.sw_reset)
    }
    fn block_break(&self) -> bool {
        self.irq_dirty
    }
    fn has_inline_mem() -> bool where Self: Sized { true }
    fn inline_mem(&mut self) -> emu_core::bus::InlineMem {
        let mut m = self.inner.inline_snapshot();
        // A plain store must run `memory_written` when a device access since the last
        // refresh is pending (`dev_dirty`); with none pending it is a no-op, so inline
        // stores are exact exactly then. Loads never trigger it.
        if self.dev_dirty { m.stores_ok = 0; }
        m
    }
    fn inline_access_ok(&self, addr: u32, _write: bool) -> bool {
        // A plain access changes nothing an inline snapshot premises (its gates are
        // device registers, reached only by non-plain accesses); anything else clears.
        Self::plain_memory(addr)
    }
    // EX133: every non-plain access defers while armed (the executor stops in front of it).
    fn defer_armed(&self) -> bool { self.defer_mmio }
    fn defer_access(&mut self, addr: u32) -> bool {
        // internal RAM/ROM is plain by construction: most guest accesses land there
        if self.defer_mmio && !bus::S31Bus::is_ram_or_rom(addr) && !Self::plain_memory(addr) { self.mmio_deferred = true; true } else { false }
    }
    fn deferred(&self) -> bool { self.mmio_deferred }
}

#[cfg(test)]
mod tests {
    use super::*;
    use esp_soc::SocBus as _;

    /// The devkit part's JEDEC capacity byte follows the size (W25Q80 .. W25Q128); other sizes
    /// have no W25Q part.
    #[test]
    fn devkit_flash_id_follows_the_size() {
        for (mb, id) in [(1, 0x14), (2, 0x15), (4, 0x16), (8, 0x17), (16, 0x18)] {
            assert_eq!(BoardInputs::devkit_sized(mb << 20).unwrap().flash_id, [0xef, 0x40, id], "{mb} MiB");
        }
        assert_eq!(BoardInputs::hello_w25q16().flash_id, [0xef, 0x40, 0x15]);
        for bytes in [0, 3 << 20, 32 << 20, 512 << 10] { assert!(BoardInputs::devkit_sized(bytes).is_none(), "{bytes}"); }
    }

    /// Function-CoreBoard-1: 16 MiB PSRAM whose MR2 density code 5 the U-Boot SPL decodes
    /// as 16 MiB (spl_psram.c `psram_mode_reg_init`); applying attaches that die mode.
    #[test]
    fn function_coreboard_1_preset_sizes_the_psram_die() {
        let inputs = BoardInputs::function_coreboard_1();
        assert_eq!(inputs.psram_bytes, 16 << 20);
        assert_eq!(inputs.psram_mode, Some([0x0c, 0x0d, 0xdd, 0x80, 0x20, 5]));
        assert_eq!(inputs.flash_id, [0xef, 0x40, 0x18]);
        let mut bus = crate::bus::S31Bus::new();
        inputs.apply(&mut bus, [0; 6]).unwrap();
        assert_eq!(bus.psram_controller.mode(), Some([0x0c, 0x0d, 0xdd, 0x80, 0x20, 5]));
        assert_eq!(BoardInputs::devkit_w25q128().psram_mode, None);
    }

    /// The factory MAC efuse image loads even for the bare devkit inputs (empty board
    /// `efuse` list): guests derive the 802.15.4 extended address from
    /// esp_efuse_mac_get_default, and ESP-Zigbee-SDK v2 aborts formation
    /// (`nwk_address_update`, nwk_formation.c:232) on a zero extended address.
    #[test]
    fn devkit_inputs_still_program_the_factory_mac_efuse() {
        let mut bus = crate::bus::S31Bus::new();
        BoardInputs::devkit_sized(2 << 20).unwrap().apply(&mut bus, [0x10, 0x20, 0x30, 0x40, 0x50, 0x60]).unwrap();
        assert!(bus.periph.efuse.has_read_image());
        assert_eq!(bus.periph.efuse.read(0x50), Ok(u32::from_be_bytes([0x30, 0x40, 0x50, 0x60])));
        assert_eq!(bus.periph.efuse.read(0x54), Ok(0xfffe_1020));
    }

    /// U-Boot SPL `psram_mpll_init` (espressif/u-boot integration/v2024.07-esp32s31
    /// @e5dff8d3, board/espressif/esp32s31/spl_psram.c): PMU power-up, clear
    /// MSPI_CAL_STOP, write fb_div=24, poll MSPI_CAL_END (ANA_PLL_CTRL0 bit 8) —
    /// with the analog I2C master and the modem clock both off. The S31 MPLL is
    /// fully digital ("no regi2c"), so calibration completes on PMU power alone;
    /// unpowered it must not complete (the retained power gate).
    #[test]
    fn mpll_calibration_completes_without_analog_master_or_modem_clock() {
        use emu_core::Bus;
        let mut bus = SocBus::new(1 << 20, [0; 6]);
        bus.write32(crate::clocks::BASE + 0x40, 0).unwrap(); // MODEM_CTRL0 gate off
        assert!(!bus.inner.analog.master_enabled() && !bus.inner.clocks.modem_on());
        // SPL calibration start + fb_div (500 MHz: (24 << 3) | ref1).
        bus.write32(crate::clocks::BASE + 0x174, 0).unwrap();
        bus.write32(crate::clocks::LP_BASE + 0x54, (24 << 3) | 1).unwrap();
        bus.tick(100);
        assert_eq!(bus.read32(crate::clocks::BASE + 0x174).unwrap() & (1 << 8), 0, "unpowered: no CAL_END");
        // SPL PMU power-up: IMMEDIATE_CK tie-highs, then HP_ACTIVE all-PLL XPD.
        bus.write32(0x2070_40f4, (1 << 19) | (1 << 23) | (1 << 27) | (1 << 22)).unwrap();
        bus.write32(0x2070_40f4, (1 << 26) | (1 << 30)).unwrap();
        bus.write32(0x2070_401c, 0x5dc0_0000).unwrap();
        bus.tick(15);
        assert_eq!(bus.read32(crate::clocks::BASE + 0x174).unwrap() & (1 << 8), 0);
        bus.tick(1);
        assert_ne!(bus.read32(crate::clocks::BASE + 0x174).unwrap() & (1 << 8), 0, "MSPI_CAL_END without analog master/modem");
    }

    /// EX265: a store to plain memory no longer ends the dispatch when the interrupt refresh it
    /// would have caused cannot change anything; after a device access it refreshes on the spot.
    #[test]
    fn memory_stores_refresh_interrupts_only_when_a_device_may_have_moved() {
        use emu_core::Bus as _;
        let mut m = machine([0; 6], 1 << 20);
        let b = &mut m.bus;
        b.irq_dirty = false;
        let _ = esp_soc::SocBus::refresh_irq(b);
        b.write32(bus::SRAM_BASE + 0x100, 1).unwrap();
        assert!(!b.irq_dirty && !b.dev_dirty, "nothing moved since the refresh");
        let _ = b.read32(bus::UART0_BASE + 0x1c);
        assert!(b.dev_dirty, "a device read may have side effects");
        b.write32(bus::SRAM_BASE + 0x104, 1).unwrap();
        assert!(!b.dev_dirty && !b.irq_dirty, "refreshed at the store, and nothing to present");
        S31::select_core(b, 0);
        assert!(b.dev_dirty, "a new dispatch may follow host input");
        b.presented = None;
        b.write32(bus::SRAM_BASE + 0x108, 1).unwrap();
        assert!(b.irq_dirty, "a core whose input was dropped must be presented again");
        b.irq_dirty = false;
        b.write32(bus::UART0_BASE + 0x10, 0).unwrap();
        assert!(b.irq_dirty, "a device store still ends the dispatch");
    }

    #[test]
    fn deep_sleep_wake_reboots_with_cause_5_and_status0_survives() {
        use emu_core::Bus as _;
        const PMU: u32 = 0x2070_4000;
        const RTCT: u32 = 0x2080_0000;
        let mut m = machine([0; 6], 1 << 20);
        let b = &mut m.bus;
        b.write32(0x2e00_0100, 0x5333_3153).unwrap(); // LP RAM staging word (RTC_NOINIT_ATTR shape)
        b.write32(RTCT, 100).unwrap();
        b.write32(RTCT + 4, 1 << 31).unwrap(); // TAR0_EN
        b.write32(PMU + 0x158, 1 << 13).unwrap(); // CNTL2 RTC_TIMER
        b.write32(0x2070_004c, 1).unwrap(); // LP_STORE8: deep
        b.write32(PMU + 0x150, 1 << 31).unwrap(); // CNTL0.SLEEP_REQ
        assert_eq!(b.inner.sleep_mode, crate::sleep::SLEEP_DEEP);
        // Deep-parked: the machine's peripheral event holds the cores idle.
        S31::peripheral_event(b, &mut m.cores);
        assert!(m.cores.iter().all(|c| c.waiting && c.irq.is_none()), "no HP work while deep");
        // Alarm crosses, timer wake fires, the next tick latches cause 5.
        b.inner.rtc_timer.advance(200);
        b.inner.timer_wake();
        assert!(b.inner.deep_wake);
        emu_core::Bus::tick(b, 1);
        assert!(b.sw_reset && b.reset_cause == 5);
        assert_eq!(esp_soc::SocBus::reboot(b, [0; 6]), 5);
        assert_eq!(b.inner.sleep_mode, 0);
        assert_eq!(b.read32(PMU + 0x170).unwrap(), 1 << 13, "WAKEUP_CAUSE survives deep reboot");
        assert_eq!(b.read32(0x2e00_0100).unwrap(), 0x5333_3153, "LP RAM survives deep reboot (RTC_NOINIT staging)");
        assert_eq!(b.read32(crate::interrupts::RESET_CAUSE0).unwrap(), 5 << 1);
    }

    #[test]
    fn espnow_host_seam_delegates_to_the_s31_link_queues() {
        // The SocBus ESP-NOW host seam (classic shape): frames the guest
        // sends drain through `take_espnow_frames`, host frames queue
        // through `receive_espnow_frame` onto the same link.
        let mut m = machine([0; 6], 1 << 20);
        let mut frame = vec![0xd0, 0x00, 0x00, 0x00];
        frame.extend_from_slice(&[2, 3, 4, 5, 6, 8]);
        frame.extend_from_slice(&[2, 3, 4, 5, 6, 7]);
        frame.extend_from_slice(&[2, 3, 4, 5, 6, 7]);
        frame.extend_from_slice(&[0x10, 0x00, 0x7f, 0x18, 0xfe, 0x34, 0x01, b'h', b'i']);
        m.bus.inner.wifi_mac.link.station_tx(&frame, 0);
        assert_eq!(m.bus.take_espnow_frames(), vec![frame.clone()]);
        assert!(m.bus.take_espnow_frames().is_empty());
        m.bus.receive_espnow_frame(&frame).unwrap();
        assert_eq!(m.bus.inner.wifi_mac.link.next_rx(1_000_000, false), Some(frame));
        assert!(m.bus.receive_espnow_frame(&[0xd0, 0x00]).is_err(), "short frame refused by the link");
    }
    #[test]
    fn machine_constructs_loads_sram_and_steps() {
        let mut m = machine([0; 6], 1 << 20);
        assert_eq!(S31::NAME, "esp32s31");
        assert_eq!(S31::CORES, 2);
        assert_eq!(S31::CPU_HZ, 320_000_000);
        assert_eq!(S31::ROM_ELF, "esp32s31_rev0_rom.elf");
        assert_eq!(m.cores[0].pc, RESET_VECTOR);
        assert_eq!(m.cores[0].hartid, 0);
        assert_eq!(m.cores[1].hartid, 1);
        // jal x0, 0 — self-loop in HP SRAM.
        m.bus
            .load_bytes(bus::SRAM_BASE, &0x0000_006fu32.to_le_bytes())
            .unwrap();
        m.cores[0].pc = bus::SRAM_BASE;
        let stop = m.run(8);
        assert!(matches!(stop, esp_soc::Stop::MaxInsns), "{stop:?}");
        assert!(m.cores[0].insn_count >= 8, "core0 retired {}", m.cores[0].insn_count);
        assert!(m.bus.cycles() >= 8);
        assert!(m.cores[1].insn_count == 0, "core1 still held in reset");
    }

    #[test]
    fn boot_app_maps_flash_image_and_returns_entry() {
        use crate::cache::FLASH_MMU;
        use emu_core::Bus;
        // Minimal ESP image: magic, 1 flash segment at 0x4000_0000, entry = that vaddr.
        // Payload must share the 32 KiB page offset with the load address (C6/P4 rule).
        // Layout: header+meta immediately before a 32 KiB-aligned payload at 0x8000.
        let mut flash = vec![0xffu8; 0x10000];
        let page = 0x8000usize;
        let payload_off = page;
        let meta_off = payload_off - 8;
        let hdr_off = meta_off - 24;
        flash[hdr_off] = 0xE9;
        flash[hdr_off + 1] = 1; // n_seg
        flash[hdr_off + 4..hdr_off + 8].copy_from_slice(&0x4000_0000u32.to_le_bytes());
        flash[meta_off..meta_off + 4].copy_from_slice(&0x4000_0000u32.to_le_bytes());
        flash[meta_off + 4..meta_off + 8].copy_from_slice(&0x20u32.to_le_bytes());
        for i in 0..0x20 {
            flash[payload_off + i] = i as u8;
        }
        let mut bus = SocBus::new(1 << 20, [0; 6]);
        bus.write_flash(0, &flash).unwrap();
        let entry = bus.boot_app(hdr_off).unwrap();
        assert_eq!(entry, 0x4000_0000);
        let vpage = 0; // the app maps at the flash window base, virtual page 0
        bus.write32(FLASH_MMU + 0x380, vpage).unwrap();
        let got = bus.read32(FLASH_MMU + 0x37c).unwrap();
        assert_eq!(got, (1 << 12) | (payload_off as u32 / 0x8000), "{got:#x}");
    }

    /// LEDC channel 0 through the matrix to GPIO 8: a new duty shows only after PARA_UP or
    /// DUTY_START, a paused or reset timer gives the idle level, OUT_INV_SEL inverts.
    #[test]
    fn ledc_pin_follows_the_duty_in_effect() {
        use crate::pads::{GPIO_BASE, IO_MUX_BASE};
        use emu_core::Bus;
        let mut bus = SocBus::new(1 << 20, [0; 6]);
        let ch = LEDC_BASE[0];
        let pin = |b: &SocBus| b.pin_levels >> 8 & 1 != 0;
        bus.write32(IO_MUX_BASE + 8 * 4, 0x1200).unwrap();
        bus.write32(GPIO_BASE + 0x38, 1 << 8).unwrap();
        bus.write32(GPIO_BASE + 0xaf4 + 8 * 4, 126).unwrap();
        bus.write32(ch + 8, 0).unwrap();
        bus.write32(ch, 1 << 2 | 1 << 4).unwrap();                    // SIG_OUT_EN, PARA_UP, duty 0
        assert!(!pin(&bus));
        assert_eq!(bus.read32(ch).unwrap() & 1 << 4, 0, "PARA_UP clears itself");
        bus.write32(ch + 8, 100 << 4).unwrap();                       // ledc_set_duty, no update
        assert!(!pin(&bus), "the old duty stays in effect");
        bus.write32(ch + 0xc, 1 << 31).unwrap();                      // DUTY_START
        assert!(pin(&bus));
        bus.write32(ch + 0xa0, 1 << 23).unwrap();                     // timer 0 paused: idle level 0
        assert!(!pin(&bus));
        bus.write32(ch + 0xa0, 0).unwrap();
        assert!(pin(&bus));
        bus.write32(GPIO_BASE + 0xaf4 + 8 * 4, 126 | 1 << 9).unwrap(); // OUT_INV_SEL
        assert!(!pin(&bus));
    }

    /// The host PWM snapshot (`pwm_output`, the bridge contract): a routed
    /// LEDC channel reports its timer frequency and in-effect duty; the
    /// matrix invert flips the duty, and SIG_OUT_EN=0 reports no snapshot.
    #[test]
    fn ledc_pwm_snapshot_reports_frequency_and_duty() {
        use crate::pads::{GPIO_BASE, IO_MUX_BASE};
        use emu_core::Bus;
        let mut bus = SocBus::new(1 << 20, [0; 6]);
        let ch = LEDC_BASE[0];
        bus.write32(IO_MUX_BASE + 8 * 4, 0x1200).unwrap();
        bus.write32(GPIO_BASE + 0x38, 1 << 8).unwrap();
        bus.write32(GPIO_BASE + 0xaf4 + 8 * 4, 126).unwrap();
        bus.write32(crate::ledc::CLK_CTRL, 2 << 3).unwrap(); // group0 source PLL_F80M
        bus.write32(ch + 0xa0, 8 | (800 << 5) | (1 << 26)).unwrap(); // timer0: 8-bit, divider 800/256
        bus.write32(ch + 8, 64 << 4).unwrap(); // duty 25% of 256
        bus.write32(ch + 0xc, 1 << 31).unwrap(); // DUTY_START
        bus.write32(ch, 1 << 2 | 1 << 4).unwrap(); // SIG_OUT_EN | PARA_UP
        assert_eq!(esp_soc::SocBus::pwm_output(&bus, 8), Some((100_000.0, 16384)), "80 MHz / 3.125 / 256 = 100 kHz, 25% duty");
        bus.write32(GPIO_BASE + 0xaf4 + 8 * 4, 126 | 1 << 9).unwrap(); // OUT_INV_SEL
        assert_eq!(esp_soc::SocBus::pwm_output(&bus, 8), Some((100_000.0, 65535 - 16384)));
        bus.write32(ch, 1 << 4).unwrap(); // SIG_OUT_EN clear
        assert_eq!(esp_soc::SocBus::pwm_output(&bus, 8), None);
        assert_eq!(esp_soc::SocBus::pwm_output(&bus, 9), None, "unrouted pin has no snapshot");
    }

    /// A board that records the RMT frames delivered to it.
    type RmtFrames = std::sync::Arc<std::sync::Mutex<Vec<(u8, Vec<bool>)>>>;
    struct RmtBoard(RmtFrames);
    impl esp_soc::BoardModel for RmtBoard {
        fn name(&self) -> &'static str { "rmt-test" }
        fn rmt_frame(&mut self, pin: u8, bits: &[bool]) { self.0.lock().unwrap().push((pin, bits.to_vec())); }
    }

    /// RMT TX channel 0 symbols {35 high,15 low} then {15 high,35 low} decode
    /// to bits [1,0] at the board pin the matrix routes RMT_SIG_OUT0 (246) to,
    /// with TX_END on source 22.
    #[test]
    fn rmt_tx_frame_reaches_the_routed_board_pin() {
        use crate::pads::{GPIO_BASE, IO_MUX_BASE};
        use emu_core::Bus;
        let frames = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut bus = SocBus::new(1 << 20, [0; 6]);
        bus.board = Box::new(RmtBoard(frames.clone()));
        let rmt = crate::counters::RMT;
        bus.write32(IO_MUX_BASE + 5 * 4, 0x1200).unwrap();
        bus.write32(GPIO_BASE + 0x38, 1 << 5).unwrap();
        bus.write32(GPIO_BASE + 0xaf4 + 5 * 4, crate::counters::RMT_SIG0).unwrap();
        bus.write32(rmt + 0x800, (15 << 16) | 0x8000 | 35).unwrap(); // 35 high, 15 low: bit 1
        bus.write32(rmt + 0x804, (35 << 16) | 0x8000 | 15).unwrap(); // 15 high, 35 low: bit 0
        bus.write32(rmt + 0x78, 1).unwrap();                         // INT_ENA TX_END CH0
        bus.write32(rmt + 0x20, 1 << 16 | 1).unwrap();               // CH0: one block, TX_START
        bus.tick(2000);
        assert_eq!(*frames.lock().unwrap(), [(5, vec![true, false])]);
        assert_eq!(bus.read32(rmt + 0x70).unwrap() & 1, 1, "INT_RAW TX_END_CH0");
        assert!(bus.inner.peripheral_irqs().sources().contains(&(crate::counters::RMT_SOURCE, true)));
    }

    /// RMT RX channel 0 (hardware CH4) on GPIO6 through the matrix
    /// (RMT_SIG_IN0_IDX 246): an idle-high baseline, a 3-tick low pulse and a
    /// 2-tick high pulse pack one symbol at the idle timeout, with RX_END.
    #[test]
    fn rmt_rx_pulse_packs_a_symbol_and_ends() {
        use crate::pads::{GPIO_BASE, IO_MUX_BASE};
        use emu_core::Bus;
        let mut bus = SocBus::new(1 << 20, [0; 6]);
        let rmt = crate::counters::RMT;
        // One RMT tick is cpu_per_apb (320/80) * div 1 = 4 CPU cycles here.
        bus.write32(IO_MUX_BASE + 6 * 4, 0x200).unwrap(); // GPIO6 input enabled
        bus.write32(GPIO_BASE + 0x2f4 + 4 * crate::counters::RMT_SIG0, 6 | 1 << 9).unwrap();
        bus.write32(rmt + 0x30, 1 << 24 | 10 << 8 | 1).unwrap(); // CH4: 1 block, idle thres 10, div 1
        bus.write32(rmt + 0x78, 1 << 16).unwrap();               // INT_ENA RX_END_CH0
        bus.write32(rmt + 0x34, 1 << 3 | 1).unwrap();            // MEM_OWNER HW, RX_EN
        let feed = |bus: &mut SocBus, level: bool, ticks: u32| {
            bus.inner.pads.set_input(6, Some(level)).unwrap();
            bus.tick(4 * ticks);
        };
        feed(&mut bus, true, 2);
        feed(&mut bus, false, 3);
        feed(&mut bus, true, 2);
        assert_eq!(bus.inner.rmt.int_raw & (1 << 16), 0, "not yet idle-timed-out");
        feed(&mut bus, true, 8);
        assert_eq!(bus.inner.rmt.mem[esp_periph::rmt::RX_MEM_BASE], 3 | (10 << 16) | (1 << 31), "low 3, high timed out at 10");
        assert_ne!(bus.inner.rmt.int_raw & (1 << 16), 0, "RX_END");
        assert!(bus.inner.peripheral_irqs().sources().contains(&(crate::counters::RMT_SOURCE, true)));
    }

    /// PCNT0 unit 0 channel 0 on GPIO8 through the matrix (FUNC_IN_SEL_CFG for
    /// PCNT0_SIG_CH0_IN0_IDX 141, gpio_sig_map.h:291): falling edges increment
    /// (NEG_MODE 1), the third reaches H_LIM 3, clears the count and raises
    /// the unit interrupt on source 114.
    #[test]
    fn pcnt_counts_matrix_pulses_to_the_high_limit() {
        use crate::pads::{GPIO_BASE, IO_MUX_BASE};
        use emu_core::Bus;
        let mut bus = SocBus::new(1 << 20, [0; 6]);
        let pcnt0 = crate::counters::PCNT[0];
        bus.write32(IO_MUX_BASE + 8 * 4, 0x200).unwrap(); // GPIO8 input enabled
        bus.write32(GPIO_BASE + 0x2f4 + 4 * 141, 8 | 1 << 9).unwrap();
        bus.write32(pcnt0, (1 << 16) | (1 << 12)).unwrap(); // U0 CH0 NEG_MODE inc, H_LIM_EN
        bus.write32(pcnt0 + 8, 3).unwrap();                  // U0_CONF2: H_LIM 3
        bus.write32(pcnt0 + 0x58, 1).unwrap();               // INT_ENA U0
        bus.inner.pads.set_input(8, Some(true)).unwrap();
        bus.tick(16);
        for fall in 1..=3u32 {
            bus.inner.pads.set_input(8, Some(false)).unwrap();
            bus.tick(16);
            if fall < 3 {
                assert_eq!(bus.read32(pcnt0 + 0x40), Ok(fall), "count after {fall} pulses");
                assert!(!bus.inner.pcnt[0].irq());
            }
            bus.inner.pads.set_input(8, Some(true)).unwrap();
            bus.tick(16);
        }
        assert_eq!(bus.read32(pcnt0 + 0x40), Ok(0), "H_LIM clears the count");
        assert_eq!(bus.read32(pcnt0 + 0x50), Ok(1), "INT_RAW U0");
        assert_eq!(bus.read32(pcnt0 + 0x60), Ok(1 << 5), "STATUS H_LIM_LAT");
        assert!(bus.inner.peripheral_irqs().sources().contains(&(crate::counters::PCNT_SOURCE[0], true)));
        bus.write32(pcnt0 + 0x5c, 1).unwrap();
        assert!(!bus.inner.pcnt[0].irq(), "INT_CLR clears");
    }

    /// MCPWM0 timer 0 (prescale 159, period 19999) from PLL_F160M with
    /// operator 0 generator A comparing at 1500: the duty is 0 until the
    /// first wrap latches the compare, then 1500/20000 (4915/65535) at 50 Hz,
    /// the routed pin follows, and the compare interrupt (source 14) rises.
    #[test]
    fn mcpwm_compare_latches_at_wrap_and_drives_the_pin() {
        use crate::pads::{GPIO_BASE, IO_MUX_BASE};
        use emu_core::Bus;
        let mut bus = SocBus::new(1 << 20, [0; 6]);
        let pwm = crate::counters::MCPWM[0];
        assert_eq!(bus.inner.mcpwm[0].output(0, false), None, "unclocked");
        bus.write32(crate::counters::MCPWM_CTRL[0], 1 | 1 << 5 | 2 << 3).unwrap(); // APB+CLK_EN, PLL_F160M
        assert!(bus.inner.mcpwm[0].clock_on());
        bus.write32(pwm, 159 | 19999 << 8).unwrap();        // TIMER0_CFG0
        bus.write32(pwm + 4, 2 | 1 << 3).unwrap();          // TIMER0_CFG1: start up-count, MOD up
        bus.write32(pwm + 0x38, 1).unwrap();                // GEN0_STMP_CFG: cmpA update on TEZ
        bus.write32(pwm + 0x3c, 1500).unwrap();             // GEN0_TSTMP_A
        bus.write32(pwm + 0x4c, 2 | 1 << 4).unwrap();       // GEN0_A: empty set, cmpA clear->high ticks
        bus.write32(pwm + 0x10c, 1 << 15).unwrap();         // INT_ENA: operator0 cmpA
        assert_eq!(bus.inner.mcpwm[0].output(0, false), Some((50.0, 0)), "compare not latched yet");
        // Route PWM0_CH0_A (signal 89) to GPIO4 and switch its clock on first.
        bus.write32(IO_MUX_BASE + 4 * 4, 0x1200).unwrap();
        bus.write32(GPIO_BASE + 0x38, 1 << 4).unwrap();
        bus.write32(GPIO_BASE + 0xaf4 + 4 * 4, 89).unwrap();
        assert_eq!(bus.pin_levels >> 4 & 1, 0, "duty 0: pin low");
        bus.tick(6_400_000); // one period: 160 * 20000 source cycles at 160 MHz
        assert_eq!(bus.inner.mcpwm[0].output(0, false), Some((50.0, 4915)), "compare latched at the wrap");
        assert_ne!(bus.pin_levels >> 4 & 1, 0, "duty above zero: pin high");
        assert!(bus.inner.peripheral_irqs().sources().contains(&(crate::counters::MCPWM_SOURCE[0], true)));
    }

    /// The host PWM snapshot for an MCPWM generator (`pwm_output`, the bridge
    /// contract the runner's LED/servo models read, as on the C5/P4): MCPWM0
    /// operator 0 generator A (PWM0_CH0_A, gpio_sig_map.h signal 89) routed to
    /// GPIO4 reports 50 Hz with duty 0 until the compare latches at the wrap,
    /// then 1500/20000 (4915/65535, a 1500 us servo pulse); the matrix invert
    /// flips the duty. MCPWM2's non-contiguous signal 86 on GPIO5 reports the
    /// same snapshot from its own group.
    #[test]
    fn mcpwm_pwm_snapshot_reports_frequency_duty_and_servo_pulse() {
        use crate::pads::{GPIO_BASE, IO_MUX_BASE};
        use emu_core::Bus;
        use esp_soc::SocBus as _;
        let mut bus = SocBus::new(1 << 20, [0; 6]);
        let setup = |bus: &mut SocBus, inst: usize, pin: usize, signal: u32| {
            let pwm = crate::counters::MCPWM[inst];
            bus.write32(crate::counters::MCPWM_CTRL[inst], 1 | 1 << 5 | 2 << 3).unwrap(); // APB+CLK_EN, PLL_F160M
            bus.write32(pwm, 159 | 19999 << 8).unwrap();        // TIMER0_CFG0
            bus.write32(pwm + 4, 2 | 1 << 3).unwrap();          // TIMER0_CFG1: start up-count, MOD up
            bus.write32(pwm + 0x38, 1).unwrap();                // GEN0_STMP_CFG: cmpA update on TEZ
            bus.write32(pwm + 0x3c, 1500).unwrap();             // GEN0_TSTMP_A
            bus.write32(pwm + 0x4c, 2 | 1 << 4).unwrap();       // GEN0_A: empty set, cmpA clear
            bus.write32(IO_MUX_BASE + 4 * pin as u32, 0x1200).unwrap();
            bus.write32(GPIO_BASE + 0x38, 1u32 << pin).unwrap();
            bus.write32(GPIO_BASE + 0xaf4 + 4 * pin as u32, signal).unwrap();
        };
        setup(&mut bus, 0, 4, 89);
        setup(&mut bus, 2, 5, 86);
        assert_eq!(bus.pwm_output(4), Some((50.0, 0)), "compare not latched yet");
        assert_eq!(bus.pin_levels >> 4 & 1, 0, "duty 0: pin low");
        assert_eq!(bus.pwm_output(9), None, "unrouted pin has no snapshot");
        bus.tick(6_400_000); // one period: 160 * 20000 source cycles at 160 MHz
        let (hz, duty) = bus.pwm_output(4).expect("MCPWM0 snapshot after the wrap");
        assert_eq!((hz, duty), (50.0, 4915), "1500/20000 of 65535 at 50 Hz");
        let pulse_us = f64::from(duty) / 65535.0 / hz * 1e6;
        assert!((pulse_us - 1500.0).abs() < 2.0, "servo pulse {pulse_us} us");
        assert_ne!(bus.pin_levels >> 4 & 1, 0, "duty above zero: pin high");
        assert_eq!(bus.pwm_output(5), Some((50.0, 4915)), "MCPWM2 signal 86 snapshot");
        bus.write32(GPIO_BASE + 0xaf4 + 4 * 4, 89 | 1 << 9).unwrap(); // OUT_INV_SEL
        assert_eq!(bus.pwm_output(4), Some((50.0, 65535 - 4915)), "matrix invert flips the duty");
        bus.write32(GPIO_BASE + 0xaf4 + 4 * 4, 256).unwrap(); // GPIO output register, no matrix signal
        assert_eq!(bus.pwm_output(4), None, "unrouted: no snapshot");
    }

    /// A duty change started with a byte store runs on the machine's rounds: it bounds the idle
    /// skip, ends with its interrupt at its own cycle, and then leaves the rounds alone (`timed`),
    /// or to a TIMG timer that still counts.
    #[test]
    fn ledc_duty_change_runs_on_the_rounds_and_bounds_the_idle_skip() {
        use emu_core::Bus;
        use esp_soc::SocBus as _;
        let mut bus = SocBus::new(1 << 20, [0; 6]);
        let g = LEDC_BASE[0];
        // LEDC0 from PLL_F80M; timer 1 at 8 bits and 100 kHz (a period of 3200 cycles); channel 1 on it.
        bus.write32(crate::ledc::CLK_CTRL, 2 << 3).unwrap();
        bus.write32(g + 0xa8, 8 | 800 << 5 | 1 << 26).unwrap();
        bus.write32(g + 0x14, 1 | 1 << 2).unwrap();
        bus.write32(g + 0xc8, 1 << 5).unwrap(); // INT_ENA: DUTY_CHNG_END_CH1
        bus.write32(g + 0x14 + 8, 0).unwrap();
        bus.write32(g + 0x104, 1).unwrap(); // one range: up by 1, every period, 3 times
        bus.write32(g + 0x440, 1 | 1 << 1 | 1 << 11 | 3 << 21).unwrap();
        assert_eq!(bus.timed, 0); assert_eq!(bus.next_deadline(), None);
        bus.write8(g + 0x14 + 0xc + 3, 0x80).unwrap(); // CONF1.DUTY_START
        assert_eq!(bus.timed, LEDC_RUNS); assert_eq!(bus.next_deadline(), Some(3200));
        bus.tick(3 * 3200 - 1); assert!(!bus.inner.ledc.irqs()[0]);
        bus.tick(1); assert!(bus.inner.ledc.irqs()[0]);
        assert_eq!(bus.read32(g + 0x14 + 0x10).unwrap(), 3 << 4);
        assert_eq!(bus.timed, 0); assert_eq!(bus.next_deadline(), None);
        // Again, with TIMG0 T0 counting to an alarm 50 us (16000 cycles) away, and DUTY_START in a
        // halfword store (stores of all three widths renew `timed`).
        bus.write32(crate::mwdt::CLOCKS[0], 0x1b1).unwrap(); one_shot(&mut bus, 0, 0, 2_000);
        assert_eq!(bus.timed, TIMG_COUNTS);
        bus.write16(g + 0x14 + 0xc + 2, 0x8000).unwrap();
        assert_eq!(bus.timed, LEDC_RUNS | TIMG_COUNTS); assert_eq!(bus.next_deadline(), Some(3200));
        bus.tick(3 * 3200);
        assert_eq!(bus.timed, TIMG_COUNTS); assert_eq!(bus.next_deadline(), Some(16_000 - 3 * 3200));
    }

    #[test]
    fn software_reset_latches_cause_0x0c() {
        use emu_core::Bus;
        let mut bus = SocBus::new(1 << 20, [0; 6]);
        assert_eq!(bus.reset_cause, esp_periph::RST_POWERON);
        // esp_cpu_reset → LP_AONCLKRST_HPCORE0_SW_RESET (bit 20) via ResetControl.
        bus.write32(crate::reset::BASE, 0x4001_0000 | (1 << 20)).unwrap();
        assert!(bus.inner.reset.request.is_some());
        bus.poll_chip_reset();
        assert!(bus.sw_reset);
        assert_eq!(bus.reset_cause, esp_periph::RST_SW_CPU);
        let cause = esp_soc::SocBus::reboot(&mut bus, [0; 6]);
        assert_eq!(cause, esp_periph::RST_SW_CPU);
        assert_eq!(bus.reset_cause, esp_periph::RST_SW_CPU);
        let raw = bus.read32(crate::interrupts::RESET_CAUSE0).unwrap();
        assert_eq!((raw >> 1) & 0x3f, esp_periph::RST_SW_CPU);
    }

    /// A chip reset keeps the host's audio capture (`--wav` writes what came before it too) and
    /// `keep_audio`, as on the S3 and P4; the controllers themselves are fresh.
    #[test]
    fn a_reset_keeps_the_audio_capture() {
        let mut bus = SocBus::new(1 << 20, [0; 6]);
        esp_soc::SocBus::keep_audio(&mut bus);
        bus.inner.i2s[0].capture(&[1, 2, 3]); bus.inner.i2s[1].capture(&[4]);
        bus.inner.i2s[0].int_ena = 0xf;
        esp_soc::SocBus::reboot(&mut bus, [0; 6]);
        assert_eq!(esp_soc::SocBus::audio(&bus).0, [1, 2, 3]);
        assert_eq!(esp_soc::SocBus::audio_frames(&bus), 3);
        let i = &bus.inner.i2s;
        assert_eq!((&i[1].pcm[..], i[1].frames_out), (&[4][..], 1));
        assert!(i[0].keep_pcm && i[1].keep_pcm, "--wav still keeps everything");
        assert_eq!(i[0].int_ena, 0, "the controller itself is reset");
    }

    #[test]
    fn uart_store_reaches_console_through_machine_bus() {
        use emu_core::Bus;
        let mut bus = SocBus::new(1 << 20, [0; 6]);
        // Write 'A' to UART0 FIFO (THR at offset 0) the same way guest stores do.
        bus.write32(bus::UART0_BASE, b'A' as u32).unwrap();
        let cons = esp_soc::SocBus::console_take(&mut bus);
        assert_eq!(cons[1], b"A");
    }

    /// GP-SPI2 at DR_REG_GPSPI2_BASE reaches the Mosaico's CO5300 the way esp_lcd_co5300 talks
    /// to it in QSPI mode: a 32-bit address phase (0x02 command / 0x32 pixel write, then the DCS
    /// command byte) and data from the W buffer, the panel powered by GPIO 60 low and out of reset.
    #[test]
    fn gpspi2_qspi_transfers_reach_the_mosaico_panel() {
        use crate::pads::{GPIO_BASE, IO_MUX_BASE};
        use emu_core::Bus;
        let mut bus = SocBus::new(1 << 20, [0; 6]);
        bus.board = crate::board::make_board("mosaico").unwrap();
        for pin in [44u32, 60] { bus.write32(IO_MUX_BASE + 4 * pin, 0x1200).unwrap(); }
        bus.write32(GPIO_BASE + 0x14, 1 << (44 - 32)).unwrap();           // RESET high, power enable low
        bus.write32(GPIO_BASE + 0x44, 1 << (44 - 32) | 1 << (60 - 32)).unwrap();
        let spi = bus::GPSPI2;
        let send = |bus: &mut SocBus, lead: u32, cmd: u32, data: &[u8]| {
            bus.write32(spi + 0x10, 1 << 30 | if data.is_empty() { 0 } else { 1 << 27 | 1 << 13 }).unwrap();
            bus.write32(spi + 0x14, 31 << 27).unwrap();
            bus.write32(spi + 0x04, lead << 24 | cmd << 8).unwrap();
            bus.write32(spi + 0x1c, (data.len() as u32 * 8).max(1) - 1).unwrap();
            for (i, w) in data.chunks(4).enumerate() {
                let mut b = [0u8; 4]; b[..w.len()].copy_from_slice(w);
                bus.write32(spi + 0x98 + 4 * i as u32, u32::from_le_bytes(b)).unwrap();
            }
            bus.write32(spi, 1 << 24).unwrap();
            assert_eq!(bus.read32(spi).unwrap() & 1 << 24, 0, "USR done");
        };
        // Sleep out and display on, which a firmware sends after reset before the glass shows frame memory.
        send(&mut bus, 0x02, 0x11, &[]);
        send(&mut bus, 0x02, 0x29, &[]);
        send(&mut bus, 0x02, 0x2a, &[0, 10, 0, 11]);
        send(&mut bus, 0x02, 0x2b, &[0, 20, 0, 20]);
        send(&mut bus, 0x32, 0x2c, &[0xf8, 0x00, 0x07, 0xe0]);
        let (w, h, frame, written) = bus.board.display().unwrap();
        assert_eq!((w, h, written), (480, 480, 2));
        assert_eq!(&frame[20 * 480 + 10..20 * 480 + 12], [0xf800, 0x07e0]);
        assert_ne!(bus.inner.spi2.int_raw & 1 << 12, 0, "TRANS_DONE");
        // GPIO 60 high cuts the panel's supply: the next window is not taken
        bus.write32(GPIO_BASE + 0x14, 1 << (60 - 32)).unwrap();
        send(&mut bus, 0x32, 0x2c, &[0x12, 0x34]);
        assert_eq!(bus.board.display().unwrap().3, 0, "an unpowered panel lost its RAM");
    }

    /// TIMER_EN-paced DIGI conversions drain into the LP-AHB-GDMA IN chain on trigger 0
    /// in the tick that queued them: 4 words fill the SUC_EOF descriptor (IN_DONE|SUC_EOF).
    #[test]
    fn digi_timer_words_drain_to_lp_gdma_in_the_same_tick() {
        use emu_core::Bus;
        use esp_periph::AnalogSource;
        let mut bus = SocBus::new(1 << 20, [0; 6]);
        let (desc, buf) = (bus::SRAM_BASE + 0x1000, bus::SRAM_BASE + 0x1100);
        bus.write32(desc, (1 << 31) | (1 << 30) | 16).unwrap();
        bus.write32(desc + 4, buf).unwrap();
        bus.write32(desc + 8, 0).unwrap();
        let c = &mut bus.inner.lp_dma.gdma.inp[0];
        (c.peri_sel, c.conf1, c.desc, c.running) = (0, 1 << 12, desc, true); // ADC0 trigger 0, CHECK_OWNER
        bus.inner.adc.analog.set(42, AnalogSource::Const(3.3)); // ADC1 ch0
        let adc = crate::analog_sensors::ADC_BASE;
        bus.write32(adc + 0x1c, 0).unwrap(); // item0: ch0
        bus.write32(adc, 1 << 2).unwrap(); // TRIGGER_MODE=SCAN (HAL continuous-DMA mode), PATT_LEN 0, no START pass
        bus.write32(adc + 0x08, (1 << 24) | (2 << 12)).unwrap(); // CTRL2 TIMER_EN, TARGET 2
        bus.tick(8); // 4 paced conversions, drained by the tick's adc_dma_step
        for i in 0..4 {
            assert_eq!(bus.read32(buf + 4 * i).unwrap(), 0xfff, "word {i} timed DIGI conversion in SRAM");
        }
        let c = &bus.inner.lp_dma.gdma.inp[0];
        assert_eq!(c.int_raw & 0b11, 0b11, "IN_DONE|IN_SUC_EOF");
        assert_eq!(c.eof_desc, desc);
        assert!(!c.running, "the chain ends at the null link");
        assert_eq!(bus.inner.adc.digi_fifo_len(), 0, "the FIFO drained");
    }

    /// A host raw count on ADC1 ch0 (GPIO42) is what the guest's timed DIGI conversion reads.
    #[test]
    fn adc_set_raw_feeds_the_saradc_guest_reads() {
        use emu_core::Bus;
        let mut bus = SocBus::new(1 << 20, [0; 6]);
        assert!(esp_soc::SocBus::adc_set_raw(&mut bus, 42, 1234), "ADC1 ch0 = GPIO42");
        assert!(!esp_soc::SocBus::adc_set_raw(&mut bus, 41, 1), "GPIO41 is not an ADC pad");
        assert!(!esp_soc::SocBus::adc_set_raw(&mut bus, 58, 1), "GPIO58 is not an ADC pad");
        assert!(!esp_soc::SocBus::adc_set_raw(&mut bus, 42, 4096), "past the 12-bit count");
        let adc = crate::analog_sensors::ADC_BASE;
        bus.write32(adc + 0x1c, 0).unwrap(); // item0: ch0
        bus.write32(adc, 1 << 2).unwrap(); // TRIGGER_MODE=SCAN, PATT_LEN 0
        bus.write32(adc + 0x08, (1 << 24) | (2 << 12)).unwrap(); // CTRL2 TIMER_EN, TARGET 2
        bus.tick(2); // one paced conversion
        assert_eq!(bus.read32(adc + 0x40).unwrap() & 0xfff, 1234, "SAR1_DATA_STATUS data field");
        assert_eq!(esp_soc::SocBus::adc_observation(&bus, 42).unwrap().raw, 1234);
        assert!(esp_soc::SocBus::adc_observation(&bus, 41).is_none());
    }

    /// The host touch seam (the S3 shape): GPIO6..19 are the S31 touch pads
    /// (channel n = GPIO 6+n), a script/wasm touch on GPIO6 drives pad0's
    /// measured count to the touched value, and non-pads are refused.
    #[test]
    fn touch_host_seam_drives_s31_pad_counts() {
        use emu_core::Bus as _;
        let mut bus = SocBus::new(1 << 20, [0; 6]);
        assert!(esp_soc::SocBus::has_touch_pad(&bus, 6) && esp_soc::SocBus::has_touch_pad(&bus, 19));
        assert!(!esp_soc::SocBus::has_touch_pad(&bus, 5) && !esp_soc::SocBus::has_touch_pad(&bus, 20) && !esp_soc::SocBus::has_touch_pad(&bus, 0));
        let (aon, sens) = (crate::analog_sensors::TOUCH_AON_BASE, crate::analog_sensors::TOUCH_SENS_BASE);
        let measure = |bus: &mut SocBus| {
            bus.write32(aon + 0x44, 0b11).unwrap(); // TOUCH_START pads 0,1
            bus.write32(aon + 0x40, (1 << 29) | (1 << 31)).unwrap(); // FSM_EN | START_FORCE
        };
        esp_soc::SocBus::set_touch_input(&mut bus, 6, true); // GPIO6 = pad0
        measure(&mut bus);
        assert_eq!(bus.read32(sens + 0x14).unwrap() & 0xffff, 300, "touched pad0 count");
        assert_eq!(bus.read32(sens + 0x18).unwrap() & 0xffff, 1000, "untouched pad1 count");
        assert_ne!(bus.read32(sens).unwrap() & (1 << 2), 0, "ACTIVE raw bit");
        esp_soc::SocBus::set_touch_input(&mut bus, 6, false);
        measure(&mut bus);
        assert_eq!(bus.read32(sens + 0x14).unwrap() & 0xffff, 1000, "released pad0 count");
        assert_eq!(bus.read32(sens).unwrap() & (1 << 2), 0, "ACTIVE clears");
        // A non-pad GPIO drives nothing: pad14 (the model's last STATUS
        // register) stays at the untouched count even though GPIO20 was
        // "touched" through the seam.
        esp_soc::SocBus::set_touch_input(&mut bus, 20, true);
        bus.write32(aon + 0x44, 0).unwrap(); // all pads
        bus.write32(aon + 0x40, (1 << 29) | (1 << 31)).unwrap();
        assert_eq!(bus.read32(sens + 0x14 + 4 * 14).unwrap() & 0xffff, 1000, "GPIO20 is not a touch pad");
    }

    /// MISO by DMA fills the AXI-GDMA IN chain of SPI2's trigger 1; only the descriptor holding the
    /// last byte comes back with SUC_EOF.
    #[test]
    fn gpspi2_rx_dma_ends_the_in_chain_at_its_last_byte() {
        use emu_core::Bus;
        struct Miso;
        impl esp_soc::BoardModel for Miso {
            fn name(&self) -> &'static str { "miso" }
            fn spi_transfer(&mut self, _: u8, _: &[u8], n: usize) -> Vec<u8> { (0..n).map(|i| 0x50 + i as u8).collect() }
        }
        let mut bus = SocBus::new(1 << 20, [0; 6]);
        bus.board = Box::new(Miso);
        let (desc, buf) = (bus::SRAM_BASE + 0x1000, bus::SRAM_BASE + 0x1100);
        for i in 0..2 {
            bus.write32(desc + 12 * i, 4 | 1 << 31).unwrap();
            bus.write32(desc + 12 * i + 4, buf + 4 * i).unwrap();
            bus.write32(desc + 12 * i + 8, if i == 0 { desc + 12 } else { 0 }).unwrap();
        }
        let ch = &mut bus.inner.axi_dma.gdma.inp[0];
        (ch.peri_sel, ch.desc, ch.running) = (1, desc, true);
        let spi = bus::GPSPI2;
        bus.write32(spi + 0x30, 1 << 27).unwrap();                         // DMA_RX_ENA
        bus.write32(spi + 0x10, 1 << 28).unwrap();                         // MISO only
        bus.write32(spi + 0x1c, 6 * 8 - 1).unwrap();
        bus.write32(spi, 1 << 24).unwrap();
        assert_eq!((bus.read32(buf).unwrap(), bus.read32(buf + 4).unwrap() & 0xffff), (0x5352_5150, 0x5554));
        assert_eq!(bus.read32(desc).unwrap(), 4 | 4 << 12, "full, owner CPU, no EOF");
        assert_eq!(bus.read32(desc + 12).unwrap(), 4 | 2 << 12 | 1 << 30, "length 2, SUC_EOF");
    }

    /// esp-hal 1.2.3 `OneShotTimer::schedule` on TIMG `group`'s timer `t`, through the bus: stop
    /// it, clear its interrupt, LOAD 0, the alarm in ticks, then EN and ALARM_EN (divider 2).
    fn one_shot(bus: &mut SocBus, group: usize, t: u32, ticks: u32) {
        use emu_core::Bus;
        let (base, tn) = (crate::mwdt::BASES[group], crate::mwdt::BASES[group] + 0x24 * t);
        bus.write32(tn, 0x6000_2000).unwrap(); bus.write32(base + 0x7c, 1 << t).unwrap();
        for (off, v) in [(0x18, 0), (0x1c, 0), (0x20, 1), (0x10, ticks), (0x14, 0)] { bus.write32(tn + off, v).unwrap(); }
        bus.write32(tn, 0x4000_2000 | 1 << 31 | 1 << 10).unwrap();
    }

    /// esp-rtos 0.4's time driver on TIMG0 T0 (esp-hal 1.2.3): PLL_F80M, divider 2, one-shot
    /// alarms. The alarm bounds the machine's idle skip, raises source 25 at its own cycle, and an
    /// alarm armed at the counter (a wake-up already due) fires on the next tick.
    #[test]
    fn timg0_t0_alarm_bounds_the_idle_skip_and_raises_source_25() {
        use emu_core::Bus;
        use esp_soc::SocBus as _;
        let t0 = crate::mwdt::BASES[0];
        let mut bus = SocBus::new(1 << 20, [0; 6]);
        assert_eq!(bus.next_deadline(), None, "nothing armed");
        bus.write32(crate::mwdt::CLOCKS[0], 0x1b1).unwrap();
        bus.write32(t0 + 0x70, 1).unwrap(); // INT_ENA T0
        let pending = |bus: &mut SocBus| bus.read32(crate::interrupts::MATRIX_BASE + 0x2a8).unwrap() >> 25 & 1 != 0;
        one_shot(&mut bus, 0, 0, 40_000); // 1 ms at 40 MHz (80 MHz / 2)
        assert_eq!(bus.next_deadline(), Some(TIME_HZ / 1000));
        bus.tick(320_000 - 1); assert!(!pending(&mut bus));
        bus.tick(1); assert!(pending(&mut bus)); assert_eq!(bus.inner.peripheral_irqs().timers, 1);
        assert_eq!(bus.next_deadline(), None, "a one-shot alarm disarms itself");
        one_shot(&mut bus, 0, 0, 0);
        assert!(!pending(&mut bus)); assert_eq!(bus.next_deadline(), Some(1));
        bus.tick(1); assert!(pending(&mut bus));
        // Stopped (EN clear), or reset with the group (RST_EN), the timers leave the machine's
        // rounds alone again.
        bus.write32(t0, 0x6000_2000).unwrap(); assert_eq!(bus.timed, 0);
        one_shot(&mut bus, 0, 0, 40_000); assert_eq!(bus.timed, TIMG_COUNTS);
        bus.write32(crate::mwdt::CLOCKS[0], 0x1b3).unwrap(); assert_eq!(bus.timed, 0);
        assert_eq!(bus.next_deadline(), None);
    }

    /// TIMG1's alarms raise their own sources (T0 28, T1 29), each at its own cycle, and the
    /// machine's deadline is the earliest alarm of both groups.
    #[test]
    fn timg1_alarms_raise_sources_28_and_29_before_a_later_timg0_alarm() {
        use emu_core::Bus;
        use esp_soc::SocBus as _;
        let mut bus = SocBus::new(1 << 20, [0; 6]);
        for g in 0..2 { bus.write32(crate::mwdt::CLOCKS[g], 0x1b1).unwrap(); bus.write32(crate::mwdt::BASES[g] + 0x70, 3).unwrap(); }
        // Sources 25 to 29, in bits 0 to 4: TIMG0 T0, T1, WDT, TIMG1 T0, T1.
        let pending = |bus: &mut SocBus| bus.read32(crate::interrupts::MATRIX_BASE + 0x2a8).unwrap() >> 25 & 0x1f;
        one_shot(&mut bus, 0, 0, 120_000); // TIMG0 T0, 3 ms
        one_shot(&mut bus, 1, 1, 40_000); // TIMG1 T1, 1 ms
        assert_eq!(bus.next_deadline(), Some(TIME_HZ / 1000), "TIMG1 T1's alarm, not TIMG0's");
        bus.tick(320_000 - 1); assert_eq!(pending(&mut bus), 0);
        bus.tick(1); assert_eq!(pending(&mut bus), 1 << 4, "TIMG1 T1 is source 29");
        bus.write32(crate::mwdt::BASES[1] + 0x7c, 2).unwrap(); assert_eq!(pending(&mut bus), 0);
        one_shot(&mut bus, 1, 0, 40_000); // TIMG1 T0, 1 ms from now
        assert_eq!(bus.next_deadline(), Some(TIME_HZ / 1000), "TIMG1 T0's alarm, not TIMG0's");
        bus.tick(320_000 - 1); assert_eq!(pending(&mut bus), 0);
        bus.tick(1); assert_eq!(pending(&mut bus), 1 << 3, "TIMG1 T0 is source 28");
        assert_eq!(bus.next_deadline(), Some(TIME_HZ / 1000), "the rest of TIMG0 T0's");
        bus.tick(320_000); assert_eq!(pending(&mut bus), 1 << 3 | 1);
    }

    /// A TWDT-shaped guest program through the machine bus: MWDT0 stage0
    /// (interrupt, 3 XTAL ticks) then stage1 (system reset, 2 more) when the
    /// spinning task never feeds. The watchdog alone puts TIMG on the timed
    /// set, bounds the idle skip, and latches the MWDT reset cause.
    #[test]
    fn mwdt_twdt_stages_fire_on_the_machine_tick() {
        use emu_core::Bus as _;
        use esp_soc::SocBus as _;
        let mut bus = SocBus::new(1 << 20, [0; 6]);
        let t0 = crate::mwdt::BASES[0];
        bus.write32(crate::mwdt::CLOCKS[0], 0x921).unwrap(); // APB + T0/T1/WDT clk_en, src sel 0
        bus.write32(t0 + 0x64, 0x50d8_3aa1).unwrap(); // WDTWPROTECT unlock
        bus.write32(t0 + 0x50, 3).unwrap(); // WDT0 hold
        bus.write32(t0 + 0x54, 2).unwrap(); // WDT1 hold
        bus.write32(t0 + 0x48, (1 << 31) | (1 << 29) | (3 << 27) | (1 << 22)).unwrap(); // EN | STG0 int | STG1 sys-reset | CONF_UPDATE
        bus.write32(t0 + 0x70, 4).unwrap(); // INT_ENA WDT
        bus.write32(t0 + 0x60, 0).unwrap(); // WDTFEED
        assert_eq!(bus.timed, TIMG_COUNTS, "the watchdog alone times the rounds");
        assert_eq!(bus.next_deadline(), Some(24), "stage0 bounds the idle skip: 3 XTAL ticks x 8 cycles");
        bus.tick(23); assert!(!bus.inner.periph.timg[0].irq_wdt()); assert!(!bus.sw_reset);
        bus.tick(1); assert!(bus.inner.periph.timg[0].irq_wdt(), "stage0 interrupt at the 24th cycle");
        bus.tick(15); assert!(!bus.sw_reset);
        bus.tick(1);
        assert!(bus.sw_reset, "unfed stage1 resets the system");
        assert_eq!(bus.reset_cause, 0x07, "RESET_REASON_CORE_MWDT0");
    }

    /// Guest-sequence light sleep (IDF v6.1 sleep_modes.c esp_light_sleep_start
    /// -> esp32s31/pmu_sleep.c pmu_sleep_start/finish): the RTC-timer alarm is
    /// armed, CNTL2 enables the RTC_TIMER wake source, SLEEP_REQ enters HP
    /// sleep, and the guest polls PMU INT_RAW SOC_WAKEUP. The APB domain
    /// freezes for the whole sleep (silicon gates the HP clocks; 5afe25d7 on
    /// C6/S3), so MWDT0 must not fire while asleep, the timer wake must latch
    /// STATUS0/INT_RAW, and EFUSE STATE must already read idle for the
    /// pmu_sleep_finish poll that follows the wake.
    #[test]
    fn guest_sequence_light_sleep_wakes_and_freezes_timg_wdt() {
        use emu_core::Bus as _;
        const PMU: u32 = 0x2070_4000;
        const RTCT: u32 = 0x2080_0000;
        let mut bus = SocBus::new(1 << 20, [0; 6]);
        let t0 = crate::mwdt::BASES[0];
        bus.write32(crate::mwdt::CLOCKS[0], 0x921).unwrap(); // APB + T0/T1/WDT clk_en, src sel 0
        bus.write32(t0 + 0x64, 0x50d8_3aa1).unwrap(); // WDTWPROTECT unlock
        bus.write32(t0 + 0x50, 3).unwrap(); // WDT0 hold: stage0 after 3 XTAL ticks
        bus.write32(t0 + 0x54, 2).unwrap(); // WDT1 hold
        bus.write32(t0 + 0x48, (1 << 31) | (1 << 29) | (3 << 27) | (1 << 22)).unwrap(); // EN | STG0 int | STG1 sys-reset | CONF_UPDATE
        bus.write32(t0 + 0x70, 4).unwrap(); // INT_ENA WDT
        bus.write32(t0 + 0x60, 0).unwrap(); // WDTFEED
        bus.write32(RTCT, 100).unwrap(); // TAR0_LO
        bus.write32(RTCT + 4, 1 << 31).unwrap(); // TAR0_HI | TAR_EN0
        bus.write32(PMU + 0x158, 1 << 13).unwrap(); // CNTL2.WAKEUP_ENA: RTC_TIMER
        bus.write32(PMU + 0x150, 1 << 31).unwrap(); // CNTL0.SLEEP_REQ (STORE8=0: light)
        assert_eq!(bus.inner.sleep_mode, crate::sleep::SLEEP_LIGHT);
        assert_eq!(bus.read32(crate::efuse::BASE + 0x1d4).unwrap() & 0xf, 1, "EFUSE STATE idle for pmu_sleep_finish");
        let mut woke = false;
        for _ in 0..400 {
            bus.tick(100_000);
            assert!(!bus.inner.periph.timg[0].irq_wdt(), "MWDT fired during light sleep: the APB domain must freeze while asleep");
            assert!(!bus.sw_reset, "no watchdog reset during light sleep");
            if bus.inner.sleep_mode == 0 { woke = true; break; }
        }
        assert!(woke, "RTC timer woke light sleep within budget");
        assert_eq!(bus.read32(PMU + 0x170).unwrap(), 1 << 13, "WAKEUP_CAUSE rtc_timer (STATUS0 +0x170)");
        assert_ne!(bus.read32(PMU + 0x18c).unwrap() & (1 << 31), 0, "SOC_WAKEUP raw latched for the guest poll");
        let mut fired = false;
        for _ in 0..100 {
            bus.tick(1_000);
            if bus.inner.periph.timg[0].irq_wdt() { fired = true; break; }
        }
        assert!(fired, "MWDT still fires after wake (freeze is sleep-scoped, not a disable)");
    }

    /// hal_get_tsf_time: setting bit n of 0x2010D814 latches emulated microseconds into
    /// 0x2010D820/0x2010D824; with no request bit set the latched value stays put.
    #[test]
    fn modem_tsf_request_latches_emulated_microseconds() {
        use emu_core::Bus;
        let mut bus = SocBus::new(1 << 20, [0; 6]);
        bus.cycles = 5 * TIME_HZ + 7 * (TIME_HZ / 1_000_000);
        bus.write32(TSF_LATCH, 1 << 2).unwrap();
        assert_eq!(bus.read32(TSF_LATCH + 0xc).unwrap(), 5_000_007);
        assert_eq!(bus.read32(TSF_LATCH + 0x10).unwrap(), 0);
        bus.write32(TSF_LATCH, 0).unwrap();
        bus.cycles += 10 * TIME_HZ;
        bus.write32(TSF_LATCH, 1 << 4).unwrap();
        assert_eq!(bus.read32(TSF_LATCH + 0xc).unwrap(), 5_000_007, "no request, no latch");
        bus.cycles = 5000 * TIME_HZ;
        bus.write32(TSF_LATCH, 1).unwrap();
        assert_eq!(bus.read32(TSF_LATCH + 0xc).unwrap(), 5_000_000_000u64 as u32);
        assert_eq!(bus.read32(TSF_LATCH + 0x10).unwrap(), 1, "the high word carries");
    }

    /// The per-tick sampler resolves only matrix-routed pins: an unrouted pin keeps its
    /// previous bit, and a pin routed while high is rebaselined, not replayed as an edge.
    #[test]
    fn matrix_sampling_covers_only_routed_pins_and_rebaselines_new_routes() {
        let mut bus = SocBus::new(1 << 20, [0; 6]);
        for pin in [43usize, 44] {
            bus.inner.pads.write(crate::pads::IO_MUX_BASE + pin as u32 * 4, 0x1200).unwrap();
            bus.inner.pads.set_input(pin, Some(true)).unwrap();
        }
        let _ = bus.sampled_words();
        assert_eq!(bus.in_mask, [0; 2], "nothing routed yet: no pin is sampled");
        let cfg = crate::pads::GPIO_BASE + 0x2f4;
        bus.inner.unmodelled.insert(cfg, 43 | (1 << 9));
        bus.note_matrix_write(cfg);
        bus.sampled = Some([0; 2]);
        let now = bus.sampled_words();
        assert_eq!(bus.in_mask[1], 1 << 11, "pin 43 routed (bank 1 bit 11)");
        assert_eq!(now[1], 1 << 11, "routed pin sampled high; unrouted pin 44 keeps its previous (low) bit");
        assert_eq!(bus.sampled.unwrap()[1], 1 << 11, "newly routed pin rebaselined: no edge replay");
    }

    #[test]
    fn idle_skip_limit_skips_when_idle_and_stops_on_untimed_activity() {
        let mut bus = SocBus::new(1 << 20, [0; 6]);
        assert!(esp_soc::SocBus::idle_skip_limit(&bus) > <super::S31 as esp_soc::Soc>::IDLE_CHUNK);
        bus.inner.sleep_mode = 1;
        assert_eq!(esp_soc::SocBus::idle_skip_limit(&bus), 0);
    }
}
