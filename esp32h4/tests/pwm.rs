use esp_soc::SocBus;

#[test]
fn ledc_matrix_clock_reset_and_block_wiring() {
    let mut m = esp32h4::machine([0; 6], 4 << 20);
    let b = &mut m.bus;
    assert!(b.pwm_output(4).is_none());
    b.periph.write32(0x6009_4048, 1);
    b.periph.write32(0x6009_404c, 1 << 22);
    b.periph.write32(0x6009_3038, 1 << 4);
    b.periph.write32(0x6001_b0d0, 3);
    b.periph.write32(0x6001_b0a0, 8 | (256 << 5) | (1 << 26));
    b.periph.write32(0x6001_b008, 64 << 4);
    b.periph.write32(0x6001_b00c, 1 << 31);
    b.periph.write32(0x6001_b000, 4 | (1 << 4));
    b.periph.tick(10000);
    assert!(b.pwm_output(4).is_none(), "output-enabled pin has never been routed");
    // H4 9-bit OUT_SEL: signal 0 is LEDC ch0, OUT_INV_SEL is bit 9 (gpio_reg.h:6142,6161),
    // and 256 is the software signal — it must not alias channel 0 through an 8-bit mask.
    for (flags, duty) in [(0, 16384), (1 << 9, 49151)] {
        b.periph.write32(0x6009_3ae4, flags);
        assert_eq!(b.pwm_output(4), Some((125000.0, duty)));
    }
    b.periph.write32(0x6009_3ae4, 256);
    assert!(b.pwm_output(4).is_none(), "software signal 256 is not LEDC channel 0");
    b.periph.write32(0x6009_3ae4, 1 << 9);
    b.periph.write32(0x6009_4048, 0);
    assert!(b.pwm_output(4).is_none());
    b.periph.write32(0x6009_4048, 1);
    b.periph.write32(0x6009_404c, 1 << 22);
    assert_eq!(b.pwm_output(4), Some((125000.0, 49151)));
    for (sel, hz) in [(2, 80_000_000.0), (1, 17_500_000.0), (0, 32_000_000.0)] { // H4 LEDC_SCLK_SEL: 2=PLL_F80M (cloned rate), 1=RC_FAST, 0=XTAL 32 MHz
        b.periph.write32(0x6009_404c, 1 << 22 | (sel << 20));
        assert_eq!(b.pwm_output(4), Some((hz / 256.0, 49151)));
    }
    b.periph.write32(0x6009_404c, 0);
    assert!(b.pwm_output(4).is_none());
    b.periph.write32(0x6009_404c, 1 << 22);
    b.periph.write32(0x6009_4048, 3);
    assert!(b.pwm_output(4).is_none());
    b.periph.write32(0x6009_4048, 1);
    assert!(b.pwm_output(4).is_none());
}

#[test]
fn mcpwm_matrix_clock_reset_and_block_wiring() {
    // H4 MCPWM0_OUT0A is signal 80 (gpio_sig_map.h:143; the C6 clone's was 87).
    for (base, signal, _bit) in [(0x6001_9000, 80, 0)] {
        let mut m = esp32h4::machine([0; 6], 4 << 20);
        let b = &mut m.bus;
        b.periph.write32(0x6009_40a4, 1);
        b.periph.write32(0x6009_40a8, 1 << 22 | (2 << 20));
        b.periph.write32(0x6009_3038, 1 << 4);
        for (off, value) in [(0, 15), (4, (19999 << 8) | 9), (8, 2 | (1 << 3)), (0x40, 1500), (0x50, 2 | (1 << 4))] {
            b.periph.write32(base + off, value);
        }
        // OUT_INV_SEL is bit 9 at the H4's 9-bit OUT_SEL; bit 8 selects signal+256, no channel.
        for (flags, duty) in [(0, 4915), (1 << 9, 60620)] {
            b.periph.write32(0x6009_3ae4, signal | flags);
            assert_eq!(b.pwm_output(4), Some((50.0, duty)));
        }
        b.periph.write32(0x6009_3ae4, signal | (1 << 8));
        assert!(b.pwm_output(4).is_none(), "signal 80 + 256 is not a channel");
        b.periph.write32(0x6009_3ae4, signal | (1 << 9));
        for (sel, hz) in [(2, 160_000_000.0), (0, 32_000_000.0), (1, 17_500_000.0)] { // H4 PWM_CLKM_SEL: 2=PLL_F160M (cloned rate), 0=XTAL 32 MHz, 1=RC_FAST
            b.periph.write32(0x6009_40a8, 1 << 22 | (sel << 20) | (3 << 12));
            assert_eq!(b.pwm_output(4), Some((hz / 4.0 / 3_200_000.0, 60620)));
        }
        b.periph.write32(0x6009_40a8, 1 << 20);
        assert!(b.pwm_output(4).is_none());
        b.periph.write32(0x6009_40a8, 1 << 22 | (2 << 20));
        b.periph.write32(0x6009_40a4, 0);
        assert!(b.pwm_output(4).is_none());
        b.periph.write32(0x6009_40a4, 1);
        assert_eq!(b.pwm_output(4), Some((50.0, 60620)));
        b.periph.write32(0x6009_40a4, 3);
        assert!(b.pwm_output(4).is_none());
        b.periph.write32(0x6009_40a4, 1);
        assert!(b.pwm_output(4).is_none());
    }
}

