use super::*;

fn timed_bus() -> SocBus {
    let mut bus = SocBus::new(65536, 65536, [0; 6]);
    bus.mmu[0] = MMU_SPIRAM;
    bus.enable_approximate_cache(crate::approximate_cache::CacheConfig {
        capacity_bytes: 64, ways: 1, ..Default::default()
    });
    bus.set_approximate_cache_contention(true);
    bus.begin_timing_batch(1, 100);
    bus
}

#[test]
fn dma_does_not_allocate_or_charge_cpu() {
    let mut bus = timed_bus();
    assert!(bus.dma_copy(DBUS_LOW, DRAM_LOW, 64).is_ok());
    assert_eq!(bus.take_timing_penalty(), 0);
    assert_eq!(bus.approximate_cache_stats().unwrap(), Default::default());
    assert_eq!(bus.cache_resource.cursor, 100);
    assert_eq!(bus.cache_resource.busy_until, 0);
    bus.read32(DBUS_LOW).unwrap();
    assert_eq!(bus.take_timing_penalty(), 120);
}

#[test]
fn dma_does_not_evict_or_dirty_cpu_lines() {
    let mut bus = timed_bus();
    bus.read32(DBUS_LOW).unwrap();
    assert_eq!(bus.take_timing_penalty(), 120);
    let stats = bus.approximate_cache_stats();
    assert!(bus.dma_copy(DRAM_LOW, DBUS_LOW, 4).is_ok());
    assert!(bus.dma_copy(DBUS_LOW + 64, DRAM_LOW, 64).is_ok());
    assert!(bus.dma_copy(DRAM_LOW, DBUS_LOW + 128, 64).is_ok());
    assert_eq!(bus.approximate_cache_stats(), stats);
    assert_eq!(bus.take_timing_penalty(), 0);
    bus.read32(DBUS_LOW).unwrap();
    assert_eq!(bus.take_timing_penalty(), 0);
    bus.read32(DBUS_LOW + 64).unwrap();
    assert_eq!(bus.take_timing_penalty(), 120, "DMA did not dirty the victim");
}

#[test]
fn unpriced_accesses_preserve_data_versions_faults_and_cpu_debt() {
    let mut bus = timed_bus();
    // Alias the next MMU page so split accesses exercise the byte fallback.
    bus.mmu[1] = MMU_SPIRAM;
    // EX110: decoded code depends on both pages, so every write there must be recorded.
    for a in [DBUS_LOW, DBUS_LOW + PAGE] { let v = bus.code_page(a); bus.note_code_page(v); }
    bus.write32(DBUS_LOW + 128, 1).unwrap();
    let stats = bus.approximate_cache_stats();
    let versions = bus.page_ver.clone();
    bus.write8_unpriced(DBUS_LOW, 0xab).unwrap();
    assert_eq!(bus.read8_unpriced(DBUS_LOW).unwrap(), 0xab);
    bus.write16_unpriced(DBUS_LOW + PAGE - 1, 0x1234).unwrap();
    assert_eq!(bus.read16_unpriced(DBUS_LOW + PAGE - 1).unwrap(), 0x1234);
    bus.write32_unpriced(DBUS_LOW + PAGE - 2, 0x12345678).unwrap();
    assert_eq!(bus.read32_unpriced(DBUS_LOW + PAGE - 2).unwrap(), 0x12345678);
    assert_ne!(bus.page_ver, versions, "DMA/host writes still invalidate decoded code");
    assert!(bus.read32_unpriced(0).is_err());
    assert_eq!(bus.last_fault, Some((0, false)));
    assert_eq!(bus.approximate_cache_stats(), stats);
    assert_eq!(bus.take_timing_penalty(), 120, "existing CPU debt is retained");
    bus.read32(DBUS_LOW + 64).unwrap();
    assert_eq!(bus.take_timing_penalty(), 216, "CPU writes still dirty the victim");
}

