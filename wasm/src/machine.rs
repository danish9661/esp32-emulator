//! Shared machine operations and explicit chip dispatch for the browser ABI.
use super::log;
use esp_soc::observers::{BlockProfile, Coverage, IrqLatency};
use esp_soc::web::{json_escape, WebServer};
use esp_soc::{Machine, Soc, SocBus, Stop};

/// The chip-neutral operations the ABI uses.
pub(super) trait MachineApi {
    fn bus(&mut self) -> &mut dyn SocBus;
    fn load(&mut self, kind: u32, d: &[u8]) -> Result<(), String>;
    fn write_flash(&mut self, off: usize, d: &[u8]) -> Result<(), String>;
    fn boot(&mut self, app_direct: bool) -> Result<(), String>;
    fn board_name(&self) -> String;
    /// The chip, as the `Soc` names it (`esp32s3`, `esp32c3`, `esp32c6`, `esp32c5`, `esp32h2`, `esp32h21`, `esp32`, `esp32p4`, `esp32s31`).
    fn chip(&self) -> &'static str;
    fn web(&self) -> Option<&WebServer>;
    fn run_slice(&mut self, cycles: u32) -> u32;
    fn cpu_hz(&self) -> f64;
    fn cycles(&self) -> f64;
    fn insns(&self) -> f64;
    /// Host-driven GPIO levels on the CLI script timeline (one-wire replies).
    fn schedule_gpio(&mut self, events: &[(u64, u8, bool)]) -> usize;
    fn stub(&mut self, name: &str, value: u32) -> u32;
    fn observer(&mut self, name: &str, arg: &str) -> u32;
    fn reports(&mut self) -> String;
    fn set_jit(&mut self, enabled: bool);
    /// Which tagged serial sources reach the page: 0 both (all, the default), 1 UART0 only,
    /// 2 USB only. Returns 0, or 1 for a mode outside those.
    fn set_console_mode(&mut self, mode: u32) -> u32;
    fn approximate_jit_timing(&mut self, cpi: u32, quantum: u32) -> u32;
    /// The virtual access point, on the chip with the radio.
    fn attach_wifi(&mut self, cfg: esp_soc::wifi::ApConfig) -> Result<(), String> { self.bus().attach_wifi(cfg, None) }
    /// A further joinable access point beside it, on the same network (the CLI's next `--wifi`).
    fn add_wifi_ap(&mut self, cfg: esp_soc::wifi::ApConfig) -> Result<(), String> { self.bus().add_wifi_ap(cfg) }
    /// The virtual station that joins the guest's own access point (the CLI's `--wifi-sta`): with
    /// the Ethernet relay on and no access point of `attach_wifi` beside it, the page is that
    /// station's host (`StationLink::sta_relayed`); beside access points it is a host on the
    /// guest's network in its own right.
    fn attach_wifi_station(&mut self, cfg: esp_soc::wifi::sta::StaConfig) -> Result<(), String> { self.bus().attach_wifi_station(cfg) }
    /// The packet-level RADIUS relay for an enterprise AP (`esp32sim_wifi_radius*`):
    /// EAP packets pass between the station and the host; the PMK comes back by delivery.
    fn set_wifi_radius(&mut self, enabled: bool) -> Result<(), String> { self.bus().set_wifi_radius(enabled) }
    fn take_wifi_radius_packets(&mut self) -> Vec<Vec<u8>> { self.bus().take_wifi_radius_packets() }
    fn receive_wifi_radius_packet(&mut self, packet: &[u8]) -> Result<(), String> { self.bus().receive_wifi_radius_packet(packet) }
    fn deliver_wifi_radius_pmk(&mut self, pmk: &[u8; 32]) -> Result<(), String> { self.bus().deliver_wifi_radius_pmk(pmk) }
    /// The station's Ethernet frames into `tap`, and from it to the page as the machine runs (the
    /// Network panel of a `--web` run with `--wifi`).
    fn net_monitor(&mut self, tap: esp_soc::netcap::NetTap) -> Result<(), String>;
    /// The networks around that access point.
    fn wifi_nearby(&mut self, list: Vec<esp_soc::wifi::BeaconAp>) -> Result<Vec<(esp_soc::wifi::BeaconAp, &'static str)>, String> { self.bus().wifi_nearby(list) }
    /// The NAT of that access point's network, on the same chip.
    fn attach_nat(&mut self, nat: Option<esp_soc::nat::Nat>, local_ntp: bool) -> Result<(), String> { self.bus().attach_nat(nat, local_ntp) }
}

impl<S: Soc> MachineApi for Machine<S> {
    fn bus(&mut self) -> &mut dyn SocBus { &mut self.bus }
    fn load(&mut self, kind: u32, d: &[u8]) -> Result<(), String> {
        self.load_input(esp_soc::LoadKind::try_from(kind)?, d)
    }
    fn write_flash(&mut self, off: usize, d: &[u8]) -> Result<(), String> { Machine::write_flash(self, off, d) }
    fn boot(&mut self, app_direct: bool) -> Result<(), String> {
        // A ROM boot can come back up through the ROM, so the page's `reset` message is honoured (run_slice reboots on
        // the reset; the flash and the strap survive). An app-mode run has no ROM to take a reset through.
        self.web_restart = !app_direct;
        if app_direct {
            // Boot the slot the IDF bootloader would pick from the loaded flash (otadata →
            // factory → OTA slots → test); with no partition table in flash this falls back
            // to the historical fixed app offset, 0x10000.
            if let Some(part) = self.selected_boot_partition() {
                let label = if part.label.is_empty() { "?" } else { &part.label };
                log(&format!("[emu] boot: partition table selects '{label}' at {:#x} ({} bytes)", part.offset, part.size));
            }
            match self.boot_app_auto() {
                Ok(_) => Ok(()),
                Err(error) => {
                    log(&format!("[emu] boot_app_auto: {error}; falling back to the app at 0x10000"));
                    self.boot_app(0x10000).map(|_| ())
                }
            }
        } else { self.boot_rom(); Ok(()) }
    }
    fn board_name(&self) -> String { self.bus.board_ref().name().to_string() }
    fn chip(&self) -> &'static str { S::NAME }
    fn web(&self) -> Option<&WebServer> { self.web.as_ref() }
    fn run_slice(&mut self, cycles: u32) -> u32 {
        self.max_cycles = self.bus.cycles() + cycles as u64;
        loop {
            match self.run(u64::MAX) {
                Stop::Halted | Stop::MaxInsns | Stop::Requested => return 0,
                Stop::SwReset => reboot(self),
                Stop::Unimplemented(pc, raw) => { log(&format!("[emu] unimplemented instruction at {:08x} {} (raw {:#x})", pc, self.sym(pc), raw)); return 2; }
                Stop::Ebreak(pc) => { log(&format!("[emu] ebreak at {:08x} {}", pc, self.sym(pc))); return 3; }
                Stop::Breakpoint(_) => return 3,
                Stop::Exceptions(_) => return 4,
                Stop::Simcall(_) => return 5,
                Stop::Watch(..) => return 6,
                Stop::CostModel { reason, .. } | Stop::CostModelLifecycle { reason, .. } => { log(&format!("[emu] cost model: {}", reason)); return 7; }
            }
        }
    }
    fn cpu_hz(&self) -> f64 { S::CPU_HZ as f64 }
    fn cycles(&self) -> f64 { self.bus.cycles() as f64 }
    fn insns(&self) -> f64 { Machine::insns(self) as f64 }
    fn schedule_gpio(&mut self, events: &[(u64, u8, bool)]) -> usize { Machine::schedule_gpio(self, events) }
    fn stub(&mut self, name: &str, value: u32) -> u32 {
        match self.resolve_stub(name) {
            Some(addr) => { self.stubs.insert(addr, value); log(&format!("[emu] stub {} @ {:#x} -> returns {:#x}", name, addr, value)); 0 }
            None => { log(&format!("[emu] stub: no symbol '{}' (load the app ELF first)", name)); 1 }
        }
    }
    fn observer(&mut self, name: &str, arg: &str) -> u32 {
        match name {
            "profile-blocks" => { self.add_observer(Box::new(BlockProfile::new(20))); 0 }
            "coverage" => { self.add_observer(Box::new(Coverage::new(None))); 0 }
            "irq-latency" => { self.add_observer(Box::new(IrqLatency::new(S::CORES))); 0 }
            "trace-fn" => { self.trace_fns(arg); 0 }
            _ => { log(&format!("[emu] unknown observer '{}'", name)); 1 }
        }
    }
    fn reports(&mut self) -> String { Machine::reports(self) }
    fn approximate_jit_timing(&mut self, cpi: u32, quantum: u32) -> u32 {
        match self.set_approximate_jit_timing(cpi, quantum) { Ok(()) => 0, Err(reason) => { log(&reason); 1 } }
    }
    fn set_jit(&mut self, enabled: bool) { for core in &mut self.cores { xtensa_lx7::Core::set_jit(core, enabled); } }
    fn set_console_mode(&mut self, mode: u32) -> u32 { if self.console.set_web_console(mode) { 0 } else { 1 } }
    fn net_monitor(&mut self, tap: esp_soc::netcap::NetTap) -> Result<(), String> {
        self.bus.set_net_tap(tap.clone())?;
        self.net_tap = Some(tap);   // the machine's web push hands its live frames to the page
        Ok(())
    }
}

/// A load kind or flash offset with this bit set goes to the co-processor (`esp32sim_load`,
/// `esp32sim_load_at`).
pub(super) const COPROC_KIND: u32 = 0x100;
pub(super) const COPROC_FLASH: u32 = 0x8000_0000;

/// The P4 and its ESP32-C6 co-processor in lock-step over SDIO (`esp32p4::coproc`, what the CLI's
/// `--coproc` runs). The page sees the P4: its clock, console and board; the C6's console goes out
/// as the `c6` source, line by line, and its virtual access point is the C6's. A stub named
/// `c6:NAME` is the C6's.
impl<R: esp32p4::Revision> MachineApi for esp32p4::coproc::CoSim<R> {
    fn bus(&mut self) -> &mut dyn SocBus { &mut self.p4.bus }
    fn load(&mut self, kind: u32, d: &[u8]) -> Result<(), String> {
        if kind & COPROC_KIND != 0 { self.c6.borrow_mut().m.load_input(esp_soc::LoadKind::try_from(kind & !COPROC_KIND)?, d) }
        else { self.p4.load_input(esp_soc::LoadKind::try_from(kind)?, d) }
    }
    fn write_flash(&mut self, off: usize, d: &[u8]) -> Result<(), String> {
        let c6 = off as u32 & COPROC_FLASH != 0;
        if c6 { self.c6.borrow_mut().m.write_flash(off & !(COPROC_FLASH as usize), d) } else { Machine::write_flash(&mut self.p4, off, d) }
    }
    /// Both chips from their ROMs: the co-processor has no other way in.
    fn boot(&mut self, app_direct: bool) -> Result<(), String> {
        if app_direct { return Err("the P4 and its co-processor boot from their ROMs".into()); }
        self.p4.boot_rom();
        self.c6.borrow_mut().m.boot_rom();
        Ok(())
    }
    fn board_name(&self) -> String { if R::WAFER.0 >= 3 { "esp32p4-rev3-c6".into() } else { "esp32p4-c6".into() } }
    fn chip(&self) -> &'static str { "esp32p4" }
    fn web(&self) -> Option<&WebServer> { self.p4.web.as_ref() }
    /// `cycles` of the P4 as nanoseconds of the shared clock; the pair runs whole slices.
    fn run_slice(&mut self, cycles: u32) -> u32 {
        let end = self.now_ns + (cycles as u64 * 25).div_ceil(9);
        let r = self.run_until(end);
        // The P4's console reached the page as the machine printed it (its mode filtered it);
        // the C6's is collected here, and goes out only in the both mode (every `web_mask` bit).
        let lines = std::mem::take(&mut self.lines);
        if let Some(w) = &self.p4.web {
            for (_, line) in lines.iter().filter(|(c6, _)| *c6 && self.p4.console.web_mask & 7 == 7) {
                w.send_text(&format!("{{\"t\":\"serial\",\"src\":\"c6\",\"data\":\"{}\\n\"}}", json_escape(line)));
            }
        }
        match r {
            Ok(()) | Err(Stop::Halted) | Err(Stop::MaxInsns) => 0,
            Err(Stop::Unimplemented(pc, raw)) => { log(&format!("[emu] p4: unimplemented instruction at {:08x} {} (raw {:#x})", pc, self.p4.sym(pc), raw)); 2 }
            Err(Stop::Ebreak(_) | Stop::Breakpoint(_)) => 3,
            Err(Stop::Exceptions(_)) => 4,
            Err(s) => { log(&format!("[emu] p4: stopped: {s:?}")); 7 }
        }
    }
    fn cpu_hz(&self) -> f64 { <esp32p4::Esp32p4<R> as Soc>::CPU_HZ as f64 }
    fn cycles(&self) -> f64 { self.p4.bus.cycles() as f64 }
    fn insns(&self) -> f64 { (self.p4.insns() + self.c6.borrow().m.insns()) as f64 }
    fn schedule_gpio(&mut self, events: &[(u64, u8, bool)]) -> usize { Machine::schedule_gpio(&mut self.p4, events) }
    fn stub(&mut self, name: &str, value: u32) -> u32 {
        match name.strip_prefix("c6:") { Some(n) => MachineApi::stub(&mut self.c6.borrow_mut().m, n, value), None => MachineApi::stub(&mut self.p4, name, value) }
    }
    fn observer(&mut self, name: &str, arg: &str) -> u32 { MachineApi::observer(&mut self.p4, name, arg) }
    fn reports(&mut self) -> String { Machine::reports(&mut self.p4) }
    fn set_jit(&mut self, enabled: bool) { MachineApi::set_jit(&mut self.p4, enabled); MachineApi::set_jit(&mut self.c6.borrow_mut().m, enabled); }
    // The mode lives on the P4, whose web the page drains: its own pushes are filtered by its
    // `web_mask` as an ordinary machine's, and the `c6` lines in `run_slice` only go out in
    // the both mode (mask 7, every bit), never in the UART0-only or USB-only modes.
    fn set_console_mode(&mut self, mode: u32) -> u32 { MachineApi::set_console_mode(&mut self.p4, mode) }
    fn approximate_jit_timing(&mut self, _cpi: u32, _quantum: u32) -> u32 { log("[emu] approximate timing: not with a co-processor"); 1 }
    fn attach_wifi(&mut self, cfg: esp_soc::wifi::ApConfig) -> Result<(), String> { self.c6.borrow_mut().m.bus.attach_wifi(cfg, None) }
    fn add_wifi_ap(&mut self, cfg: esp_soc::wifi::ApConfig) -> Result<(), String> { self.c6.borrow_mut().m.bus.add_wifi_ap(cfg) }
    /// The C6 has the radio and so the station that joins the guest's access point.
    fn attach_wifi_station(&mut self, cfg: esp_soc::wifi::sta::StaConfig) -> Result<(), String> { self.c6.borrow_mut().m.bus.attach_wifi_station(cfg) }
    /// The enterprise access point is the C6's, as its WiFi is.
    fn set_wifi_radius(&mut self, enabled: bool) -> Result<(), String> { self.c6.borrow_mut().m.bus.set_wifi_radius(enabled) }
    fn take_wifi_radius_packets(&mut self) -> Vec<Vec<u8>> { self.c6.borrow_mut().m.bus.take_wifi_radius_packets() }
    fn receive_wifi_radius_packet(&mut self, packet: &[u8]) -> Result<(), String> { self.c6.borrow_mut().m.bus.receive_wifi_radius_packet(packet) }
    fn deliver_wifi_radius_pmk(&mut self, pmk: &[u8; 32]) -> Result<(), String> { self.c6.borrow_mut().m.bus.deliver_wifi_radius_pmk(pmk) }
    /// The C6 has the station; the P4's web push, which the page drains, carries its frames.
    fn net_monitor(&mut self, tap: esp_soc::netcap::NetTap) -> Result<(), String> {
        self.c6.borrow_mut().m.bus.set_net_tap(tap.clone())?;
        self.p4.net_tap = Some(tap);
        Ok(())
    }
    fn wifi_nearby(&mut self, list: Vec<esp_soc::wifi::BeaconAp>) -> Result<Vec<(esp_soc::wifi::BeaconAp, &'static str)>, String> { self.c6.borrow_mut().m.bus.wifi_nearby(list) }
    fn attach_nat(&mut self, nat: Option<esp_soc::nat::Nat>, local_ntp: bool) -> Result<(), String> { self.c6.borrow_mut().m.bus.attach_nat(nat, local_ntp) }
}

/// Chip-specific ABI calls borrow an S3 directly; no runtime type erasure or downcasts.
pub(super) enum MachineKind {
    S3(Box<esp32s3::Machine>),
    C3(Box<esp32c3::Machine>),
    C6(Box<esp32c6::Machine>),
    C5(Box<esp32c5::Machine>),
    H2(Box<esp32h2::Machine>),
    C61(Box<esp32c61::Machine>),
    H21(Box<esp32h21::Machine>),
    H4(Box<esp32h4::Machine>),
    Esp32(Box<esp32::Machine>),
    P4(Box<esp32p4::Machine>),
    P4Rev3(Box<esp_soc::Machine<esp32p4::P4Rev3>>),
    P4C6(Box<esp32p4::coproc::CoSim<esp32p4::RevLt3>>),
    P4Rev3C6(Box<esp32p4::coproc::CoSim<esp32p4::RevGe3>>),
    S31(Box<esp32s31::Machine>),
}

impl MachineKind {
    pub fn s3_mut(&mut self) -> Option<&mut esp32s3::Machine> {
        match self { Self::S3(m) => Some(m), _ => None }
    }
    /// Re-run the board's device attachment after a host bridge device was added.
    ///
    /// The P4 variants mirror `p4_machine` in `lib.rs`, which wraps the P4
    /// board (a bare machine's NoBoard when bridge_state is present) in the
    /// host bridge and attaches it. A co-sim's C6 has no board (`coproc_c6`),
    /// so only its P4 bus — the machine the page sees — is re-attached.
    pub(super) fn attach_devices(&mut self) {
        match self {
            Self::S3(m) => m.bus.attach_board_devices(),
            Self::C3(m) => m.bus.attach_board_devices(),
            Self::C6(m) => m.bus.attach_board_devices(),
            Self::C5(m) => m.bus.attach_board_devices(),
            Self::H2(m) => m.bus.attach_board_devices(),
            Self::C61(m) => m.bus.attach_board_devices(),
            Self::H21(m) => m.bus.attach_board_devices(),
            Self::H4(m) => m.bus.attach_board_devices(),
            Self::Esp32(m) => m.bus.attach_board_devices(),
            Self::P4(m) => m.bus.attach_board_devices(),
            Self::P4Rev3(m) => m.bus.attach_board_devices(),
            Self::P4C6(m) => m.p4.bus.attach_board_devices(),
            Self::P4Rev3C6(m) => m.p4.bus.attach_board_devices(),
            Self::S31(m) => m.bus.attach_board_devices(),
        }
    }

