//! ESP32-C5 TWAI is CAN FD (IDF v5.5.4 soc_caps.h:529 SOC_TWAI_SUPPORT_FD=1;
//! 2 controllers, reg_base.h:24,26 at 0x6000B000/D000): the node-API driver
//! (esp_driver_twai/esp_twai_onchip.c + hal/twai_hal_v2.c over
//! hal/esp32c5/include/hal/twaifd_ll.h) programs MODE_SETTINGS (+0x04, ENA
//! bit 22, twaifd_reg.h:43) and polls INT_STAT (+0x10, FCSI bit 4,
//! twaifd_reg.h:485) in twaifd_ll_waiting_state_change. These tests drive
//! that sequence through the bus MMIO and the model's host seams.
use esp32c5::periph::Peripherals;
use esp_periph::twai::CanFrame;
use esp_periph::Device as _;

const PCR: u32 = 0x6009_6000;
const TWAI0: u32 = 0x6000_B000;
const TWAI1: u32 = 0x6000_D000;

/// PCR clock/reset sequence the driver runs before HAL init
/// (esp_twai_onchip.c _twai_rcc_clock_ctrl/_twai_rcc_clock_sel ->
/// twaifd_ll_enable_bus_clock/enable_clock/set_clock_source/reset_register,
/// twaifd_ll.h:77-127): FUNC_CLK_SEL=0 (XTAL; default source), CONF
/// CLK_EN + RST pulse, FUNC_CLK_EN (pcr_reg.h:325-367 TWAI0, :369-414 TWAI1).
fn pcr_enable(p: &mut Peripherals, ctrl: usize) {
    let conf = PCR + 0x28 + 8 * ctrl as u32;
    let func = conf + 4;
    p.write32(func, 0); // TWAI_CLK_SRC_XTAL: func_clk_sel bit 20 = 0
    p.write32(conf, 1 | 2); // CLK_EN | RST_EN
    p.write32(conf, 1); // RST_EN release
    p.write32(func, 1 << 22); // FUNC_CLK_EN
}

/// The HAL init+start sequence (twai_hal_init/twai_hal_start,
/// twai_hal_v2.c:15-45,94-99) with `mode` extra MODE_SETTINGS bits; ends
/// with ENA set. Returns nothing: the FCSI poll is the caller's assert.
fn hal_start(p: &mut Peripherals, base: u32, extra_mode: u32) {
    p.write32(base + 0x04, 1); // MODE_SETTINGS.RST (twaifd_ll_reset)
    let mode = (1 << 3) | (1 << 4) | (1 << 9) | extra_mode; // AFM|FDE|RXBAM
    p.write32(base + 0x04, mode);
    p.write32(base + 0x14, 0xfff); // INT_ENA_SET: every INT_STAT bit
    p.write32(base + 0x24, 3 | 8 << 7 | 4 << 13 | 5 << 19 | 2 << 27); // BTR
    p.write32(base + 0x28, 1 | 1 << 7 | 1 << 13 | 5 << 19 | 1 << 27); // BTR_FD
    p.write32(base + 0x04, mode | (1 << 22)); // ENA
}

#[test]
fn twai_fd_driver_enable_poll_completes() {
    let mut p = Peripherals::new([0; 6]);
    pcr_enable(&mut p, 0);
    pcr_enable(&mut p, 1);
    // DEVICE_ID (twaifd_reg.h:17): 51965 (0xCAFD), ver_major 2, ver_minor 4.
    assert_eq!(p.read32(TWAI0), 0x0204_cafd, "TWAI0 DEVICE_ID");
    assert_eq!(p.read32(TWAI1), 0x0204_cafd, "TWAI1 DEVICE_ID");
    // twai_hal_start -> twaifd_ll_waiting_state_change polls INT_STAT.FCSI.
    hal_start(&mut p, TWAI0, 0);
    assert_ne!(p.read32(TWAI0 + 0x10) & (1 << 4), 0, "FCSI latched on enable: driver poll completes");
    assert_ne!(p.read32(TWAI0 + 0x04) & (1 << 22), 0, "MODE_SETTINGS.ENA readback");
    assert_eq!(p.twai[0].fd.bitrate_hz(80_000_000), 1_000_000, "BTR: 80 MHz / (5 * 16)");
    assert_eq!(p.twai[0].fd.data_bitrate_hz(80_000_000), 4_000_000, "BTR_FD: 80 MHz / (5 * 4)");
}

/// Read one RX frame word-by-word from RX_DATA (+0x6c, auto-advance under
/// RXBAM) as twaifd_ll_get_rx_frame does, and parse it back.
fn read_rx(p: &mut Peripherals, base: u32) -> (u32, u32, Vec<u8>) {
    let w0 = p.read32(base + 0x6c);
    let mut words = vec![w0];
    for _ in 0..((w0 >> 11) & 0x1f) {
        words.push(p.read32(base + 0x6c));
    }
    let len = usize::from(match (w0 & 0xf) as u8 {
        d @ 9..=15 if w0 >> 7 & 1 != 0 => esp_periph::twai::dlc2len_fd(d),
        d => d.min(8),
    });
    let mut data = Vec::new();
    for w in &words[4..] {
        data.extend_from_slice(&w.to_le_bytes());
    }
    data.truncate(len);
    (w0, words[1], data)
}

