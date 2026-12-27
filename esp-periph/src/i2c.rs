//! I2C master controller (I2C0/I2C1) and the `I2cDevice` trait the board's bus devices implement.
//! The controller executes the command list (RSTART/WRITE/READ/STOP/END) written by the driver
//! after `trans_start`, clocking bytes between the FIFOs and addressed devices, and raises the
//! NACK / END_DETECT / TRANS_COMPLETE interrupts the IDF `i2c_master` driver waits for.
use crate::device::{Device, WriteEffect};
use crate::regram::RegRam;
use std::collections::VecDeque;
use emu_core::ClockDomain;

pub mod m5;

pub trait I2cDevice {
    /// Current 7-bit address, sampled after each data write. Defaults to the attached address.
    fn address(&self, configured: u8) -> u8 { configured }
    /// Match the address and start the transfer; override for aliases or general calls.
    fn start_address(&mut self, configured: u8, address: u8, read: bool) -> bool {
        self.address(configured) == address && self.start(read)
    }
    /// Optional physical (SDA, SCL) attachment. None keeps controller-only addressing.
    fn pins(&self) -> Option<(u8, u8)> { None }
    /// Address phase: the master addressed this device for a read (`read`) or a write. Return ACK.
    fn start(&mut self, _read: bool) -> bool { true }
    /// One data byte from the master. Return ACK.
    fn write(&mut self, b: u8) -> bool;
    /// One data byte to the master.
    fn read(&mut self) -> u8;
    fn stop(&mut self) {}
    /// Nanoseconds the device holds SCL low after the byte just exchanged (address, write or read),
    /// before the master's next clock. Asked after each of those callbacks by the scheduled controller
    /// (S3/C3/C6/P4/S31); the classic ESP32's synchronous one ignores it. Zero keeps the byte schedule.
    fn stretch_ns(&mut self) -> u64 { 0 }
    /// Nanoseconds the device holds SCL low *before* the ACK of a data byte it is about to receive.
    fn stretch_before_ack_ns(&mut self, _byte: u8) -> u64 { 0 }
}

pub const INT_END_DETECT: u32 = 1 << 3;
pub const INT_TRANS_COMPLETE: u32 = 1 << 7;
pub const INT_TIMEOUT: u32 = 1 << 8;
pub const INT_NACK: u32 = 1 << 10;

pub struct I2c<const N: usize = 8> {
    pub regs: RegRam,
    tx: VecDeque<u8>,
    rx: VecDeque<u8>,
    pub int_raw: u32,
    pub int_ena: u32,
    /// Boxed so the controller keeps main's size and field layout.
    program: Box<Program<N>>,
    devices: Vec<(u8, Box<dyn I2cDevice>)>,
    cur: Vec<usize>,
    /// Controller clock ticks until the current command step completes; `None` while idle.
    remaining: Option<u64>,
    pins: Option<(u8, u8)>,
    expect_addr: bool,
    nack: bool,
    pub log: bool,
    pub transactions: u64,
    command_index: u8,
    byte_index: u8,
    /// Slave personality, armed by a guest write to SLAVE_ADDR (0x10); see `slave_host_write`.
    slave_configured: bool,
    slave_addressed: bool,
    slave_rw: bool,
}

struct Program<const N: usize> {
    cmd: [u32; N],
    /// C6 supplies its PCR divider in the S3/C3 CLK_CONF layout.
    external_clock_config: Option<u32>,
    /// Ticks a device holds SCL low before the next step; `timed_out` when that step is TIME_OUT instead.
    stretch: u64,
    timed_out: bool,
}

