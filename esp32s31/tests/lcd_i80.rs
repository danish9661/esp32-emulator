//! LCD i80 burst delivery on ESP32-S31 (LCD_CAM block at 0x2039_6000,
//! DR_REG_LCDCAM_BASE, IDF v6.1 lcd_cam_reg.h): the guest writes
//! LCD_FIRST_CMD_VAL (+0x2c, "first cmd cycle") and LCD_LATTER_CMD_VAL (+0x30)
//! and USER START|LCD_CMD|CMD_2_CYCLE_EN (+0x14, bits 27/26/31), data bytes
//! reach `lcd_fifo` via `lcd_push_data_byte`, and ticks deliver
//! [(cmd, DC=0), (data..., DC=1)] in order to the board's `lcd_i80` hook.
//! The S3 map's single LCD_CMD_VAL at +0x28 does not exist here (+0x28 is
//! LCD_RGB_CTRL). The HP_SYS_CLKRST LCDCAM_CTRL0 gate word (0x2058_714c,
//! APB_CLK_EN|SYS_CLK_EN) must be written before the block answers.
//! DMA topping is wired on the AXI-GDMA trigger 0 (LCD0/CAM0,
//! gdma_channel.h:26-27,58-59): the OUT tests below mirror the S3
//! trigger-5 topping sub-test (descriptor bytes follow the DC=0 command
//! bytes), and the camera test mirrors the S3 `dma_cam_step` scatter into
//! guest IN descriptors (REC_DATA_BYTELEN EOF and VS_EOF finish variants).
use emu_core::Bus;
use esp_soc::board::BoardModel;
use std::sync::{Arc, Mutex};

const LCD_CAM: u32 = 0x2039_6000;
const LCDCAM_CLOCK: u32 = 0x2058_714c; // HP_SYS_CLKRST LCDCAM_CTRL0 (BASE+0x14c)

type I80Log = Arc<Mutex<Vec<(u8, bool)>>>;

type FrameLog = Arc<Mutex<Vec<(u32, u32, Vec<u8>)>>>;

#[derive(Clone, Default)]
struct Recorder {
    i80: I80Log,
    frames: FrameLog,
    camera: Option<std::sync::Arc<Vec<u8>>>,
    cam_queries: Arc<Mutex<usize>>,
}

impl BoardModel for Recorder {
    fn name(&self) -> &'static str {
        "lcd-i80-recorder"
    }
    fn lcd_i80(&mut self, byte: u8, dc: bool) {
        self.i80.lock().unwrap().push((byte, dc));
    }
    fn lcd_frame(&mut self, w: u32, h: u32, rgb565: &[u8]) {
        self.frames.lock().unwrap().push((w, h, rgb565.to_vec()));
    }
    fn camera_frame(&mut self) -> Option<(u32, u32, std::sync::Arc<Vec<u8>>)> {
        *self.cam_queries.lock().unwrap() += 1;
        self.camera.clone().map(|f| (4, 2, f))
    }
}

fn machine() -> (esp32s31::Machine, I80Log, FrameLog) {
    let mut m = esp32s31::machine([0; 6], 1 << 20);
    let rec = Recorder::default();
    let (i80, frames) = (rec.i80.clone(), rec.frames.clone());
    m.bus.board = Box::new(rec);
    m.bus.write32(LCDCAM_CLOCK, 0b101).unwrap(); // APB_CLK_EN | SYS_CLK_EN
    (m, i80, frames)
}

fn machine_with_camera(frame: Vec<u8>) -> (esp32s31::Machine, I80Log, FrameLog, Arc<Mutex<usize>>) {
    let mut m = esp32s31::machine([0; 6], 1 << 20);
    let rec = Recorder { camera: Some(std::sync::Arc::new(frame)), ..Recorder::default() };
    let (i80, frames, queries) = (rec.i80.clone(), rec.frames.clone(), rec.cam_queries.clone());
    m.bus.board = Box::new(rec);
    m.bus.write32(LCDCAM_CLOCK, 0b101).unwrap(); // APB_CLK_EN | SYS_CLK_EN
    (m, i80, frames, queries)
}

const SRAM: u32 = esp32s31::bus::SRAM_BASE;

/// One AXI-GDMA descriptor word pair + buffer, as firmware lays it out:
/// dw0 = size[11:0] | length[23:12] | suc_eof[30] | owner[31].
fn out_desc(m: &mut esp32s31::Machine, desc: u32, buf: u32, len: u32, suc_eof: bool, next: u32) {
    m.bus.write32(desc, (1 << 31) | (u32::from(suc_eof) << 30) | (len << 12) | len).unwrap();
    m.bus.write32(desc + 4, buf).unwrap();
    m.bus.write32(desc + 8, next).unwrap();
}

/// 100k cycles is far past the 512-byte due batch at the default 1x1 geometry
/// (frame_cycles small), so the whole queued burst clocks out in one step.
fn tick(m: &mut esp32s31::Machine, cycles: u32) {
    m.bus.tick(cycles);
}

