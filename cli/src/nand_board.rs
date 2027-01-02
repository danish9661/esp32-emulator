//! `--nand FILE,cs=PIN[,chip=NAME]`: a serial NAND flash on an SPI bus, selected by
//! chip-select GPIO. A `BoardModel` decorator: when the asserted CS (the low-outputs
//! mask in `SpiPins`) matches a NAND's pin, the transfer goes to the NAND model;
//! everything else delegates to the wrapped board unchanged.

use esp_periph::spi_nand::{FileNandStore, SpiNand};
use esp_soc::board::{BoardModel, SpiPins};

/// One `--nand` attachment: CS pin + device model over its image file.
pub struct NandDev {
    pub cs: u8,
    pub dev: SpiNand<FileNandStore>,
}

pub struct NandBoard {
    inner: Box<dyn BoardModel>,
    pub devs: Vec<NandDev>,
}

impl NandBoard {
    pub fn new(inner: Box<dyn BoardModel>, devs: Vec<NandDev>) -> Self {
        Self { inner, devs }
    }

    /// The NAND selected by this transfer's asserted-CS mask, if its CS pin is low.
    fn selected(&mut self, pins: &SpiPins) -> Option<&mut SpiNand<FileNandStore>> {
        let hit = self.devs.iter().position(|d| (pins.cs >> d.cs) & 1 == 1);
        hit.map(|i| &mut self.devs[i].dev)
    }
}

impl BoardModel for NandBoard {
    fn name(&self) -> &'static str { self.inner.name() }

    fn uses_spi_pins(&self) -> bool { true }

    fn spi_transfer_pins(&mut self, host: u8, pins: SpiPins, tx: &[u8], rx_len: usize) -> Vec<u8> {
        if let Some(dev) = self.selected(&pins) {
            return dev.exchange(tx, rx_len);
        }
        self.inner.spi_transfer_pins(host, pins, tx, rx_len)
    }

    fn spi_transfer(&mut self, host: u8, tx: &[u8], rx_len: usize) -> Vec<u8> {
        // No pin routing on this path: CS cannot be identified, so delegate.
        self.inner.spi_transfer(host, tx, rx_len)
    }

    // Everything else delegates untouched (trait defaults exist for the rest).
    fn i2c_devices(&mut self) -> Vec<(u8, u8, Box<dyn esp_periph::i2c::I2cDevice>)> { self.inner.i2c_devices() }
    fn named_pin(&self, name: &str) -> Option<u8> { self.inner.named_pin(name) }
    fn gpio_changes(&mut self, changes: &[(u8, bool)]) { self.inner.gpio_changes(changes) }
    fn gpio_output_at(&mut self, cycle: esp_soc::board::VirtualCycle, changes: &[(u8, bool)], enabled: u64, output: u64) {
        self.inner.gpio_output_at(cycle, changes, enabled, output)
    }
    fn rmt_frame(&mut self, pin: u8, bits: &[bool]) { self.inner.rmt_frame(pin, bits) }
    fn uart_tx(&mut self, cycle: esp_soc::board::VirtualCycle, route: esp_soc::uart::UartRoute, byte: u8) {
        self.inner.uart_tx(cycle, route, byte)
    }
    fn uart_rx(&mut self, cycle: esp_soc::board::VirtualCycle) -> Vec<esp_soc::uart::UartInput> { self.inner.uart_rx(cycle) }
    fn gpio_events(&self) -> u64 { self.inner.gpio_events() }
    fn set_rtc_epoch(&mut self, seconds: u64) -> bool { self.inner.set_rtc_epoch(seconds) }
    fn set_imu_motion(&mut self, mode: u32) -> bool { self.inner.set_imu_motion(mode) }
    fn imu_motion(&self) -> u32 { self.inner.imu_motion() }
}

/// One parsed `--nand` spec.
pub struct NandSpec {
    pub image: std::path::PathBuf,
    pub cs: u8,
    pub chip: &'static esp_periph::spi_nand::NandChip,
}

/// Parse `FILE,cs=PIN[,chip=NAME]`.
pub fn parse_nand_spec(text: &str) -> Result<NandSpec, String> {
    let mut fields = text.split(',');
    let image = fields.next().unwrap_or("").trim();
    if image.is_empty() { return Err("--nand needs FILE,cs=PIN".into()); }
    let mut cs: Option<u8> = None;
    let mut chip_name = "gd5f1gm7";
    for f in fields {
        let f = f.trim();
        if f.is_empty() { continue; }
        let Some((k, v)) = f.split_once('=') else {
            return Err(format!("--nand: bad field {f:?} (expected cs=PIN or chip=NAME)"));
        };
        match k.trim() {
            "cs" => cs = Some(v.trim().parse().map_err(|_| format!("--nand: cs={v:?} is not a pin number"))?),
            "chip" => chip_name = v.trim(),
            other => return Err(format!("--nand: unknown field {other:?} (cs, chip)")),
        }
    }
    let Some(cs) = cs else { return Err("--nand needs cs=PIN (the GPIO the firmware selects the NAND with)".into()) };
    let Some(chip) = esp_periph::spi_nand::NandChip::by_name(chip_name) else {
        let names: Vec<&str> = esp_periph::spi_nand::CHIPS.iter().map(|c| c.name).collect();
        return Err(format!("--nand: unknown chip {chip_name:?} (one of {})", names.join(", ")));
    };
    Ok(NandSpec { image: std::path::PathBuf::from(image), cs, chip })
}

/// Open every `--nand` device and wrap `board` in a [`NandBoard`] (no-op when empty).
pub fn wrap_board(board: Box<dyn BoardModel>, specs: &[NandSpec]) -> Box<dyn BoardModel> {
    if specs.is_empty() { return board; }
    let mut devs = Vec::new();
    for s in specs {
        let store = FileNandStore::open(&s.image, s.chip.record_len())
            .unwrap_or_else(|e| { eprintln!("--nand: {e}"); std::process::exit(2) });
        eprintln!("[emu] SPI NAND {} ({}+{} B/page, {} blocks) on CS GPIO{}", s.chip.name, s.chip.page_main, s.chip.page_spare, s.chip.blocks, s.cs);
        devs.push(NandDev { cs: s.cs, dev: SpiNand::new(store, s.chip) });
    }
    Box::new(NandBoard::new(board, devs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_parsing() {
        let s = parse_nand_spec("nand.img,cs=23").unwrap();
        assert_eq!(s.cs, 23);
        assert_eq!(s.chip.name, "gd5f1gm7");
        let s = parse_nand_spec("nand.img,cs=5,chip=zb35q01c").unwrap();
        assert_eq!(s.chip.jedec, &[0x5e, 0xc1]);
        assert!(parse_nand_spec("nand.img").is_err());
        assert!(parse_nand_spec("nand.img,cs=1,chip=bogus").is_err());
        assert!(parse_nand_spec(",cs=1").is_err());
    }
}
