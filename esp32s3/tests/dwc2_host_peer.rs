//! DWC2 host mode through the S3 mount: a mock downstream device function on the bus-level
//! peer slot (`SocBus::set_usb_host_peer`, esp32s3/src/bus.rs) is driven by the mounted core
//! at USB0 (0x6008_0000) — a control-read descriptor on channel 0, then a bulk OUT -> IN echo
//! on channel 1 — with every transfer buffer in DRAM, moved by the core's DMA through the
//! bus's `run_dma_hosts` (the same pending/run driving the device-mode cable uses).
use emu_core::Bus;
use esp_periph::usb_otg::{gint, gusbcfg, hcchar, hcint, hprt, reg, GAHBCFG_DMAEN, GAHBCFG_GINT, HostStatus, Pid, Speed, UsbHostPeer, PKTCNT_SHIFT, HCTSIZ_PID_SHIFT};
use esp32s3::bus::SocBus;
use std::cell::RefCell;
use std::rc::Rc;

const USB0: u32 = 0x6008_0000;
const RTC_USB_CONF: u32 = 0x6000_8120;
const BUF: u32 = 0x3FC9_0000; // DRAM (SramDma reaches internal SRAM only, bus.rs)
const HZ: u64 = 240_000_000;

struct PeerState {
    tokens: Vec<(Pid, u8, u8)>,
    out_data: Vec<u8>,
    in_payload: Vec<u8>,
    in_pos: usize,
}
type PeerHandle = Rc<RefCell<PeerState>>;
struct MockPeer(PeerHandle);
impl UsbHostPeer for MockPeer {
    fn token(&mut self, pid: Pid, _addr: u8, ep: u8, data: &mut [u8]) -> (HostStatus, usize) {
        let mut st = self.0.borrow_mut();
        st.tokens.push((pid, _addr, ep));
        match pid {
            // mount compile fix for the Pid split-token extension (esp-periph dwc2 host):
            // this mock is a plain device, it just Acks hub tokens
            Pid::Ping | Pid::SplitStart { .. } | Pid::SplitComplete { .. } => (HostStatus::Ack, 0),
            Pid::Setup => (HostStatus::Ack, data.len()),
            Pid::Out(_) => { st.out_data.extend(data.iter().copied()); (HostStatus::Ack, data.len()) }
            Pid::In(_) => {
                let n = (st.in_payload.len() - st.in_pos).min(data.len());
                data[..n].copy_from_slice(&st.in_payload[st.in_pos..st.in_pos + n]);
                st.in_pos += n;
                (HostStatus::Ack, n)
            }
        }
    }
}

fn wr(b: &mut SocBus, off: u32, v: u32) { b.write32(USB0 + off, v).unwrap(); }
fn rd(b: &mut SocBus, off: u32) -> u32 { b.read32(USB0 + off).unwrap() }
fn hc(off: u32, ch: u32) -> u32 { off + ch * reg::HC_STRIDE } // reg offsets are channel-0-relative

fn advance(b: &mut SocBus, cycles: u64) {
    let mut left = cycles;
    while left > 0 {
        let step = 24_000u64.min(left);
        b.tick(step as u32);
        b.flush_ticks();
        left -= step;
    }
}
fn run_until(b: &mut SocBus, max_cycles: u64, mut f: impl FnMut(&mut SocBus) -> bool) -> bool {
    let mut spent = 0u64;
    while spent < max_cycles {
        if f(b) { return true; }
        advance(b, 24_000);
        spent += 24_000;
    }
    f(b)
}
fn put_bytes(b: &mut SocBus, addr: u32, bytes: &[u8]) {
    let mut padded = bytes.to_vec();
    while !padded.len().is_multiple_of(4) { padded.push(0); }
    for (i, w) in padded.as_chunks::<4>().0.iter().enumerate() {
        b.write32(addr + 4 * i as u32, u32::from_le_bytes(*w)).unwrap();
    }
}
fn get_bytes(b: &mut SocBus, addr: u32, len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        out.extend_from_slice(&b.read32(addr + out.len() as u32).unwrap().to_le_bytes());
    }
    out.truncate(len);
    out
}

/// Program channel `ch` (HCCHARn/HCTSIZn/HCDMAn, usb_dwc_ll.h:678-691,782-789) and enable it.
fn program_ch(b: &mut SocBus, ch: u32, chr: u32, tsiz: u32, dma: u32) {
    wr(b, hc(reg::HCDMA0, ch), dma);
    wr(b, hc(reg::HCTSIZ0, ch), tsiz);
    wr(b, hc(reg::HCINTMSK0, ch), hcint::W1C);
    let m = rd(b, reg::HAINTMSK);
    wr(b, reg::HAINTMSK, m | 1 << ch);
    wr(b, hc(reg::HCCHAR0, ch), chr | hcchar::CHENA);
}

