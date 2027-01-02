//! The ESP32-P4 as a `Soc`: two RISC-V HP cores on `bus::SocBus`, core 1 held in reset until
//! HP_SYS_CLKRST releases it.
use crate::bus::{SocBus, FLASH_HIGH, FLASH_LOW, MMU_ENTRIES, MMU_FLASH_VALID, MMU_PAGE_SHIFT};
use crate::periph::{self, CLIC_EXT_OFFSET};
use esp_periph::Misc;
use esp_soc::{BoardModel, CoreState, Soc};
use riscv_rv32::exec::{CLIC_IRQ_LEVEL_SHIFT, CLIC_IRQ_SHV};
use riscv_rv32::Cpu;
use std::marker::PhantomData;

/// What differs between ESP32-P4 silicon revisions. rev >= 3 (ECO5) moves the interrupt threshold
/// into the `mintthresh` CSR, the L2 cache to the bottom of L2MEM and has its own ROM
/// (`esp32p4_rev300_rom.elf`): `RevGe3`.
pub trait Revision: 'static {
    /// The mask ROM ELF's name in espressif/esp-rom-elfs.
    const ROM_ELF: &'static str;
    /// (major, minor) wafer version the efuses report.
    const WAFER: (u32, u32);
    /// The CLIC is the specification's (`mintthresh`, `mintstatus` at 0xFB1; `Cpu::clic_std`).
    const CLIC_STD: bool;
    /// The stack the ROM leaves the bootloader (IDF v5.5.4 include/soc/soc.h SOC_ROM_STACK_START,
    /// SOC_ROM_STACK_START_REV2).
    const ROM_STACK: u32;
    /// Why an image whose header accepts chip revisions `min..=max` (major * 100 + minor) cannot
    /// run on this revision, if it cannot; it completes "the image ...".
    fn refuse(min: u16, max: u16) -> Option<String>;
}

/// rev < 3 (v0.x, v1.x), as on the Waveshare ESP32-P4-WIFI6 (v1.0). The ECO0 ROM is the only one
/// published for it; its jump table matches IDF v5.5.3's esp32p4.rom.ld, so images built for
/// v1.x link against it, but its first two console lines are ECO0's.
pub struct RevLt3;
impl Revision for RevLt3 {
    const ROM_ELF: &'static str = "esp32p4_rev0_rom.elf";
    const WAFER: (u32, u32) = (1, 0);
    const CLIC_STD: bool = false;
    const ROM_STACK: u32 = 0x4FF3_CFC0;
    /// A rev >= 3 build (min 300 or more) links against the rev 3 ROM and has the rev 3 interrupt
    /// threshold built in, so it would run on here into the wrong code. It is what `idf.py
    /// set-target esp32p4` builds by default: ESP32P4_SELECTS_REV_LESS_V3 defaults to n (IDF v5.5.3
    /// components/esp_hw_support/port/esp32p4/Kconfig.hw_support). `RevGe3` runs these.
    fn refuse(min: u16, _max: u16) -> Option<String> {
        let (major, minor) = Self::WAFER;
        (min >= 300).then(|| format!("was built for ESP32-P4 rev ≥ v3.0 (min_chip_rev_full={min}); this model is rev < 3 (v{major}.{minor}). \
            Rebuild with CONFIG_ESP32P4_SELECTS_REV_LESS_V3=y, or run a bootloader and app both built for rev ≥ 3."))
    }
}

/// rev >= 3 (v3.x), as on the Waveshare ESP32-P4-WIFI6 boards sold with a v3.2 chip. The rev 3
/// ROM in esp-rom-elfs (20260528) is ECO5's (`esp32p4-eco5-20250430`), the one IDF v5.5.4 links
/// rev >= 3 builds against (esp_rom/CMakeLists.txt, esp32p4.rom.eco5.ld); a v3.2 chip prints
/// ECO7's banner. The efuses report v3.1, the lowest revision IDF v5.5.4 builds for by default
/// (ESP32P4_REV_MIN_301).
pub struct RevGe3;
impl Revision for RevGe3 {
    const ROM_ELF: &'static str = "esp32p4_rev300_rom.elf";
    const WAFER: (u32, u32) = (3, 1);
    const CLIC_STD: bool = true;
    const ROM_STACK: u32 = 0x4FFB_CFC0;
    /// A rev < 3 build (max 199 or less) has the memory-mapped interrupt threshold and the ECO0
    /// ROM's entry points built in.
    fn refuse(_min: u16, max: u16) -> Option<String> {
        let (major, minor) = Self::WAFER;
        (max < 300).then(|| format!("was built for ESP32-P4 rev < v3.0 (max_chip_rev_full={max}); this model is rev ≥ 3 (v{major}.{minor}). \
            Rebuild without CONFIG_ESP32P4_SELECTS_REV_LESS_V3, or run a bootloader and app both built for rev < 3."))
    }
}

/// `R::refuse` for an image built for the P4, from its `esp_image_header_t` (IDF v5.5.3
/// components/bootloader_support/include/esp_app_format.h:81-107): magic 0xE9 at 0, chip_id at 12
/// (ESP_CHIP_ID_ESP32P4 = 0x0012), min_chip_rev_full at 15 and max_chip_rev_full at 17. Anything
/// else is not this check's to judge.
pub fn check_image<R: Revision>(image: &[u8]) -> Result<(), String> {
    let Some(h) = image.get(..24) else { return Ok(()) };
    if h[0] != 0xE9 || h[12..14] != [0x12, 0x00] { return Ok(()); }
    let field = |at: usize| u16::from_le_bytes([h[at], h[at + 1]]);
    R::refuse(field(15), field(17)).map_or(Ok(()), Err)
}

