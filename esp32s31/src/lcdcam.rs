//! ESP32-S31 LCD_CAM (IDF v6.1 fff9895c82d744c7237be8847347bdd1b07c6643,
//! `components/soc/esp32s31/register/soc/lcd_cam_reg.h`, base DR_REG_LCDCAM_BASE
//! 0x2039_6000, `register/soc/reg_base.h:43`; caps SOC_LCDCAM_SUPPORTED / _CAM_ /
//! _I80_LCD_ / _RGB_LCD_SUPPORTED, `include/soc/soc_caps.h:37-40`). This is NOT the
//! S3 map (`esp32s3::LcdCam`, IDF v5.5.4): the S31 register block repacks the LCD
//! side while keeping the CAM side. Divergences that shape this model vs S3:
//! - `LCD_RGB_MODE_EN` moved from LCD_CTRL (0x1c) bit 31 (S3) to LCD_MISC (0x18)
//!   bit 3 (lcd_cam_reg.h:561-562); RGB running is USER.START (bit 27) with that bit.
//! - Geometry moved to dedicated 16-bit fields: LCD_RGB_VERTICAL 0x1c VA[15:0] /
//!   VT[31:16] (:648), LCD_RGB_HORIZONTAL 0x20 HA[15:0] / HT[31:16] (:667),
//!   LCD_RGB_BLANK 0x24 HB/VB (:686), LCD_RGB_CTRL 0x28 sync pulses (:705) — S3 packed
//!   HB/VA/VT into 0x1c and VB/HA/HT into 0x20 with 10/12-bit fields. Values are
//!   value-minus-one (esp_hal_lcd `lcd_ll_set_horizontal/vertical_timing`).
//! - The single S3 LCD_CMD_VAL (0x28) is gone: 0x28 is LCD_RGB_CTRL here, and the
//!   command values split into LCD_FIRST_CMD_VAL 0x2c ("first cmd cycle", :760-761)
//!   and LCD_LATTER_CMD_VAL 0x30 ("latter cmd cycle", :772-773).
//! - USER middle bits reshuffled: UPDATE_REG self-clearing at bit 21 (:486, S3 bit 20),
//!   BYTE_MODE[20:19] (:479; 0/1/2/3 = 8/16/24/32-bit, `lcd_ll_set_dma_read_stride`)
//!   replaces S3's 2BYTE_EN bit 23, BIT_ORDER 22 / BYTE_ORDER 23. START(27)/CMD(26)/
//!   RESET(28)/CMD_2_CYCLE_EN(31) keep S3 positions (:522-550).
//! - LCD_CLOCK field positions match S3 but CLK_SEL semantics differ (:61-64: 0 no
//!   clock, 1 APLL, 2 CLK160, 3 no clock; S3: XTAL/PLL_D2/PLL_F160M) and defaults
//!   differ (CLKCNT_N 3, CLK_EQU_SYSCLK 1, DIV_NUM 4). APLL is unmodelled in this
//!   tree (`power.rs`), so the cadence calc treats sel 1 like sel 2 (160 MHz).
//! - CAM_CTRL 0x04 / CAM_CTRL1 0x08 field positions are identical to S3
//!   (CAM_CLK_SEL[30:29] :158, CAM_START 29 :234, CAM_RESET 30 :241, CAM_UPDATE_REG
//!   self-clearing bit 4 :100), so the S3 camera MMIO gating mirrors directly.
//! - Interrupts LC_DMA_INT_ENA/RAW/ST/CLR at 0x64/0x68/0x6c/0x70 (:1111-1252): bits
//!   0-3 match S3 (LCD_VSYNC, LCD_TRANS_DONE, CAM_VSYNC, CAM_HS); S31 adds bit 4
//!   LCD_UNDERRUN and bit 5 CAM_OVERFLOW, and INT_RAW is RO/WTC (:1158+).
//! - Clocks live in HP_SYS_CLKRST, not a SYSTEM word: LCDCAM_CTRL0 at BASE+0x14c
//!   (APB_CLK_EN 0, APB_RST_EN 1, SYS_CLK_EN 2, RST_EN 3, FORCE_NORST 4;
//!   `hp_sys_clkrst_reg.h:3347-3385`, BASE 0x2058_7000). The LCD source/divider
//!   words at +0x150/+0x154 (:3387-3465) stay plain bus storage here; the
//!   divider fields also exist in LCD_CLOCK and drive the cadence calc. The CAM
//!   word at +0x158 (CAM_CLK_SRC_SEL[1:0] :3471, CAM_CLK_EN bit 2 :3478) is
//!   modelled (`cam_clock_write`): on the S31 `cam_ll_enable_clk` /
//!   `cam_ll_select_clk_src` write there (esp_hal_cam cam_ll.h:75-105), never
//!   to CAM_CTRL[30:29], so the capture-active gate accepts CAM_CLK_EN here
//!   as well as the S3-shaped CAM_CLK_SEL field below.
//!
//! IRQ source ETS_LCD_CAM_INTR_SOURCE = 13 (`include/soc/interrupts.h:32`, counted
//! from ETS_SYS_ICM=0; UART0=9/TWAI0=18 cross-check the existing `src::` constants).
//! The device_set! source bit is exposed, but CLIC delivery needs an `Irqs` field in
//! `interrupts.rs` (outside this change's ownership) — the VSYNC path is proven at
//! the INT_ENA/RAW/ST/CLR register level, as on S3.
//! DMA topping of the FIFO is wired on the AXI-GDMA (trigger LCD0/CAM0 = 0, bus
//! AXI; `components/esp_hal_dma/esp32s31/include/hal/gdma_channel.h:26-27,58-59`,
//! IDF v6.1 fff9895c): `S31Bus::lcd_dma_top` walks the OUT channel bound to
//! trigger 0 into `lcd_fifo` at the panel cadence (`SocBus::lcdcam_i80_step` /
//! `lcdcam_rgb_step`), exactly as the S3 trigger-5 topping does — the S31
//! lcd_cam_reg.h carries no LCD DMA-enable or AHB/AXI-select bit (its only DMA
//! fields are the LC_DMA_INT_* registers and CAM_STOP_EN/REC_DATA_BYTELEN), so
//! the gate is the running state plus a running trigger-0 channel, as on S3.
//! Camera frames scatter the same way (`SocBus::cam_step` into the IN channel
//! of trigger 0), with the S3-identical CAM field positions (BIT_ORDER bit 6
//! :114-118, VS_EOF_EN bit 8 :129-133, REC_DATA_BYTELEN[15:0] :170-173,
//! 2BYTE_EN bit 24 :198-201, VH_DE_MODE_EN bit 28 :226-230). Bytes may still
//! enter through `lcd_push_data_byte` (the direct model path the i80 test's
//! first sub-test drives); both share the one FIFO, in order.
use esp_periph::{Device, RegRam, WriteEffect};
use std::collections::VecDeque;

