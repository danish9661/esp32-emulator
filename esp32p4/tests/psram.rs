//! P4 hex PSRAM coherence: the fitted array size and the MR2 density the guest
//! reads must agree, or ESP-IDF maps more PSRAM than the backing holds and
//! faults in `s_test_psram` past the array end (IDF v5.5.4
//! `esp_psram_impl_ap_hex.c`:466-470 sizes from MR2 density alone).
//! Register-level replay of the hex init's mode-register read, connected-check
//! sync write/read (0x8080/0x0000, ibid.:21-49,272-302) and MMU mapping through
//! SPI_MEM_S (base 0x5008e000, `spi_mem_s_reg.h` MMU item regs at +0x37c/+0x380).
use emu_core::Bus as _;
use esp32p4::bus::PSRAM_LOW;

const PSRAM_SPI1: u32 = 0x5008_f000;   // SPI1_MEM_S, the PSRAM command side
const PSRAM_SPI0: u32 = 0x5008_e000;   // SPI_MEM_S, the PSRAM MMU registers

fn machine() -> esp32p4::Machine {
    esp32p4::machine([0x30, 0xed, 0xa0, 0x00, 0x11, 0x22], 4 << 20)
}

/// One SPI1_MEM_S user transaction: 16-bit command, 32-bit address, `miso` bytes
/// in (0 = none) or `mosi` word out. MISC selects CS1 alone, as the ROM's
/// `esp_rom_spi_cmd_start` leaves it for the hex transactions (cs_mask 1<<1).
fn transact(m: &mut esp32p4::Machine, cmd: u32, addr: u32, miso: u32, mosi: Option<u32>) -> u32 {
    let mut user = (1 << 31) | (1 << 30);
    if miso > 0 { user |= 1 << 28; }
    if mosi.is_some() { user |= 1 << 27; }
    for (off, v) in [
        (0x34, 1),                          // MISC: CS0 disabled, CS1 (PSRAM) enabled
        (0x18, user),                       // USER: command + address + data phases
        (0x1c, 31 << 26),                   // USER1: 32-bit address
        (0x20, (15 << 28) | cmd),           // USER2: 16-bit OPI command
        (0x04, addr),                       // ADDR
        (0x24, 31),                         // MOSI_DLEN: 4 bytes
        (0x28, miso.saturating_mul(8).saturating_sub(1)),     // MISO_DLEN
        (0x58, mosi.unwrap_or(0)),          // W0
    ] {
        m.bus.write32(PSRAM_SPI1 + off, v).unwrap();
    }
    m.bus.write32(PSRAM_SPI1, 1 << 18).unwrap();
    m.bus.read32(PSRAM_SPI1 + 0x58).unwrap()
}

/// MR read at byte address `ma` (0x4040, 32-bit address, 16 data bits), as
/// `s_get_psram_mode_reg` issues it (ibid.:227-267).
fn mr_read(m: &mut esp32p4::Machine, ma: u32) -> u32 {
    transact(m, 0x4040, ma, 2, None) & 0xffff
}

/// Program PSRAM MMU entry `idx` through SPI_MEM_S item index/content.
fn map(m: &mut esp32p4::Machine, idx: u32, entry: u32) {
    m.bus.write32(PSRAM_SPI0 + 0x380, idx).unwrap();
    m.bus.write32(PSRAM_SPI0 + 0x37c, entry).unwrap();
}

const PSRAM_VALID: u32 = 1 << 11;   // ext_mem_defs.h (IDF v5.5.4): ACCESS_PSRAM bit 10, VALID bit 11

#[test]
fn fitted_size_and_mr2_density_cohere() {
    let mut m = machine();
    assert_eq!(m.bus.psram.len(), 0, "none fitted at power-on");

    // The browser case: 8 MiB fitted must report density 3 (64 Mbit), not the
    // reset 7 (256 Mbit) that made the guest map 32 MiB over an 8 MiB array.
    esp_soc::SocBus::set_psram_size(&mut m.bus, 8 << 20).unwrap();
    assert_eq!(m.bus.psram.len(), 8 << 20);
    assert_eq!(mr_read(&mut m, 2) & 0x7, 3, "MR2 density 3 for 64 Mbit");
    assert_eq!(mr_read(&mut m, 0) & 0xff, 0x30, "MR0 unchanged");
    assert_eq!(mr_read(&mut m, 0) >> 8, 0x0d, "MR1 vendor AP unchanged");

    // Requests with no density code round up to the smallest coded chip.
    esp_soc::SocBus::set_psram_size(&mut m.bus, 2 << 20).unwrap();
    assert_eq!((m.bus.psram.len(), mr_read(&mut m, 2) & 0x7), (4 << 20, 1), "2 MiB request -> 4 MiB chip, density 1");
    esp_soc::SocBus::set_psram_size(&mut m.bus, 12 << 20).unwrap();
    assert_eq!((m.bus.psram.len(), mr_read(&mut m, 2) & 0x7), (16 << 20, 5), "12 MiB request -> 16 MiB chip, density 5");

    // Above the largest code the size is kept and MR2 understates it (the S3 rule).
    esp_soc::SocBus::set_psram_size(&mut m.bus, 80 << 20).unwrap();
    assert_eq!(m.bus.psram.len(), 80 << 20);
    assert_eq!(mr_read(&mut m, 2) & 0x7, 5, "density left at the last coded size");

    esp_soc::SocBus::set_psram_size(&mut m.bus, 0).unwrap();
    assert_eq!(m.bus.psram.len(), 0, "0 unfits it");
}

#[test]
fn hex_init_sequence_completes_and_window_round_trips() {
    let mut m = machine();
    esp_soc::SocBus::set_psram_size(&mut m.bus, 8 << 20).unwrap();

    // s_check_psram_connected: sync write then read of the reference word at 0.
    transact(&mut m, 0x8080, 0, 0, Some(0x5a6b_7c8d));
    assert_eq!(transact(&mut m, 0x0000, 0, 4, None), 0x5a6b_7c8d, "connected-check round-trip");

    // s_psram_mapping shape: every claimed page (8 MiB = 128 x 64 KiB) mapped
    // into the PSRAM window at entry 0, then a word pattern in each page —
    // including the last word of the last page, the store that used to fault
    // at 0x48800000 when MR2 claimed 32 MiB over the 8 MiB backing.
    for page in 0..128u32 {
        map(&mut m, page, PSRAM_VALID | page);
        let addr = PSRAM_LOW + page * 0x1_0000 + 0x40;
        let word = 0x5a6b_0000 | page;
        m.bus.write32(addr, word).unwrap();
        assert_eq!(m.bus.read32(addr).unwrap(), word, "window word in page {page}");
    }
    let last = PSRAM_LOW + (8 << 20) - 4;
    m.bus.write32(last, 0xdead_beef).unwrap();
    assert_eq!(m.bus.read32(last).unwrap(), 0xdead_beef, "last word of the fitted PSRAM");
    assert_eq!(&m.bus.psram[(8 << 20) - 4..], &0xdead_beefu32.to_le_bytes());
    // One past the fitted array is unmapped, as the guest's mapping now stops there.
    assert!(m.bus.write32(PSRAM_LOW + (8 << 20), 1).is_err(), "past the fitted PSRAM faults");
}

#[test]
fn unfitted_psram_connected_check_fails_cleanly() {
    let mut m = machine();
    transact(&mut m, 0x8080, 0, 0, Some(0x5a6b_7c8d));
    assert_eq!(transact(&mut m, 0x0000, 0, 4, None), u32::MAX, "absent chip reads 0xff: the check fails, no phantom mapping");
}