/// An image header (`check_image`'s) for the P4 that asks for rev >= 3: what `idf.py set-target
/// esp32p4` builds unless ESP32P4_SELECTS_REV_LESS_V3 is set.
pub fn built_for_rev3(image: &[u8]) -> bool {
    image.get(..24).is_some_and(|h| h[0] == 0xE9 && h[12..14] == [0x12, 0x00] && u16::from_le_bytes([h[15], h[16]]) >= 300)
}

pub struct Esp32p4<R: Revision>(PhantomData<R>);
pub type P4 = Esp32p4<RevLt3>;
pub type P4Rev3 = Esp32p4<RevGe3>;
pub type Machine = esp_soc::Machine<P4>;

/// The mask ROM's reset vector (IDF v5.5.3 include/soc/soc.h SOC_IROM_MASK_LOW).
pub const RESET_VECTOR: u32 = 0x4FC0_0000;

pub fn machine(mac: [u8; 6], flash_size: usize) -> Machine { machine_rev::<RevLt3>(mac, flash_size) }

pub fn machine_rev<R: Revision>(mac: [u8; 6], flash_size: usize) -> esp_soc::Machine<Esp32p4<R>> {
    let mut m = esp_soc::Machine::new(mac, SocBus::new(flash_size, mac, R::WAFER));
    m.set_debug(&esp_soc::DebugFlags::from_env());
    m
}

impl<R: Revision> Soc for Esp32p4<R> {
    type Core = Cpu;
    type Bus = SocBus;
    const NAME: &'static str = "esp32p4";
    /// IDF v5.5.3 components/bootloader/Kconfig.projbuild: BOOTLOADER_OFFSET_IN_FLASH 0x2000.
    const BOOTLOADER_OFFSET: usize = 0x2000;
    const ROM_ELF: &'static str = R::ROM_ELF;
    const CPU_HZ: u64 = periph::CPU_HZ;
    const CORES: usize = 2;
    const IDLE_CHUNK: u64 = 512;
    const ROM_BOOT_DEFAULT: bool = true;
    /// 12-byte (dst_start, dst_end, rom_src) entries, as on the C6.
    const ROM_DATA_TABLE: &'static [&'static str] = &["_data_table_start"];
    const ROM_DATA_TABLE_END: &'static [&'static str] = &["_data_table_end"];
    const ROM_DATA_TABLE_STRIDE: u32 = 12;
    /// RV32IMAFC with the P4's EXT_ILL CSR, CLIC mode and the hardware loops (Xesploop);
    /// Xesppie decodes as illegal. `mhartid` is the core's index.
    fn new_core(i: usize) -> Cpu {
        let mut c = if R::CLIC_STD { Cpu::new_esp32p4_rev3() } else { Cpu::new_esp32p4() };
        c.hartid = i as u32; c.pc = RESET_VECTOR; c
    }
    /// Both cores reset into the mask ROM, which sends core 1 to the boot address in LP_SYSTEM.
    fn reset_core(c: &mut Cpu, _i: usize) { Cpu::reset(c); c.pc = RESET_VECTOR; }
    /// A reset core has no interrupt input until the lines are presented again.
    fn reset_core_with_bus(c: &mut Cpu, bus: &mut SocBus, i: usize) {
        Self::reset_core(c, i);
        if bus.sleep_mode == crate::sleep::SLEEP_DEEP { c.waiting = true; c.irq = None; }
        bus.irq_dirty = true;
    }
    fn peripheral_event(bus: &SocBus, cores: &mut [Cpu]) {
        // Deep sleep only (sleep.rs, as S3/H2): park both cores on the existing idle path.
        if bus.sleep_mode == crate::sleep::SLEEP_DEEP {
            for core in cores { core.waiting = true; core.irq = None; }
        }
    }
    fn boot_core(c: &mut Cpu, entry: u32) {
        Self::reset_core(c, 0);
        c.pc = entry;
        c.x[2] = R::ROM_STACK;
    }
    /// Each core's CLIC candidate, as the core's CLIC mode takes it (`riscv_rv32::exec::CLIC_IRQ_*`).
    /// IDs 0-15 are the core's own and IDF routes nothing to them.
    fn irqs(bus: &SocBus, out: &mut [Option<u32>]) {
        for (core, o) in out.iter_mut().enumerate() {
            let c = &bus.periph.clic.core[core];
            *o = c.candidate().filter(|&(id, _)| id >= CLIC_EXT_OFFSET as usize).map(|(id, level)| {
                (id as u32 - CLIC_EXT_OFFSET) | level << CLIC_IRQ_LEVEL_SHIFT | if c.vectored(id) { CLIC_IRQ_SHV } else { 0 }
            });
        }
    }
    /// A hardware-vectored edge interrupt is no longer pending once taken.
    fn interrupt_taken(bus: &mut SocBus, core: usize, line: u32) {
        bus.periph.clic.core[core & 1].taken((line + CLIC_EXT_OFFSET) as usize);
        bus.irq_dirty = true;
    }
    fn select_core(bus: &mut SocBus, core: usize) { bus.cur_core = core; }
    fn check_image(image: &[u8]) -> Result<(), String> { check_image::<R>(image) }
    /// Core 1 runs once HP_SYS_CLKRST gives it its clock and releases its reset.
    fn core_state(bus: &SocBus, core: usize) -> CoreState {
        if core == 0 || bus.periph.hp_clkrst.core1_released() { CoreState::Running } else { CoreState::Reset }
    }
}