/// EX110: with nothing decoded, a store writes its bytes and records nothing. The first decode
/// that reads a page makes its mapping record writes again, including a page that only a
/// boundary-straddling instruction could reach, and including already-published mappings.
#[test]
fn unwatched_mappings_skip_version_bookkeeping_until_code_arrives() {
    let mut bus = SocBus::new(65536, 65536, [0; 6]);
    bus.mmu[0] = MMU_SPIRAM;
    let before = bus.page_ver.clone();                  // sizing the table already bumped flash/PSRAM
    bus.write32(DRAM_LOW, 1).unwrap();                  // also publishes the SRAM mapping
    bus.write32(DBUS_LOW, 2).unwrap();
    assert_eq!((bus.read32(DRAM_LOW).unwrap(), bus.read32(DBUS_LOW).unwrap()), (1, 2), "bytes land either way");
    assert_eq!(bus.page_ver, before, "no decoded consumer, no bookkeeping");

    // IRAM and DRAM are one SRAM: watching an IRAM page watches the DRAM alias of the same bytes.
    let vidx = bus.code_page(IRAM_LOW);
    bus.note_code_page(vidx);
    let before = bus.page_ver.clone();
    bus.write32(DRAM_LOW, 3).unwrap();
    assert_ne!(bus.page_ver, before, "the published mapping was dropped when its block became code");
    let before = bus.page_ver.clone();
    bus.write32(DBUS_LOW, 4).unwrap();
    assert_eq!(bus.page_ver, before, "an unrelated mapping still skips");

    // An instruction can begin two bytes before a page, so the page before a code page, in the
    // mapping before it, is watched as well.
    let mut bus = SocBus::new(65536, 65536, [0; 6]);
    let vidx = bus.code_page(IRAM_LOW + 0x1_0000);
    bus.note_code_page(vidx);
    let before = bus.page_ver.clone();
    bus.write32(IRAM_LOW + 0xfffc, 5).unwrap();
    assert_ne!(bus.page_ver, before, "the page before a code page is recorded");
}

/// EX110: a flash remap changes which bytes a cache-window pc names without any write, so it
/// must keep bumping every flash and PSRAM page version whatever the code flags say.
#[test]
fn remap_still_invalidates_unwatched_flash_and_psram() {
    let mut bus = SocBus::new(65536, 65536, [0; 6]);
    bus.mmu[0] = MMU_SPIRAM;
    bus.write32(DBUS_LOW, 7).unwrap();
    let before = bus.page_ver.clone();
    bus.invalidate_tlb();
    assert_ne!(bus.page_ver, before, "a remap invalidates decoded code without a write");
}

#[test]
fn chip_reset_makes_cached_memory_cold() {
    let mut bus = timed_bus();
    bus.read32(DBUS_LOW).unwrap();
    assert_eq!(bus.take_timing_penalty(), 120);
    esp_soc::SocBus::reboot(&mut bus, [0; 6]);
    bus.mmu[0] = MMU_SPIRAM;
    bus.read32(DBUS_LOW).unwrap();
    assert_eq!(bus.take_timing_penalty(), 120);
}

#[test]
fn chip_reset_clears_timing_state_but_keeps_configuration() {
    let mut bus = timed_bus();
    bus.set_approximate_cache_fast_internal(true);
    bus.set_approximate_cache_yield_miss(true);
    bus.set_approximate_cache_fill_service(200);
    bus.set_approximate_flash_timing(80, 300);
    bus.write32(DBUS_LOW, 42).unwrap();
    bus.begin_timing_batch(0, 100);
    bus.write32(DBUS_LOW + 64, 43).unwrap();
    assert_ne!(bus.approximate_cache_wait_cycles(), [0; 2]);
    bus.cycles = 150;
    esp_soc::SocBus::reboot(&mut bus, [0; 6]);
    assert_eq!(bus.take_timing_penalty(), 0);
    assert_eq!(bus.approximate_cache_stats().unwrap(), Default::default());
    assert_eq!(bus.approximate_cache_wait_cycles(), [0; 2]);
    assert_eq!(bus.cache_resource.cursor, 150);
    assert_eq!(bus.cache_resource.busy_until, 150);
    assert!(bus.cache_resource.enabled);
    assert_eq!(bus.cache_resource.fill_service_cycles, 200);
    assert_eq!(bus.cache_resource.flash_timing, Some((80, 300)));
    assert!(bus.approximate_cache_fast_internal);
    assert!(bus.approximate_cache_yield_miss);
    bus.mmu[0] = MMU_SPIRAM;
    bus.begin_timing_batch(1, 150);
    assert_eq!(bus.read32(DBUS_LOW + 64).unwrap(), 43);
    assert_eq!(bus.take_timing_penalty(), 120, "no pre-reset dirty victim or resource debt");
    bus.begin_timing_batch(0, 270);
    bus.read32(DBUS_LOW).unwrap();
    assert_eq!(bus.take_timing_penalty(), 80 + 120, "configured burst service survives");
    bus.mmu[1] = 0;
    bus.begin_timing_batch(0, 1000);
    bus.read32(DBUS_LOW + PAGE).unwrap();
    assert_eq!(bus.take_timing_penalty(), 80, "flash override survives");
}