    /// Aggregated per-core JIT/block counters (`Core::jit_stats`, summed over cores;
    /// the P4+C6 pair sums both chips).
    pub fn jit_stats(&self) -> emu_core::JitStats {
        fn sum<S: Soc>(m: &Machine<S>) -> emu_core::JitStats {
            m.cores.iter().fold(emu_core::JitStats::default(), |mut a, c| { a.add(emu_core::Core::jit_stats(c)); a })
        }
        match self {
            Self::S3(m) => sum(m),
            Self::C3(m) => sum(m),
            Self::C6(m) => sum(m),
            Self::C5(m) => sum(m),
            Self::H2(m) => sum(m),
            Self::C61(m) => sum(m),
            Self::H21(m) => sum(m),
            Self::H4(m) => sum(m),
            Self::Esp32(m) => sum(m),
            Self::P4(m) => sum(m),
            Self::P4Rev3(m) => sum(m),
            Self::P4C6(m) => { let mut s = sum(&m.p4); s.add(sum(&m.c6.borrow().m)); s }
            Self::P4Rev3C6(m) => { let mut s = sum(&m.p4); s.add(sum(&m.c6.borrow().m)); s }
            Self::S31(m) => sum(m),
        }
    }

    /// Instructions retired by compiled blocks on the Xtensa chips; `None` where no core counts them.
    pub fn xtensa_jit_instructions(&self) -> Option<u64> {
        match self {
            Self::S3(m) => Some(m.cores.iter().map(|c| c.blocks.jit_instructions).sum()),
            Self::Esp32(m) => Some(m.cores.iter().map(|c| c.blocks.jit_instructions).sum()),
            _ => None,
        }
    }
}

impl std::ops::Deref for MachineKind {
    type Target = dyn MachineApi;
    fn deref(&self) -> &Self::Target {
        match self { Self::S3(m) => m.as_ref(), Self::C3(m) => m.as_ref(), Self::C6(m) => m.as_ref(), Self::C5(m) => m.as_ref(), Self::H2(m) => m.as_ref(), Self::C61(m) => m.as_ref(), Self::H21(m) => m.as_ref(), Self::H4(m) => m.as_ref(), Self::Esp32(m) => m.as_ref(), Self::P4(m) => m.as_ref(),
            Self::P4Rev3(m) => m.as_ref(), Self::P4C6(m) => m.as_ref(), Self::P4Rev3C6(m) => m.as_ref(), Self::S31(m) => m.as_ref() }
    }
}

impl std::ops::DerefMut for MachineKind {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match self { Self::S3(m) => m.as_mut(), Self::C3(m) => m.as_mut(), Self::C6(m) => m.as_mut(), Self::C5(m) => m.as_mut(), Self::H2(m) => m.as_mut(), Self::C61(m) => m.as_mut(), Self::H21(m) => m.as_mut(), Self::H4(m) => m.as_mut(), Self::Esp32(m) => m.as_mut(), Self::P4(m) => m.as_mut(),
            Self::P4Rev3(m) => m.as_mut(), Self::P4C6(m) => m.as_mut(), Self::P4Rev3C6(m) => m.as_mut(), Self::S31(m) => m.as_mut() }
    }
}

/// Report software reset once for both ordinary slices and receipt-priced sidecar commits.
pub(super) fn reboot<S: Soc>(machine: &mut Machine<S>) {
    let cause = machine.bus.reset_cause();
    let note = format!("[emu] chip reset at t={:.3}s: cause {:#x} ({})",
        machine.seconds(), cause, esp_periph::reset_cause_name(cause));
    log(&note);
    if let Some(web) = &machine.web {
        web.send_text(&format!("{{\"t\":\"emu\",\"msg\":\"{}\"}}", json_escape(&note)));
    }
    machine.reboot();
}

#[cfg(test)]
mod tests {
    use super::*;
    use xtensa_lx7::bus::Bus as _;