#[test]
fn i80_burst_delivers_cmd_then_data_once_in_order() {
    let (mut m, log, frames) = machine();
    m.bus.write32(LCD_CAM + 0x2c, 0x2c).unwrap(); // LCD_FIRST_CMD_VAL
    m.bus.write32(LCD_CAM + 0x30, 0x02).unwrap(); // LCD_LATTER_CMD_VAL
    m.bus.write32(LCD_CAM + 0x14, (1 << 27) | (1 << 26) | (1 << 31)).unwrap(); // START|CMD|2_CYCLE
    assert!(m.bus.inner.periph.lcdcam.lcd_i80_running());
    assert!(m.bus.inner.periph.lcdcam.lcd_cmd_phase, "command phase pending");
    for b in [0xaa, 0xbb, 0xcc] {
        m.bus.inner.periph.lcdcam.lcd_push_data_byte(b);
    }
    tick(&mut m, 100_000);
    assert_eq!(
        *log.lock().unwrap(),
        [(0x2c, false), (0x02, false), (0xaa, true), (0xbb, true), (0xcc, true)],
        "2-cycle: first+latter cmd bytes (DC=0), then data (DC=1)"
    );
    assert!(frames.lock().unwrap().is_empty(), "i80 bytes are not RGB frames");
    assert!(m.bus.inner.periph.lcdcam.lcd_fifo.is_empty());
    assert!(!m.bus.inner.periph.lcdcam.lcd_cmd_phase, "emitted command ends the phase");
    tick(&mut m, 100_000);
    assert_eq!(log.lock().unwrap().len(), 5, "commands emitted once; nothing re-delivered");
}

#[test]
fn lcd_idle_does_no_work() {
    let (mut m, log, frames) = machine();
    m.bus.inner.periph.lcdcam.lcd_push_data_byte(0x99);
    tick(&mut m, 100_000);
    assert!(log.lock().unwrap().is_empty());
    assert!(frames.lock().unwrap().is_empty());
    assert_eq!(m.bus.inner.periph.lcdcam.lcd_fifo.len(), 1, "queued byte stays queued while idle");
}

/// RGB frame delivery (lcd_cam_reg.h:561-705): MISC.RGB_MODE_EN (bit 3) +
/// USER.START run the panel; 80x60 at BYTE_MODE=16-bit is 9600 fifo bytes;
/// one frame reaches `lcd_frame` whole, in order, and raises LCD_VSYNC
/// (INT_RAW bit 0, visible in INT_ST through INT_ENA).
#[test]
fn rgb_frame_delivers_and_raises_vsync() {
    let (mut m, log, frames) = machine();
    m.bus.write32(LCD_CAM + 0x1c, (69 << 16) | 59).unwrap(); // VT 70, VA 60 (value-1)
    m.bus.write32(LCD_CAM + 0x20, (99 << 16) | 79).unwrap(); // HT 100, HA 80
    m.bus.write32(LCD_CAM + 0x18, 1 << 3).unwrap(); // LCD_RGB_MODE_EN (MISC bit 3)
    m.bus.write32(LCD_CAM + 0x64, 1).unwrap(); // INT_ENA LCD_VSYNC
    m.bus.write32(LCD_CAM + 0x14, (1 << 27) | (1 << 19)).unwrap(); // START | BYTE_MODE=16bit
    assert!(m.bus.inner.periph.lcdcam.lcd_running());
    let pattern: Vec<u8> = (0..9600u32).map(|i| (i % 251) as u8).collect();
    for &b in &pattern {
        m.bus.inner.periph.lcdcam.lcd_push_data_byte(b);
    }
    tick(&mut m, 10_000_000);
    let frames = frames.lock().unwrap();
    assert_eq!(frames.len(), 1, "one whole frame published");
    assert_eq!((frames[0].0, frames[0].1), (80, 60));
    assert_eq!(frames[0].2, pattern, "frame bytes in fifo order");
    assert!(log.lock().unwrap().is_empty(), "RGB bytes are not i80 bursts");
    assert_eq!(m.bus.read32(LCD_CAM + 0x6c).unwrap(), 1, "LCD_VSYNC in INT_ST after the frame");
    assert_eq!(m.bus.inner.periph.lcdcam.lcd_frames, 1);
}

/// DVP camera gating through the mounted bus path (CAM_CTRL/CAM_CTRL1 field
/// positions are S3-identical on the S31): CAM_CLK_SEL + CAM_START activates
/// capture; CAM_RESET stops it. MMIO level only — no DMA frame delivery.
#[test]
fn camera_dvp_gating_through_the_bus() {
    let (mut m, _log, _frames) = machine();
    m.bus.write32(LCD_CAM + 0x04, 1 << 29).unwrap(); // CAM_CLK_SEL = 1
    assert!(!m.bus.inner.periph.lcdcam.cam_active());
    m.bus.write32(LCD_CAM + 0x08, 1 << 29).unwrap(); // CAM_START
    assert!(m.bus.inner.periph.lcdcam.running() && m.bus.inner.periph.lcdcam.cam_active());
    m.bus.write32(LCD_CAM + 0x08, 1 << 30).unwrap(); // CAM_RESET
    assert!(!m.bus.inner.periph.lcdcam.running() && !m.bus.inner.periph.lcdcam.cam_active());
    assert_eq!(m.bus.read32(LCD_CAM + 0x08).unwrap() & (1 << 29), 0, "START dropped by reset");
}

