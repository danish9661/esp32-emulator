//! C61 boot-sequence proof without a mask ROM or firmware image. Hermetic,
//! register-level: SocBus construction at the C61 memory map, the ROM-stack boot
//! core entry, the EFUSE base (moved vs the C6), the renumbered interrupt
//! matrix, the 512-entry MMU, the C61 PCR readbacks, then a hand-encoded
//! program loaded at SRAM_LOW that writes `C61\n` to UART0 and spins — the same
//! synthetic-program pattern as `esp32h2/tests/boot_proof.rs`.
//!
//! The ROM-ELF test below is the real mask-ROM stage: it looks up
//! `esp32c61_rev100_rom.elf` (ESP32SIM_ROM_DIR or ~/.espressif/tools/esp-rom-elfs/*/)
//! and is named `external_*` and ignored per AGENTS.md. The rev100 ELF was
//! fetched from esp-rom-elfs 20260528 on 2026-12-15 (see C61-DELTA.md "Boot
//! proof" for provenance); after the CLIC front-end port it reaches the banner,
//! and with the GPIO_STRAP seeding below it takes SPI_FAST_FLASH_BOOT
//! (asserted verbatim there).

use emu_core::Bus as _;
use esp32c61::bus::{FLASH_LOW, SRAM_LOW};
use esp32c61::periph::src;

fn lui(rd: u32, imm20: u32) -> u32 { ((imm20 & 0xFFFFF) << 12) | (rd << 7) | 0x37 }
fn addi(rd: u32, rs1: u32, imm: i32) -> u32 { (((imm as u32) & 0xFFF) << 20) | (rs1 << 15) | (rd << 7) | 0x13 }
fn sb(rs2: u32, rs1: u32, off: i32) -> u32 {
    ((((off as u32) >> 5) & 0x7F) << 25) | (rs2 << 20) | (rs1 << 15) | (((off as u32) & 0x1F) << 7) | 0x23
}
fn jal0() -> u32 { 0x0000_006f }

const A0: u32 = 10;
const A1: u32 = 11;
const EFUSE_BASE: u32 = 0x600B_4800; // IDF v5.5.4 soc/esp32c61/register/soc/reg_base.h:55 (moved from C6 0x600B0800)
const INTMTX: u32 = 0x6001_0000;
const PCR: u32 = 0x6009_6000;
const SPI0: u32 = 0x6000_2000;

