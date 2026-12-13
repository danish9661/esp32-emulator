//! ETM source counters and GPIO bindings at the shared-model level: exact fire counts for
//! long ticks (the chip glue in esp32c6/esp32p4 turns these into channel dispatches; their
//! register-level routing tests live in those crates), the GPIO_EXT binding registers, and a
//! minimal event->task routing harness over the public API.
use esp_periph::{Device, Etm, EtmLayout, EtmTask, Gpio, Mcpwm, Systimer, TimerGroup};

/// Autoreload alarms: the interrupt callback fires once per long tick (unchanged), while the
/// counter the ETM glue drains sees every match the tick crossed.
#[test]
fn timg_alarm_fires_counts_every_autoreload_match() {
    let mut g = TimerGroup::new();
    // T0: EN | INC | AUTORELOAD | ALARM_EN, prescaler field 80 (divisor 80).
    Device::write(&mut g, 0x0, (1 << 31) | (1 << 30) | (1 << 29) | (1 << 10) | (80 << 13));
    Device::write(&mut g, 0x10, 100);                        // alarm = 100
    Device::write(&mut g, 0x18, 0);                          // reload = 0
    Device::write(&mut g, 0x20, 0);                          // count = load
    Device::tick(&mut g, 80 * 350);                          // 350 counter steps: alarms at 100/200/300
    assert_eq!(g.t[0].alarm_fires, 3);
    assert_ne!(g.int_raw & 1, 0, "interrupt bit still raised once");
    Device::tick(&mut g, 80 * 100);                          // one more period
    assert_eq!(g.t[0].alarm_fires, 4);
    g.t[0].alarm_fires = 0;                                  // the glue's drain (counter sits at 50)
    Device::tick(&mut g, 80 * 49);
    assert_eq!(g.t[0].alarm_fires, 0);
}

/// One-shot alarms count once, including the armed-behind-the-counter case.
#[test]
fn timg_one_shot_alarm_fires_once() {
    let mut g = TimerGroup::new();
    Device::write(&mut g, 0x0, (1 << 31) | (1 << 30) | (1 << 10) | (80 << 13));
    Device::write(&mut g, 0x10, 0);                          // alarm at the counter: fires at once
    Device::write(&mut g, 0x18, 0);
    Device::write(&mut g, 0x20, 0);
    Device::tick(&mut g, 80 * 10);
    assert_eq!(g.t[0].alarm_fires, 1);
    Device::tick(&mut g, 80 * 10);
    assert_eq!(g.t[0].alarm_fires, 1, "ALARM_EN cleared itself");
}

/// Systimer period targets count every period crossed; one-shots count once.
#[test]
fn systimer_etm_fires_count_periods() {
    let mut s = Systimer::new();
    Device::write(&mut s, 0x0, (1 << 30) | (1 << 24));
    Device::write(&mut s, 0x34, (1 << 30) | 100);            // period mode, period 100
    Device::write(&mut s, 0x50, 1);                          // COMP0_LOAD: arm, period_start = now
    Device::tick(&mut s, 350);
    assert_eq!(s.etm_fires[0], 3);
    assert_ne!(s.int_raw & 1, 0);
}

/// MCPWM TEZ/TEP and comparator matches count crossings over a multi-period tick.
#[test]
fn mcpwm_etm_fires_count_wraps_and_compares() {
    let mut pwm = Mcpwm::new(87, 8);
    pwm.clock_enabled = true;
    pwm.source_hz = 80_000_000;
    Device::write(&mut pwm, 0, 15);                          // group prescale 16
    Device::write(&mut pwm, 4, (99 << 8) | 9);               // period 100, timer prescale 10
    Device::write(&mut pwm, 0x3c, 1);
    Device::write(&mut pwm, 0x40, 50);                       // compare A = 50
    pwm.etm_cmpr_up(0, 0);                                   // latch it now (ETM CMPR0_A_UP)
    Device::write(&mut pwm, 8, 2 | (1 << 3));                // up-count, start
    // wrap = 160 * 100 = 16000 source ticks at 80 MHz = 16000 Apb ticks here.
    Device::tick(&mut pwm, 16_000 * 2 + 8_000);
    assert_eq!(pwm.etm_fires[0], 2, "TEZ per wrap");
    assert_eq!(pwm.etm_fires[3], 2, "TEP per wrap (up-counting model)");
    assert_eq!(pwm.etm_fires[6], 3, "TEA: two wraps plus the partial period crossing 50");
    // Tasks: sync restarts the phase, period-up reloads the pending period, compare-up latches.
    pwm.etm_sync(0);
    assert_eq!(Device::read(&mut pwm, 0x10), 0);
    Device::write(&mut pwm, 0x40, 25);
    pwm.etm_cmpr_up(0, 0);
    Device::write(&mut pwm, 4, (199 << 8) | 9);
    pwm.etm_period_up(0);
    assert_eq!(Device::read(&mut pwm, 0x10), 0);
}

