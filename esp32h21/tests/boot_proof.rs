//! H21 boot-sequence proof without a mask ROM or firmware image. Hermetic,
//! register-level: SocBus construction at the H21 memory map, the ROM-stack boot
//! core entry, the moved EFUSE base (`0x600B4000`), the interrupt matrix, the
//! 256-entry MMU, the H21 PCR/cache readbacks, then a hand-encoded program loaded
//! at SRAM_LOW that writes `H21\n` to UART0 and spins — the same
//! synthetic-program pattern as `esp32c5/tests/boot_proof.rs`.
//!
//! The mask-ROM stage is **Deferred**: no `esp32h21` ROM ELF exists upstream
//! (esp-rom-elfs 20260528/20260313 listings, 2026-12-15 — see H21-DELTA.md).
//! The `external_*` tests below look it up (ESP32SIM_ROM_DIR or
//! ~/.espressif/tools/esp-rom-elfs/*/) and fail naming that need; no banner is
//! quoted because none was observed.

use emu_core::Bus as _;
use esp32h21::bus::{FLASH_LOW, SRAM_LOW};
use esp32h21::periph::src;

fn lui(rd: u32, imm20: u32) -> u32 { ((imm20 & 0xFFFFF) << 12) | (rd << 7) | 0x37 }
fn addi(rd: u32, rs1: u32, imm: i32) -> u32 { (((imm as u32) & 0xFFF) << 20) | (rs1 << 15) | (rd << 7) | 0x13 }
fn sb(rs2: u32, rs1: u32, off: i32) -> u32 {
    ((((off as u32) >> 5) & 0x7F) << 25) | (rs2 << 20) | (rs1 << 15) | (((off as u32) & 0x1F) << 7) | 0x23
}
fn jal0() -> u32 { 0x0000_006f }

const A0: u32 = 10;
const A1: u32 = 11;
const EFUSE_BASE: u32 = 0x600B_4000; // IDF v5.5.4 soc/esp32h21/register/soc/reg_base.h:58 (H2: 0x600B0800)
const INTMTX: u32 = 0x6001_0000;
const PCR: u32 = 0x6009_6000;
const CACHE: u32 = 0x600C_8000;
const SPI0: u32 = 0x6000_2000;

#[test]
fn boot_sequence_registers_and_uart0_output() {
    let mac = [0x10, 0x20, 0x30, 0x40, 0x50, 0x60];
    let mut m = esp32h21::machine(mac, 4 << 20);

    // SocBus construction at the H21 map (soc.h:150-167 in IDF v5.5.4; identical values to H2).
    assert_eq!(m.bus.sram.len(), 0x4085_0000 - 0x4080_0000, "320 KB HP SRAM");
    assert_eq!(m.bus.rom.len(), 0x4002_0000 - 0x4000_0000, "128 KB mask ROM window");
    assert_eq!(m.bus.lp_sram.len(), 0x1000, "4 KB LP SRAM");
    assert_eq!(m.bus.flash.len(), 4 << 20);

    // EFUSE reads back through the moved H21 base, MAC in words 0x44/0x48.
    assert_eq!(m.bus.read32(EFUSE_BASE + 0x44).unwrap(), 0x3040_5060);
    assert_eq!(m.bus.read32(EFUSE_BASE + 0x48).unwrap() & 0xffff, (0x10 << 8) | 0x20);

    // Interrupt matrix at H21 numbering (identical values to H2): UART0 is source 33,
    // ECDSA (64) is the last map register at +0x100, status starts at +0x104
    // (interrupts.h:52,83; interrupt_matrix_reg.h:784,796).
    assert_eq!(src::UART0, 33);
    assert_eq!(src::ECDSA, 64);
    assert_eq!(src::COUNT, 65);
    m.bus.write32(INTMTX + 33 * 4, 5).unwrap();
    assert_eq!(m.bus.read32(INTMTX + 33 * 4).unwrap(), 5);
    m.bus.write32(INTMTX + 64 * 4, 7).unwrap();
    assert_eq!(m.bus.read32(INTMTX + 64 * 4).unwrap(), 7);
    assert_eq!(m.bus.read32(INTMTX + 0x104).unwrap(), 0);

    // MMU: 256 entries, valid = bit 9 (ext_mem_defs.h:43,61). Entry 255 must be
    // reachable at the top of the 16 MB window.
    m.bus.write_flash(2 << 16, &0xdead_beefu32.to_le_bytes()).unwrap();
    m.bus.write32(SPI0 + 0x380, 255).unwrap(); // MMU_ITEM_INDEX
    m.bus.write32(SPI0 + 0x37c, (1 << 9) | 2).unwrap(); // MMU_ITEM_CONTENT: valid | page 2
    assert_eq!(m.bus.read32(FLASH_LOW + 255 * 0x10000).unwrap(), 0xdead_beef);

    // PCR readbacks at the H21 offsets (pcr_reg.h:1837,1869,1946,2192): XTAL 32 MHz in
    // SYSCLK_CONF, PLL 96/FOSC 8 in SYSCLK_FREQ_QUERY_0, CPU_WAIT_MODE_FORCE_ON (bit 3,
    // the only CPU_WAITI_CONF field on H21), UART0_READY set; CACHE DATE at H21 default.
    assert_eq!(m.bus.read32(PCR + 0x10c).unwrap() >> 24, 32, "CLK_XTAL_FREQ = 32 (32 MHz XTAL)");
    assert_eq!(m.bus.read32(PCR + 0x120).unwrap(), 96 << 8 | 8, "PLL 96 MHz, FOSC 8 MHz");
    assert_ne!(m.bus.read32(PCR).unwrap() & 4, 0, "PCR_UART0_READY (bit 2) reads 1");
    assert_ne!(m.bus.read32(PCR + 0x110).unwrap() & 0x8, 0, "CPU_WAIT_MODE_FORCE_ON (bit 3, pcr_reg.h:1872) reads 1");
    assert_eq!(m.bus.read32(CACHE + 0x3fc).unwrap(), 37782016, "CACHE DATE (cache_reg.h:1318)");
    // PCR_BUS_CLK_UPDATE (+0x148, bit 0 R/W/WTC, pcr_reg.h:2189-2192): clk_ll_bus_update
    // writes 1 and polls until 0; a stored 1 stalls the 2nd-stage bootloader in its
    // CPU-clock switch (the H2 regression this guards, 2026-12-14).
    m.bus.write32(PCR + 0x148, 1).unwrap();
    assert_eq!(m.bus.read32(PCR + 0x148).unwrap() & 1, 0, "PCR_BUS_CLOCK_UPDATE self-clears on write");

    // Boot entry: the core starts at the entry with the H21 ROM stack (soc.h:205).
    let program: Vec<u32> = vec![
        lui(A0, 0x60000),
        addi(A1, 0, b'H' as i32), sb(A1, A0, 0),
        addi(A1, 0, b'2' as i32), sb(A1, A0, 0),
        addi(A1, 0, b'1' as i32), sb(A1, A0, 0),
        addi(A1, 0, b'\n' as i32), sb(A1, A0, 0),
        jal0(),
    ];
    let bytes: Vec<u8> = program.into_iter().flat_map(u32::to_le_bytes).collect();
    m.bus.load_bytes(SRAM_LOW, &bytes).unwrap();
    <esp32h21::H21 as esp_soc::Soc>::boot_core(&mut m.cores[0], SRAM_LOW);
    assert_eq!(m.cores[0].pc, SRAM_LOW);
    assert_eq!(m.cores[0].x[2], 0x4084_F380, "SOC_ROM_STACK_START");

    m.console.capture = true;
    m.console.mask = 2; // UART0
    let _ = m.run(1_000);
    assert_eq!(&m.console.uart0[..], b"H21\n", "UART0 console stream");
}

