//! `--log-file FILE`: emulator diagnostics (`[emu]` lines) append to FILE
//! instead of stderr, while the firmware console stays on stdout (upstream
//! esp-emu CLI semantics, `docs/guides/CLI.md`). Needs the atech fixture
//! under `web/wasm/fw/public` and an esp32s3 ROM ELF — hence `external_`.

fn rom_elf() -> std::path::PathBuf {
    if let Ok(dir) = std::env::var("ESP32SIM_ROM_DIR") {
        let p = std::path::PathBuf::from(dir).join("esp32s3_rev0_rom.elf");
        if p.exists() {
            return p;
        }
    }
    let home = std::env::var("HOME").expect("HOME for the ROM lookup");
    let base = std::path::PathBuf::from(home).join(".espressif/tools/esp-rom-elfs");
    let mut found: Vec<std::path::PathBuf> = Vec::new(); // newest version dir last after sort
    if let Ok(entries) = std::fs::read_dir(&base) {
        for e in entries.flatten() {
            let p = e.path().join("esp32s3_rev0_rom.elf");
            if p.exists() {
                found.push(p);
            }
        }
    }
    found.sort();
    found.pop().expect("an esp32s3_rev0_rom.elf under $ESP32SIM_ROM_DIR or ~/.espressif/tools/esp-rom-elfs/*/")
}

#[test]
#[ignore = "needs an esp32s3 ROM ELF (ESP32SIM_ROM_DIR or ~/.espressif/tools/esp-rom-elfs) and the web/wasm/fw/public atech fixture"]
fn external_log_file_redirects_diagnostics_from_stderr() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let fw = root.join("web/wasm/fw/public");
    let rom = rom_elf();
    let scratch = root.join(".tmp-vitest/cli-log-test");
    std::fs::create_dir_all(&scratch).unwrap();
    let log = scratch.join("emu.log");
    let _ = std::fs::remove_file(&log);
    let at = |name: &str| fw.join(name).to_string_lossy().into_owned();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_esp32sim"))
        .args(["--rom", &rom.to_string_lossy(), "--board", "atech14", "--boot", "rom", "--no-dump", "--console", "none"])
        .args(["--bootloader", &at("atech-bootloader.bin"), "--ptable", &at("atech-ptable.bin"), "--app", &at("atech-firmware.bin")])
        .args(["--log-file", &log.to_string_lossy(), "--max-insns", "5000"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    let logged = std::fs::read_to_string(&log).expect("--log-file creates the file");
    assert!(output.status.success(), "run should complete: {stderr}");
    assert!(!stderr.contains("[emu]"), "diagnostics left stderr: {stderr}");
    assert!(logged.contains("[emu]"), "diagnostics landed in the log file: {logged:?}");
}
