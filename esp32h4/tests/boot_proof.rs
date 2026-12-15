//! H4 boot-sequence proof without a mask ROM (none exists — see below).
//! Hermetic, register-level: SocBus construction at the H4 memory map, the
//! ROM-stack boot-core entry, the H4 EFUSE base, the renumbered interrupt
//! matrix, the 512-entry fixed-64K MMU, PCR readbacks at the H4 offsets,
//! then a hand-encoded program loaded at SRAM_LOW that writes `H4\n` to
//! UART0 and spins — the same synthetic-program pattern as
//! `esp32h2/tests/boot_proof.rs`.
//!
//! The mask-ROM stage is **Deferred**: no genuine `esp32h4` ROM ELF exists
//! in the local `~/.espressif/tools/esp-rom-elfs/20241011/` nor in upstream
//! `espressif/esp-rom-elfs` release `20260528` (tarball listing checked
//! 2026-12-15, 17 elfs, zero `*h4*`; see H4-DELTA.md "Boot proof"). The
//! ignored `external_*` test below names the missing input per AGENTS.md
//! and will become a real banner boot proof (banner quoted verbatim) if an
//! H4 ROM ever ships. No banner string is asserted here — none is known.

use emu_core::Bus as _;
use esp32h4::bus::{FLASH_LOW, SRAM_LOW};
use esp32h4::periph::src;

fn lui(rd: u32, imm20: u32) -> u32 { ((imm20 & 0xFFFFF) << 12) | (rd << 7) | 0x37 }
fn addi(rd: u32, rs1: u32, imm: i32) -> u32 { (((imm as u32) & 0xFFF) << 20) | (rs1 << 15) | (rd << 7) | 0x13 }
fn sb(rs2: u32, rs1: u32, off: i32) -> u32 {
    ((((off as u32) >> 5) & 0x7F) << 25) | (rs2 << 20) | (rs1 << 15) | (((off as u32) & 0x1F) << 7) | 0x23
}
fn jal0() -> u32 { 0x0000_006f }

const A0: u32 = 10;
const A1: u32 = 11;
const EFUSE_BASE: u32 = 0x600B_1800; // IDF v5.5.4 soc/esp32h4/register/soc/reg_base.h:64
const INTMTX: u32 = 0x6009_A000; // INTMTX0, reg_base.h:50
const PCR: u32 = 0x6009_4000; // reg_base.h:47
const SPI0: u32 = 0x6009_8000; // SPIMEM0, reg_base.h:48
const GPIO_STRAP: u32 = 0x6009_3000; // DR_REG_GPIO_BASE + 0x0 (gpio_reg.h:17)

