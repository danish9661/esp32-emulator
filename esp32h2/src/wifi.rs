//! The H2's modem baseband block (`0x600A0000`, block 0xa0), as far as the closed
//! 802.15.4/BLE PHY library has asked for it so far.
//!
//! The H2 has no Wi-Fi MAC (no `SOC_WIFI_SUPPORTED` in IDF v5.5.4
//! `soc/esp32h2/include/soc/soc_caps.h`), and its `register/soc/reg_base.h` carries no
//! `DR_REG_MODEM0_BASE` macro — but the modem baseband registers are real silicon at
//! `0x600A0000` and actively driven by the closed PHY library: `reg_base.h:71` defines
//! `PWDET_CONF_REG 0x600A0810` (`:72` defines the neighbouring `IEEE802154_REG_BASE
//! 0x600A3000`, block 0xa3, mounted as `radio`), and `soc_caps.h:94` defines
//! `SOC_MODEM_CLOCK_SUPPORTED 1`. Accesses to the unmounted block fell through to misc
//! RAM, which stored the guest's writes but never synthesised the ready bits — both H2
//! IDF guests (OpenThread `ot_cli`, Zigbee `HA_on_off_switch`) spun forever in the
//! library's `pwdet_tone_start` (evidence: `docs/evidence/c5h2-thread-zigbee-boot/
//! README.md`, divergence 3).
//!
//! The model is the C6-generation one from `esp32c6/src/wifi.rs` (`ModemBb`), whose
//! offsets the H2 library polls identically (same libphy disassembly addresses):
//! channel switch, PWDET tone readback and IQ-estimate handshakes. Register RAM plus
//! the handshakes the PHY library polls:
//!
//! - **Channel switch.** The ROM's `freq_chan_en_sw` puts the channel index into `+0xC0`
//!   bits 13:7 and pulses bit 14 (start); the library's `ram_set_chan_freq_sw_start`
//!   then spins on `+0xCC` bit 8 (done). The synthesiser settling is not modelled: the
//!   switch is done at the start pulse, and stays done until the next one.
//! - **PWDET tone readback.** `+0x814` reads back `7 << 14` (bits [16:14] == 7) while
//!   PWDET_CONF (`+0x810`, `reg_base.h:71` above) bit 0 is set — the tone-started
//!   state `pwdet_tone_start` spins on (poll at `0x600A0814` after setting
//!   `0x600A0810` bit 0, per the evidence disassembly).
//! - **IQ estimate.** `iq_est_enable` sets `+0x474` bit 1 (start) and spins on `+0x4A0`
//!   bit 16 (done), per the same disassembly. There is no signal to estimate: done
//!   follows the start bit, and the result registers read as written, zero.
use esp_periph::{Device, RegRam, WriteEffect};

pub struct ModemBb {
    ram: RegRam,
    chan_done: bool,
    /// the channel index of the last switch, and how many there were (for `--debug` and tests)
    pub chan_index: u32,
    pub chan_switches: u32,
}
impl Default for ModemBb { fn default() -> Self { Self::new() } }
impl ModemBb {
    pub fn new() -> Self { ModemBb { ram: RegRam::new(), chan_done: false, chan_index: 0, chan_switches: 0 } }
}

const FREQ_CHAN: u32 = 0xc0;
const FREQ_CHAN_START: u32 = 1 << 14;
const FREQ_STATUS: u32 = 0xcc;
const FREQ_STATUS_DONE: u32 = 1 << 8;
const IQ_EST: u32 = 0x474;
const IQ_EST_START: u32 = 1 << 1;
const IQ_EST_STATUS: u32 = 0x4a0;
const IQ_EST_DONE: u32 = 1 << 16;

impl Device for ModemBb {
    fn read(&mut self, off: u32) -> u32 {
        match off {
            // Inferred from libphy txdc_cal_new: ideal zero DC imbalance, synchronous completion.
            0x418 => self.ram.read(off) & 0x003f_ffff | (u32::from(self.ram.read(off) & 1 != 0) << 22),
            0x814 => if self.ram.read(0x810) & 1 != 0 { 7 << 14 } else { 0 },
            FREQ_STATUS => self.ram.read(off) & !FREQ_STATUS_DONE | if self.chan_done { FREQ_STATUS_DONE } else { 0 },
            IQ_EST_STATUS => self.ram.read(off) & !IQ_EST_DONE | if self.ram.read(IQ_EST) & IQ_EST_START != 0 { IQ_EST_DONE } else { 0 },
            _ => self.ram.read(off),
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        if off == FREQ_CHAN && v & FREQ_CHAN_START != 0 && self.ram.read(off) & FREQ_CHAN_START == 0 {
            self.chan_index = (v >> 7) & 0x7f;
            self.chan_switches += 1;
            self.chan_done = true;
        }
        self.ram.write(off, v);
        WriteEffect::NONE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `pwdet_tone_start` (evidence divergence 3): set PWDET_CONF `+0x810` bit 0, then
    /// `+0x814` bits [16:14] must read 7.
    #[test]
    fn modem_bb_pwdet_tone_readback() {
        let mut m = ModemBb::new();
        assert_eq!(m.read(0x814), 0);
        m.write(0x810, 1);
        assert_eq!(m.read(0x814), 7 << 14);
        m.write(0x810, 0);
        assert_eq!(m.read(0x814), 0);
    }

    /// `iq_est_enable` (evidence divergence 3): set `+0x474` bit 1, then `+0x4A0`
    /// bit 16 (done) must read set.
    #[test]
    fn modem_bb_iq_est_done() {
        let mut m = ModemBb::new();
        assert_eq!(m.read(0x4a0) & (1 << 16), 0);
        m.write(0x474, 1 << 1);
        assert_eq!(m.read(0x4a0) & (1 << 16), 1 << 16);
        m.write(0x474, 0);
        assert_eq!(m.read(0x4a0) & (1 << 16), 0);
    }

    /// Channel switch (C6 pattern): index in `+0xC0` bits 13:7, start pulse bit 14,
    /// done on `+0xCC` bit 8, latched until the next pulse.
    #[test]
    fn modem_bb_chan_switch_done() {
        let mut m = ModemBb::new();
        assert_eq!(m.read(FREQ_STATUS) & FREQ_STATUS_DONE, 0);
        m.write(FREQ_CHAN, 13 << 7 | FREQ_CHAN_START);
        assert_eq!(m.chan_index, 13);
        assert_eq!(m.chan_switches, 1);
        assert_eq!(m.read(FREQ_STATUS) & FREQ_STATUS_DONE, FREQ_STATUS_DONE);
    }
}