    /// `esp32sim_load` kind 8 (`LoadKind::SdCard`) reaches
    /// `SocBus::attach_sd_card` on every machine kind: the classic and S31
    /// overrides put the card on slot 0 and it answers CMD8 through the bus.
    #[test]
    fn load_kind8_attaches_an_sd_card_that_answers_cmd8() {
        let image = vec![0u8; 1 << 20];
        // Classic ESP32: host at 0x3ff68000 (DR_REG_SDMMC_BASE), card on slot 0.
        let mut kind = MachineKind::Esp32(Box::new(esp32::machine([0; 6], 4 << 20)));
        kind.load(8, &image).expect("kind 8 attaches on classic");
        let MachineKind::Esp32(m) = &mut kind else { panic!("classic machine") };
        assert_eq!(m.bus.periph.sdmmc.devices.len(), 1, "card attached");
        m.bus.write32(0x3ff6_8000 + 0x28, 0x1aa).unwrap();
        m.bus.write32(0x3ff6_8000 + 0x2c, 1 << 31 | 1 << 6 | 8).unwrap();
        assert_eq!(m.bus.read32(0x3ff6_8000 + 0x44).unwrap(), 1 << 2, "CMD8 CMD_DONE within the write");
        assert_eq!(m.bus.read32(0x3ff6_8000 + 0x30).unwrap(), 0x1aa, "R7 echo");
        // ESP32-S31: host at 0x20342000 behind its HP_SYS_CLKRST gate, card on slot 0.
        let mut kind = MachineKind::S31(Box::new(esp32s31::machine([0; 6], 8 << 20)));
        kind.load(8, &image).expect("kind 8 attaches on S31");
        let MachineKind::S31(m) = &mut kind else { panic!("S31 machine") };
        assert_eq!(m.bus.inner.sdmmc.host.devices.len(), 1, "card attached");
        m.bus.write32(esp32s31::periph::SDMMC_CLOCK, 1).unwrap();
        m.bus.write32(0x2034_2000 + 0x28, 0x1aa).unwrap();
        m.bus.write32(0x2034_2000 + 0x2c, 1 << 31 | 1 << 6 | 8).unwrap();
        assert_eq!(m.bus.read32(0x2034_2000 + 0x44).unwrap(), 1 << 2, "CMD8 CMD_DONE within the write");
        assert_eq!(m.bus.read32(0x2034_2000 + 0x30).unwrap(), 0x1aa, "R7 echo");
    }

