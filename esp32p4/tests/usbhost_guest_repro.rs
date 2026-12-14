//! Real-guest proof for the P4 DWC2 host port: an arduino-cli esp32p4 build
//! (FQBN esp32:esp32:esp32p4:FlashSize=2M,PartitionScheme=minimal, core
//! 3.3.10; source in docs/evidence/p4-usbhost-guest-2026-12-14/usbhost_p4.ino)
//! of an IDF `usb_host` sketch, booted on the native Machine with a
//! CdcGadgetPeer (0x303a:0x4001, full speed) attached, must enumerate the
//! gadget and echo a CDC bulk payload. The sketch follows the IDF v5.5 async
//! model: it calls usb_host_lib_handle_events() (see that evidence README for
//! why the sweep-5 sketch, which called only the client variant, stalls).
//! Needs the locally compiled merged image; ignored by default (external_*
//! per this repo's test rules). Override the image path with USBHOST_P4_BIN
//! and the budget with USBHOST_MAX_INSNS.
use emu_core::Core as _;
use esp_soc::LoadKind;
use esp_periph::usb_otg::{CdcGadgetPeer, Speed};

#[test]
#[ignore = "needs a locally arduino-cli-compiled esp32p4 usb_host merged image (USBHOST_P4_BIN)"]
fn external_p4_usbhost_guest_enumerates_cdc_gadget() {
    let path = std::env::var("USBHOST_P4_BIN").unwrap_or_else(|_| {
        format!("{}/../.tmp-vitest/usbhost_p4/build/usbhost_p4.ino.merged.bin", env!("CARGO_MANIFEST_DIR"))
    });
    let data = std::fs::read(&path).unwrap_or_else(|e| panic!("read guest image {path}: {e}"));
    let mut m = esp32p4::machine([0; 6], 2 << 20);
    m.load_input(LoadKind::Flash, &data).expect("load merged guest flash");
    let rom = std::fs::read(esp_soc::rom::require("esp32p4_rev0_rom.elf")).expect("read ROM elf");
    m.load_rom(&rom).expect("load ROM");
    m.bus.set_usb_host_peer(Box::new(CdcGadgetPeer::new(0x303a, 0x4001, 64, Speed::Full)), Speed::Full);
    assert!(m.bus.has_usb_host_peer());
    m.boot_rom();
    let max_insns: u64 = std::env::var("USBHOST_MAX_INSNS").ok().and_then(|v| v.parse().ok()).unwrap_or(3_000_000_000);
    let mut seen_len = 0usize;
    let mut insns = 0u64;
    while insns < max_insns {
        m.run(10_000_000);
        insns += 10_000_000;
        // Machine::run drains the consoles into console.all (16 MiB ring tail).
        let all = &m.console.all;
        let fresh = if all.len() >= seen_len { &all[seen_len..] } else { &all[..] };
        let text = String::from_utf8_lossy(fresh);
        seen_len = all.len();
        if text.contains("USBHOST_ECHO:USBHOSTCELL42") { break; }
    }
    let serial = String::from_utf8_lossy(&m.console.all).to_string();
    eprintln!("[usbhost-guest] insns={insns} pc0={:#x} pc1={:#x}\nserial:\n{serial}", m.cores[0].pc(), m.cores[1].pc());
    assert!(serial.contains("USBHOST_INSTALL:0"), "install: {serial:.1500}");
    assert!(serial.contains("USBHOST_ENUM:303a:4001"), "guest enumerates the gadget: {serial:.2000}");
    assert!(serial.contains("USBHOST_ECHO:USBHOSTCELL42"), "echo round-trips: {serial:.2000}");
}
