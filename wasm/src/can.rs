//! Host CAN (TWAI) transport: one frame on the air in, the frames the guest's controllers
//! started sending out. The CAN counterpart of `radio154.rs`: a page can act as a virtual
//! CAN peer (answer OBD-II requests, inject faults), or pump frames between two emulators
//! in one page. Frames are classic CAN 2.0B on every chip in this tree (data frames carry
//! 0..=8 bytes); CAN FD frames (FDF, up to 64 bytes, BRS) are typed end to end and the
//! register-level FD controller now exists as `esp_periph::twaifd::TwaiFd` (ESP32-C5,
//! IDF v5.5.4 headers), but no chip mounts it yet — the C5 has no crate here and the
//! S31's bases are unverified against IDF v6.1 headers (absent on the reference
//! machine) — so FD flags are still refused (rc 2) on every machine here. Mounting
//! TwaiFd on a chip means adding its branch to the dispatch below.
//!
//! `flags` bitmask (shared with `esp_periph::twai::FLAG_*`): 1 = extended (29-bit) ID,
//! 2 = remote frame (RTR; `len` is the requested length, no data bytes are read),
//! 4 = CAN FD frame (FDF), 8 = bit-rate switch (BRS). Unknown bits are ignored.
use super::{bytes, Emu, MachineKind};
use esp_periph::twai::{CanFrame, Twai, FLAG_BRS, FLAG_EXT, FLAG_FD, FLAG_RTR};

/// The controller `ctrl` of a machine, if the chip has one: S3/C3/classic/H2 have TWAI0 only,
/// the C6 TWAI0/1, the P4 TWAI0/1/2. The P4+C6 co-simulation and the S31 (no CAN base or
/// interrupt is verified for it in this tree: IDF v6.1 headers are absent here, and
/// `esp32s31` references no TWAI/CAN register) answer `None` — unsupported.
fn ctrl_mut(m: &mut MachineKind, ctrl: u32) -> Option<&mut Twai> {
    match m {
        MachineKind::S3(m) if ctrl == 0 => Some(&mut m.bus.periph.twai),
        MachineKind::C3(m) if ctrl == 0 => Some(&mut m.bus.periph.twai),
        MachineKind::Esp32(m) if ctrl == 0 => Some(&mut m.bus.periph.twai),
        MachineKind::C6(m) => m.bus.periph.twai.get_mut(ctrl as usize),
        MachineKind::H2(m) if ctrl == 0 => Some(&mut m.bus.periph.twai[0]),
        MachineKind::P4(m) => m.bus.periph.twai.get_mut(ctrl as usize),
        MachineKind::P4Rev3(m) => m.bus.periph.twai.get_mut(ctrl as usize),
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
    let Some(twai) = ctrl_mut(&mut e.m, ctrl) else { return 1 };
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
        MachineKind::H2(m) => m.sync_irq(),
        MachineKind::Esp32(m) => m.sync_irq(),
        MachineKind::P4(m) => m.sync_irq(),
        MachineKind::P4Rev3(m) => m.sync_irq(),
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
    let drain = |twai: &mut Twai, idx: u32, out: &mut Vec<(u32, CanFrame)>| {
        out.extend(twai.take_tx().into_iter().map(|f| (idx, f)));
    };
    match &mut e.m {
        MachineKind::S3(m) => drain(&mut m.bus.periph.twai, 0, &mut out),
        MachineKind::C3(m) => drain(&mut m.bus.periph.twai, 0, &mut out),
        MachineKind::Esp32(m) => drain(&mut m.bus.periph.twai, 0, &mut out),
        MachineKind::C6(m) => for (i, t) in m.bus.periph.twai.iter_mut().enumerate() { drain(t, i as u32, &mut out); },
        MachineKind::H2(m) => drain(&mut m.bus.periph.twai[0], 0, &mut out),
        MachineKind::P4(m) => for (i, t) in m.bus.periph.twai.iter_mut().enumerate() { drain(t, i as u32, &mut out); },
        MachineKind::P4Rev3(m) => for (i, t) in m.bus.periph.twai.iter_mut().enumerate() { drain(t, i as u32, &mut out); },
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

    /// The classic-controller side of the FD ABI contract, unchanged by the TwaiFd
    /// model: FD flags (4|8) and over-long classic frames are rc 2, an unknown
    /// controller is rc 1. (The FD-accept side is proven on `TwaiFd` itself in
    /// esp-periph; no machine here mounts an FD controller yet.)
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
}
