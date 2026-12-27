use esp_periph::{Device, RtcCntl, TimerGroup, RST_RTCWDT_SYS};

/// The ESP-IDF task-WDT programming sequence (unlock, prescale, stage holds, enable, feed,
/// INT_ENA), at the offsets both layouts share.
fn timg_wdt_program(g: &mut TimerGroup, int_bit: u32, hold: u32, prescale: u32, stage0: u32) {
    g.write(0x64, UNLOCK);
    g.write(0x4c, prescale << 16);
    g.write(0x50, hold);
    g.write(0x48, stage0 << 29);
    g.write(0x48, (1 << 31) | (stage0 << 29));   // WDT_EN, after wdt_hal_enable's feed
    g.write(0x60, 1);                            // WDTFEED
    g.write(0x70, 1 << int_bit);
}

const UNLOCK: u32 = 0x50d8_3aa1;
const RESET_STAGE0: u32 = (1 << 31) | (3 << 28);

#[test]
fn timer_one_alarm_has_an_independent_interrupt_source() {
    let mut group = TimerGroup::new();
    group.write(0x24, (1 << 31) | (1 << 30) | (2 << 13) | (1 << 10));
    group.write(0x34, 5);
    group.tick(10);
    assert_eq!(group.read(0x74), 2, "T1 alarm sets raw bit 1");
    assert_eq!(Device::irq_sources(&group), 0, "masked until enabled");
    group.write(0x70, 2);
    assert_eq!(Device::irq_sources(&group), 2);
    group.write(0x7c, 1);
    assert_eq!(Device::irq_sources(&group), 2, "clearing T0 preserves T1");
    group.write(0x7c, 2);
    assert_eq!(Device::irq_sources(&group), 0);
}

#[test]
fn timg_wdt_stage0_interrupt_fires_feed_rearms_and_clear_restarts() {
    let mut g = TimerGroup::new();               // S3/P4 layout: WDT is INT bit 2
    timg_wdt_program(&mut g, 2, 5, 2, 1);        // stage 0 = interrupt, 5 prescaled ticks
    assert_eq!(g.wdt_deadline(), Some(10));
    g.tick(9);                                   // 4 prescaled steps (one APB tick of % residue)
    assert_eq!(g.read(0x74) & 4, 0, "not yet expired");
    g.write(0x60, 1);                            // feed before expiry
    g.tick(9);
    assert_eq!(g.read(0x74) & 4, 0, "feed restarted the countdown");
    g.tick(1);
    assert_eq!(g.read(0x74), 4, "stage 0 sets INT_RAW bit 2");
    assert_eq!(g.read(0x78), 4, "INT_ST follows INT_ENA");
    assert_eq!(Device::irq_sources(&g), 4, "third source (after T0, T1)");
    g.write(0x70, 0);
    assert_eq!(Device::irq_sources(&g), 0, "masked by INT_ENA, raw stays");
    g.write(0x70, 4);
    assert_eq!(Device::irq_sources(&g), 4);
    g.write(0x7c, 4);                            // INT_CLR, as wdt_hal_handle_intr does after feeding
    assert_eq!((g.read(0x74), Device::irq_sources(&g)), (0, 0));
    g.write(0x60, 1);
    g.tick(10);
    assert_eq!(Device::irq_sources(&g), 4, "clear + feed re-arms stage 0");
}

#[test]
fn timg_wdt_disabled_never_fires_and_registers_reset_to_header_defaults() {
    let mut g = TimerGroup::new();
    // IDF v5.5.4 esp32s3 timer_group_reg.h reset values (the C3's and C6's are the same).
    assert_eq!(g.read(0x48), 0x4c000, "WDTCONFIG0: flashboot + reset lengths, stages off");
    assert_eq!(g.read(0x4c), 1 << 16, "WDTCONFIG1 prescaler 1");
    assert_eq!(g.read(0x50), 26_000_000, "STG0_HOLD default");
    g.tick(1_000_000);
    assert_eq!(g.read(0x74), 0, "WDT_EN clear at reset");
    timg_wdt_program(&mut g, 2, 3, 1, 1);
    g.write(0x48, 1 << 29);                      // WDT_EN = 0, stage 0 still interrupt
    g.tick(1000);
    assert_eq!((g.read(0x74), Device::irq_sources(&g)), (0, 0), "disabled watchdog never fires");
    assert_eq!(g.wdt_deadline(), None);
}

#[test]
fn timg_wdt_reset_stages_request_reset_and_the_ladder_walks_on_unfed() {
    // Stage 0 interrupt (2 steps), stage 1 reset-system after 3 more steps: the S31 Mwdt's
    // successive-hold ladder. Feeding at stage 0 (the IDF handler) never reaches stage 1.
    let mut g = TimerGroup::new();
    g.write(0x4c, 1 << 16);
    g.write(0x50, 2); g.write(0x54, 3);
    g.write(0x48, (1 << 31) | (1 << 29) | (3 << 27));
    g.write(0x60, 1); g.write(0x70, 4);
    g.tick(2);
    assert_eq!((g.read(0x74) & 4, g.wdt_reset), (4, false), "stage 0 interrupt first");
    g.tick(2);
    assert!(!g.wdt_reset, "stage 1 hold not yet spent");
    g.tick(1);
    assert!(g.wdt_reset, "unfed stage 1 reset-system expires");
    g.write(0x60, 1);                            // feed clears the request and restarts at stage 0
    assert!(!g.wdt_reset);
    g.tick(2);
    assert_eq!(g.read(0x74) & 4, 4, "stage 0 again after feed");
    // Stage 0 as reset-CPU is gated by PROCPU/APPCPU_RESET_EN (bits 13/12).
    let mut g = TimerGroup::new();
    timg_wdt_program(&mut g, 2, 2, 1, 2);
    g.tick(2);
    assert!(!g.wdt_reset, "reset-CPU without either CPU-reset enable does nothing");
    let mut g = TimerGroup::new();
    g.write(0x4c, 1 << 16); g.write(0x50, 2);
    g.write(0x48, (1 << 31) | (2 << 29) | (1 << 13));
    g.tick(2);
    assert!(g.wdt_reset, "PROCPU_RESET_EN set: reset-CPU requests a reset");
}