#[test]
fn lcdcam_block_is_gated_until_clocked() {
    // S31 bus policy: a model's Prohibited in peripheral space falls back to
    // unmodelled storage, so the write "succeeds" but never reaches the device.
    // The gate is observable as: the device latches nothing until APB_CLK_EN.
    let mut m = esp32s31::machine([0; 6], 1 << 20);
    m.bus.write32(LCD_CAM + 0x2c, 0x2c).unwrap();
    assert_eq!(m.bus.inner.periph.lcdcam.lcd_first_cmd, 0, "unclocked write does not latch");
    m.bus.write32(LCDCAM_CLOCK, 0b101).unwrap();
    assert_eq!(m.bus.read32(LCD_CAM + 0x2c).unwrap(), 0, "device register still at reset value");
    m.bus.write32(LCD_CAM + 0x2c, 0x2c).unwrap();
    assert_eq!(m.bus.read32(LCD_CAM + 0x2c).unwrap(), 0x2c, "clocked write latches");
    assert_eq!(m.bus.read32(LCD_CAM + 0xfc).unwrap(), 38_814_224, "LC_DATE default");
}

/// The sourced DVP guest sequence (IDF v6.1 esp_cam_ctlr_dvp_init,
/// esp_cam_ctlr_dvp_cam.c:351-360, which esp_cam_new_dvp_ctlr calls unless
/// pin_dont_init is set — esp_cam_ctlr_dvp.h:75): cam_ll_enable_bus_clock
/// (cam_ll.h:32-39) sets LCDCAM_CLK_EN bit2 at HP_SYS+0x154 and
/// APB_CLK_EN/SYS_CLK_EN bits 0/2 at +0x14c, cam_ll_reset_register pulses
/// rst bits 1/3 at +0x14c, cam_ll_enable_clk/select_clk_src set CAM_CLK_EN
/// bit2 + src sel 1 at +0x158. Every write must be accepted in order (no
/// engine refusal), and the CAM_CTRL/CAM_START writes that follow
/// (cam_hal_init / cam_hal_start_streaming) latch with capture active.
/// The s31-camcap fixture sets pin_dont_init=1 without calling dvp_init, so
/// on silicon (and here) its CAM_CTRL writes are correctly dropped: the
/// gate predicate is the guest-programmed APB_CLK_EN, not an engine guess.
#[test]
fn dvp_init_clock_sequence_opens_cam_gate_in_order() {
    const LCDCAM_CORE: u32 = 0x2058_7154; // HP_SYS_CLKRST lcdcam_lcdcam_ctrl0 (+0x154)
    const LCDCAM_CAM: u32 = 0x2058_7158; // HP_SYS_CLKRST lcdcam_cam_ctrl0 (+0x158)
    let mut m = esp32s31::machine([0; 6], 1 << 20);
    let rmw = |m: &mut esp32s31::Machine, addr: u32, f: &dyn Fn(u32) -> u32| {
        let v = f(m.bus.read32(addr).unwrap());
        m.bus.write32(addr, v).unwrap();
    };
    // Unclocked: the gate drops CAM_CTRL and counts the refusal.
    m.bus.write32(LCD_CAM + 0x04, 1 << 29).unwrap();
    assert_eq!(m.bus.inner.periph.lcdcam.cam_ctrl, 0, "unclocked CAM_CTRL does not latch");
    assert!(m.bus.inner.refused.contains_key(&(LCD_CAM + 4)), "unclocked write refused");
    m.bus.inner.refused.clear();
    // Startup LL default: shared core clock src sel = 1 while disabled (clk_gate_ll.h:158).
    m.bus.write32(LCDCAM_CORE, 1).unwrap();
    // cam_ll_enable_bus_clock: clk_en bit2 at +0x154 (RMW), apb+sys clk_en at +0x14c.
    rmw(&mut m, LCDCAM_CORE, &|v| v | (1 << 2));
    rmw(&mut m, LCDCAM_CLOCK, &|v| v | 1);
    rmw(&mut m, LCDCAM_CLOCK, &|v| v | (1 << 2));
    // cam_ll_reset_register: apb_rst_en (bit1) and rst_en (bit3) pulses at +0x14c.
    rmw(&mut m, LCDCAM_CLOCK, &|v| v | (1 << 1));
    rmw(&mut m, LCDCAM_CLOCK, &|v| v & !(1 << 1));
    rmw(&mut m, LCDCAM_CLOCK, &|v| v | (1 << 3));
    rmw(&mut m, LCDCAM_CLOCK, &|v| v & !(1 << 3));
    // cam_ll_enable_clk + cam_ll_select_clk_src(PLL160M=1) at +0x158.
    rmw(&mut m, LCDCAM_CAM, &|v| v | (1 << 2));
    rmw(&mut m, LCDCAM_CAM, &|v| (v & !3) | 1);
    assert!(m.bus.inner.refused.is_empty(), "clock sequence refused somewhere: {:?}", m.bus.inner.refused);
    assert_eq!(m.bus.read32(LCDCAM_CORE).unwrap() & 0b111, 0b101, "src sel 1 kept, LCDCAM_CLK_EN set");
    assert_eq!(m.bus.read32(LCDCAM_CLOCK).unwrap(), 0b101, "APB+SYS clk_en set, reset bits cleared");
    assert_eq!(m.bus.read32(LCDCAM_CAM).unwrap() & 0b111, 0b101, "CAM_CLK_EN + src sel 1");
    // cam_hal_init/enable writes now latch: CAM_CLK_SEL=1, then CAM_START.
    m.bus.write32(LCD_CAM + 0x04, 1 << 29).unwrap();
    m.bus.write32(LCD_CAM + 0x08, 1 << 29).unwrap();
    assert!(m.bus.inner.refused.is_empty(), "CAM writes refused after dvp_init sequence: {:?}", m.bus.inner.refused);
    assert_eq!(m.bus.read32(LCD_CAM + 0x04).unwrap() >> 29, 1, "CAM_CTRL latched");
    assert!(m.bus.inner.periph.lcdcam.running() && m.bus.inner.periph.lcdcam.cam_active(), "started capture clocks");
}

