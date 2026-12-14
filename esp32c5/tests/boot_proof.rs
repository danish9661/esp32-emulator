//! C5 boot-sequence proof without a mask ROM or firmware image (none is supplied for
//! the C5 in this tree; see C5-DELTA.md). Hermetic, register-level: SocBus construction
//! at the C5 memory map, the ROM-stack boot core entry, the C5 EFUSE base, the
//! renumbered interrupt matrix and the 512-entry fixed-64K MMU, then a hand-encoded
//! program loaded at SRAM_LOW that writes `C5\n` to UART0 and spins — the same
//! synthetic-program pattern as `irq_read.rs`/`lp_core.rs` in the C6 clone.
//!
//! The ROM-ELF tests below are the real mask-ROM stage: they look up
//! `esp32c5_rev0_rom.elf` (ESP32SIM_ROM_DIR or ~/.espressif/tools/esp-rom-elfs/*/),
//! but the file under that name must hold the **rev100** (eco2) ROM —
//! `esp32c5_rev100_rom.elf` from esp-rom-elfs 20260313/20260528, sha256
//! `49693d745eb4b4e6e6c77be4f5213765d545d8c7a1d9742a8a619bf596c4e27a`: the
//! IDF/Arduino `esp32c5.rom.ld` veneer table (326 assigns, incl.
//! `ets_get_bootloader_offset = 0x40001544`) matches rev100 326/326, while the
//! genuine rev0 ELF leaves the 29 veneers from 0x40001544 zero-filled. The
//! banner test passes with either; ROM-to-app needs rev100. Both are named
//! `external_*` and ignored per AGENTS.md.

use emu_core::Bus as _;
use esp32c5::bus::{FLASH_LOW, SRAM_LOW};
use esp32c5::periph::src;

fn lui(rd: u32, imm20: u32) -> u32 { ((imm20 & 0xFFFFF) << 12) | (rd << 7) | 0x37 }
fn addi(rd: u32, rs1: u32, imm: i32) -> u32 { (((imm as u32) & 0xFFF) << 20) | (rs1 << 15) | (rd << 7) | 0x13 }
fn sb(rs2: u32, rs1: u32, off: i32) -> u32 {
    ((((off as u32) >> 5) & 0x7F) << 25) | (rs2 << 20) | (rs1 << 15) | (((off as u32) & 0x1F) << 7) | 0x23
}
fn jal0() -> u32 { 0x0000_006f }

const A0: u32 = 10;
const A1: u32 = 11;
const EFUSE_BASE: u32 = 0x600B_4800; // IDF v5.5.4 soc/esp32c5/register/soc/reg_base.h:107
const INTMTX: u32 = 0x6001_0000;
const GPIO_STRAP: u32 = 0x6009_1000; // GPIO_STRAP_REG, gpio_reg.h:17 (DR_REG_GPIO_BASE+0)
const SPI0: u32 = 0x6000_2000;

