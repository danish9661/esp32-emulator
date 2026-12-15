//! ESP32-S31 temperature stimulus fixture (FIXEDBIN #4), seeded boot.
//! Ignored by default: needs the ROM ELF (`S31_ROM_ELF`, else
//! `$ESP32SIM_ROM_DIR/esp32s31_rev0_rom.elf`) and the committed merged
//! image `esp32s31/firmware/s31-temp-merged.bin` (override the dir with
//! `S31_FIRMWARE_DIR`). The native CLI has no temp flag, so the seeded
//! path is driven here through `SocBus::temp_set` (the same seam the
//! wasm bridge `esp32sim_bridge_temp_set` wraps).
use esp_soc::SocBus as _;

fn console(m: &esp_soc::Machine<esp32s31::S31>) -> String {
    String::from_utf8_lossy(&m.console.uart0).into_owned()
}

fn rom_elf() -> String {
    std::env::var("S31_ROM_ELF").unwrap_or_else(|_| {
        let dir = std::env::var("ESP32SIM_ROM_DIR").expect("S31_ROM_ELF or ESP32SIM_ROM_DIR");
        format!("{dir}/esp32s31_rev0_rom.elf")
    })
}

#[test]
#[ignore = "needs S31_ROM_ELF/ESP32SIM_ROM_DIR and esp32s31/firmware/s31-temp-merged.bin"]
fn external_s31_temp_guest_seeded_boots() {
    let rom = std::fs::read(rom_elf()).unwrap();
    let dir = std::env::var("S31_FIRMWARE_DIR")
        .unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/firmware").into());
    let merged = std::fs::read(format!("{dir}/s31-temp-merged.bin")).unwrap();
    let mut m = esp32s31::machine([0x10, 0x20, 0x30, 0x40, 0x50, 0x60], 2 << 20);
    m.bus.load_mask_rom(&rom).unwrap();
    m.bus.write_flash(0, &merged).unwrap();
    m.bus
        .set_board_inputs(esp32s31::soc::BoardInputs::hello_w25q16())
        .unwrap();
    m.bus.set_strap(0x10); // SPI_FAST_FLASH_BOOT
    assert!(m.bus.temp_set(37_500), "S31 accepts a host temperature seed");
    m.boot_rom();
    m.cores[0].x[2] = esp32s31::ROM_STACK;
    m.console.mask = 2; // UART0 is the IDF console
    m.console.capture = true;
    let mut n = 0u64;
    loop {
        match m.run(10_000_000) {
            esp_soc::Stop::MaxInsns => {}
            esp_soc::Stop::SwReset => {
                let _ = m.reboot();
            }
            other => panic!(
                "unexpected stop {other:?} pc={:#x} console:\n{}",
                m.cores[0].pc,
                console(&m)
            ),
        }
        n += 10_000_000;
        if console(&m).contains("TEMP_DONE") {
            break;
        }
        assert!(
            n < 20_000_000_000,
            "timed out pc={:#x} console:\n{}",
            m.cores[0].pc,
            console(&m)
        );
    }
    let out = console(&m);
    eprintln!("{out}");
    assert!(out.contains("TEMP_RAW raw=132 ready=1"), "missing seeded raw:\n{out}");
    assert!(out.contains("TEMP_C milli=37375"), "missing seeded milli:\n{out}");
    assert!(out.contains("TEMP_DONE"), "guest never finished:\n{out}");
    assert!(
        !out.contains("Guru Meditation") && !out.contains("abort()"),
        "guest panicked:\n{out}"
    );
}