#[test]
#[ignore = "needs esp32h21_rev0_rom.elf (ESP32SIM_ROM_DIR or ~/.espressif/tools/esp-rom-elfs/*/); none exists upstream yet (H21-DELTA.md)"]
fn external_h21_mask_rom_boots_to_serial() {
    let rom_path = esp_soc::rom::require("esp32h21_rev0_rom.elf");
    let rom = std::fs::read(&rom_path)
        .unwrap_or_else(|e| panic!("readable esp32h21_rev0_rom.elf at {rom_path:?}: {e}"));
    let mut m = esp32h21::machine([0x10, 0x20, 0x30, 0x40, 0x50, 0x60], 4 << 20);
    m.console.capture = true;
    m.console.mask = 2; // UART0
    m.load_rom(&rom).expect("shared loader accepts esp32h21_rev0_rom.elf");
    m.add_symbols(&rom).expect("rom symbols");
    m.boot_rom();
    m.max_cycles = 96_000_000; // 1 emulated second at 96 MHz
    let stop = m.run(u64::MAX);
    let console = String::from_utf8_lossy(&m.console.all).into_owned();
    assert!(
        console.contains("ESP-ROM:"),   // no H21 banner was ever observed (no ELF upstream); record the exact rev banner when one ships
        "mask ROM banner never reached UART0 (stop={stop:?} pc={:#x}):\n{console}",
        m.cores[0].pc
    );
}

/// ROM -> bootloader -> app: needs an H21 ROM ELF (none exists upstream yet —
/// Deferred, see H21-DELTA.md) plus a merged H21 flash image in
/// `ESP32SIM_H21_MERGED_BIN` (bootloader@0x0, ptable@0x8000, app@0x10000)
/// from a sketch whose `setup()` prints `H21_HELLO_START` on Serial.
#[test]
#[ignore = "needs esp32h21_rev0_rom.elf (none upstream yet) and a merged H21 flash image in ESP32SIM_H21_MERGED_BIN (hello sketch printing H21_HELLO_START)"]
fn external_h21_rom_to_app_boots_to_serial() {
    let merged_path = std::env::var("ESP32SIM_H21_MERGED_BIN")
        .unwrap_or_else(|_| panic!("needs a merged H21 flash image: set ESP32SIM_H21_MERGED_BIN"));
    let merged = std::fs::read(&merged_path)
        .unwrap_or_else(|e| panic!("readable merged flash at {merged_path:?}: {e}"));
    let rom_path = esp_soc::rom::require("esp32h21_rev0_rom.elf");
    let rom = std::fs::read(&rom_path)
        .unwrap_or_else(|e| panic!("readable esp32h21_rev0_rom.elf at {rom_path:?}: {e}"));
    let mut m = esp32h21::machine([0x10, 0x20, 0x30, 0x40, 0x50, 0x60], 4 << 20);
    m.console.capture = true;
    m.console.mask = 2; // UART0
    m.write_flash(0, &merged).expect("merged flash image");
    m.load_rom(&rom).expect("shared loader accepts esp32h21_rev0_rom.elf");
    m.add_symbols(&rom).expect("rom symbols");
    m.boot_rom();
    m.max_cycles = 1_200_000_000;
    let stop = m.run(u64::MAX);
    let console = String::from_utf8_lossy(&m.console.all).into_owned();
    assert!(
        console.contains("SPI_FAST_FLASH_BOOT"),
        "ROM never selected SPI flash boot (stop={stop:?} pc={:#x}):\n{console}",
        m.cores[0].pc
    );
    assert!(
        console.contains("H21_HELLO_START"),
        "app banner never reached UART0 (stop={stop:?} pc={:#x}):\n{console}",
        m.cores[0].pc
    );
}
