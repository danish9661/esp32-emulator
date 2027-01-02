//! The ESP32-H4 as a `Soc`: two RV32IMAFC cores on `bus::SocBus` (hart1 held in reset —
//! see H4-DELTA.md), a bare module (no board yet).
use crate::bus::{SocBus, FLASH_HIGH, FLASH_LOW, MMU_ENTRIES, MMU_VALID};
use crate::periph::{self, src};
use esp_periph::Misc;
use esp_soc::{BoardModel, Soc};
use riscv_rv32::Cpu;

pub struct H4;
pub type Machine = esp_soc::Machine<H4>;

pub fn machine(mac: [u8; 6], flash_size: usize) -> Machine { let mut m = Machine::new(mac, SocBus::new(flash_size, mac)); m.set_debug(&esp_soc::DebugFlags::from_env()); m }

impl Soc for H4 {
    type Core = Cpu;
    type Bus = SocBus;
    const NAME: &'static str = "esp32h4";
    /// IDF v5.5.4 components/bootloader/Kconfig.projbuild: BOOTLOADER_OFFSET_IN_FLASH
    /// defaults to 0x2000 if IDF_TARGET_ESP32H4 (Kconfig.projbuild:11).
    const BOOTLOADER_OFFSET: usize = 0x2000;
    const ROM_ELF: &'static str = "esp32h4_rev0_rom.elf";
    const CPU_HZ: u64 = periph::CPU_HZ;
    const CORES: usize = 2; // SOC_CPU_CORES_NUM 2 (soc/esp32h4/include/soc/soc_caps.h:148); hart1 held, see H4-DELTA.md
    const IDLE_CHUNK: u64 = 64;
    /// the H4 ROM's initialiser table: 12-byte (dst_start, dst_end, rom_src) entries
    const ROM_DATA_TABLE: &'static [&'static str] = &["_data_table_start"];
    const ROM_DATA_TABLE_END: &'static [&'static str] = &["_data_table_end"];
    const ROM_DATA_TABLE_STRIDE: u32 = 12;
    fn new_core(_i: usize) -> Cpu {
        // The H4 core: RV32IMAFC (SOC_CPU_HAS_FPU 1, soc/esp32h4/include/soc/soc_caps.h:155;
        // the defined-0 SOC_CPU_HAS_FPU_EXT_ILL_BUG :156 means `has_ext_ill` stays false,
        // unlike the P4 profile it starts from) on the standard-CLIC core (IDF v5.5.4
        // components/riscv/include/esp_private/interrupt_clic.h:62-67: INTTHRESH_STANDARD 1,
        // MINTTHRESH_CSR 0x347, MINTSTATUS_CSR 0xFB1), so the core runs with its CLIC mode
        // (`mtvec` mode 3 / mtvt, levels, the mintthresh CSR). `user_counters` stays on as
        // the C5 clone had it (bootloader `rdcycle` entropy poll); H4 caps define no
        // SOC_CPU_HAS_CSR_PC line — Deferred in H4-DELTA.md. The hardware-loop extension in
        // the P4 profile is cloned, not sourced for the H4 (Deferred).
        let mut c = Cpu::new_esp32p4();
        c.has_ext_ill = false;
        c.clic_std = true;
        c
    }
    fn function_hooks(bus: &SocBus) -> &[u32] { &bus.ble.hooks }
    fn function_hook(core: &mut Cpu, bus: &mut SocBus) -> bool { crate::ble::intercept(core, bus) }
    fn reset_core(c: &mut Cpu, _i: usize) { Cpu::reset(c); }
    fn reset_core_with_bus(c: &mut Cpu, bus: &mut SocBus, i: usize) {
        Self::reset_core(c, i);
        if bus.sleep_mode == crate::sleep::SLEEP_DEEP { c.waiting = true; c.irq = None; }
    }
    fn peripheral_event(bus: &SocBus, cores: &mut [Cpu]) {
        // Deep sleep only (sleep.rs, as S3/C3/C6): park the core on the existing idle path.
        if bus.sleep_mode == crate::sleep::SLEEP_DEEP {
            for core in cores { core.waiting = true; core.irq = None; }
        }
    }
    fn boot_core(c: &mut Cpu, entry: u32) {
        Cpu::reset(c);
        c.pc = entry;
        // SOC_ROM_STACK_START, IDF v5.5.4 soc/esp32h4/include/soc/soc.h:197 (0x4085d350,
        // size 0x2000 :198): a stack the bootloader would have left us. Only core 0 is
        // booted here; hart1 stays held (H4-DELTA.md hart2 Deferred row).
        c.x[2] = 0x4085_D350;
    }
    /// The CLIC candidate for core 0, encoded as the core's CLIC mode takes it
    /// (`riscv_rv32::exec::CLIC_IRQ_*`): external IDs 16+ as line (ID − 16) with level and
    /// SHV, and the core-local CLINT IDs 3 (msip) / 7 (mtip) flagged `CLIC_IRQ_INTERNAL`
    /// with the literal ID in bits 4:0 so they cannot alias external lines (TRM §2.8.2.3).
    fn irqs(bus: &SocBus, out: &mut [Option<u32>]) {
        use esp_periph::clic::CLIC_EXT_OFFSET;
        use riscv_rv32::exec::{CLIC_IRQ_INTERNAL, CLIC_IRQ_LEVEL_SHIFT, CLIC_IRQ_SHV};
        let c = &bus.periph.clic;
        out[0] = c.candidate().map(|(id, level)| {
            let line = if id >= CLIC_EXT_OFFSET as usize { id as u32 - CLIC_EXT_OFFSET } else { id as u32 | CLIC_IRQ_INTERNAL };
            line | level << CLIC_IRQ_LEVEL_SHIFT | if c.vectored(id) { CLIC_IRQ_SHV } else { 0 }
        });
    }
    /// A hardware-vectored edge interrupt is no longer pending once taken. `line` is the
    /// `Trap::Interrupt` value: a bare external line, or a flagged internal ID.
    fn interrupt_taken(bus: &mut SocBus, _core: usize, line: u32) {
        use esp_periph::clic::CLIC_EXT_OFFSET;
        use riscv_rv32::exec::CLIC_IRQ_INTERNAL;
        let id = if line & CLIC_IRQ_INTERNAL != 0 { line & 0x1f } else { line + CLIC_EXT_OFFSET };
        bus.periph.clic.taken(id as usize);
        bus.irq_dirty = true;
    }
}