/// LCD_CAM at DR_REG_LCDCAM_BASE 0x2039_6000 behind the HP_SYS_CLKRST LCDCAM_CTRL0
/// gate (APB_CLK_EN gates the register file; SYS_CLK_EN gates module activity).
pub struct LcdCam {
    pub ram: RegRam,
    clock: u32,
    cam_clk_word: u32,
    pub lcd_clock: u32,
    pub cam_ctrl: u32,
    pub cam_ctrl1: u32,
    pub lcd_user: u32,
    pub lcd_misc: u32,
    pub lcd_vertical: u32,
    pub lcd_horizontal: u32,
    pub lcd_rgb_ctrl: u32,
    pub lcd_first_cmd: u32,
    pub lcd_latter_cmd: u32,
    pub int_raw: u32,
    pub int_ena: u32,
    // DVP camera state (S3-shaped gating; field positions are identical on S31):
    // `running` latches CAM_START, `cam_active`/`cam_clock_active` are the cached
    // clock+select+run enables the DMA seam consumes. `cam_frame`/`acc`/
    // `frame_cycles`/`frame_start` mirror the S3 staging `SocBus::cam_step`
    // scatters from (frame period is the S3 model's CPU_HZ/10 placeholder —
    // no sourced S31 sensor-period register exists, as on S3).
    running: bool,
    cam_active: bool,
    cam_clock_active: bool,
    cam_frame: Option<std::sync::Arc<Vec<u8>>>,
    pub frame_cycles: u64,
    pub acc: u64,
    pub frames: u64,
    pub dropped: u64,
    pub frame_dropped: bool,
    pub frame_start: u64,
    // i80/RGB byte stream: command bytes pending emission (DC=0), then data bytes
    // clocked out of `lcd_fifo` (DC=1) at the panel cadence (SocBus::lcdcam_step).
    pub lcd_cmds: Vec<u8>,
    pub lcd_cmd_sent: usize,
    pub lcd_cmd_phase: bool,
    pub lcd_cmd_cycles: u8,
    pub lcd_fifo: VecDeque<u8>,
    pub lcd_line: Vec<u8>,
    pub lcd_acc: u64,
    pub lcd_frames: u64,
    pub lcd_log: bool,
}
impl Default for LcdCam {
    fn default() -> Self {
        Self::new()
    }
}

