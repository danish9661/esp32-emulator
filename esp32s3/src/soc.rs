//! The ESP32-S3 as a `Soc`: two LX7 cores on `bus::SocBus`, and the questions the machine asks
//! its bus (console, reset, app boot, board, audio, interrupt routing).
use crate::bus::{SocBus, DBUS_HIGH, DBUS_LOW, IBUS_HIGH, IBUS_LOW, MMU_ENTRIES, MMU_INVALID, SRC_FLASH};
use crate::periph::{self, NUM_SOURCES};
use esp_periph::Misc;
use esp_soc::{BoardModel, CoreState, Soc};
use xtensa_lx7::state::ps;
use xtensa_lx7::Cpu;

pub struct S3;
pub type Machine = esp_soc::Machine<S3>;

/// A machine with the default 8 MB flash / 2 MB requested PSRAM and no board (`bus.board` selects one);
/// the request coheres to the smallest coded octal chip (4 MB), see `bus::coherent_psram_size`.
pub fn machine(mac: [u8; 6]) -> Machine { let mut m = Machine::new(mac, SocBus::new(8 << 20, 2 << 20, mac)); m.set_debug(&esp_soc::DebugFlags::from_env()); m }

impl Soc for S3 {
    type Core = Cpu;
    type Bus = SocBus;
    const NAME: &'static str = "esp32s3";
    const ROM_ELF: &'static str = "esp32s3_rev0_rom.elf";
    const CPU_HZ: u64 = periph::CPU_HZ;
    const CORES: usize = 2;
    const IDLE_CHUNK: u64 = 64 * 8;
    const ROM_DATA_TABLE: &'static [&'static str] = &["_data_start"];
    fn new_core(i: usize) -> Cpu { Cpu::new(if i == 0 { 0xCDCD } else { 0xABAB }) }
    fn new_core_with_bus(i: usize, bus: &SocBus) -> Cpu {
        let mut core = Self::new_core(i);
        core.fetch_cache = bus.fetch_cache.clone();
        core
    }
    fn function_hooks(bus: &SocBus) -> &[u32] { &bus.ble.hooks }
    fn function_hook(core: &mut Cpu, bus: &mut SocBus) -> bool { crate::ble::intercept(core, bus) }
    fn reset_core(c: &mut Cpu, i: usize) { Cpu::reset(c); if i == 1 { c.prid = 0xABAB; } }
    #[inline]
    fn reset_core_with_bus(c: &mut Cpu, bus: &mut SocBus, i: usize) {
        Self::reset_core(c, i);
        if bus.sleep_mode == crate::sleep::SLEEP_DEEP { c.waiting = true; c.intenable = 0; c.interrupt = 0; }
        // Reset clears external levels and edge history even if no source changed.
        // Force the existing routing refresh past its unchanged-source filter once.
        bus.irq_dirty = true;
        bus.periph.intmatrix_dirty = true;
    }
    fn peripheral_event(bus: &SocBus, cores: &mut [Cpu]) {
        // Deep sleep only (sleep.rs, as classic): park snapshots on the existing idle path.
        if bus.sleep_mode == crate::sleep::SLEEP_DEEP {
            for core in cores { core.waiting = true; core.intenable = 0; core.interrupt = 0; }
        }
    }
    fn boot_core(c: &mut Cpu, entry: u32) {
        Cpu::reset(c);
        c.pc = entry;
        c.ps = ps::WOE | ps::UM;      // windows enabled, user vector; INTLEVEL 0
        c.vecbase = 0x4000_0000;
        c.set_ar(1, 0x3FCE_B000);     // bootloader stack (in DRAM, app treats as free)
        c.set_ar(0, 0);
    }
    fn irqs(bus: &SocBus, out: &mut [u32]) { let (l0, l1) = bus.periph.cpu_lines_both(); out[0] = l0; out[1] = l1; }
    /// Core 0 is always running. SYSTEM_CORE_1_CONTROL_0 controls core 1's clock gate, reset,
    /// and run-stall state.
    fn core_state(bus: &SocBus, core: usize) -> CoreState {
        if core == 0 { return CoreState::Running; }
        let (clk, reset, stall) = bus.periph.core1_control();
        if reset { CoreState::Reset } else if clk && !stall { CoreState::Running } else { CoreState::Held }
    }
}

