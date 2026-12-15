use esp_soc::SocBus;

#[test]
fn ledc_matrix_clock_reset_and_block_wiring() {
    let mut m = esp32h2::machine([0; 6], 4 << 20);
    let b = &mut m.bus;
    assert!(b.pwm_output(4).is_none());
    b.periph.write32(0x6009603c, 1);
    b.periph.write32(0x60096040, 1 << 22); // LEDC_SCLK_EN, SEL=0: XTAL (H2 ledc_ll encoding)
    b.periph.write32(0x60091024, 1 << 4);
    b.periph.write32(0x600080d0, 3);
    b.periph.write32(0x600080a0, 8 | (256 << 5) | (1 << 26));
    b.periph.write32(0x60008008, 64 << 4);
    b.periph.write32(0x6000800c, 1 << 31);
    b.periph.write32(0x60008000, 4 | (1 << 4));
    b.periph.tick(10000);
    assert!(b.pwm_output(4).is_none(), "output-enabled pin has never been routed");
    for (flags, duty) in [(0, 16384), (1 << 9, 16384), (1 << 8, 49151)] {
        b.periph.write32(0x60091564, flags);
        assert_eq!(b.pwm_output(4), Some((125000.0, duty)));
    }
    b.periph.write32(0x6009603c, 0);
    assert!(b.pwm_output(4).is_none());
    b.periph.write32(0x6009603c, 1);
    b.periph.write32(0x60096040, 1 << 22);
    assert_eq!(b.pwm_output(4), Some((125000.0, 49151)));
    // H2 LEDC_SCLK_SEL per hal/esp32h2/include/hal/ledc_ll.h:85-122 (the guest encoding):
    // 0=XTAL, 1=RC_FAST, 2=PLL_DIV (PLL_F96M). Not the C6 table (1=PLL, 2=FOSC, 3=XTAL).
    for (sel, hz) in [(0, 32_000_000.0), (1, 17_500_000.0), (2, 96_000_000.0)] {
        b.periph.write32(0x60096040, (1 << 22) | (sel << 20));
        assert_eq!(b.pwm_output(4), Some((hz / 256.0, 49151)));
    }
    b.periph.write32(0x60096040, 2 << 20); // SCLK_EN clear
    assert!(b.pwm_output(4).is_none());
    b.periph.write32(0x60096040, (1 << 22) | (3 << 20)); // SEL=3: no guest source, clock reads 0
    b.periph.write32(0x6009603c, 3);
    assert!(b.pwm_output(4).is_none());
    b.periph.write32(0x6009603c, 1);
    assert!(b.pwm_output(4).is_none());
}

#[test]
fn mcpwm_matrix_clock_reset_and_block_wiring() {
    for (base, signal, _bit) in [(0x60014000, 87, 0)] {
        let mut m = esp32h2::machine([0; 6], 4 << 20);
        let b = &mut m.bus;
        b.periph.write32(0x6009609c, 1);
        b.periph.write32(0x600960a0, (1 << 22) | (2 << 20));
        b.periph.write32(0x60091024, 1 << 4);
        for (off, value) in [(0, 15), (4, (19999 << 8) | 9), (8, 2 | (1 << 3)), (0x40, 1500), (0x50, 2 | (1 << 4))] {
            b.periph.write32(base + off, value);
        }
        for (flags, duty) in [(0, 4915), (1 << 9, 4915), (1 << 8, 60620)] {
            b.periph.write32(0x60091564, signal | flags);
            assert_eq!(b.pwm_output(4), Some((30.0, duty))); // 96 MHz PLL / 3.2M period (C6: 160 MHz -> 50 Hz)
        }
        // H2 PWM_CLKM_SEL per hal/esp32h2 mcpwm_ll.h:131-135: 0=XTAL, 2=PLL_F96M; 1/3 name no source.
        for (sel, hz) in [(2, 96_000_000.0), (0, 32_000_000.0)] {
            b.periph.write32(0x600960a0, (1 << 22) | (sel << 20) | (3 << 12));
            assert_eq!(b.pwm_output(4), Some((hz / 4.0 / 3_200_000.0, 60620)));
        }
        for sel in [1, 3] {
            b.periph.write32(0x600960a0, (1 << 22) | (sel << 20));
            assert!(b.pwm_output(4).is_none(), "sel {sel} names no H2 MCPWM source");
        }
        b.periph.write32(0x600960a0, 2 << 20);
        assert!(b.pwm_output(4).is_none());
        b.periph.write32(0x600960a0, (1 << 22) | (2 << 20));
        b.periph.write32(0x6009609c, 0);
        assert!(b.pwm_output(4).is_none());
        b.periph.write32(0x6009609c, 1);
        assert_eq!(b.pwm_output(4), Some((30.0, 60620)));
        b.periph.write32(0x6009609c, 3);
        assert!(b.pwm_output(4).is_none());
        b.periph.write32(0x6009609c, 1);
        assert!(b.pwm_output(4).is_none());
    }
}