#[test]
fn core_reset_preserves_the_shared_cache() {
    use esp_soc::Soc;
    let mut bus = timed_bus();
    bus.write32(DBUS_LOW, 42).unwrap();
    assert_eq!(bus.take_timing_penalty(), 120);
    let mut core = crate::soc::S3::new_core(1);
    crate::soc::S3::reset_core(&mut core, 1);
    bus.begin_timing_batch(0, 220);
    assert_eq!(bus.read32(DBUS_LOW).unwrap(), 42);
    assert_eq!(bus.take_timing_penalty(), 0);
    bus.read32(DBUS_LOW + 64).unwrap();
    assert_eq!(bus.take_timing_penalty(), 216, "shared dirty line survives core reset");
}

#[test]
fn host_peek_does_not_warm_cpu_cache() {
    let mut machine = crate::machine([0; 6]);
    machine.bus = timed_bus();
    machine.peek(DBUS_LOW, 1);
    assert_eq!(machine.bus.take_timing_penalty(), 0);
    machine.bus.read32(DBUS_LOW).unwrap();
    assert_eq!(machine.bus.take_timing_penalty(), 120);
}

/// EX170: the run copy against the per-word loop over random spans that cross mappings, overlap
/// in both directions, alias SRAM through the instruction bus and run into flash, MMIO and holes.
#[test]
fn dma_run_copy_matches_the_word_loop() {
    let make = || {
        let mut bus = SocBus::new(4 << 16, 4 << 16, [0; 6]);
        bus.mmu[0] = MMU_SPIRAM; bus.mmu[1] = MMU_SPIRAM | 1; bus.mmu[2] = 0; bus.mmu[3] = MMU_SPIRAM | 1;   // page 2 is flash, page 3 aliases page 1
        // EX110: watch part of the destination space, so comparing page versions still has teeth
        // for the run copy and covers both the recorded and the skipped mapping.
        for a in [DRAM_LOW, DBUS_LOW] { let v = bus.code_page(a); bus.note_code_page(v); }
        let mut seed = 0x9e37_79b9u32;
        for buf in [&mut bus.sram, &mut bus.psram, &mut bus.flash] { for b in buf.iter_mut() { seed = seed.wrapping_mul(1664525).wrapping_add(1013904223); *b = (seed >> 24) as u8; } }
        bus
    };
    let (mut a, mut b) = (make(), make());
    let mut seed = 0x1234_5678u32;
    let mut rnd = move |n: u32| { seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5; seed % n };
    let bases = [DRAM_LOW, DRAM_LOW + 0xff00, IRAM_LOW + 0x8000, DBUS_LOW, DBUS_LOW + 0xff80, DBUS_LOW + 0x1_0000, DBUS_LOW + 0x1_ff00,
                 DBUS_LOW + 0x2_0000, DBUS_LOW + 0x3_0000, DBUS_LOW + 0x3_ff00, PERIPH_BASE, 0x3FCF_FF00, 0x2000_0000];
    let (mut fast, mut faults) = (0u32, 0u32);
    for round in 0..6000 {
        let align = |v: u32, r: u32| if r.is_multiple_of(3) { v } else { v & !3 };
        let src = bases[rnd(bases.len() as u32) as usize].wrapping_add(align(rnd(0x300), round));
        let dst = if rnd(4) == 0 { src.wrapping_add(rnd(64)).wrapping_sub(32) & if round.is_multiple_of(3) { !0 } else { !3 } }
                  else { bases[rnd(bases.len() as u32) as usize].wrapping_add(align(rnd(0x300), round)) };
        if SocBus::is_periph(dst) || SocBus::is_periph(dst.wrapping_add(0x1_2000)) { continue; }   // random register writes drive devices
        let n = match rnd(4) { 0 => rnd(16), 1 => rnd(600), 2 => 4092, _ => rnd(0x1_2000) };
        (a.last_fault, b.last_fault) = (None, None);
        let (ra, rb) = (a.dma_copy(src, dst, n), b.dma_copy_reference(src, dst, n));
        assert_eq!(ra.is_ok(), rb.is_ok(), "{src:#x}->{dst:#x} n={n}");
        if let (Err(x), Err(y)) = (&ra, &rb) { assert_eq!(std::mem::discriminant(x), std::mem::discriminant(y)); faults += 1; } else { fast += 1; }
        assert_eq!(a.last_fault, b.last_fault, "{src:#x}->{dst:#x} n={n}");
        assert!(a.page_ver == b.page_ver, "page versions {src:#x}->{dst:#x} n={n}");
        assert!(a.sram == b.sram && a.psram == b.psram && a.flash == b.flash, "bytes {src:#x}->{dst:#x} n={n}");
    }
    assert!(fast > 1000 && faults > 300, "{fast} {faults}");
}

