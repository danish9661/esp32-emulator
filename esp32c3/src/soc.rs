//! The ESP32-C3 as a `Soc`: one RV32IMC core on `bus::SocBus`, a bare module (no board).
use crate::bus::{SocBus, DBUS_HIGH, DBUS_LOW, IBUS_HIGH, IBUS_LOW, MMU_ENTRIES, MMU_INVALID};
use crate::periph::{self, src};
use esp_periph::Misc;
use esp_soc::{BoardModel, Soc};
use riscv_rv32::Cpu;

pub struct C3;
pub type Machine = esp_soc::Machine<C3>;

pub fn machine(mac: [u8; 6], flash_size: usize) -> Machine { let mut m = Machine::new(mac, SocBus::new(flash_size, mac)); m.set_debug(&esp_soc::DebugFlags::from_env()); m }

impl Soc for C3 {
    type Core = Cpu;
    type Bus = SocBus;
    const NAME: &'static str = "esp32c3";
    const ROM_ELF: &'static str = "esp32c3_rev3_rom.elf";
    const CPU_HZ: u64 = periph::CPU_HZ;
    const CORES: usize = 1;
    const IDLE_CHUNK: u64 = 64;
    const ROM_DATA_TABLE: &'static [&'static str] = &["_data_end_btdm_rom", "_data_start"];
    fn new_core(_i: usize) -> Cpu { Cpu::new() }
    fn function_hooks(bus: &SocBus) -> &[u32] { &bus.ble.hooks }
    fn function_hook(core: &mut Cpu, bus: &mut SocBus) -> bool { crate::ble::intercept(core, bus) }
    fn reset_core(c: &mut Cpu, _i: usize) { Cpu::reset(c); }
    fn reset_core_with_bus(c: &mut Cpu, bus: &mut SocBus, i: usize) {
        Self::reset_core(c, i);
        if bus.sleep_mode == crate::sleep::SLEEP_DEEP { c.waiting = true; c.irq = None; }
    }
    fn peripheral_event(bus: &SocBus, cores: &mut [Cpu]) {
        // Deep sleep only (sleep.rs, as S3/classic): park the core on the existing idle path.
        if bus.sleep_mode == crate::sleep::SLEEP_DEEP {
            for core in cores { core.waiting = true; core.irq = None; }
        }
    }
    fn boot_core(c: &mut Cpu, entry: u32) {
        Cpu::reset(c);
        c.pc = entry;
        c.x[2] = 0x3FCD_E000;                 // a stack the bootloader would have left us
    }
    fn irqs(bus: &SocBus, out: &mut [Option<u32>]) { out[0] = bus.periph.intc.lines.pending(); }
}