#[test]
fn twai_fd_tx_drains_and_rx_injects_at_both_controllers() {
    let mut p = Peripherals::new([0; 6]);
    for ctrl in 0..2 {
        let base = if ctrl == 0 { TWAI0 } else { TWAI1 };
        pcr_enable(&mut p, ctrl);
        hal_start(&mut p, base, 0);
        assert_ne!(p.read32(base + 0x10) & (1 << 4), 0, "ctrl {ctrl}: FCSI poll completes");
        // Guest TX: TXT buffer 0 format/identifier/data, then READY
        // (twaifd_ll_set_tx_buffer_and_transmit; TXT at +0x100, TX_COMMAND
        // +0x74 TXCR|TXB1, twaifd_reg.h TX_COMMAND_TXTB_INFO).
        p.write32(base + 0x100, 3); // format: DLC 3, classic std
        p.write32(base + 0x104, 0x100 << 18);
        p.write32(base + 0x110, u32::from_le_bytes([1, 2, 3, 0]));
        p.write32(base + 0x74, 2 | (1 << 8));
        assert_eq!(p.twai[ctrl].fd.take_tx(), vec![CanFrame::new(0x100, false, &[1, 2, 3])], "ctrl {ctrl}: TX drains to the host seam");
        // Peer RX through receive(): classic frame lands in the RX window.
        let peer = CanFrame::new(0x123, false, &[0xab, 0xcd]);
        assert!(p.twai[ctrl].fd.receive(&peer), "ctrl {ctrl}: started controller takes the peer frame");
        let (w0, idw, data) = read_rx(&mut p, base);
        assert_eq!(w0 & 0xf, 2, "ctrl {ctrl}: classic DLC on the format word");
        assert_eq!(idw >> 18, 0x123, "ctrl {ctrl}: identifier word");
        assert_eq!(data, [0xab, 0xcd], "ctrl {ctrl}: payload through RX_DATA");
        // FD peer frame (>8 bytes) is taken: the FD-capable side of the ABI.
        let mut fd_data = [0u8; 64];
        fd_data[..20].fill(3);
        let fd = CanFrame { id: 0x1abc, ext: true, rtr: false, fd: true, brs: false, len: 20, data: fd_data };
        assert!(p.twai[ctrl].fd.receive(&fd), "ctrl {ctrl}: FD frame taken on the FD controller");
        let (w0, idw, data) = read_rx(&mut p, base);
        assert_eq!(w0 & 0xf, 11, "ctrl {ctrl}: 20 bytes is FD DLC 11");
        assert_eq!(idw & 0x1fff_ffff, 0x1abc, "ctrl {ctrl}: extended identifier");
        assert_eq!(data, vec![3u8; 20], "ctrl {ctrl}: FD payload");
    }
}

#[test]
fn twai_fd_pcr_gate_and_reset_pulse() {
    let mut p = Peripherals::new([0; 6]);
    // Unclocked: DEVICE_ID reads 0 and MODE_SETTINGS writes are dropped.
    assert_eq!(p.read32(TWAI0), 0, "unclocked TWAI0 reads zero");
    p.write32(TWAI0 + 0x04, (1 << 22) | (1 << 4));
    assert_eq!(p.twai[0].fd.read(0x04) & (1 << 22), 0, "unclocked writes dropped");
    // CLK_EN alone is not enough: FUNC_CLK_EN is the second gate.
    p.write32(PCR + 0x28, 1);
    assert!(!p.twai[0].clock_on(), "bus clock without function clock stays gated");
    assert_eq!(p.read32(TWAI0), 0);
    p.write32(PCR + 0x2c, 1 << 22);
    assert!(p.twai[0].clock_on());
    assert_eq!(p.read32(TWAI0), 0x0204_cafd);
    // Start, then pulse PCR RST_EN: the controller resets (ENA clears).
    hal_start(&mut p, TWAI0, 0);
    assert_ne!(p.read32(TWAI0 + 0x04) & (1 << 22), 0);
    p.write32(PCR + 0x28, 1 | 2); // CLK_EN | RST_EN held
    assert_eq!(p.read32(TWAI0 + 0x04) & (1 << 22), 0, "RST_EN pulse resets the controller");
    p.write32(PCR + 0x28, 1); // release: still clocked, still reset state
    assert_eq!(p.read32(TWAI0), 0x0204_cafd);
    assert_eq!(p.read32(TWAI0 + 0x04) & (1 << 22), 0);
}