/// GPIO_EXT ETM bindings: event channels select an enabled pin per channel, task channels
/// select per pin; a CPU-driven edge on a bound pin is recorded for the ETM glue even though
/// no matrix input routes it.
#[test]
fn gpio_etm_bindings_and_cpu_edge_recording() {
    let mut g = Gpio::new();
    g.etm = true;
    // Event ch0 <- pin 3 (sel 3, en bit 7); task: pin 2 -> channel 0 set/clear/toggle family.
    Device::write(&mut g, 0x0f60, 0x80 | 3);
    assert_eq!(Device::read(&mut g, 0x0f60), 0x80 | 3);
    Device::write(&mut g, 0x0fa0, 1 << 16);                  // pin 2: en, channel 0
    assert_eq!(Device::read(&mut g, 0x0fa0), 1 << 16);
    // Pin 3 as input-output driven low then high by the CPU: both edges recorded.
    Device::write(&mut g, 0x24, 1 << 3);                     // ENABLE_W1TS pin 3
    Device::write(&mut g, 0x0c, 1 << 3);                     // OUT_W1TC pin 3 (was idle high)
    Device::write(&mut g, 0x08, 1 << 3);                     // OUT_W1TS pin 3
    assert!(g.input_changes.contains(&(3, false)), "{:?}", g.input_changes);
    assert!(g.input_changes.contains(&(3, true)), "{:?}", g.input_changes);
    let (rise, n) = g.etm_event_ids(3, true);
    assert_eq!(&rise[..n], &[1, 17]);
    let (fall, n) = g.etm_event_ids(3, false);
    assert_eq!(&fall[..n], &[9, 17]);
    assert_eq!(g.etm_event_ids(4, true).1, 0);
    // Task actions drive pin 2's out word (visible once enabled).
    Device::write(&mut g, 0x24, 1 << 2);
    assert!(g.etm_gpio_task(0, 0));
    assert!(g.out & (1 << 2) != 0 && g.changes.contains(&(2, true)));
    assert!(g.etm_gpio_task(0, 2));
    assert!(g.out & (1 << 2) == 0);
    assert!(g.etm_gpio_task(0, 1));
    assert_eq!(g.out & (1 << 2), 0);
    assert!(!g.etm_gpio_task(1, 0), "no pin bound to channel 1");
    // Without `etm` the same registers are plain RAM and no task fires (S3/C3 behaviour).
    let mut plain = Gpio::new();
    Device::write(&mut plain, 0x0f60, 0x80 | 3);
    assert_eq!(plain.etm_event_ids(3, true).1, 0);
    assert!(!plain.etm_gpio_task(0, 0));
}

/// Routing harness over the public API, mirroring the chip glue: an enabled channel routes,
/// a disabled one does not, and an unmodelled enabled channel is flagged for the warning.
#[test]
fn etm_routing_disabled_and_unmodelled() {
    let mut e = Etm::new(EtmLayout::C6);
    let mut g = Gpio::new();
    g.etm = true;
    Device::write(&mut g, 0x0fa0, 1 << 16);                  // pin 2 -> task ch0
    Device::write(&mut g, 0x24, 1 << 2);
    // ch0: GPTimer0 alarm (48) -> GPIO_TASK_CH0_TOGGLE (17); ch1: LEDC event (25) -> toggle.
    for (ch, evt, task) in [(0u32, 48u32, 17u32), (1, 25, 18)] {
        Device::write(&mut e, 0x18 + 8 * ch, evt);
        Device::write(&mut e, 0x18 + 8 * ch + 4, task);
    }
    Device::write(&mut e, 0x04, 1);                          // enable ch0 only -> modelled, quiet
    assert_eq!(e.warned, 0);
    let run = |e: &mut Etm, g: &mut Gpio, evt: u16| {
        let (tasks, n) = e.take_tasks(evt);
        for &tid in &tasks[..n] {
            match e.decode_task(tid) {
                Some(EtmTask::GpioToggle(ch)) => { g.etm_gpio_task(ch, 2); }
                Some(EtmTask::GpioSet(ch)) => { g.etm_gpio_task(ch, 0); }
                Some(EtmTask::GpioClear(ch)) => { g.etm_gpio_task(ch, 1); }
                _ => {}
            }
        }
    };
    run(&mut e, &mut g, 48);
    assert!(g.out & (1 << 2) != 0);
    run(&mut e, &mut g, 48);
    assert!(g.out & (1 << 2) == 0);
    Device::write(&mut e, 0x08, 1);                          // disable ch0
    run(&mut e, &mut g, 48);
    assert!(g.out & (1 << 2) == 0, "disabled channel must not fire");
    Device::write(&mut e, 0x04, 1 << 1);                     // enable the LEDC-event channel
    assert_eq!(e.warned >> 1 & 1, 1, "unmodelled event on an enabled channel warns");
    run(&mut e, &mut g, 25);
    assert!(g.out & (1 << 2) == 0, "unmodelled event has no source here to fire");
}