impl esp_soc::SocBus for SocBus {
    fn enable_ble(&mut self, elf: &esp_soc::elf::Elf) -> Result<(), String> {
        if self.periph.ble_lc.enabled() { return Err("HCI BLE and full BLE are mutually exclusive".into()) }
        self.ble.enable(&elf.by_name, elf.symbol_sizes.get("esp_bt_controller_init").copied().unwrap_or(0), &<Self as esp_soc::ble::vhci::VhciBus>::abi()) }
    fn enable_ble_full(&mut self, observe: bool) -> Result<(), String> {
        if self.ble_enabled() { return Err("HCI BLE and full BLE are mutually exclusive".into()) }
        self.periph.enable_ble_full(observe);
        Ok(())
    }
    fn ble_enabled(&self) -> bool { self.periph.ble_lc.enabled() || !self.ble.hooks.is_empty() }
    fn ble_pending_commands(&self) -> usize { if self.periph.ble_lc.enabled() { self.periph.ble_lc.pending_commands() } else { self.ble.session.pending_commands() } }
    fn ble_command(&mut self, command: &str) -> Result<(), String> {
        if self.periph.ble_lc.enabled() { self.periph.ble_lc.command(command) }
        else { self.ble.command(command, self.cycles, periph::CPU_HZ) }
    }
    fn ble_keep_log(&mut self) { self.ble.lines.keep(); }
    fn ble_log_take(&mut self) -> Option<String> { self.ble.lines.take() }
    fn ble_att_claim(&mut self) { if !self.periph.ble_lc.enabled() { self.ble.session.claim_att() } }
    fn ble_att_deliver(&mut self, deliver: &mut dyn FnMut(&esp_soc::ble::peer::AttEvent) -> bool) { if !self.periph.ble_lc.enabled() { self.ble.session.deliver_att(deliver) } }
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
        self.periph.wifi.link.add_ap(cfg, &self.debug)?;
        self.periph.refresh_work();
        Ok(())
    }
    fn attach_wifi(&mut self, cfg: esp_soc::wifi::ApConfig, nat: Option<esp_soc::nat::Nat>) -> Result<(), String> {
        self.periph.wifi.link.attach_new(cfg, nat, &self.debug);
        self.periph.refresh_work();
        Ok(())
    }
    fn set_wifi_csi_replay(&mut self, records: Vec<esp_soc::wifi::csi::CsiRecord>, loop_: bool) -> Result<(), String> {
        self.periph.wifi.link.set_csi_replay(records, loop_);
        Ok(())
    }
    fn attach_wifi_station(&mut self, cfg: esp_soc::wifi::sta::StaConfig) -> Result<(), String> {
        let log = self.debug.has("wifi-frames");
        self.periph.wifi.link.attach_station(esp_soc::wifi::sta::VirtualSta::new(cfg, log))?;
        self.periph.refresh_work();
        Ok(())
    }
    fn wifi_nearby(&mut self, list: Vec<esp_soc::wifi::BeaconAp>) -> Result<Vec<(esp_soc::wifi::BeaconAp, &'static str)>, String> { self.periph.wifi.link.set_beacons(list).ok_or_else(|| "no virtual access point".to_string()) }
    fn attach_nat(&mut self, nat: Option<esp_soc::nat::Nat>, local_ntp: bool) -> Result<(), String> { self.periph.wifi.link.set_nat(nat, local_ntp) }
    fn set_ethernet_relay(&mut self, enabled: bool) -> Result<(), String> {
        self.periph.wifi.link.set_relay(enabled);
        self.periph.refresh_work();
        Ok(())
    }
    fn take_ethernet_frames(&mut self) -> Vec<Vec<u8>> {
        self.periph.wifi.link.take_relay_frames()
    }
    fn receive_ethernet_frame(&mut self, frame: &[u8]) -> Result<(), String> {
        self.periph.wifi.link.receive_relay_frame(frame)
    }
    fn set_wifi_radius(&mut self, enabled: bool) -> Result<(), String> {
        let r = self.periph.wifi.link.set_radius_enabled(enabled);
        self.periph.refresh_work();
        r
    }
    fn take_wifi_radius_packets(&mut self) -> Vec<Vec<u8>> {
        self.periph.wifi.link.take_radius_packets()
    }
    fn receive_wifi_radius_packet(&mut self, packet: &[u8]) -> Result<(), String> {
        let r = self.periph.wifi.link.receive_radius_packet(packet);
        self.periph.refresh_work();
        r
    }
    fn deliver_wifi_radius_pmk(&mut self, pmk: &[u8; 32]) -> Result<(), String> {
        let r = self.periph.wifi.link.deliver_radius_pmk(pmk);
        self.periph.refresh_work();
        r
    }
    fn set_wifi_radius_client(&mut self, client: esp_soc::wifi::radius::RadiusClient) -> Result<(), String> {
        let r = self.periph.wifi.link.set_radius_client(Some(client));
        self.periph.refresh_work();
        r
    }
    fn take_espnow_frames(&mut self) -> Vec<Vec<u8>> {
        self.periph.wifi.link.take_espnow_frames()
    }
    fn receive_espnow_frame(&mut self, frame: &[u8]) -> Result<(), String> {
        let r = self.periph.wifi.link.receive_espnow_frame(frame);
        self.periph.refresh_work();
        r
    }
    fn set_mac(&mut self, mac: [u8; 6]) {
        // BLK1 words 0x44/0x48 hold the factory MAC (esp_periph::Efuse::new layout); keep the
        // rest of word 0x48 (the bits efuse_c3 leaves over the MAC bytes).
        let e = &mut self.periph.efuse;
        e.write(0x44, u32::from_be_bytes([mac[2], mac[3], mac[4], mac[5]]));
        let hi = e.read(0x48) & 0xffff_0000;
        e.write(0x48, hi | (mac[0] as u32) << 8 | mac[1] as u32);
    }
    fn cycles(&self) -> u64 { self.cycles }
    fn report(&self) -> String {
        let wifi = self.periph.wifi.link.report();
        [(!wifi.is_empty()).then_some(wifi), self.periph.usb.report()].into_iter().flatten().collect::<Vec<_>>().join("\n")
    }
    fn next_deadline(&self) -> Option<u64> {
        let timer = if self.pins_active { self.pin_deadline() } else {
            match self.periph.cycles_until_timer() { u32::MAX => None, cycles => Some(cycles.max(1) as u64) }
        };
        // Only while UART input is queued or an INT_ENA latency is pending (one flag test otherwise).
        let timer = if self.uart_busy { timer.into_iter().chain(self.uart_deadline()).min() } else { timer };
        if self.periph.i2s_rx || self.periph.i2s_tx { Some(timer.unwrap_or(u64::MAX).min(256)) } else { timer }
    }
    /// EX283: skip idle time to `next_deadline` when every active device is bounded.
    fn idle_skip_limit(&self) -> u64 {
        let p = &self.periph;
        let air = p.wifi.link.on_air();
        if air && p.wifi.link.host_may_answer() || p.untimed_activity() || (self.uart_pins && (!self.board_edges || self.board.next_deadline().is_none())) { return 0; }
        let mut limit = u64::from(u32::MAX >> 1);
        if air { limit = limit.min(self.cycles_until_us(p.wifi.link.quiet_until())); }
        if let Some(due) = p.usb.sof_due() { limit = limit.min(due); }
        esp_periph::whole_chunks_before(limit, <crate::soc::C3 as Soc>::IDLE_CHUNK)
    }
    fn irq_dirty(&mut self) -> &mut bool { &mut self.irq_dirty }
    fn refresh_irq(&mut self) -> bool { self.periph.refresh_lines(); true }
    fn misc(&mut self) -> &mut Misc { &mut self.periph.misc }
    fn load_bytes(&mut self, addr: u32, data: &[u8]) -> Result<(), String> { SocBus::load_bytes(self, addr, data) }
    fn write_flash(&mut self, offset: usize, data: &[u8]) -> Result<(), String> { SocBus::write_flash(self, offset, data) }
    fn read_flash(&self, offset: usize, len: usize) -> Option<&[u8]> {
        self.flash.get(offset..).and_then(|tail| tail.get(..len))
    }
    fn flash_len(&self) -> usize { self.flash.len() }
    fn flash_patch(&self) -> Option<(usize, &[u8])> { self.ble.original_flash.as_ref().map(|(off, bytes)| (*off, bytes.as_slice())) }
    fn restore_flash_patch(&mut self) {
        if self.ble.restore_flash(&mut self.flash).is_some() { self.bump_flash_code(); }
    }
    /// Copy the RAM segments, map the flash-resident ones through the MMU, as the 2nd-stage bootloader would.
    fn boot_app(&mut self, app_off: usize) -> Result<u32, String> {
        let image = self.flash.get(app_off..).ok_or("app offset beyond flash")?;
        let img = esp_soc::image::parse(image)?;
        self.periph.system.preset_after_bootloader();
        self.periph.rtc.preset_after_bootloader();
        for s in &img.segments {
            let start = app_off + s.file_off as usize;
            let end = start + s.len as usize;
            if end > self.flash.len() { return Err("segment beyond flash".into()); }
            let mapped = (DBUS_LOW..DBUS_HIGH).contains(&s.load_addr) || (IBUS_LOW..IBUS_HIGH).contains(&s.load_addr);
            if mapped {
                // The C3 has ONE 128-entry table for both buses, and software keeps the DROM and
                // IROM page ranges disjoint (`CACHE_DROM_MMU_START = CACHE_IROM_MMU_END`). Naively
                // indexing by `vaddr & 0x7FFFFF` makes 0x3C01_0000 and 0x4201_0000 collide, so a
                // direct app boot needs the bootloader's split, which we do not model yet.
                if (DBUS_LOW..DBUS_HIGH).contains(&s.load_addr) {
                    return Err("--boot app is not supported on the C3 yet: its DROM and IROM share \
                                one MMU table and need the bootloader's page split. Boot from the \
                                mask ROM instead (--boot rom with --bootloader/--ptable/--app)".into());
                }
                if (s.load_addr & 0xffff) != (start as u32 & 0xffff) {
                    return Err(format!("segment {:#x} not page-aligned with flash offset {:#x}", s.load_addr, start));
                }
                let first_page = (start as u32) >> 16;
                if !s.load_addr.checked_add(s.len).is_some_and(|end| end <= IBUS_HIGH) {
                    return Err("segment beyond the flash window".into());
                }
                let npages = ((s.load_addr & 0xffff) + s.len + 0xffff) >> 16;
                let first_entry = ((s.load_addr & 0x7F_FFFF) >> 16) as usize;
                for i in 0..npages {
                    self.mmu[first_entry + i as usize] = first_page + i;
                }
                self.invalidate_code();
            } else {
                let data = self.flash[start..end].to_vec();
                SocBus::load_bytes(self, s.load_addr, &data)?;
            }
        }
        Ok(img.entry)
    }
    /// Digital peripherals re-created, SRAM kept.
    fn reboot(&mut self, mac: [u8; 6]) -> u32 {
        self.sleep_mode = 0;
        self.ble.restore_flash(&mut self.flash);
        self.ble.reset(self.cycles, periph::CPU_HZ);
        let cause = self.periph.rtc.reset_cause;
        let host_temp = self.periph.adc.temperature_celsius();
        let mut old = std::mem::replace(&mut self.periph, periph::Peripherals::new(mac));
        let p = &mut self.periph;
        p.wifi.link = old.wifi.link.surviving_reboot();
        if old.ble_lc.enabled() {
            p.enable_ble_full(old.ble_lc.observing());
            p.ble_lc.keep_host(&mut old.ble_lc);
        }
        p.refresh_work();
        p.efuse = old.efuse;
        p.i2s0.keep_rx_input(&mut old.i2s0);
        p.i2s0.take_capture(&mut old.i2s0);   // host TX capture is not chip state
        p.adc.analog = old.adc.analog;
        if let Some(t) = host_temp { p.adc.set_temperature_celsius(t); } // host ambient survives a chip reset
        p.adc.analog.set_stream_clock_offset(self.cycles); // the new peripheral clock starts at zero
        p.misc.log_unknown = old.misc.log_unknown;
        p.usb.connected = old.usb.connected;
        p.usb.rx_dropped = old.usb.rx_dropped;
        p.rtc.ram = old.rtc.ram; p.rtc.slow_ticks = old.rtc.slow_ticks; // RTC ram (incl. WAKEUP_CAUSE) + slow clock survive reset
        p.rtc.reset_cause = cause;
        // The flash chip is on the board, not in the chip: its JEDEC capacity survives a reset.
        // (Real silicon reported 4 MB on every boot; without this the emulator re-detected the
        // default 8 MB from the second boot onward.)
        p.spi0.jedec = old.spi0.jedec;
        p.spi1.jedec = old.spi1.jedec;
        p.gpio.restore_external(&old.gpio);
        p.gpio.strap = old.gpio.strap;      // strapping pins are board wiring, not chip state
        // Publish the cause where the ROM reads it, so the boot banner says RTC_SW_CPU_RST like
        // real silicon rather than POWERON.
        p.rtc.ram.write(0x38, cause | (cause << 6));
        self.mmu = [MMU_INVALID; MMU_ENTRIES];
        // the MMU and the flash bytes the BLE trampoline restored
        self.invalidate_code();
        self.board.guest_reset(self.cycles, cause);
        self.attach_board_devices();
        for area in self.debug.iter() { esp_periph::Dispatch::debug(&mut self.periph, area, true); }
        self.periph.misc.log_all = self.debug.has("mmio");
        cause
    }
    fn sw_reset(&self) -> bool { self.periph.rtc.sw_reset }
    fn request_reset(&mut self, cause: u32) { self.periph.rtc.sw_reset = true; self.periph.rtc.reset_cause = cause; }
    fn reset_cause(&self) -> u32 { self.periph.rtc.reset_cause }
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
        self.uart_busy = true;
        u.host_input_queued(data);
        self.irq_dirty |= before != u.irq();
    }
    fn uart_input_room(&self, n: usize) -> usize { self.periph.uart.get(n).map_or(0, |u| u.input_room()) }
    fn analog_set(&mut self, pin: u8, src: esp_periph::AnalogSource) {
        let offset = self.peripheral_clock_offset();
        self.periph.adc.analog.set(pin, src);
        self.periph.adc.analog.set_stream_clock_offset(offset);
    }
    fn adc_set_raw(&mut self, pin: u8, raw: u16) -> bool { pin <= 5 && self.periph.adc.analog.set_raw(pin, raw) }
    fn temp_set(&mut self, millidegrees: i32) -> bool { self.periph.adc.set_temperature_celsius(millidegrees as f32 / 1000.0) }
    fn adc_observation(&self, pin: u8) -> Option<esp_periph::AdcObservation> {
        (pin <= 5).then(|| self.periph.adc.analog.observation(pin))
    }
    fn gpio_release_input(&mut self, pin: u8) {
        self.irq_dirty |= esp_soc::gpio::release_and_report(&mut self.periph.gpio, &mut self.gpio_events, self.cycles, pin);
    }
    fn gpio_set_input(&mut self, pin: u8, level: bool) {
        self.irq_dirty |= self.periph.gpio.set_input(pin, level);
        self.gpio_wake(); // gated on sleep_mode inside
        self.periph.gpio.input_changes.clear();
        if let Some(ev) = &mut self.gpio_events { ev.push((self.cycles, pin, level)); }
    }
    fn set_flash_size(&mut self, bytes: usize) {
        self.flash = vec![0xff; bytes];
        self.invalidate_code();
        let cap = bytes.trailing_zeros() as u8; self.periph.spi1.jedec[2] = cap; self.periph.spi0.jedec[2] = cap;
    }
    fn set_strap(&mut self, v: u32) { self.periph.gpio.strap = v; }
    fn set_reset_cause(&mut self, c: u32) { self.periph.rtc.ram.write(0x38, c | (c << 6)); self.periph.rtc.reset_cause = c; }
    fn set_debug(&mut self, f: &esp_soc::DebugFlags) {
        self.debug = f.clone();
        for area in f.iter() { esp_periph::Dispatch::debug(&mut self.periph, area, true); }
        self.periph.misc.log_all = f.has("mmio");
    }
    fn observe_gpio(&mut self, on: bool) { self.gpio_events = if on { Some(Vec::new()) } else { None }; }
    fn take_gpio_events(&mut self) -> Vec<(u64, u8, bool)> { self.gpio_events.as_mut().map(std::mem::take).unwrap_or_default() }
    fn gpio_input(&self) -> u64 { self.periph.gpio.input }
    fn gpio_state(&self, pin: u8) -> Option<esp_soc::GpioState> {
        if pin > 21 { return None; }
        let mux = self.periph.io_mux.read(4 + u32::from(pin) * 4);
        Some(esp_soc::GpioState::new(
            self.periph.gpio.out & (1u64 << pin) != 0,
            self.periph.gpio.enable & (1u64 << pin) != 0,
            mux & (1 << 8) != 0,
            mux & (1 << 7) != 0,
        ))
    }
    fn pwm_output(&self, pin: u8) -> Option<(f64, u32)> { self.periph.ledc.output(&self.periph.gpio, pin) }

    fn board(&mut self) -> &mut dyn BoardModel { &mut *self.board }
    fn board_ref(&self) -> &dyn BoardModel { &*self.board }
    fn replace_board(&mut self, board: Box<dyn BoardModel>) -> Option<Box<dyn BoardModel>> { Some(std::mem::replace(&mut self.board, board)) }
    fn i2s_input(&mut self, port: usize) -> Option<&mut esp_periph::i2s::PcmInput> { if port == 0 { Some(self.periph.i2s0.rx_input()) } else { None } }
    fn pcm_sources(&self) -> Option<&esp_periph::i2s::PcmSources> { self.periph.i2s0.pcm_bank_ref() }
    fn attach_pcm_sources(&mut self) -> Option<&mut esp_periph::i2s::PcmSources> {
        self.flush_ticks();
        Some(esp_soc::soc::attach_pcm_sources(self.periph.i2s0.pcm_bank(), self.cycles, periph::CPU_HZ))
    }
    fn audio(&self) -> (&[i16], u32) { let a = &self.periph.i2s0; (&a.pcm, a.sample_rate) }
    fn audio_frames(&self) -> u64 { self.periph.i2s0.frames_out }
    fn keep_audio(&mut self) { self.periph.i2s0.keep_pcm = true; }
    fn irq_sources_of(&self, _core: usize, line: u32) -> Vec<usize> { (0..src::COUNT).filter(|&s| self.periph.intc.map[s] == line).collect() }
}

