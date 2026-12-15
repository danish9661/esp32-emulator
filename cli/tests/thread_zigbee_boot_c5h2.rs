//! Real ESP-IDF guest firmware on the C5: the in-tree OpenThread CLI example
//! (`examples/openthread/ot_cli`, IDF v5.5.4) and the Zigbee HA-on-off switch
//! (`examples/zigbee/light_sample/HA_on_off_switch`), built for esp32c5 with
//! `idf.py set-target esp32c5` and booted on `esp32sim-c5` through the mask
//! ROM. Neither image is committed (OT app 1.2 MB, ZB app 0.6 MB; `web/wasm/fw/README.md`
//! keeps images over 1 MB out of this tree), so the project directories come
//! from the environment and all tests are `#[ignore]`d `external_*` per
//! AGENTS.md: CI skips them by name, a plain `cargo test` skips them by
//! ignore, and running one without its input fails naming what it needs.
//! Evidence and exact build commands: `docs/evidence/c5h2-thread-zigbee-boot/`.
//!
//! No seam is needed for the C5 EFUSE revision word any more: the engine seeds
//! RD_MAC_SYS2 (wafer v1.0, blk v0.3, flash 4 MB, pkg 1) natively in
//! `esp32c5/src/periph.rs` `efuse_c5`, so stock images boot without
//! `--efuse-regs` (previously the C6-layout seeding left the word zero and the
//! `CONFIG_ESP32C5_REV_MIN_100` bootloader check rejected them — evidence
//! divergence 4). The ROM lookup must still resolve `esp32c5_rev0_rom.elf` to
//! the rev100/eco2 content (its veneers are the ones IDF v5.5.4 links against —
//! see `esp32c5/tests/boot_proof.rs`), via `ESP32SIM_ROM_DIR`.
//!
//! The H2 pair boots the same two examples built for esp32h2 on the `esp32sim`
//! binary (`--chip h2`, ROM `esp32h2_rev0_rom.elf`); they were blocked on the
//! missing MODEM_BB mount at block 0xa0 (evidence divergence 3) until the engine
//! mounted it — no seam or workaround is needed on the H2 side.
#[path = "../../tests/common.rs"]
mod common;
use common::*;
use std::path::{Path, PathBuf};

const BIN_C5: &str = env!("CARGO_BIN_EXE_esp32sim-c5");
const BIN_H2: &str = env!("CARGO_BIN_EXE_esp32sim");

fn project_build(var: &str, what: &str) -> PathBuf {
    let dir = std::env::var(var)
        .unwrap_or_else(|_| panic!("{var}=/path/to/{what} (IDF v5.5.4, built for esp32c5) is required for this test"));
    PathBuf::from(dir).join("build")
}

fn h2_run(build: &Path, app: &str, extra: &[&str]) -> Run {
    let rom = rom("esp32h2_rev0");
    let mut args: Vec<String> = [
        "--chip".to_string(), "h2".into(),
        "--rom".to_string(), rom.to_str().unwrap().to_string(), "--boot".into(), "rom".into(),
        "--flash-mb".into(), "4".into(), "--no-dump".into(),
        "--bootloader".into(), build.join("bootloader/bootloader.bin").to_str().unwrap().to_string(),
        "--ptable".into(), build.join("partition_table/partition-table.bin").to_str().unwrap().to_string(),
        "--app".into(), build.join(format!("{app}.bin")).to_str().unwrap().to_string(),
        "--elf".into(), build.join(format!("{app}.elf")).to_str().unwrap().to_string(),
        "--console".into(), "uart0".into(),
    ].to_vec();
    args.extend(extra.iter().map(|s| s.to_string()));
    run(BIN_H2, &args.iter().map(|s| s.as_str()).collect::<Vec<_>>())
}