/// AXI-GDMA topping of the i80 FIFO (trigger LCD0=0, gdma_channel.h:26,58;
/// the S31 has no LCD DMA-enable/AHB-select bit in lcd_cam_reg.h, so the
/// running state + a running trigger-0 OUT channel is the whole gate, as on
/// S3): one SUC_EOF descriptor's bytes follow the DC=0 command bytes, the
/// channel stops with OUT_EOF/OUT_TOTAL_EOF, and the descriptor is handed
/// back to the CPU (AUTO_WRBACK conf0 bit 2).
#[test]
fn i80_burst_tops_fifo_from_axi_gdma_out_trigger0() {
    let (mut m, log, frames) = machine();
    const DESC: u32 = SRAM + 0x2000;
    const INPUT: u32 = SRAM + 0x2100;
    m.bus.write32(INPUT, 0x4433_2211).unwrap();
    out_desc(&mut m, DESC, INPUT, 4, true, 0);
    let ch = &mut m.bus.inner.axi_dma.gdma.out[0];
    ch.running = true;
    ch.peri_sel = 0; // LCD0 on AXI-GDMA trigger 0
    ch.desc = DESC;
    ch.conf0 = 1 << 2; // AUTO_WRBACK
    m.bus.write32(LCD_CAM + 0x2c, 0x2c).unwrap(); // FIRST_CMD_VAL
    m.bus.write32(LCD_CAM + 0x30, 0x02).unwrap(); // LATTER_CMD_VAL
    m.bus.write32(LCD_CAM + 0x14, (1 << 27) | (1 << 26) | (1 << 31)).unwrap(); // START|CMD|2_CYCLE
    tick(&mut m, 100_000);
    assert_eq!(
        *log.lock().unwrap(),
        [(0x2c, false), (0x02, false), (0x11, true), (0x22, true), (0x33, true), (0x44, true)],
        "cmd bytes (DC=0) then DMA data bytes (DC=1) in descriptor order"
    );
    assert!(frames.lock().unwrap().is_empty(), "GDMA i80 bytes are not RGB frames");
    let ch = &m.bus.inner.axi_dma.gdma.out[0];
    assert!(!ch.running, "single descriptor completed");
    assert_ne!(ch.int_raw & (1 << 3), 0, "OUT_TOTAL_EOF");
    assert_ne!(ch.int_raw & (1 << 1), 0, "OUT_EOF on the SUC_EOF descriptor");
    assert_eq!(ch.eof_desc, DESC);
    assert_eq!(m.bus.read32(DESC).unwrap() >> 31, 0, "AUTO_WRBACK handed the descriptor to the CPU");
}

/// A two-descriptor chain tops the FIFO in chain order; only the SUC_EOF
/// tail raises OUT_EOF (with eof_desc at the tail), and mixed direct pushes
/// keep FIFO order ahead of DMA bytes staged in the same step.
#[test]
fn i80_dma_chain_tops_in_order_with_eof_on_tail() {
    let (mut m, log, _frames) = machine();
    const DESC1: u32 = SRAM + 0x2000;
    const DESC2: u32 = SRAM + 0x2100;
    const IN1: u32 = SRAM + 0x2200;
    const IN2: u32 = SRAM + 0x2300;
    m.bus.write32(IN1, 0x0201).unwrap();
    m.bus.write32(IN2, 0x0403).unwrap();
    out_desc(&mut m, DESC1, IN1, 2, false, DESC2);
    out_desc(&mut m, DESC2, IN2, 2, true, 0);
    let ch = &mut m.bus.inner.axi_dma.gdma.out[0];
    ch.running = true;
    ch.peri_sel = 0;
    ch.desc = DESC1;
    m.bus.write32(LCD_CAM + 0x2c, 0x2c).unwrap();
    m.bus.write32(LCD_CAM + 0x14, (1 << 27) | (1 << 26)).unwrap(); // START|CMD, 1-cycle
    // A direct push staged before the tick precedes the DMA bytes in the FIFO.
    m.bus.inner.periph.lcdcam.lcd_push_data_byte(0xee);
    tick(&mut m, 100_000);
    assert_eq!(
        *log.lock().unwrap(),
        [(0x2c, false), (0xee, true), (0x01, true), (0x02, true), (0x03, true), (0x04, true)],
        "cmd, direct byte, then chained DMA bytes in order"
    );
    let ch = &m.bus.inner.axi_dma.gdma.out[0];
    assert!(!ch.running && ch.desc == 0);
    assert_eq!(ch.eof_desc, DESC2, "OUT_EOF points at the SUC_EOF tail");
    assert_ne!(ch.int_raw & (1 << 1) | ch.int_raw & (1 << 3), 0, "OUT_EOF + OUT_TOTAL_EOF");
}