impl LcdCam {
    pub fn new() -> Self {
        let mut ram = RegRam::new();
        ram.write(0xfc, 38_814_224); // LCDCAM_LC_DATE default (lcd_cam_reg.h:1300)
        Self {
            ram, clock: 0, cam_clk_word: 0, lcd_clock: 0, cam_ctrl: 0, cam_ctrl1: 0, lcd_user: 0, lcd_misc: 0,
            lcd_vertical: 0, lcd_horizontal: 0, lcd_rgb_ctrl: 0, lcd_first_cmd: 0, lcd_latter_cmd: 0,
            int_raw: 0, int_ena: 0, running: false, cam_active: false, cam_clock_active: false,
            cam_frame: None, frame_cycles: crate::periph::CPU_HZ / 10, acc: 0, frames: 0, dropped: 0,
            frame_dropped: false, frame_start: 0,
            lcd_cmds: Vec::new(), lcd_cmd_sent: 0, lcd_cmd_phase: false,
            lcd_cmd_cycles: 0, lcd_fifo: VecDeque::new(), lcd_line: Vec::new(), lcd_acc: 0,
            lcd_frames: 0, lcd_log: false,
        }
    }

    /// HP_SYS_CLKRST LCDCAM_CTRL0: APB_CLK_EN (bit 0) gates the register file.
    pub fn clock_on(&self) -> bool {
        self.clock & 1 != 0
    }

    /// APB_CLK_EN && SYS_CLK_EN (bit 2): the module clock runs.
    pub fn sys_on(&self) -> bool {
        self.clock & 0b101 == 0b101
    }

    pub fn clock_read(&self) -> u32 {
        self.clock
    }

    /// APB_RST_EN (bit 1), or RST_EN (bit 3) without FORCE_NORST (bit 4), resets the
    /// block (the clock word itself latches, masked to the five documented bits).
    pub fn clock_write(&mut self, value: u32) {
        if value & 0b010 != 0 || (value & 0b01000 != 0 && value & 0b10000 == 0) {
            let clock = value & 0x1f;
            *self = Self { clock, ..Self::new() };
            return;
        }
        self.clock = value & 0x1f;
        self.refresh_cam_active();
    }

    /// CAM capture running: CAM_CTRL1.CAM_START (bit 29) latched, cleared by
    /// CAM_RESET (bit 30).
    pub fn running(&self) -> bool {
        self.running
    }

    /// HP_SYS_CLKRST LCDCAM_CAM_CTRL0 (BASE+0x158): CAM_CLK_EN (bit 2) plus
    /// CAM_CLK_SRC_SEL[1:0] (0 XTAL / 1 PLL160M / 2 APLL; hp_sys_clkrst_reg.h:3470-3478).
    /// `cam_ll_enable_clk`/`cam_ll_select_clk_src` write this word on the S31
    /// (esp_hal_cam cam_ll.h:75-105); the v6.1 DVP guest leaves CAM_CTRL[30:29]
    /// at zero, so this enable is the sourced clock gate for capture.
    pub fn cam_clock_write(&mut self, value: u32) {
        self.cam_clk_word = value;
        self.refresh_cam_active();
    }

    pub fn cam_clock_read(&self) -> u32 {
        self.cam_clk_word
    }

    /// Capture clocked and consuming: SYS_CLK on, a CAM clock selected
    /// (CAM_CTRL[30:29] non-zero — zero disables XCLK — or the HP_SYS CAM_CLK_EN
    /// above, the path the v6.1 S31 guest actually programmes), and capture
    /// started or CAM_VSYNC interrupt enabled.
    pub fn cam_active(&self) -> bool {
        self.cam_active
    }

    /// As `cam_active`, and held while a frame is staged (the S3 formula,
    /// field-identical here): the sensor clock keeps running through a frame
    /// even if capture is stopped mid-frame.
    pub fn cam_clock_active(&self) -> bool {
        self.cam_clock_active
    }

    pub fn cam_frame(&self) -> Option<&std::sync::Arc<Vec<u8>>> { self.cam_frame.as_ref() }