fn c5_run(build: &Path, app: &str, extra: &[&str]) -> Run {
    let rom = rom("esp32c5_rev0");
    let mut args: Vec<String> = [
        "--rom".to_string(), rom.to_str().unwrap().to_string(), "--boot".into(), "rom".into(),
        "--flash-mb".into(), "4".into(), "--no-dump".into(),
        "--bootloader".into(), build.join("bootloader/bootloader.bin").to_str().unwrap().to_string(),
        "--ptable".into(), build.join("partition_table/partition-table.bin").to_str().unwrap().to_string(),
        "--app".into(), build.join(format!("{app}.bin")).to_str().unwrap().to_string(),
        "--elf".into(), build.join(format!("{app}.elf")).to_str().unwrap().to_string(),
        "--console".into(), "uart0".into(),
    ].to_vec();
    args.extend(extra.iter().map(|s| s.to_string()));
    run(BIN_C5, &args.iter().map(|s| s.as_str()).collect::<Vec<_>>())
}

/// `ot_cli` answers on its ESP console: the prompt appears, and `ot state`,
/// `ot dataset active` and `ot version` each answer (state `disabled` and
/// dataset `NotFound` are the correct answers before the network is started).
#[test]
#[ignore = "needs ESP32SIM_C5_OT_CLI_DIR=<IDF v5.5.4 examples/openthread/ot_cli build for esp32c5> and the ESP32-C5 rev100-content ROM ELF as esp32c5_rev0_rom.elf (ESP32SIM_ROM_DIR)"]
fn external_c5_thread_ot_cli_answers() {
    let b = project_build("ESP32SIM_C5_OT_CLI_DIR", "examples/openthread/ot_cli");
    let r = c5_run(&b, "esp_ot_cli", &[
        "--max-seconds", "15",
        "--inject-on", "Returned from app_main", "--inject", "ot state\n",
        "--inject-on", "esp32c5>", "--inject", "ot dataset active\n",
        "--inject-on", "esp32c5>", "--inject", "ot version\n",
    ]);
    let out = r.stdout.replace('\r', "");
    assert!(out.contains("esp32c5>"), "no ESP console prompt:\n{out}");
    assert!(out.contains("ot state\ndisabled"), "ot state did not answer disabled:\n{out}");
    assert!(out.contains("Error 23: NotFound"), "ot dataset active did not answer NotFound:\n{out}");
    assert!(out.contains("openthread-esp32/"), "ot version did not answer:\n{out}");
    assert!(!out.contains("Guru Meditation"), "the app panicked:\n{out}");
}

/// A single `ot_cli` node forms its own Thread partition: dataset init/commit,
/// `ifconfig up`, `thread start`, then `ot state` answers `leader` twice.
#[test]
#[ignore = "needs ESP32SIM_C5_OT_CLI_DIR=<IDF v5.5.4 examples/openthread/ot_cli build for esp32c5> and the ESP32-C5 rev100-content ROM ELF as esp32c5_rev0_rom.elf (ESP32SIM_ROM_DIR)"]
fn external_c5_thread_ot_cli_forms_partition() {
    let b = project_build("ESP32SIM_C5_OT_CLI_DIR", "examples/openthread/ot_cli");
    let script = tmp("c5-ot-form-script.txt");
    std::fs::write(&script, "2 uart0 ot dataset init new\n3 uart0 ot dataset commit active\n4 uart0 ot ifconfig up\n5 uart0 ot thread start\n15 uart0 ot state\n25 uart0 ot state\n").unwrap();
    let r = c5_run(&b, "esp_ot_cli", &["--max-seconds", "35", "--script", script.to_str().unwrap()]);
    let out = r.stdout.replace('\r', "");
    assert!(out.contains("Role detached -> leader"), "no leader role:\n{out}");
    assert_eq!(out.matches("leader\nDone").count(), 2, "ot state did not answer leader twice:\n{out}");
    assert!(!out.contains("Guru Meditation"), "the app panicked:\n{out}");
}