/// EX110/EX180: the first bytes of the next 64 KiB block overlap the previous
/// page's fetch window. Watching that page must also revoke an existing data TLB.
#[test]
fn next_block_prefix_stores_invalidate_the_watched_previous_page() {
    for offset in 0..=2 {
        let mut bus = SocBus::new(65536, 65536, [0; 6]);
        let address = IRAM_LOW + 0x1_0000 + offset;
        bus.write8(address, 1).unwrap(); // Publish an unwatched mapping first.
        let previous = bus.code_page(IRAM_LOW + 0xffff);
        let current = bus.code_page(address);
        bus.note_code_page(previous);
        let before = bus.page_ver.clone();
        bus.write8(address, 2).unwrap();
        assert_eq!(bus.page_ver[previous as usize], before[previous as usize] + 1, "offset {offset}");
        assert_eq!(bus.page_ver[current as usize], before[current as usize] + 1, "offset {offset}");
        assert_eq!(bus.read8(address).unwrap(), 2);
    }
}

/// PSRAM config and window agree: an 8 MiB array sizes MR2 on both SPI engines, a CS1-only
/// SPI1 sync write (SPI_MEM_MISC 0x34 = CS0_DIS) lands in the PSRAM array marked `Psram`, and
/// the MMU data window (page 0 = `MMU_SPIRAM`) reads and writes that same array.
#[test]
fn psram_spi1_cs1_write_and_mmu_window_share_the_array() {
    let mut bus = SocBus::new(1 << 20, 8 << 20, [0; 6]);
    assert!(bus.periph.spi1.has_psram && bus.periph.spi0.has_psram);
    assert_eq!((bus.periph.spi1.psram_mr[2], bus.periph.spi0.psram_mr[2]), (0x8b, 0x8b), "MR2 density for 64 Mbit");
    let spi = &mut bus.periph.spi1;
    spi.write(0x34, 1);                                    // MISC: CS0 disabled, CS1 enabled
    spi.write(0x18, (1 << 31) | (1 << 27));                // USER: command + MOSI phases
    spi.write(0x20, 0x02);                                 // USER2: PSRAM sync write
    spi.write(0x24, 31);                                   // MOSI_DLEN: 32 bits
    spi.write(0x4, 0x80);                                  // ADDR
    spi.write(0x58, 0xa5c3_3ca5);                          // W0
    assert!(spi.write(0x0, 1 << 18), "USR starts the command");
    assert_eq!(spi.read(0x34), 1, "CS routing config reads back");
    bus.periph.spi1.execute(&mut bus.flash, &mut bus.psram);
    assert_eq!(bus.periph.spi1.dirty, [(crate::periph::DirtyMem::Psram, 0x80, 4)]);
    assert_eq!(bus.psram[0x80..0x84], 0xa5c3_3ca5u32.to_le_bytes(), "the bytes in the array");
    bus.mmu[0] = MMU_SPIRAM;
    assert_eq!(bus.read32(DBUS_LOW + 0x80).unwrap(), 0xa5c3_3ca5, "the window reads the SPI1 write");
    bus.write32(DBUS_LOW + 0x90, 0xdead_beef).unwrap();
    assert_eq!(bus.psram[0x90..0x94], 0xdead_beefu32.to_le_bytes(), "and a window write lands in the array");
}

