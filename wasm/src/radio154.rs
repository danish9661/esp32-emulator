//! Host IEEE 802.15.4 transport for the ESP32-C6/C5/H2 radios: one raw frame in, the
//! frames the guest starts sending out. The single-emulator counterpart of the
//! `esp32c6::net` medium (and of `--cooja`'s socket): a page can act as a virtual
//! Thread/Contiki peer, or pump frames between two emulators in one page. Frames are
//! PSDUs without FCS, as the radio's `receive` takes them (see `esp32c6/src/radio.rs`),
//! and each travels with the channel it was heard or started on, so nodes on different
//! channels stay deaf to each other. A virtual peer that never lets the guest generate
//! its own enhanced ACK may instead seed the synthesised ACK's frame-pending bit with
//! `esp32sim_radio154_set_pending`. The C5 and H2 carry the same radio seams at the bus
//! (`radio154_receive`/`radio154_take`/`set_frame_pending`, SOC_IEEE802154_SUPPORTED in
//! esp32c5 soc_caps.h:62 and esp32h2 soc_caps.h:51), so they dispatch identically.
use super::{bytes, Emu, MachineKind};

/// Inject one PSDU (MAC header + payload, no FCS; 3..=125 bytes) as if it started on the
/// air at this cycle, with `rssi` in dBm (clamped to i8) and `lqi` (clamped to u8), as a
/// page would report a heard frame (`esp32c6::net`: -65 dBm, LQI 255).
/// Returns 0 when the radio took it, 1 on a machine without an 802.15.4 radio, 2 on bad
/// arguments (null emulator/pointer, length outside 3..=125), and 3 when the radio did
/// not take it: not listening for a frame (or for its ACK), mid-frame, or filtered out —
/// the drops a real medium would also show. This is `esp32sim_radio154_receive_ch` with
/// channel 0 (any channel: the radio's current one).
/// # Safety
/// `e` must be live and exclusively accessible; `ptr` must be readable for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_radio154_receive(e: *mut Emu, ptr: *const u8, len: usize, rssi: i32, lqi: u32) -> u32 {
    // SAFETY: the caller supplies the same guarantees this function advertises.
    unsafe { esp32sim_radio154_receive_ch(e, ptr, len, rssi, lqi, 0) }
}

/// As `esp32sim_radio154_receive`, on one channel (11..=26; 0 = any, the radio's current
/// channel). A frame for another channel is refused with 4 — not delivered, no ACK
/// generated — before the radio is offered it at all, so 4 outranks 3 (not listening):
/// a page pumping several channels of one medium hears 4 for every node tuned elsewhere,
/// which on a real medium is simply a frame that never reached that radio. Bad arguments
/// (2) still outrank the channel check, and a machine without the radio answers 1 first.
/// # Safety
/// `e` must be live and exclusively accessible; `ptr` must be readable for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_radio154_receive_ch(e: *mut Emu, ptr: *const u8, len: usize, rssi: i32, lqi: u32, channel: u32) -> u32 {
    if e.is_null() || ptr.is_null() || !(3..=125).contains(&len) {
        return 2;
    }
    let e = unsafe { &mut *e };
    let frame = unsafe { bytes(ptr, len) };
    let rssi = rssi.clamp(-128, 127) as i8;
    let lqi = lqi.min(255) as u8;
    let taken = match &mut e.m {
        MachineKind::C6(m) => {
            if channel != 0 && channel != u32::from(m.bus.periph.radio.channel()) { return 4; }
            let taken = m.bus.radio154_receive(frame, rssi, lqi);
            m.sync_irq();
            taken
        }
        MachineKind::C5(m) => {
            if channel != 0 && channel != u32::from(m.bus.periph.radio.channel()) { return 4; }
            let taken = m.bus.radio154_receive(frame, rssi, lqi);
            m.sync_irq();
            taken
        }
        MachineKind::H2(m) => {
            if channel != 0 && channel != u32::from(m.bus.periph.radio.channel()) { return 4; }
            let taken = m.bus.radio154_receive(frame, rssi, lqi);
            m.sync_irq();
            taken
        }
        // H21 radio is the Deferred H2 clone (caps commented in IDF v5.5.4 — see esp32h21/H21-DELTA.md).
        MachineKind::H21(m) => {
            if channel != 0 && channel != u32::from(m.bus.periph.radio.channel()) { return 4; }
            let taken = m.bus.radio154_receive(frame, rssi, lqi);
            m.sync_irq();
            taken
        }
        _ => return 1,
    };
    if taken { 0 } else { 3 }
}

