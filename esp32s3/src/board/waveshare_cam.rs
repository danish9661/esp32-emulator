use crate::i2c::I2cDevice;
use esp_soc::board::BoardModel;
use esp_soc::picture;

/// The one OV5640 on GPIO8 (SDA) / GPIO7 (SCL). esp32-camera's SCCB_Init defaults to
/// I2C1 (CONFIG_SCCB_HARDWARE_I2C_PORT1, esp32-camera v2.1.4 Kconfig) while esp_video
/// guests use I2C0, so both controllers share this register file when routed to 7/8
/// (cf. ai-thinker-cam, esp32/src/board/aithinker.rs).
struct Sccb5640 { sensor: std::sync::Arc<std::sync::Mutex<esp_soc::camera::Ov5640>> }
impl I2cDevice for Sccb5640 {
    fn pins(&self) -> Option<(u8, u8)> { Some((8, 7)) }
    fn start(&mut self, read: bool) -> bool { self.sensor.lock().unwrap().start(read) }
    fn write(&mut self, b: u8) -> bool { self.sensor.lock().unwrap().write(b) }
    fn read(&mut self) -> u8 { self.sensor.lock().unwrap().read() }
    fn stop(&mut self) { self.sensor.lock().unwrap().stop(); }
}

/// Waveshare ESP32-S3-CAM-OV5640: OV5640 on the LCD_CAM DVP port (SCCB on GPIO 7/8),
/// CH32V003 IO expander, ES8311 speaker codec + ES7210 mic ADC on I2C0, audio on I2S0
/// (MCLK 10, BCLK 11, LRCLK 12, DIN 13, DOUT 14), buttons GPIO 0 / 15.
pub struct WaveshareCam { pub gpio_events: u64, pub preview_dirty: bool, camera: esp_soc::camera::Ov5640Camera, pub frames: u64 }
impl Default for WaveshareCam { fn default() -> Self { Self::new() } }

impl WaveshareCam { pub fn new() -> Self { WaveshareCam { gpio_events: 0, preview_dirty: false, camera: Default::default(), frames: 0 } } }
impl BoardModel for WaveshareCam {
    fn name(&self) -> &'static str { "waveshare-cam" }
    fn gpio_changes(&mut self, changes: &[(u8, bool)]) { self.gpio_events += changes.len() as u64; }
    fn gpio_events(&self) -> u64 { self.gpio_events }
    fn set_camera_picture(&mut self, p: picture::Picture) -> Result<(), &'static str> {
        self.camera.set_camera_picture(p)?;
        self.preview_dirty = true;
        Ok(())
    }
    fn camera_preview(&self, w: u32, h: u32) -> Option<Vec<u8>> { self.camera.camera_preview(w, h) }
    fn camera_frame(&mut self) -> Option<(u32, u32, std::sync::Arc<Vec<u8>>)> {
        let frame = self.camera.camera_frame();
        if frame.is_some() { self.frames += 1; }
        frame
    }
    fn i2c_devices(&mut self) -> Vec<(u8, u8, Box<dyn crate::i2c::I2cDevice>)> {
        use crate::i2c::*;
        let sensor = std::sync::Arc::new(std::sync::Mutex::new(Ov5640::new(self.camera.sensor.clone())));
        vec![
            (0, 0x24, Box::new(Ch32v003::new())),
            (0, 0x3c, Box::new(Sccb5640 { sensor: sensor.clone() })),
            (1, 0x3c, Box::new(Sccb5640 { sensor })),
            (0, 0x18, Box::new(Reg8Device::new("es8311", &[(0xfd, 0x83), (0xfe, 0x11)]))),
            (0, 0x40, Box::new(Reg8Device::new("es7210", &[(0x3d, 0x72), (0x3e, 0x10)]))),
        ]
    }
}
