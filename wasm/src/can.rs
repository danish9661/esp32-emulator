//! Host CAN (TWAI) transport: one frame on the air in, the frames the guest's controllers
//! started sending out. The CAN counterpart of `radio154.rs`: a page can act as a virtual
//! CAN peer (answer OBD-II requests, inject faults), or pump frames between two emulators
//! in one page. Classic controllers carry CAN 2.0B frames (0..=8 bytes) and refuse FD
//! flags (rc 2); the C5's and S31's controllers are the register-level FD model
//! `esp_periph::twaifd::TwaiFd` (IDF v5.5.4 headers behind the C5 PCR gates; IDF v6.1
//! headers behind the S31 `TwaiS31` PCR wrapper), so FD frames (FDF, up to 64 bytes, BRS)
//! are taken there. The dispatch below is the minimal enum over the controller types;
//! every classic arm keeps its previous behaviour. One deliberate difference: the S31
//! arm goes through `TwaiS31::receive`/`take_tx`, which refuse/drain nothing while its
//! PCR gate is off (the uninjected frame is not queued, a staged TX batch is preserved);
//! the C5 arm delegates to the inner `TwaiFd` directly, so its rc 3 at power-on comes
//! from the model's disabled state rather than the gate.
//!
//! `flags` bitmask (shared with `esp_periph::twai::FLAG_*`): 1 = extended (29-bit) ID,
//! 2 = remote frame (RTR; `len` is the requested length, no data bytes are read),
//! 4 = CAN FD frame (FDF), 8 = bit-rate switch (BRS). Unknown bits are ignored.
use super::{bytes, Emu, MachineKind};
use esp32s31::periph::TwaiS31;
use esp_periph::twai::{CanFrame, Twai, FLAG_BRS, FLAG_EXT, FLAG_FD, FLAG_RTR};
use esp_periph::TwaiFd;

/// A TWAI controller of some chip: the classic SJA1000-style model, the
/// CAN FD model mounted on the C5, or the S31's PCR-gated `TwaiS31` wrapper
/// (each behind the same host seam: `receive` injects one frame, `take_tx`
/// drains what the guest sent; the S31 arm's gate semantics live on the
/// wrapper's methods).
enum Ctrl<'a> {
    Classic(&'a mut Twai),
    Fd(&'a mut TwaiFd),
    S31(&'a mut TwaiS31),
}

impl Ctrl<'_> {
    fn fd_capable(&self) -> bool {
        match self {
            Ctrl::Classic(t) => t.fd_capable(),
            Ctrl::Fd(t) => t.fd_capable(),
            Ctrl::S31(t) => t.fd_capable(),
        }
    }
    fn receive(&mut self, f: &CanFrame) -> bool {
        match self {
            Ctrl::Classic(t) => t.receive(f),
            Ctrl::Fd(t) => t.receive(f),
            Ctrl::S31(t) => t.receive(f),
        }
    }
    fn take_tx(&mut self) -> Vec<CanFrame> {
        match self {
            Ctrl::Classic(t) => t.take_tx(),
            Ctrl::Fd(t) => t.take_tx(),
            Ctrl::S31(t) => t.take_tx(),
        }
    }
}

/// The controller `ctrl` of a machine, if the chip has one: S3/C3/classic/H2/H21 have TWAI0 only (H21 TWAI is the Deferred H2 clone, see esp32h21/H21-DELTA.md),
/// the C5 (FD controllers)/C6/S31 TWAI0/1, the P4 TWAI0/1/2. The P4+C6 co-simulation
/// answers `None` — unsupported here.
fn ctrl_mut(m: &mut MachineKind, ctrl: u32) -> Option<Ctrl<'_>> {
    match m {
        MachineKind::S3(m) if ctrl == 0 => Some(Ctrl::Classic(&mut m.bus.periph.twai)),
        MachineKind::C3(m) if ctrl == 0 => Some(Ctrl::Classic(&mut m.bus.periph.twai)),
        MachineKind::Esp32(m) if ctrl == 0 => Some(Ctrl::Classic(&mut m.bus.periph.twai)),
        MachineKind::C6(m) => m.bus.periph.twai.get_mut(ctrl as usize).map(Ctrl::Classic),
        MachineKind::C5(m) => m.bus.periph.twai.get_mut(ctrl as usize).map(|w| Ctrl::Fd(&mut w.fd)),
        MachineKind::H2(m) if ctrl == 0 => Some(Ctrl::Classic(&mut m.bus.periph.twai[0])),
        MachineKind::H21(m) if ctrl == 0 => Some(Ctrl::Classic(&mut m.bus.periph.twai[0])),
        MachineKind::P4(m) => m.bus.periph.twai.get_mut(ctrl as usize).map(Ctrl::Classic),
        MachineKind::P4Rev3(m) => m.bus.periph.twai.get_mut(ctrl as usize).map(Ctrl::Classic),
        MachineKind::S31(m) => m.bus.inner.periph.twai.get_mut(ctrl as usize).map(Ctrl::S31),
        _ => None,
    }
}