impl SocBus {
    #[inline(never)]
    fn pin_deadline(&self) -> Option<u64> {
        let timer = match self.periph.cycles_until_timer() { u32::MAX => None, cycles => Some(cycles.max(1) as u64) };
        let timer = if self.periph.rmt.rmt.is_running() { Some(timer.unwrap_or(u64::MAX).min(31)) } else { timer };
        if !self.board_edges { return timer; }
        let board = self.board.next_deadline().map(|t| t.saturating_sub(self.cycles).max(1));
        match (timer, board) { (Some(a), Some(b)) => Some(a.min(b)), (a, b) => a.or(b) }
    }
}

#[cfg(test)]
mod tests {
    use crate::bus::SocBus;
    use esp_soc::SocBus as _;

    /// APB_TSENS_CTRL at DR_REG_APB_SARADC_BASE 0x60040000 + 0x58 (IDF v5.5.4
    /// soc/esp32c3/register/soc/apb_saradc_reg.h:549, reg_base.h:45): TSENS_OUT
    /// [7:0] is what `temperature_sensor_ll_get_raw_value` reads (hal/esp32c3
    /// temperature_sensor_ll.h:112-115). Unset, the register-RAM stub reads back
    /// verbatim; the host seam inverts the IDF guest conversion (factor triple
    /// hal/esp32c3 temperature_sensor_ll.h:33-35) at DAC offset 0.
    const TSENS_CTRL: u32 = 0x6004_0058;