/// DVP camera DMA (trigger CAM0=0 IN, gdma_channel.h:27,59; S3-identical CAM
/// field positions): VSYNC stages the board frame and raises CAM_VSYNC
/// before CAM_START, then active pixels scatter into the guest descriptor
/// chain at the DVP cadence — REC_DATA_BYTELEN EOF (VS_EOF_EN=0) or the
/// next-VSYNC finish (VS_EOF_EN=1, with BIT_ORDER reversing each byte).
#[test]
fn camera_dma_scatters_staged_frame_into_guest_descriptors() {
    for (reverse, vsync_eof) in [(false, false), (true, true)] {
        let (mut m, _log, _frames, _queries) = machine_with_camera(vec![1, 2, 3, 4, 5, 6, 7, 8]);
        const DA: u32 = SRAM + 0x2000;
        const DB: u32 = SRAM + 0x2100;
        const DST: u32 = SRAM + 0x3000;
        for a in 0..8 {
            m.bus.write8(DST + a, 0).unwrap();
        }
        // IN descriptors: dw0 = size | owner (length is written back on close).
        m.bus.write32(DA, (1 << 31) | 3).unwrap();
        m.bus.write32(DA + 4, DST).unwrap();
        m.bus.write32(DA + 8, DB).unwrap();
        m.bus.write32(DB, (1 << 31) | 5).unwrap();
        m.bus.write32(DB + 4, DST + 3).unwrap();
        m.bus.write32(DB + 8, 0).unwrap();
        let ch = &mut m.bus.inner.axi_dma.gdma.inp[0];
        ch.running = true;
        ch.peri_sel = 0; // CAM0 on AXI-GDMA trigger 0
        ch.desc = DA;
        m.bus.inner.periph.lcdcam.frame_cycles = 1000;
        m.bus.write32(LCD_CAM + 0x04, 1 << 29).unwrap(); // CAM_CLK_SEL = 1
        m.bus.write32(LCD_CAM + 0x64, 1 << 2).unwrap(); // CAM_VSYNC int enable
        assert!(m.bus.inner.periph.lcdcam.cam_active(), "vsync-int path activates capture");
        // One frame period: VSYNC stages the frame before CAM_START/GDMA arm.
        tick(&mut m, 1000);
        assert!(m.bus.inner.periph.lcdcam.irq(), "CAM_VSYNC raised at frame stage");
        assert_eq!(m.bus.inner.periph.lcdcam.frames, 1);
        m.bus.write32(LCD_CAM + 0x70, 1 << 2).unwrap(); // clear CAM_VSYNC raw
        m.bus.write32(LCD_CAM + 0x04, (1 << 29) | (u32::from(reverse) << 6) | (u32::from(vsync_eof) << 8)).unwrap();
        m.bus.write32(LCD_CAM + 0x08, (1 << 29) | 7).unwrap(); // CAM_START | REC_DATA_BYTELEN=7 (EOF at 8 bytes)
        tick(&mut m, 50); // blanking: no active pixels yet
        assert_eq!(m.bus.inner.axi_dma.gdma.inp[0].buf_pos, 0, "blanking scatters nothing");
        tick(&mut m, 125);
        assert_eq!(m.bus.inner.axi_dma.gdma.inp[0].buf_pos, 2);
        tick(&mut m, 375);
        if vsync_eof {
            tick(&mut m, 450); // next VSYNC finishes the scatter (VS_EOF_EN)
        }
        assert_eq!(m.bus.read32(DA).unwrap(), 3 | (3 << 12), "first IN desc closed full, owner back to CPU");
        assert_eq!(m.bus.read32(DB).unwrap(), 5 | (5 << 12) | (1 << 30), "tail closed with SUC_EOF");
        let inp = &m.bus.inner.axi_dma.gdma.inp[0];
        assert_eq!(inp.int_raw & 3, 3, "IN_DONE + IN_SUC_EOF");
        assert_eq!(inp.eof_desc, DB);
        for i in 0..8u32 {
            let byte = (i + 1) as u8;
            assert_eq!(
                m.bus.read8(DST + i).unwrap(),
                if reverse { byte.reverse_bits() } else { byte },
                "guest buffer byte {i}"
            );
        }
    }
}

/// An untouched camera (no clock select) never queries the board and does
/// no work, however many cycles pass.
#[test]
fn camera_untouched_does_no_work() {
    let (mut m, _log, _frames, queries) = machine_with_camera(vec![1, 2, 3, 4]);
    tick(&mut m, 100_000);
    assert_eq!(*queries.lock().unwrap(), 0, "board never queried while capture is off");
    assert_eq!(m.bus.inner.periph.lcdcam.acc, 0);
    assert_eq!(m.bus.inner.periph.lcdcam.frames, 0);
    assert_eq!(m.bus.inner.periph.lcdcam.int_raw, 0);
}