    /// The C61 factory arm: a bare C61 machine-kind attaches its board devices and
    /// round-trips GPIO through the C61 register map (ENABLE_W1TS +0x38, OUT_W1TS +0x08,
    /// IN +0x64 — IDF v5.5.4 soc/esp32c61/register/soc/gpio_reg.h:41,113,173).
    #[test]
    fn c61_kind_attaches_and_round_trips_gpio() {
        let mut kind = MachineKind::C61(Box::new(esp32c61::machine([0xdc, 0x1e, 0xd5, 0x6e, 0x8c, 0xdf], 4 << 20)));
        kind.attach_devices();
        let MachineKind::C61(m) = &mut kind else { panic!("c61 machine") };
        m.bus.write32(0x6009_1038, 1 << 4).unwrap(); // GPIO4 output enable
        m.bus.write32(0x6009_1008, 1 << 4).unwrap(); // GPIO4 out high
        assert_eq!(m.bus.read32(0x6009_1064).unwrap() & (1 << 4), 1 << 4, "GPIO4 reads back high");
        m.bus.write32(0x6009_100c, 1 << 4).unwrap(); // GPIO4 out low
        assert_eq!(m.bus.read32(0x6009_1064).unwrap() & (1 << 4), 0, "GPIO4 reads back low");
    }
}