/// The Zigbee coordinator example initialises ZBOSS and forms its network on
/// its own, with no boot loop.
#[test]
#[ignore = "needs ESP32SIM_C5_ZB_SWITCH_DIR=<IDF v5.5.4 examples/zigbee/light_sample/HA_on_off_switch build for esp32c5> and the ESP32-C5 rev100-content ROM ELF as esp32c5_rev0_rom.elf (ESP32SIM_ROM_DIR)"]
fn external_c5_zigbee_switch_boots() {
    let b = project_build("ESP32SIM_C5_ZB_SWITCH_DIR", "examples/zigbee/light_sample/HA_on_off_switch");
    let r = c5_run(&b, "light_switch", &["--max-seconds", "20"]);
    let out = r.stdout.replace('\r', "");
    assert_eq!(out.matches("rst:0x1 (POWERON)").count(), 1, "boot loop:\n{out}");
    assert!(out.contains("Initialize Zigbee stack"), "ZBOSS init never ran:\n{out}");
    assert!(out.contains("Formed network successfully"), "the coordinator did not form a network:\n{out}");
    assert!(out.contains("Network steering started"), "network steering never started:\n{out}");
    assert!(!out.contains("Guru Meditation"), "the app panicked:\n{out}");
}

/// The H2 `ot_cli` answers on its ESP console once MODEM_BB (block 0xa0) is mounted:
/// the prompt appears and `ot state` / `ot dataset active` / `ot version` each answer.
#[test]
#[ignore = "needs ESP32SIM_H2_OT_CLI_DIR=<IDF v5.5.4 examples/openthread/ot_cli build for esp32h2> and the ESP32-H2 rev0 ROM ELF (ESP32SIM_ROM_DIR)"]
fn external_h2_thread_ot_cli_answers() {
    let b = project_build("ESP32SIM_H2_OT_CLI_DIR", "examples/openthread/ot_cli");
    let r = h2_run(&b, "esp_ot_cli", &[
        "--max-seconds", "15",
        "--inject-on", "Returned from app_main", "--inject", "ot state\n",
        "--inject-on", "esp32h2>", "--inject", "ot dataset active\n",
        "--inject-on", "esp32h2>", "--inject", "ot version\n",
    ]);
    let out = r.stdout.replace('\r', "");
    assert!(out.contains("esp32h2>"), "no ESP console prompt:\n{out}");
    assert!(out.contains("ot state\ndisabled"), "ot state did not answer disabled:\n{out}");
    assert!(out.contains("Error 23: NotFound"), "ot dataset active did not answer NotFound:\n{out}");
    assert!(out.contains("openthread-esp32/"), "ot version did not answer:\n{out}");
    assert!(!out.contains("Guru Meditation"), "the app panicked:\n{out}");
}

/// The H2 Zigbee coordinator example initialises ZBOSS and forms its network on its
/// own, with no boot loop and no `pwdet_tone_start` spin.
#[test]
#[ignore = "needs ESP32SIM_H2_ZB_SWITCH_DIR=<IDF v5.5.4 examples/zigbee/light_sample/HA_on_off_switch build for esp32h2> and the ESP32-H2 rev0 ROM ELF (ESP32SIM_ROM_DIR)"]
fn external_h2_zigbee_switch_boots() {
    let b = project_build("ESP32SIM_H2_ZB_SWITCH_DIR", "examples/zigbee/light_sample/HA_on_off_switch");
    let r = h2_run(&b, "light_switch", &["--max-seconds", "20"]);
    let out = r.stdout.replace('\r', "");
    assert_eq!(out.matches("rst:0x1 (POWERON)").count(), 1, "boot loop:\n{out}");
    assert!(out.contains("Initialize Zigbee stack"), "ZBOSS init never ran:\n{out}");
    assert!(out.contains("Formed network successfully"), "the coordinator did not form a network:\n{out}");
    assert!(out.contains("Network steering started"), "network steering never started:\n{out}");
    assert!(!out.contains("Guru Meditation"), "the app panicked:\n{out}");
}
