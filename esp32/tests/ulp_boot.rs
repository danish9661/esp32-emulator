//! Guest-level regression for the classic-ULP RDY_FOR_WAKEUP wake seam
//! (docs/evidence/ulp-s31-probe/README.md §A): the stock IDF v5.5.4
//! `ulp_adc` example self-loads its FSM program into RTC slow memory,
//! the ULP measures and counts across sleep periods, and wakes the SoC
//! from deep sleep when the sample is below threshold. Before the RDY
//! windowing fix the first (awake) slice WAKE'd on the always-1
//! RDY_FOR_WAKEUP, the wake was dropped, SLP_TIMER_EN was cleared by
//! the guest, and the chip froze in deep sleep forever.
//!
//! Ignored + `external_`-named per AGENTS.md: needs a local build of
//! IDF v5.5.4 `examples/system/ulp/ulp_fsm/ulp_adc` for esp32 (app image
//! ~152 KB, over the committed-binary cap) plus the classic mask ROM.
//! Run with:
//!   ULP_ADC_BUILD=<build dir> ESP32SIM_ROM_DIR=<roms> \
//!     cargo test -p esp32 --test ulp_boot --release -- --ignored --nocapture

use emu_core::Bus as _;
use esp_soc::SocBus as _;
use esp32::Stop;
use std::path::{Path, PathBuf};

fn need(dir: &Path, rel: &str) -> Vec<u8> {
    let p = dir.join(rel);
    std::fs::read(&p).unwrap_or_else(|e| panic!("ULP_ADC_BUILD image {} unreadable: {e}; rebuild IDF v5.5.4 examples/system/ulp/ulp_fsm/ulp_adc for esp32", p.display()))
}

#[test]
#[ignore = "needs a build of IDF v5.5.4 examples/system/ulp/ulp_fsm/ulp_adc for esp32: set ULP_ADC_BUILD to its build directory (and ESP32SIM_ROM_DIR to the classic ROM dir)"]
fn external_ulp_adc_boot_wakes_from_deep_sleep() {
    let dir = PathBuf::from(std::env::var_os("ULP_ADC_BUILD").expect("set ULP_ADC_BUILD to the ulp_adc build directory (needs bootloader/bootloader.bin, partition_table/partition-table.bin, ulp_adc_example.bin)"));
    let rom = std::fs::read(esp_soc::rom::require("esp32_rev300_rom.elf")).unwrap();
    let mut m = esp32::machine([0; 6], 4 << 20);
    m.console.capture = true;
    m.load_rom(&rom).unwrap();
    for (off, f) in [
        (0x1000, "bootloader/bootloader.bin"),
        (0x8000, "partition_table/partition-table.bin"),
        (0x10000, "ulp_adc_example.bin"),
    ] {
        m.write_flash(off, &need(&dir, f)).unwrap();
    }
    m.boot_rom();

    // RTC slow-memory markers (ulp_adc ulp_main.sym: sample_counter
    // +0x78, last_result +0x7c; probe README §A). HP reads whole words;
    // the guest masks &0xffff itself.
    let marker = |m: &mut esp32::Machine, off: u32| m.bus.read32(0x5000_0000 + off).unwrap_or(0);

    let mut measurements: Vec<u64> = Vec::new();
    let mut text = String::new();
    for chunk in 0..90u64 {
        m.max_cycles = (chunk + 1) * 2 * 240_000_000; // 2 emulated seconds per chunk
        let stop = m.run(1 << 62);
        m.drain_console();
        text = String::from_utf8_lossy(&m.console.uart0).into_owned();
        measurements = text
            .lines()
            .filter_map(|l| l.strip_prefix("ULP did "))
            .filter_map(|l| l.split_whitespace().next())
            .filter_map(|n| n.parse().ok())
            .collect();
        eprintln!(
            "chunk {chunk} stop={stop:?} measurements={measurements:?} \
             sample_counter={:#x} last_result={:#x} state0={:#x}",
            marker(&mut m, 0x78),
            marker(&mut m, 0x7c),
            m.bus.read32(0x3ff4_8018).unwrap_or(0),
        );
        if measurements.len() >= 2 {
            break;
        }
        match stop {
            Stop::SwReset => {
                eprintln!("  wake reset: cause={} sample_counter(low16)={} last_result(low16)={}",
                    m.bus.reset_cause(), marker(&mut m, 0x78) & 0xffff, marker(&mut m, 0x7c) & 0xffff);
                m.reboot();
            }
            Stop::Halted => {} // deep-sleep chunk boundary: keep running
            other => panic!("unexpected stop {other:?}\nconsole tail:\n{}", tail(&text)),
        }
    }
    assert!(
        text.contains("Deep sleep wakeup") && text.contains("was below threshold"),
        "guest never printed the ULP deep-sleep wake path; console tail:\n{}",
        tail(&text)
    );
    // start_ulp_program() zeroes sample_counter on every boot, so each
    // wake prints the count accumulated in that one sleep cycle: the
    // awake first slice (1) plus at least one asleep period restart (2+)
    // en route to the main loop — with the RDY seam broken the count
    // froze at 1 and no wake ever printed.
    assert!(
        measurements.len() >= 2 && measurements.iter().all(|&n| n >= 2),
        "ULP did not count across periods en route to wake: {measurements:?}"
    );
    assert_eq!(marker(&mut m, 0x7c) & 0xffff, 0, "last_result low16 (ADC reads 0 on ch6 here)");
}

fn tail(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(30)..].join("\n")
}