#[test]
fn boot_sequence_registers_and_uart0_output() {
    let mac = [0x10, 0x20, 0x30, 0x40, 0x50, 0x60];
    let mut m = esp32h4::machine(mac, 4 << 20);

    // SocBus construction at the H4 map (soc.h:141-160 in IDF v5.5.4).
    assert_eq!(m.bus.sram.len(), 0x4086_0000 - 0x4081_0000, "320 KB HP SRAM");
    assert_eq!(m.bus.rom.len(), 0x4005_0000 - 0x4000_0000, "320 KB mask ROM window");
    assert_eq!(m.bus.lp_sram.len(), 0x4000, "16 KB LP SRAM");
    assert_eq!(m.bus.flash.len(), 4 << 20);
    assert_eq!(m.cores.len(), 2, "SOC_CPU_CORES_NUM 2 (soc_caps.h:148): hart1 exists, held");

    // EFUSE reads back through the H4 base, MAC in words 0x44/0x48 (cloned
    // seeding layout — Deferred field audit, H4-DELTA.md).
    assert_eq!(m.bus.read32(EFUSE_BASE + 0x44).unwrap(), 0x3040_5060);
    assert_eq!(m.bus.read32(EFUSE_BASE + 0x48).unwrap() & 0xffff, (0x10 << 8) | 0x20);

    // Boot-mode strap (cloned C5 model: strap pads/decode are Deferred — no
    // H4 ROM exists to read them; GPIO_STRAP_REG at GPIO+0x0 is sourced,
    // gpio_reg.h:17). Unbonded pads latch bits 1..5 high in this model.
    assert_eq!(m.bus.read32(GPIO_STRAP).unwrap(), 0x3e, "cloned strap default word");
    assert_eq!(esp32h4::periph::decode_boot_mode(0x3e), esp32h4::periph::BootMode::SpiFlash);
    <esp32h4::bus::SocBus as esp_soc::SocBus>::set_strap(&mut m.bus, 0x00);
    assert_eq!(m.bus.read32(GPIO_STRAP).unwrap(), 0x00, "host strap seam drives the same pads");

    // Interrupt matrix at H4 numbering: UART0 is source 47, KM (89) is the last
    // map register at +0x164, status starts at +0x168 (interrupts.h:66,108;
    // interrupt_matrix_reg.h:1726).
    assert_eq!(src::UART0, 47);
    assert_eq!(src::KM, 89);
    assert_eq!(src::COUNT, 90);
    m.bus.write32(INTMTX + 47 * 4, 5).unwrap();
    assert_eq!(m.bus.read32(INTMTX + 47 * 4).unwrap(), 5);
    m.bus.write32(INTMTX + 89 * 4, 7).unwrap();
    assert_eq!(m.bus.read32(INTMTX + 89 * 4).unwrap(), 7);
    assert_eq!(m.bus.read32(INTMTX + 0x168).unwrap(), 0);

    // MMU: 512 entries, fixed 64 KB pages, valid = bit 10 (ext_mem_defs.h:45-46,64).
    // Entry 511 must be reachable at the top of the 32 MB window.
    m.bus.write_flash(2 << 16, &0xdead_beefu32.to_le_bytes()).unwrap();
    m.bus.write32(SPI0 + 0x380, 511).unwrap(); // MMU_ITEM_INDEX
    m.bus.write32(SPI0 + 0x37c, (1 << 10) | 2).unwrap(); // MMU_ITEM_CONTENT: valid | page 2
    assert_eq!(m.bus.read32(FLASH_LOW + 511 * 0x10000).unwrap(), 0xdead_beef);

    // PCR readbacks at the H4 offsets (pcr_reg.h): SYSCLK_CONF +0x114 XTAL 32 /
    // HS_DIV 2, CPU_WAITI_CONF +0x118 both cores' FORCE_ON, FREQ_QUERY_0 +0x128
    // PLL 96/FOSC 8 header defaults, PLL_DIV_CLK_EN +0x12c seeded 0x3f, DATE.
    assert_eq!(m.bus.read32(PCR + 0x114).unwrap() >> 24, 32, "CLK_XTAL_FREQ = 32 (32 MHz XTAL)");
    assert_eq!((m.bus.read32(PCR + 0x114).unwrap() >> 8) & 0xff, 2, "HS_DIV_NUM default 2");
    assert_eq!(m.bus.read32(PCR + 0x118).unwrap() & 0x18, 0x18, "CPU0/1 WAIT_MODE_FORCE_ON defaults");
    assert_eq!(m.bus.read32(PCR + 0x128).unwrap(), 96 << 8 | 8, "PLL 96 MHz, FOSC 8 (header defaults)");
    assert_eq!(m.bus.read32(PCR + 0x12c).unwrap() & 0x3f, 0x3f, "PLL_DIV_CLK_EN bits 0..5 default 1");
    assert_eq!(m.bus.read32(PCR + 0xffc).unwrap(), 37823024, "PCR_DATE default");
    // PCR_BUS_CLK_UPDATE (+0x148, bit 0 R/W/WTC, pcr_reg.h:2385-2386): written 1
    // applies pending clock writes and hardware clears it (H2 stall class).
    m.bus.write32(PCR + 0x148, 1).unwrap();
    assert_eq!(m.bus.read32(PCR + 0x148).unwrap() & 1, 0, "PCR_BUS_CLOCK_UPDATE self-clears on write");

    // Boot entry: core 0 starts at the entry with the H4 ROM stack
    // (SOC_ROM_STACK_START 0x4085d350, soc.h:197). UART0 is at 0x6001_2000.
    let program: Vec<u32> = vec![
        lui(A0, 0x60012),
        addi(A1, 0, b'H' as i32), sb(A1, A0, 0),
        addi(A1, 0, b'4' as i32), sb(A1, A0, 0),
        addi(A1, 0, b'\n' as i32), sb(A1, A0, 0),
        jal0(),
    ];
    let bytes: Vec<u8> = program.into_iter().flat_map(u32::to_le_bytes).collect();
    m.bus.load_bytes(SRAM_LOW, &bytes).unwrap();
    <esp32h4::H4 as esp_soc::Soc>::boot_core(&mut m.cores[0], SRAM_LOW);
    assert_eq!(m.cores[0].pc, SRAM_LOW);
    assert_eq!(m.cores[0].x[2], 0x4085_D350, "SOC_ROM_STACK_START");
    assert_ne!(m.cores[1].pc, SRAM_LOW, "hart1 is not booted (held-in-reset Deferred row)");

    m.console.capture = true;
    m.console.mask = 2; // UART0
    let _ = m.run(1_000);
    assert_eq!(&m.console.uart0[..], b"H4\n", "UART0 console stream");
}