impl I2c { pub fn new() -> Self { Self::with_slots() } }
/// IDF v5.5.4 esp32 i2c_reg.h: sixteen slots; i2c_ll.h: opcodes 0/1/2/3/4.
impl I2c<16> { pub fn new_classic() -> Self { Self::with_slots() } }
// Non-generic method bodies keep one modern implementation across S3/C3/C6.
macro_rules! i2c_impl { ($n:literal) => {
impl I2c<$n> {
    fn with_slots() -> Self {
        I2c { regs: RegRam::new(), tx: VecDeque::new(), rx: VecDeque::new(), int_raw: 0, int_ena: 0, program: Box::new(Program { cmd: [0; $n], external_clock_config: None, stretch: 0, timed_out: false }),
              devices: Vec::new(), cur: Vec::new(), remaining: None, pins: None, expect_addr: false, nack: false, log: false, transactions: 0,
              command_index: 0, byte_index: 0, slave_configured: false, slave_addressed: false, slave_rw: false }
    }
    fn idle(&mut self) {
        self.remaining = None; self.cur.clear(); self.expect_addr = false;
        self.program.stretch = 0; self.program.timed_out = false;
    }
    /// Peripheral reset line (SYSTEM_PERIP_RST_EN0.I2C_EXTn_RST): stops any held transaction and
    /// clears registers, FIFOs, commands and interrupts; attached devices, pins and PCR clock stay.
    pub fn reset(&mut self) {
        self.idle();
        self.regs = RegRam::new(); self.tx.clear(); self.rx.clear(); self.int_raw = 0; self.int_ena = 0;
        self.program.cmd = [0; $n]; self.nack = false; self.command_index = 0; self.byte_index = 0;
        self.slave_configured = false; self.slave_addressed = false; self.slave_rw = false;
    }
    /// C6 supplies its PCR divider in the S3/C3 CLK_CONF layout.
    pub fn set_external_clock_config(&mut self, config: Option<u32>) { self.program.external_clock_config = config; }
    /// A device attached at an occupied address and pin pair replaces the one there: a board swapped before
    /// boot (`esp32sim_set_measured_te`) must not leave the old board's devices answering.
    pub fn attach(&mut self, addr: u8, dev: Box<dyn I2cDevice>) {
        match self.devices.iter_mut().find(|(attached, old)| *attached == addr && old.pins() == dev.pins()) {
            Some(slot) => slot.1 = dev,
            None => self.devices.push((addr, dev)),
        }
    }
    pub fn has_pinned_devices(&self) -> bool { self.devices.iter().any(|(_, d)| d.pins().is_some()) }
    /// Current controller route, supplied by the SoC before starting a command list.
    pub fn set_pins(&mut self, pins: Option<(u8, u8)>) {
        if self.pins != pins { self.cur.clear(); }
        self.pins = pins;
    }
    /// Remove a device, returning it so the host can move it to another bus or address.
    /// Other selected recipients remain active. With none left, writes NACK and reads return 0xff.
    pub fn detach(&mut self, addr: u8) -> Option<Box<dyn I2cDevice>> {
        let index = self.devices.iter().position(|(attached, _)| *attached == addr)?;
        self.cur.retain_mut(|cur| { if *cur == index { return false; } *cur -= usize::from(*cur > index); true });
        Some(self.devices.remove(index).1)
    }
    /// Remove every device without resetting registers, FIFOs or interrupt status.
    pub fn clear_devices(&mut self) {
        self.cur.clear();
        self.devices.clear();
    }
    pub fn has_device(&self, addr: u8) -> bool { self.devices.iter().any(|(attached, _)| *attached == addr) }
    #[inline(always)]
    pub fn is_active(&self) -> bool { self.remaining.is_some() }
    pub fn irq(&self) -> bool { self.int_raw & self.int_ena != 0 }

    pub fn read(&mut self, off: u32) -> u32 {
        match off {
            // IDF v5.5.4 S3 i2c_reg.h:173-179: BUS_BUSY bit 4. RESP_REC (bit 0; same position in
            // components/soc/{esp32s3,esp32c3,esp32c6}/register/soc/i2c_reg.h, IDF v5.5.4) is set while
            // the slave has acknowledged. The S3 and C6 headers describe it the other way round
            // ("0: ACK, 1: NACK"); an ESP32-C3 (rev v0.4) reads 1 after an acknowledged read and 0 after
            // a NACK, and esp-hal's blocking driver (1.0.0-rc.0, `check_errors`, every chip but the
            // classic ESP32) reports a data NACK when TRANS_COMPLETE is set and RESP_REC is clear. The
            // model had it inverted, so every esp-hal transaction whose completion the driver looked at
            // failed. The classic controller keeps its old value: nothing reads it there.
            // SR slave bits (both generations): SLAVE_ADDRESSED bit 5, SLAVE_RW bit 1.
            // IDF v5.5.4 soc/esp32/register/soc/i2c_reg.h:111-142; esp32s3 ditto:159-187.
            0x08 => (if $n == 16 { self.nack } else { !self.nack } as u32) | ((self.is_active() as u32) << 4) | (u32::from($n == 16 && self.int_raw & INT_TIMEOUT != 0) << 2) | ((self.rx.len() as u32 & 0x3f) << 8) | ((self.tx.len() as u32 & 0x3f) << 18) | ((self.slave_addressed as u32) << 5) | ((self.slave_rw as u32) << 1),   // SR: resp_rec, bus_busy, rxfifo_cnt, txfifo_cnt, slave_addressed/rw
            0x14 => ((self.rx.len() as u32 & 0x1f) << 5) | ((self.tx.len() as u32 & 0x1f) << 15),                        // FIFO_ST: waddr = count, raddr = 0
            0x1c => self.rx.pop_front().unwrap_or(0) as u32,
            0x20 => self.int_raw,
            0x28 => self.int_ena,
            0x2c => self.int_raw & self.int_ena,
            0x58..=0x74 => self.program.cmd[((off - 0x58) / 4) as usize],
            0x78..=0x94 if $n == 16 => self.program.cmd[((off - 0x58) / 4) as usize],
            _ => self.regs.read(off),
        }
    }

    /// FIFO reset bits are independent and may both be set by one write.
    #[allow(clippy::possible_missing_else)]
    pub fn write(&mut self, off: u32, v: u32) {
        match off {
            // IDF v5.5.4 components/soc/esp32s3/register/soc/i2c_reg.h:
            // TRANS_START bit 5 (72-78), FSM_RST bit 10 (111-117).
            // Reset cancellation of a pending callback is inferred.
            0x04 => {
                // Classic IDF v5.5.4 components/soc/esp32/register/soc/i2c_reg.h:
                // CTR has no FSM_RST field. Preserve unmodeled bit 10 in register RAM;
                // this readback policy is inferred, not a silicon claim for a reserved bit.
                let reset_mask = if $n == 16 { 0 } else { 1 << 10 };
                let reset = v & reset_mask != 0;
                self.regs.write(off, v & !((1 << 5) | reset_mask));
                if reset { self.idle(); self.nack = false; }
                // In slave personality (SLAVE_ADDR programmed, MS_MODE bit 4 clear in this
                // write) TRANS_START starts nothing: the host's addressing clocks the FIFOs
                // (classic has no SLV_TX_AUTO_START_EN; hal i2c_ll_slave_enable_auto_start is
                // a no-op there). Inferred from the register maps, not silicon-measured.
                if v & (1 << 5) != 0 && !(self.slave_configured && v & (1 << 4) == 0) { self.run(); }
            }               // CTR.TRANS_START
            0x10 => { self.slave_configured = true; self.regs.write(off, v); }   // SLAVE_ADDR (addr15 + 10bit en)
            0x18 => { if v & (1 << 13) != 0 { self.tx.clear(); } if v & (1 << 12) != 0 { self.rx.clear(); self.slave_addressed = false; } self.regs.write(off, v & !(3 << 12)); }
            0x1c => { if self.tx.len() < 32 { self.tx.push_back(v as u8); } }
            0x24 => self.int_raw &= !v,
            0x28 => self.int_ena = v,
            0x58..=0x74 => self.program.cmd[((off - 0x58) / 4) as usize] = v & !(1 << 31),
            0x78..=0x94 if $n == 16 => self.program.cmd[((off - 0x58) / 4) as usize] = v & !(1 << 31),
            // SCL_SP_CONF.SCL_RST_SLV_EN (bit 0) is R/W/SC on S3/C3/C6; clears at once here.
            0x80 if $n == 8 => self.regs.write(off, v & !1),
            _ => self.regs.write(off, v),
        }
    }

    /// Slave address match: guest programmed SLAVE_ADDR (0x10) and MS_MODE (CTR bit 4) is
    /// clear. 7-bit unless ADDR_10BIT_EN (0x10 bit 31): IDF v5.5.4 soc/esp32/register/soc/
    /// i2c_reg.h:158-171 (esp32s3:249-259); hal/esp32/include/hal/i2c_ll.h:323-331 stores the
    /// 7-bit address verbatim. An address above 0x7f can never match in 7-bit mode.
    fn slave_matches(&self, addr: u16) -> bool {
        if !self.slave_configured || self.regs.read(0x04) & (1 << 4) != 0 { return false; }
        let reg = self.regs.read(0x10);
        if reg & (1 << 31) != 0 { (reg & 0x3ff) as u16 == addr } else { addr <= 0x7f && (reg as u16 & 0x7f) == addr }
    }

    /// Latch a completed slave transaction: SR addressed/rw + INT_RAW complete bits. Bit 7
    /// (TRANS_COMPLETE) and bit 4 (classic SLAVE_TRAN_COMP, i2c_reg.h:323-329; S3
    /// BYTE_TRANS_DONE, esp32s3 i2c_reg.h:412-418) share positions on both generations, as do
    /// the FIFO watermark bits 0/1 (classic RXFIFO_FULL/TXFIFO_EMPTY:267-279,344-355; S3
    /// RXFIFO_WM/TXFIFO_WM:384-397) against FIFO_CONF thresholds (0x18: classic :249-254, S3
    /// :312-329). Atomic delivery is inferred, like the classic master's synchronous model.
    fn slave_note(&mut self, rw: bool) {
        self.slave_addressed = true;
        self.slave_rw = rw;
        self.int_raw |= INT_TRANS_COMPLETE | (1 << 4);
        let conf = self.regs.read(0x18);
        if self.rx.len() > (conf & 0x1f) as usize { self.int_raw |= 1; }
        if self.tx.len() < ((conf >> 5) & 0x1f) as usize { self.int_raw |= 1 << 1; }
    }

    /// Host seam (the runner's external master): clock `data` into the guest slave's RX FIFO.
    /// Returns the ACK decision; a mismatch/master-mode NACKs and queues nothing. Bytes past
    /// the 32-byte FIFO the guest paths already use are dropped with RXFIFO_OVF (bit 2).
    pub fn slave_host_write(&mut self, addr: u16, data: &[u8]) -> bool {
        if !self.slave_matches(addr) { self.slave_addressed = false; return false; }
        let room = 32usize.saturating_sub(self.rx.len());
        let n = data.len().min(room);
        self.rx.extend(&data[..n]);
        if n < data.len() { self.int_raw |= 1 << 2; }
        self.slave_note(false);
        true
    }

    /// Host seam: clock up to `buf.len()` bytes out of the guest slave's TX FIFO (bytes the
    /// guest preset via DATA writes). `None` is a NACK (mismatch/master-mode); `Some(n)` is
    /// the ACKed byte count actually sent (0 when the FIFO is empty).
    pub fn slave_host_read(&mut self, addr: u16, buf: &mut [u8]) -> Option<usize> {
        if !self.slave_matches(addr) { self.slave_addressed = false; return None; }
        let n = buf.len().min(self.tx.len());
        for slot in buf[..n].iter_mut() { *slot = self.tx.pop_front().unwrap_or(0); }
        self.slave_note(true);
        Some(n)
    }

    fn op(&self) -> u32 {
        { let op = (self.program.cmd[usize::from(self.command_index)] >> 11) & 7;
          if $n == 16 { match op { 0 => 6, 2 => 3, 3 => 2, op => op } } else { op } }
    }

    // IDF v5.5.4 components/hal/esp32s3/include/hal/i2c_ll.h:205-235:
    // divider = NUM + 1 + B/A (the register-header A/B prose is reversed).
    // components/soc/esp32s3/register/soc/i2c_reg.h:1043-1074; C3 has the same fields.
    // C6 uses PCR instead. clk_tree_defs.h:39 (C6:47) gives nominal 17.5 MHz
    // RC_FAST; XTAL is modeled at 40 MHz and APB at 80 MHz. IDF 4.4 uses a
    // nominal 20 MHz RC clock; this model does not reproduce oscillator calibration.
    fn clock_ticks(&self, cycles: u64) -> u64 {
        let c = self.program.external_clock_config.unwrap_or_else(|| self.regs.read(0x54));
        let a = u128::from((c >> 8) & 63);
        let b = u128::from((c >> 14) & 63);
        let denominator = a.max(1);
        let divisor = (u128::from(c & 255) + 1) * denominator + if a > 0 { b } else { 0 };
        let hz = if c & (1 << 20) != 0 { 17_500_000 } else { 40_000_000 };
        // u128: a 2^31-cycle timeout through the largest divider overflows u64 before the division.
        u64::try_from((u128::from(cycles) * divisor * 80_000_000).div_ceil(hz * denominator)).unwrap_or(u64::MAX).max(1)
    }

    fn hold_ticks(&mut self, ns: u64) {
        if $n == 16 || ns == 0 { return; }
        let want = (u128::from(ns) * 80_000_000).div_ceil(1_000_000_000);
        let want = u64::try_from(want).unwrap_or(u64::MAX).max(1);
        let to = self.regs.read(0x0c);
        let limit = if to & (1 << 31) != 0 {
            let cyc = u64::from(to & 0x7fff_ffff).max(1);
            Some(self.clock_ticks(cyc))
        } else { None };
        if let Some(lim) = limit.filter(|&lim| want > lim) {
            self.program.stretch = lim;
            self.program.timed_out = true;
        } else {
            self.program.stretch = self.program.stretch.max(want);
        }
    }

    // Inferred byte/ACK timing, not measured on hardware. IDF v5.5.4
    // components/hal/{esp32s3,esp32c3,esp32c6}/include/hal/i2c_ll.h
    // master_set_bus_timing (S3:175-201, C6:173-200): low/setup/hold are
    // programmed minus one; high and wait-high are literal. IDF v4.4.7
    // S3:160-171 and C3:164-175 use the same convention.
    // S3 i2c_reg.h:16-26, 932-1006 gives 9-bit periods and 7-bit wait-high.
    fn schedule(&mut self) {
        if usize::from(self.command_index) >= $n { self.remaining = None; return; }
        if self.program.stretch != 0 {
            self.remaining = Some(self.program.stretch);
            return;
        }
        let mask = 0x1ff;
        let cycles = match self.op() {
            1 | 3 if self.program.cmd[usize::from(self.command_index)] & 255 != 0 => {
                let high = self.regs.read(0x38);
                let extra = (high >> 9) & 127;
                ((self.regs.read(0) & mask) + 1 + (high & mask) + extra) * 9
            }
            op @ (6 | 2) => {
                let off = if op == 6 { 0x40 } else { 0x48 };
                (self.regs.read(off) & mask) + (self.regs.read(off + 4) & mask) + 2
            }
            _ => 0,
        };
        self.remaining = Some(self.clock_ticks(cycles.into()));
    }

    fn run(&mut self) {
        if self.is_active() { return; }
        self.nack = false;
        self.transactions += 1;
        self.command_index = 0;
        self.byte_index = 0;
        self.schedule();
        // Classic adapter retains its synchronous transaction model; modern controllers
        // retain #199's scheduled byte callbacks and clock selection.
        if $n == 16 { self.advance(u64::MAX); }
    }

    fn advance(&mut self, mut ticks: u64) {
        while let Some(remaining) = self.remaining {
            if ticks < remaining { self.remaining = Some(remaining - ticks); return; }
            ticks -= remaining;
            self.step();
            if self.is_active() { self.schedule(); }
        }
    }

    fn step(&mut self) {
        if self.program.stretch != 0 {
            self.program.stretch = 0;
            if self.program.timed_out {
                self.program.timed_out = false;
                self.int_raw |= INT_TIMEOUT;
                self.idle();
            }
            return;
        }
        let i = usize::from(self.command_index);
        let c = self.program.cmd[i];
        let n = c as u8;
        match self.op() {
            6 => self.expect_addr = true,
            1 if self.byte_index < n => {
                let b = self.tx.pop_front().unwrap_or(0);
                let ack = if self.expect_addr {
                    self.expect_addr = false;
                    let addr = b >> 1; let rd = b & 1 != 0;
                    self.cur.clear();
                    for (k, (configured, device)) in self.devices.iter_mut().enumerate() {
                        if (device.pins().is_none() || device.pins() == self.pins) && device.start_address(*configured, addr, rd) {
                            self.cur.push(k);
                        }
                    }
                    if self.log { eprintln!("[i2c] start addr {addr:#04x} read={rd}"); }
                    !self.cur.is_empty()
                } else {
                    if self.log { eprintln!("[i2c]   write {b:#04x}"); }
                    let mut ack = false;
                    let mut hold = 0u64;
                    for &k in &self.cur {
                        let (addr, device) = &mut self.devices[k];
                        hold = hold.max(device.stretch_before_ack_ns(b));
                        ack |= device.write(b);
                        hold = hold.max(device.stretch_ns());
                        *addr = device.address(*addr);
                    }
                    if hold != 0 { self.hold_ticks(hold); }
                    ack
                };
                if !ack && c & (1 << 8) != 0 {
                    self.nack = true; self.int_raw |= INT_NACK; self.program.cmd[i] |= 1 << 31;
                    self.cur.clear(); self.remaining = None;
                    return;
                }
                self.byte_index += 1;
                if self.byte_index < n { return; }
            }
            3 if self.byte_index < n => {
                let mut b = 0xff;
                let mut hold = 0u64;
                for &k in &self.cur {
                    b &= self.devices[k].1.read();
                    hold = hold.max(self.devices[k].1.stretch_ns());
                }
                if hold != 0 { self.hold_ticks(hold); }
                if self.log { eprintln!("[i2c]   read  {b:#04x}"); }
                if self.rx.len() < 32 { self.rx.push_back(b); }
                self.byte_index += 1;
                if self.byte_index < n { return; }
            }
            1 | 3 => {}
            2 => {
                for &k in &self.cur { self.devices[k].1.stop(); }
                self.cur.clear(); self.int_raw |= INT_TRANS_COMPLETE; self.remaining = None;
            }
            4 => { self.int_raw |= INT_END_DETECT; self.remaining = None; }
            _ => self.remaining = None,
        }
        self.program.cmd[i] |= 1 << 31;
        self.command_index += 1;
        self.byte_index = 0;
    }

}

impl Device for I2c<$n> {
    fn read(&mut self, off: u32) -> u32 { I2c::<$n>::read(self, off) }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { I2c::<$n>::write(self, off, v); WriteEffect::NONE }
    fn irq_sources(&self) -> u64 { self.irq() as u64 }
    fn clock(&self) -> Option<ClockDomain> { self.is_active().then_some(ClockDomain::Apb) }
    fn tick(&mut self, ticks: u64) { self.advance(ticks); }
    fn has_deadline(&self) -> bool { self.is_active() }
    fn next_deadline(&self) -> Option<u64> { self.remaining }
    fn debug(&mut self, on: bool) { self.log = on; }
}

} }
i2c_impl!(8);
i2c_impl!(16);