/// LCD_CAM CLIC delivery (ETS_LCD_CAM_INTR_SOURCE=13, v6.1 interrupts.h:32;
/// lcdcam INT_ENA/RAW/ST at +0x64/+0x68/+0x6c, INT_RAW RO/WTC): a completed
/// RGB frame raises LCD_VSYNC raw, which the bus publishes as `Irqs::lcdcam` —
/// visible in the matrix status word (+0x2a8 bit 13) and presented by CLIC
/// ID 17 at threshold 0x1f — until INT_ENA masks it (raw stays latched), the
/// threshold rises to the ID level, or a WTC write to INT_RAW clears it.
#[test]
fn rgb_vsync_reaches_clic_source_13_and_clears_on_wtc() {
    let (mut m, _log, frames) = machine();
    // Route source 13 -> CLIC ID 17 and enable that ID (CTL 0x20 -> level 0x3f).
    m.bus.inner.interrupts.matrix_write(0, 4 * esp32s31::interrupts::LCD_CAM_SOURCE as u32, 17);
    m.bus.inner.interrupts.clic[0].write(0x1000 + 4 * 17, 1 << 8 | 1 << 29, 0xf);
    m.bus.write32(LCD_CAM + 0x1c, (69 << 16) | 59).unwrap(); // VT 70, VA 60 (value-1)
    m.bus.write32(LCD_CAM + 0x20, (99 << 16) | 79).unwrap(); // HT 100, HA 80
    m.bus.write32(LCD_CAM + 0x18, 1 << 3).unwrap(); // LCD_RGB_MODE_EN (MISC bit 3)
    m.bus.write32(LCD_CAM + 0x64, 1).unwrap(); // INT_ENA LCD_VSYNC
    m.bus.write32(LCD_CAM + 0x14, (1 << 27) | (1 << 19)).unwrap(); // START | BYTE_MODE=16bit
    for b in 0..9600u32 {
        m.bus.inner.periph.lcdcam.lcd_push_data_byte((b % 251) as u8);
    }
    tick(&mut m, 10_000_000);
    assert_eq!(frames.lock().unwrap().len(), 1, "frame completed");
    assert_eq!(m.bus.read32(LCD_CAM + 0x6c).unwrap(), 1, "LCD_VSYNC in INT_ST");
    assert_ne!(m.bus.read32(esp32s31::interrupts::MATRIX_BASE + 0x2a8).unwrap() & (1 << 13), 0, "source 13 in matrix status");
    assert!(m.bus.inner.periph.lcdcam.irq());
    assert!(m.bus.inner.refresh_irq(0x1f).is_some(), "CLIC ID 17 presents source 13");
    assert_eq!(m.bus.inner.refresh_irq(0x3f), None, "threshold at the ID level withholds it");
    // INT_ENA masks delivery while the raw bit stays latched.
    m.bus.write32(LCD_CAM + 0x64, 0).unwrap();
    assert_eq!(m.bus.read32(LCD_CAM + 0x68).unwrap(), 1, "raw still latched");
    assert_eq!(m.bus.read32(LCD_CAM + 0x6c).unwrap(), 0, "INT_ST masked by INT_ENA");
    assert_eq!(m.bus.read32(esp32s31::interrupts::MATRIX_BASE + 0x2a8).unwrap() & (1 << 13), 0, "masked at the matrix");
    assert_eq!(m.bus.inner.refresh_irq(0x1f), None, "CLIC withheld while INT_ENA masks");
    // Re-enabling presents again; a WTC write to INT_RAW then clears it for good.
    m.bus.write32(LCD_CAM + 0x64, 1).unwrap();
    assert!(m.bus.inner.refresh_irq(0x1f).is_some(), "re-enabled source presents again");
    m.bus.write32(LCD_CAM + 0x68, 1).unwrap(); // INT_RAW is RO/WTC
    assert_eq!(m.bus.read32(LCD_CAM + 0x68).unwrap(), 0, "WTC clears the raw bit");
    assert_eq!(m.bus.read32(esp32s31::interrupts::MATRIX_BASE + 0x2a8).unwrap() & (1 << 13), 0, "cleared at the matrix");
    assert_eq!(m.bus.inner.refresh_irq(0x1f), None, "CLIC withheld after WTC clear");
}