/// The ESP-IDF v5.5.4 octal-PSRAM bring-up at register level, from a 2 MiB size
/// request (the S3 machine/CLI/front-end default): `s_init_psram_mode_reg`
/// (esp_psram_impl_octal.c:116-149: REG_READ/WRITE 0x4040/0xC0C0 on SPI1 CS1),
/// `s_check_psram_connected` (:230-263: SYNC_WRITE 0x8080 / SYNC_READ 0x0000 of
/// 0x5a6b7c8d at address 0), `s_get_psram_mode_reg` (:180-225) sized by MR2's
/// density alone (:371-375), then `s_psram_mapping`'s MMU programming
/// (system_layer/esp_psram.c:303, hal/mmu_hal.c:96-102: entry =
/// physical_page | MMU_SPIRAM). Dummy cycles are programmed by the guest but
/// carry no data in this model. The guest-visible size must never exceed the
/// backing array: when it did (a 2 MiB array answering MR2 density 3 = 8 MiB),
/// the first window store into a physical page past the array faulted
/// StoreProhibited while the guest registered its PSRAM heap, before setup().
#[test]
fn opi_psram_init_sequence_maps_the_mr2_claimed_array() {
    const SPI1: u32 = 0x6000_2000;
    let mut bus = SocBus::new(8 << 20, 2 << 20, [0; 6]);
    // One ROM-style OPI command on SPI1 CS1 (cs_mask BIT(1) -> MISC CS0_DIS),
    // executed by the CMD write through the peripheral path, as the guest's
    // esp_rom_opiflash_exec_cmd drives it. Returns W0..W1 after execution.
    let opi_cmd = |bus: &mut SocBus, cmd: u32, addr: u32, mosi: Option<u32>, miso_bytes: u32, mosi_bytes: u32| -> u32 {
        bus.write32(SPI1 + 0x34, 1).unwrap();                     // MISC: CS0 disabled, CS1 enabled
        let mut user = (1 << 31) | (1 << 30);                      // command + address phases
        if miso_bytes > 0 { user |= 1 << 28; }
        if mosi_bytes > 0 { user |= 1 << 27; }
        bus.write32(SPI1 + 0x18, user).unwrap();                   // USER
        bus.write32(SPI1 + 0x1c, (32 - 1) << 26).unwrap();         // USER1: 32 address bits
        bus.write32(SPI1 + 0x20, (15 << 28) | cmd).unwrap();       // USER2: 16-bit command
        bus.write32(SPI1 + 0x4, addr).unwrap();                    // ADDR
        if miso_bytes > 0 { bus.write32(SPI1 + 0x28, miso_bytes * 8 - 1).unwrap(); }
        if mosi_bytes > 0 { bus.write32(SPI1 + 0x24, mosi_bytes * 8 - 1).unwrap(); }
        if let Some(w) = mosi { bus.write32(SPI1 + 0x58, w).unwrap(); }
        bus.write32(SPI1, 1 << 18).unwrap();                       // CMD.USR: execute now
        bus.read32(SPI1 + 0x58).unwrap()
    };
    // s_init_psram_mode_reg: read MR0/MR1, program lt=1, read_latency=2,
    // drive_str=0 into MR0, write back, read back.
    let mr01 = opi_cmd(&mut bus, 0x4040, 0, None, 2, 0);
    let want_mr0 = (mr01 as u8 & !0x3f) | (1 << 5) | (2 << 2);
    opi_cmd(&mut bus, 0xc0c0, 0, Some(u32::from(want_mr0) | (mr01 & 0xff00)), 0, 2);
    let mr01 = opi_cmd(&mut bus, 0x4040, 0, None, 2, 0);
    assert_eq!(mr01 as u8, want_mr0, "MR0 read-modify-write round-trips over CS1");
    assert_eq!((mr01 >> 8) as u8, 0x0d, "MR1 vendor id (AP Memory)");
    // s_check_psram_connected: sync write then read of the reference word.
    opi_cmd(&mut bus, 0x8080, 0, Some(0x5a6b_7c8d), 0, 4);
    assert_eq!(opi_cmd(&mut bus, 0x0000, 0, None, 4, 0), 0x5a6b_7c8d, "sync write/read at address 0");
    // s_get_psram_mode_reg + the density->size table (esp_psram_impl_octal.c:371-375).
    let mr23 = opi_cmd(&mut bus, 0x4040, 2, None, 2, 0);
    let guest_pages = match mr23 as u8 & 0x07 {
        0x1 => 4 << 20, 0x3 => 8 << 20, 0x5 => 16 << 20, 0x7 => 32 << 20, 0x6 => 64 << 20, d => panic!("density {d:#x} has no IDF size"),
    } / PAGE as usize;
    assert_eq!(guest_pages * PAGE as usize, bus.psram.len(),
        "MR2 density {} claims {} MiB of PSRAM but the backing array is {} bytes", mr23 as u8 & 7, (guest_pages * PAGE as usize) >> 20, bus.psram.len());
    // s_psram_mapping: program every claimed page into the data window, then
    // round-trip an unaligned word in each (the 0x…8fc heap-block offset class
    // of the original fault, at DBUS_LOW + 0x508fc among them).
    for p in 0..guest_pages {
        bus.write32(MMU_TABLE + 4 * p as u32, p as u32 | MMU_SPIRAM).unwrap();
        let at = DBUS_LOW + p as u32 * PAGE + 0x8fc;
        let value = 0xa5c3_0000 | p as u32;
        if bus.write32(at, value).is_err() { panic!("PSRAM window store faulted at {at:#x} (physical page {p})"); }
        assert_eq!(bus.read32(at).unwrap(), value, "window round-trip at {at:#x}");
    }
    assert_eq!(bus.read32(DBUS_LOW + 0x5_08fc).unwrap() & 0xffff_0000, 0xa5c3_0000, "the 0x3c0508fc-class address");
}
