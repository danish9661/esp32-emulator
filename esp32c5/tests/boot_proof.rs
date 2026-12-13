//! C5 boot-sequence proof without a mask ROM or firmware image (none is supplied for
//! the C5 in this tree; see C5-DELTA.md). Hermetic, register-level: SocBus construction
//! at the C5 memory map, the ROM-stack boot core entry, the C5 EFUSE base, the
//! renumbered interrupt matrix and the 512-entry fixed-64K MMU, then a hand-encoded
//! program loaded at SRAM_LOW that writes `C5\n` to UART0 and spins — the same
//! synthetic-program pattern as `irq_read.rs`/`lp_core.rs` in the C6 clone.
//!
//! The ROM-ELF test below is the real mask-ROM stage: it needs
//! `esp32c5_rev0_rom.elf` (ESP32SIM_ROM_DIR or ~/.espressif/tools/esp-rom-elfs/*/)
//! and, to get past the ROM's flash probe, a C5 bootloader+app flash image, which
//! does not exist in this tree yet. It is named `external_*` and ignored per AGENTS.md.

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
#[ignore = "needs esp32c5_rev0_rom.elf (ESP32SIM_ROM_DIR or ~/.espressif/tools/esp-rom-elfs/*/) and a C5 bootloader+app flash image (none in this tree)"]
fn external_c5_mask_rom_boots_to_serial() {
    let rom_path = esp_soc::rom::require("esp32c5_rev0_rom.elf");
    let rom = std::fs::read(&rom_path)
        .unwrap_or_else(|e| panic!("readable esp32c5_rev0_rom.elf at {rom_path:?}: {e}"));
    let mut m = esp32c5::machine([0x10, 0x20, 0x30, 0x40, 0x50, 0x60], 4 << 20);
    m.console.capture = true;
    m.console.mask = 2; // UART0
    // The C5 ROM ELF carries a PT_LOAD for .eh_frame at vaddr 0 (unlike the C6 ROM),
    // which the shared esp_soc loader rejects as unmapped. Load the real segments
    // and sections here, skipping that one, then back-fill the RAM initialisers
    // through the ROM data table exactly as `Machine::load_rom` does.
    let e = esp_soc::elf::parse(&rom).expect("parse esp32c5_rev0_rom.elf");
    let mut skipped = 0;
    for s in &e.segments {
        if s.data.is_empty() { continue; }
        if s.vaddr == 0 { skipped += 1; continue; }
        m.bus.load_bytes(s.vaddr, &s.data).expect("rom segment");
        if s.paddr != s.vaddr { let _ = m.bus.load_bytes(s.paddr, &s.data); }
    }
    assert_eq!(skipped, 1, "only the .eh_frame LOAD at vaddr 0 is skipped");
    for s in &e.sections {
        if s.is_bss || s.data.is_empty() { continue; }
        let _ = m.bus.load_bytes(s.addr, &s.data);
    }
    if let (Some(ds), Some(de)) = (e.by_name.get("_data_table_start"), e.by_name.get("_data_table_end")) {
        let (mut t, de) = (*ds, *de);
        while t + 12 <= de {
            let (Ok(d0), Ok(d1), Ok(src)) = (m.bus.read32_unpriced(t), m.bus.read32_unpriced(t + 4), m.bus.read32_unpriced(t + 8)) else { break };
            if d1 > d0 && d1 - d0 < 0x20000 {
                let bytes: Vec<u8> = (d0..d1).map(|a| m.bus.read8_unpriced(a).unwrap_or(0)).collect();
                let _ = m.bus.load_bytes(src, &bytes);
            }
            t += 12;
        }
    }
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
