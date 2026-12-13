//! LCD i80 burst delivery on ESP32-S3 (LCD_CAM block 0x41 at 0x6004_1000): the guest
//! writes LCD_CMD_VAL (+0x28) and USER START|LCD_CMD|CMD_2_CYCLE_EN (+0x14, bits
//! 27/26/31; IDF v5.5.4 soc/lcd_cam_reg.h:493-527,726-736), data bytes reach
//! `lcd_fifo` via `lcd_push_data_byte` (the direct model path) or the GDMA
//! out-channel on trigger 5, and ticks deliver [(cmd, DC=0), (data..., DC=1)] in
//! order to the board's `lcd_i80` hook — never as RGB frames. Idle (neither i80
//! nor RGB running) does no work.
use emu_core::Bus;
use esp_soc::board::BoardModel;
use std::sync::{Arc, Mutex};

const LCD_CAM: u32 = 0x6004_1000; // PERIPH_BASE (0x6000_0000) + 0x41_000
const DRAM_LOW: u32 = 0x3FC8_8000;

type I80Log = Arc<Mutex<Vec<(u8, bool)>>>;

#[derive(Clone, Default)]
struct Recorder {
    i80: I80Log,
    frames: Arc<Mutex<usize>>,
}

impl BoardModel for Recorder {
    fn name(&self) -> &'static str { "lcd-i80-recorder" }
    fn lcd_i80(&mut self, byte: u8, dc: bool) { self.i80.lock().unwrap().push((byte, dc)); }
    fn lcd_frame(&mut self, _w: u32, _h: u32, _rgb565: &[u8]) { *self.frames.lock().unwrap() += 1; }
}

fn machine() -> (esp32s3::Machine, I80Log, Arc<Mutex<usize>>) {
    let mut m = esp32s3::machine([0; 6]);
    let rec = Recorder::default();
    let (i80, frames) = (rec.i80.clone(), rec.frames.clone());
    m.bus.board = Box::new(rec);
    (m, i80, frames)
}

/// 100k cycles is far past the 512-byte due batch at the default 1x1 geometry
/// (frame_cycles = 1), so the whole queued burst clocks out in one step.
fn tick(m: &mut esp32s3::Machine, cycles: u32) {
    m.bus.tick(cycles);
    m.bus.flush_ticks();
}

#[test]
fn i80_burst_delivers_cmd_then_data_once_in_order() {
    let (mut m, log, frames) = machine();
    m.bus.write32(LCD_CAM + 0x28, 0x2c).unwrap(); // LCD_CMD_VAL
    m.bus.write32(LCD_CAM + 0x14, (1 << 27) | (1 << 26) | (1 << 31)).unwrap(); // START|CMD|2_CYCLE
    assert!(m.bus.periph.lcd_cam.lcd_i80_running());
    assert!(m.bus.periph.lcd_cam.lcd_cmd_phase, "command phase pending");
    for b in [0xaa, 0xbb, 0xcc] { m.bus.periph.lcd_cam.lcd_push_data_byte(b); }
    tick(&mut m, 100_000);
    assert_eq!(*log.lock().unwrap(), [(0x2c, false), (0xaa, true), (0xbb, true), (0xcc, true)]);
    assert_eq!(*frames.lock().unwrap(), 0, "i80 bytes are not RGB frames");
    assert!(m.bus.periph.lcd_cam.lcd_fifo.is_empty());
    assert!(!m.bus.periph.lcd_cam.lcd_cmd_phase, "emitted command ends the phase");
    tick(&mut m, 100_000);
    assert_eq!(log.lock().unwrap().len(), 4, "command emitted once; nothing re-delivered");
}

#[test]
fn i80_burst_tops_fifo_from_gdma_out_trigger5() {
    let (mut m, log, frames) = machine();
    const DESC: u32 = DRAM_LOW + 0x1000;
    const INPUT: u32 = DRAM_LOW + 0x1100;
    m.bus.write32(INPUT, 0x4433_2211).unwrap();
    // dw0 = size[11:0] | length[23:12] | suc_eof[30] | owner[31] (dma_descriptor_t).
    m.bus.write32(DESC, (1 << 31) | (1 << 30) | (4 << 12) | 4).unwrap();
    m.bus.write32(DESC + 4, INPUT).unwrap();
    m.bus.write32(DESC + 8, 0).unwrap();
    let ch = &mut m.bus.periph.gdma.out[0];
    ch.running = true; ch.peri_sel = 5; ch.desc = DESC; // LCD on GDMA trigger 5
    m.bus.write32(LCD_CAM + 0x28, 0x2c).unwrap();
    m.bus.write32(LCD_CAM + 0x14, (1 << 27) | (1 << 26)).unwrap(); // START|CMD, 1-cycle
    tick(&mut m, 100_000);
    assert_eq!(*log.lock().unwrap(), [(0x2c, false), (0x11, true), (0x22, true), (0x33, true), (0x44, true)]);
    assert_eq!(*frames.lock().unwrap(), 0, "GDMA i80 bytes are not RGB frames");
    assert!(!m.bus.periph.gdma.out[0].running, "single descriptor completed");
    assert_ne!(m.bus.periph.gdma.out[0].int_raw & (1 << 3), 0, "OUT_TOTAL_EOF");
}

#[test]
fn lcd_idle_does_no_work() {
    let (mut m, log, frames) = machine();
    m.bus.periph.lcd_cam.lcd_push_data_byte(0x99);
    tick(&mut m, 100_000);
    assert!(log.lock().unwrap().is_empty());
    assert_eq!(*frames.lock().unwrap(), 0);
    assert_eq!(m.bus.periph.lcd_cam.lcd_fifo.len(), 1, "queued byte stays queued while idle");
}