#[test]
fn boot_sequence_registers_and_uart0_output() {
    let mac = [0x10, 0x20, 0x30, 0x40, 0x50, 0x60];
    let mut m = esp32c61::machine(mac, 4 << 20);

    // SocBus construction at the C61 map (soc.h:148-167 in IDF v5.5.4).
    assert_eq!(m.bus.sram.len(), 0x4085_0000 - 0x4080_0000, "320 KB HP SRAM");
    assert_eq!(m.bus.rom.len(), 0x4004_0000 - 0x4000_0000, "256 KB mask ROM window");
    assert_eq!(m.bus.lp_sram.len(), 0x4000, "16 KB LP SRAM window (cloned, deferred — no SOC_RTC_IRAM defines in C61 soc.h)");
    assert_eq!(m.bus.flash.len(), 4 << 20);

    // EFUSE reads back through the moved base, MAC in words 0x44/0x48.
    assert_eq!(m.bus.read32(EFUSE_BASE + 0x44).unwrap(), 0x3040_5060);
    assert_eq!(m.bus.read32(EFUSE_BASE + 0x48).unwrap() & 0xffff, (0x10 << 8) | 0x20);
    // And the old C6 base no longer answers as EFUSE (it is LP_WDT territory now).
    assert_ne!(m.bus.read32(0x600B_0800 + 0x44).unwrap(), 0x3040_5060);

    // Interrupt matrix at C61 numbering: UART0 is source 40, ECDSA (65) is the last
    // map register at +0x104, status starts at +0x108 (interrupts.h:61,85;
    // interrupt_matrix_reg.h:1252,1271).
    assert_eq!(src::UART0, 40);
    assert_eq!(src::ECDSA, 65);
    assert_eq!(src::COUNT, 66);
    m.bus.write32(INTMTX + 40 * 4, 5).unwrap();
    assert_eq!(m.bus.read32(INTMTX + 40 * 4).unwrap(), 5);
    m.bus.write32(INTMTX + 65 * 4, 7).unwrap();
    assert_eq!(m.bus.read32(INTMTX + 65 * 4).unwrap(), 7);
    assert_eq!(m.bus.read32(INTMTX + 0x108).unwrap(), 0);

    // MMU: 512 entries, valid = bit 10 (ext_mem_defs.h:50,68). Entry 511 must be
    // reachable at the top of the 32 MB window.
    m.bus.write_flash(2 << 16, &0xdead_beefu32.to_le_bytes()).unwrap();
    m.bus.write32(SPI0 + 0x380, 511).unwrap(); // MMU_ITEM_INDEX
    m.bus.write32(SPI0 + 0x37c, (1 << 10) | 2).unwrap(); // MMU_ITEM_CONTENT: valid | page 2
    assert_eq!(m.bus.read32(FLASH_LOW + 511 * 0x10000).unwrap(), 0xdead_beef);

    // PCR readbacks at the C61 offsets (pcr_reg.h:1621,1741): XTAL 40 MHz in
    // SYSCLK_CONF, PLL 480/FOSC 20 in SYSCLK_FREQ_QUERY_0.
    assert_eq!(m.bus.read32(PCR + 0xe8).unwrap() >> 24, 40, "CLK_XTAL_FREQ = 40 (40 MHz XTAL)");
    assert_eq!(m.bus.read32(PCR + 0xfc).unwrap(), 480 << 8 | 20, "PLL 480 MHz, FOSC 20 MHz");
    // PCR_BUS_CLK_UPDATE (+0x120, bit 0 R/W/WTC, pcr_reg.h:1998): clk_ll_bus_update
    // writes 1 and polls until 0; a stored 1 stalls the 2nd-stage bootloader in its
    // CPU-clock switch (the H2 ROM-to-app stall class, H2-DELTA.md).
    m.bus.write32(PCR + 0x120, 1).unwrap();
    assert_eq!(m.bus.read32(PCR + 0x120).unwrap() & 1, 0, "PCR_BUS_CLOCK_UPDATE self-clears on write");

    // Boot entry: the core starts at the entry with the C61 ROM stack (soc.h:198).
    let program: Vec<u32> = vec![
        lui(A0, 0x60000),
        addi(A1, 0, b'C' as i32), sb(A1, A0, 0),
        addi(A1, 0, b'6' as i32), sb(A1, A0, 0),
        addi(A1, 0, b'1' as i32), sb(A1, A0, 0),
        addi(A1, 0, b'\n' as i32), sb(A1, A0, 0),
        jal0(),
    ];
    let bytes: Vec<u8> = program.into_iter().flat_map(u32::to_le_bytes).collect();
    m.bus.load_bytes(SRAM_LOW, &bytes).unwrap();
    <esp32c61::C61 as esp_soc::Soc>::boot_core(&mut m.cores[0], SRAM_LOW);
    assert_eq!(m.cores[0].pc, SRAM_LOW);
    assert_eq!(m.cores[0].x[2], 0x4084_EA70, "SOC_ROM_STACK_START");

    m.console.capture = true;
    m.console.mask = 2; // UART0
    let _ = m.run(1_000);
    assert_eq!(&m.console.uart0[..], b"C61\n", "UART0 console stream");
}