#[test]
fn dwc2_host_peer_control_read_and_channel1_bulk_echo_through_the_s3_mount() {
    let desc: [u8; 18] = [18, 1, 0x00, 0x02, 0, 0, 0, 64, 0x34, 0x12, 0x78, 0x56, 0x00, 0x01, 1, 2, 3, 0];
    let st: PeerHandle = Rc::new(RefCell::new(PeerState { tokens: Vec::new(), out_data: Vec::new(), in_payload: desc.to_vec(), in_pos: 0 }));
    let mut b = SocBus::new(1 << 20, 0, [0; 6]);
    b.set_usb_host_peer(Box::new(MockPeer(st.clone())), Speed::Full);
    assert!(b.has_usb_host_peer());
    // hand the internal PHY to the OTG core, then force host mode and power the port
    // (periph.rs route_usb_phy; usb_dwc_ll port sequencing in the esp-periph tests)
    b.write32(RTC_USB_CONF, 1 << 20 | 1 << 19).unwrap();
    wr(&mut b, reg::GUSBCFG, gusbcfg::FHMOD | gusbcfg::PHYSEL | 5 << 10);
    wr(&mut b, reg::GAHBCFG, GAHBCFG_GINT | GAHBCFG_DMAEN);
    wr(&mut b, reg::GINTMSK, gint::PRTINT | gint::HCHINT);
    wr(&mut b, reg::HPRT, hprt::PWR);
    assert!(run_until(&mut b, HZ / 10, |b| rd(b, reg::HPRT) & hprt::CONNSTS != 0), "connect under power");
    // bus reset held to the 50 ms width, then the port enables at full speed
    wr(&mut b, reg::HPRT, hprt::PWR | hprt::RST);
    advance(&mut b, 49 * HZ / 1000);
    wr(&mut b, reg::HPRT, hprt::PWR);
    assert!(run_until(&mut b, HZ / 10, |b| rd(b, reg::HPRT) & hprt::ENA != 0), "port enabled after the reset width");

    // control read on channel 0: SETUP (GET_DESCRIPTOR device, 18 bytes) -> DATA1 IN -> OUT status
    let setup: [u8; 8] = [0x80, 6, 0x00, 0x01, 0x00, 0x00, 18, 0];
    put_bytes(&mut b, BUF, &setup);
    program_ch(&mut b, 0, 64 | 5 << hcchar::DEVADDR_SHIFT, 26 | 3 << PKTCNT_SHIFT | 3 << HCTSIZ_PID_SHIFT, BUF);
    assert!(run_until(&mut b, HZ, |b| rd(b, reg::HCINT0) & hcint::XFERCOMPL != 0), "control read completes, HCINT0={:#x}", rd(&mut b, reg::HCINT0));
    assert_eq!(get_bytes(&mut b, BUF + 8, 18), desc.to_vec(), "descriptor landed behind the setup packet in DRAM");
    assert_eq!(st.borrow().tokens.clone(), vec![(Pid::Setup, 5, 0), (Pid::In(true), 5, 0), (Pid::Out(true), 5, 0)]);
    st.borrow_mut().in_payload.clear();
    st.borrow_mut().in_pos = 0;
    st.borrow_mut().tokens.clear();

    // bulk echo on channel 1: OUT drains a DRAM buffer to the peer...
    let payload = b"echo-me-dwc2".to_vec();
    put_bytes(&mut b, BUF + 0x1000, &payload);
    program_ch(&mut b, 1, 64 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPTYPE_BULK << hcchar::EPTYPE_SHIFT | 5 << hcchar::DEVADDR_SHIFT,
        payload.len() as u32 | 1 << PKTCNT_SHIFT, BUF + 0x1000);
    assert!(run_until(&mut b, HZ, |b| rd(b, hc(reg::HCINT0, 1)) & hcint::XFERCOMPL != 0), "bulk OUT completes");
    assert_eq!(st.borrow().out_data, payload);
    assert_eq!(st.borrow().tokens.clone(), vec![(Pid::Out(false), 5, 1)]);
    // ...the device echoes it back on the same endpoint, IN on channel 1 fills DRAM
    {
        let mut s = st.borrow_mut();
        s.in_payload = payload.clone();
        s.in_pos = 0;
        s.tokens.clear();
    }
    wr(&mut b, hc(reg::HCINT0, 1), hcint::XFERCOMPL | hcint::CHHLTD); // ack the OUT completion
    program_ch(&mut b, 1, 64 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPDIR | hcchar::EPTYPE_BULK << hcchar::EPTYPE_SHIFT | 5 << hcchar::DEVADDR_SHIFT,
        payload.len() as u32 | 1 << PKTCNT_SHIFT, BUF + 0x2000);
    assert!(run_until(&mut b, HZ, |b| rd(b, hc(reg::HCINT0, 1)) & hcint::XFERCOMPL != 0), "bulk IN completes");
    assert_eq!(get_bytes(&mut b, BUF + 0x2000, payload.len()), payload, "echo landed in DRAM");
    assert_eq!(st.borrow().tokens.clone(), vec![(Pid::In(false), 5, 1)]);
    assert_ne!(rd(&mut b, reg::HAINT) & (1 << 1), 0, "HAINT bit 1 aggregates channel 1");
}
