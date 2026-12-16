//! Classic-esp32 mask-ROM BTDM data initialiser: `load_rom` must back-fill
//! the ROM-side copy of `.data_btdm` (at `*_data_start_btdm_rom`) exactly as
//! it already does for esp32c3, or the ROM's `btdm_r_data_init`
//! (esp32_rev300 ROM 0x4001002c: memcpy dst=`_data_start_btdm`
//! 0x3ffae6e0, len=`_data_end_btdm`-dst=0x1830, src=`*_data_start_btdm_rom`)
//! zeroes the correctly preloaded RAM image — after which
//! `btdm_r_modules_func_p_get` returns NULL and the guest's
//! `btdm_rom_ref_init` stores through NULL+0x19c (classic Bluedroid
//! `BLEDevice::init` LoadProhibited/StoreProhibited panic; evidence in
//! docs/evidence/classic-btdm-init/).
use emu_core::Bus as _;

#[test]
#[ignore = "ESP32SIM_ROM_DIR must contain esp32_rev300_rom.elf"]
fn classic_rom_backfills_btdm_initializer_at_its_rom_source() {
    let bytes = std::fs::read(esp_soc::rom::require("esp32_rev300_rom.elf")).unwrap();
    let elf = esp_soc::elf::parse(&bytes).unwrap();
    let pointer = elf.by_name["_data_start_btdm_rom"];
    let section = elf.sections.iter().find(|s| s.name == ".data_btdm").expect(".data_btdm section");
    let cell = elf.by_name["r_modules_funcs_p"];
    let cell_off = (cell - section.addr) as usize;
    let expected_cell = u32::from_le_bytes(section.data[cell_off..cell_off + 4].try_into().unwrap());
    assert_ne!(expected_cell, 0, "r_modules_funcs_p initialiser is a RAM pointer on silicon");

    let mut m = esp32::machine([0; 6], 4 << 20);
    m.load_rom(&bytes).unwrap();
    // The RAM image itself is preloaded from the section (true before and after).
    assert_eq!(m.bus.read32_unpriced(cell).unwrap(), expected_cell);
    // The ROM source `btdm_r_data_init` memcpy's from must hold the same
    // image; before the back-fill it is unloaded ROM space (reads 0).
    let source = m.bus.read32_unpriced(pointer).unwrap();
    assert_ne!(source, 0, "_data_start_btdm_rom holds the initializer source");
    assert_eq!(
        m.bus.read32_unpriced(source + cell_off as u32).unwrap(),
        expected_cell,
        "ROM-side .data_btdm copy at {source:#x} must carry the r_modules_funcs_p initialiser"
    );
    assert_eq!(
        m.bus.read32_unpriced(source).unwrap(),
        u32::from_le_bytes(section.data[0..4].try_into().unwrap()),
        "ROM-side .data_btdm copy starts with the section image"
    );
}