    /// Deterministic synthetic DVP frame of `len` bytes for a board with no
    /// camera sensor model: pixel `p` (2 bytes, little-endian) carries the
    /// value `p`, so every guest buffer checksum is reproducible. This is the
    /// sourced fallback the S31 needs because its boards carry no SCCB sensor
    /// (`BoardModel::camera_frame` = None) and the v6.1 DVP guest performs no
    /// SCCB init — the S3 precedent is `HostFrameSource::frame` delivering a
    /// black frame for a configured sensor with no host picture
    /// (esp_soc::camera::HostFrameSource); here the frame length comes from
    /// the guest's own GDMA IN descriptor chain capacity, which is exactly
    /// the frame size the driver allocated (`fb_size_in_bytes`).
    pub fn synthetic_cam_frame(len: usize) -> std::sync::Arc<Vec<u8>> {
        let mut frame = vec![0u8; len];
        for (i, b) in frame.iter_mut().enumerate() {
            let p = (i / 2) as u32;
            *b = if i % 2 == 0 { (p & 0xff) as u8 } else { ((p >> 8) & 0xff) as u8 };
        }
        std::sync::Arc::new(frame)
    }

    /// Stage the board's next sensor frame; `SocBus::cam_step` then scatters
    /// it into the AXI-GDMA IN channel of trigger 0 (CAM0) at the DVP cadence.
    pub fn set_cam_frame(&mut self, frame: Option<std::sync::Arc<Vec<u8>>>) {
        self.cam_frame = frame;
        self.frame_start = self.acc;
        self.refresh_cam_active();
    }

    /// Advance the sensor clock independently of CAM_START and CAM_RESET
    /// (the S3 `frame_due`, verbatim): true once a whole frame period elapsed.
    pub fn frame_due(&mut self, cycles: u64) -> bool {
        self.acc = self.acc.saturating_add(cycles);
        if self.acc >= self.frame_cycles.max(1) { self.acc %= self.frame_cycles.max(1); true } else { false }
    }

    fn refresh_cam_active(&mut self) {
        let clk = self.sys_on() && ((self.cam_ctrl >> 29) & 3 != 0 || self.cam_clk_word & (1 << 2) != 0);
        self.cam_active = clk && (self.running || self.int_ena & (1 << 2) != 0);
        self.cam_clock_active = clk && (self.cam_active || self.cam_frame.is_some());
    }

    pub fn irq(&self) -> bool {
        self.int_raw & self.int_ena != 0
    }

    /// RGB mode running: LCD_START (USER bit 27) with LCD_RGB_MODE_EN (MISC bit 3).
    pub fn lcd_running(&self) -> bool {
        self.lcd_user & (1 << 27) != 0 && self.lcd_misc & (1 << 3) != 0
    }

    /// i80 mode running: LCD_START (USER bit 27) with LCD_CMD (bit 26): "Be able to
    /// send command in LCD sequence when LCD starts" (lcd_cam_reg.h:522-526).
    pub fn lcd_i80_running(&self) -> bool {
        self.lcd_user & (1 << 27) != 0 && self.lcd_user & (1 << 26) != 0
    }

    /// Data phase: i80 running and the command phase has been emitted/consumed.
    pub fn lcd_data_phase(&self) -> bool {
        self.lcd_i80_running() && !self.lcd_cmd_phase
    }

    /// First data byte ends the command phase and lands in `lcd_fifo` (clamped so a
    /// guest burst cannot grow it without bound). `SocBus::lcdcam_step` emits each
    /// pending `lcd_cmds` byte once (DC=0, tracked by `lcd_cmd_sent`, so a data byte
    /// pushed before the first tick still follows its command) before draining
    /// `lcd_fifo` bytes as data (DC=1) to the board's `lcd_i80` hook.
    pub fn lcd_push_data_byte(&mut self, b: u8) {
        self.lcd_cmd_phase = false;
        if self.lcd_fifo.len() < 65536 {
            self.lcd_fifo.push_back(b);
        }
    }

    /// (active width, active height, bytes per pixel, CPU cycles per frame) from the
    /// timing registers. Fields store value-minus-one 16-bit halves
    /// (lcd_ll timings); bytes-per-pixel is BYTE_MODE[20:19] (8/16/24/32-bit).
    /// Cadence: pclk from LCD_CLOCK (CLK_SEL 1=APLL/2=CLK160 per lcd_cam_reg.h, APLL
    /// unmodelled here so both read 160 MHz; sel 0/3 fall back to the 40 MHz XTAL).
    pub fn lcd_geometry(&self) -> (u32, u32, u32, u64) {
        let ha = (self.lcd_horizontal & 0xffff) + 1;
        let ht = (self.lcd_horizontal >> 16) + 1;
        let va = (self.lcd_vertical & 0xffff) + 1;
        let vt = (self.lcd_vertical >> 16) + 1;
        let bpp = [1, 2, 3, 4][((self.lcd_user >> 19) & 3) as usize];
        let src = match (self.lcd_clock >> 29) & 3 {
            1 | 2 => 160_000_000f64,
            _ => 40_000_000.0,
        };
        let div_num = ((self.lcd_clock >> 9) & 0xff).max(1) as f64;
        let div_b = ((self.lcd_clock >> 17) & 0x3f) as f64;
        let div_a = ((self.lcd_clock >> 23) & 0x3f) as f64;
        let lcd_clk = src / (div_num + if div_a > 0.0 { div_b / div_a } else { 0.0 });
        let n = if self.lcd_clock & (1 << 6) != 0 { 1.0 } else { (self.lcd_clock & 0x3f) as f64 + 1.0 };
        let pclk = (lcd_clk / n).max(1_000_000.0) as u64;
        let frame_px = (ht as u64) * (vt as u64);
        (ha, va, bpp, frame_px * crate::periph::CPU_HZ / pclk)
    }

