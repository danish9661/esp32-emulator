//! Host Ethernet transport, independent of the built-in virtual network.
use super::{bytes, Emu};

/// Enable (nonzero) or disable (zero) the host relay. Returns 0 on success, 1 on error.
/// Configure Wi-Fi with `esp32sim_wifi` before boot, then select relay mode.
/// # Safety
/// `e` must be a live emulator with exclusive access for this call.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_ethernet_relay(e: *mut Emu, enabled: u32) -> u32 {
    let e = unsafe { &mut *e };
    e.m.bus().set_ethernet_relay(enabled != 0).is_err() as u32
}

/// Drive the EMAC PHY link state (host side of the cable): nonzero = link up,
/// zero = link down. The guest reads it back through MDIO BMSR (link bit and,
/// with BMCR autoneg on, autoneg-complete). Returns 0 on success, 1 on error
/// (null emulator, or a chip with no Ethernet PHY — classic ESP32 and S31 only).
/// The PHY seeds link-up in-engine; a host that models a wired gateway drives
/// it explicitly with this export before/while the guest negotiates.
/// # Safety
/// `e` must be a live emulator with exclusive access for this call.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_ethernet_phy_link(e: *mut Emu, up: u32) -> u32 {
    if e.is_null() { return 1; }
    // SAFETY: exclusive access is the ABI contract.
    let e = unsafe { &mut *e };
    e.m.bus().set_phy_link(up != 0).is_err() as u32
}

/// Inject one Ethernet frame without FCS. Returns 0 on success, 1 on rejection.
/// # Safety
/// `e` must be live and exclusively accessible; `ptr` must be readable for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_ethernet_receive(e: *mut Emu, ptr: *const u8, len: usize) -> u32 {
    if !(14..=1518).contains(&len) || ptr.is_null() {
        return 1;
    }
    let e = unsafe { &mut *e };
    e.m.bus()
        .receive_ethernet_frame(unsafe { bytes(ptr, len) })
        .is_err() as u32
}

/// Drain sent frames and return their count. Replaces the previous drained batch.
/// # Safety
/// `e` must be a live emulator with exclusive access for this call.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_ethernet_take(e: *mut Emu) -> usize {
    let e = unsafe { &mut *e };
    e.ethernet_out = e.m.bus().take_ethernet_frames();
    e.ethernet_out.len()
}

/// Frame bytes, valid until the next `ethernet_take` or emulator deletion. Null for a bad index.
/// # Safety
/// `e` must be live and readable for this call. The returned bytes must not be modified.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_ethernet_ptr(e: *const Emu, index: usize) -> *const u8 {
    unsafe { &*e }
        .ethernet_out
        .get(index)
        .map_or(std::ptr::null(), |f| f.as_ptr())
}

/// Length of a drained frame, or zero for a bad index.
/// # Safety
/// `e` must be live and readable for this call.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_ethernet_len(e: *const Emu, index: usize) -> usize {
    unsafe { &*e }.ethernet_out.get(index).map_or(0, Vec::len)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::MachineKind;
    use emu_core::Bus as _;

    /// Host PHY-link drive reaches the guest's MDIO BMSR on classic: seeded
    /// up, driven down (link bit clears), driven back up. S3 has no EMAC PHY
    /// and refuses. EMAC_MAC at 0x3ff6a000: GMIIADDR +0x10 (reg<<6 | busy 1<<0,
    /// miiwrite bit1=0 = read per emac_mac_struct.h:87), GMIIDATA +0x14;
    /// BMSR is Clause-22 reg 1, link = bit 2.
    #[test]
    fn ethernet_phy_link_drives_guest_bmsr() {
        // SAFETY: p live and exclusively owned until delete.
        let p = unsafe { crate::esp32sim_new_bridge(b"esp32".as_ptr(), 5, 4, 0) };
        assert!(!p.is_null(), "classic bridge factory");
        let bmsr = |p: *mut Emu| -> u32 {
            // SAFETY: p live; the helper borrows the bus per access.
            let e = unsafe { &mut *p };
            let MachineKind::Esp32(m) = &mut e.m else { panic!("classic machine") };
            m.bus.write32(0x3ff6_a010, (1 << 6) | 1).unwrap();
            m.bus.read32(0x3ff6_a014).unwrap() & 0xffff
        };
        assert_ne!(bmsr(p) & (1 << 2), 0, "seeded link up");
        assert_eq!(unsafe { esp32sim_ethernet_phy_link(p, 0) }, 0);
        assert_eq!(bmsr(p) & (1 << 2), 0, "host drove the link down");
        assert_eq!(unsafe { esp32sim_ethernet_phy_link(p, 1) }, 0);
        assert_ne!(bmsr(p) & (1 << 2), 0, "host drove the link back up");
        // SAFETY: p live, uniquely owned, not subsequently used.
        unsafe { crate::esp32sim_delete(p) };

        let p3 = unsafe { crate::esp32sim_new_bridge(b"none".as_ptr(), 4, 4, 0) };
        assert!(!p3.is_null(), "S3 bridge factory");
        assert_eq!(unsafe { esp32sim_ethernet_phy_link(p3, 1) }, 1, "S3 has no Ethernet PHY");
        // SAFETY: p3 live, uniquely owned, not subsequently used.
        unsafe { crate::esp32sim_delete(p3) };
    }
}