impl esp_soc::SocBus for SocBus {
    // No BLE/Wi-Fi/PSRAM trait overrides: the H4 caps comment out SOC_BT_SUPPORTED /
    // SOC_IEEE802154_SUPPORTED / SOC_BLE_SUPPORTED (soc_caps.h:40-41,557) and
    // SOC_SPIRAM_SUPPORTED (:82), and define no SOC_WIFI_SUPPORTED line at all, so host
    // attach calls take the esp-soc trait defaults ("this chip has no WiFi" / "no PSRAM" /
    // "BLE is unsupported"). The cloned ble/radio/wifi fields stay inert (never enabled,
    // devices unmounted) — Deferred rows in H4-DELTA.md.
    fn set_mac(&mut self, mac: [u8; 6]) {
        // BLK1 words 0x44/0x48 hold the factory MAC (esp_periph::Efuse::new layout); keep the
        // rest of word 0x48 (MAC_EXT, efuse_h4). The HW RNG is seeded from the MAC at
        // construction, so reseed it to match.
        let e = &mut self.periph.efuse;
        e.write(0x44, u32::from_be_bytes([mac[2], mac[3], mac[4], mac[5]]));
        let hi = e.read(0x48) & 0xffff_0000;
        e.write(0x48, hi | (mac[0] as u32) << 8 | mac[1] as u32);
        self.periph.rng = crate::periph::Rng::with_seed(crate::periph::mac_rng_seed(mac));
    }
    fn cycles(&self) -> u64 { self.cycles }
    fn next_deadline(&self) -> Option<u64> {
        let timer = match self.periph.cycles_until_timer() { u32::MAX => None, cycles => Some(cycles.max(1) as u64) };
        let board = self.board.next_deadline().map(|at| at.saturating_sub(self.cycles).max(1));
        let deadline = timer.into_iter().chain(board).min();
        // Only while UART input is queued or an INT_ENA latency is pending (one flag test otherwise).
        let deadline = if self.uart_busy { deadline.into_iter().chain(self.uart_deadline()).min() } else { deadline };
        // work_pending is false on idle rounds; it covers both SPI and RX/TX.
        if self.periph.work_pending && (self.periph.optional.i2s0.rx_running() || self.periph.optional.i2s0.tx_running()) { Some(deadline.unwrap_or(u64::MAX).min(256)) } else { deadline }
    }
    /// EX283: skip idle time to `next_deadline` when every active device is bounded.
    fn idle_skip_limit(&self) -> u64 {
        let p = &self.periph;
        let air = p.wifi_mac.link.on_air();
        if air && p.wifi_mac.link.host_may_answer() || p.untimed_activity() || (self.uart_pins && self.board.next_deadline().is_none()) { return 0; }
        let mut limit = u64::from(u32::MAX >> 1);
        if air { limit = limit.min(p.wifi_mac.link.quiet_until().saturating_mul(crate::periph::CPU_HZ / 1_000_000).saturating_sub(self.cycles)); }
        if let Some(due) = p.usb.sof_due() { limit = limit.min(due); }
        esp_periph::whole_chunks_before(limit, <crate::soc::H4 as Soc>::IDLE_CHUNK)
    }
    fn irq_dirty(&mut self) -> &mut bool { &mut self.irq_dirty }
    fn refresh_irq(&mut self) -> bool { self.periph.refresh_lines(); true }
    fn misc(&mut self) -> &mut Misc { &mut self.periph.misc }
    fn flash_patch(&self) -> Option<(usize, &[u8])> { self.ble.original_flash.as_ref().map(|(off, bytes)| (*off, bytes.as_slice())) }
    fn load_bytes(&mut self, addr: u32, data: &[u8]) -> Result<(), String> { SocBus::load_bytes(self, addr, data) }
    fn write_flash(&mut self, offset: usize, data: &[u8]) -> Result<(), String> { SocBus::write_flash(self, offset, data) }
    fn read_flash(&self, offset: usize, len: usize) -> Option<&[u8]> {
        self.flash.get(offset..).and_then(|tail| tail.get(..len))
    }
    fn flash_len(&self) -> usize { self.flash.len() }
    /// Copy the RAM segments and map the flash-resident ones through the MMU, as the 2nd-stage
    /// bootloader would. One flat window for code and data makes this straightforward here;
    /// the system registers the bootloader would have set up are not preset, so this is a
    /// shortcut for firmware that does not depend on them.
    fn boot_app(&mut self, app_off: usize) -> Result<u32, String> {
        let image = self.flash.get(app_off..).ok_or("app offset beyond flash")?;
        let img = esp_soc::image::parse(image)?;
        let shift = self.page_shift();
        for s in &img.segments {
            let start = app_off + s.file_off as usize;
            let end = start + s.len as usize;
            if end > self.flash.len() { return Err("segment beyond flash".into()); }
            if (FLASH_LOW..FLASH_HIGH).contains(&s.load_addr) {
                let mask = (1u32 << shift) - 1;
                if (s.load_addr & mask) != (start as u32 & mask) {
                    return Err(format!("segment {:#x} not page-aligned with flash offset {:#x}", s.load_addr, start));
                }
                let window_end = FLASH_LOW + ((MMU_ENTRIES as u32) << shift);
                if !s.load_addr.checked_add(s.len).is_some_and(|end| end <= window_end) {
                    return Err("segment beyond the flash window".into());
                }
                let first_page = (start as u32) >> shift;
                let npages = ((s.load_addr & mask) + s.len + mask) >> shift;
                for i in 0..npages {
                    let idx = (((s.load_addr - FLASH_LOW) >> shift) + i) as usize;
                    self.mmu[idx] = MMU_VALID | ((first_page + i) & 0x1ff);
                }
                self.invalidate_flash_code();
            } else {
                let data = self.flash[start..end].to_vec();
                SocBus::load_bytes(self, s.load_addr, &data)?;
            }
        }
        Ok(img.entry)
    }
    /// Digital peripherals re-created; SRAM, the LP domain and the efuses kept.
    fn reboot(&mut self, mac: [u8; 6]) -> u32 {
        self.sleep_mode = 0;
        esp_soc::ble::restore_patched_flash(&mut self.ble.original_flash, &mut self.flash);
        self.ble.reset(self.cycles);
        let cause = self.periph.lpsys.reset_cause;
        let host_temp = self.periph.adc.temperature_celsius();
        let mut old = std::mem::replace(&mut self.periph, periph::Peripherals::new(mac));
        let p = &mut self.periph;
        p.efuse = old.efuse;
        p.optional.i2s0.keep_rx_input(&mut old.optional.i2s0);
        p.optional.i2s0.take_capture(&mut old.optional.i2s0);   // host TX capture is not chip state
        p.adc.analog = old.adc.analog;
        if let Some(t) = host_temp { p.adc.set_temperature_celsius(t); } // host ambient survives a chip reset
        p.optional.sdio.stats = old.optional.sdio.stats;   // counts for the whole run
        p.adc.analog.set_stream_clock_offset(self.cycles); // the new peripheral clock starts at zero
        p.misc.log_unknown = old.misc.log_unknown;
        p.usb.connected = old.usb.connected;
        p.usb.rx_dropped = old.usb.rx_dropped;
        // The LP domain is not reset by a CPU or system reset: the STORE registers, the RTC
        // timer and the watchdog keep running, and the ROM reads the cause from LP_CLKRST.
        p.lpsys = old.lpsys;
        p.lpsys.sw_reset = false;
        p.lpsys.reset_cause = cause;
        // A deep-sleep wake (cause 5) leaves its latch in the always-on PMU:
        // carry STATUS0 (+0x144, pmu_reg.h:2515) across so
        // `esp_sleep_get_wakeup_cause` reads it after the reboot.
        if cause == 5 { p.pmu.write(0x144, old.pmu.read(0x144)); }
        p.assist_debug.saved_pc = old.misc.cur_pc;   // where the core was when the reset took effect
        // The flash chip is on the board, not in the chip: its JEDEC capacity survives a reset.
        p.spi0.0.jedec = old.spi0.0.jedec;
        p.spi1.0.jedec = old.spi1.0.jedec;
        // Nor is the PSRAM on CS1: the array (`self.psram`, in the bus) is untouched by a
        // reboot like the S3's, and its presence/MR2 density re-arm on the fresh engines —
        // `Peripherals::new` forces `has_psram` false on the H4, so both are carried over
        // (mirrors esp32s3 soc.rs reboot: `psram_mr[2]` kept on both SPI engines).
        p.spi0.0.has_psram = old.spi0.0.has_psram;
        p.spi1.0.has_psram = old.spi1.0.has_psram;
        p.spi0.0.psram_mr[2] = old.spi0.0.psram_mr[2];
        p.spi1.0.psram_mr[2] = old.spi1.0.psram_mr[2];
        p.gpio.restore_external(&old.gpio);
        // Strapping pins are board wiring, not chip state: re-latch the strap word
        // from the restored pad levels (host/board drives carried by
        // restore_external; undriven pads keep their reset-high level, the
        // io_mux_reg.h `1XXXX` SPI-boot row). A host set_strap drives the same
        // pads (below), so both seams agree across a reset.
        p.gpio.strap = periph::strap_word_from_levels(p.gpio.input);
        // The access point and the network behind it are the world outside the chip.
        p.wifi_mac.link = old.wifi_mac.link.surviving_reboot();
        self.mmu = [0; MMU_ENTRIES];
        self.mmu_index = 0;
        self.mmu_power_ctrl = 0;
        self.invalidate_flash_code();   // the MMU, and flash the BLE hooks had patched
        // The LP core is held in reset across a chip reset (its RAM and the LP_TIMER state in
        // lpsys survive, the fresh PMU's wakeup_en is 0): HP firmware reloads and re-runs it
        // on every boot (`ulp_lp_core_load_binary` + `ulp_lp_core_run`), so nothing is lost.
        self.lp_cpu = None;
        self.lp_asleep = false;
        self.lp_sleep_reset = false;
        self.lp_acc = 0;
        self.board.guest_reset(self.cycles, cause);
        self.attach_board_devices();
        for area in self.debug.iter() { esp_periph::Dispatch::debug(&mut self.periph, area, true); }
        self.periph.misc.log_all = self.debug.has("mmio");
        cause
    }
    fn sw_reset(&self) -> bool { self.periph.lpsys.sw_reset }
    fn request_reset(&mut self, cause: u32) { self.periph.lpsys.sw_reset = true; self.periph.lpsys.reset_cause = cause; }
    fn reset_cause(&self) -> u32 { self.periph.lpsys.reset_cause }
    fn last_fault(&self) -> Option<(u32, bool)> { self.last_fault }
    /// Console streams: USB-Serial/JTAG, UART0, UART1, and the LP UART in slot 3 (the H4 has
    /// no HP UART2; the generic `[uart2]` prefix label in prefix mode belongs to that slot).
    /// LP UART lines are tagged `[lp] ` at line starts here so the source is visible in the
    /// captured stream itself, whichever consumer (stdout, web, wasm) reads slot 3.
    fn console_take(&mut self) -> [Vec<u8>; 4] {
        let lp_raw = std::mem::take(&mut self.periph.lp_uart.tx_out);
        let mut lp = Vec::with_capacity(lp_raw.len());
        for &b in &lp_raw {
            if self.lp_line_start && b != b'\n' { lp.extend_from_slice(b"[lp] "); self.lp_line_start = false; }
            lp.push(b);
            if b == b'\n' { self.lp_line_start = true; }
        }
        [std::mem::take(&mut self.periph.usb.tx_out), std::mem::take(&mut self.periph.uart[0].tx_out), std::mem::take(&mut self.periph.uart[1].tx_out), lp]
    }
    fn serial_input(&mut self, data: &[u8]) {
        let before = self.periph.usb.irq();
        self.periph.usb.host_input(data);
        self.irq_dirty |= before != self.periph.usb.irq();
    }
    fn uart_input(&mut self, n: usize, data: &[u8]) {
        let Some(u) = self.periph.uart.get_mut(n) else { return };
        let before = u.irq();
        self.uart_busy = true;
        u.host_input_queued(data);   // paced by the bus tick (`pace_uart_input`)
        self.irq_dirty |= before != u.irq();
    }
    fn uart_input_room(&self, n: usize) -> usize { self.periph.uart.get(n).map_or(0, |u| u.input_room()) }
    fn analog_set(&mut self, pin: u8, src: esp_periph::AnalogSource) {
        let offset = self.peripheral_clock_offset();
        self.periph.adc.analog.set(pin, src);
        self.periph.adc.analog.set_stream_clock_offset(offset);
    }
    // 6 SARADC channels on the H4 (IDF v5.5.4 soc/esp32h4/include/soc/soc_caps.h:116,
    // SOC_ADC_CHANNEL_NUM 6; the C6 has 7), so channels/pads 0..=5 only.
    fn adc_set_raw(&mut self, pin: u8, raw: u16) -> bool { pin <= 6 && self.periph.adc.analog.set_raw(pin, raw) }
    // No `temp_set` override: SOC_TEMP_SENSOR_SUPPORTED is commented out on the H4
    // (soc_caps.h:44, IDF-12404) — the trait default refuses (Deferred).
    fn adc_observation(&self, pin: u8) -> Option<esp_periph::AdcObservation> {
        (pin <= 6).then(|| self.periph.adc.analog.observation(pin))
    }
    fn gpio_release_input(&mut self, pin: u8) {
        self.irq_dirty |= esp_soc::gpio::release_and_report(&mut self.periph.gpio, &mut self.gpio_events, self.cycles, pin);
    }
    fn gpio_set_input(&mut self, pin: u8, level: bool) {
        self.irq_dirty |= self.periph.gpio.set_input(pin, level);
        if let Some(ev) = &mut self.gpio_events { ev.push((self.cycles, pin, level)); }
    }
    fn set_flash_size(&mut self, bytes: usize) {
        self.flash = vec![0xff; bytes];
        self.invalidate_flash_code();
        let cap = bytes.trailing_zeros() as u8; self.periph.spi1.0.jedec[2] = cap; self.periph.spi0.0.jedec[2] = cap;
    }
    fn set_strap(&mut self, v: u32) {
        // Host strap seam (the `--strap` CLI value): store the word the ROM will
        // read at GPIO_STRAP_REG and drive the strap pads to match, so a later
        // reboot re-latches the same word from pad levels (see reboot()).
        self.periph.gpio.strap = v;
        for &(pin, bit) in &periph::STRAP_PINS { self.periph.gpio.set_input(pin, v & (1 << bit) != 0); }
    }
    fn set_reset_cause(&mut self, c: u32) { self.periph.lpsys.reset_cause = c; }
    fn set_debug(&mut self, f: &esp_soc::DebugFlags) {
        self.debug = f.clone();
        for area in f.iter() { esp_periph::Dispatch::debug(&mut self.periph, area, true); }
        self.periph.misc.log_all = f.has("mmio");
    }
    fn observe_gpio(&mut self, on: bool) { self.gpio_events = if on { Some(Vec::new()) } else { None }; }
    fn take_gpio_events(&mut self) -> Vec<(u64, u8, bool)> { self.gpio_events.as_mut().map(std::mem::take).unwrap_or_default() }
    fn gpio_input(&self) -> u64 { self.periph.gpio.input }
    fn gpio_state(&self, pin: u8) -> Option<esp_soc::GpioState> {
        // 29 GPIOs (0..=28): IDF v5.5.4 soc/esp32h4/include/soc/soc_caps.h:209,228
        // (SOC_GPIO_PIN_COUNT 29, SOC_GPIO_IN_RANGE_MAX 28; the C6 has 31/30).
        if pin > 39 { return None; }
        // H4 pads start at IO_MUX +0x0 (io_mux_reg.h:155), so pin n is at +4n.
        let mux = self.periph.io_mux.read(u32::from(pin) * 4);
        Some(esp_soc::GpioState::new(
            self.periph.gpio.out & (1u64 << pin) != 0,
            self.periph.gpio.enable & (1u64 << pin) != 0,
            mux & (1 << 8) != 0,
            mux & (1 << 7) != 0,
        ))
    }
    fn pwm_output(&self, pin: u8) -> Option<(f64, u32)> { self.periph.ledc.output(&self.periph.gpio, pin).or_else(|| self.periph.mcpwm.output(&self.periph.gpio, pin)) }