/// Inject one frame as if it started on the air at this cycle, on controller `ctrl`
/// (0-based, in the chip's controller order). `ptr`/`len` are the data bytes (ignored for
/// a remote frame); `id` is the 11-bit standard or 29-bit extended identifier per `flags`.
/// Returns 0 when the controller took it, 1 when the machine has no such controller,
/// 2 on bad arguments (null emulator/pointer, `len` over 64, an identifier out of range
/// for its format, or an FD/long frame on a classic controller), and 3 when the controller
/// did not take it: in reset mode, filtered out by its acceptance filter, or its RX FIFO
/// is full — the drops a real bus would also show.
/// # Safety
/// `e` must be live and exclusively accessible; `ptr` must be readable for `len` bytes
/// (it may be null only when `len` is 0 or the frame is remote).
#[no_mangle]
pub unsafe extern "C" fn esp32sim_can_receive(e: *mut Emu, ctrl: u32, ptr: *const u8, len: usize, id: u32, flags: u32) -> u32 {
    let ext = flags & FLAG_EXT != 0;
    if e.is_null() || (ptr.is_null() && len != 0) || len > 64 || (!ext && id > 0x7ff) || (ext && id > 0x1fff_ffff) {
        return 2;
    }
    // SAFETY: the caller supplies the same guarantees this function advertises.
    let e = unsafe { &mut *e };
    let Some(mut twai) = ctrl_mut(&mut e.m, ctrl) else { return 1 };
    let fd = flags & FLAG_FD != 0;
    if !twai.fd_capable() && (fd || len > 8) {
        return 2;
    }
    let rtr = flags & FLAG_RTR != 0;
    let mut frame = CanFrame { id, ext, rtr, fd, brs: flags & FLAG_BRS != 0, len: len as u8, data: [0; 64] };
    if !rtr && len != 0 {
        frame.data[..len].copy_from_slice(unsafe { bytes(ptr, len) });
    }
    let taken = twai.receive(&frame);
    match &mut e.m {
        MachineKind::S3(m) => m.sync_irq(),
        MachineKind::C3(m) => m.sync_irq(),
        MachineKind::C6(m) => m.sync_irq(),
        MachineKind::C5(m) => m.sync_irq(),
        MachineKind::H2(m) => m.sync_irq(),
        MachineKind::H21(m) => m.sync_irq(),
        MachineKind::Esp32(m) => m.sync_irq(),
        MachineKind::P4(m) => m.sync_irq(),
        MachineKind::P4Rev3(m) => m.sync_irq(),
        MachineKind::S31(m) => m.sync_irq(),
        _ => {}
    }
    if taken { 0 } else { 3 }
}