    pub fn read(&self, off: u32) -> u32 {
        // UPDATE_REG (bit 21, R/W/SC) and LCD_RESET (bit 28, WT) read back cleared.
        match off {
            0x00 => self.lcd_clock,
            0x04 => self.cam_ctrl,
            0x08 => self.cam_ctrl1,
            0x14 => self.lcd_user & !((1 << 21) | (1 << 28)),
            0x18 => self.lcd_misc,
            0x1c => self.lcd_vertical,
            0x20 => self.lcd_horizontal,
            0x28 => self.lcd_rgb_ctrl,
            0x2c => self.lcd_first_cmd,
            0x30 => self.lcd_latter_cmd,
            0x64 => self.int_ena,
            0x68 => self.int_raw,
            0x6c => self.int_raw & self.int_ena,
            _ => self.ram.read(off),
        }
    }

    pub fn write(&mut self, off: u32, v: u32) {
        match off {
            0x00 => self.lcd_clock = v,
            0x04 => {
                self.cam_ctrl = v & !(1 << 4); // CAM_UPDATE_REG is self-clearing
                self.refresh_cam_active();
            }
            0x08 => {
                // CAM_RESET (bit 30) / CAM_AFIFO_RESET (bit 31) are WT; CAM_START (29) latches.
                self.cam_ctrl1 = v & !((1 << 30) | (1 << 31));
                self.running = v & (1 << 29) != 0;
                if v & (1 << 30) != 0 {
                    self.running = false;
                    self.cam_ctrl1 &= !(1 << 29);
                }
                self.refresh_cam_active();
            }
            0x14 => {
                let was_i80 = self.lcd_i80_running();
                self.lcd_user = v;
                if v & (1 << 28) != 0 {
                    // LCD_RESET: drops queued bytes and any pending command phase
                    self.lcd_line.clear();
                    self.lcd_fifo.clear();
                    self.lcd_acc = 0;
                    self.lcd_cmd_phase = false;
                    self.lcd_cmds.clear();
                    self.lcd_cmd_sent = 0;
                }
                // i80 command phase: the START&CMD rising edge puts FIRST_CMD_VALUE's
                // low byte on the bus for the first cmd cycle, and — with
                // CMD_2_CYCLE_EN (bit 31) — LATTER_CMD_VALUE's low byte for the
                // second (lcd_first/latter_cmd_value descriptions, :760-782). The
                // first data byte ends the phase (`lcd_push_data_byte`).
                if !was_i80 && self.lcd_i80_running() && v & (1 << 28) == 0 {
                    self.lcd_cmd_phase = true;
                    self.lcd_cmd_cycles = if v & (1 << 31) != 0 { 2 } else { 1 };
                    if self.lcd_cmds.len() < 65536 {
                        self.lcd_cmds.push(self.lcd_first_cmd as u8);
                        if self.lcd_cmd_cycles == 2 {
                            self.lcd_cmds.push(self.lcd_latter_cmd as u8);
                        }
                    }
                    if self.lcd_log {
                        eprintln!("[lcd] i80 cmd {:#04x} ({} cycles)", self.lcd_first_cmd & 0xff, self.lcd_cmd_cycles);
                    }
                }
                if !self.lcd_i80_running() {
                    self.lcd_cmd_phase = false;
                }
                if self.lcd_log {
                    eprintln!("[lcd] USER <- {:#010x} (start {} reset {} update {})", v, v >> 27 & 1, v >> 28 & 1, v >> 21 & 1);
                }
            }
            0x18 => {
                self.lcd_misc = v;
                if v & (1 << 27) != 0 {
                    self.lcd_fifo.clear(); // LCD_AFIFO_RESET (WT)
                    if self.lcd_log {
                        eprintln!("[lcd] AFIFO reset");
                    }
                }
            }
            0x1c => self.lcd_vertical = v,
            0x20 => self.lcd_horizontal = v,
            0x28 => self.lcd_rgb_ctrl = v,
            0x2c => self.lcd_first_cmd = v,
            0x30 => self.lcd_latter_cmd = v,
            0x64 => {
                self.int_ena = v;
                self.refresh_cam_active();
            }
            0x68 => self.int_raw &= !v, // INT_RAW is RO/WTC on the S31
            0x70 => self.int_raw &= !v,
            _ => self.ram.write(off, v),
        }
    }
}