    #[test]
    fn tsens_host_seam_drives_apb_tsens_ctrl_and_survives_reboot() {
        let mut bus = SocBus::new(4 << 20, [0; 6]);
        let ctrl = (1 << 22) | (6 << 14) | 0x5a; // TSENS_PU | CLK_DIV=6 | stub out byte
        bus.periph.write32(TSENS_CTRL, ctrl);
        assert_eq!(bus.periph.read32(TSENS_CTRL), ctrl, "unset: stub readback unchanged");
        assert!(!bus.periph.adc.set_temperature_celsius(f32::NAN), "non-finite refused at the model");
        assert_eq!(bus.periph.read32(TSENS_CTRL), ctrl, "refusal keeps the stub");
        let expected = ((37.5f32 + 20.52) / 0.4386).round() as u32;
        assert_eq!(expected, 132, "37.5 C -> raw8 round((37.5+20.52)/0.4386)");
        assert!(bus.temp_set(37_500), "C3 accepts the host temperature seam");
        let v = bus.periph.read32(TSENS_CTRL);
        assert_eq!(v & 0xff, expected, "TSENS_OUT carries the inverted-IDF raw");
        assert_eq!(v & !0xff, ctrl & !0xff, "PU/CLK_DIV bits preserved");
        let degree = (0.4386 * expected as f32 - 20.52) as i32;
        assert!((degree as f32 - 37.5).abs() <= 1.0, "guest reads {degree} C for a 37.5 C host");
        esp_soc::SocBus::reboot(&mut bus, [0; 6]);
        bus.periph.write32(TSENS_CTRL, (1 << 22) | (6 << 14));
        assert_eq!(bus.periph.read32(TSENS_CTRL) & 0xff, expected, "host ambient survives a chip reset");
    }
}