/// Regression for the s31-camcap `CAM_START err=0x106` pinpoint
/// (docs/evidence/s31-camcap-0x106/): the guest-visible refusal is
/// esp_cache_msync returning ESP_ERR_NOT_SUPPORTED for a frame buffer
/// outside the S31 cacheable windows (flash 0x4000_0000.., PSRAM
/// 0x5000_0000..; IDF v6.1 cache_ll.h cache_ll_vaddr_to_cache_level_id,
/// esp_cache_msync.c) — guest software, before any LCDCAM/GDMA write.
/// The fixture's second omission is engine-visible and asserted here:
/// pin_dont_init=1 without esp_cam_ctlr_dvp_init means APB_CLK_EN is
/// never set, so CAM_CTRL/CAM_CTRL1 writes are dropped (as on silicon).
/// With the sourced dvp_init clock sequence the same writes latch,
/// CAM_START runs, and a staged board frame scatters through the AXI-
/// GDMA CAM0 IN channel into the guest descriptors.
#[test]
fn camcap_fixture_shape_refused_then_dvp_init_sequence_delivers_gdma_frame() {
    const LCDCAM_CORE: u32 = 0x2058_7154; // HP_SYS_CLKRST lcdcam_lcdcam_ctrl0 (+0x154)
    const LCDCAM_CAM: u32 = 0x2058_7158; // HP_SYS_CLKRST lcdcam_cam_ctrl0 (+0x158)
    let mut m = esp32s31::machine([0; 6], 1 << 20);
    let rec = Recorder {
        camera: Some(Arc::new(vec![1, 2, 3, 4, 5, 6, 7, 8])),
        ..Recorder::default()
    };
    m.bus.board = Box::new(rec);
    // Fixture shape: no dvp_init clock sequence (pin_dont_init=1). The
    // precise engine refusal point: nothing latches, both CAM writes refused.
    m.bus.write32(LCD_CAM + 0x04, 1 << 29).unwrap(); // CAM_CLK_SEL
    m.bus.write32(LCD_CAM + 0x08, 1 << 29).unwrap(); // CAM_START
    assert_eq!(m.bus.inner.periph.lcdcam.cam_ctrl, 0, "unclocked CAM_CTRL does not latch");
    assert!(m.bus.inner.refused.contains_key(&(LCD_CAM + 4)), "CAM_CTRL refused pre-clock");
    assert!(m.bus.inner.refused.contains_key(&(LCD_CAM + 8)), "CAM_CTRL1 refused pre-clock");
    assert!(!m.bus.inner.periph.lcdcam.running() && !m.bus.inner.periph.lcdcam.cam_active());
    m.bus.inner.refused.clear();
    // Sourced esp_cam_ctlr_dvp_init sequence (see
    // dvp_init_clock_sequence_opens_cam_gate_in_order for citations).
    let rmw = |m: &mut esp32s31::Machine, addr: u32, f: &dyn Fn(u32) -> u32| {
        let v = f(m.bus.read32(addr).unwrap());
        m.bus.write32(addr, v).unwrap();
    };
    m.bus.write32(LCDCAM_CORE, 1).unwrap();
    rmw(&mut m, LCDCAM_CORE, &|v| v | (1 << 2));
    rmw(&mut m, LCDCAM_CLOCK, &|v| v | 1);
    rmw(&mut m, LCDCAM_CLOCK, &|v| v | (1 << 2));
    rmw(&mut m, LCDCAM_CLOCK, &|v| v | (1 << 1));
    rmw(&mut m, LCDCAM_CLOCK, &|v| v & !(1 << 1));
    rmw(&mut m, LCDCAM_CLOCK, &|v| v | (1 << 3));
    rmw(&mut m, LCDCAM_CLOCK, &|v| v & !(1 << 3));
    rmw(&mut m, LCDCAM_CAM, &|v| v | (1 << 2));
    rmw(&mut m, LCDCAM_CAM, &|v| (v & !3) | 1);
    assert!(m.bus.inner.refused.is_empty(), "dvp_init sequence refused: {:?}", m.bus.inner.refused);
    // Arm the CAM0 IN channel (two IN descs, 4+6 byte slots into DST).
    const DA: u32 = SRAM + 0x2000;
    const DB: u32 = SRAM + 0x2100;
    const DST: u32 = SRAM + 0x3000;
    for a in 0..8u32 {
        m.bus.write8(DST + a, 0).unwrap();
    }
    m.bus.write32(DA, (1 << 31) | 3).unwrap();
    m.bus.write32(DA + 4, DST).unwrap();
    m.bus.write32(DA + 8, DB).unwrap();
    m.bus.write32(DB, (1 << 31) | 5).unwrap();
    m.bus.write32(DB + 4, DST + 3).unwrap();
    m.bus.write32(DB + 8, 0).unwrap();
    let ch = &mut m.bus.inner.axi_dma.gdma.inp[0];
    ch.running = true;
    ch.peri_sel = 0; // CAM0 on AXI-GDMA trigger 0
    ch.desc = DA;
    m.bus.inner.periph.lcdcam.frame_cycles = 1000;
    m.bus.write32(LCD_CAM + 0x04, 1 << 29).unwrap(); // CAM_CLK_SEL = 1
    m.bus.write32(LCD_CAM + 0x64, 1 << 2).unwrap(); // CAM_VSYNC int enable
    tick(&mut m, 1000); // VSYNC stages the board frame
    assert_eq!(m.bus.inner.periph.lcdcam.frames, 1);
    m.bus.write32(LCD_CAM + 0x70, 1 << 2).unwrap(); // clear CAM_VSYNC raw
    m.bus.write32(LCD_CAM + 0x04, 1 << 29).unwrap();
    m.bus.write32(LCD_CAM + 0x08, (1 << 29) | 7).unwrap(); // CAM_START | REC_DATA_BYTELEN=7
    assert!(m.bus.inner.periph.lcdcam.running() && m.bus.inner.periph.lcdcam.cam_active(), "started after dvp_init sequence");
    assert!(m.bus.inner.refused.is_empty(), "CAM writes refused after dvp_init: {:?}", m.bus.inner.refused);
    tick(&mut m, 50); // blanking scatters nothing
    assert_eq!(m.bus.inner.axi_dma.gdma.inp[0].buf_pos, 0);
    tick(&mut m, 125);
    assert_eq!(m.bus.inner.axi_dma.gdma.inp[0].buf_pos, 2);
    tick(&mut m, 375); // 8th byte hits REC_DATA_BYTELEN EOF
    assert_eq!(m.bus.read32(DA).unwrap(), 3 | (3 << 12), "first IN desc closed full, owner back to CPU");
    assert_eq!(m.bus.read32(DB).unwrap(), 5 | (5 << 12) | (1 << 30), "tail closed with SUC_EOF");
    let inp = &m.bus.inner.axi_dma.gdma.inp[0];
    assert_eq!(inp.int_raw & 3, 3, "IN_DONE + IN_SUC_EOF");
    assert_eq!(inp.eof_desc, DB);
    for i in 0..8u32 {
        assert_eq!(m.bus.read8(DST + i).unwrap(), (i + 1) as u8, "guest buffer byte {i}");
    }
}