#[test]
fn boot_sequence_registers_and_uart0_output() {
    let mac = [0x10, 0x20, 0x30, 0x40, 0x50, 0x60];
    let mut m = esp32c5::machine(mac, 4 << 20);

    // SocBus construction at the C5 map (soc.h:148-165 in IDF v5.5.4).
    assert_eq!(m.bus.sram.len(), 0x4086_0000 - 0x4080_0000, "384 KB HP SRAM");
    assert_eq!(m.bus.rom.len(), 0x4005_0000 - 0x4000_0000, "320 KB mask ROM window");
    assert_eq!(m.bus.lp_sram.len(), 0x4000, "16 KB LP SRAM");
    assert_eq!(m.bus.flash.len(), 4 << 20);

    // EFUSE reads back through the C5 base (0x600B4800), MAC in words 0x44/0x48.
    assert_eq!(m.bus.read32(EFUSE_BASE + 0x44).unwrap(), 0x3040_5060);
    assert_eq!(m.bus.read32(EFUSE_BASE + 0x48).unwrap() & 0xffff, (0x10 << 8) | 0x20);

    // Boot-mode strap: unbonded pads latch bits 1..5 high (GPIO28 set) — the word
    // the mask ROM reads at GPIO_STRAP_REG to select SPI flash boot
    // (io_mux_reg.h:287 `1XXXX`); the host set_strap seam drives the same pads.
    assert_eq!(m.bus.read32(GPIO_STRAP).unwrap(), 0x3e, "GPIO_STRAPPING default = SPI boot");
    assert_eq!(esp32c5::periph::decode_boot_mode(0x3e), esp32c5::periph::BootMode::SpiFlash);
    <esp32c5::bus::SocBus as esp_soc::SocBus>::set_strap(&mut m.bus, 0x00);
    assert_eq!(m.bus.read32(GPIO_STRAP).unwrap(), 0x00, "USB download strap combo");
    assert_eq!(esp32c5::periph::decode_boot_mode(0x00), esp32c5::periph::BootMode::UsbDownload);

    // Interrupt matrix at C5 numbering: UART0 is source 47, status starts at +0x150,
    // KM map is the last at +0x14c (interrupts.h:65; interrupt_matrix_reg.h:1593,1612).
    assert_eq!(src::UART0, 47);
    assert_eq!(src::COUNT, 84);
    m.bus.write32(INTMTX + 47 * 4, 5).unwrap();
    assert_eq!(m.bus.read32(INTMTX + 47 * 4).unwrap(), 5);
    m.bus.write32(INTMTX + 0x14c, 7).unwrap();
    assert_eq!(m.bus.read32(INTMTX + 0x14c).unwrap(), 7);
    assert_eq!(m.bus.read32(INTMTX + 0x150).unwrap(), 0);

    // MMU: 512 entries, fixed 64 KB pages, valid = bit 10 (ext_mem_defs.h:49-51,68;
    // hal/esp32c5/include/hal/mmu_ll.h:82-97). Entry 511 must be reachable (the C6
    // clone's 256-entry table would alias it to 255).
    m.bus.write_flash(2 << 16, &0xdead_beefu32.to_le_bytes()).unwrap();
    m.bus.write32(SPI0 + 0x380, 511).unwrap(); // MMU_ITEM_INDEX
    m.bus.write32(SPI0 + 0x37c, (1 << 10) | 2).unwrap(); // MMU_ITEM_CONTENT: valid | page 2
    assert_eq!(m.bus.read32(FLASH_LOW + 511 * 0x10000).unwrap(), 0xdead_beef);

    // Boot entry: the core starts at the entry with the C5 ROM stack (soc.h:204).
    let program: Vec<u32> = vec![
        lui(A0, 0x60000),
        addi(A1, 0, b'C' as i32), sb(A1, A0, 0),
        addi(A1, 0, b'5' as i32), sb(A1, A0, 0),
        addi(A1, 0, b'\n' as i32), sb(A1, A0, 0),
        jal0(),
    ];
    let bytes: Vec<u8> = program.into_iter().flat_map(u32::to_le_bytes).collect();
    m.bus.load_bytes(SRAM_LOW, &bytes).unwrap();
    <esp32c5::C5 as esp_soc::Soc>::boot_core(&mut m.cores[0], SRAM_LOW);
    assert_eq!(m.cores[0].pc, SRAM_LOW);
    assert_eq!(m.cores[0].x[2], 0x4085_E5A0, "SOC_ROM_STACK_START");

    m.console.capture = true;
    m.console.mask = 2; // UART0
    let _ = m.run(1_000);
    assert_eq!(&m.console.uart0[..], b"C5\n", "UART0 console stream");
}

#[test]
fn rom_loader_skips_vaddr_zero_pt_load() {
    // Synthetic ELF32 shaped like esp32c5_rev0_rom.elf: a .eh_frame PT_LOAD at
    // p_vaddr=0 (filesz 8) plus one real ROM segment at 0x4000_0000. The shared
    // loader must accept the ELF, load the real segment byte-for-byte and skip
    // the zero segment instead of failing on the unmapped address 0.
    let mut d = vec![0u8; 128];
    d[..6].copy_from_slice(b"\x7fELF\x01\x01");
    d[28..32].copy_from_slice(&52u32.to_le_bytes()); // e_phoff
    d[42..44].copy_from_slice(&32u16.to_le_bytes()); // e_phentsize
    d[44..46].copy_from_slice(&2u16.to_le_bytes()); // e_phnum
    let seg = |d: &mut [u8], base: usize, off: u32, vaddr: u32, paddr: u32, filesz: u32, memsz: u32| {
        for (o, v) in [(0, 1u32), (4, off), (8, vaddr), (12, paddr), (16, filesz), (20, memsz), (24, 5)] {
            d[base + o..base + o + 4].copy_from_slice(&v.to_le_bytes());
        }
    };
    seg(&mut d, 52, 116, 0, 0, 8, 8);
    seg(&mut d, 84, 124, 0x4000_0000, 0x4000_0000, 4, 4);
    d[116..124].copy_from_slice(b"EH_FRAME");
    d[124..128].copy_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
    let mut m = esp32c5::machine([0x10, 0x20, 0x30, 0x40, 0x50, 0x60], 4 << 20);
    m.load_rom(&d).expect("vaddr-0 PT_LOAD must not reject the ROM ELF");
    assert_eq!(m.bus.read32(0x4000_0000).unwrap(), 0xefbe_adde, "real segment loaded");
    assert!(m.bus.read32(0).is_err(), "vaddr-0 segment was not loaded at address 0");
    // An ELF whose only LOAD sits at vaddr 0 also loads (to nothing), without error.
    d[44..46].copy_from_slice(&1u16.to_le_bytes());
    let mut m = esp32c5::machine([0x10, 0x20, 0x30, 0x40, 0x50, 0x60], 4 << 20);
    m.load_rom(&d).expect("zero-segment ROM ELF loads");
}