#[test]
fn timg_wdt_c3_c6_layout_puts_the_watchdog_on_int_bit_1() {
    let mut g = TimerGroup::with_wdt_int_bit(1);
    timg_wdt_program(&mut g, 1, 2, 1, 1);
    g.tick(1);
    assert_eq!(Device::irq_sources(&g), 0);
    g.tick(1);
    assert_eq!(g.read(0x74), 2, "WDT_INT_RAW is bit 1 (TIMG_WDT_INT_ENA_S) on C3/C6");
    assert_eq!(Device::irq_sources(&g), 2, "second source (after the one timer)");
    g.write(0x7c, 2);
    assert_eq!(Device::irq_sources(&g), 0);
}

#[test]
fn rtc_watchdog_layouts_protect_feed_and_reset_at_their_own_offsets() {
    for (mut rtc, base) in [(RtcCntl::new(), 0x98), (RtcCntl::new_c3(), 0x90)] {
        rtc.write(base, RESET_STAGE0);
        assert_eq!(rtc.read(base), 0, "configuration starts write-protected");
        rtc.write(base + 0x18, UNLOCK);
        rtc.write(base + 4, 10);
        rtc.write(base, RESET_STAGE0);
        rtc.wdt_tick(19);
        assert!(!rtc.sw_reset);
        rtc.write(base + 0x14, 1 << 31);
        rtc.wdt_tick(19);
        assert!(!rtc.sw_reset, "feed restarts the stage timeout");
        rtc.write(base + 0x18, 0);
        rtc.write(base, 0);
        rtc.write(base + 0x14, 1 << 31);
        rtc.wdt_tick(1);
        assert!(rtc.sw_reset, "locked disable and feed writes have no effect");
        assert_eq!(rtc.reset_cause, RST_RTCWDT_SYS);
    }
}

#[test]
fn rtc_watchdog_interrupt_stage_sets_the_documented_raw_bit() {
    for (mut rtc, base) in [(RtcCntl::new(), 0x98), (RtcCntl::new_c3(), 0x90)] {
        rtc.write(base + 0x18, UNLOCK);
        rtc.write(base + 4, 5);
        rtc.write(base, (1 << 31) | (1 << 28));
        rtc.wdt_tick(9);
        assert_eq!(rtc.read(0x44) & (1 << 3), 0);
        rtc.wdt_tick(1);
        assert_eq!(rtc.read(0x44) & (1 << 3), 1 << 3);
        assert!(!rtc.sw_reset);
    }
}

#[test]
fn s3_watchdog_unlock_address_does_not_unlock_c3() {
    let mut rtc = RtcCntl::new_c3();
    rtc.write(0xb0, UNLOCK);
    rtc.write(0x90, RESET_STAGE0);
    assert_eq!(rtc.read(0x90), 0);
    rtc.wdt_tick(100);
    assert!(!rtc.sw_reset);
}

/// q256: one long tick leaves a timer exactly as the same APB ticks one at a time. Steps after an
/// alarm survive the autoreload, counting up or down, over several crossings, for any divider.
#[test]
fn timer_long_tick_equals_single_ticks() {
    // (start, load, alarm): count up with start < alarm, count down with start > alarm
    let up = [(0, 0, 32), (0, 0, 5), (3, 0, 1), (0, 40, 32), (10, 32, 32), (40, 0, 32)];
    let down = [(40, 40, 30), (40, 40, 39), (40, 20, 30), (40, 30, 30), (20, 40, 30)];
    let mut crossings = 0;
    for inc in [true, false] {
        for &(start, load, alarm) in if inc { &up[..] } else { &down[..] } {
            for auto in [true, false] {
                for div in [1u32, 2, 3, 7] {
                    for n in [1u64, 5, 64, 256, 1000] {
                        let mut g = [TimerGroup::new(), TimerGroup::new()];
                        for g in &mut g {
                            g.write(0x18, start);
                            g.write(0x20, 1);                                  // count = load
                            g.write(0x18, load);
                            g.write(0x10, alarm);
                            g.write(0x0, (1 << 31) | u32::from(inc) << 30 | u32::from(auto) << 29 | div << 13 | (1 << 10));
                        }
                        g[0].tick(n);
                        for _ in 0..n { g[1].tick(1); }
                        let label = format!("inc={inc} auto={auto} div={div} start={start} load={load} alarm={alarm} n={n}");
                        let [a, b] = &g;
                        assert_eq!((a.t[0].count, a.t[0].prescale_acc, a.t[0].config, a.int_raw),
                                   (b.t[0].count, b.t[0].prescale_acc, b.t[0].config, b.int_raw), "{label}");
                        crossings += b.int_raw & 1;
                    }
                }
            }
        }
    }
    assert!(crossings > 100, "the cases must cross their alarms ({crossings})");
}
