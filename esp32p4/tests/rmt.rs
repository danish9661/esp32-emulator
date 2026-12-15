//! P4 RMT TX through the full register map (block 0x500a2 at 0x500A2000,
//! DR_REG_RMT_BASE = HPPERIPH0 + 0xA2000, IDF v5.5.4
//! register/hw_ver1/soc/reg_base.h:66): symbols in channel memory (CH0) and through the
//! APB FIFO (CH1, as the guest driver fills it), START via CONF0, completion delivered to
//! the board on the routed pins (signals RMT_SIG_PAD_OUT0+n = 246+n,
//! soc/esp32p4/include/soc/gpio_sig_map.h:461-468) with TX_END raising source 43
//! (ETS_RMT_INTR_SOURCE, soc/interrupts.h:62). Mirrors esp32h2/tests/rmt.rs on the P4
//! offsets (CONF0 +0x20 with div_cnt [15:8] and mem_size [19:16], rmt_reg.h:113,173,180;
//! INT_ENA +0x78) and its 360 MHz CPU at 4 cycles per RMT tick (80 MHz PLL_F80M base,
//! clk_tree_defs.h:247).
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
        "p4-rmt-test"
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
fn rmt_channels_deliver_colours_and_raise_p4_interrupts() {
    const RMT: u32 = 0x500A_2000;
    const GPIO: u32 = 0x500E_0000;
    const IO_MUX: u32 = 0x500E_1000;
    let mut m = esp32p4::machine([0; 6], 4 * 1024 * 1024);
    let state = Arc::new(Mutex::new(State::default()));
    m.bus.board = Box::new(Board(state.clone()));
    m.bus.attach_board_devices();
    let colour = 0x341256u32;
    for ch in 0..2u32 {
        let pin = 5 + ch;
        // Route RMT_SIG_PAD_OUT0+ch to the pin: IO_MUX pad function 1 (GPIO) at
        // IO_MUX+4+4*pin (io_mux_reg.h MCU_SEL), FUNCn_OUT_SEL_CFG at GPIO+0x558+4*pin
        // (gpio_reg.h:9764) carrying signal 246+ch.
        m.bus.write32(IO_MUX + 4 + pin * 4, 1 << 12).unwrap();
        m.bus.write32(GPIO + 0x558 + pin * 4, 246 + ch).unwrap();
        if ch == 0 {
            // Carrier duty is storage in the shared model (siblings parity): low/high
            // periods at CARRIER_DUTY [15:0]/[31:16] (rmt_reg.h:2299).
            m.bus.write32(RMT + 0x80, 64 | (64 << 16)).unwrap();
            assert_eq!(m.bus.read32(RMT + 0x80).unwrap(), 64 | (64 << 16), "carrier duty reads back");
            for bit in 0..24 {
                let (high, low) = if colour & (1 << (23 - bit)) != 0 { (64, 32) } else { (32, 64) };
                m.bus.write32(RMT + 0x800 + ch * 48 * 4 + bit * 4, 0x8000 | high | low << 16).unwrap();
            }
            m.bus.write32(RMT + 0x800 + ch * 48 * 4 + 24 * 4, 0).unwrap(); // end marker
        } else {
            // The guest driver's fill path: APB_MEM_RST, then symbols through CHnDATA
            // (+0x4 for CH1, rmt_reg.h:29) and the end marker.
            m.bus.write32(RMT + 0x24, 1 << 2).unwrap();
            for bit in 0..24 {
                let (high, low) = if colour & (1 << (23 - bit)) != 0 { (64, 32) } else { (32, 64) };
                m.bus.write32(RMT + 0x4, 0x8000 | high | low << 16).unwrap(); // every symbol pushes CH1DATA
            }
            m.bus.write32(RMT + 0x4, 0).unwrap();
        }
        m.bus.write32(RMT + 0x78, 1 << ch).unwrap(); // INT_ENA: TX_END ch
        m.bus.write32(RMT + 0x20 + ch * 4, 1 | 1 << 8 | 1 << 16).unwrap(); // CONF0: start, div 1, one block
        for _ in 0..(24 * 96 * 4) / 32 + 2 {   // 2304 RMT ticks at 4 CPU cycles/tick (360/80 MHz base model)
            m.bus.tick(32);
        }
        let s = esp32p4::periph::src::RMT;
        assert_ne!(m.bus.periph.source_status()[s / 32] & (1 << (s % 32)), 0, "TX_END on channel {ch}");
        assert_eq!(m.bus.read32(RMT + 0x70).unwrap() & (1 << ch), 1 << ch, "INT_RAW TX_END ch{ch}");
        m.bus.write32(RMT + 0x7c, 1 << ch).unwrap(); // INT_CLR
        assert_eq!(m.bus.periph.source_status()[s / 32] & (1 << (s % 32)), 0, "INT_CLR drops the source");
    }
    assert_eq!(
        state.lock().unwrap().frames,
        [(5, vec![[0x12, 0x34, 0x56]]), (6, vec![[0x12, 0x34, 0x56]])]
    );
    assert_eq!(m.bus.read32(RMT + 0xcc).unwrap(), 0x0220_1111, "P4 DATE (rmt_reg.h:2866 default 35655953)");
}