/// Default strap seeding (no ROM/firmware): a fresh C61 machine reads
/// GPIO_STRAP_REG (0x6009_1000+0x0, gpio_reg.h:17) as 0xf — boot-select bits
/// 0..3 (MTMS/GPIO3, MTDI/GPIO4, GPIO8, GPIO9) latched high, bit3/GPIO9
/// selecting SPI_FAST_FLASH_BOOT per the rev100 ROM's `main` decode and
/// `soc/boot_mode.h:13,51`. The host `set_strap` seam (CLI `--strap`) drives
/// the same pads, so 0 reads back as USB_BOOT and survives a reboot.
#[test]
fn default_strap_word_selects_spi_fast_flash_boot() {
    use esp32c61::periph::{decode_boot_mode, BootMode, GPIO_STRAP_REG};
    use esp_soc::SocBus as _;
    let mut m = esp32c61::machine([0x10, 0x20, 0x30, 0x40, 0x50, 0x60], 4 << 20);
    assert_eq!(GPIO_STRAP_REG, 0x6009_1000);
    let strap = m.bus.read32(GPIO_STRAP_REG).unwrap();
    assert_eq!(strap, 0x0f, "default GPIO_STRAPPING word at +0x0");
    assert_eq!(decode_boot_mode(strap), BootMode::SpiFlash);
    // Host seam: zeroing the strap pads selects the ROM's USB download path.
    m.bus.set_strap(0);
    assert_eq!(m.bus.read32(GPIO_STRAP_REG).unwrap(), 0, "set_strap(0) readback at +0x0");
    assert_eq!(decode_boot_mode(0), BootMode::UsbDownload);
    // ...and the driven-low pads re-latch across a chip reset.
    esp_soc::SocBus::reboot(&mut m.bus, [0x10, 0x20, 0x30, 0x40, 0x50, 0x60]);
    assert_eq!(m.bus.read32(GPIO_STRAP_REG).unwrap(), 0, "strap pads are board wiring across reboot");
}

#[test]
#[ignore = "needs esp32c61_rev100_rom.elf (ESP32SIM_ROM_DIR or ~/.espressif/tools/esp-rom-elfs/*/ round 20260313+) — see C61-DELTA.md Boot proof"]
fn external_c61_mask_rom_boots_to_serial() {
    let rom_path = esp_soc::rom::require("esp32c61_rev100_rom.elf");
    let rom = std::fs::read(&rom_path)
        .unwrap_or_else(|e| panic!("readable esp32c61_rev100_rom.elf at {rom_path:?}: {e}"));
    let mut m = esp32c61::machine([0x10, 0x20, 0x30, 0x40, 0x50, 0x60], 4 << 20);
    m.console.capture = true;
    m.console.mask = 2; // UART0
    m.load_rom(&rom).expect("shared loader accepts esp32c61_rev100_rom.elf");
    m.add_symbols(&rom).expect("rom symbols");
    m.boot_rom();
    m.max_cycles = 160_000_000; // 1 emulated second at 160 MHz
    let stop = m.run(u64::MAX);
    let console = String::from_utf8_lossy(&m.console.all).into_owned();
    // Verbatim rev100 UART0 output (2026-12-15, after the CLIC front-end landed):
    //   ESP-ROM:esp32c61-eco3-20250228
    //   Build:Feb 28 2025
    //   rst:0x1 (POWERON),boot:0x0 (USB_BOOT)
    //   wait usb download
    // (printed twice within the emulated second: the ROM re-enters after its
    // download wait). That run read GPIO_STRAP_REG (+0x0) as 0 through the shared
    // GPIO model (the former C61 GPIO_STRAP residual in C61-DELTA.md).
    //
    // Post-strap-seeding run (same harness, no valid C61 flash image in the
    // machine — flash reads back 0xff): verbatim UART0 output is exactly
    //   ESP-ROM:esp32c61-eco3-20250228
    //   Build:Feb 28 2025
    //   rst:0x1 (POWERON),boot:0xf (SPI_FAST_FLASH_BOOT)
    // and nothing after it within the emulated second — the ROM decodes
    // bit3/GPIO9 high, takes SPI_FAST_FLASH_BOOT toward
    // `ets_run_flash_bootloader`, and loops in `SPI_init` with no bootloader
    // in flash (CLI corroboration: pc=0x40027db4 SPI_init+0x3e, 0 exceptions;
    // see C61-DELTA.md Boot proof).
    assert!(
        console.contains("ESP-ROM:esp32c61-eco3-20250228"),
        "mask ROM banner never reached UART0 (stop={stop:?} pc={:#x}):\n{console}",
        m.cores[0].pc
    );
    assert!(
        console.contains("rst:0x1 (POWERON),boot:0xf (SPI_FAST_FLASH_BOOT)"),
        "mask ROM boot-mode line differs from the verified run (stop={stop:?} pc={:#x}):\n{console}",
        m.cores[0].pc
    );
    assert!(
        !console.contains("USB_BOOT") && !console.contains("wait usb download"),
        "mask ROM must not fall back to the USB download path (stop={stop:?} pc={:#x}):\n{console}",
        m.cores[0].pc
    );
}