impl esp_soc::SocBus for SocBus {
    fn cycles(&self) -> u64 { self.cycles }
    fn next_deadline(&self) -> Option<u64> {
        let c = self.periph.cycles_until_timer();
        // Only while UART input is queued or an INT_ENA latency is pending (one flag test otherwise).
        let uart = if self.uart_busy { self.uart_deadline() } else { None };
        if self.periph.sdmmc.timed { return self.timed_sd_deadline(c).into_iter().chain(uart).min(); }
        match c { u32::MAX => uart, c => Some((c.max(1) as u64).min(uart.unwrap_or(u64::MAX))) }
    }
    /// EX283: skip idle time to `next_deadline` when no untimed peripheral is active.
    fn idle_skip_limit(&self) -> u64 {
        let p = &self.periph;
        if self.progress_active()
            || p.i2s2.active()
            || p.ledc.untimed_interrupt()
            || p.mcpwm[0].clock_enabled
            || p.mcpwm[1].clock_enabled
            || (self.lp_cpu.is_some() && !self.lp_asleep)
            || (p.pmu.lp_wakeup_en & 1 != 0 && p.pmu.lp_int_raw & (1 << 31) != 0)
        {
            return 0;
        }
        let mut limit = u64::from(u32::MAX >> 1);
        if let Some(due) = self.periph.usb.sof_due() {
            limit = limit.min(due);
        }
        esp_periph::whole_chunks_before(limit, <crate::soc::P4 as Soc>::IDLE_CHUNK)
    }
    fn irq_dirty(&mut self) -> &mut bool { &mut self.irq_dirty }
    // EX133 virtual quanta: the RISC-V executor stops in front of a non-plain access
    // while armed (exec::defer_stop), so a core runs across quanta at exact device time.
    fn can_defer(&self) -> bool { true }
    fn set_defer(&mut self, on: bool) { self.defer_mmio = on; self.mmio_deferred = false; }
    fn take_deferred(&mut self) -> bool { std::mem::take(&mut self.mmio_deferred) }
    fn refresh_irq(&mut self) -> bool { self.periph.refresh_lines(); true }
    fn misc(&mut self) -> &mut Misc { &mut self.periph.misc }
    fn load_bytes(&mut self, addr: u32, data: &[u8]) -> Result<(), String> { SocBus::load_bytes(self, addr, data) }
    fn write_flash(&mut self, offset: usize, data: &[u8]) -> Result<(), String> { SocBus::write_flash(self, offset, data) }
    fn read_flash(&self, offset: usize, len: usize) -> Option<&[u8]> {
        self.flash.get(offset..).and_then(|tail| tail.get(..len))
    }
    fn flash_len(&self) -> usize { self.flash.len() }
    /// Copy the RAM segments and map the flash-resident ones through the flash MMU, as the
    /// 2nd-stage bootloader would. The clocks and caches it would have set up are not.
    fn boot_app(&mut self, app_off: usize) -> Result<u32, String> {
        let image = self.flash.get(app_off..).ok_or("app offset beyond flash")?;
        let img = esp_soc::image::parse(image)?;
        for s in &img.segments {
            let start = app_off + s.file_off as usize;
            let end = start + s.len as usize;
            if end > self.flash.len() { return Err("segment beyond flash".into()); }
            if (FLASH_LOW..FLASH_HIGH).contains(&s.load_addr) {
                let mask = (1u32 << MMU_PAGE_SHIFT) - 1;
                if (s.load_addr & mask) != (start as u32 & mask) { return Err(format!("segment {:#x} not page-aligned with flash offset {:#x}", s.load_addr, start)); }
                if !s.load_addr.checked_add(s.len).is_some_and(|e| e <= FLASH_HIGH) { return Err("segment beyond the flash window".into()); }
                let first_page = (start as u32) >> MMU_PAGE_SHIFT;
                let npages = ((s.load_addr & mask) + s.len + mask) >> MMU_PAGE_SHIFT;
                for i in 0..npages {
                    let idx = (((s.load_addr - FLASH_LOW) >> MMU_PAGE_SHIFT) + i) as usize;
                    if idx < MMU_ENTRIES { self.mmu_flash[idx] = MMU_FLASH_VALID | (first_page + i); }
                }
            } else {
                let data = self.flash[start..end].to_vec();
                SocBus::load_bytes(self, s.load_addr, &data)?;
            }
        }
        self.invalidate_code();   // the flash MMU entries
        Ok(img.entry)
    }
    /// Digital peripherals re-created; L2MEM, TCM, the LP domain, the efuses and the analog
    /// registers behind regi2c kept.
    fn reboot(&mut self, mac: [u8; 6]) -> u32 {
        self.sleep_mode = 0;
        // The LP core is held in reset by a chip reset (LP RAM keeps its contents;
        // HP firmware reloads and re-runs it on every boot, as on the C5).
        self.lp_cpu = None;
        self.lp_asleep = false;
        self.lp_acc = 0;
        let cause = self.periph.lp.reset_cause;
        let mut old = std::mem::replace(&mut self.periph, periph::Peripherals::new(mac, self.wafer));
        let p = &mut self.periph;
        // The analog blocks behind regi2c (the PLLs' dividers among them) keep their registers
        // through a digital reset: IDF's esp_restart leaves the CPLL on (esp_system/port/soc/esp32p4/
        // system_internal.c), and a bootloader that finds HP_ROOT on the CPLL reads its dividers.
        p.ana_mst.ana = std::mem::take(&mut old.ana_mst.ana);
        // The host ambient temperature is host-side too: it survives the reset.
        if let Some(t) = old.tsens.temperature_celsius() { p.tsens.set_temperature_celsius(t); }
        p.cycle_base = self.cycles;
        p.efuse = old.efuse;
        p.misc.log_unknown = old.misc.log_unknown;
        p.usb.connected = old.usb.connected;
        p.usb.rx_dropped = old.usb.rx_dropped;
        // The Ethernet relay selection is host-side too (classic/S31 EMAC reset keeps it).
        p.emac.relay = old.emac.relay;
        p.lp = old.lp;
        p.lp.sw_reset = false;
        p.lp.reset_cause = cause;
        // A deep-sleep wake (cause 5) leaves its latch in the always-on PMU:
        // carry STATUS0 across so `esp_sleep_get_wakeup_cause` reads it after
        // the reboot (sleep_modes.c reads it gated on CORE_DEEP_SLEEP).
        if cause == 5 { p.pmu.write(0x144, old.pmu.read(0x144)); }
        // ASSIST_DEBUG's PDEBUGPC: the requesting core at its reset store, the other where it was;
        // core 1 still held in reset records nothing (silicon prints no `Core1 Saved PC` then)
        let request = self.reset_request.take();
        for core in 0..2 {
            p.assist_debug.saved_pc[core] = match request {
                Some((c, pc)) if c == core => pc,
                _ if core == 1 && !old.hp_clkrst.core1_released() => 0,
                _ => self.core_pcs[core],
            };
        }
        p.spi0.0.jedec = old.spi0.0.jedec;
        p.spi1.jedec = old.spi1.jedec;
        p.psram1.psram_mr = old.psram1.psram_mr;      // the PSRAM keeps its mode registers
        p.gpio.g.strap = old.gpio.g.strap;
        p.gpio.g.restore_external(&old.gpio.g);         // the board still drives its inputs
        p.i2s0.take_capture(&mut old.i2s0); p.i2s1.take_capture(&mut old.i2s1); p.i2s2.take_capture(&mut old.i2s2);   // keep the captured audio continuous
        // The card in the socket keeps its power and its state; IDF's init resets it with CMD0.
        p.sdmmc.devices = old.sdmmc.devices;
        p.sdmmc.stats = old.sdmmc.stats;
        p.sdmmc.timed = old.sdmmc.timed;
        p.sd_pins = old.sd_pins;
        p.has_sdio = old.has_sdio;
        if p.has_sdio { p.sync_sdio(); }
        // The USB cable stays plugged in; the host sees the reset core's pull-up go.
        if let Some(link) = old.usb_otg.link { p.usb_otg.stats = old.usb_otg.stats; p.usb_otg.reattach(old.usb_otg.now, link); }
        esp_periph::Dispatch::refresh_optional(p, periph::USB_OTG_BLOCK);
        *self.mmu_flash = [0; MMU_ENTRIES];
        *self.mmu_psram = [0; MMU_ENTRIES];
        self.mmu_flash_index = 0;
        self.mmu_psram_index = 0;
        self.invalidate_code();
        self.reservation = [None; 2];
        self.board.guest_reset(self.cycles, cause);
        self.attach_board_devices();                     // the board's I2C devices, on the new controller
        for area in self.debug.iter() { esp_periph::Dispatch::debug(&mut self.periph, area, true); }
        self.periph.misc.log_all = self.debug.has("mmio");
        cause
    }
    fn note_core_pcs(&mut self, pcs: &[u32]) { for (s, &pc) in self.core_pcs.iter_mut().zip(pcs) { *s = pc; } }
    fn sw_reset(&self) -> bool { self.periph.lp.sw_reset }
    fn request_reset(&mut self, cause: u32) { self.periph.lp.sw_reset = true; self.periph.lp.reset_cause = cause; }
    fn reset_cause(&self) -> u32 { self.periph.lp.reset_cause }
    fn last_fault(&self) -> Option<(u32, bool)> { self.last_fault }
    fn console_take(&mut self) -> [Vec<u8>; 4] { [std::mem::take(&mut self.periph.usb.tx_out), std::mem::take(&mut self.periph.uart[0].tx_out), std::mem::take(&mut self.periph.uart[1].tx_out), Vec::new()] }
    fn serial_input(&mut self, data: &[u8]) {
        let before = self.periph.usb.irq();
        self.periph.usb.host_input(data);
        self.irq_dirty |= before != self.periph.usb.irq();
    }
    fn uart_input(&mut self, n: usize, data: &[u8]) {
        let Some(u) = self.periph.uart.get_mut(n) else { return };
        let before = u.irq();
        u.host_input_queued(data);   // paced by the bus tick (`pace_uart_input`)
        self.uart_busy = true;
        self.irq_dirty |= before != u.irq();
    }
    fn uart_input_room(&self, n: usize) -> usize { self.periph.uart.get(n).map_or(0, |u| u.input_room()) }
    fn analog_set(&mut self, pin: u8, src: esp_periph::AnalogSource) { self.periph.adc.analog.set(pin, src); }
    // ADC1 ch0..7 = GPIO16..23, ADC2 ch0..5 = GPIO49..54 (soc/esp32p4/include/soc/adc_channel.h).
    fn adc_set_raw(&mut self, pin: u8, raw: u16) -> bool { ((16..=23).contains(&pin) || (49..=54).contains(&pin)) && self.periph.adc.analog.set_raw(pin, raw) }
    fn temp_set(&mut self, millidegrees: i32) -> bool { self.periph.tsens.set_temperature_celsius(millidegrees as f32 / 1000.0) }
    fn adc_observation(&self, pin: u8) -> Option<esp_periph::AdcObservation> {
        ((16..=23).contains(&pin) || (49..=54).contains(&pin)).then(|| self.periph.adc.analog.observation(pin))
    }
    fn pwm_output(&self, pin: u8) -> Option<(f64, u32)> { self.periph.ledc.output(&self.periph.gpio.g, pin).or_else(|| self.periph.mcpwm.iter().find_map(|pwm| pwm.output(&self.periph.gpio.g, pin))) }
    fn gpio_set_input(&mut self, pin: u8, level: bool) {
        self.irq_dirty |= self.periph.gpio.g.set_input(pin, level);
        if let Some(ev) = &mut self.gpio_events { ev.push((self.cycles, pin, level)); }
    }
    fn set_flash_size(&mut self, bytes: usize) {
        self.flash = vec![0xff; bytes];
        self.invalidate_code();
        let cap = bytes.trailing_zeros() as u8; self.periph.spi1.jedec[2] = cap; self.periph.spi0.0.jedec[2] = cap;
    }
    fn set_psram_size(&mut self, bytes: usize) -> Result<(), String> { self.resize_psram(bytes); Ok(()) }
    fn set_strap(&mut self, v: u32) { self.periph.gpio.g.strap = v; }
    fn set_reset_cause(&mut self, c: u32) { self.periph.lp.reset_cause = c; }
    fn set_debug(&mut self, f: &esp_soc::DebugFlags) {
        self.debug = f.clone();
        for area in f.iter() { esp_periph::Dispatch::debug(&mut self.periph, area, true); }
        self.periph.misc.log_all = f.has("mmio");
    }
    fn observe_gpio(&mut self, on: bool) { self.gpio_events = if on { Some(Vec::new()) } else { None }; }
    fn take_gpio_events(&mut self) -> Vec<(u64, u8, bool)> { self.gpio_events.as_mut().map(std::mem::take).unwrap_or_default() }
    fn gpio_input(&self) -> u64 { self.periph.gpio.g.input }
    fn gpio_release_input(&mut self, pin: u8) {
        self.irq_dirty |= esp_soc::gpio::release_and_report(&mut self.periph.gpio.g, &mut self.gpio_events, self.cycles, pin);
    }
    fn gpio_state(&self, pin: u8) -> Option<esp_soc::GpioState> {
        if pin >= self.periph.gpio.g.pins { return None; }
        // IO_MUX pad register at +4+4n (periph.rs pad_function, citing IDF v5.5.3
        // register/hw_ver1/soc/io_mux_reg.h): FUN_PU bit 8, FUN_PD bit 7, as the
        // shared Gpio::set_pad decodes them (esp-periph gpio.rs).
        let mux = self.periph.io_mux.read(4 + u32::from(pin) * 4);
        Some(esp_soc::GpioState::new(
            self.periph.gpio.g.out & (1u64 << pin) != 0,
            self.periph.gpio.g.enable & (1u64 << pin) != 0,
            mux & (1 << 8) != 0,
            mux & (1 << 7) != 0,
        ))
    }
    fn board(&mut self) -> &mut dyn BoardModel { &mut *self.board }
    fn board_ref(&self) -> &dyn BoardModel { &*self.board }
    fn replace_board(&mut self, board: Box<dyn BoardModel>) -> Option<Box<dyn BoardModel>> { Some(std::mem::replace(&mut self.board, board)) }
    fn audio(&self) -> (&[i16], u32) { let i = self.audio_i2s(); (&i.pcm, i.sample_rate) }
    fn audio_frames(&self) -> u64 { self.audio_i2s().frames_out }
    fn keep_audio(&mut self) { self.periph.i2s0.keep_pcm = true; self.periph.i2s1.keep_pcm = true; self.periph.i2s2.keep_pcm = true; }
    fn i2s_input(&mut self, port: usize) -> Option<&mut esp_periph::i2s::PcmInput> { match port { 0 => Some(self.periph.i2s0.rx_input()), 1 => Some(self.periph.i2s1.rx_input()), 2 => Some(self.periph.i2s2.rx_input()), _ => None } }
    /// `line` is the CPU interrupt line, CLIC ID - 16.
    fn irq_sources_of(&self, core: usize, line: u32) -> Vec<usize> { self.periph.sources_of(core, line + CLIC_EXT_OFFSET) }
    /// The card goes in the reference board's socket, on slot 0's IO MUX pins; firmware reaches
    /// it through slot 0 or, routing those pins through the GPIO matrix, slot 1.
    fn attach_sd_card(&mut self, image: Box<dyn esp_periph::sdmmc::SdStore>, config: esp_periph::sdmmc::SdCardConfig) -> Result<String, String> {
        let timed = config.timed_bus;
        let card = esp_periph::sdmmc::SdCard::with_config(image, config)?;
        let what = format!("{}, {} blocks ({}), serial {:08x}, programming {} us, at CLK {} CMD {} D0-D3 {:?}", card.describe(), card.blocks(), if card.sdxc() { "SDXC" } else { "SDHC" },
                           card.serial(), card.config.prg_ns / 1000, periph::SdPins::SOCKET.clk, periph::SdPins::SOCKET.cmd, periph::SdPins::SOCKET.data);
        self.periph.sdmmc.timed = timed;
        self.periph.attach_sd(periph::SdPins::SOCKET, Box::new(card));
        Ok(format!("{what}{}", if timed { ", bus timed" } else { "" }))
    }
    fn detach_sd_card(&mut self) -> bool {
        let had = !self.periph.sdmmc.devices.is_empty();
        self.periph.sdmmc.eject();
        // Keep the routed-pins list in step so a later attach replaces in place.
        self.periph.sd_pins.retain(|p| *p != periph::SdPins::SOCKET);
        had
    }
    fn report(&self) -> String {
        let s = &self.periph.sdmmc.stats;
        let mut out = Vec::new();
        if !self.periph.sdmmc.devices.is_empty() || s.commands > 0 {
            out.push(format!("[sdmmc] {} commands ({} unanswered), {} bytes read, {} written", s.commands, s.timeouts, s.bytes_read, s.bytes_written));
        }
        if let Some(l) = &self.periph.usb_otg.link {
            let (d, k) = (&self.periph.usb_otg.stats, &l.stats);
            out.push(format!("[usb] {} SETUPs, {} IN packets ({} bytes), {} OUT packets ({} bytes), {} NAKs, {} STALLs; host: {} transfers, {} bus resets, {} data PID errors; core: {} DMA faults, {} FIFO size errors",
                             d.setups, d.packets_in, d.bytes_in, d.packets_out, d.bytes_out, d.naks, d.stalls, k.transfers, k.resets, k.toggle_errors, d.dma_faults, d.fifo_errors));
        }
        if self.periph.spi2.transfers > 0 { out.push(format!("[emu] spi2: {} transfers", self.periph.spi2.transfers)); }
        if self.periph.rmt.rmt.tx_count > 0 { out.push(format!("[emu] rmt: {} transmissions", self.periph.rmt.rmt.tx_count)); }
        out.extend(self.periph.usb.report());
        let b = self.board.report(); if !b.is_empty() { out.push(b); }
        out.join("\n")
    }
    /// The host on the other end of the high-speed USB-OTG port (rhport 1, `DR_REG_USB2_BASE`).
    fn attach_usb_host(&mut self, timing: esp_periph::usb_otg::UsbTiming) -> Result<(), String> {
        let now = self.cycles;
        let mut link = esp_periph::usb_otg::UsbLink::new(timing, periph::CPU_HZ, now);
        link.log = self.periph.usb_otg.logging();
        self.periph.usb_otg.attach(now, link);
        esp_periph::Dispatch::refresh_optional(&mut self.periph, periph::USB_OTG_BLOCK);
        self.irq_dirty = true;
        Ok(())
    }
    fn usb_link(&mut self) -> Option<&mut esp_periph::usb_otg::UsbLink> { self.periph.usb_otg.link.as_deref_mut() }
    // Ethernet relay + PHY link seams (eth.rs): the P4's GMAC is the host's
    // Ethernet transport, as on classic/S31. The wasm bridge exports
    // (`esp32sim_ethernet_relay`, `esp32sim_set_phy_link` in wasm/src/ethernet.rs)
    // dispatch through this trait, so overriding here wires them with no
    // bridge change.
    fn set_ethernet_relay(&mut self, enabled: bool) -> Result<(), String> {
        self.periph.emac.relay = enabled;
        Ok(())
    }
    fn take_ethernet_frames(&mut self) -> Vec<Vec<u8>> { self.periph.emac.take_tx() }
    fn receive_ethernet_frame(&mut self, frame: &[u8]) -> Result<(), String> {
        if self.periph.emac.rx_armed_pub() {
            if self.periph.emac.push_rx(frame) { return Ok(()); }
            return Err("Ethernet receive queue full or frame outside 14..=1518 bytes".into());
        }
        Err("Ethernet RX DMA not running".into())
    }
    fn set_phy_link(&mut self, up: bool) -> Result<(), String> {
        self.periph.emac.set_phy_link(up);
        Ok(())
    }
    /// The downstream device function on the DWC2 host port: delegates to the inherent
    /// `SocBus::set_usb_host_peer` on the mounted HS DWC2 (`Dwc2Config::esp32p4_hs`).
    /// Both `Speed` variants install: the enum has no third speed to refuse, and a
    /// full-speed device on the high-speed port is the ordinary case (the port samples
    /// the speed at reset completion). Callers with a wider speed encoding (the wasm
    /// bridge export's 1/2) refuse out-of-range values before this call.
    fn set_usb_host_peer(&mut self, peer: Box<dyn esp_periph::usb_otg::UsbHostPeer>, speed: esp_periph::usb_otg::Speed) -> Result<(), String> {
        self.set_usb_host_peer(peer, speed);
        Ok(())
    }
    /// The P4's high-speed USB-OTG port (`DR_REG_USB2_BASE`, `Dwc2Config::esp32p4_hs`).
    fn usb_host_ports(&self) -> &'static [esp_soc::UsbHostPortInfo] {
        &[esp_soc::UsbHostPortInfo { index: 0, high_speed: true }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An `esp_image_header_t` with the given chip and revision range, the rest zero.
    fn header(chip: u16, min: u16, max: u16) -> Vec<u8> {
        let mut h = vec![0; 24];
        h[0] = 0xE9;
        h[12..14].copy_from_slice(&chip.to_le_bytes());
        h[15..17].copy_from_slice(&min.to_le_bytes());
        h[17..19].copy_from_slice(&max.to_le_bytes());
        h
    }

    /// A chip reset rebuilds the peripherals; the board's touch controller and codec stay on I2C1,
    /// its touch INT stays high, and the audio captured before the reset stays in the sink.
    #[test]
    /// The board's I2C devices are attached again, new, as on the S3: the codec's register file
    /// starts over, where the board's ES8311 keeps it (IDF initialises it again either way).
    fn a_reset_reattaches_the_boards_devices_and_keeps_the_audio() {
        let mut bus = crate::bus::SocBus::new(16 << 20, [0; 6], (0, 3));
        bus.board = crate::board::make_board("waveshare-p4-lcd35").unwrap();
        bus.attach_board_devices();
        bus.periph.i2s1.pcm.extend_from_slice(&[1, 2, 3]);
        assert!(bus.periph.i2c1.has_device(0x38) && bus.periph.i2c1.has_device(0x18) && bus.periph.gpio.g.level(50));
        esp_soc::SocBus::reboot(&mut bus, [0; 6]);
        assert!(bus.periph.i2c1.has_device(0x38) && bus.periph.i2c1.has_device(0x18), "the board's I2C devices are gone");
        assert!(bus.periph.gpio.g.level(50));
        assert_eq!(bus.periph.i2s1.pcm, [1, 2, 3]);
    }

    /// Host raw counts reach both guest paths: the LP one-shot controller
    /// (MEAS1_CTRL2 DATA/DONE) and the HP DIGI controller (DATA_STATUS + INT_RAW done).
    #[test]
    fn adc_set_raw_feeds_the_lp_oneshot_and_the_hp_digi_paths() {
        use emu_core::Bus as _;
        let mut bus = crate::bus::SocBus::new(16 << 20, [0; 6], (0, 3));
        assert!(esp_soc::SocBus::adc_set_raw(&mut bus, 16, 1234), "ADC1 ch0 = GPIO16");
        assert!(!esp_soc::SocBus::adc_set_raw(&mut bus, 15, 1), "GPIO15 is not an ADC pad");
        assert!(!esp_soc::SocBus::adc_set_raw(&mut bus, 24, 1), "GPIO24 is not an ADC pad");
        assert!(!esp_soc::SocBus::adc_set_raw(&mut bus, 16, 4096), "past the 12-bit count");
        assert!(esp_soc::SocBus::adc_set_raw(&mut bus, 49, 7), "ADC2 ch0 = GPIO49");
        // LP one-shot (adc_oneshot_ll_start shape): EN_PAD ch0 + START_FORCE, then START rises.
        let meas1 = 0x5012_700c;
        bus.write32(meas1, (1 << 19) | (1 << 18)).unwrap();
        bus.write32(meas1, (1 << 19) | (1 << 18) | (1 << 17)).unwrap();
        let v = bus.read32(meas1).unwrap();
        assert_eq!(v & 0xffff, 1234, "MEAS1_DATA_SAR carries the host count");
        assert_ne!(v & (1 << 16), 0, "MEAS1_DONE_SAR");
        bus.write32(meas1, (1 << 19) | (1 << 18)).unwrap();
        let v = bus.read32(meas1).unwrap();
        assert_eq!(v & 0xffff, 1234, "the data survives START falling");
        assert_eq!(v & (1 << 16), 0, "DONE drops with START");
        // HP DIGI: pattern item0 = ADC1 ch1 (GPIO17), PATT_LEN 0, START rises.
        assert!(esp_soc::SocBus::adc_set_raw(&mut bus, 17, 2345));
        bus.write32(0x500d_e018, (1u32 << 2) << 18).unwrap();
        bus.write32(0x500d_e000, 1 << 1).unwrap();
        assert_eq!(bus.read32(0x500d_e040).unwrap() & 0xfff, 2345, "SAR1_DATA_STATUS");
        assert_ne!(bus.read32(0x500d_e054).unwrap() & (1 << 31), 0, "SAR1_DONE in INT_RAW");
        assert_eq!(esp_soc::SocBus::adc_observation(&bus, 17).unwrap().raw, 2345);
        assert!(esp_soc::SocBus::adc_observation(&bus, 24).is_none());
    }

    /// LP_TSENS at 0x5012F000 (IDF v5.5.4 register/hw_ver1/soc/reg_base.h:12,162):
    /// TSENS_CTRL +0x0 TSENS_OUT [7:0] + TSENS_READY bit8 (tsens_reg.h:17-31),
    /// what the LL reads as `LP_TSENS.ctrl.out` (hal/esp32p4
    /// temperature_sensor_ll.h:122-126). Unset, the stored word reads back verbatim
    /// (the pre-mount misc-RAM stub); the host seam inverts the IDF guest conversion
    /// (factor triple hal/esp32p4 temperature_sensor_ll.h:38-40) at DAC offset 0.
    #[test]
    fn tsens_host_seam_drives_lp_tsens_ctrl_and_survives_reboot() {
        const CTRL: u32 = 0x5012_f000;
        let mut bus = crate::bus::SocBus::new(16 << 20, [0; 6], (0, 3));
        let ctrl = (1 << 22) | (1 << 12) | (6 << 14) | 0x5a; // POWER_UP | INT_EN | CLK_DIV=6 | stub out
        bus.periph.write32(CTRL, ctrl);
        assert_eq!(bus.periph.read32(CTRL), ctrl, "unset: stub readback unchanged");
        assert!(!bus.periph.tsens.set_temperature_celsius(f32::NAN), "non-finite refused at the model");
        assert_eq!(bus.periph.read32(CTRL), ctrl, "refusal keeps the stub");
        let expected = ((37.5f32 + 20.52) / 0.4386).round() as u32;
        assert_eq!(expected, 132, "37.5 C -> raw8 round((37.5+20.52)/0.4386)");
        assert!(esp_soc::SocBus::temp_set(&mut bus, 37_500), "P4 accepts the host temperature seam");
        let v = bus.periph.read32(CTRL);
        assert_eq!(v & 0xff, expected, "TSENS_OUT carries the inverted-IDF raw");
        assert_ne!(v & (1 << 8), 0, "TSENS_READY asserts with POWER_UP set");
        assert_eq!(v & !0x1ff, ctrl & !0x1ff, "control bits preserved");
        let degree = (0.4386 * expected as f32 - 20.52) as i32;
        assert!((degree as f32 - 37.5).abs() <= 1.0, "guest reads {degree} C for a 37.5 C host");
        // A POWER_UP rising edge after the seam is set raises the wake INT_RAW bit.
        bus.periph.write32(CTRL, (1 << 12) | (6 << 14));
        assert_eq!(bus.periph.read32(CTRL + 0x08), 0, "no wake while powered down");
        bus.periph.write32(CTRL, ctrl);
        assert_eq!(bus.periph.read32(CTRL + 0x08), 1, "POWER_UP rising with INT_EN raises the wake raw bit");
        esp_soc::SocBus::reboot(&mut bus, [0; 6]);
        bus.periph.write32(CTRL, ctrl);
        let v = bus.periph.read32(CTRL);
        assert_eq!(v & 0xff, expected, "host ambient survives a chip reset");
        assert_ne!(v & (1 << 8), 0, "READY reasserts after the reboot");
    }

    struct TwoBus;
    impl BoardModel for TwoBus {
        fn name(&self) -> &'static str { "two-bus" }
        fn i2c_devices(&mut self) -> Vec<(u8, u8, Box<dyn esp_periph::i2c::I2cDevice>)> {
            vec![(0, 0x40, Box::new(esp_periph::i2c::Reg8Device::new("b0", &[]))), (1, 0x41, Box::new(esp_periph::i2c::Reg8Device::new("b1", &[])))]
        }
    }

    #[test]
    fn board_devices_attach_on_bus0_and_bus1() {
        let mut bus = crate::bus::SocBus::new(16 << 20, [0; 6], (0, 3));
        bus.board = Box::new(TwoBus);
        bus.attach_board_devices();
        assert!(bus.periph.i2c1.has_device(0x40), "bus 0 device on I2C1 (the existing P4 convention)");
        assert!(bus.periph.i2c0.has_device(0x41), "bus 1 device on I2C0");
        assert!(!bus.periph.i2c1.has_device(0x41) && !bus.periph.i2c0.has_device(0x40), "no cross-attach");
    }

    #[test]
    fn a_rev3_image_is_refused_and_a_rev_lt3_one_is_not() {
        assert_eq!(check_image::<RevLt3>(&header(0x12, 300, 399)).unwrap_err(), "was built for ESP32-P4 rev ≥ v3.0 (min_chip_rev_full=300); \
            this model is rev < 3 (v1.0). Rebuild with CONFIG_ESP32P4_SELECTS_REV_LESS_V3=y, or run a bootloader and app both built for rev ≥ 3.");
        assert!(check_image::<RevLt3>(&header(0x12, 301, 399)).is_err());
        // what IDF v5.5.3 writes with ESP32P4_SELECTS_REV_LESS_V3: ESP32P4_REV_MIN_FULL, max 199
        for min in [0, 1, 100] { assert_eq!(check_image::<RevLt3>(&header(0x12, min, 199)), Ok(())); }
        // another chip's image, a short header, not an image: not this check's to judge
        assert_eq!(check_image::<RevLt3>(&header(0x0d, 300, 399)), Ok(()));
        assert_eq!(check_image::<RevLt3>(&header(0x12, 300, 399)[..23]), Ok(()));
        assert_eq!(check_image::<RevLt3>(&[0xff; 64]), Ok(()));
    }

    /// The rev >= 3 model takes what IDF v5.5.4 builds by default (min 301, max 399) and refuses
    /// a rev < 3 build; `built_for_rev3` tells the two apart from the header alone.
    #[test]
    fn rev3_takes_a_rev3_image_and_refuses_a_rev_lt3_one() {
        for min in [300, 301] { assert_eq!(check_image::<RevGe3>(&header(0x12, min, 399)), Ok(())); }
        assert_eq!(check_image::<RevGe3>(&header(0x12, 100, 199)).unwrap_err(), "was built for ESP32-P4 rev < v3.0 (max_chip_rev_full=199); \
            this model is rev ≥ 3 (v3.1). Rebuild without CONFIG_ESP32P4_SELECTS_REV_LESS_V3, or run a bootloader and app both built for rev < 3.");
        assert_eq!(check_image::<RevGe3>(&header(0x0d, 0, 199)), Ok(()));
        assert!(built_for_rev3(&header(0x12, 301, 399)) && built_for_rev3(&header(0x12, 300, 399)));
        assert!(!built_for_rev3(&header(0x12, 100, 199)) && !built_for_rev3(&header(0x0d, 301, 399)) && !built_for_rev3(&header(0x12, 301, 399)[..23]));
    }
}