/// Drain the frames the guest's TWAI controllers started sending since the last call
/// (loopback/self-reception frames are received by their own controller and never appear
/// here) and return their count, oldest first per controller, controllers in order.
/// Replaces the previous drained batch. Zero on a machine without TWAI controllers.
/// # Safety
/// `e` must be a live emulator with exclusive access for this call.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_can_take(e: *mut Emu) -> usize {
    if e.is_null() { return 0; }
    let e = unsafe { &mut *e };
    let mut out: Vec<(u32, CanFrame)> = Vec::new();
    let drain = |twai: &mut Ctrl<'_>, idx: u32, out: &mut Vec<(u32, CanFrame)>| {
        out.extend(twai.take_tx().into_iter().map(|f| (idx, f)));
    };
    match &mut e.m {
        MachineKind::S3(m) => drain(&mut Ctrl::Classic(&mut m.bus.periph.twai), 0, &mut out),
        MachineKind::C3(m) => drain(&mut Ctrl::Classic(&mut m.bus.periph.twai), 0, &mut out),
        MachineKind::Esp32(m) => drain(&mut Ctrl::Classic(&mut m.bus.periph.twai), 0, &mut out),
        MachineKind::C6(m) => for (i, t) in m.bus.periph.twai.iter_mut().enumerate() { drain(&mut Ctrl::Classic(t), i as u32, &mut out); },
        MachineKind::C5(m) => for (i, t) in m.bus.periph.twai.iter_mut().enumerate() { drain(&mut Ctrl::Fd(&mut t.fd), i as u32, &mut out); },
        MachineKind::H2(m) => drain(&mut Ctrl::Classic(&mut m.bus.periph.twai[0]), 0, &mut out),
        MachineKind::H21(m) => drain(&mut Ctrl::Classic(&mut m.bus.periph.twai[0]), 0, &mut out),
        MachineKind::P4(m) => for (i, t) in m.bus.periph.twai.iter_mut().enumerate() { drain(&mut Ctrl::Classic(t), i as u32, &mut out); },
        MachineKind::P4Rev3(m) => for (i, t) in m.bus.periph.twai.iter_mut().enumerate() { drain(&mut Ctrl::Classic(t), i as u32, &mut out); },
        MachineKind::S31(m) => for (i, t) in m.bus.inner.periph.twai.iter_mut().enumerate() { drain(&mut Ctrl::S31(t), i as u32, &mut out); },
        _ => {}
    }
    e.can_out = out;
    e.can_out.len()
}

/// Frame data bytes, valid until the next `can_take` or emulator deletion. Null for a bad index.
/// # Safety
/// `e` must be live and readable for this call. The returned bytes must not be modified.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_can_ptr(e: *const Emu, index: usize) -> *const u8 {
    if e.is_null() { return std::ptr::null(); }
    unsafe { &*e }.can_out.get(index).map_or(std::ptr::null(), |f| f.1.data.as_ptr())
}

/// Data length of a drained frame, or zero for a bad index.
/// # Safety
/// `e` must be live and readable for this call.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_can_len(e: *const Emu, index: usize) -> usize {
    if e.is_null() { return 0; }
    unsafe { &*e }.can_out.get(index).map_or(0, |f| f.1.len as usize)
}

/// The controller a drained frame was sent on, captured when it started sending;
/// pair it with `esp32sim_can_receive` (same `ctrl`) on the far side. Zero for a bad
/// index or a null emulator (also the id of controller 0 — check the index against the
/// `can_take` count first).
/// # Safety
/// `e` must be live and readable for this call.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_can_ctrl(e: *const Emu, index: usize) -> u32 {
    if e.is_null() { return 0; }
    unsafe { &*e }.can_out.get(index).map_or(0, |f| f.0)
}

/// The identifier of a drained frame, or zero for a bad index.
/// # Safety
/// `e` must be live and readable for this call.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_can_id(e: *const Emu, index: usize) -> u32 {
    if e.is_null() { return 0; }
    unsafe { &*e }.can_out.get(index).map_or(0, |f| f.1.id)
}