/// The real v6.1 guest shape (esp_cam_ctlr_dvp_*): the clock select lives in
/// HP_SYS_CLKRST lcdcam_cam_ctrl0 +0x158 (CAM_CLK_EN|sel, cam_ll.h:75-105),
/// CAM_CTRL[30:29] stays zero, cam_hal_init sets VS_EOF_EN (CAM_CTRL bit 8,
/// cam_hal.c `cam_ll_enable_vsync_generate_eof`), and no board sensor exists
/// (the guest does no SCCB init). Capture must still complete: the sourced
/// synthetic frame (sized to the guest IN chain) scatters and the next
/// VSYNC finishes it with IN_SUC_EOF — the engine half of the driver's
/// `on_recv_eof -> on_trans_finished` completion path.
#[test]
fn dvp_guest_shape_hp_sys_clock_vs_eof_synthetic_frame_completes() {
    const LCDCAM_CORE: u32 = 0x2058_7154;
    const LCDCAM_CAM: u32 = 0x2058_7158;
    let (mut m, _log, _frames) = machine(); // Recorder with no camera sensor
    // dvp_init clock sequence (see dvp_init_clock_sequence_* citations).
    let rmw = |m: &mut esp32s31::Machine, addr: u32, f: &dyn Fn(u32) -> u32| {
        let v = f(m.bus.read32(addr).unwrap());
        m.bus.write32(addr, v).unwrap();
    };
    m.bus.write32(LCDCAM_CORE, 1).unwrap();
    rmw(&mut m, LCDCAM_CORE, &|v| v | (1 << 2));
    rmw(&mut m, LCDCAM_CLOCK, &|v| v | 1);
    rmw(&mut m, LCDCAM_CLOCK, &|v| v | (1 << 2));
    rmw(&mut m, LCDCAM_CAM, &|v| v | (1 << 2)); // CAM_CLK_EN
    rmw(&mut m, LCDCAM_CAM, &|v| (v & !3) | 1); // PLL160M sel
    assert_eq!(m.bus.read32(LCDCAM_CAM).unwrap(), 0b101, "CAM clock word reads back");
    // Guest IN chain: two descs, 3+5 bytes (the driver configures suc_eof=0
    // everywhere; VSYNC generates the EOF).
    const DA: u32 = SRAM + 0x2000;
    const DB: u32 = SRAM + 0x2100;
    const DST: u32 = SRAM + 0x3000;
    for a in 0..8u32 {
        m.bus.write8(DST + a, 0).unwrap();
    }
    m.bus.write32(DA, (1 << 31) | 3).unwrap();
    m.bus.write32(DA + 4, DST).unwrap();
    m.bus.write32(DA + 8, DB).unwrap();
    m.bus.write32(DB, (1 << 31) | 5).unwrap();
    m.bus.write32(DB + 4, DST + 3).unwrap();
    m.bus.write32(DB + 8, 0).unwrap();
    let ch = &mut m.bus.inner.axi_dma.gdma.inp[0];
    ch.running = true;
    ch.peri_sel = 0;
    ch.desc = DA;
    m.bus.inner.periph.lcdcam.frame_cycles = 1000;
    m.bus.write32(LCD_CAM + 0x04, 1 << 8).unwrap(); // VS_EOF_EN only, CLK_SEL=0
    m.bus.write32(LCD_CAM + 0x64, 1 << 2).unwrap(); // CAM_VSYNC int enable
    assert!(m.bus.inner.periph.lcdcam.cam_active(), "HP_SYS CAM clock activates capture");
    tick(&mut m, 1000); // VSYNC stages the synthetic frame (no board sensor)
    assert_eq!(m.bus.inner.periph.lcdcam.frames, 1, "synthetic frame staged at VSYNC");
    m.bus.write32(LCD_CAM + 0x70, 1 << 2).unwrap();
    m.bus.write32(LCD_CAM + 0x08, 1 << 29).unwrap(); // CAM_START (REC ignored under VS_EOF)
    assert!(m.bus.inner.periph.lcdcam.running() && m.bus.inner.periph.lcdcam.cam_active());
    tick(&mut m, 550); // blanking + active pixels scatter the 8 synthetic bytes
    assert_eq!(m.bus.inner.axi_dma.gdma.inp[0].rx_eof_pos, 8, "whole synthetic frame in the chain");
    tick(&mut m, 450); // next VSYNC: VS_EOF finish
    let inp = &m.bus.inner.axi_dma.gdma.inp[0];
    assert_ne!(inp.int_raw & (1 << 1), 0, "IN_SUC_EOF after VSYNC finish");
    assert_eq!(inp.eof_desc, DB, "EOF on the tail descriptor");
    // Synthetic pattern: pixel p as u16 LE -> bytes [0,0, 1,0, 2,0, 3,0].
    for i in 0..8u32 {
        let expect = if i % 2 == 0 { (i / 2) as u8 } else { 0 };
        assert_eq!(m.bus.read8(DST + i).unwrap(), expect, "guest buffer byte {i}");
    }
}
