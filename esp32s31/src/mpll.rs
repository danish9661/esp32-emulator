//! S31 functional MPLL control, not an analog lock or silicon settling model.
//! ESP-IDF6.1 fff9895c82d744c7237be8847347bdd1b07c6643:
//! lp_clkrst_reg.h MSPI_DIV(+0x54),hp_sys_clkrst_reg.h ANA_PLL_CTRL0(+0x174),
//! esp_hal_clock/esp32s31/include/hal/clk_tree_ll.h and rtc_clk.c.
use emu_core::Fault;
pub struct Mpll { div: u32, powered: bool, stop: bool, done: bool, left: Option<u8> }
impl Default for Mpll {
    fn default() -> Self { Self { div: 0xc1, powered: false, stop: false, done: false, left: None } }
}
impl Mpll {
    pub fn divider(&self) -> u32 { self.div }
    pub fn write_divider(&mut self, value: u32) -> Result<(), Fault> {
        // LL uses reference1 (divide2); charge-pump/filter tuning is unsupported.
        if value & 0x307 != 1 { return Err(Fault::Prohibited); }
        // A new divider recalibrates while CAL_STOP is clear: IDF writes it after clearing
        // CAL_STOP and only then polls MSPI_CAL_END (rtc_clk.c mpll configure).
        self.div = value & 0x3ff; self.done = false;
        if !self.stop { self.left = Some(16); }
        Ok(())
    }
    /// Power-up with CAL_STOP clear (its reset value) starts a calibration, so one requested
    /// before the PLL was powered completes once it is.
    pub fn set_power(&mut self, on: bool) {
        if on && !self.powered && !self.stop && !self.done && self.left.is_none() { self.left = Some(16); }
        self.powered = on; if !on { self.done = false; self.left = None; }
    }
    pub fn control(&self) -> u32 { u32::from(self.done) << 8 | u32::from(self.stop) << 9 }
    pub fn write_control(&mut self, value: u32) {
        self.stop = value & (1 << 9) != 0;
        if self.stop { self.left = None; } else { self.done = false; self.left = Some(16); }
    }
    /// Sixteen private runner quanta, not measured PLL settling time. Completion
    /// requires power, an explicit start and supported dividers — not the analog
    /// I2C master or the modem clock: the S31 MPLL is fully digital (no regi2c),
    /// and U-Boot SPL `psram_mpll_init` (espressif/u-boot integration/
    /// v2024.07-esp32s31 @e5dff8d3, board/espressif/esp32s31/spl_psram.c) powers
    /// it via the PMU, clears MSPI_CAL_STOP, writes fb_div and polls MSPI_CAL_END
    /// on silicon without enabling either. IDF v6.1 (fff9895c)
    /// `rtc_clk_mpll_configure` wraps its call in the regi2c-master clock enable
    /// as driver discipline; that enable is not a silicon prerequisite here.
    pub fn advance(&mut self, quanta: u32) {
        if !self.powered || self.stop { return; }
        if let Some(left) = self.left {
            if quanta >= u32::from(left) { self.left = None; self.done = true; }
            else { self.left = Some(left - quanta as u8); }
        }
    }
    pub fn output_hz(&self) -> Option<u64> {
        if self.powered && self.done { Some(40_000_000 * u64::from(((self.div >> 3) & 31) + 1) / 2) } else { None }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mpll_needs_power_and_elapsed_quanta_not_a_written_done_bit() {
        let mut m = Mpll::default(); assert_eq!(m.divider(), 0xc1);
        m.write_control(0x300); m.advance(100); assert_eq!(m.control(), 0x200); // DONE is not data.
        m.set_power(true); m.advance(100); assert_eq!(m.output_hz(), None); // CAL_STOP set: no calibration.
        // No analog-master/modem input exists to gate on (fully digital MPLL);
        // the SPL-shaped sequence completes on power + quanta alone.
        m.write_control(0x100);
        m.advance(15); assert_eq!(m.output_hz(), None); m.advance(1); assert_eq!(m.output_hz(), Some(500_000_000));
        m.write_control(0x300); assert_eq!(m.control(), 0x300);
        m.set_power(false); assert_eq!(m.control(), 0x200); m.set_power(true); m.advance(100); assert_eq!(m.output_hz(), None);
        m.write_control(0); m.advance(4); m.write_control(0x200); m.advance(100); assert_eq!(m.output_hz(), None);
    }
    #[test]
    fn mpll_divider_is_real_state_and_invalid_tuning_does_not_mutate_it() {
        let mut m = Mpll::default(); m.set_power(true); m.write_control(0);
        m.advance(15); m.write_divider((19 << 3) | 1).unwrap();
        m.advance(1); assert_eq!(m.output_hz(), None); m.advance(15); assert_eq!(m.output_hz(), Some(400_000_000));
        for bad in [0, 2, 0x1c1, 0x2c1] { assert_eq!(m.write_divider(bad), Err(Fault::Prohibited)); assert_eq!(m.output_hz(), Some(400_000_000)); }
        m.set_power(false); assert_eq!(m.output_hz(), None);
    }
    #[test]
    fn calibration_requested_before_power_up_completes_after_power_up() {
        let mut m = Mpll::default(); m.write_control(0); m.advance(100); assert_eq!(m.control(), 0); // unpowered: nothing yet
        m.set_power(true); m.advance(15); assert_eq!(m.output_hz(), None);
        m.advance(1); assert_eq!(m.control(), 0x100); assert_eq!(m.output_hz(), Some(500_000_000));
    }
    #[test]
    fn divider_write_recalibrates_while_cal_stop_is_clear() {
        let mut m = Mpll::default(); m.set_power(true); m.advance(16); assert_eq!(m.output_hz(), Some(500_000_000));
        m.write_divider((19 << 3) | 1).unwrap(); assert_eq!(m.control(), 0); assert_eq!(m.output_hz(), None);
        m.advance(16); assert_eq!(m.output_hz(), Some(400_000_000));
        m.write_control(0x200); m.write_divider((24 << 3) | 1).unwrap(); m.advance(100); assert_eq!(m.output_hz(), None); // CAL_STOP: no recalibration
    }
}