impl Device for LcdCam {
    fn read(&mut self, off: u32) -> u32 {
        if !self.clock_on() {
            return 0;
        }
        LcdCam::read(self, off)
    }

    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        if !self.clock_on() {
            return WriteEffect::NONE;
        }
        LcdCam::write(self, off, v);
        WriteEffect::NONE
    }

    fn irq_sources(&self) -> u64 {
        self.irq() as u64
    }

    fn debug(&mut self, on: bool) {
        self.lcd_log = on;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clocked() -> LcdCam {
        let mut cam = LcdCam::new();
        cam.clock_write(0b101); // APB_CLK_EN | SYS_CLK_EN
        cam
    }

    /// LCD i80 command phase (lcd_cam_reg.h:479-550,760-782): FIRST/LATTER_CMD_VAL
    /// (0x2c/0x30) read back; the START+CMD rising edge emits FIRST's low byte for
    /// 1 cycle, or FIRST then LATTER for 2 cycles with CMD_2_CYCLE_EN, and the first
    /// data byte lands in `lcd_fifo` ending the phase. Panel/DMA burst delivery is
    /// the named seam on `lcd_push_data_byte` + `SocBus::lcdcam_step`, proven in
    /// `tests/lcd_i80.rs`, not claimed here.
    #[test]
    fn lcd_i80_command_phase_emits_cmd_then_data() {
        let mut cam = clocked();
        cam.write(0x2c, 0x2c);
        cam.write(0x30, 0x02);
        assert_eq!((cam.read(0x2c), cam.read(0x30)), (0x2c, 0x02), "FIRST/LATTER_CMD_VAL");
        cam.write(0x14, (1 << 26) | (1 << 31)); // CMD + 2-cycle, no START
        assert!(!cam.lcd_i80_running() && cam.lcd_cmds.is_empty() && !cam.lcd_cmd_phase);
        cam.write(0x14, (1 << 27) | (1 << 26) | (1 << 31)); // START+CMD rising
        assert!(cam.lcd_i80_running() && cam.lcd_cmd_phase && !cam.lcd_data_phase());
        assert_eq!(cam.lcd_cmd_cycles, 2);
        assert_eq!(cam.lcd_cmds, vec![0x2c, 0x02], "first then latter cmd byte (DC phase)");
        assert_ne!(cam.read(0x14) & (1 << 26), 0, "LCD_CMD readable");
        cam.lcd_push_data_byte(0xab);
        assert!(!cam.lcd_cmd_phase && cam.lcd_data_phase(), "first data byte ends cmd phase");
        assert_eq!(cam.lcd_fifo.back(), Some(&0xab), "data byte in the fifo observable");
        cam.write(0x14, 0);
        assert!(!cam.lcd_i80_running() && !cam.lcd_cmd_phase);
        cam.write(0x14, (1 << 27) | (1 << 26)); // 1-cycle variant, no 2-cycle bit
        assert_eq!(cam.lcd_cmd_cycles, 1);
        assert_eq!(cam.lcd_cmds, vec![0x2c, 0x02, 0x2c], "1-cycle emits FIRST only");
        cam.write(0x14, 1 << 27);
        assert!(!cam.lcd_i80_running());
        assert_eq!(cam.lcd_cmds.len(), 3, "START without CMD emits no cmd");
        // LCD_RESET (WT bit 28) and UPDATE_REG (SC bit 21) read back cleared and drop state.
        cam.write(0x14, (1 << 27) | (1 << 26) | (1 << 28) | (1 << 21));
        assert_eq!(cam.read(0x14) & ((1 << 28) | (1 << 21)), 0, "RESET/UPDATE self-cleared");
        assert!(cam.lcd_cmds.is_empty() && cam.lcd_cmd_sent == 0 && cam.lcd_fifo.is_empty(), "reset drops queued bytes");
    }

    /// LCD RGB registers (lcd_cam_reg.h:442-705): LCD_START (USER bit 27) alone does
    /// not run, LCD_RGB_MODE_EN (MISC bit 3 — S3 had it at CTRL bit 31) completes
    /// it; the 16-bit value-minus-one timing halves decode to the geometry
    /// (BYTE_MODE 1 = 16-bit), the LCD_VSYNC raw bit reaches INT_ST/irq only
    /// through INT_ENA, and LCD_RESET (USER bit 28) is self-clearing and drops the
    /// line/FIFO state. Register level only (frame delivery is the SocBus step,
    /// proven in `tests/lcd_i80.rs`).
    #[test]
    fn lcd_rgb_registers_gate_running_geometry_and_vsync_int() {
        let mut cam = clocked();
        cam.write(0x00, 0x1234_5600);
        assert_eq!(cam.read(0x00), 0x1234_5600, "LCD_CLOCK");
        cam.write(0x14, (1 << 27) | (1 << 19)); // START | BYTE_MODE=16bit
        assert!(!cam.lcd_running(), "START without RGB mode (MISC bit 3)");
        cam.write(0x18, 1 << 3); // LCD_RGB_MODE_EN in LCD_MISC
        assert!(cam.lcd_running());
        cam.write(0x1c, (69 << 16) | 59); // VT 70, VA 60 (value-1 halves)
        cam.write(0x20, (99 << 16) | 79); // HT 100, HA 80
        let (ha, va, bpp, cycles) = cam.lcd_geometry();
        assert_eq!((ha, va, bpp), (80, 60, 2), "geometry from VERTICAL/HORIZONTAL, 16-bit BYTE_MODE");
        assert!(cycles > 0);
        assert_eq!((cam.read(0x1c), cam.read(0x20)), ((69 << 16) | 59, (99 << 16) | 79), "timing readback");
        cam.write(0x64, 1);
        cam.int_raw |= 1; // INT_ENA LCD_VSYNC, raw set as a finished frame leaves it
        assert_eq!(cam.read(0x68), 1);
        assert_eq!(cam.read(0x6c), 1, "INT_ST masked by INT_ENA");
        assert!(cam.irq());
        cam.write(0x70, 1);
        assert_eq!(cam.read(0x68), 0);
        assert!(!cam.irq(), "INT_CLR drops the raw bit");
        cam.lcd_fifo.extend([1, 2, 3]);
        cam.lcd_line = vec![9];
        cam.lcd_acc = 123;
        cam.write(0x14, (1 << 27) | (1 << 28) | (1 << 19)); // LCD_RESET with START
        assert_eq!(cam.read(0x14) & ((1 << 28) | (1 << 21)), 0, "RESET/UPDATE read back self-cleared");
        assert!(cam.lcd_fifo.is_empty() && cam.lcd_line.is_empty() && cam.lcd_acc == 0, "reset drops queued bytes");
        assert!(cam.lcd_running(), "START+RGB survives the reset bit");
    }

    /// DVP camera MMIO gating (lcd_cam_reg.h:85-258; field positions identical to
    /// S3, so the S3 formula applies): capture is active only with SYS_CLK on,
    /// CAM_CLK_SEL[30:29] non-zero, and (CAM_START latched or CAM_VSYNC int
    /// enabled). CAM_UPDATE_REG (bit 4) is self-clearing; CAM_RESET (bit 30)
    /// drops CAM_START and reads back cleared. Frame/DMA delivery (the
    /// AXI-GDMA CAM0 trigger 0 scatter) is proven in `tests/lcd_i80.rs`.
    #[test]
    fn camera_dvp_gating_mirrors_s3() {
        let mut cam = clocked();
        assert!(!cam.cam_active() && !cam.running());
        cam.write(0x04, 1 << 29); // CAM_CLK_SEL = 1
        assert!(!cam.cam_active(), "clock selected but not started");
        cam.write(0x04, (1 << 29) | (1 << 4)); // + CAM_UPDATE_REG
        assert_eq!(cam.read(0x04) & (1 << 4), 0, "CAM_UPDATE_REG self-clears");
        assert_eq!(cam.read(0x04) >> 29, 1, "CAM_CLK_SEL retained");
        cam.write(0x08, 1 << 29); // CAM_START
        assert!(cam.running() && cam.cam_active() && cam.cam_clock_active(), "started capture clocks");
        cam.write(0x64, 1 << 2); // CAM_VSYNC int enable
        cam.write(0x08, 0); // CAM_START dropped, int path keeps it active (S3 formula)
        assert!(!cam.running() && cam.cam_active(), "vsync-int path keeps capture active");
        cam.write(0x08, (1 << 29) | (1 << 30) | (1 << 31)); // START|RESET|AFIFO_RESET
        assert!(!cam.running(), "CAM_RESET drops the start");
        assert_eq!(cam.read(0x08) & ((1 << 29) | (1 << 30) | (1 << 31)), 0, "START dropped, WT bits clear");
        cam.write(0x64, 0);
        assert!(!cam.cam_active());
        cam.write(0x08, 1 << 29);
        assert!(cam.cam_active());
        cam.write(0x04, 0); // CAM_CLK_SEL = 0 disables XCLK
        assert!(!cam.cam_active() && !cam.cam_clock_active(), "no clock select, no capture");
        assert!(cam.running(), "start latch survives clock deselect");
        cam.write(0x04, 1 << 29);
        assert!(cam.cam_active());
        cam.clock_write(0b001); // SYS_CLK off (APB only, no reset)
        assert!(!cam.cam_active() && !cam.cam_clock_active(), "module clock gated off");
        assert!(cam.running(), "start latch survives clock gating");
        cam.clock_write(0b101);
        assert!(cam.cam_active(), "SYS_CLK back on reactivates");
    }

    /// The S31 HP_SYS CAM clock word (hp_sys_clkrst_reg.h:3470-3478,
    /// esp_hal_cam cam_ll.h:75-105): CAM_CLK_EN (bit 2) at +0x158 sources the
    /// capture clock even though the v6.1 guest leaves CAM_CTRL[30:29] at
    /// zero (`no clock` in lcd_cam_reg.h:158-164) — the shape the camcap2
    /// boot presents (CAM_CTRL=0x100 VS_EOF_EN only). Clearing CAM_CLK_EN
    /// deactivates again; the word reads back verbatim.
    #[test]
    fn camera_hp_sys_cam_clock_enables_capture_without_cam_clk_sel() {
        let mut cam = clocked();
        cam.cam_clock_write((1 << 2) | 1); // CAM_CLK_EN | PLL160M sel
        assert_eq!(cam.cam_clock_read(), 0b101);
        assert!(!cam.cam_active(), "clock selected but not started");
        cam.write(0x08, 1 << 29); // CAM_START
        assert!(cam.running() && cam.cam_active() && cam.cam_clock_active(), "HP_SYS CAM clock sources capture");
        cam.cam_clock_write(1); // sel kept, CAM_CLK_EN dropped
        assert!(!cam.cam_active() && !cam.cam_clock_active(), "CAM_CLK_EN off gates capture");
        assert!(cam.running(), "start latch survives clock deselect");
        cam.cam_clock_write((1 << 2) | 3); // DEFAULT sel=3 as the guest writes it
        assert!(cam.cam_active(), "guest DEFAULT select still clocks capture");
    }

    /// The HP_SYS_CLKRST LCDCAM_CTRL0 gate: unclocked MMIO reads zero and drops
    /// writes; APB_RST_EN (or RST_EN without FORCE_NORST) resets the block while
    /// FORCE_NORST holds the reset off (hp_sys_clkrst_reg.h:3347-3385).
    #[test]
    fn lcdcam_pcr_gate_and_reset() {
        let mut cam = LcdCam::new();
        assert!(!cam.clock_on() && !cam.sys_on());
        Device::write(&mut cam, 0x2c, 0x2c);
        assert_eq!(Device::read(&mut cam, 0x2c), 0, "unclocked: zero read, dropped write");
        cam.clock_write(0b001); // APB only
        assert!(cam.clock_on() && !cam.sys_on());
        Device::write(&mut cam, 0x2c, 0x2c);
        assert_eq!(Device::read(&mut cam, 0x2c), 0x2c);
        cam.clock_write(0b101 | (1 << 4)); // + FORCE_NORST
        assert!(cam.sys_on());
        cam.clock_write(0b101 | (1 << 3) | (1 << 4)); // RST_EN held off by FORCE_NORST
        assert_eq!(Device::read(&mut cam, 0x2c), 0x2c, "FORCE_NORST: no reset");
        cam.clock_write(0b101 | (1 << 3)); // RST_EN resets
        assert_eq!(Device::read(&mut cam, 0x2c), 0, "RST_EN resets the block");
        assert_eq!(cam.clock_read(), 0b1101, "clock word latches masked to bits 4:0");
        cam.clock_write(0b101);
        Device::write(&mut cam, 0x2c, 0x2c);
        cam.clock_write(0b101 | (1 << 1)); // APB_RST_EN resets
        assert_eq!(Device::read(&mut cam, 0x2c), 0, "APB_RST_EN resets the block");
    }
}