#[test]
#[ignore = "needs esp32c5_rev0_rom.elf (ESP32SIM_ROM_DIR or ~/.espressif/tools/esp-rom-elfs/*/; for ROM-to-app its content must be the rev100/eco2 ELF, sha256 49693d74...)"]
fn external_c5_mask_rom_boots_to_serial() {
    let rom_path = esp_soc::rom::require("esp32c5_rev0_rom.elf");
    let rom = std::fs::read(&rom_path)
        .unwrap_or_else(|e| panic!("readable esp32c5_rev0_rom.elf at {rom_path:?}: {e}"));
    let mut m = esp32c5::machine([0x10, 0x20, 0x30, 0x40, 0x50, 0x60], 4 << 20);
    m.console.capture = true;
    m.console.mask = 2; // UART0
    // The shared esp_soc loader skips the C5 ROM's vaddr-0 .eh_frame PT_LOAD
    // (Machine::load_rom), so the real ROM ELF loads through the same path every
    // other chip uses — no caller-side segment skip.
    m.load_rom(&rom).expect("shared loader accepts esp32c5_rev0_rom.elf");
    m.add_symbols(&rom).expect("rom symbols");
    m.boot_rom();
    m.max_cycles = 160_000_000;
    let stop = m.run(u64::MAX);
    let console = String::from_utf8_lossy(&m.console.all).into_owned();
    assert!(
        console.contains("ESP-ROM"),
        "mask ROM banner never reached UART0 (stop={stop:?} pc={:#x}):\n{console}",
        m.cores[0].pc
    );
}

#[test]
#[ignore = "needs esp32c5_rev0_rom.elf holding the rev100/eco2 ROM (esp-rom-elfs 20260313+, sha256 49693d74...) AND a merged C5 flash image (ESP32SIM_C5_MERGED_BIN; bootloader@0x2000, ptable@0x8000, app@0x10000 — arduino-cli --fqbn esp32:esp32:esp32c5 merged bin) whose bootloader matches the ROM revision"]
fn external_c5_rom_to_app_boots_to_serial() {
    let merged_path = std::env::var("ESP32SIM_C5_MERGED_BIN")
        .unwrap_or_else(|_| panic!("needs a merged C5 flash image: set ESP32SIM_C5_MERGED_BIN"));
    let merged = std::fs::read(&merged_path)
        .unwrap_or_else(|e| panic!("readable merged flash at {merged_path:?}: {e}"));
    let rom_path = esp_soc::rom::require("esp32c5_rev0_rom.elf");
    let rom = std::fs::read(&rom_path)
        .unwrap_or_else(|e| panic!("readable esp32c5_rev0_rom.elf at {rom_path:?}: {e}"));
    let mut m = esp32c5::machine([0x10, 0x20, 0x30, 0x40, 0x50, 0x60], 4 << 20);
    m.console.capture = true;
    m.console.mask = 2; // UART0
    m.write_flash(0, &merged).expect("merged flash image");
    m.load_rom(&rom).expect("shared loader accepts esp32c5_rev0_rom.elf");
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
        console.contains("BOOT_C5"),
        "app banner never reached UART0 (stop={stop:?} pc={:#x}):\n{console}",
        m.cores[0].pc
    );
}
