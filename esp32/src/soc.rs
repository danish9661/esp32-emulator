use crate::bus::SocBus;
use crate::periph::{self, Peripherals};
use esp_periph::Misc;
use esp_soc::{BoardModel, CoreState, Soc};
use xtensa_lx7::state::ps;
use xtensa_lx7::Cpu;

pub struct Esp32;
pub type Machine = esp_soc::Machine<Esp32>;
pub fn machine(mac: [u8; 6], flash_size: usize) -> Machine {
    let mut m = Machine::new(mac, SocBus::new(flash_size, mac));
    m.set_debug(&esp_soc::DebugFlags::from_env());
    m
}

impl Soc for Esp32 {
    type Core = Cpu;
    type Bus = SocBus;
    const NAME: &'static str = "esp32";
    const BOOTLOADER_OFFSET: usize = 0x1000;
    const ROM_ELF: &'static str = "esp32_rev300_rom.elf";
    const CPU_HZ: u64 = periph::CPU_HZ;
    const CORES: usize = 2;
    const IDLE_CHUNK: u64 = 512;
    const ROM_DATA_TABLE: &'static [&'static str] = &["_data_start"];
    fn function_hooks(bus: &SocBus) -> &[u32] { &bus.ble.hooks }
    fn function_hook(core: &mut Cpu, bus: &mut SocBus) -> bool { crate::ble::intercept(core, bus) }
    fn new_core(i: usize) -> Cpu {
        let mut c = Cpu::new(if i == 0 { 0xcdcd } else { 0xabab });
        c.lx6 = true;
        c.configid = [0xC2BC_FFFE, 0x1CC5_FE96];
        c
    }
    fn reset_core(c: &mut Cpu, _i: usize) { c.reset(); }
    #[inline]
    fn reset_core_with_bus(c: &mut Cpu, bus: &mut SocBus, i: usize) {
        Self::reset_core(c, i);
        if bus.deep_sleep {
            c.waiting = true;
            c.intenable = 0;
            c.interrupt = 0;
        }
        // Reset erases external levels and edge history. The release write may have
        // been presented in the previous round, before the scheduler performs reset.
        bus.irq_dirty = true;
    }
    fn boot_core(c: &mut Cpu, entry: u32) {
        c.reset();
        c.pc = entry;
        c.ps = ps::WOE | ps::UM;
        c.vecbase = 0x4000_0000;
        c.set_ar(1, 0x3ffe_0000);
    }
    fn irqs(bus: &SocBus, out: &mut [u32]) {
        bus.periph.all_cpu_lines(out);
    }
    fn peripheral_event(bus: &SocBus, cores: &mut [Cpu]) {
        // Light-sleep RTC wakeup un-gates the cores from waiti in hardware,
        // independent of interrupt enables (the guest polls INT_RAW). The
        // wake path sets this one-shot; consume it exactly once here.
        // Consume only when a core is actually waiting: the wake tick can
        // land while the guest is still executing its poll loop (not yet
        // back in waiti); consuming then would lose the un-wait and the
        // guest would re-enter waiti with nothing left to wake it. The
        // guest INT_CLR handler retires the flag with the raw bit.
        if bus.periph.rtc.1.get() && cores.iter().any(|c| c.waiting) {
            bus.periph.rtc.1.set(false);
            for core in &mut *cores {
                core.waiting = false;
            }
        }
        if bus.sleep_mode == crate::sleep::SLEEP_LIGHT {
            // Light sleep is a retained-state CPU stall: the RTC FSM gates
            // both core clocks at SLEEP_EN until the RTC wake (the guest
            // stays mid-poll in rtc_sleep_start on the calling core and
            // mid-handler in esp_ipc_isr_waiting_for_finish_cmd on the
            // stalled core, esp_ipc_isr.c). Park both cores here and mask
            // the presented interrupt word so neither can trap into a
            // handler while asleep; INTENABLE/PS/PC are retained, unlike
            // deep sleep below. The wake above (rtc.1 one-shot) un-parks
            // them: wake() clears sleep_mode before this runs, so the
            // waking round does not re-park.
            for core in &mut *cores {
                core.waiting = true;
                core.interrupt = 0;
            }
        }
        if bus.deep_sleep {
            // The digital domain loses CPU state; park its snapshots using the existing
            // idle path. Only an RTC wake/system reset may release them, never a digital
            // interrupt (including an already latched NMI or local CCOMPARE timer).
            for core in cores {
                core.waiting = true;
                core.intenable = 0;
                core.interrupt = 0;
            }
        }
    }
    fn core_state(bus: &SocBus, core: usize) -> CoreState {
        if core == 0 {
            CoreState::Running
        } else {
            let (clock, reset, stall) = bus.periph.dport.core1_control();
            if reset { CoreState::Reset } else if clock && !stall { CoreState::Running } else { CoreState::Held }
        }
    }
}