impl Default for I2c { fn default() -> Self { Self::new() } }

// ------------------------------------------------------------------ devices

/// Generic 8-bit-register device (audio codecs etc.): first written byte selects the register,
/// following bytes / reads auto-increment.
pub struct Reg8Device { pub name: &'static str, pub regs: [u8; 256], ptr: u8, first: bool }
impl Reg8Device {
    pub fn new(name: &'static str, defaults: &[(u8, u8)]) -> Self { let mut d = Reg8Device { name, regs: [0; 256], ptr: 0, first: true }; for &(r, v) in defaults { d.regs[r as usize] = v; } d }
}
impl I2cDevice for Reg8Device {
    fn start(&mut self, read: bool) -> bool { if !read { self.first = true; } true }
    fn write(&mut self, b: u8) -> bool { if self.first { self.ptr = b; self.first = false; } else { self.regs[self.ptr as usize] = b; self.ptr = self.ptr.wrapping_add(1); } true }
    fn read(&mut self) -> u8 { let v = self.regs[self.ptr as usize]; self.ptr = self.ptr.wrapping_add(1); v }
}


#[cfg(test)]
mod classic_tests {
    use super::*;
    #[test]
    fn classic_executes_sixteen_slots_and_old_stop_opcode() {
        let mut classic = I2c::new_classic();
        for i in 0..15 { classic.write(0x58 + 4 * i, 0); }
        classic.write(0x94, 3 << 11);
        classic.write(4, 1 << 5);
        assert_ne!(classic.read(0x94) & (1 << 31), 0);
        assert_ne!(classic.int_raw & INT_TRANS_COMPLETE, 0);
        let mut modern = I2c::new();
        modern.write(0x94, 3 << 11);
        modern.write(0x58, 2 << 11);
        modern.write(4, 1 << 5);
        modern.advance(u64::MAX);
        assert_eq!(modern.read(0x94), 3 << 11);
        assert_ne!(modern.int_raw & INT_TRANS_COMPLETE, 0);
    }
    #[test]
    fn classic_slave_host_round_trip_and_nack() {
        let mut s = I2c::new_classic();
        s.write(0x10, 0x42);                    // SLAVE_ADDR
        s.write(0x04, (1 << 1) | (1 << 0));     // CTR: MS_MODE clear (slave), force-outs
        s.write(0x18, (4 << 5) | 2);            // FIFO_CONF: tx-empty thrhd 4, rx-full thrhd 2
        s.write(0x28, (1 << 7) | (1 << 4) | 3); // INT_ENA complete + wm bits
        for b in *b"ABC" { s.write(0x1c, b as u32); }   // guest presets TX FIFO
        // Address mismatch NACKs both directions and queues nothing.
        assert!(!s.slave_host_write(0x43, &[0x99]));
        assert_eq!(s.slave_host_read(0x43, &mut [0u8; 4]), None);
        assert_eq!(s.read(0x08) & ((1 << 5) | (0x3f << 8)), 0);
        // Host writes: guest RX FIFO + SR addressed/rw=0 + complete/wm ints.
        assert!(s.slave_host_write(0x42, &[0x10, 0x20, 0x30]));
        let sr = s.read(0x08);
        assert_ne!(sr & (1 << 5), 0, "SLAVE_ADDRESSED"); assert_eq!(sr & (1 << 1), 0, "SLAVE_RW=write");
        assert_eq!((sr >> 8) & 0x3f, 3, "RXFIFO_CNT");
        assert_eq!(s.int_raw & ((1 << 7) | (1 << 4) | 1), (1 << 7) | (1 << 4) | 1);
        assert!(s.irq());
        assert_eq!([s.read(0x1c), s.read(0x1c), s.read(0x1c)], [0x10, 0x20, 0x30]);
        // Host reads: the guest's preset bytes come back, rw=1.
        let mut buf = [0u8; 4];
        assert_eq!(s.slave_host_read(0x42, &mut buf), Some(3));
        assert_eq!(&buf[..3], b"ABC");
        let sr = s.read(0x08);
        assert_ne!(sr & (1 << 1), 0, "SLAVE_RW=read"); assert_eq!((sr >> 18) & 0x3f, 0, "TXFIFO_CNT drained");
        assert_ne!(s.int_raw & (1 << 1), 0, "TXFIFO_EMPTY below thrhd 4");
        // Clearing MS_MODE aside: master personality NACKs the slave seam.
        s.write(0x04, (1 << 4) | 3);
        assert!(!s.slave_host_write(0x42, &[1]));
        assert_eq!(s.slave_host_read(0x42, &mut buf), None);
    }
    #[test]
    fn modern_slave_host_write_lands_in_rx_fifo() {
        let mut s = I2c::new();
        s.write(0x10, 0x30);
        s.write(0x1c, 0x5a);                    // preset TX (S3 shares the seam)
        assert!(!s.slave_host_write(0x31, &[0]));
        assert!(s.slave_host_write(0x30, &[0x7e]));
        assert_eq!(s.read(0x1c), 0x7e);
        let mut buf = [0u8; 2];
        assert_eq!(s.slave_host_read(0x30, &mut buf), Some(1));
        assert_eq!(buf[0], 0x5a);
    }
}

#[cfg(test)]
mod stretch_tests {
    use super::*;
    struct Stretcher { after_ns: u64, before_ns: u64, got: Vec<u8> }
    impl I2cDevice for Stretcher {
        fn write(&mut self, b: u8) -> bool { self.got.push(b); true }
        fn read(&mut self) -> u8 { 0xab }
        fn stretch_ns(&mut self) -> u64 { self.after_ns }
        fn stretch_before_ack_ns(&mut self, _byte: u8) -> u64 { self.before_ns }
    }
    fn run_write(i2c: &mut I2c, byte: u8) {
        i2c.write(0x58, 6 << 11);                      // RSTART
        i2c.write(0x5c, (1 << 11) | (1 << 8) | 2);     // WRITE 2 bytes (addr + data)
        i2c.write(0x60, 2 << 11);                      // STOP
        i2c.write(0x1c, 0x42 << 1);                    // addr W
        i2c.write(0x1c, byte as u32);
        i2c.write(0x04, (1 << 4) | (1 << 5));          // MS_MODE | TRANS_START
    }
    #[test]
    fn clock_stretch_holds_and_timeout_fires_when_exceeded() {
        let mut i2c = I2c::new();
        i2c.attach(0x42, Box::new(Stretcher { after_ns: 1_000, before_ns: 0, got: Vec::new() }));
        i2c.write(0x0c, (1 << 31) | 20); // short timeout (< 1000 ns at 40 MHz)
        run_write(&mut i2c, 0x55);
        for _ in 0..20 {
            if i2c.int_raw & INT_TIMEOUT != 0 { break; }
            Device::tick(&mut i2c, 20);
        }
        assert_ne!(i2c.int_raw & INT_TIMEOUT, 0, "stretch exceeding timeout raises INT_TIMEOUT");
        assert!(!i2c.is_active());
        i2c.reset();
        assert_eq!(i2c.int_raw, 0);
        assert!(i2c.has_device(0x42), "reset keeps attached devices");
    }
    #[test]
    fn clock_stretch_within_timeout_completes() {
        let mut i2c = I2c::new();
        i2c.attach(0x42, Box::new(Stretcher { after_ns: 200, before_ns: 100, got: Vec::new() }));
        i2c.write(0x0c, (1 << 31) | 10_000);
        run_write(&mut i2c, 0x77);
        Device::tick(&mut i2c, 10_000);
        assert_eq!(i2c.int_raw & INT_TIMEOUT, 0);
        assert_ne!(i2c.int_raw & INT_TRANS_COMPLETE, 0);
    }
}