    fn board(&mut self) -> &mut dyn BoardModel { &mut *self.board }
    fn board_ref(&self) -> &dyn BoardModel { &*self.board }
    fn replace_board(&mut self, board: Box<dyn BoardModel>) -> Option<Box<dyn BoardModel>> { Some(std::mem::replace(&mut self.board, board)) }
    fn i2s_input(&mut self, port: usize) -> Option<&mut esp_periph::i2s::PcmInput> { if port == 0 { Some(self.periph.optional.i2s0.rx_input()) } else { None } }
    fn pcm_sources(&self) -> Option<&esp_periph::i2s::PcmSources> { self.periph.optional.i2s0.pcm_bank_ref() }
    fn attach_pcm_sources(&mut self) -> Option<&mut esp_periph::i2s::PcmSources> {
        self.flush_ticks();
        Some(esp_soc::soc::attach_pcm_sources(self.periph.optional.i2s0.pcm_bank(), self.cycles, periph::CPU_HZ))
    }
    fn audio(&self) -> (&[i16], u32) { let a = &self.periph.optional.i2s0; (&a.pcm, a.sample_rate) }
    fn audio_frames(&self) -> u64 { self.periph.optional.i2s0.frames_out }
    fn keep_audio(&mut self) { self.periph.optional.i2s0.keep_pcm = true; }
    // The map register holds the CLIC ID (line + 16, interrupt_clic.c:17), so the sources
    // behind a bare external line are those routed to ID line + 16 (as on P4/S31).
    fn irq_sources_of(&self, _core: usize, line: u32) -> Vec<usize> { (0..src::COUNT).filter(|&s| self.periph.intmtx.map[s] == line + esp_periph::clic::CLIC_EXT_OFFSET).collect() }
    fn report(&self) -> String {
        let mut r = Vec::new();
        if self.periph.spi2.transfers > 0 { r.push(format!("[emu] spi2: {} transfers", self.periph.spi2.transfers)); }
        if self.periph.rmt.rmt.tx_count > 0 { r.push(format!("[emu] rmt: {} transmissions", self.periph.rmt.rmt.tx_count)); }
        if self.periph.radio.scans > 0 { r.push(format!("[emu] 802.15.4: {} energy scans, last channel {} = {} dBm", self.periph.radio.scans, self.periph.radio.channel(), self.periph.radio.ed_rss)); }
        if self.lp_steps > 0 { r.push(format!("[emu] lp-core: {} instructions", self.lp_steps)); }
        let b = self.board.report(); if !b.is_empty() { r.push(b); }
        let wifi = self.periph.wifi_mac.link.report();
        if !wifi.is_empty() { r.push(wifi); }
        r.extend(self.periph.usb.report());
        r.join("\n")
    }
}