/// The shared ROM loader skips PT_LOADs with p_vaddr == 0 (the C5/S31-class
/// `.eh_frame` segment shape); a synthetic ELF32 exercises it hermetically
/// so the skip cannot regress while no real H4 ROM exists to load.
#[test]
fn rom_loader_skips_vaddr_zero_pt_load() {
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
    let mut m = esp32h4::machine([0x10, 0x20, 0x30, 0x40, 0x50, 0x60], 4 << 20);
    m.load_rom(&d).expect("vaddr-0 PT_LOAD must not reject the ROM ELF");
    assert_eq!(m.bus.read32(0x4000_0000).unwrap(), 0xefbe_adde, "real segment loaded");
    assert!(m.bus.read32(0).is_err(), "vaddr-0 segment was not loaded at address 0");
    // An ELF whose only LOAD sits at vaddr 0 also loads (to nothing), without error.
    d[44..46].copy_from_slice(&1u16.to_le_bytes());
    let mut m = esp32h4::machine([0x10, 0x20, 0x30, 0x40, 0x50, 0x60], 4 << 20);
    m.load_rom(&d).expect("zero-segment ROM ELF loads");
}

/// Deferred until a genuine H4 mask ROM ships (none in esp-rom-elfs releases
/// through 20260528 — see module doc). When one exists, replace the run
/// assertion with the verbatim banner line, captured from that ELF.
#[test]
#[ignore = "needs esp32h4_rev0_rom.elf (none exists upstream as of esp-rom-elfs 20260528; ESP32SIM_ROM_DIR or ~/.espressif/tools/esp-rom-elfs/*/ once shipped)"]
fn external_h4_mask_rom_boots_to_serial() {
    let rom_path = esp_soc::rom::require("esp32h4_rev0_rom.elf");
    let rom = std::fs::read(&rom_path)
        .unwrap_or_else(|e| panic!("readable esp32h4_rev0_rom.elf at {rom_path:?}: {e}"));
    let mut m = esp32h4::machine([0x10, 0x20, 0x30, 0x40, 0x50, 0x60], 4 << 20);
    m.console.capture = true;
    m.console.mask = 2; // UART0
    m.load_rom(&rom).expect("shared loader accepts esp32h4_rev0_rom.elf");
    m.add_symbols(&rom).expect("rom symbols");
    m.boot_rom();
    m.max_cycles = 96_000_000; // 1 emulated second at 96 MHz
    let stop = m.run(u64::MAX);
    let console = String::from_utf8_lossy(&m.console.all).into_owned();
    assert!(
        console.contains("ESP-ROM"),
        "mask ROM banner never reached UART0 (stop={stop:?} pc={:#x}):\n{console}",
        m.cores[0].pc
    );
}