/// The `FLAG_*` bitmask of a drained frame, or zero for a bad index.
/// # Safety
/// `e` must be live and readable for this call.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_can_flags(e: *const Emu, index: usize) -> u32 {
    if e.is_null() { return 0; }
    unsafe { &*e }.can_out.get(index).map_or(0, |f| f.1.flags())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{esp32sim_delete, esp32sim_new};

    /// The classic-controller side of the FD ABI contract: FD flags (4|8) and
    /// over-long classic frames are rc 2 on a classic controller, an unknown
    /// controller is rc 1. (The FD-accept side runs on the C5 below.)
    #[test]
    fn fd_flags_refused_on_classic_s3() {
        let data = [7u8; 32];
        // SAFETY: board name and data outlive the call; the emulator is deleted below.
        unsafe {
            let e = esp32sim_new(b"none".as_ptr(), 4, 1, 0);
            assert!(!e.is_null(), "bare S3 emulator must construct");
            assert_eq!(esp32sim_can_receive(e, 0, data.as_ptr(), 32, 0x100, FLAG_FD | FLAG_BRS), 2, "FD frame on a classic controller");
            assert_eq!(esp32sim_can_receive(e, 0, data.as_ptr(), 9, 0x100, 0), 2, "9-byte classic frame");
            assert_eq!(esp32sim_can_receive(e, 9, data.as_ptr(), 1, 0x100, 0), 1, "no such controller");
            esp32sim_delete(e);
        }
    }

    fn c5_write(e: *mut Emu, addr: u32, v: u32) {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        // SAFETY: e is live and exclusively borrowed for this scope.
        let emu = unsafe { &mut *e };
        let MachineKind::C5(m) = &mut emu.m else { panic!("C5 bridge machine") };
        m.bus.write32(addr, v).unwrap();
    }

    fn c5_read(e: *mut Emu, addr: u32) -> u32 {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        // SAFETY: e is live and exclusively borrowed for this scope.
        let emu = unsafe { &mut *e };
        let MachineKind::C5(m) = &mut emu.m else { panic!("C5 bridge machine") };
        m.bus.read32(addr).unwrap()
    }

    /// C5 dispatch over the FD controllers (`twai[0..2]`, TwaiFd behind the PCR
    /// gates): a power-on controller answers rc 3 (not rc 1, no controller),
    /// ctrl 2 is rc 1; after the PCR clock sequence and the HAL init/start
    /// (RST, MODE_SETTINGS AFM|FDE|RXBAM, INT_ENA, BTR/BTR_FD, ENA — the FCSI
    /// poll in INT_STAT completes), an injected classic frame lands in the
    /// RX_DATA window, an FD frame (>8 bytes, flags 4|8) is taken (rc 0) where
    /// a classic controller would refuse it (rc 2), and a guest TX staged in
    /// TXT buffer 0 drains through `esp32sim_can_take` on ctrl 0.
    #[test]
    fn c5_twai_reset_rc_inject_and_tx_drain() {
        use crate::esp32sim_new_bridge;
        const PCR: u32 = 0x6009_6000;
        const T0: u32 = 0x6000_b000;
        let data = [0xab, 0xcd];
        let fd_data = [7u8; 20];
        // SAFETY: board name and data outlive the calls; the emulator is deleted below.
        unsafe {
            let e = esp32sim_new_bridge(b"esp32c5".as_ptr(), 7, 4, 0);
            assert!(!e.is_null(), "bare C5 bridge emulator must construct");
            assert_eq!(esp32sim_can_receive(e, 0, data.as_ptr(), 2, 0x123, 0), 3, "C5 TWAI0 disabled at power-on");
            assert_eq!(esp32sim_can_receive(e, 1, data.as_ptr(), 2, 0x123, 0), 3, "C5 TWAI1 disabled at power-on");
            assert_eq!(esp32sim_can_receive(e, 2, data.as_ptr(), 2, 0x123, 0), 1, "no C5 TWAI2");
            // PCR: XTAL source, CLK_EN + RST pulse, FUNC_CLK_EN (pcr_reg.h
            // TWAI0_CONF +0x28 / FUNC +0x2c), then the HAL sequence.
            c5_write(e, PCR + 0x2c, 0);
            c5_write(e, PCR + 0x28, 1 | 2);
            c5_write(e, PCR + 0x28, 1);
            c5_write(e, PCR + 0x2c, 1 << 22);
            assert_eq!(c5_read(e, T0), 0x0204_cafd, "TWAI0 DEVICE_ID once clocked");
            c5_write(e, T0 + 0x04, 1); // MODE_SETTINGS.RST
            let mode = (1 << 3) | (1 << 4) | (1 << 9); // AFM|FDE|RXBAM
            c5_write(e, T0 + 0x04, mode);
            c5_write(e, T0 + 0x14, 0xfff); // INT_ENA_SET
            c5_write(e, T0 + 0x24, 3 | 8 << 7 | 4 << 13 | 5 << 19 | 2 << 27); // BTR
            c5_write(e, T0 + 0x28, 1 | 1 << 7 | 1 << 13 | 5 << 19 | 1 << 27); // BTR_FD
            c5_write(e, T0 + 0x04, mode | (1 << 22)); // ENA
            assert_ne!(c5_read(e, T0 + 0x10) & (1 << 4), 0, "FCSI latched: twaifd_ll_waiting_state_change completes");
            assert_eq!(esp32sim_can_receive(e, 0, data.as_ptr(), 2, 0x123, 0), 0, "running TWAI0 takes the classic frame");
            // RX_DATA (+0x6c, auto-advance): format word, identifier word, data.
            let w0 = c5_read(e, T0 + 0x6c);
            assert_eq!(w0 & 0xf, 2, "classic DLC on the format word");
            assert_eq!(c5_read(e, T0 + 0x6c) >> 18, 0x123, "identifier word, std << 18");
            let _ = c5_read(e, T0 + 0x6c); // timestamp words carry 0 (timer not modelled)
            let _ = c5_read(e, T0 + 0x6c);
            assert_eq!(c5_read(e, T0 + 0x6c) & 0xffff, 0xcdab, "payload word, little-endian");
            // FD frame on the FD controller: taken, where classic gives rc 2.
            assert_eq!(esp32sim_can_receive(e, 0, fd_data.as_ptr(), 20, 0x1abc, FLAG_EXT | FLAG_FD), 0, "FD frame accepted on C5 TWAI0");
            let w0 = c5_read(e, T0 + 0x6c);
            assert_eq!(w0 & 0xf, 11, "20 bytes is FD DLC 11");
            assert_eq!(c5_read(e, T0 + 0x6c) & 0x1fff_ffff, 0x1abc, "extended identifier");
            // Guest TX: TXT buffer 0 (format +0x100, identifier +0x104, data
            // +0x110), READY via TX_COMMAND (+0x74).
            c5_write(e, T0 + 0x100, 3); // format: DLC 3, classic std
            c5_write(e, T0 + 0x104, 0x100 << 18);
            c5_write(e, T0 + 0x110, u32::from_le_bytes([1, 2, 3, 0]));
            c5_write(e, T0 + 0x74, 2 | (1 << 8)); // TXCR | TXT buffer 0 READY
            assert_eq!(esp32sim_can_take(e), 1, "guest TX drains");
            assert_eq!(esp32sim_can_ctrl(e, 0), 0);
            assert_eq!(esp32sim_can_id(e, 0), 0x100);
            assert_eq!(esp32sim_can_len(e, 0), 3);
            assert_eq!(std::slice::from_raw_parts(esp32sim_can_ptr(e, 0), 3), [1, 2, 3]);
            esp32sim_delete(e);
        }
    }

    fn s31_write(e: *mut Emu, addr: u32, v: u32) {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        // SAFETY: e is live and exclusively borrowed for this scope.
        let emu = unsafe { &mut *e };
        let MachineKind::S31(m) = &mut emu.m else { panic!("S31 bridge machine") };
        m.bus.write32(addr, v).unwrap();
    }

    fn s31_read(e: *mut Emu, addr: u32) -> u32 {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        // SAFETY: e is live and exclusively borrowed for this scope.
        let emu = unsafe { &mut *e };
        let MachineKind::S31(m) = &mut emu.m else { panic!("S31 bridge machine") };
        m.bus.read32(addr).unwrap()
    }

    /// S31 dispatch over the FD controllers (`twai[0..2]`, `TwaiFd` behind the
    /// `TwaiS31` HP_SYS_CLKRST gate): at power-on both controllers answer rc 3
    /// (exists, in reset — the FE probe's pre-arm `[1, 1]` becomes `[3, 3]`),
    /// ctrl 2 is rc 1, and an FD frame at power-on is rc 3 not rc 2
    /// (`fd_capable` is true, the gate refuses the inject). After the PCR
    /// clock word (TWAI0_CTRL0: APB_CLK_EN|CLK_EN = 0b1001, hp_sys_clkrst_reg.h)
    /// and the HAL init/start, a classic frame lands in the RX_DATA window, an
    /// FD frame (>8 bytes) is taken, and a guest TX drains on ctrl 0.
    /// Closing the PCR gate afterwards refuses injects (rc 3) and drains
    /// nothing, but the staged TX survives to drain once the gate reopens —
    /// the wrapper's gate semantics, unlike the C5 arm's direct inner-model
    /// delegation (see the module doc).
    #[test]
    fn s31_twai_reset_rc_inject_and_tx_drain() {
        use crate::esp32sim_new_bridge;
        use esp32s31::periph::TWAI0_CLOCK;
        const T0: u32 = 0x2039_4000; // DR_REG_TWAIFD0_BASE (reg_base.h)
        let data = [0xab, 0xcd];
        let fd_data = [7u8; 20];
        // SAFETY: board name and data outlive the calls; the emulator is deleted below.
        unsafe {
            let e = esp32sim_new_bridge(b"esp32s31".as_ptr(), 8, 4, 0);
            assert!(!e.is_null(), "bare S31 bridge emulator must construct");
            assert_eq!(esp32sim_can_receive(e, 0, data.as_ptr(), 2, 0x123, 0), 3, "S31 TWAI0 unclocked at power-on");
            assert_eq!(esp32sim_can_receive(e, 1, data.as_ptr(), 2, 0x123, 0), 3, "S31 TWAI1 unclocked at power-on");
            assert_eq!(esp32sim_can_receive(e, 0, fd_data.as_ptr(), 20, 0x123, FLAG_FD), 3, "FD-capable but gated: rc 3, not rc 2");
            assert_eq!(esp32sim_can_receive(e, 2, data.as_ptr(), 2, 0x123, 0), 1, "no S31 TWAI2");
            // PCR gate on, then the HAL sequence (offsets as the C5 test).
            s31_write(e, TWAI0_CLOCK, 0b1001);
            assert_eq!(s31_read(e, T0), 0x0204_cafd, "TWAIFD0 DEVICE_ID once clocked");
            s31_write(e, T0 + 0x04, 1); // MODE_SETTINGS.RST
            let mode = (1 << 3) | (1 << 4) | (1 << 9); // AFM|FDE|RXBAM
            s31_write(e, T0 + 0x04, mode);
            s31_write(e, T0 + 0x14, 0xfff); // INT_ENA_SET
            s31_write(e, T0 + 0x24, 3 | 8 << 7 | 4 << 13 | 5 << 19 | 2 << 27); // BTR
            s31_write(e, T0 + 0x28, 1 | 1 << 7 | 1 << 13 | 5 << 19 | 1 << 27); // BTR_FD
            s31_write(e, T0 + 0x04, mode | (1 << 22)); // ENA
            assert_ne!(s31_read(e, T0 + 0x10) & (1 << 4), 0, "FCSI latched: twaifd_ll_waiting_state_change completes");
            assert_eq!(esp32sim_can_receive(e, 0, data.as_ptr(), 2, 0x123, 0), 0, "running TWAI0 takes the classic frame");
            // RX_DATA (+0x6c, auto-advance): format word, identifier word, data.
            let w0 = s31_read(e, T0 + 0x6c);
            assert_eq!(w0 & 0xf, 2, "classic DLC on the format word");
            assert_eq!(s31_read(e, T0 + 0x6c) >> 18, 0x123, "identifier word, std << 18");
            let _ = s31_read(e, T0 + 0x6c); // timestamp words carry 0 (timer not modelled)
            let _ = s31_read(e, T0 + 0x6c);
            assert_eq!(s31_read(e, T0 + 0x6c) & 0xffff, 0xcdab, "payload word, little-endian");
            // FD frame on the FD controller: taken, where classic gives rc 2.
            assert_eq!(esp32sim_can_receive(e, 0, fd_data.as_ptr(), 20, 0x1abc, FLAG_EXT | FLAG_FD), 0, "FD frame accepted on S31 TWAI0");
            let w0 = s31_read(e, T0 + 0x6c);
            assert_eq!(w0 & 0xf, 11, "20 bytes is FD DLC 11");
            assert_eq!(s31_read(e, T0 + 0x6c) & 0x1fff_ffff, 0x1abc, "extended identifier");
            // Guest TX: TXT buffer 0 (format +0x100, identifier +0x104, data
            // +0x110), READY via TX_COMMAND (+0x74).
            s31_write(e, T0 + 0x100, 3); // format: DLC 3, classic std
            s31_write(e, T0 + 0x104, 0x100 << 18);
            s31_write(e, T0 + 0x110, u32::from_le_bytes([1, 2, 3, 0]));
            s31_write(e, T0 + 0x74, 2 | (1 << 8)); // TXCR | TXT buffer 0 READY
            assert_eq!(esp32sim_can_take(e), 1, "guest TX drains");
            assert_eq!(esp32sim_can_ctrl(e, 0), 0);
            assert_eq!(esp32sim_can_id(e, 0), 0x100);
            assert_eq!(esp32sim_can_len(e, 0), 3);
            assert_eq!(std::slice::from_raw_parts(esp32sim_can_ptr(e, 0), 3), [1, 2, 3]);
            // Gate semantics: stage another TX, close the PCR gate — injects
            // refuse (rc 3) and nothing drains — then reopen and the staged
            // frame comes out.
            s31_write(e, T0 + 0x104, 0x101 << 18);
            s31_write(e, T0 + 0x74, 2 | (1 << 8));
            s31_write(e, TWAI0_CLOCK, 0);
            assert_eq!(esp32sim_can_receive(e, 0, data.as_ptr(), 2, 0x123, 0), 3, "gate closed: inject refused despite inner ENA");
            assert_eq!(esp32sim_can_take(e), 0, "gate closed: staged TX is preserved, not drained");
            s31_write(e, TWAI0_CLOCK, 0b1001);
            assert_eq!(esp32sim_can_take(e), 1, "staged TX drains once the gate reopens");
            assert_eq!(esp32sim_can_id(e, 0), 0x101);
            assert_eq!(esp32sim_can_receive(e, 0, data.as_ptr(), 2, 0x123, 0), 0, "gate reopened: injects land again");
            esp32sim_delete(e);
        }
    }
}
