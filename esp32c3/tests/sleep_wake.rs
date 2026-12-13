//! C3 timer wake from the waiting (WFI) halt: a systimer comparator interrupt
//! wakes the core and vectors to the trap handler, the same mechanism the C6
//! `irq_tick::sleeping_core_wakes_when_the_timer_source_changes` cell proves.
//! Light/deep entry itself is mounted in `esp32c3/src/sleep.rs` (see
//! `tests/sleep_entry.rs`); the waiting halt is what guest sleep code parks in.
use esp32c3::periph::src;

fn alarm(bus: &mut esp32c3::bus::SocBus) {
    // Shared Systimer model's comparator 0, ten 16-MHz ticks from reset.
    let s = &mut bus.periph.systimer;
    s.conf = (1 << 30) | (1 << 24);
    s.target[0] = 10;
    s.armed[0] = true;
    s.int_ena = 1;
    bus.periph.intc.map[src::SYSTIMER_T0] = 3;
    bus.periph.intc.lines.enable = 1 << 3;
    bus.periph.intc.lines.pri[3] = 1;
}

#[test]
fn waiting_core_wakes_when_the_systimer_source_changes() {
    let mut m = esp32c3::machine([0; 6], 1024);
    alarm(&mut m.bus);
    let entry = esp32c3::bus::IRAM_LOW;
    // addi s0,s0,1; jal zero,-4. The trap handler is a deterministic counter.
    m.bus.load_bytes(entry, &[0x13, 0x04, 0x14, 0x00, 0x6f, 0xf0, 0xdf, 0xff]).unwrap();
    m.cores[0].pc = entry;
    m.cores[0].mtvec = entry;
    m.cores[0].mstatus |= 8;
    m.cores[0].waiting = true;
    m.max_cycles = 256;
    m.run(256);
    assert_eq!(m.cores[0].mcause, 0x8000_0003);
    assert!(!m.cores[0].waiting);
    assert!(m.cores[0].retired_count > 0);
    assert!(m.cores[0].x[8] > 0);
}
