//! JPEG codec register model (ESP32-P4 `DR_REG_JPEG_BASE` 0x50086000;
//! IDF v5.5.4 `components/soc/esp32p4/register/hw_ver1/soc/jpeg_reg.h`).
//!
//! Modelled: register storage for the configuration window, `JPEG_FSM_RST`
//! (bit 0, self-clearing on completion) and `JPEG_START` (bit 1) at `+0x00`,
//! and the DONE interrupt (`INT_RAW +0x38` bit 0, `INT_ENA +0x3c`,
//! `INT_ST +0x40`, WTC clear) raised the moment START is written — the
//! codec's data plane (real encode/decode through the DMA linklist) is NOT
//! modelled: transfers complete with the done interrupt and no pixels move.
//! Drivers probing the block therefore complete instead of hanging; image
//! contents must not be trusted. DATE at `+0x3f8` reads the hardware version.

use crate::device::{Device, WriteEffect};

const REG_WORDS: usize = 0x1000 / 4;
const CONFIG: u32 = 0x00;
const INT_RAW: u32 = 0x38;
const INT_ENA: u32 = 0x3c;
const INT_ST: u32 = 0x40;
const DATE: u32 = 0x3f8;
const DONE: u32 = 1 << 0;

pub struct Jpeg {
    regs: [u32; REG_WORDS],
}

impl Default for Jpeg {
    fn default() -> Self { Self::new() }
}

impl Jpeg {
    pub fn new() -> Self {
        let mut regs = [0u32; REG_WORDS];
        regs[DATE as usize / 4] = 0x2107_1100; // DATE (jpeg_reg.h)
        Self { regs }
    }
    fn get(&self, off: u32) -> u32 { self.regs[(off / 4) as usize] }
    fn set(&mut self, off: u32, v: u32) { self.regs[(off / 4) as usize] = v; }
}

impl Device for Jpeg {
    fn read(&mut self, off: u32) -> u32 {
        match off {
            INT_ST => self.get(INT_RAW) & self.get(INT_ENA),
            INT_RAW => self.get(INT_RAW),
            _ => self.get(off),
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        match off {
            CONFIG => {
                // FSM_RST self-clears; START raises DONE immediately in this model.
                let mut stored = v & !1; // FSM_RST reads back 0 after reset completes
                if v & (1 << 1) != 0 {
                    self.set(INT_RAW, self.get(INT_RAW) | DONE);
                    stored &= !(1 << 1); // START self-clears once done
                }
                self.set(CONFIG, stored);
                WriteEffect::NONE
            }
            INT_ENA => { self.set(INT_ENA, v); WriteEffect::NONE }
            INT_RAW => { self.set(INT_RAW, self.get(INT_RAW) & !v); WriteEffect::NONE } // WTC
            INT_ST => WriteEffect::NONE, // read-only
            DATE => WriteEffect::NONE,   // read-only
            _ => { self.set(off, v); WriteEffect::NONE }
        }
    }
    fn irq_sources(&self) -> u64 { u64::from(self.get(INT_RAW) & self.get(INT_ENA)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Device;

    #[test]
    fn start_raises_done_and_wtc_clears() {
        let mut j = Jpeg::new();
        j.write(INT_ENA, DONE);
        j.write(CONFIG, 1 << 1);
        assert_ne!(j.irq_sources(), 0, "DONE masked in after START");
        assert_eq!(j.read(INT_ST) & DONE, DONE);
        j.write(INT_RAW, DONE);
        assert_eq!(j.irq_sources(), 0, "WTC cleared DONE");
        // FSM_RST reads back cleared; config round-trips.
        j.write(CONFIG, 0x1f0);
        assert_eq!(j.read(CONFIG), 0x1f0);
        assert_ne!(j.read(DATE), 0, "DATE present");
    }
}