impl esp_soc::SocBus for SocBus {
    fn enable_ble(&mut self, elf: &esp_soc::elf::Elf) -> Result<(), String> { self.ble.enable(&elf.by_name, elf.symbol_sizes.get("esp_bt_controller_init").copied().unwrap_or(0), &<Self as esp_soc::ble::vhci::VhciBus>::abi()) }
    fn ble_enabled(&self) -> bool { !self.ble.hooks.is_empty() }
    fn ble_pending_commands(&self) -> usize { self.ble.session.pending_commands() }
    fn ble_command(&mut self, command: &str) -> Result<(), String> { self.ble.command(command, self.cycles, periph::CPU_HZ) }
    fn ble_keep_log(&mut self) { self.ble.lines.keep(); }
    fn ble_log_take(&mut self) -> Option<String> { self.ble.lines.take() }
    fn ble_att_claim(&mut self) { self.ble.session.claim_att() }
    fn ble_att_deliver(&mut self, deliver: &mut dyn FnMut(&esp_soc::ble::peer::AttEvent) -> bool) { self.ble.session.deliver_att(deliver) }
    fn ble_nearby(&mut self, list: Vec<esp_soc::ble::peer::Nearby>) -> Result<(), String> { self.ble.set_nearby(list, self.cycles, periph::CPU_HZ) }
    fn ble_hci_forward(&mut self, enabled: bool) -> Result<(), String> {
        if self.ble.hooks.is_empty() { return Err("BLE HCI forwarding requires the virtual BLE controller and the application ELF".into()) }
        if enabled { self.ble.session.forward_hci(); } else { self.ble.session.stop_forwarding(); }
        Ok(())
    }
    fn ble_hci_forward_mode(&mut self, mode: u32) -> Result<(), String> {
        if self.ble.hooks.is_empty() { return Err("BLE HCI forwarding requires the virtual BLE controller and the application ELF".into()) }
        match mode {
            0 => self.ble.session.stop_forwarding(),
            1 | 2 => self.ble.session.forward_hci_mode(mode - 1),
            _ => return Err("BLE HCI forwarding mode must be 0, 1 or 2".into()),
        }
        Ok(())
    }
    fn ble_hci_forwarding(&self) -> bool { self.ble.session.is_forwarding() }
    fn ble_hci_take(&mut self) -> Vec<Vec<u8>> { self.ble.session.take_hci() }
    fn ble_hci_rx_push(&mut self, packet: &[u8]) -> Result<(), String> { self.ble.session.push_hci(packet) }
    fn ble_hci_rx_fragments(&self) -> u64 { self.ble.session.hci_rx_fragments() }
    fn set_net_tap(&mut self, tap: esp_soc::netcap::NetTap) -> Result<(), String> {
        self.periph.wifi.link.set_tap(tap);
        Ok(())
    }
    fn add_wifi_ap(&mut self, cfg: esp_soc::wifi::ApConfig) -> Result<(), String> {
        self.flush_ticks();
        self.periph.wifi.link.add_ap(cfg, &self.debug)
    }
    fn attach_wifi(&mut self, cfg: esp_soc::wifi::ApConfig, nat: Option<esp_soc::nat::Nat>) -> Result<(), String> {
        self.flush_ticks();
        self.periph.wifi.link.attach_new(cfg, nat, &self.debug);
        self.refresh_tick_budget();
        Ok(())
    }
    fn set_wifi_csi_replay(&mut self, records: Vec<esp_soc::wifi::csi::CsiRecord>, loop_: bool) -> Result<(), String> {
        self.periph.wifi.link.set_csi_replay(records, loop_);
        Ok(())
    }
    fn attach_wifi_station(&mut self, cfg: esp_soc::wifi::sta::StaConfig) -> Result<(), String> {
        self.flush_ticks();
        let log = self.debug.has("wifi-frames");
        self.periph.wifi.link.attach_station(esp_soc::wifi::sta::VirtualSta::new(cfg, log))?;
        self.refresh_tick_budget();
        Ok(())
    }
    fn wifi_nearby(&mut self, list: Vec<esp_soc::wifi::BeaconAp>) -> Result<Vec<(esp_soc::wifi::BeaconAp, &'static str)>, String> { self.periph.wifi.link.set_beacons(list).ok_or_else(|| "no virtual access point".to_string()) }
    fn attach_nat(&mut self, nat: Option<esp_soc::nat::Nat>, local_ntp: bool) -> Result<(), String> { self.flush_ticks(); self.periph.wifi.link.set_nat(nat, local_ntp) }
    fn set_ethernet_relay(&mut self, enabled: bool) -> Result<(), String> {
        self.flush_ticks();
        self.periph.wifi.link.set_relay(enabled);
        Ok(())
    }
    fn take_ethernet_frames(&mut self) -> Vec<Vec<u8>> {
        self.flush_ticks();
        self.periph.wifi.link.take_relay_frames()
    }
    fn receive_ethernet_frame(&mut self, frame: &[u8]) -> Result<(), String> {
        self.flush_ticks();
        self.periph.wifi.link.receive_relay_frame(frame)
    }
    fn set_wifi_radius(&mut self, enabled: bool) -> Result<(), String> {
        self.flush_ticks();
        self.periph.wifi.link.set_radius_enabled(enabled)
    }
    fn take_wifi_radius_packets(&mut self) -> Vec<Vec<u8>> {
        self.flush_ticks();
        self.periph.wifi.link.take_radius_packets()
    }
    fn receive_wifi_radius_packet(&mut self, packet: &[u8]) -> Result<(), String> {
        self.flush_ticks();
        self.periph.wifi.link.receive_radius_packet(packet)
    }
    fn deliver_wifi_radius_pmk(&mut self, pmk: &[u8; 32]) -> Result<(), String> {
        self.flush_ticks();
        self.periph.wifi.link.deliver_radius_pmk(pmk)
    }
    fn set_wifi_radius_client(&mut self, client: esp_soc::wifi::radius::RadiusClient) -> Result<(), String> {
        self.flush_ticks();
        self.periph.wifi.link.set_radius_client(Some(client))
    }
    fn take_espnow_frames(&mut self) -> Vec<Vec<u8>> {
        self.flush_ticks();
        self.periph.wifi.link.take_espnow_frames()
    }
    fn receive_espnow_frame(&mut self, frame: &[u8]) -> Result<(), String> {
        self.flush_ticks();
        self.periph.wifi.link.receive_espnow_frame(frame)
    }
    fn set_mac(&mut self, mac: [u8; 6]) {
        // BLK1 words 0x44/0x48 hold the factory MAC (esp_periph::Efuse::new layout); keep the
        // rest of word 0x48 (the wafer bits the constructor set).
        let e = &mut self.periph.efuse;
        e.write(0x44, u32::from_be_bytes([mac[2], mac[3], mac[4], mac[5]]));
        let hi = e.read(0x48) & 0xffff_0000;
        e.write(0x48, hi | (mac[0] as u32) << 8 | mac[1] as u32);
    }
    fn cycles(&self) -> u64 { self.cycles }
    fn next_deadline(&self) -> Option<u64> { Some(SocBus::next_deadline(self)) }
    fn irq_dirty(&mut self) -> &mut bool { &mut self.irq_dirty }
    // Only the WASM JIT helpers currently stop before deferred device accesses.
    // `ESP32SIM_VQ_NATIVE` opts a native run in; it is only sound with `--no-jit`.
    fn can_defer(&self) -> bool { cfg!(target_arch = "wasm32") || std::env::var_os("ESP32SIM_VQ_NATIVE").is_some() }
    fn set_defer(&mut self, on: bool) { self.defer_mmio = on; self.mmio_deferred = false; }
    fn take_deferred(&mut self) -> bool { std::mem::take(&mut self.mmio_deferred) }
    fn refresh_irq(&mut self) -> bool {
        // Inputs are sampled at refresh boundaries. Clearing and reasserting a source
        // between samples cannot create a second edge at the CPU.
        let dirty = self.periph.lines_dirty() || self.periph.intmatrix_dirty;
        self.periph.intmatrix_dirty = false;
        dirty
    }
    fn flush_ticks(&mut self) { SocBus::flush_ticks(self) }
    fn touch_input(&mut self, x: u16, y: u16, down: bool) {
        self.board.touch_at(self.cycles, x, y, down);
        if self.board.next_deadline().is_some() { self.refresh_tick_budget(); }
    }
    fn misc(&mut self) -> &mut Misc { &mut self.periph.misc }
    fn load_bytes(&mut self, addr: u32, data: &[u8]) -> Result<(), String> { SocBus::load_bytes(self, addr, data) }
    fn write_flash(&mut self, offset: usize, data: &[u8]) -> Result<(), String> {
        esp_soc::ble::write_around_patch(&mut self.ble.original_flash, &mut self.flash, offset, data)?;
        self.note_written(SRC_FLASH, offset, data.len());
        Ok(())
    }
    fn read_flash(&self, offset: usize, len: usize) -> Option<&[u8]> {
        self.flash.get(offset..).and_then(|tail| tail.get(..len))
    }
    fn flash_len(&self) -> usize { self.flash.len() }
    fn flash_patch(&self) -> Option<(usize, &[u8])> { self.ble.original_flash.as_ref().map(|(off, bytes)| (*off, bytes.as_slice())) }
    fn restore_flash_patch(&mut self) {
        if let Some((off, len)) = self.ble.restore_flash(&mut self.flash) { self.note_written(SRC_FLASH, off, len); }
    }
    /// Copy IRAM/DRAM segments, map IROM/DROM through the MMU, as the 2nd-stage bootloader would.
    fn boot_app(&mut self, app_off: usize) -> Result<u32, String> {
        let image = self.flash.get(app_off..).ok_or("app offset beyond flash")?;
        let img = esp_soc::image::parse(image)?;
        self.periph.system.preset_after_bootloader();
        self.periph.rtc.preset_after_bootloader();
        for s in &img.segments {
            let start = app_off + s.file_off as usize;
            let end = start + s.len as usize;
            if end > self.flash.len() { return Err("segment beyond flash".into()); }
            let flash_mapped = (DBUS_LOW..DBUS_HIGH).contains(&s.load_addr) || (IBUS_LOW..IBUS_HIGH).contains(&s.load_addr);
            if flash_mapped {
                // esptool aligns segments so vaddr and flash offset agree modulo 64 KiB
                if (s.load_addr & 0xffff) != (start as u32 & 0xffff) { return Err(format!("segment {:#x} not page-aligned with flash offset {:#x}", s.load_addr, start)); }
                let window_end = if s.load_addr < DBUS_HIGH { DBUS_HIGH } else { IBUS_HIGH };
                if !s.load_addr.checked_add(s.len).is_some_and(|end| end <= window_end) {
                    return Err("segment beyond the flash window".into());
                }
                let first_page = (start as u32) >> 16;
                let npages = ((s.load_addr & 0xffff) + s.len + 0xffff) >> 16;
                for i in 0..npages {
                    let vpage = (((s.load_addr & 0x1FF_FFFF) >> 16) + i) as usize;
                    self.mmu[vpage] = first_page + i;
                }
                self.invalidate_tlb();
            } else {
                let data = self.flash[start..end].to_vec();
                SocBus::load_bytes(self, s.load_addr, &data)?;
            }
        }
        Ok(img.entry)
    }
    /// Digital peripherals re-initialised, cache MMU invalid; SRAM, RTC memories, efuses and the
    /// RTC-domain registers survive, as on silicon. Returns the cause the ROM will report.
    fn reboot(&mut self, mac: [u8; 6]) -> u32 {
        self.sleep_mode = 0;
        self.ble.restore_flash(&mut self.flash);
        self.ble.reset(self.cycles, periph::CPU_HZ);
        self.flush_ticks();
        self.cancel_spi2_timing();
        let cause = self.periph.rtc.reset_cause;
        let host_temp = self.periph.rtc.temperature_celsius();
        let mut old = std::mem::replace(&mut self.periph, periph::Peripherals::new(mac));
        let sd_base = old.sd_cycle_base + old.clock_cycles();
        let p = &mut self.periph;
        // The host AP and network survive a guest reboot; only the MAC and relay queues reset.
        p.wifi.link = old.wifi.link.surviving_reboot();
        // Host camera cadence and logging survive; guest capture state resets.
        p.lcd_cam.frame_cycles = old.lcd_cam.frame_cycles;
        p.efuse = old.efuse;
        p.i2s0.keep_rx_input(&mut old.i2s0); p.i2s1.keep_rx_input(&mut old.i2s1);
        p.rtc.analog = old.rtc.analog;
        p.adc.analog = old.adc.analog; // the DIGI store of the same host sources (see adc_set_raw)
        p.rtc.touch_touched = old.rtc.touch_touched; // host-set pads, like the analog sources
        if let Some(t) = host_temp { p.rtc.set_temperature_celsius(t); } // host ambient survives a chip reset
        p.rtc.analog.set_stream_clock_offset(self.cycles); // ticks flushed; the new peripheral clock starts at zero
        p.adc.analog.set_stream_clock_offset(self.cycles);
        p.gpio.restore_external(&old.gpio);
        p.gpio.strap = old.gpio.strap;
        p.misc.log_unknown = old.misc.log_unknown;
        p.spi0.jedec = old.spi0.jedec; p.spi1.jedec = old.spi1.jedec;   // the flash chip is not reset: its ID keeps the --flash-mb capacity
        // Nor is the octal flash (it stays in its OPI mode until the ROM
        // resets it) or the PSRAM (MR2 is read-only and keeps its density).
        p.spi0.octal_flash = old.spi0.octal_flash; p.spi1.octal_flash = old.spi1.octal_flash; p.spi1.flash_cr2 = old.spi1.flash_cr2;
        p.spi0.psram_mr[2] = old.spi0.psram_mr[2]; p.spi1.psram_mr[2] = old.spi1.psram_mr[2];
        p.rtc.ram = old.rtc.ram; p.rtc.slow_ticks = old.rtc.slow_ticks; p.rtc.reset_cause = cause;
        p.usb.connected = old.usb.connected;            // the host side of the USB cable is not reset
        p.usb.rx_dropped = old.usb.rx_dropped;          // the end-of-run count is for the whole run
        // The card keeps its power and its state; IDF's init resets it with CMD0. The USB-OTG
        // cable stays plugged in; the host sees the reset core's pull-up go.
        p.sdmmc.devices = std::mem::take(&mut old.sdmmc.devices); p.sdmmc.stats = old.sdmmc.stats; p.sd_cycle_base = sd_base;
        if let Some(link) = old.usb_otg.link.take() { p.usb_otg.stats = old.usb_otg.stats; p.usb_otg.reattach(old.usb_otg.now, link); }
        p.rtc.ram.write(0x38, cause | (cause << 6));
        p.rtc.ram.write(0x98, 0);                       // watchdog disarmed by the reset; the ROM re-arms it
        if p.usb_phy_to_otg() { p.route_usb_phy(); }    // RTC_CNTL_USB_CONF survives the reset, and with it the PHY's owner
        esp_periph::Dispatch::refresh_optional(p, periph::USB_OTG_BLOCK);
        p.i2s0.take_capture(&mut old.i2s0); p.i2s1.take_capture(&mut old.i2s1);   // keep the captured audio continuous
        self.mmu = [MMU_INVALID; MMU_ENTRIES];
        self.invalidate_tlb();
        // LP RISC-V hart (ulp_riscv.rs): held in reset by the chip reset, edges re-synced
        // to the surviving RTC ram so only a fresh start trigger restarts it.
        self.lp_cpu = None; self.lp_done = false; self.lp_done_ticks = 0; self.lp_acc = 0;
        self.lp_sync_prev();
        self.reset_approximate_cache();
        self.board.guest_reset(self.cycles, cause);
        self.attach_board_devices();
        self.refresh_tick_budget();
        self.irq_dirty = true;
        for area in self.debug.iter() { esp_periph::Dispatch::debug(&mut self.periph, area, true); }
        self.periph.misc.log_all = self.debug.has("mmio");
        cause
    }
    fn sw_reset(&self) -> bool { self.periph.rtc.sw_reset }
    fn request_reset(&mut self, cause: u32) { self.periph.rtc.sw_reset = true; self.periph.rtc.reset_cause = cause; }
    fn reset_cause(&self) -> u32 { self.periph.rtc.reset_cause }
    fn last_fault(&self) -> Option<(u32, bool)> { self.last_fault }
    fn console_take(&mut self) -> [Vec<u8>; 4] {
        [std::mem::take(&mut self.periph.usb.tx_out), std::mem::take(&mut self.periph.uart[0].tx_out), std::mem::take(&mut self.periph.uart[1].tx_out), std::mem::take(&mut self.periph.uart[2].tx_out)]
    }
    fn serial_input(&mut self, data: &[u8]) {
        let before = self.periph.usb.irq();
        self.periph.usb.host_input(data);
        self.irq_dirty |= before != self.periph.usb.irq();
    }
    fn uart_input(&mut self, n: usize, data: &[u8]) {
        let Some(u) = self.periph.uart.get_mut(n) else { return };
        let before = u.irq();
        u.host_input_queued(data);   // paced by the bus tick (`pace_uart_input`)
        self.irq_dirty |= before != u.irq();
        self.refresh_tick_budget();
    }
    fn uart_input_room(&self, n: usize) -> usize { self.periph.uart.get(n).map_or(0, |u| u.input_room()) }
    fn analog_set(&mut self, pin: u8, src: esp_periph::AnalogSource) {
        let offset = self.peripheral_clock_offset();
        // Two analog stores on the S3: rtc.analog feeds the SENS one-shot
        // path, adc.analog feeds APB-SAR DIGI continuous. A host source is
        // one physical pad voltage, so every host setter feeds both --
        // feeding only the SENS store left DIGI reading raw=0 forever
        // (FE-seams guest dump on pin f09555bf).
        self.periph.rtc.analog.set(pin, src.clone());
        self.periph.rtc.analog.set_stream_clock_offset(offset);
        self.periph.adc.analog.set(pin, src);
        self.periph.adc.analog.set_stream_clock_offset(offset);
    }
    fn adc_set_raw(&mut self, pin: u8, raw: u16) -> bool {
        if !(1..=20).contains(&pin) { return false; }
        let sens = self.periph.rtc.analog.set_raw(pin, raw);
        let digi = self.periph.adc.analog.set_raw(pin, raw);
        sens && digi
    }
    fn temp_set(&mut self, millidegrees: i32) -> bool { self.periph.rtc.set_temperature_celsius(millidegrees as f32 / 1000.0) }
    fn adc_observation(&self, pin: u8) -> Option<esp_periph::AdcObservation> {
        if !(1..=20).contains(&pin) { return None; }
        // Conversions land in whichever store the running path uses (SENS
        // one-shot vs DIGI); report the one that has converted most recently.
        let sens = self.periph.rtc.analog.observation(pin);
        let digi = self.periph.adc.analog.observation(pin);
        Some(if digi.generation > sens.generation { digi } else { sens })
    }
    fn set_touch_input(&mut self, pin: u8, touched: bool) { self.periph.rtc.set_touch_input(pin, touched); }
    fn has_touch_pad(&self, pin: u8) -> bool { esp_periph::RtcCntl::touch_pad(pin) }
    fn gpio_release_input(&mut self, pin: u8) {
        self.irq_dirty |= esp_soc::gpio::release_and_report(&mut self.periph.gpio, &mut self.gpio_events, self.cycles, pin);
        self.refresh_tick_budget();
    }
    fn gpio_set_input(&mut self, pin: u8, level: bool) {
        self.irq_dirty |= self.periph.gpio.set_input(pin, level);
        self.ext0_wake(); // gated on sleep_mode inside
        // Host edges queue PCNT work without going through the MMIO refresh hook.
        // Recompute the threshold without dropping cycles already pending.
        self.refresh_tick_budget();
        if let Some(ev) = &mut self.gpio_events { ev.push((self.cycles, pin, level)); }
    }
    fn set_flash_size(&mut self, bytes: usize) {
        self.flash = vec![0xff; bytes];
        let cap = esp_periph::flash_jedec(self.periph.spi1.octal_flash, bytes)[2]; self.periph.spi1.jedec[2] = cap; self.periph.spi0.jedec[2] = cap;   // octal capacity codes
        self.rebuild_page_table();
    }
    /// The array, and the octal PSRAM's MR2 density with it (ESP-IDF sizes the
    /// PSRAM from MR2 alone).
    fn set_psram_size(&mut self, bytes: usize) -> Result<(), String> {
        let bytes = crate::bus::coherent_psram_size(bytes);
        self.psram = vec![0; bytes];
        self.periph.spi0.set_psram_size(bytes); self.periph.spi1.set_psram_size(bytes);
        self.rebuild_page_table();
        Ok(())
    }
    fn set_strap(&mut self, v: u32) { self.periph.gpio.strap = v; }
    fn set_reset_cause(&mut self, c: u32) { self.periph.rtc.ram.write(0x38, c | (c << 6)); }
    fn report(&self) -> String {
        let p = &self.periph;
        let mut s = format!("[emu] i2s frames out: {} (i2s0 @ {} Hz) {} (i2s1 @ {} Hz)\n", p.i2s0.frames_out, p.i2s0.sample_rate, p.i2s1.frames_out, p.i2s1.sample_rate);
        { let r = self.board.report(); if !r.is_empty() { s += &r; s += "\n"; } }
        { let w = p.wifi.link.report(); if !w.is_empty() { s += &w; s += "\n"; } }
        if let Some(u) = p.usb.report() { s += &u; s += "\n"; }
        { let (a, sh, r) = (&p.aes, &p.sha, &p.rsa);
          if a.blocks + sh.blocks + r.ops > 0 { s += &format!("[emu] crypto: {} AES blocks, {} SHA blocks, {} RSA/MPI operations\n", a.blocks, sh.blocks, r.ops); } }
        if p.lcd_cam.lcd_frames > 0 { s += &format!("[emu] lcd: {} RGB frames\n", p.lcd_cam.lcd_frames); }
        if p.lcd_cam.frames + p.lcd_cam.dropped > 0 { s += &format!("[emu] camera: {} VSYNCs, {} frames with dropped data\n", p.lcd_cam.frames, p.lcd_cam.dropped); }
        if p.rmt.tx_count > 0 { s += &format!("[emu] rmt tx {}\n", p.rmt.tx_count); }
        let sd = &p.sdmmc.stats;
        if !p.sdmmc.devices.is_empty() || sd.commands > 0 {
            s += &format!("[sdmmc] {} commands ({} unanswered), {} bytes read, {} written\n", sd.commands, sd.timeouts, sd.bytes_read, sd.bytes_written);
        }
        if let Some(l) = &p.usb_otg.link {
            let (d, k) = (&p.usb_otg.stats, &l.stats);
            s += &format!("[usb] {} SETUPs, {} IN packets ({} bytes), {} OUT packets ({} bytes), {} NAKs, {} STALLs; host: {} transfers, {} bus resets, {} data PID errors; core: {} DMA faults, {} FIFO size errors\n",
                          d.setups, d.packets_in, d.bytes_in, d.packets_out, d.bytes_out, d.naks, d.stalls, k.transfers, k.resets, k.toggle_errors, d.dma_faults, d.fifo_errors);
        }
        s.trim_end().to_string()
    }
    fn set_debug(&mut self, f: &esp_soc::DebugFlags) {
        self.debug = f.clone();
        for area in f.iter() { esp_periph::Dispatch::debug(&mut self.periph, area, true); }
        self.periph.misc.log_all = f.has("mmio");
    }
    fn observe_gpio(&mut self, on: bool) { self.gpio_events = if on { Some(Vec::new()) } else { None }; }
    fn take_gpio_events(&mut self) -> Vec<(u64, u8, bool)> { self.gpio_events.as_mut().map(std::mem::take).unwrap_or_default() }
    fn gpio_input(&self) -> u64 { self.periph.gpio.input }
    fn gpio_state(&self, pin: u8) -> Option<esp_soc::GpioState> {
        if pin > 48 || (22..=25).contains(&pin) { return None; }
        let mux = self.periph.io_mux.read(4 + u32::from(pin) * 4);
        Some(esp_soc::GpioState::new(
            self.periph.gpio.out & (1u64 << pin) != 0,
            self.periph.gpio.enable & (1u64 << pin) != 0,
            mux & (1 << 8) != 0,
            mux & (1 << 7) != 0,
        ))
    }
    fn pwm_output(&self, pin: u8) -> Option<(f64, u32)> { self.periph.ledc.output(&self.periph.gpio, pin).or_else(|| self.periph.mcpwm.iter().find_map(|pwm| pwm.output(&self.periph.gpio, pin))) }

    fn board(&mut self) -> &mut dyn BoardModel { &mut *self.board }
    fn board_ref(&self) -> &dyn BoardModel { &*self.board }
    fn replace_board(&mut self, board: Box<dyn BoardModel>) -> Option<Box<dyn BoardModel>> { Some(std::mem::replace(&mut self.board, board)) }
    fn i2s_input(&mut self, port: usize) -> Option<&mut esp_periph::i2s::PcmInput> { match port { 0 => Some(self.periph.i2s0.rx_input()), 1 => Some(self.periph.i2s1.rx_input()), _ => None } }
    fn pcm_sources(&self) -> Option<&esp_periph::i2s::PcmSources> { self.periph.i2s0.pcm_bank_ref() }
    fn attach_pcm_sources(&mut self) -> Option<&mut esp_periph::i2s::PcmSources> {
        self.flush_ticks();
        Some(esp_soc::soc::attach_pcm_sources(self.periph.i2s0.pcm_bank(), self.cycles, periph::CPU_HZ))
    }
    fn audio(&self) -> (&[i16], u32) { let a = self.periph.audio(); (&a.pcm, a.sample_rate) }
    fn audio_frames(&self) -> u64 { self.periph.audio().frames_out }
    fn keep_audio(&mut self) { self.periph.i2s0.keep_pcm = true; self.periph.i2s1.keep_pcm = true; }
    fn camera_frames(&self) -> u64 { self.periph.lcd_cam.frames }
    fn irq_sources_of(&self, core: usize, line: u32) -> Vec<usize> { (0..NUM_SOURCES).filter(|&s| self.periph.intmatrix.map[core][s] == line).collect() }
    /// The card answers on the slot whose clock the firmware routes to a pad (`Peripherals::sd_routes`).
    /// The SD bus takes no time: the S3's SDMMC clock tree is not decoded, so `--sd-timing` is refused.
    fn attach_sd_card(&mut self, image: Box<dyn esp_periph::sdmmc::SdStore>, config: esp_periph::sdmmc::SdCardConfig) -> Result<String, String> {
        if config.timed_bus { return Err("a timed SD bus needs the SDMMC clock tree, which the ESP32-S3 model does not decode".into()); }
        let mut card = esp_periph::sdmmc::SdCard::with_config(image, config)?;
        let what = format!("{}, {} blocks ({}), serial {:08x}, programming {} us, on the pins the firmware routes a slot's clock to", card.describe(), card.blocks(),
                           if card.sdxc() { "SDXC" } else { "SDHC" }, card.serial(), card.config.prg_ns / 1000);
        esp_periph::sdmmc::SdDevice::set_log(&mut card, self.periph.sdmmc.logging());
        self.periph.sdmmc.devices.clear();
        self.periph.sdmmc.attach(Box::new(card));
        Ok(what)
    }
    fn detach_sd_card(&mut self) -> bool {
        let had = !self.periph.sdmmc.devices.is_empty();
        self.periph.sdmmc.eject();
        had
    }
    /// The host on the other end of the full-speed USB-OTG port. It sees the core only while the
    /// internal PHY is the core's (`Peripherals::route_usb_phy`).
    fn attach_usb_host(&mut self, timing: esp_periph::usb_otg::UsbTiming) -> Result<(), String> {
        self.flush_ticks();
        let now = self.cycles;
        let mut link = esp_periph::usb_otg::UsbLink::new(timing, periph::CPU_HZ, now);
        link.log = self.periph.usb_otg.logging();
        self.periph.route_usb_phy();
        self.periph.usb_otg.attach(now, link);
        self.usb_host = true;
        esp_periph::Dispatch::refresh_optional(&mut self.periph, periph::USB_OTG_BLOCK);
        self.refresh_tick_budget();
        self.irq_dirty = true;
        Ok(())
    }
    fn usb_link(&mut self) -> Option<&mut esp_periph::usb_otg::UsbLink> { self.expire_tick_budget(); self.periph.usb_otg.link.as_deref_mut() }
    /// The downstream device function on the DWC2 host port: delegates to the inherent
    /// `bus::SocBus::set_usb_host_peer` (flush, install, tick-backstop flag, IRQ/budget refresh).
    fn set_usb_host_peer(&mut self, peer: Box<dyn esp_periph::usb_otg::UsbHostPeer>, speed: esp_periph::usb_otg::Speed) -> Result<(), String> {
        self.set_usb_host_peer(peer, speed);
        Ok(())
    }
    /// The S3's one DWC2 (USB0 at 0x6008_0000) has a full-speed PHY only (`Dwc2Config::esp32s3_fs`).
    fn usb_host_ports(&self) -> &'static [esp_soc::UsbHostPortInfo] {
        &[esp_soc::UsbHostPortInfo { index: 0, high_speed: false }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrix_routes_sampled_edges_and_nmi_to_machine_cores() {
        for irq in [10, 14, 22, 28, 30] {
            let mut m = Machine::new([0; 6], SocBus::new(8 << 20, 2 << 20, [0; 6]));
            m.bus.periph.intmatrix.map[0][periph::SRC_FROM_CPU0] = irq;
            m.bus.periph.intmatrix_dirty = true;
            m.cores[0].ps = if irq == 14 { ps::EXCM | 15 } else { 0 };
            m.cores[0].intenable = if irq == 14 { 0 } else { 1 << irq };
            m.sync_irq();
            m.bus.periph.system.write(0x30, 1);
            m.sync_irq();
            assert_ne!(m.cores[0].check_interrupts_pending() & (1 << irq), 0);
            assert!(m.cores[0].check_interrupts().is_some());
            // Acknowledgment while the source remains high cannot manufacture another edge.
            m.cores[0].interrupt &= !(1 << irq);
            m.sync_irq();
            assert_eq!(m.cores[0].interrupt & (1 << irq), 0);
            m.bus.periph.system.write(0x30, 0);
            m.sync_irq();
            m.bus.periph.system.write(0x30, 1);
            m.sync_irq();
            assert_ne!(m.cores[0].interrupt & (1 << irq), 0);
        }
    }

    /// SENS touch through the Peripherals at the SENS base (0x60008800 = RTC+0x800):
    /// a START_EN pulse like `touch_ll_trigger_oneshot_measurement` sets MEAS_DONE and
    /// PAD1_DATA (SENS+0xa4) 300 touched / 1000 untouched, as classic `measure_touch`.
    #[test]
    fn sens_touch_oneshot_reports_done_and_touched_count() {
        use xtensa_lx7::bus::Bus as _;
        let mut bus = SocBus::new(1024, 1024, [0; 6]);
        assert!(esp_soc::SocBus::has_touch_pad(&bus, 1) && esp_soc::SocBus::has_touch_pad(&bus, 14));
        assert!(!esp_soc::SocBus::has_touch_pad(&bus, 0) && !esp_soc::SocBus::has_touch_pad(&bus, 15));
        bus.write32(0x6000_8110, 1 << 11).unwrap(); // TOUCH_SCAN_CTRL.SCAN_PAD_MAP BIT(1) = pad1
        bus.write32(0x6000_885c, 1 << 1).unwrap(); // SENS SAR_TOUCH_CONF.OUTEN BIT(1)
        esp_soc::SocBus::set_touch_input(&mut bus, 1, true);
        bus.write32(0x6000_810c, 1 << 15).unwrap(); bus.write32(0x6000_810c, 0).unwrap(); // START_EN pulse
        assert_ne!(bus.read32(0x6000_889c).unwrap() & (1 << 31), 0, "TOUCH_MEAS_DONE");
        assert_eq!(bus.read32(0x6000_889c).unwrap() & (1 << 1), 1 << 1, "PAD_ACTIVE BIT(1)");
        assert_eq!(bus.read32(0x6000_88a4).unwrap() & 0x3f_ffff, 300, "touched PAD1_DATA");
        esp_soc::SocBus::set_touch_input(&mut bus, 1, false);
        bus.write32(0x6000_810c, 1 << 15).unwrap();
        assert_eq!(bus.read32(0x6000_88a4).unwrap() & 0x3f_ffff, 1000, "untouched PAD1_DATA");
        assert_eq!(bus.read32(0x6000_889c).unwrap() & (1 << 1), 0, "PAD_ACTIVE clears");
        assert!(!bus.periph.rtc.set_touch_input(0, true) && !bus.periph.rtc.set_touch_input(15, true));
    }

    /// The virt-2 browser arrangement: `touchRead(14)` on GPIO14. IDF enables
    /// pad N with mask BIT(N) (`touch_ll_enable_channel_mask`: "TOUCH_PAD_NUM1
    /// -> BIT(1)"; `TOUCH_PAD_GPIO14_CHANNEL` = 14), so SCAN_PAD_MAP holds
    /// bit 14 and OUTEN holds bit 14, while the count lands in
    /// `sar_touch_status[13]` (PAD14_DATA). The model indexed the mask by
    /// pad-1, so GPIO14 (and every pad) measured 0 in both wiper states.
    #[test]
    fn sens_touch_gpio14_measures_touched_and_untouched() {
        use xtensa_lx7::bus::Bus as _;
        let mut bus = SocBus::new(1024, 1024, [0; 6]);
        bus.write32(0x6000_8110, 1 << (10 + 14)).unwrap(); // SCAN_PAD_MAP BIT(14)
        bus.write32(0x6000_885c, 1 << 14).unwrap();        // OUTEN BIT(14)
        esp_soc::SocBus::set_touch_input(&mut bus, 14, true);
        bus.write32(0x6000_810c, 1 << 15).unwrap(); bus.write32(0x6000_810c, 0).unwrap(); // START_EN pulse
        assert_ne!(bus.read32(0x6000_889c).unwrap() & (1 << 31), 0, "TOUCH_MEAS_DONE");
        assert_eq!(bus.read32(0x6000_889c).unwrap() & (1 << 14), 1 << 14, "PAD_ACTIVE BIT(14)");
        assert_eq!(bus.read32(0x6000_88d8).unwrap() & 0x3f_ffff, 300, "touched PAD14_DATA");
        esp_soc::SocBus::set_touch_input(&mut bus, 14, false);
        bus.write32(0x6000_810c, 1 << 15).unwrap();
        assert_eq!(bus.read32(0x6000_88d8).unwrap() & 0x3f_ffff, 1000, "untouched PAD14_DATA");
        assert_eq!(bus.read32(0x6000_889c).unwrap() & (1 << 14), 0, "PAD_ACTIVE clears");
    }

    #[test]
    fn primary_core_is_not_controlled_by_core_one_reset_registers() {
        let bus = SocBus::new(8 << 20, 2 << 20, [0; 6]);
        assert_eq!(S3::core_state(&bus, 0), CoreState::Running);
        assert_eq!(S3::core_state(&bus, 1), CoreState::Held);
    }
}