/// Record that a short-addressed peer has (`pending` nonzero) or no longer has data
/// pending for it: the frame-pending bit of the synthesised enhanced ACK answering that
/// peer's version-2 AR frame (the shadow of the driver's pending table, `esp32c6`'s
/// `set_frame_pending`). A guest that generates its own enhanced ACK sets the bit itself
/// and ignores this. Returns 0 when recorded, 1 on a machine without an 802.15.4 radio, and
/// 2 on bad arguments (a null emulator, a short address past 0xffff).
/// # Safety
/// `e` must be live and exclusively accessible.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_radio154_set_pending(e: *mut Emu, short_addr: u32, pending: u32) -> u32 {
    if e.is_null() || short_addr > 0xffff {
        return 2;
    }
    let e = unsafe { &mut *e };
    match &mut e.m {
        MachineKind::C6(m) => m.bus.periph.radio.set_frame_pending(short_addr as u16, pending != 0),
        MachineKind::C5(m) => m.bus.periph.radio.set_frame_pending(short_addr as u16, pending != 0),
        MachineKind::H2(m) => m.bus.periph.radio.set_frame_pending(short_addr as u16, pending != 0),
        MachineKind::H21(m) => m.bus.periph.radio.set_frame_pending(short_addr as u16, pending != 0),
        _ => return 1,
    }
    0
}

/// Drain the frames the guest's radio started sending since the last call (guest TX and
/// hardware ACKs alike, PSDU without FCS) and return their count. Replaces the previous
/// drained batch. Zero on a machine without an 802.15.4 radio.
/// # Safety
/// `e` must be a live emulator with exclusive access for this call.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_radio154_take(e: *mut Emu) -> usize {
    if e.is_null() { return 0; }
    let e = unsafe { &mut *e };
    e.radio154_out = match &mut e.m {
        MachineKind::C6(m) => m.bus.radio154_take(),
        MachineKind::C5(m) => m.bus.radio154_take(),
        MachineKind::H2(m) => m.bus.radio154_take(),
        MachineKind::H21(m) => m.bus.radio154_take(),
        _ => Vec::new(),
    };
    e.radio154_out.len()
}

/// Frame bytes, valid until the next `radio154_take` or emulator deletion. Null for a bad index.
/// # Safety
/// `e` must be live and readable for this call. The returned bytes must not be modified.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_radio154_ptr(e: *const Emu, index: usize) -> *const u8 {
    if e.is_null() { return std::ptr::null(); }
    unsafe { &*e }
        .radio154_out
        .get(index)
        .map_or(std::ptr::null(), |f| f.1.as_ptr())
}

/// Length of a drained frame, or zero for a bad index.
/// # Safety
/// `e` must be live and readable for this call.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_radio154_len(e: *const Emu, index: usize) -> usize {
    if e.is_null() { return 0; }
    unsafe { &*e }.radio154_out.get(index).map_or(0, |f| f.1.len())
}

/// The channel (11..=26) a drained frame started on, captured when it started sending;
/// pair it with `esp32sim_radio154_receive_ch` on the far side. Zero for a bad index or
/// a null emulator (no real channel is 0). Accepts a null emulator as bad arguments.
/// # Safety
/// `e` must be live and readable for this call.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_radio154_chan(e: *const Emu, index: usize) -> u32 {
    if e.is_null() { return 0; }
    unsafe { &*e }.radio154_out.get(index).map_or(0, |f| u32::from(f.0))
}