/// IDF v5.5.4 servo timer (resolution_hz=1_000_000, period_ticks=20000, compare=1500):
/// default source PLL_F96M (clk_tree_defs.h:268) is encoded as pwm_clkm_sel=2 by
/// hal/esp32h2/include/hal/mcpwm_ll.h:134-135 (C6 encodes its PLL_F160M as sel=1,
/// esp32c6 mcpwm_ll.h:133-134); group prescale 2 (mcpwm_private.h:57, pwm_div_num=1,
/// mcpwm_ll.h:154) then timer prescale 48 (timer_prescale=47, mcpwm_ll.h:244-248).
#[test]
fn mcpwm_idf_servo_timer_runs_at_50hz() {
    let mut m = esp32h2::machine([0; 6], 4 << 20);
    let b = &mut m.bus;
    b.periph.write32(0x6009609c, 1);
    b.periph.write32(0x600960a0, (1 << 22) | (2 << 20) | (1 << 12));
    b.periph.write32(0x60091024, 1 << 4);
    for (off, value) in [(4, (19999 << 8) | 47), (8, 2 | (1 << 3)), (0x40, 1500), (0x50, 2 | (1 << 4))] {
        b.periph.write32(0x60014000 + off, value);
    }
    b.periph.write32(0x60091564, 87);
    let out = b.pwm_output(4);
    assert_eq!(out, Some((50.0, 4915)), "IDF-programmed 50 Hz servo timer, got {out:?}");
    let (hz, duty) = out.unwrap();
    let pulse_us = f64::from(duty) / 65535.0 / hz * 1_000_000.0;
    assert!((pulse_us - 1500.0).abs() < 2.0, "1500 us compare pulse, got {pulse_us} us at {hz} Hz");
    b.periph.tick(960_000);
    assert_eq!(b.periph.read32(0x60014010), 10000, "10 ms at 96 MHz CPU = 10000 counts at 1 MHz timer resolution");
}

#[test]
fn ledc_clock_gate_resumes_interrupt_after_reboot() {
    let mut m = esp32h2::machine([0; 6], 4 << 20);
    for boot in 0..2 {
        if boot != 0 { m.reboot(); }
        let p = &mut m.bus.periph;
        let source = 35;   // LEDC is source 35 on the H2 (interrupts.h:53)
        let mask = 1 << (source % 32);
        assert_eq!(p.source_status()[source / 32] & mask, 0);
        p.write32(0x6009603c, 0x1);
        p.write32(0x60096040, 0x500000);
        p.write32(0x600080d0, 0x3);
        p.write32(0x600080a0, 0x4002008);
        p.write32(0x600080c8, 0x1);
        p.tick(4096);
        assert_ne!(p.source_status()[source / 32] & mask, 0);
        p.write32(0x600080cc, 1);
        assert_eq!(p.source_status()[source / 32] & mask, 0);
        p.write32(0x6009603c, 0x0);
        p.tick(4096);
        assert_eq!(p.source_status()[source / 32] & mask, 0);
        p.write32(0x6009603c, 0x1);
        p.tick(4096);
        assert_ne!(p.source_status()[source / 32] & mask, 0, "clock gate must resume interrupts, boot {boot}");
        p.write32(0x600080cc, 1);
        assert_eq!(p.source_status()[source / 32] & mask, 0);
        p.write32(0x60096040, 0x100000);
        p.tick(4096);
        assert_eq!(p.source_status()[source / 32] & mask, 0);
        p.write32(0x60096040, 0x500000);
        p.tick(4096);
        assert_ne!(p.source_status()[source / 32] & mask, 0, "clock gate must resume interrupts, boot {boot}");
        p.write32(0x6009603c, 0x3);
        assert_eq!(p.source_status()[source / 32] & mask, 0, "reset must clear cached interrupt");
        p.write32(0x6009603c, 0x1);
        p.tick(4096);
        assert_eq!(p.source_status()[source / 32] & mask, 0);
    }
}

