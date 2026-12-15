//! H21 RMT TX through the compact register map (block 0x07 at 0x60007000): symbols in
//! channel memory, START via CONF0, completion delivered to the board on the routed
//! pin (signals RMT_SIG_OUT0+n, esp32h21/src/bus.rs) with TX_END raising source 49.
use emu_core::Bus;
use esp_soc::BoardModel;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct State {
    frames: Vec<(u8, Vec<[u8; 3]>)>,
}
struct Board(Arc<Mutex<State>>);
impl BoardModel for Board {
    fn name(&self) -> &'static str {
        "h21-rmt-test"
    }
    fn rmt_frame(&mut self, pin: u8, bits: &[bool]) {
        let mut chain = esp_soc::devices::Ws2812Chain::new(bits.len() / 24);
        chain.from_bits(bits);
        if chain.updates != 0 {
            self.0.lock().unwrap().frames.push((pin, chain.leds));
        }
    }
}

#[test]
fn rmt_channels_deliver_colours_and_raise_h21_interrupts() {
    const RMT: u32 = 0x6000_7000;   // DR_REG_RMT_BASE (reg_base.h:14) on the H21
    let mut m = esp32h21::machine([0; 6], 4 * 1024 * 1024);
    let state = Arc::new(Mutex::new(State::default()));
    m.bus.board = Box::new(Board(state.clone()));
    m.bus.attach_board_devices();
    m.bus.periph.intmtx.map[esp32h21::periph::src::RMT] = 5;
    for ch in 0..2u32 {
        let pin = 5 + ch;
        // Route RMT_SIG_OUT0+ch to the pin: IO_MUX function 1 (0x60090004+4*pin),
        // GPIO func_out_sel (0x60091554+4*pin), as pin_transport.rs routes I2C.
        m.bus.write32(0x6009_1ad4 + pin * 4, esp32h21::bus::RMT_SIG_OUT0 + ch).unwrap();   // H21 FUNC_OUT at GPIO+0xad4
        m.bus.write32(0x6009_0000 + pin * 4, 1 << 12).unwrap();   // H21 pads from +0x0
        let colour = 0x341256u32;
        for bit in 0..24 {
            let (high, low) = if colour & (1 << (23 - bit)) != 0 { (64, 32) } else { (32, 64) };
            m.bus.write32(RMT + 0x400 + ch * 48 * 4 + bit * 4, 0x8000 | high | low << 16).unwrap();
        }
        m.bus.write32(RMT + 0x400 + ch * 48 * 4 + 24 * 4, 0).unwrap(); // end marker
        m.bus.write32(RMT + 0x40, 1 << ch).unwrap(); // INT_ENA: TX_END ch
        m.bus.write32(RMT + 0x10 + ch * 4, 1 | 1 << 8 | 1 << 16).unwrap(); // CONF0: start, /1, one block
        for _ in 0..(24 * 96 * 3 + 1) / 32 + 2 {   // 2304 RMT ticks at 3 CPU cycles/tick (96/32 MHz)
            m.bus.tick(32);
        }
        let s = esp32h21::periph::src::RMT;
        assert_ne!(m.bus.periph.source_status()[s / 32] & (1 << (s % 32)), 0, "TX_END on channel {ch}");
        m.bus.periph.refresh_lines();
        assert_ne!(m.bus.periph.intc.lines.level & (1 << 5), 0);
        m.bus.write32(RMT + 0x44, 1 << ch).unwrap(); // INT_CLR
        m.bus.periph.refresh_lines();
        assert_eq!(m.bus.periph.intc.lines.level & (1 << 5), 0);
        assert_eq!(m.bus.periph.source_status()[s / 32] & (1 << (s % 32)), 0);
    }
    assert_eq!(
        state.lock().unwrap().frames,
        [(5, vec![[0x12, 0x34, 0x56]]), (6, vec![[0x12, 0x34, 0x56]])]
    );
}