#[test]
fn ledc_clock_gate_resumes_interrupt_after_reboot() {
    let mut m = esp32h4::machine([0; 6], 4 << 20);
    for boot in 0..2 {
        if boot != 0 { m.reboot(); }
        let p = &mut m.bus.periph;
        let source = 49; // H4 ETS_LEDC_INTR_SOURCE (soc/esp32h4 soc/interrupts.h; C6 test used 45)
        let mask = 1 << (source % 32);
        assert_eq!(p.source_status()[source / 32] & mask, 0);
        p.write32(0x6009_4048, 0x1);
        p.write32(0x6009_404c, 0x600000);
        p.write32(0x6001_b0d0, 0x3);
        p.write32(0x6001_b0a0, 0x4002008);
        p.write32(0x6001_b0c8, 0x1);
        p.tick(4096);
        assert_ne!(p.source_status()[source / 32] & mask, 0);
        p.write32(0x6001_b0cc, 1);
        assert_eq!(p.source_status()[source / 32] & mask, 0);
        p.write32(0x6009_4048, 0x0);
        p.tick(4096);
        assert_eq!(p.source_status()[source / 32] & mask, 0);
        p.write32(0x6009_4048, 0x1);
        p.tick(4096);
        assert_ne!(p.source_status()[source / 32] & mask, 0, "clock gate must resume interrupts, boot {boot}");
        p.write32(0x6001_b0cc, 1);
        assert_eq!(p.source_status()[source / 32] & mask, 0);
        p.write32(0x6009_404c, 0x100000);
        p.tick(4096);
        assert_eq!(p.source_status()[source / 32] & mask, 0);
        p.write32(0x6009_404c, 0x600000);
        p.tick(4096);
        assert_ne!(p.source_status()[source / 32] & mask, 0, "clock gate must resume interrupts, boot {boot}");
        p.write32(0x6009_4048, 0x3);
        assert_eq!(p.source_status()[source / 32] & mask, 0, "reset must clear cached interrupt");
        p.write32(0x6009_4048, 0x1);
        p.tick(4096);
        assert_eq!(p.source_status()[source / 32] & mask, 0);
    }
}

#[test]
fn mcpwm_clock_gate_resumes_interrupt_after_reboot() {
    let mut m = esp32h4::machine([0; 6], 4 << 20);
    for boot in 0..2 {
        if boot != 0 { m.reboot(); }
        let p = &mut m.bus.periph;
        let source = 64; // H4 ETS_PWM0_INTR_SOURCE (interrupts.h:64; C5's MCPWM0 was 65)
        let mask = 1 << (source % 32);
        assert_eq!(p.source_status()[source / 32] & mask, 0);
        p.write32(0x6009_40a4, 0x1);
        p.write32(0x6009_40a8, 0x600000);
        p.write32(0x6001_9004, 0x6300);
        p.write32(0x6001_9008, 0xa);
        p.write32(0x6001_9110, 0x8);
        p.tick(4096);
        assert_ne!(p.source_status()[source / 32] & mask, 0);
        p.write32(0x6001_911c, 8);
        assert_eq!(p.source_status()[source / 32] & mask, 0);
        p.write32(0x6009_40a4, 0x0);
        p.tick(4096);
        assert_eq!(p.source_status()[source / 32] & mask, 0);
        p.write32(0x6009_40a4, 0x1);
        p.tick(4096);
        assert_ne!(p.source_status()[source / 32] & mask, 0, "clock gate must resume interrupts, boot {boot}");
        p.write32(0x6001_911c, 8);
        assert_eq!(p.source_status()[source / 32] & mask, 0);
        p.write32(0x6009_40a8, 0x100000);
        p.tick(4096);
        assert_eq!(p.source_status()[source / 32] & mask, 0);
        p.write32(0x6009_40a8, 0x600000);
        p.tick(4096);
        assert_ne!(p.source_status()[source / 32] & mask, 0, "clock gate must resume interrupts, boot {boot}");
        p.write32(0x6009_40a4, 0x3);
        assert_eq!(p.source_status()[source / 32] & mask, 0, "reset must clear cached interrupt");
        p.write32(0x6009_40a4, 0x1);
        p.tick(4096);
        assert_eq!(p.source_status()[source / 32] & mask, 0);
    }
}

#[test]
fn reset_pwm_stays_unscheduled_with_clocks_enabled() {
    use esp_periph::{Device, Dispatch};
    let mut m = esp32h4::machine([0; 6], 4 << 20);
    for boot in 0..2 {
        if boot != 0 { m.reboot(); }
        let p = &mut m.bus.periph;
        assert_eq!(p.ledc.clock(), None);
        assert_eq!(p.mcpwm.clock(), None);
        assert!(p.misc.active_optional.is_empty());
        for addr in [0x6009_4048, 0x6009_404c, 0x6009_40a4, 0x6009_40a8] {
            let reset = p.read32(addr);
            p.write32(addr, reset);
            assert!(p.misc.active_optional.is_empty());
        }
        // Exercise both gates even if the reset clock source changes.
        for (addr, value) in [(0x6009_4048, 1), (0x6009_404c, 0x500000),
                              (0x6009_40a4, 1), (0x6009_40a8, 0x500000)] {
            p.write32(addr, value);
            assert!(p.misc.active_optional.is_empty());
        }
        assert_ne!(p.ledc.external_clock_hz, 0);
        assert!(p.mcpwm.clock_enabled);
        p.refresh_optional(0x07);
        p.refresh_optional(0x14);
        assert_eq!(p.ledc.clock(), None);
        assert_eq!(p.mcpwm.clock(), None);
        assert!(p.misc.active_optional.is_empty());
        p.tick(160_000_000);
        assert!(p.misc.active_optional.is_empty());
        assert_eq!(p.ledc.read(0xc0), 0);
        assert_eq!(p.mcpwm.read(0x114), 0);
    }
}