impl esp_soc::SocBus for SocBus {
    fn set_psram_size(&mut self, bytes: usize) -> Result<(), String> { self.configure_psram(bytes) }
    fn enable_ble(&mut self, elf: &esp_soc::elf::Elf) -> Result<(), String> {
        self.ble.enable(&elf.by_name, elf.symbol_sizes.get("esp_bt_controller_init").copied().unwrap_or(0), &<Self as esp_soc::ble::vhci::VhciBus>::abi())
    }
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
        self.periph.wifi.link.add_ap(cfg, &self.debug)
    }
    fn set_wifi_csi_replay(&mut self, records: Vec<esp_soc::wifi::csi::CsiRecord>, loop_: bool) -> Result<(), String> {
        self.periph.wifi.link.set_csi_replay(records, loop_);
        Ok(())
    }
    fn attach_wifi_station(&mut self, cfg: esp_soc::wifi::sta::StaConfig) -> Result<(), String> {
        let log = self.debug.has("wifi-frames");
        self.periph.wifi.link.attach_station(esp_soc::wifi::sta::VirtualSta::new(cfg, log))
    }
    fn attach_wifi(&mut self, cfg: esp_soc::wifi::ApConfig, nat: Option<esp_soc::nat::Nat>) -> Result<(), String> {
        self.periph.wifi.link.attach_new(cfg, nat, &self.debug);
        Ok(())
    }
    fn wifi_nearby(&mut self, list: Vec<esp_soc::wifi::BeaconAp>) -> Result<Vec<(esp_soc::wifi::BeaconAp, &'static str)>, String> { self.periph.wifi.link.set_beacons(list).ok_or_else(|| "no virtual access point".to_string()) }
    fn attach_nat(&mut self, nat: Option<esp_soc::nat::Nat>, local_ntp: bool) -> Result<(), String> { self.periph.wifi.link.set_nat(nat, local_ntp) }
    fn set_ethernet_relay(&mut self, enabled: bool) -> Result<(), String> {
        self.periph.wifi.link.set_relay(enabled);
        self.periph.emac.relay = enabled;
        Ok(())
    }
    fn take_ethernet_frames(&mut self) -> Vec<Vec<u8>> {
        // One host seam for both relay sources: Wi-Fi station frames, plus EMAC TX
        // frames (StationLink has no generic Ethernet push API; see eth.rs header).
        let mut frames = self.periph.wifi.link.take_relay_frames();
        frames.extend(self.periph.emac.take_tx());
        frames
    }
    fn receive_ethernet_frame(&mut self, frame: &[u8]) -> Result<(), String> {
        // A running EMAC RX DMA takes the frame itself; otherwise the Wi-Fi relay
        // path keeps its existing behaviour and errors.
        if self.periph.emac.rx_armed_pub() {
            if self.periph.emac.push_rx(frame) { return Ok(()); }
            return Err("Ethernet receive queue full or frame outside 14..=1518 bytes".into());
        }
        self.periph.wifi.link.receive_relay_frame(frame)
    }
    fn set_wifi_radius(&mut self, enabled: bool) -> Result<(), String> {
        self.periph.wifi.link.set_radius_enabled(enabled)
    }
    fn take_wifi_radius_packets(&mut self) -> Vec<Vec<u8>> {
        self.periph.wifi.link.take_radius_packets()
    }
    fn receive_wifi_radius_packet(&mut self, packet: &[u8]) -> Result<(), String> {
        self.periph.wifi.link.receive_radius_packet(packet)
    }
    fn deliver_wifi_radius_pmk(&mut self, pmk: &[u8; 32]) -> Result<(), String> {
        self.periph.wifi.link.deliver_radius_pmk(pmk)
    }
    fn set_wifi_radius_client(&mut self, client: esp_soc::wifi::radius::RadiusClient) -> Result<(), String> {
        self.periph.wifi.link.set_radius_client(Some(client))
    }
    /// The card answers on slot 0: the classic host's clock/cmd/data are IO_MUX
    /// pins, so there is no matrix-routed slot as on the S3
    /// (`Peripherals::sd_routes`). The bus takes no time: the classic SDMMC
    /// clock tree is not decoded, so `--sd-timing` is refused.
    fn attach_sd_card(&mut self, image: Box<dyn esp_periph::sdmmc::SdStore>, config: esp_periph::sdmmc::SdCardConfig) -> Result<String, String> {
        if config.timed_bus { return Err("a timed SD bus needs the SDMMC clock tree, which the ESP32 model does not decode".into()); }
        let mut card = esp_periph::sdmmc::SdCard::with_config(image, config)?;
        let what = format!("{}, {} blocks ({}), serial {:08x}, programming {} us, on slot 0", card.describe(), card.blocks(),
                           if card.sdxc() { "SDXC" } else { "SDHC" }, card.serial(), card.config.prg_ns / 1000);
        esp_periph::sdmmc::SdDevice::set_log(&mut card, self.periph.sdmmc.logging());
        self.periph.sdmmc.devices.clear();
        self.periph.sdmmc.route = [None; esp_periph::sdmmc::SLOTS];
        self.periph.sdmmc.attach(Box::new(card));
        Ok(what)
    }
    fn detach_sd_card(&mut self) -> bool {
        let had = !self.periph.sdmmc.devices.is_empty();
        self.periph.sdmmc.eject();
        had
    }
    fn set_phy_link(&mut self, up: bool) -> Result<(), String> {
        self.periph.emac.set_phy_link(up);
        Ok(())
    }
    fn take_espnow_frames(&mut self) -> Vec<Vec<u8>> { self.periph.wifi.link.take_espnow_frames() }
    fn receive_espnow_frame(&mut self, frame: &[u8]) -> Result<(), String> {
        self.periph.wifi.link.receive_espnow_frame(frame)
    }
    fn set_mac(&mut self, mac: [u8; 6]) {
        self.periph.efuse = crate::periph::ClassicEfuse::new(mac);
    }
    fn cycles(&self) -> u64 {
        self.cycles
    }
    fn cpu_cycles_for_bus(&self, cycles: u64) -> u64 {
        cycles.saturating_mul(2).saturating_sub(self.clock_half).div_ceil(self.periph.cpu_scale_half())
    }
    fn next_deadline(&self) -> Option<u64> {
        // A held UART interrupt is released by re-derivations: an idle core advances one cycle per round meanwhile.
        // Tested first, so the common case pays one compare and no extra `chain` (the idle loop asks every round).
        if self.ena_hold != 0 { return Some(1); }
        let timer = match self.periph.cycles_until_timer() {
            u32::MAX => None,
            n => Some(self.cpu_cycles_for_bus(u64::from(n)).max(1)),
        };
        let uart = self.periph.uart_input_deadline().map(|n| self.cpu_cycles_for_bus(n).max(1));
        let timer = timer.into_iter().chain(uart).min();
        if !self.pins_active { return timer; }
        timer.into_iter().chain(self.board.next_deadline().map(|n| self.cpu_cycles_for_bus(n.saturating_sub(self.cycles)).max(1))).min()
    }
    /// EX274 / EX283: skip idle time to `next_deadline` when every active classic device is bounded.
    fn idle_skip_limit(&self) -> u64 {
        let p = &self.periph;
        if self.ena_hold != 0
            || self.sleep_mode != 0
            || self.deep_sleep
            || self.ulp.is_active()
            || (self.pins_active && self.board.next_deadline().is_none())
            || p.untimed_activity()
            || p.wifi.clock_enabled && p.wifi.link.on_air() && p.wifi.link.host_may_answer()
        {
            return 0;
        }
        let mut limit = u64::from(u32::MAX >> 1);
        if p.wifi.clock_enabled && p.wifi.link.on_air() {
            let quiet = p.wifi.link.quiet_until().saturating_mul(40).saturating_sub(self.cycles);
            limit = limit.min(self.cpu_cycles_for_bus(quiet));
        }
        esp_periph::whole_chunks_before(limit, <crate::soc::Esp32 as Soc>::IDLE_CHUNK)
    }
    fn irq_dirty(&mut self) -> &mut bool {
        &mut self.irq_dirty
    }
    fn refresh_irq(&mut self) -> bool {
        // A newly enabled UART interrupt (`ENA_HOLD`): keep the lines dirty, so the next step ends (after one
        // instruction in the interpreter, at the next load, store or block end in the native JIT) and re-derives them,
        // until the held bits are released.
        if self.ena_hold != 0 {
            self.ena_hold -= 1;
            if self.ena_hold == 0 { for u in &mut self.periph.uart { u.release(); } } else { self.irq_dirty = true; }
        }
        true
    }
    fn misc(&mut self) -> &mut Misc {
        &mut self.periph.misc
    }
    fn load_bytes(&mut self, addr: u32, data: &[u8]) -> Result<(), String> {
        SocBus::load_bytes(self, addr, data)
    }
    fn write_flash(&mut self, offset: usize, data: &[u8]) -> Result<(), String> {
        SocBus::write_flash(self, offset, data)
    }
    fn read_flash(&self, offset: usize, len: usize) -> Option<&[u8]> {
        self.flash.get(offset..).and_then(|tail| tail.get(..len))
    }
    fn flash_len(&self) -> usize { self.flash.len() }
    fn flash_patch(&self) -> Option<(usize, &[u8])> { self.ble.original_flash.as_ref().map(|(off, bytes)| (*off, bytes.as_slice())) }
    fn restore_flash_patch(&mut self) {
        if let Some((off, len)) = self.ble.restore_flash(&mut self.flash) { self.flash_written(off, len); }
    }
    fn boot_app(&mut self, _app_off: usize) -> Result<u32, String> {
        Err("boot from ROM on the classic ESP32".into())
    }
    fn reboot(&mut self, mac: [u8; 6]) -> u32 {
        self.deep_sleep = false;
        self.sleep_mode = 0;
        self.periph.rtc.1.set(false);
        self.reset_psram();
        self.ble.restore_flash(&mut self.flash);
        self.ble.reset(self.cycles, periph::CPU_HZ);
        let cause = self.periph.rtc.0.reset_cause;
        let sd_base = self.periph.sd_cycle_base + self.periph.clock_cycles();
        let mut old = std::mem::replace(&mut self.periph, Peripherals::new(mac));
        // The card in the socket and its counters are host-side, not the chip's:
        // they survive the reset, as on the S3, and the SDMMC time base with them.
        self.periph.sdmmc.devices = std::mem::take(&mut old.sdmmc.devices);
        self.periph.sdmmc.stats = old.sdmmc.stats;
        self.periph.sd_cycle_base = sd_base;
        for port in 0..2 { self.periph.i2s[port].inner.keep_rx_input(&mut old.i2s[port].inner); }
        self.periph.restore_rtc_analog(old.adc);
        self.periph.gpio.restore_inputs(&old.gpio);
        self.periph.spi0.0.jedec = old.spi0.0.jedec;
        self.periph.spi1.0.jedec = old.spi1.0.jedec;
        self.periph.efuse = old.efuse;
        self.periph.wifi.link = old.wifi.link.surviving_reboot();
        self.periph.emac.relay = old.emac.relay;
        self.periph.wifi.log = old.wifi.log;
        self.periph.misc.log_unknown = old.misc.log_unknown;
        self.periph.gpio.gpio.strap = old.gpio.gpio.strap;
        // RTCWDT_RTC_RESET (16; IDF v5.5.5 esp_rom/esp32/include/esp32/rom/rtc.h:90, v4.4.8
        // esp_rom/include/esp32/rom/rtc.h:100) is a system reset (ESP32 TRM v5.9 7.1.1, table 7.1-1):
        // RTC_CNTL, its STORE registers and the slow-clock counter come back as at power-on. Two D0WDQ6
        // v1.0 boards read the same block before the bootloader after cause 16 as after power-on, bar
        // RESET_STATE and the ROM's STORE5 (EX276). RTC memory is not in this block and is kept.
        if cause != esp_periph::RST_RTCWDT_RTC {
            self.periph.rtc.0.ram = old.rtc.0.ram;
            self.periph.rtc.0.slow_ticks = old.rtc.0.slow_ticks;
        } else {
            self.periph.adc.touch_timer = false; // mirrors STATE0.TOUCH_SLP_TIMER_EN, now reset
        }
        self.periph.refresh_clock_caches();
        self.periph.rtc.0.ram.write(0x38, cause | cause << 6);
        // ESP-IDF v5.5.4 esp32/rtc_cntl_reg.h:1615: WDTCONFIG0, not S3's +0x98.
        self.periph.rtc.0.ram.write(0x8c, 0);
        self.periph.rtc.0.reset_cause = cause;
        self.board.guest_reset(self.cycles, cause);
        self.attach_board_devices();
        for area in self.debug.iter() {
            esp_periph::Dispatch::debug(&mut self.periph, area, true);
        }
        self.periph.misc.log_all = self.debug.has("mmio");
        cause
    }
    fn sw_reset(&self) -> bool {
        self.periph.rtc.0.sw_reset
    }
    fn request_reset(&mut self, cause: u32) {
        self.periph.rtc.0.sw_reset = true;
        self.periph.rtc.0.reset_cause = cause;
    }
    fn reset_cause(&self) -> u32 {
        self.periph.rtc.0.reset_cause
    }
    fn last_fault(&self) -> Option<(u32, bool)> {
        self.last_fault
    }
    fn console_take(&mut self) -> [Vec<u8>; 4] {
        [
            Vec::new(),
            std::mem::take(&mut self.periph.uart[0].tx_out),
            std::mem::take(&mut self.periph.uart[1].tx_out),
            std::mem::take(&mut self.periph.uart[2].tx_out),
        ]
    }
    fn serial_input(&mut self, data: &[u8]) {
        self.periph.uart[0].host_input(data);
        self.irq_dirty = true;
    }
    fn uart_input(&mut self, n: usize, data: &[u8]) {
        if let Some(u) = self.periph.uart.get_mut(n) {
            u.host_input(data);
            self.irq_dirty = true;
        }
    }
    fn uart_input_room(&self, n: usize) -> usize { self.periph.uart.get(n).map_or(0, |u| u.0.input_room()) }
    fn gpio_release_input(&mut self, pin: u8) { self.periph.gpio.release_input(pin); self.ext0_wake(); self.irq_dirty = true; }
    fn gpio_state(&self, pin: u8) -> Option<esp_soc::GpioState> {
        // IDF v5.5.4 soc_caps.h:182 excludes 24 and 28–31. GPIO20 is only
        // bonded on PICO-V3-02, not the D0WD model; GPIO23 (VSPI MOSI) is valid.
        if pin >= 40 || pin == 20 || pin == 24 || (28..=31).contains(&pin) { return None; }
        let gpio = &self.periph.gpio;
        let mux = gpio.mux(pin as usize);
        Some(esp_soc::GpioState::new( gpio.gpio.out & (1 << pin) != 0,
            gpio.gpio.enable & (1 << pin) != 0,
            pin < 34 && mux & (1 << 8) != 0, pin < 34 && mux & (1 << 7) != 0))
    }
    fn touch_input(&mut self, x: u16, y: u16, down: bool) {
        self.board.touch(x, y, down);
        if let Some((pin, level)) = self.board.touch_irq() { self.gpio_set_input(pin, level); }
    }
    fn gpio_set_input(&mut self, pin: u8, level: bool) {
        self.periph.gpio.set_input(pin, level);
        self.ext0_wake();
        self.irq_dirty = true;
        if let Some(ev) = &mut self.gpio_events {
            ev.push((self.cycles, pin, level));
        }
    }
    fn gpio_input(&self) -> u64 {
        self.periph.gpio.gpio.input
    }
    fn adc_set_raw(&mut self, pin: u8, raw: u16) -> bool { crate::adc::valid_pin(pin) && self.periph.adc.analog.set_raw(pin, raw) }
    fn temp_set(&mut self, millidegrees: i32) -> bool { self.periph.adc.set_temperature_celsius(millidegrees as f32 / 1000.0) }
    fn adc_observation(&self, pin: u8) -> Option<esp_periph::AdcObservation> { crate::adc::valid_pin(pin).then(|| self.periph.adc.analog.observation(pin)) }
    fn analog_set(&mut self, pin: u8, src: esp_periph::AnalogSource) { self.periph.adc.analog.set(pin, src); }
    fn set_touch_input(&mut self, pin: u8, touched: bool) { self.periph.adc.set_touch_input(pin, touched); }
    fn has_touch_pad(&self, pin: u8) -> bool { crate::adc::touch_pin(pin) }
    fn pwm_output(&self, pin: u8) -> Option<(f64, u32)> {
        self.periph.pwm_output(pin as u32)
    }
    fn observe_gpio(&mut self, on: bool) {
        self.gpio_events = on.then(Vec::new);
    }
    fn take_gpio_events(&mut self) -> Vec<(u64, u8, bool)> {
        self.gpio_events
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }
    fn board(&mut self) -> &mut dyn BoardModel {
        &mut *self.board
    }
    fn board_ref(&self) -> &dyn BoardModel {
        &*self.board
    }
    fn replace_board(&mut self, board: Box<dyn BoardModel>) -> Option<Box<dyn BoardModel>> { Some(std::mem::replace(&mut self.board, board)) }
    fn pcm_sources(&self) -> Option<&esp_periph::i2s::PcmSources> { self.periph.i2s[0].inner.pcm_bank_ref() }
    /// Classic ticks peripherals inline (no deferred ticks), so the bank syncs to the bus clock directly.
    fn attach_pcm_sources(&mut self) -> Option<&mut esp_periph::i2s::PcmSources> {
        Some(esp_soc::soc::attach_pcm_sources(self.periph.i2s[0].inner.pcm_bank(), self.cycles, periph::CPU_HZ))
    }
    fn i2s_input(&mut self, port: usize) -> Option<&mut esp_periph::i2s::PcmInput> {
        self.periph.i2s.get_mut(port).map(|i| i.inner.rx_input())
    }
    fn audio(&self) -> (&[i16], u32) {
        // Unit 0's TX PCM bank, like the S3: samples the guest DMA'd out.
        let i2s = &self.periph.i2s[0].inner;
        (&i2s.pcm, i2s.sample_rate)
    }
    fn audio_frames(&self) -> u64 { self.periph.i2s[0].inner.frames_out }
    fn keep_audio(&mut self) {
        // The host bridge now consumes the bank by cursor (no pinning
        // needed there); keep_audio remains for WAV-dump callers that
        // want every sample retained.
        for u in &mut self.periph.i2s { u.inner.keep_pcm = true; }
    }
    fn irq_sources_of(&self, core: usize, line: u32) -> Vec<usize> {
        (0..periph::NUM_SOURCES)
            .filter(|&source| self.periph.dport.map[core][source] == line)
            .collect()
    }
    fn set_debug(&mut self, f: &esp_soc::DebugFlags) {
        self.debug = f.clone();
        for area in f.iter() {
            esp_periph::Dispatch::debug(&mut self.periph, area, true);
        }
        self.periph.misc.log_all = f.has("mmio");
    }
    fn set_flash_size(&mut self, bytes: usize) {
        self.flash = vec![0xff; bytes];
        #[cfg(not(target_arch = "wasm32"))]
        self.publish_flash();
        let cap = bytes.trailing_zeros() as u8;
        self.periph.spi0.0.jedec[2] = cap;
        self.periph.spi1.0.jedec[2] = cap;
    }
    fn set_strap(&mut self, v: u32) {
        self.periph.gpio.gpio.strap = v;
    }
    fn set_reset_cause(&mut self, cause: u32) {
        self.periph.rtc.0.ram.write(0x38, cause | cause << 6);
        self.periph.rtc.0.reset_cause = cause;
    }
    fn report(&self) -> String {
        let mut lines = Vec::new();
        for (pin, millivolts) in self.periph.adc.dac_outputs() { lines.push(format!("[dac] GPIO{pin}: {millivolts} mV")); }
        for (index, spi) in self.periph.spi.iter().enumerate() {
            if spi.transfers != 0 {
                lines.push(format!("[emu] spi{}: {} transfers", index + 2, spi.transfers));
            }
        }
        if self.periph.rmt.tx_count != 0 {
            lines.push(format!("[emu] rmt: {} transmissions", self.periph.rmt.tx_count));
        }
        let sd = &self.periph.sdmmc.stats;
        if !self.periph.sdmmc.devices.is_empty() || sd.commands > 0 {
            lines.push(format!("[sdmmc] {} commands ({} unanswered), {} bytes read, {} written", sd.commands, sd.timeouts, sd.bytes_read, sd.bytes_written));
        }
        let wifi = self.periph.wifi.link.report();
        if !wifi.is_empty() { lines.push(wifi); }
        let board = self.board.report();
        if !board.is_empty() { lines.push(board); }
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    /// Light sleep retained-state parking (soc `peripheral_event`): the RTC
    /// sleep FSM gates both CPU clocks at SLEEP_EN (light sleep leaves RAM
    /// and core state intact, unlike deep sleep), so neither core may trap
    /// into a handler — e.g. TG1 INT_WDT's .handle_livelock_int — while
    /// asleep, and the RTC timer wake must un-park both. INTENABLE/PS are
    /// retained (the guest resumes mid-poll / mid-IPC-handler), only the
    /// presented interrupt word is masked while parked.
    #[test]
    fn light_sleep_parks_both_cores_until_rtc_wake() {
        use emu_core::Bus as _;
        let mut bus = super::SocBus::new(4 << 20, [0; 6]);
        bus.write32(0x3ff4_8004, 100).unwrap(); // SLP_TIMER0
        bus.write32(0x3ff4_8008, 0).unwrap();
        bus.write32(0x3ff4_8038, 1 << (11 + 3)).unwrap(); // WAKEUP_ENA timer
        bus.write32(0x3ff4_8084, 0).unwrap(); // DG_WRAP_PD_EN clear: light
        bus.write32(0x3ff4_8018, 1 << 31).unwrap(); // STATE0.SLEEP_EN
        assert_eq!(bus.sleep_mode, crate::sleep::SLEEP_LIGHT);
        let mut cores = [xtensa_lx7::Cpu::new(0xcdcd), xtensa_lx7::Cpu::new(0xabab)];
        // PRO sits in the IPC stall handler, APP in the rtc_sleep_start
        // poll; a TG1 line (26) is presented to APP, as int_wdt routes it.
        cores[0].intenable = (1 << 26) | (1 << 31);
        cores[1].intenable = (1 << 26) | (1 << 31);
        cores[1].interrupt = 1 << 26;
        <super::Esp32 as esp_soc::Soc>::peripheral_event(&bus, &mut cores);
        assert!(cores.iter().all(|c| c.waiting), "both cores parked in light sleep");
        assert!(cores.iter().all(|c| c.interrupt == 0), "no handler trap while parked");
        assert!(cores.iter().all(|c| c.intenable == (1 << 26) | (1 << 31)), "retained-state sleep keeps INTENABLE");
        // RTC timer reaches the alarm: wake un-parks both cores once.
        bus.periph.rtc.0.slow_ticks = 100;
        bus.tick(1);
        assert_eq!(bus.sleep_mode, 0, "timer wake fired");
        <super::Esp32 as esp_soc::Soc>::peripheral_event(&bus, &mut cores);
        assert!(cores.iter().all(|c| !c.waiting), "RTC wake un-parks both cores");
        assert!(!bus.periph.rtc.1.get(), "one-shot wake consumed");
    }

    #[test]
    fn direct_app_boot_requires_rom() {
        let mut bus = super::SocBus::new(4 << 20, [0; 6]);
        assert_eq!(esp_soc::SocBus::boot_app(&mut bus, 0x10000),
            Err("boot from ROM on the classic ESP32".into()));
    }
}