#[test]
fn mcpwm_clock_gate_resumes_interrupt_after_reboot() {
    let mut m = esp32h2::machine([0; 6], 4 << 20);
    for boot in 0..2 {
        if boot != 0 { m.reboot(); }
        let p = &mut m.bus.periph;
        let source = 49;   // MCPWM0 is source 49 on the H2 (interrupts.h:71)
        let mask = 1 << (source % 32);
        assert_eq!(p.source_status()[source / 32] & mask, 0);
        p.write32(0x6009609c, 0x1);
        p.write32(0x600960a0, 0x600000); // clkm_en | sel=2 (PLL_F96M, H2 mcpwm_ll.h:134-135)
        p.write32(0x60014004, 0x6300);
        p.write32(0x60014008, 0xa);
        p.write32(0x60014110, 0x8);
        p.tick(4096);
        assert_ne!(p.source_status()[source / 32] & mask, 0);
        p.write32(0x6001411c, 8);
        assert_eq!(p.source_status()[source / 32] & mask, 0);
        p.write32(0x6009609c, 0x0);
        p.tick(4096);
        assert_eq!(p.source_status()[source / 32] & mask, 0);
        p.write32(0x6009609c, 0x1);
        p.tick(4096);
        assert_ne!(p.source_status()[source / 32] & mask, 0, "clock gate must resume interrupts, boot {boot}");
        p.write32(0x6001411c, 8);
        assert_eq!(p.source_status()[source / 32] & mask, 0);
        p.write32(0x600960a0, 0x200000);
        p.tick(4096);
        assert_eq!(p.source_status()[source / 32] & mask, 0);
        p.write32(0x600960a0, 0x600000);
        p.tick(4096);
        assert_ne!(p.source_status()[source / 32] & mask, 0, "clock gate must resume interrupts, boot {boot}");
        p.write32(0x6009609c, 0x3);
        assert_eq!(p.source_status()[source / 32] & mask, 0, "reset must clear cached interrupt");
        p.write32(0x6009609c, 0x1);
        p.tick(4096);
        assert_eq!(p.source_status()[source / 32] & mask, 0);
    }
}

#[test]
fn reset_pwm_stays_unscheduled_with_clocks_enabled() {
    use esp_periph::{Device, Dispatch};
    let mut m = esp32h2::machine([0; 6], 4 << 20);
    for boot in 0..2 {
        if boot != 0 { m.reboot(); }
        let p = &mut m.bus.periph;
        assert_eq!(p.ledc.clock(), None);
        assert_eq!(p.mcpwm.clock(), None);
        assert!(p.misc.active_optional.is_empty());
        for addr in [0x6009603c, 0x60096040, 0x6009609c, 0x600960a0] {
            let reset = p.read32(addr);
            p.write32(addr, reset);
            assert!(p.misc.active_optional.is_empty());
        }
        // Exercise both gates even if the reset clock source changes.
        for (addr, value) in [(0x6009603c, 1), (0x60096040, 0x500000),
                              (0x6009609c, 1), (0x600960a0, 0x600000)] {
            p.write32(addr, value);
            assert!(p.misc.active_optional.is_empty());
        }
        assert_ne!(p.ledc.external_clock_hz, 0);
        assert!(p.mcpwm.clock_enabled);
        p.refresh_optional(0x08);   // LEDC block 0x08 on the H2
        p.refresh_optional(0x14);
        assert_eq!(p.ledc.clock(), None);
        assert_eq!(p.mcpwm.clock(), None);
        assert!(p.misc.active_optional.is_empty());
        p.tick(96_000_000);   // 1 emulated second at 96 MHz
        assert!(p.misc.active_optional.is_empty());
        assert_eq!(p.ledc.read(0xc0), 0);
        assert_eq!(p.mcpwm.read(0x114), 0);
    }
}
