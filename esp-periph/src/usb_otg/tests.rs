//! The core as TinyUSB's dcd_dwc2 drives it in buffer DMA mode, against the link, with the
//! driver's register sequences written out by hand.
use super::*;
use emu_core::Fault;

const BASE: u32 = 0x4FF0_0000;
const SETUP_BUF: u32 = BASE + 0x100;
const DESC: u32 = BASE + 0x200;
const BUF: u32 = BASE + 0x1000;
const HZ: u64 = 360_000_000;

struct Mem(Vec<u8>);
impl DmaMemory for Mem {
    fn read(&mut self, addr: u32, buf: &mut [u8]) -> Result<(), Fault> {
        let o = addr.checked_sub(BASE).ok_or(Fault::Unmapped)? as usize;
        buf.copy_from_slice(self.0.get(o..o + buf.len()).ok_or(Fault::Unmapped)?);
        Ok(())
    }
    fn write(&mut self, addr: u32, data: &[u8]) -> Result<(), Fault> {
        let o = addr.checked_sub(BASE).ok_or(Fault::Unmapped)? as usize;
        self.0.get_mut(o..o + data.len()).ok_or(Fault::Unmapped)?.copy_from_slice(data);
        Ok(())
    }
}

struct Bench { d: Dwc2, mem: Mem, slave_setup: [u8; 8], slave_ready: Option<[u8; 8]>, slave_rx: Vec<Vec<u8>>, slave_out_done: Vec<(u8, Vec<u8>)>, slave_in_rest: Vec<u8> }

fn in_reg(n: u32, r: u32) -> u32 { reg::DIEP0 + reg::EP_STRIDE * n + r }
fn out_reg(n: u32, r: u32) -> u32 { reg::DOEP0 + reg::EP_STRIDE * n + r }

impl Bench {
    fn new() -> Self { Self::with(Dwc2Config::esp32p4_hs(HZ)) }
    fn with(cfg: Dwc2Config) -> Self {
        let mut d = Dwc2::new(cfg);
        d.attach(0, UsbLink::new(UsbTiming::default(), HZ, 0));
        Bench { d, mem: Mem(vec![0; 0x10000]), slave_setup: [0; 8], slave_ready: None, slave_rx: vec![Vec::new(); 16], slave_out_done: Vec::new(), slave_in_rest: Vec::new() }
    }
    fn link(&mut self) -> &mut UsbLink { self.d.link.as_mut().unwrap() }
    fn rd(&mut self, off: u32) -> u32 { Device::read(&mut self.d, off) }
    fn wr(&mut self, off: u32, v: u32) { Device::write(&mut self.d, off, v); }
    fn us(&self) -> u64 { self.d.now / (HZ / 1_000_000) }

    /// Let time run `ticks`, stopping at every deadline as the chip's bus would.
    fn advance(&mut self, mut ticks: u64) {
        while ticks > 0 {
            let step = Device::next_deadline(&self.d).unwrap_or(u64::MAX).clamp(1, ticks);
            Device::tick(&mut self.d, step);
            ticks -= step;
            if self.d.pending() { self.d.run(&mut self.mem); }
        }
    }
    fn advance_us(&mut self, us: u64) { self.advance(us * (HZ / 1_000_000)); }
    /// Run in 1 µs steps until `f` holds (the "firmware" polling its registers).
    fn until(&mut self, limit_us: u64, mut f: impl FnMut(&mut Bench) -> bool) -> bool {
        for _ in 0..limit_us { if f(self) { return true; } self.advance_us(1); }
        f(self)
    }
    fn complete(&mut self, limit_us: u64) -> Completion {
        let mut c = None;
        self.until(limit_us, |b| { c = b.link().take_completion(); c.is_some() });
        c.expect("the link finished the request")
    }
    fn submit(&mut self, r: Request) { self.link().submit(r).unwrap(); }

    /// dcd_init: device mode, high speed, DMA, the interrupts, then connect (SDIS cleared).
    fn dcd_init(&mut self) {
        self.wr(reg::GUSBCFG, gusbcfg::FDMOD | 9 << 10);
        self.wr(reg::DCFG, 1 << 2);
        self.wr(reg::GAHBCFG, GAHBCFG_GINT | GAHBCFG_DMAEN);
        self.wr(reg::GINTMSK, gint::OTGINT | gint::USBRST | gint::ENUMDNE | gint::WKUINT | gint::IEPINT | gint::OEPINT | gint::USBSUSP);
        self.wr(reg::DCTL, 0);
    }
    /// handle_bus_reset: EP0 interrupts, EP0 IN's FIFO, control OUT 0 armed for 3 SETUPs.
    fn bus_reset_handler(&mut self) {
        self.wr(reg::DAINTMSK, 1 | 1 << 16);
        self.wr(reg::DOEPMSK, epint::SETUP | epint::XFRC);
        self.wr(reg::DIEPMSK, 1 << 3 | epint::XFRC);
        self.wr(reg::GRXFSIZ, 80);
        self.wr(reg::GNPTXFSIZ, 16 << 16 | 976);
        self.arm_setup();
    }
    fn arm_setup(&mut self) {
        self.wr(out_reg(0, reg::EPTSIZ), 3 << STUPCNT_SHIFT);
        self.wr(out_reg(0, reg::EPDMA), SETUP_BUF);
        let c = self.rd(out_reg(0, reg::EPCTL));
        self.wr(out_reg(0, reg::EPCTL), c | epctl::EPENA | epctl::USBAEP);
    }
    /// Attach, wait for the pull-up, reset; returns the reset's completion.
    fn enumerate(&mut self) -> Completion {
        self.dcd_init();
        self.submit(Request::Attach);
        assert_eq!(self.complete(10).outcome, Outcome::Done(vec![]));
        assert!(self.link().port().connected, "the device pulls D+ up once SDIS is clear");
        self.submit(Request::Reset);
        assert!(self.until(10, |b| b.rd(reg::GINTSTS) & gint::USBRST != 0), "USBRST at the start of SE0");
        self.wr(reg::GINTSTS, gint::USBRST);
        self.bus_reset_handler();
        let c = self.complete(60_000);
        assert!(self.rd(reg::GINTSTS) & gint::ENUMDNE != 0);
        self.wr(reg::GINTSTS, gint::ENUMDNE);
        c
    }
    /// What usbd and dcd_dwc2 do for a control read: on SETUP done read the request at DOEPDMA0-8,
    /// send `reply` from EP0 IN, then take the status OUT and re-arm for SETUPs.
    fn serve_control_in(&mut self, reply: &[u8]) -> [u8; 8] {
        assert!(self.until(2_000, |b| b.rd(out_reg(0, reg::EPINT)) & epint::SETUP != 0), "SETUP phase done");
        assert!(self.d.irq(), "OEPINT through DAINTMSK and GINTMSK");
        let at = self.rd(out_reg(0, reg::EPDMA)) - 8;
        let mut setup = [0u8; 8];
        self.mem.read(at, &mut setup).unwrap();
        let int = self.rd(out_reg(0, reg::EPINT));
        self.wr(out_reg(0, reg::EPINT), int);
        self.mem.write(DESC, reply).unwrap();
        for chunk in 0..reply.len().div_ceil(64).max(1) {
            let n = (reply.len() - chunk * 64).min(64) as u32;
            self.wr(in_reg(0, reg::EPTSIZ), n | 1 << PKTCNT_SHIFT);
            self.wr(in_reg(0, reg::EPDMA), DESC + chunk as u32 * 64);
            let c = self.rd(in_reg(0, reg::EPCTL));
            self.wr(in_reg(0, reg::EPCTL), c | epctl::EPENA | epctl::CNAK);
            assert!(self.until(2_000, |b| b.rd(in_reg(0, reg::EPINT)) & epint::XFRC != 0), "EP0 IN chunk {chunk} sent");
            self.wr(in_reg(0, reg::EPINT), epint::XFRC);
        }
        // status: a zero-length OUT
        self.wr(out_reg(0, reg::EPTSIZ), 1 << PKTCNT_SHIFT);
        self.wr(out_reg(0, reg::EPDMA), 0);
        let c = self.rd(out_reg(0, reg::EPCTL));
        self.wr(out_reg(0, reg::EPCTL), c | epctl::EPENA | epctl::CNAK);
        assert!(self.until(2_000, |b| b.rd(out_reg(0, reg::EPINT)) & epint::XFRC != 0), "status stage taken");
        self.wr(out_reg(0, reg::EPINT), epint::XFRC);
        self.arm_setup();
        setup
    }
    /// A control write as dcd_dwc2 serves one: control OUT 0 armed a packet at a time for the
    /// data stage, then a zero-length IN for the status stage.
    fn serve_control_out(&mut self, len: usize) -> Vec<u8> {
        assert!(self.until(2_000, |b| b.rd(out_reg(0, reg::EPINT)) & epint::SETUP != 0), "SETUP phase done");
        let int = self.rd(out_reg(0, reg::EPINT));
        self.wr(out_reg(0, reg::EPINT), int);
        for chunk in 0..len.div_ceil(64) {
            let n = (len - chunk * 64).min(64) as u32;
            self.wr(out_reg(0, reg::EPTSIZ), n | 1 << PKTCNT_SHIFT);
            self.wr(out_reg(0, reg::EPDMA), BUF + chunk as u32 * 64);
            let c = self.rd(out_reg(0, reg::EPCTL));
            self.wr(out_reg(0, reg::EPCTL), c | epctl::EPENA | epctl::CNAK);
            assert!(self.until(2_000, |b| b.rd(out_reg(0, reg::EPINT)) & epint::XFRC != 0), "data packet {chunk} taken");
            self.wr(out_reg(0, reg::EPINT), epint::XFRC);
        }
        self.wr(in_reg(0, reg::EPTSIZ), 1 << PKTCNT_SHIFT);
        let c = self.rd(in_reg(0, reg::EPCTL));
        self.wr(in_reg(0, reg::EPCTL), c | epctl::EPENA | epctl::CNAK);
        assert!(self.until(2_000, |b| b.rd(in_reg(0, reg::EPINT)) & epint::XFRC != 0), "status IN sent");
        self.wr(in_reg(0, reg::EPINT), epint::XFRC);
        self.arm_setup();
        self.mem.0[0x1000..0x1000 + len].to_vec()
    }
    /// edpt_activate for bulk endpoint 1 both ways, 512-byte packets, and its TX FIFO.
    fn open_bulk1(&mut self) {
        self.wr(reg::DIEPTXF1, 128 << 16 | 848);
        self.wr(in_reg(1, reg::EPCTL), 512 | epctl::USBAEP | 2 << 18 | 1 << 22 | epctl::SD0PID);
        self.wr(out_reg(1, reg::EPCTL), 512 | epctl::USBAEP | 2 << 18 | epctl::SD0PID);
        let m = self.rd(reg::DAINTMSK);
        self.wr(reg::DAINTMSK, m | 2 | 2 << 16);
    }
    // ---- slave (FIFO) mode, as TinyUSB 0.21 dcd_dwc2 programs an ESP32-S3 (dwc2_common.c
    // dwc2_core_init with DMA off sets GINTMSK.RXFLVL; the S3 core is 4.00a, CSRST self-clears).
    fn slave_fs() -> Self { Self::with(Dwc2Config::esp32s3_fs(HZ)) }
    fn slave_init(&mut self) {
        self.wr(reg::GAHBCFG, 0);
        let g = self.rd(reg::GRSTCTL);
        self.wr(reg::GRSTCTL, g | grstctl::CSRST);
        self.wr(reg::GUSBCFG, gusbcfg::FDMOD | gusbcfg::PHYSEL | 5 << 10);
        self.wr(reg::GINTMSK, gint::RXFLVL);
        self.wr(reg::GRSTCTL, grstctl::RXFFLSH);
        self.wr(reg::GRSTCTL, grstctl::TXFFLSH | 0x10 << 6);
        self.wr(reg::GAHBCFG, GAHBCFG_GINT); // DMAEN stays clear: slave mode
        self.wr(reg::DCFG, 3 | 1 << 2); // FS at 48 MHz, NZLSOHSK
        // dfifo_device_init: RX FIFO for EP0's 64-byte packets, EP0 IN FIFO 16 words at the top
        self.wr(reg::GRXFSIZ, 13 + 1 + 17 + 2 * 7);
        self.wr(reg::GDFIFOCFG, 256 << 16 | 256);
        self.wr(reg::GNPTXFSIZ, 16 << 16 | 240);
        self.wr(reg::GINTMSK, gint::RXFLVL | gint::OTGINT | gint::USBRST | gint::ENUMDNE | gint::IEPINT | gint::WKUINT);
        self.wr(reg::DCTL, 0);
    }
    /// handle_bus_reset (slave): EP0 masks, flushes, DIEPTXF/GNPTX re-init, STUPCNT=3, no EPENA.
    fn slave_bus_reset(&mut self) {
        self.wr(reg::DIEPEMPMSK, 0);
        self.wr(reg::DAINTMSK, 1 | 1 << 16);
        self.wr(reg::DOEPMSK, epint::SETUP | epint::XFRC);
        self.wr(reg::DIEPMSK, 1 << 3 | epint::XFRC);
        self.wr(reg::GRSTCTL, grstctl::TXFFLSH | 0x10 << 6);
        self.wr(reg::GRSTCTL, grstctl::RXFFLSH);
        self.wr(reg::GRXFSIZ, 13 + 1 + 17 + 2 * 7);
        self.wr(reg::GNPTXFSIZ, 16 << 16 | 240);
        let d0 = self.rd(reg::DCFG);
        self.wr(reg::DCFG, (d0 & !(0x7f << 4)) | 3 | 1 << 2);
        let t = self.rd(out_reg(0, reg::EPTSIZ));
        self.wr(out_reg(0, reg::EPTSIZ), t | 3 << STUPCNT_SHIFT);
        let m0 = self.rd(reg::GINTMSK);
        self.wr(reg::GINTMSK, m0 | gint::OTGINT | gint::IEPINT);
    }
    fn slave_enumerate(&mut self) -> Completion {
        self.slave_init();
        self.submit(Request::Attach);
        assert_eq!(self.complete(10).outcome, Outcome::Done(vec![]));
        self.submit(Request::Reset);
        assert!(self.until(10, |b| b.rd(reg::GINTSTS) & gint::USBRST != 0));
        self.wr(reg::GINTSTS, gint::USBRST);
        self.slave_bus_reset();
        let c = self.complete(60_000);
        assert_ne!(self.rd(reg::GINTSTS) & gint::ENUMDNE, 0);
        self.wr(reg::GINTSTS, gint::ENUMDNE);
        c
    }
    fn dfifo_wr(&mut self, ep: u32, word: u32) { self.wr(reg::DFIFO0 + ep * reg::DFIFO_STRIDE, word); }
    fn dfifo_rd(&mut self) -> u32 { self.rd(reg::DFIFO0) }
    /// handle_rxflvl_irq: pop GRXSTSP words till RXFLVL falls, reading packet words off DFIFO0.
    fn slave_pump_rx(&mut self) {
        while self.rd(reg::GINTSTS) & gint::RXFLVL != 0 {
            let w = self.rd(reg::GRXSTSP);
            let (ep, bcnt, sts) = ((w & 15) as usize, (w >> 4 & 0x7ff) as usize, w >> 17 & 15);
            match sts {
                x if x == rxsts::SETUP_RX => {
                    let (a, b) = (self.dfifo_rd(), self.dfifo_rd());
                    self.slave_setup = a.to_le_bytes().into_iter().chain(b.to_le_bytes()).collect::<Vec<_>>().try_into().unwrap();
                }
                x if x == rxsts::SETUP_DONE => {
                    let t = self.rd(out_reg(0, reg::EPTSIZ));
                    self.wr(out_reg(0, reg::EPTSIZ), t | 3 << STUPCNT_SHIFT);
                    self.wr(out_reg(0, reg::EPINT), epint::SETUP | epint::STPKTRX);
                    self.slave_ready = Some(self.slave_setup);
                }
                x if x == rxsts::RX_DATA => {
                    let mut bytes = Vec::new();
                    for _wi in 0..bcnt.div_ceil(4) { let word = self.dfifo_rd(); bytes.extend_from_slice(&word.to_le_bytes()); }
                    self.slave_rx[ep].extend_from_slice(&bytes[..bcnt.min(bytes.len())]);
                }
                x if x == rxsts::RX_COMPLETE => {
                    self.wr(out_reg(ep as u32, reg::EPINT), epint::XFRC);
                    self.slave_out_done.push((ep as u8, std::mem::take(&mut self.slave_rx[ep])));
                }
                _ => {}
            }
        }
    }
    /// edpt_schedule_packets + epin_write_tx_fifo (slave): TSIZ, EPENA|CNAK, then whole packets
    /// into DFIFO[ep] while DTXFSTS has room; leftovers wait for TXFE (slave_in_rest, ep != 0).
    fn slave_schedule_in(&mut self, ep: u32, data: &[u8], mps: u32) {
        self.slave_in_rest = data.to_vec();
        let pkts = ((data.len() as u32).div_ceil(mps)).max(1);
        let total = if ep == 0 { (data.len() as u32).min(64) } else { data.len() as u32 };
        self.wr(in_reg(ep, reg::EPTSIZ), total | pkts << PKTCNT_SHIFT);
        if ep == 0 && data.len() as u32 > total { self.slave_in_rest = data[total as usize..].to_vec(); }
        let c = self.rd(in_reg(ep, reg::EPCTL));
        self.wr(in_reg(ep, reg::EPCTL), c | epctl::EPENA | epctl::CNAK);
        let _written = self.slave_write_tx_fifo(ep, mps);
        if ep != 0 && !self.slave_in_rest.is_empty() {
            let m = self.rd(reg::DIEPEMPMSK);
            self.wr(reg::DIEPEMPMSK, m | 1 << ep);
        }
    }
    fn slave_write_tx_fifo(&mut self, ep: u32, mps: u32) -> usize {
        let mut written = 0;
        while !self.slave_in_rest.is_empty() {
            let chunk = (self.slave_in_rest.len() as u32).min(mps) as usize;
            if chunk as u32 > self.rd(in_reg(ep, reg::DTXFSTS)) * 4 { break; }
            let mut padded = self.slave_in_rest[..chunk].to_vec();
            while !padded.len().is_multiple_of(4) { padded.push(0); }
            for w in padded.as_chunks::<4>().0 { self.dfifo_wr(ep, u32::from_le_bytes(*w)); }
            self.slave_in_rest.drain(..chunk);
            written += chunk;
        }
        written
    }
    /// handle_epin_slave's TXFE refill for the (single) in-flight IN transfer of these tests.
    fn slave_pump_txfe(&mut self, ep: u32, mps: u32) {
        if self.rd(in_reg(ep, reg::EPINT)) & epint::TXFE != 0 && self.rd(reg::DIEPEMPMSK) & (1 << ep) != 0 {
            self.slave_write_tx_fifo(ep, mps);
            if self.rd(in_reg(ep, reg::EPTSIZ)) & 0xffff == 0 { let m = self.rd(reg::DIEPEMPMSK); self.wr(reg::DIEPEMPMSK, m & !(1 << ep)); }
        }
    }
    fn slave_until(&mut self, limit_us: u64, ep: u32, mps: u32, mut f: impl FnMut(&mut Bench) -> bool) -> bool {
        for _ in 0..limit_us { self.slave_pump_rx(); self.slave_pump_txfe(ep, mps); if f(self) { return true; } self.advance_us(1); }
        f(self)
    }
    /// edpt_activate for CDC bulk EP1 (64-byte packets) in slave mode, plus its TX FIFO.
    fn slave_cdc_eps(&mut self) {
        self.wr(reg::DIEPTXF1, 16 << 16 | 224);
        self.wr(in_reg(1, reg::EPCTL), 64 | epctl::USBAEP | 2 << 18 | 1 << 22 | epctl::SD0PID);
        self.wr(out_reg(1, reg::EPCTL), 64 | epctl::USBAEP | 2 << 18 | epctl::SD0PID);
        let m = self.rd(reg::DAINTMSK);
        self.wr(reg::DAINTMSK, m | 2 | 2 << 16);
    }
    fn arm(&mut self, out: bool, n: u32, addr: u32, len: u32) {
        let r = if out { out_reg } else { in_reg };
        let pkts = len.div_ceil(512).max(1);
        self.wr(r(n, reg::EPTSIZ), len | pkts << PKTCNT_SHIFT);
        self.wr(r(n, reg::EPDMA), addr);
        let c = self.rd(r(n, reg::EPCTL));
        self.wr(r(n, reg::EPCTL), c | epctl::EPENA | epctl::CNAK);
    }
}

fn get_descriptor(kind: u8, len: u16) -> [u8; 8] { let l = len.to_le_bytes(); [0x80, 6, 0, kind, 0, 0, l[0], l[1]] }

#[test]
fn identity_and_core_soft_reset_from_4_20a() {
    let mut b = Bench::new();
    assert_eq!(b.rd(reg::GSNPSID) >> 16, 0x4F54, "TinyUSB's check_dwc2 looks for the OTG ID");
    assert_eq!(b.rd(reg::GHWCFG1 + 4) >> 3 & 3, 2, "GHWCFG2: internal DMA");
    assert_eq!(b.rd(reg::GHWCFG1 + 4) >> 6 & 3, 3, "UTMI+ HS PHY");
    assert_eq!(b.rd(reg::GHWCFG1 + 4) >> 10 & 15, 15, "16 device endpoints");
    assert_eq!(b.rd(reg::GHWCFG4) >> 14 & 3, 2, "8/16-bit PHY: TinyUSB picks 16 bits");
    assert_ne!(b.rd(reg::GRSTCTL) & grstctl::AHBIDL, 0);
    b.wr(reg::GINTMSK, 0xffff);
    b.wr(reg::GUSBCFG, gusbcfg::PHYIF16 | 9 << 10 | gusbcfg::FDMOD);
    let g = b.rd(reg::GRSTCTL);
    b.wr(reg::GRSTCTL, g | grstctl::CSRST);
    // dwc2_common.c reset_core, v4.20a and later: wait for CSRSTDONE, then clear CSRST and write 1 to DONE
    let g = b.rd(reg::GRSTCTL);
    assert_eq!(g & (grstctl::CSRST | grstctl::CSRSTDONE | grstctl::AHBIDL), grstctl::CSRST | grstctl::CSRSTDONE | grstctl::AHBIDL);
    b.wr(reg::GRSTCTL, (g & !grstctl::CSRST) | grstctl::CSRSTDONE);
    assert_eq!(b.rd(reg::GRSTCTL), grstctl::AHBIDL);
    assert_eq!(b.rd(reg::GINTMSK), 0, "the soft reset clears the interrupt masks");
    assert_eq!(b.rd(reg::GUSBCFG), gusbcfg::PHYIF16 | 9 << 10, "keeps the PHY selection and turnaround, drops the forced mode");
    assert_ne!(b.rd(reg::DCTL) & dctl::SDIS, 0, "and the soft disconnect");
    // flushes clear at once; TxFNum reads back
    b.wr(reg::GRSTCTL, grstctl::TXFFLSH | 0x10 << 6);
    assert_eq!(b.rd(reg::GRSTCTL) & (grstctl::TXFFLSH | grstctl::TXFNUM), 0x10 << 6);
    b.wr(reg::GRSTCTL, grstctl::RXFFLSH);
    assert_eq!(b.rd(reg::GRSTCTL) & grstctl::RXFFLSH, 0);
    // before 4.20a CSRST clears itself
    let mut old = Bench::with(Dwc2Config { gsnpsid: 0x4F54_400A, ..Dwc2Config::esp32p4_hs(HZ) });
    old.wr(reg::GRSTCTL, grstctl::CSRST);
    assert_eq!(old.rd(reg::GRSTCTL), grstctl::AHBIDL);
}

#[test]
fn attach_reset_and_enumeration_done_at_high_speed() {
    let mut b = Bench::new();
    b.submit(Request::Attach);
    b.complete(10);
    assert!(!b.link().port().connected, "SDIS resets to 1: no pull-up before the driver connects");
    assert_ne!(b.rd(reg::GOTGCTL) & gotgctl::BSESVLD, 0, "B-session valid from VBUS");
    assert_ne!(b.rd(reg::GINTSTS) & gint::SRQINT, 0, "new session detected");
    let t0 = b.us();
    let c = b.enumerate();
    assert_eq!(c.outcome, Outcome::Done(vec![Speed::High as u8]));
    assert!((50_000..50_010).contains(&(b.us() - t0)), "SE0 for 50 ms (TDRSTR), took {} us", b.us() - t0);
    assert_eq!(b.rd(reg::DSTS) >> 1 & 3, 0, "ENUMSPD high speed");
    // SOFs every microframe, counted in DSTS.SOFFN
    b.wr(reg::GINTSTS, gint::SOF);
    let f0 = b.rd(reg::DSTS) >> 8 & 0x3fff;
    b.advance_us(126);
    assert_ne!(b.rd(reg::GINTSTS) & gint::SOF, 0);
    assert_eq!((b.rd(reg::DSTS) >> 8 & 0x3fff) - f0, 1);
    b.advance_us(1000);
    assert_eq!((b.rd(reg::DSTS) >> 8 & 0x3fff) - f0, 9, "a microframe each 125 us");
    // the SOF interrupt wakes the core at the microframe, as the deadline says
    b.wr(reg::GINTSTS, gint::SOF);
    b.wr(reg::GINTMSK, gint::SOF);
    assert!(!b.d.irq());
    let dl = Device::next_deadline(&b.d).unwrap();
    assert!(dl <= 125 * 360);
    b.advance(dl);
    assert!(b.d.irq());
}

#[test]
fn control_read_with_the_driver_answering_from_dma() {
    let mut b = Bench::new();
    b.enumerate();
    let mut desc = [0u8; 18];
    desc[0] = 18; desc[1] = 1; desc[7] = 64;
    b.submit(Request::Control { setup: get_descriptor(1, 64), data: vec![], mps: 64 });
    let setup = b.serve_control_in(&desc);
    assert_eq!(setup, get_descriptor(1, 64), "the SETUP the core wrote at DOEPDMA0 - 8");
    let c = b.complete(1000);
    assert_eq!(c.outcome, Outcome::Done(desc.to_vec()), "a short data stage ends the control read");
    assert!(c.naks >= 1, "the IN after the SETUP waited for the driver ({} NAKs)", c.naks);
    // 130 bytes: three IN packets, the last short
    let long: Vec<u8> = (0..130u8).collect();
    b.submit(Request::Control { setup: get_descriptor(2, 255), data: vec![], mps: 64 });
    b.serve_control_in(&long);
    assert_eq!(b.complete(1000).outcome, Outcome::Done(long));
    assert_eq!(b.d.stats.setups, 2);
}

#[test]
fn back_to_back_setups_leave_the_last_at_doepdma_minus_8() {
    let mut b = Bench::new();
    b.enumerate();
    let (first, second) = (get_descriptor(1, 18), [0, 9, 1, 0, 0, 0, 0, 0]);
    UsbFunction::setup(&mut b.d, &mut b.mem, first);
    UsbFunction::setup(&mut b.d, &mut b.mem, second);
    assert_eq!(b.rd(out_reg(0, reg::EPINT)) & epint::STPKTRX, epint::STPKTRX, "Setup Packet Received");
    assert_eq!(b.rd(out_reg(0, reg::EPINT)) & epint::SETUP, 0, "no SETUP done before a token follows");
    assert_eq!(b.rd(out_reg(0, reg::EPTSIZ)) >> STUPCNT_SHIFT & 3, 1);
    assert_eq!(b.rd(out_reg(0, reg::EPDMA)), SETUP_BUF + 16);
    // the status IN of the no-data request ends the setup phase and NAKs: EP0 IN is not armed
    assert_eq!(UsbFunction::token_in(&mut b.d, &mut b.mem, 0, 64), InReply::Nak);
    assert_ne!(b.rd(out_reg(0, reg::EPINT)) & epint::SETUP, 0);
    assert_eq!(b.rd(out_reg(0, reg::EPCTL)) & epctl::EPENA, 0, "the core gives control OUT 0 back");
    let (mut last, at) = ([0u8; 8], b.rd(out_reg(0, reg::EPDMA)) - 8);
    b.mem.read(at, &mut last).unwrap();
    assert_eq!(last, second);
    assert_ne!(b.rd(in_reg(0, reg::EPCTL)) & epctl::NAKSTS, 0, "a SETUP sets NAK on both control endpoints");
    // a fourth SETUP past STUPCNT rewrites the last slot
    b.arm_setup();
    b.wr(out_reg(0, reg::EPTSIZ), 1 << STUPCNT_SHIFT);
    UsbFunction::setup(&mut b.d, &mut b.mem, first);
    UsbFunction::setup(&mut b.d, &mut b.mem, second);
    assert_ne!(b.rd(out_reg(0, reg::EPINT)) & epint::B2BSTUP, 0);
    assert_eq!(b.rd(out_reg(0, reg::EPDMA)), SETUP_BUF + 8);
}

#[test]
fn bulk_out_multi_packet_and_short_through_dma() {
    let mut b = Bench::new();
    b.enumerate();
    b.open_bulk1();
    let data: Vec<u8> = (0..1300).map(|i| (i * 7) as u8).collect();
    b.arm(true, 1, BUF, 2048);
    let t0 = b.us();
    b.submit(Request::BulkOut { ep: 1, data: data.clone(), mps: 512, zlp: false });
    let c = b.complete(1000);
    assert_eq!((c.outcome, c.packets, c.naks), (Outcome::Done(vec![]), 3, 0));
    assert!(b.us() - t0 < 40, "three high-speed packets back to back");
    assert_eq!(&b.mem.0[0x1000..0x1000 + 1300], &data[..]);
    let int = b.rd(out_reg(1, reg::EPINT));
    assert_ne!(int & epint::XFRC, 0, "the short packet ends the transfer");
    assert_eq!(b.rd(out_reg(1, reg::EPTSIZ)) & 0x1ffff, 748, "XferSize counts down by what came in");
    assert_eq!(b.rd(out_reg(1, reg::EPDMA)), BUF + 1300);
    assert_eq!(b.rd(out_reg(1, reg::EPCTL)) & (epctl::EPENA | epctl::NAKSTS), epctl::NAKSTS);
    assert!(b.d.irq() && b.rd(reg::DAINT) & 1 << 17 != 0);
    // an exact multiple of the packet size ends on the packet count
    b.wr(out_reg(1, reg::EPINT), int);
    b.arm(true, 1, BUF, 1024);
    b.submit(Request::BulkOut { ep: 1, data: vec![0x5a; 1024], mps: 512, zlp: false });
    assert_eq!(b.complete(1000).outcome, Outcome::Done(vec![]));
    assert_eq!(b.rd(out_reg(1, reg::EPTSIZ)) & 0x1ffff, 0);
}

#[test]
fn bulk_in_until_a_short_packet_and_toggles() {
    let mut b = Bench::new();
    b.enumerate();
    b.open_bulk1();
    let data: Vec<u8> = (0..1100).map(|i| (i * 13) as u8).collect();
    b.mem.0[0x1000..0x1000 + 1100].copy_from_slice(&data);
    b.arm(false, 1, BUF, 1100);
    b.submit(Request::BulkIn { ep: 1, len: 4096, mps: 512 });
    let c = b.complete(1000);
    assert_eq!((c.outcome, c.packets), (Outcome::Done(data), 3));
    assert_ne!(b.rd(in_reg(1, reg::EPINT)) & epint::XFRC, 0);
    assert_eq!(b.rd(in_reg(1, reg::EPCTL)) & epctl::DPID, epctl::DPID, "DATA0, DATA1, DATA0 sent: DATA1 next");
    // a zero-length packet
    b.wr(in_reg(1, reg::EPINT), 0xff);
    b.arm(false, 1, BUF, 0);
    b.submit(Request::BulkIn { ep: 1, len: 512, mps: 512 });
    assert_eq!(b.complete(1000).outcome, Outcome::Done(vec![]));
    // the device more than the host asked for
    b.arm(false, 1, BUF, 512);
    b.submit(Request::BulkIn { ep: 1, len: 13, mps: 512 });
    assert!(matches!(b.complete(1000).outcome, Outcome::Babble(_)));
}

#[test]
fn nak_until_armed_then_stall() {
    let mut b = Bench::new();
    b.enumerate();
    b.open_bulk1();
    b.submit(Request::BulkIn { ep: 1, len: 512, mps: 512 });
    b.advance_us(1000);
    assert!(b.link().busy(), "an unarmed endpoint NAKs");
    let naks = b.d.stats.naks;
    assert!((8..=10).contains(&naks), "retried once a microframe: {naks} NAKs in 1 ms");
    assert_ne!(b.rd(in_reg(1, reg::EPINT)) & epint::NAK, 0);
    b.mem.0[0x1000..0x1004].copy_from_slice(b"USBS");
    b.arm(false, 1, BUF, 4);
    let c = b.complete(200);
    assert_eq!(c.outcome, Outcome::Done(b"USBS".to_vec()));
    // STALL on IN and OUT until cleared, and a SETUP clears a control endpoint's STALL
    let c = b.rd(in_reg(1, reg::EPCTL));
    b.wr(in_reg(1, reg::EPCTL), c | epctl::STALL);
    b.submit(Request::BulkIn { ep: 1, len: 512, mps: 512 });
    assert_eq!(b.complete(100).outcome, Outcome::Stall(vec![]));
    let c = b.rd(out_reg(1, reg::EPCTL));
    b.wr(out_reg(1, reg::EPCTL), c | epctl::STALL);
    b.submit(Request::BulkOut { ep: 1, data: vec![1; 31], mps: 512, zlp: false });
    assert_eq!(b.complete(100).outcome, Outcome::Stall(vec![]));
    let c = b.rd(out_reg(1, reg::EPCTL));
    b.wr(out_reg(1, reg::EPCTL), (c & !epctl::STALL) | epctl::SD0PID);
    b.link().reset_toggle(0x01);
    b.arm(true, 1, BUF, 31);
    b.submit(Request::BulkOut { ep: 1, data: vec![1; 31], mps: 512, zlp: false });
    assert_eq!(b.complete(100).outcome, Outcome::Done(vec![]));
    let c = b.rd(in_reg(0, reg::EPCTL));
    b.wr(in_reg(0, reg::EPCTL), c | epctl::STALL);
    b.submit(Request::Control { setup: get_descriptor(6, 10), data: vec![], mps: 64 });
    b.until(2_000, |b| b.rd(out_reg(0, reg::EPINT)) & epint::SETUP != 0);
    assert_eq!(b.rd(in_reg(0, reg::EPCTL)) & epctl::STALL, 0, "the SETUP cleared the STALL");
    let c = b.rd(in_reg(0, reg::EPCTL));
    b.wr(in_reg(0, reg::EPCTL), c | epctl::STALL);
    assert_eq!(b.complete(1000).outcome, Outcome::Stall(vec![]), "a request error: the data stage STALLs");
}

#[test]
fn an_out_packet_with_the_wrong_data_pid_is_acknowledged_and_dropped() {
    let mut b = Bench::new();
    b.enumerate();
    b.open_bulk1();
    b.arm(true, 1, BUF, 512);
    assert_eq!(UsbFunction::token_out(&mut b.d, &mut b.mem, 1, true, &[9; 31]), Handshake::Ack);
    assert_eq!(b.d.stats.toggle_discards, 1);
    assert_eq!(b.rd(out_reg(1, reg::EPTSIZ)) & 0x1ffff, 512, "nothing taken");
    assert_eq!(UsbFunction::token_out(&mut b.d, &mut b.mem, 1, false, &[9; 31]), Handshake::Ack);
    assert_eq!(b.rd(out_reg(1, reg::EPTSIZ)) & 0x1ffff, 481);
}

#[test]
fn global_out_nak_and_endpoint_disable_as_edpt_disable_waits_for_them() {
    let mut b = Bench::new();
    b.enumerate();
    b.open_bulk1();
    b.arm(false, 1, BUF, 512);
    let c = b.rd(in_reg(1, reg::EPCTL));
    b.wr(in_reg(1, reg::EPCTL), c | epctl::SNAK);
    assert_ne!(b.rd(in_reg(1, reg::EPINT)) & epint::INEPNE, 0, "IN NAK effective");
    let c = b.rd(in_reg(1, reg::EPCTL));
    b.wr(in_reg(1, reg::EPCTL), c | epctl::EPDIS);
    assert_ne!(b.rd(in_reg(1, reg::EPINT)) & epint::EPDISD, 0);
    assert_eq!(b.rd(in_reg(1, reg::EPCTL)) & (epctl::EPENA | epctl::EPDIS), 0);
    b.arm(true, 1, BUF, 512);
    b.wr(reg::DCTL, dctl::SGONAK);
    assert_ne!(b.rd(reg::GINTSTS) & gint::BOUTNAKEFF, 0);
    assert_eq!(UsbFunction::token_out(&mut b.d, &mut b.mem, 1, false, &[1; 8]), Handshake::Nak);
    let c = b.rd(out_reg(1, reg::EPCTL));
    b.wr(out_reg(1, reg::EPCTL), c | epctl::EPDIS);
    assert_ne!(b.rd(out_reg(1, reg::EPINT)) & epint::EPDISD, 0);
    b.wr(reg::DCTL, dctl::CGONAK);
    assert_eq!(b.rd(reg::GINTSTS) & gint::BOUTNAKEFF, 0);
}

#[test]
fn usb_reset_mid_session_clears_active_endpoints() {
    let mut b = Bench::new();
    b.enumerate();
    b.open_bulk1();
    assert_ne!(b.rd(in_reg(1, reg::EPCTL)) & epctl::USBAEP, 0);
    b.submit(Request::Reset);
    assert!(b.until(10, |b| b.rd(reg::GINTSTS) & gint::USBRST != 0));
    assert_eq!(b.rd(in_reg(1, reg::EPCTL)) & epctl::USBAEP, 0, "USBActEP cleared by the reset");
    assert_ne!(b.rd(in_reg(0, reg::EPCTL)) & epctl::USBAEP, 0, "but not EP0's");
    b.wr(reg::GINTSTS, gint::USBRST);
    b.bus_reset_handler();
    assert_eq!(b.complete(60_000).outcome, Outcome::Done(vec![Speed::High as u8]));
}

#[test]
fn suspend_after_3_ms_and_resume() {
    let mut b = Bench::new();
    b.enumerate();
    b.submit(Request::Suspend);
    b.complete(10);
    let t0 = b.us();
    assert!(b.until(5_000, |b| b.rd(reg::GINTSTS) & gint::ESUSP != 0));
    assert_eq!(b.us() - t0, 3_000, "early suspend after 3 ms of idle");
    assert!(b.until(500, |b| b.rd(reg::GINTSTS) & gint::USBSUSP != 0));
    assert_eq!(b.us() - t0, 3_125);
    assert_eq!(b.rd(reg::DSTS) & 1, 1, "SUSPSTS");
    assert!(b.d.irq(), "USBSUSP unmasked");
    let f = b.rd(reg::DSTS) >> 8;
    b.advance_us(500);
    assert_eq!(b.rd(reg::DSTS) >> 8, f, "no SOFs while suspended");
    b.submit(Request::BulkIn { ep: 1, len: 64, mps: 512 });
    assert_eq!(b.complete(10).outcome, Outcome::NotRunning);
    b.wr(reg::GINTSTS, gint::USBSUSP | gint::ESUSP);
    b.submit(Request::Resume);
    assert!(b.until(10, |b| b.rd(reg::GINTSTS) & gint::WKUINT != 0), "resume detected at once");
    assert_eq!(b.rd(reg::DSTS) & 1, 0);
    let t1 = b.us();
    b.complete(30_000);
    assert!((20_000..20_010).contains(&(b.us() - t1)), "K for 20 ms (TDRSMDN)");
    b.advance_us(130);
    assert_ne!(b.rd(reg::DSTS) >> 8, f, "SOFs again");
    // remote wakeup while suspended shows on the port
    b.submit(Request::Suspend);
    b.complete(10);
    b.wr(reg::DCTL, dctl::RWUSIG);
    assert!(b.link().port().remote_wakeup);
}

#[test]
fn soft_disconnect_and_vbus_loss() {
    let mut b = Bench::new();
    b.enumerate();
    b.open_bulk1();
    b.submit(Request::BulkIn { ep: 1, len: 512, mps: 512 });
    b.advance_us(300);
    b.wr(reg::DCTL, dctl::SDIS);
    let c = b.complete(10);
    assert_eq!(c.outcome, Outcome::Disconnected, "the port sees the pull-up go");
    let p = b.link().port();
    assert!(!p.connected && !p.enabled);
    b.submit(Request::Reset);
    assert_eq!(b.complete(10).outcome, Outcome::Disconnected);
    b.wr(reg::DCTL, 0);
    assert!(b.link().port().connected, "connected again");
    b.submit(Request::Detach);
    b.complete(10);
    assert_ne!(b.rd(reg::GOTGINT) & GOTGINT_SEDET, 0, "session end");
    assert_ne!(b.rd(reg::GINTSTS) & gint::OTGINT, 0);
    assert_eq!(b.rd(reg::GOTGCTL) & gotgctl::BSESVLD, 0);
    assert!(b.d.irq(), "OTGINT unmasked: TinyUSB reports the unplug");
    b.wr(reg::GOTGINT, GOTGINT_SEDET);
    assert_eq!(b.rd(reg::GINTSTS) & gint::OTGINT, 0);
}

#[test]
fn a_tx_fifo_smaller_than_the_packet_naks() {
    let mut b = Bench::new();
    b.enumerate();
    b.open_bulk1();
    b.wr(reg::DIEPTXF1, 16 << 16 | 848);
    b.arm(false, 1, BUF, 512);
    assert_eq!(b.d.stats.fifo_errors, 1);
    assert_eq!(UsbFunction::token_in(&mut b.d, &mut b.mem, 1, 512), InReply::Nak);
    assert_eq!(b.rd(in_reg(1, reg::DTXFSTS)), 16);
}

/// The HS core has 16 OUT endpoints but 8 IN (OTG20_NUM_IN_EPS) and DIEPTXF1-7: IN endpoint 8
/// and DIEPTXF8 read 0 and drop writes, OUT endpoint 8 does not.
#[test]
fn in_endpoints_past_the_eighth_are_absent() {
    let mut b = Bench::new();
    b.enumerate();
    for (off, v) in [(in_reg(7, reg::EPDMA), 0x1234), (in_reg(8, reg::EPDMA), 0x1234), (out_reg(8, reg::EPDMA), 0x1234), (reg::DIEPTXF1 + 4 * 6, 64 << 16 | 900), (reg::DIEPTXF1 + 4 * 7, 64 << 16 | 900)] { b.wr(off, v); }
    assert_eq!((b.rd(in_reg(7, reg::EPDMA)), b.rd(in_reg(8, reg::EPDMA)), b.rd(out_reg(8, reg::EPDMA))), (0x1234, 0, 0x1234));
    assert_eq!((b.rd(reg::DIEPTXF1 + 4 * 6), b.rd(reg::DIEPTXF1 + 4 * 7)), (64 << 16 | 900, 0), "DIEPTXF7, DIEPTXF8");
    assert_eq!(UsbFunction::token_in(&mut b.d, &mut b.mem, 8, 512), InReply::Nak);
}

#[test]
fn dma_fault_is_an_ahb_error() {
    let mut b = Bench::new();
    b.enumerate();
    b.open_bulk1();
    b.arm(false, 1, 0x1000, 64);
    assert_eq!(UsbFunction::token_in(&mut b.d, &mut b.mem, 1, 512), InReply::Nak);
    assert_ne!(b.rd(in_reg(1, reg::EPINT)) & epint::AHBERR, 0);
    assert_eq!(b.d.stats.dma_faults, 1);
}

#[test]
fn a_rate_capped_host_spreads_packets_over_microframes() {
    let mut b = Bench::new();
    b.link().timing = UsbTiming::default().with_rate(8_192_000);
    b.enumerate();
    b.open_bulk1();
    b.arm(true, 1, BUF, 8192);
    let t0 = b.us();
    b.submit(Request::BulkOut { ep: 1, data: vec![3; 8192], mps: 512, zlp: false });
    b.complete(10_000);
    let took = b.us() - t0;
    assert!((875..=1000).contains(&took), "two 512-byte packets a microframe: 16 packets in 8 microframes, took {took} us");
    let mut fast = Bench::new();
    fast.enumerate();
    fast.open_bulk1();
    fast.arm(true, 1, BUF, 8192);
    let t0 = fast.us();
    fast.submit(Request::BulkOut { ep: 1, data: vec![3; 8192], mps: 512, zlp: false });
    fast.complete(10_000);
    let took = fast.us() - t0;
    assert!((140..=260).contains(&took), "line rate: 13 packets in the first microframe, 3 in the next, took {took} us");
}

/// A control write's status stage is a DATA1 zero-length IN whatever the data stage's packets
/// left the toggle at (USB 2.0 §8.5.3): one packet and two.
#[test]
fn control_writes_of_one_and_two_packets_end_in_a_data1_status() {
    let mut b = Bench::new();
    b.enumerate();
    for len in [7usize, 70] {
        let data: Vec<u8> = (0..len as u8).map(|i| i ^ 0x5a).collect();
        let l = (len as u16).to_le_bytes();
        b.submit(Request::Control { setup: [0x21, 0x09, 0, 2, 0, 0, l[0], l[1]], data: data.clone(), mps: 64 });
        assert_eq!(b.serve_control_out(len), data, "the data stage landed by DMA");
        let c = b.complete(2_000);
        assert_eq!(c.outcome, Outcome::Done(vec![]), "{len} bytes");
        assert!(c.naks < 8, "{len} bytes: {} NAKs", c.naks);
    }
    assert_eq!(b.link().stats.toggle_errors, 0);
}

/// EPDIS completes only once the endpoint NAKs: an IN endpoint after SNAK (INEPNE), an OUT
/// endpoint under the global OUT NAK (BOUTNAKEFF); until then it stays set and the endpoint
/// enabled.
#[test]
fn an_endpoint_disable_waits_for_its_nak() {
    let mut b = Bench::new();
    b.enumerate();
    b.open_bulk1();
    b.arm(false, 1, BUF, 512);
    let c = b.rd(in_reg(1, reg::EPCTL));
    b.wr(in_reg(1, reg::EPCTL), c | epctl::EPDIS);
    assert_eq!(b.rd(in_reg(1, reg::EPCTL)) & (epctl::EPENA | epctl::EPDIS), epctl::EPENA | epctl::EPDIS, "not NAKing: pending");
    assert_eq!(b.rd(in_reg(1, reg::EPINT)) & epint::EPDISD, 0);
    let c = b.rd(in_reg(1, reg::EPCTL));
    b.wr(in_reg(1, reg::EPCTL), c | epctl::SNAK);
    assert_eq!(b.rd(in_reg(1, reg::EPCTL)) & (epctl::EPENA | epctl::EPDIS), 0, "SNAK lets it complete");
    assert_ne!(b.rd(in_reg(1, reg::EPINT)) & epint::EPDISD, 0);
    b.arm(true, 1, BUF, 512);
    let c = b.rd(out_reg(1, reg::EPCTL));
    b.wr(out_reg(1, reg::EPCTL), c | epctl::SNAK | epctl::EPDIS);
    assert_ne!(b.rd(out_reg(1, reg::EPCTL)) & epctl::EPDIS, 0, "an OUT endpoint needs the global OUT NAK");
    b.wr(reg::DCTL, dctl::SGONAK);
    assert_eq!(b.rd(out_reg(1, reg::EPCTL)) & (epctl::EPENA | epctl::EPDIS), 0);
    assert_ne!(b.rd(out_reg(1, reg::EPINT)) & epint::EPDISD, 0);
}

/// The block's reset line: asserting it resets the registers, writes are ignored while it is
/// held, and releasing it leaves the core at its reset values.
#[test]
fn the_reset_line_holds_the_core() {
    let mut b = Bench::new();
    b.dcd_init();
    assert_ne!(b.rd(reg::GAHBCFG), 0);
    b.d.set_reset(true);
    assert_eq!(b.rd(reg::GAHBCFG), 0);
    b.wr(reg::GAHBCFG, GAHBCFG_GINT);
    assert_eq!(b.rd(reg::GAHBCFG), 0, "ignored while held");
    b.d.set_reset(true);
    b.d.set_reset(false);
    b.wr(reg::GAHBCFG, GAHBCFG_GINT);
    assert_eq!(b.rd(reg::GAHBCFG), GAHBCFG_GINT);
}

/// A VBUS loss injected at a set time ends the transfer in flight and is a session end for the
/// core, whatever the host was doing.
#[test]
fn an_injected_vbus_loss_ends_a_transfer_in_flight() {
    let mut b = Bench::new();
    b.enumerate();
    b.open_bulk1();
    b.submit(Request::BulkIn { ep: 1, len: 512, mps: 512 });
    let now = b.d.now;
    let at = b.link().ticks_to_ns(now) + 300_000;
    b.link().inject(at, LinkFault::VbusOff);
    let c = b.complete(1000);
    assert_eq!(c.outcome, Outcome::Disconnected);
    let now = b.d.now;
    assert!(b.link().ticks_to_ns(now) >= at);
    let p = b.link().port();
    assert!(!p.power && !p.connected);
    assert_ne!(b.rd(reg::GOTGINT) & GOTGINT_SEDET, 0, "session end");
    assert_eq!(b.rd(reg::GOTGCTL) & gotgctl::BSESVLD, 0);
}

/// TinyUSB slave mode end to end on the S3 FS core: core init with DMAEN clear, FIFO sizing,
/// bus reset, a control read answered through DFIFO0, SET_CONFIGURATION, then CDC bulk echo
/// OUT->IN through the shared RxFIFO and EP1's TX FIFO.
#[test]
fn slave_enumeration_control_read_and_cdc_echo() {
    let mut b = Bench::slave_fs();
    let c = b.slave_enumerate();
    assert_eq!(c.outcome, Outcome::Done(vec![Speed::Full as u8]));
    assert_eq!(b.rd(reg::DSTS) >> 1 & 3, 3, "full speed on the dedicated FS PHY");
    let mut desc = [0u8; 18];
    desc[0] = 18; desc[1] = 1; desc[4] = 0xef; desc[7] = 64;
    desc[8..10].copy_from_slice(&0x303a_u16.to_le_bytes());
    desc[10..12].copy_from_slice(&0x4002_u16.to_le_bytes());
    b.submit(Request::Control { setup: get_descriptor(1, 64), data: vec![], mps: 64 });
    assert!(b.slave_until(2_000, 0, 64, |b| b.slave_ready.is_some()), "SETUP_DONE popped off the RxFIFO");
    assert_eq!(b.slave_ready.take().unwrap(), get_descriptor(1, 64));
    assert_eq!(b.rd(out_reg(0, reg::EPTSIZ)) >> STUPCNT_SHIFT & 3, 3, "the driver re-armed STUPCNT");
    b.slave_schedule_in(0, &desc, 64);
    // usbd's status stage: arm EP0 OUT for the zero-length OUT
    b.wr(out_reg(0, reg::EPTSIZ), 1 << PKTCNT_SHIFT);
    let c0 = b.rd(out_reg(0, reg::EPCTL));
    b.wr(out_reg(0, reg::EPCTL), c0 | epctl::EPENA | epctl::CNAK);
    assert_eq!(b.complete(2_000).outcome, Outcome::Done(desc.to_vec()));
    b.slave_pump_rx();
    // SET_CONFIGURATION(1): no data stage, status is a ZLP IN off DFIFO0
    b.submit(Request::Control { setup: [0, 9, 1, 0, 0, 0, 0, 0], data: vec![], mps: 64 });
    assert!(b.slave_until(2_000, 0, 64, |b| b.slave_ready.is_some()));
    assert_eq!(b.slave_ready.take().unwrap(), [0, 9, 1, 0, 0, 0, 0, 0]);
    b.slave_schedule_in(0, &[], 64);
    assert_eq!(b.complete(2_000).outcome, Outcome::Done(vec![]));
    b.slave_cdc_eps();
    // CDC echo: host bulk OUT lands in the RxFIFO, the driver reads it off DFIFO0 and pushes
    // the echo into EP1's TX FIFO through DFIFO[1]
    b.wr(out_reg(1, reg::EPTSIZ), 64 | 1 << PKTCNT_SHIFT);
    let c1 = b.rd(out_reg(1, reg::EPCTL));
    b.wr(out_reg(1, reg::EPCTL), c1 | epctl::EPENA | epctl::CNAK);
    b.submit(Request::BulkOut { ep: 1, data: b"hello-cdc".to_vec(), mps: 64, zlp: false });
    assert!(b.slave_until(2_000, 1, 64, |b| b.slave_out_done.iter().any(|(e, d)| *e == 1 && d == b"hello-cdc")), "RX_DATA+RX_COMPLETE off the RxFIFO");
    assert_eq!(b.complete(100).outcome, Outcome::Done(vec![]));
    let echo = b.slave_out_done.pop().unwrap().1;
    b.slave_schedule_in(1, &echo, 64);
    b.submit(Request::BulkIn { ep: 1, len: 64, mps: 64 });
    assert_eq!(b.complete(2_000).outcome, Outcome::Done(b"hello-cdc".to_vec()));
    assert_eq!(b.d.stats.setups, 2);
}

/// A bulk IN transfer larger than EP1's 64-byte TX FIFO: the driver writes one packet, DIEPEMPMSK
/// arms TXFE, and each drained packet refills the next through DFIFO[1].
#[test]
fn slave_bulk_in_refills_via_txfe() {
    let mut b = Bench::slave_fs();
    b.slave_enumerate();
    b.slave_cdc_eps();
    let data: Vec<u8> = (0..200u32).map(|i| (i * 7) as u8).collect();
    b.slave_schedule_in(1, &data, 64);
    assert_eq!(b.rd(in_reg(1, reg::DTXFSTS)), 0, "one 64-byte packet fills the 16-word FIFO");
    assert_ne!(b.rd(reg::DIEPEMPMSK) & 2, 0);
    b.submit(Request::BulkIn { ep: 1, len: 200, mps: 64 });
    let mut got = None;
    assert!(b.slave_until(10_000, 1, 64, |b| { got = b.link().take_completion(); got.is_some() }), "TXFE refills drove the transfer");
    assert_eq!(got.unwrap().outcome, Outcome::Done(data));
}

/// GRXSTSR peeks without popping; GRXSTSP pops; DFIFO0 then yields the packet's words and 0s.
#[test]
fn slave_rx_status_peek_and_dfifo_drain() {
    let mut b = Bench::slave_fs();
    b.slave_enumerate();
    b.slave_cdc_eps();
    b.wr(out_reg(1, reg::EPTSIZ), 64 | 1 << PKTCNT_SHIFT);
    let c1 = b.rd(out_reg(1, reg::EPCTL));
    b.wr(out_reg(1, reg::EPCTL), c1 | epctl::EPENA | epctl::CNAK);
    b.submit(Request::BulkOut { ep: 1, data: b"abcd1234".to_vec(), mps: 64, zlp: false });
    assert!(b.until(1_000, |b| b.rd(reg::GINTSTS) & gint::RXFLVL != 0), "RXFLVL raised");
    assert!(b.d.irq(), "RXFLVL unmasked in GINTMSK");
    let peek = b.rd(reg::GRXSTSR);
    assert_eq!(peek, b.rd(reg::GRXSTSR), "peek does not pop");
    assert_eq!((peek & 15, peek >> 4 & 0x7ff, peek >> 17 & 15), (1, 8, rxsts::RX_DATA));
    assert_eq!(b.rd(reg::GRXSTSP), peek, "pop returns the same word");
    assert_eq!(b.dfifo_rd().to_le_bytes(), *b"abcd");
    assert_eq!(b.dfifo_rd().to_le_bytes(), *b"1234");
    assert_eq!(b.dfifo_rd(), 0, "drained FIFO reads 0");
    assert_ne!(b.rd(reg::GINTSTS) & gint::RXFLVL, 0, "RX_COMPLETE still queued");
    let done = b.rd(reg::GRXSTSP);
    assert_eq!(done >> 17 & 15, rxsts::RX_COMPLETE);
    assert_eq!(b.rd(reg::GINTSTS) & gint::RXFLVL, 0);
}

// ---- host mode (FHMOD): port bring-up and channel 0, as IDF's usb_dwc_ll sequences them
// (force host mode, unmask PRTINT/HCHINT, power on, reset, enable) on the S3 FS core.
impl Bench {
    fn host_init(&mut self) {
        self.wr(reg::GUSBCFG, gusbcfg::FHMOD | gusbcfg::PHYSEL | 5 << 10);
        self.wr(reg::GAHBCFG, GAHBCFG_GINT);
        self.wr(reg::GINTMSK, gint::PRTINT | gint::HCHINT);
    }
    /// A full-width reset cycle ending in an enabled full-speed port.
    fn host_enabled(&mut self) {
        self.wr(reg::HPRT, hprt::PWR | hprt::RST);
        self.advance_us(50_000);
        self.wr(reg::HPRT, hprt::PWR);
        assert_ne!(self.rd(reg::HPRT) & hprt::ENA, 0, "port enabled after the reset width");
    }
}

#[test]
fn host_port_power_connect_reset_pulse_and_enable_done() {
    let mut b = Bench::slave_fs();
    b.d.set_host_device(Some(Speed::Full));
    b.host_init();
    b.wr(reg::HCFG, hcfg::FSLS_SUPP_ONLY | 1);
    assert_eq!(b.rd(reg::HCFG) & hcfg::FSLS_SUPP_ONLY, hcfg::FSLS_SUPP_ONLY, "HCFG clock/supp storage");
    b.wr(reg::HFIR, 48_000);
    assert_eq!(b.rd(reg::HFIR) & HFIR_FRINT, 48_000, "HFIR frame interval (FS: 48000 PHY clocks)");
    b.advance_us(10);
    assert_eq!(b.rd(reg::HPRT) & hprt::CONNSTS, 0, "no VBUS yet: no connect even with a device plugged in");
    b.wr(reg::HPRT, hprt::PWR);
    b.advance_us(1);
    let p = b.rd(reg::HPRT);
    assert_ne!(p & hprt::CONNSTS, 0, "power on with a device present connects");
    assert_ne!(p & hprt::CONNDET, 0);
    assert_ne!(p & hprt::PWR, 0);
    assert_ne!(b.rd(reg::GINTSTS) & gint::PRTINT, 0, "HPRT interrupt bits OR into GINTSTS.PRTINT");
    assert_ne!(b.rd(reg::GINTSTS) & gint::CURMOD, 0, "CURMOD reads host under FHMOD");
    assert!(b.d.irq(), "PRTINT unmasked and GINT on");
    // ack the ll way: write the read value back and the W1C bit clears (usb_dwc_ll.h:657-671)
    b.wr(reg::HPRT, p);
    assert_eq!(b.rd(reg::HPRT) & hprt::CONNDET, 0);
    assert_eq!(b.rd(reg::GINTSTS) & gint::PRTINT, 0);
    // reset asserted: held for at least the 50 ms bus-reset width, by ticks
    b.wr(reg::HPRT, hprt::PWR | hprt::RST);
    b.advance_us(49_999);
    b.advance(HZ / 1_000_000 - 1);
    assert_ne!(b.rd(reg::HPRT) & hprt::RST, 0, "reset still asserted one tick before the width");
    assert_eq!(b.rd(reg::HPRT) & hprt::ENA, 0);
    b.wr(reg::HPRT, hprt::PWR);
    assert_ne!(b.rd(reg::HPRT) & hprt::RST, 0, "an early deassert is held to the width");
    b.advance(1);
    let p = b.rd(reg::HPRT);
    assert_eq!(p & hprt::RST, 0, "reset completes at the width");
    assert_ne!(p & hprt::ENA, 0, "enable done");
    assert_ne!(p & hprt::ENCHNG, 0);
    assert_eq!(p >> hprt::SPD_SHIFT & 3, 1, "PrtSpd full speed (usb_dwc_speed_t)");
    assert_ne!(b.rd(reg::GINTSTS) & gint::PRTINT, 0);
    assert!(b.d.irq());
    // HFNUM runs 1 ms frames from the enable; ack ENCHNG without ENA (writing ENA back disables
    // the port — the ll masks it out for exactly this, usb_dwc_ll.h:664)
    b.wr(reg::HPRT, p & !hprt::ENA);
    b.advance_us(2_500);
    assert_eq!(b.rd(reg::HFNUM) & 0xffff, 2);
}

#[test]
fn host_channel0_fields_halt_and_no_fake_completion() {
    let mut b = Bench::slave_fs();
    b.d.set_host_device(Some(Speed::Full));
    b.host_init();
    b.host_enabled();
    let p = b.rd(reg::HPRT);
    b.wr(reg::HPRT, p & !hprt::ENA); // ack CONNDET/ENCHNG (ll intr_read_and_clear, ENA masked out)
    assert_eq!(b.rd(reg::GINTSTS) & gint::PRTINT, 0);
    // HCCHAR0 field pack/unpack: MPSiz 64, EPNum 1, control EPType 0, DevAddr 7
    let chr = 64 | 1 << hcchar::EPNUM_SHIFT | 7 << hcchar::DEVADDR_SHIFT;
    b.wr(reg::HCCHAR0, chr);
    assert_eq!(b.rd(reg::HCCHAR0), chr);
    b.wr(reg::HCCHAR0, chr | hcchar::EPDIR | hcchar::LSPDEV);
    assert_eq!(b.rd(reg::HCCHAR0) & (hcchar::EPDIR | hcchar::LSPDEV), hcchar::EPDIR | hcchar::LSPDEV, "direction/LS stored fields");
    b.wr(reg::HCCHAR0, chr);
    assert_eq!(b.rd(reg::HCCHAR0) & hcchar::EPDIR, 0);
    // HCTSIZ0 pack, then guest overflow clamped to the S3 counter widths (16-bit XferSize, 7-bit PktCnt)
    b.wr(reg::HCTSIZ0, 0x1234 | 3 << PKTCNT_SHIFT | 2 << HCTSIZ_PID_SHIFT);
    assert_eq!(b.rd(reg::HCTSIZ0), 0x1234 | 3 << PKTCNT_SHIFT | 2 << HCTSIZ_PID_SHIFT);
    b.wr(reg::HCTSIZ0, 0x1_ffff | 0x3ff << PKTCNT_SHIFT);
    assert_eq!(b.rd(reg::HCTSIZ0), 0xffff | 0x7f << PKTCNT_SHIFT, "masked to the instance widths, never panicking");
    // enable: with the scheduler deferred, nothing completes and nothing is faked
    b.wr(reg::HCINTMSK0, hcint::XFERCOMPL | hcint::CHHLTD | hcint::XACTERR);
    b.wr(reg::HAINTMSK, 1);
    let c = b.rd(reg::HCCHAR0);
    b.wr(reg::HCCHAR0, c | hcchar::CHENA);
    assert_ne!(b.rd(reg::HCCHAR0) & hcchar::CHENA, 0);
    b.advance_us(2_000);
    assert_eq!(b.rd(reg::HCINT0) & hcint::XFERCOMPL, 0, "deferred scheduler: no completion to a device it cannot drive");
    assert_ne!(b.rd(reg::HCCHAR0) & hcchar::CHENA, 0, "still enabled: nothing ran, nothing halted it");
    // halt: the ChDis strobe clears ChEna in the same write and raises CHHLTD through HAINT
    let c = b.rd(reg::HCCHAR0);
    b.wr(reg::HCCHAR0, c | hcchar::CHDIS);
    assert_eq!(b.rd(reg::HCCHAR0) & hcchar::CHENA, 0, "channel halt clears enable");
    assert_eq!(b.rd(reg::HAINT), 1);
    assert_ne!(b.rd(reg::HCINT0) & hcint::CHHLTD, 0);
    assert_ne!(b.rd(reg::GINTSTS) & gint::HCHINT, 0, "HAINT & HAINTMSK reach GINTSTS.HCHINT");
    assert!(b.d.irq());
    // HCINT acknowledges by write-1
    b.wr(reg::HCINT0, hcint::CHHLTD);
    assert_eq!(b.rd(reg::HCINT0) & hcint::CHHLTD, 0);
    assert_eq!(b.rd(reg::GINTSTS) & (gint::HCHINT | gint::PRTINT), 0);
}

#[test]
fn host_port_without_a_device_never_enables_and_disconnect_halts_channel0() {
    let mut b = Bench::slave_fs();
    b.host_init();
    b.wr(reg::HPRT, hprt::PWR);
    b.advance_us(1_000);
    assert_eq!(b.rd(reg::HPRT) & (hprt::CONNSTS | hprt::CONNDET), 0, "nothing plugged in: no connect");
    b.wr(reg::HPRT, hprt::PWR | hprt::RST);
    b.advance_us(50_000);
    b.wr(reg::HPRT, hprt::PWR);
    assert_eq!(b.rd(reg::HPRT) & hprt::ENA, 0, "reset with no device: port stays disabled, firmware times out");
    b.d.set_host_device(Some(Speed::Full));
    assert_ne!(b.rd(reg::HPRT) & hprt::CONNSTS, 0, "plugging in under power connects at once");
    b.host_enabled();
    b.wr(reg::HCCHAR0, 64 | hcchar::CHENA);
    b.d.set_host_device(None);
    let p = b.rd(reg::HPRT);
    assert_eq!(p & hprt::CONNSTS, 0);
    assert_eq!(p & hprt::ENA, 0);
    assert_ne!(b.rd(reg::GINTSTS) & gint::DISCONNINT, 0, "disconnect latched in GINTSTS");
    assert_eq!(b.rd(reg::HCCHAR0) & hcchar::CHENA, 0, "a vanished device halts channel 0");
    assert_eq!(b.rd(reg::HCINT0) & (hcint::CHHLTD | hcint::XACTERR), hcint::CHHLTD | hcint::XACTERR);
}

#[test]
fn host_suspend_resume_width_and_fhmod_yields_the_pullup() {
    let mut b = Bench::slave_fs();
    b.d.set_host_device(Some(Speed::Full));
    b.host_init();
    b.host_enabled();
    b.wr(reg::HPRT, hprt::PWR | hprt::SUSP);
    let p = b.rd(reg::HPRT);
    assert_ne!(p & hprt::SUSP, 0);
    assert_eq!(p >> hprt::LNSTS_SHIFT & 3, hprt::LNSTS_SE0, "suspended port reads SE0");
    b.wr(reg::HPRT, hprt::PWR | hprt::RES);
    assert_eq!(b.rd(reg::HPRT) & hprt::SUSP, 0, "resume drops suspend");
    assert_ne!(b.rd(reg::HPRT) & hprt::RES, 0);
    b.advance_us(19_999);
    assert_ne!(b.rd(reg::HPRT) & hprt::RES, 0, "resume signal still driven before TDRSMDN");
    b.advance_us(1);
    assert_eq!(b.rd(reg::HPRT) & hprt::RES, 0, "PrtRes self-clears at 20 ms");
    assert_ne!(b.rd(reg::HPRT) & hprt::ENA, 0, "port still enabled after resume");
    // FHMOD hands the PHY to the host port: a device-mode pull-up disappears with it
    let mut d = Bench::slave_fs();
    d.submit(Request::Attach);
    d.complete(10);
    d.wr(reg::DCTL, 0);
    assert!(d.link().port().connected, "device pull-up with SDIS clear");
    d.wr(reg::GUSBCFG, gusbcfg::FHMOD);
    assert!(!d.d.pullup(), "FHMOD yields the pull-up to the host port");
    assert!(!d.link().port().connected);
    assert_ne!(d.rd(reg::GINTSTS) & gint::CURMOD, 0);
}

// ---- host scheduler: a mock downstream device function on the UsbHostPeer slot, driven by
// channel-0 activations programmed as usb_dwc_ll sequences them (HCCHAR/HCTSIZ/HCDMA, then
// ChEna; usb_dwc_ll.h:678-691,782-789) in DMA mode on the S3 FS core.
struct PeerState {
    tokens: Vec<(Pid, u8, u8, Vec<u8>)>, out_data: Vec<u8>, in_payload: Vec<u8>, in_pos: usize,
    naks_before_ack: u32, nak_outs: u32, stall_in: bool, silent: bool, split_complete_naks: u32,
    ping_naks: u32, data_nyet_once: bool,
}
type PeerHandle = std::rc::Rc<std::cell::RefCell<PeerState>>;
struct MockPeer(PeerHandle);
impl UsbHostPeer for MockPeer {
    fn token(&mut self, pid: Pid, addr: u8, ep: u8, data: &mut [u8]) -> (HostStatus, usize) {
        let mut st = self.0.borrow_mut();
        st.tokens.push((pid, addr, ep, data.to_vec()));
        if st.silent { return (HostStatus::None, 0); }
        match pid {
            Pid::Ping => {
                if st.ping_naks > 0 { st.ping_naks -= 1; (HostStatus::Nak, 0) } else { (HostStatus::Ack, 0) }
            }
            Pid::SplitStart { .. } => (HostStatus::Ack, 0),
            Pid::SplitComplete { .. } => {
                if st.split_complete_naks > 0 { st.split_complete_naks -= 1; (HostStatus::Nak, 0) } else { (HostStatus::Ack, 0) }
            }
            Pid::Setup => (HostStatus::Ack, data.len()),
            Pid::Out(_) => {
                if st.nak_outs > 0 { st.nak_outs -= 1; return (HostStatus::Nak, 0); }
                st.out_data.extend(data.iter().copied());
                if st.data_nyet_once { st.data_nyet_once = false; return (HostStatus::Nyet, data.len()); }
                (HostStatus::Ack, data.len())
            }
            Pid::In(_) => {
                if st.stall_in { return (HostStatus::Stall, 0); }
                if st.naks_before_ack > 0 { st.naks_before_ack -= 1; return (HostStatus::Nak, 0); }
                let n = (st.in_payload.len() - st.in_pos).min(data.len());
                data[..n].copy_from_slice(&st.in_payload[st.in_pos..st.in_pos + n]);
                st.in_pos += n;
                (HostStatus::Ack, n)
            }
        }
    }
}
fn peer_with(payload: &[u8]) -> PeerHandle {
    std::rc::Rc::new(std::cell::RefCell::new(PeerState { tokens: Vec::new(), out_data: Vec::new(),
        in_payload: payload.to_vec(), in_pos: 0, naks_before_ack: 0, nak_outs: 0, stall_in: false, silent: false, split_complete_naks: 0,
        ping_naks: 0, data_nyet_once: false }))
}
impl Bench {
    /// S3 FS core, host DMA mode, the mock peer plugged in, port reset to enabled.
    fn host_peer_bench(peer: PeerHandle) -> Self {
        let mut b = Bench::slave_fs();
        b.d.set_host_peer(Box::new(MockPeer(peer)), Speed::Full);
        b.host_init();
        dma_on(&mut b);
        b.host_enabled();
        b
    }
    /// Program channel 0 (buffer at BUF) and enable it.
    fn host_program(&mut self, chr: u32, tsiz: u32) {
        self.wr(reg::HCDMA0, BUF);
        self.wr(reg::HCTSIZ0, tsiz);
        self.wr(reg::HCINTMSK0, hcint::W1C);
        self.wr(reg::HAINTMSK, 1);
        self.wr(reg::HCCHAR0, chr | hcchar::CHENA);
    }
}
fn dma_on(b: &mut Bench) { b.wr(reg::GAHBCFG, GAHBCFG_GINT | GAHBCFG_DMAEN); }
fn token_kinds(st: &PeerHandle) -> Vec<(Pid, u8, u8)> { st.borrow().tokens.iter().map(|(p, a, e, _)| (*p, *a, *e)).collect() }
fn desc18() -> [u8; 18] { [18, 1, 0x00, 0x02, 0, 0, 0, 64, 0x34, 0x12, 0x78, 0x56, 0x00, 0x01, 1, 2, 3, 0] }
/// GET_DESCRIPTOR(device) setup packet asking for the 18-byte descriptor.
fn setup_get_desc() -> [u8; 8] { [0x80, 6, 0x00, 0x01, 0x00, 0x00, 18, 0] }

#[test]
fn host_control_read_setup_data1_in_status_out_completes() {
    let st = peer_with(&desc18());
    let mut b = Bench::host_peer_bench(std::rc::Rc::clone(&st));
    let setup = setup_get_desc();
    b.mem.write(BUF, &setup).unwrap();
    // control EP0 at addr 5, SETUP pid, 26 bytes / 3 packets over MPS 64
    b.host_program(64 | 5 << hcchar::DEVADDR_SHIFT, 26 | 3 << PKTCNT_SHIFT | 3 << HCTSIZ_PID_SHIFT);
    assert!(b.until(20_000, |b| b.rd(reg::HCINT0) & hcint::XFERCOMPL != 0), "XFERCOMPL, HCINT={:#x}", b.rd(reg::HCINT0));
    assert_ne!(b.rd(reg::HCINT0) & hcint::CHHLTD, 0, "channel halted at completion");
    assert_eq!(b.rd(reg::HCCHAR0) & hcchar::CHENA, 0, "ChEna clears at transfer end");
    let tsiz = b.rd(reg::HCTSIZ0);
    assert_eq!(tsiz & 0xffff, 0, "XferSize decremented to 0");
    assert_eq!(tsiz >> PKTCNT_SHIFT & 0x7f, 0, "PktCnt decremented to 0");
    let mut got = [0u8; 18];
    b.mem.read(BUF + 8, &mut got).unwrap();
    assert_eq!(got, desc18(), "device descriptor landed after the setup packet in the DMA buffer");
    let toks = st.borrow().tokens.clone();
    assert_eq!(token_kinds(&st), vec![(Pid::Setup, 5, 0), (Pid::In(true), 5, 0), (Pid::Out(true), 5, 0)],
        "SETUP -> DATA1 IN -> DATA1 OUT status");
    assert_eq!(toks[0].3, setup, "peer saw the setup packet from the DMA buffer");
    assert_eq!(toks[2].3.len(), 0, "status OUT is zero-length");
}

#[test]
fn host_control_write_out_lands_at_peer() {
    let st = peer_with(&[]);
    let mut b = Bench::host_peer_bench(std::rc::Rc::clone(&st));
    // SET_CONFIGURATION-style setup (OUT, wLength 4) plus the 4 data bytes behind it
    let mut buf = [0u8; 12];
    buf[..8].copy_from_slice(&[0x00, 9, 1, 0, 0, 0, 4, 0]);
    buf[8..].copy_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
    b.mem.write(BUF, &buf).unwrap();
    b.host_program(64 | 5 << hcchar::DEVADDR_SHIFT, 12 | 3 << PKTCNT_SHIFT | 3 << HCTSIZ_PID_SHIFT);
    assert!(b.until(20_000, |b| b.rd(reg::HCINT0) & hcint::XFERCOMPL != 0), "XFERCOMPL, HCINT={:#x}", b.rd(reg::HCINT0));
    assert_eq!(st.borrow().out_data, vec![0xde, 0xad, 0xbe, 0xef], "control OUT data drained to the peer");
    assert_eq!(token_kinds(&st), vec![(Pid::Setup, 5, 0), (Pid::Out(true), 5, 0), (Pid::In(true), 5, 0)],
        "SETUP -> DATA1 OUT -> DATA1 IN status");
    let mut got = [0u8; 12];
    b.mem.read(BUF, &mut got).unwrap();
    assert_eq!(got, buf, "OUT source buffer untouched");
}

#[test]
fn host_stall_halts_channel_with_stall_chhltd() {
    let st = peer_with(&desc18());
    st.borrow_mut().stall_in = true;
    let mut b = Bench::host_peer_bench(st.clone());
    b.mem.write(BUF, &setup_get_desc()).unwrap();
    b.host_program(64 | 5 << hcchar::DEVADDR_SHIFT, 26 | 3 << PKTCNT_SHIFT | 3 << HCTSIZ_PID_SHIFT);
    assert!(b.until(20_000, |b| b.rd(reg::HCINT0) & hcint::STALL != 0), "STALL, HCINT={:#x}", b.rd(reg::HCINT0));
    let hcint = b.rd(reg::HCINT0);
    assert_eq!(hcint & (hcint::STALL | hcint::CHHLTD), hcint::STALL | hcint::CHHLTD);
    assert_eq!(hcint & hcint::XFERCOMPL, 0, "a stalled transfer never completes");
    assert_eq!(b.rd(reg::HCCHAR0) & hcchar::CHENA, 0);
    let n = st.borrow().tokens.len();
    b.advance_us(5_000);
    assert_eq!(st.borrow().tokens.len(), n, "no further tokens after the stall halt");
}

#[test]
fn host_no_answer_peer_and_no_peer_bounded_retries_xacterr() {
    // a plugged-in peer that never answers (None to every token): initial try + 3 retries
    let st = peer_with(&desc18());
    st.borrow_mut().silent = true;
    let mut b = Bench::host_peer_bench(st.clone());
    b.mem.write(BUF, &setup_get_desc()).unwrap();
    b.host_program(64 | 5 << hcchar::DEVADDR_SHIFT, 26 | 3 << PKTCNT_SHIFT | 3 << HCTSIZ_PID_SHIFT);
    assert!(b.until(30_000, |b| b.rd(reg::HCINT0) & hcint::XACTERR != 0), "XACTERR, HCINT={:#x}", b.rd(reg::HCINT0));
    let hcint = b.rd(reg::HCINT0);
    assert_eq!(hcint & (hcint::XACTERR | hcint::CHHLTD), hcint::XACTERR | hcint::CHHLTD);
    assert_eq!(hcint & hcint::XFERCOMPL, 0, "never faked a completion");
    assert_eq!(b.rd(reg::HCCHAR0) & hcchar::CHENA, 0);
    assert_eq!(token_kinds(&st), vec![(Pid::Setup, 5, 0); 4], "SETUP tried once plus three bounded retries");
    // no peer installed at all (speed-only slot): tokens go unanswered the same way
    let mut b = Bench::slave_fs();
    b.d.set_host_device(Some(Speed::Full));
    b.host_init();
    dma_on(&mut b);
    b.host_enabled();
    b.host_program(64 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPDIR | hcchar::EPTYPE_BULK << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT,
        18 | 1 << PKTCNT_SHIFT | 2 << HCTSIZ_PID_SHIFT);
    assert!(b.until(30_000, |b| b.rd(reg::HCINT0) & hcint::XACTERR != 0), "XACTERR with no peer, HCINT={:#x}", b.rd(reg::HCINT0));
    assert_eq!(b.rd(reg::HCINT0) & hcint::XFERCOMPL, 0);
    assert_eq!(b.rd(reg::HCCHAR0) & hcchar::CHENA, 0);
}

#[test]
fn host_nak_then_ack_succeeds_within_retries() {
    let st = peer_with(&desc18());
    st.borrow_mut().naks_before_ack = 2;
    let mut b = Bench::host_peer_bench(st.clone());
    b.mem.write(BUF, &setup_get_desc()).unwrap();
    b.host_program(64 | 5 << hcchar::DEVADDR_SHIFT, 26 | 3 << PKTCNT_SHIFT | 3 << HCTSIZ_PID_SHIFT);
    assert!(b.until(30_000, |b| b.rd(reg::HCINT0) & hcint::XFERCOMPL != 0), "XFERCOMPL after NAKs, HCINT={:#x}", b.rd(reg::HCINT0));
    assert_ne!(b.rd(reg::HCINT0) & hcint::NAK, 0, "the NAKs were reported in HCINT");
    let mut got = [0u8; 18];
    b.mem.read(BUF + 8, &mut got).unwrap();
    assert_eq!(got, desc18());
    assert_eq!(token_kinds(&st), vec![(Pid::Setup, 5, 0), (Pid::In(true), 5, 0), (Pid::In(true), 5, 0), (Pid::In(true), 5, 0), (Pid::Out(true), 5, 0)],
        "two NAKed DATA1 attempts, then ACK, toggle unflipped by NAK");
}

#[test]
fn host_bulk_in_and_out_toggle_and_drain() {
    // bulk IN: 20 bytes over MPS 8, DATA0/1/0, buffer filled from offset 0
    let payload: Vec<u8> = (0..20).collect();
    let st = peer_with(&payload);
    let mut b = Bench::host_peer_bench(st.clone());
    b.host_program(8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPDIR | hcchar::EPTYPE_BULK << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT,
        20 | 3 << PKTCNT_SHIFT);
    assert!(b.until(20_000, |b| b.rd(reg::HCINT0) & hcint::XFERCOMPL != 0), "bulk IN XFERCOMPL, HCINT={:#x}", b.rd(reg::HCINT0));
    let mut got = [0u8; 20];
    b.mem.read(BUF, &mut got).unwrap();
    assert_eq!(got.to_vec(), payload);
    assert_eq!(token_kinds(&st), vec![(Pid::In(false), 3, 1), (Pid::In(true), 3, 1), (Pid::In(false), 3, 1)]);
    assert_eq!(st.borrow().tokens.iter().map(|t| t.3.len()).collect::<Vec<_>>(), vec![8, 8, 4],
        "IN capacities are min(MPS, remaining)");
    // bulk OUT: the same 20 bytes drained to the peer
    let st = peer_with(&[]);
    let mut b = Bench::host_peer_bench(st.clone());
    b.mem.write(BUF, &payload).unwrap();
    b.host_program(8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPTYPE_BULK << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT,
        20 | 3 << PKTCNT_SHIFT);
    assert!(b.until(20_000, |b| b.rd(reg::HCINT0) & hcint::XFERCOMPL != 0), "bulk OUT XFERCOMPL, HCINT={:#x}", b.rd(reg::HCINT0));
    assert_eq!(st.borrow().out_data, payload);
    assert_eq!(token_kinds(&st), vec![(Pid::Out(false), 3, 1), (Pid::Out(true), 3, 1), (Pid::Out(false), 3, 1)]);
    assert_eq!(st.borrow().tokens.iter().map(|t| t.3.len()).collect::<Vec<_>>(), vec![8, 8, 4]);
}

// ---- channels 1-7: per-channel registers (0x500 + 0x20 n), toggle and activation, HAINT.
fn hc_reg(ch: u32, field: u32) -> u32 { reg::HC0 + ch * reg::HC_STRIDE + field }
impl Bench {
    /// Program host channel `ch` (buffer at BUF) and enable it (HCCHARn/HCTSIZn/HCDMAn).
    fn host_program_ch(&mut self, ch: u32, chr: u32, tsiz: u32) {
        self.wr(hc_reg(ch, 0x14), BUF);
        self.wr(hc_reg(ch, 0x10), tsiz);
        self.wr(hc_reg(ch, 0x0c), hcint::W1C);
        let m = self.rd(reg::HAINTMSK);
        self.wr(reg::HAINTMSK, m | 1 << ch);
        self.wr(hc_reg(ch, 0x00), chr | hcchar::CHENA);
    }
}

#[test]
fn host_bulk_in_on_channel1_and_bulk_out_on_channel7() {
    // bulk IN on channel 1: DATA0/1/0 toggles are that channel's, buffer filled at BUF
    let payload: Vec<u8> = (0..20).collect();
    let st = peer_with(&payload);
    let mut b = Bench::host_peer_bench(st.clone());
    b.host_program_ch(1, 8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPDIR | hcchar::EPTYPE_BULK << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT,
        20 | 3 << PKTCNT_SHIFT);
    assert!(b.until(20_000, |b| b.rd(hc_reg(1, 0x08)) & hcint::XFERCOMPL != 0), "ch1 XFERCOMPL, HCINT1={:#x}", b.rd(hc_reg(1, 0x08)));
    assert_eq!(b.rd(reg::HCINT0), 0, "channel 0 untouched");
    assert_eq!(b.rd(reg::HAINT), 1 << 1, "HAINT bit 1 aggregates channel 1");
    assert_eq!(b.rd(hc_reg(1, 0x00)) & hcchar::CHENA, 0, "ChEna1 cleared at completion");
    let mut got = [0u8; 20];
    b.mem.read(BUF, &mut got).unwrap();
    assert_eq!(got.to_vec(), payload);
    assert_eq!(token_kinds(&st), vec![(Pid::In(false), 3, 1), (Pid::In(true), 3, 1), (Pid::In(false), 3, 1)]);

    // bulk OUT on channel 7: independent toggle/budget, drained to the peer
    let st = peer_with(&[]);
    let mut b = Bench::host_peer_bench(st.clone());
    b.mem.write(BUF, &payload).unwrap();
    b.host_program_ch(7, 8 | 2 << hcchar::EPNUM_SHIFT | hcchar::EPTYPE_BULK << hcchar::EPTYPE_SHIFT | 4 << hcchar::DEVADDR_SHIFT,
        20 | 3 << PKTCNT_SHIFT);
    assert!(b.until(20_000, |b| b.rd(hc_reg(7, 0x08)) & hcint::XFERCOMPL != 0), "ch7 XFERCOMPL, HCINT7={:#x}", b.rd(hc_reg(7, 0x08)));
    assert_eq!(b.rd(reg::HAINT), 1 << 7);
    assert_eq!(st.borrow().out_data, payload);
    assert_eq!(token_kinds(&st), vec![(Pid::Out(false), 4, 2), (Pid::Out(true), 4, 2), (Pid::Out(false), 4, 2)]);
}

#[test]
fn host_control_read_on_channel2_and_setup_pid_rules() {
    // SETUP activation on a non-zero channel is control EP0's, with its own budget
    let st = peer_with(&desc18());
    let mut b = Bench::host_peer_bench(std::rc::Rc::clone(&st));
    let setup = setup_get_desc();
    b.mem.write(BUF, &setup).unwrap();
    b.host_program_ch(2, 64 | 5 << hcchar::DEVADDR_SHIFT, 26 | 3 << PKTCNT_SHIFT | 3 << HCTSIZ_PID_SHIFT);
    assert!(b.until(20_000, |b| b.rd(hc_reg(2, 0x08)) & hcint::XFERCOMPL != 0), "ch2 XFERCOMPL, HCINT2={:#x}", b.rd(hc_reg(2, 0x08)));
    assert_eq!(b.rd(reg::HAINT), 1 << 2);
    let mut got = [0u8; 18];
    b.mem.read(BUF + 8, &mut got).unwrap();
    assert_eq!(got, desc18());
    assert_eq!(token_kinds(&st), vec![(Pid::Setup, 5, 0), (Pid::In(true), 5, 0), (Pid::Out(true), 5, 0)]);

    // SETUP PID on a bulk endpoint: no SETUP token is issued, the channel halts XACTERR
    let st = peer_with(&[]);
    let mut b = Bench::host_peer_bench(st.clone());
    b.host_program_ch(1, 8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPTYPE_BULK << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT,
        8 | 1 << PKTCNT_SHIFT | 3 << HCTSIZ_PID_SHIFT);
    assert!(b.until(20_000, |b| b.rd(hc_reg(1, 0x08)) & hcint::XACTERR != 0), "XACTERR, HCINT1={:#x}", b.rd(hc_reg(1, 0x08)));
    assert_eq!(b.rd(hc_reg(1, 0x08)) & hcint::XFERCOMPL, 0);
    assert!(st.borrow().tokens.is_empty(), "no token issued for a SETUP PID off control EP0");
}

#[test]
fn host_channels_run_concurrently_round_robin() {
    // ch0 bulk IN (MPS 8, 16 bytes) and ch1 bulk IN (MPS 8, 16 bytes) enabled together:
    // one packet per step alternates channels; each fills its own DMA buffer.
    let st = peer_with(&(0..32u8).collect::<Vec<_>>());
    let mut b = Bench::host_peer_bench(std::rc::Rc::clone(&st));
    // program both channels' registers by hand so neither snapshot races the other's enable
    b.wr(hc_reg(0, 0x14), BUF);
    b.wr(hc_reg(0, 0x10), 16 | 2 << PKTCNT_SHIFT);
    b.wr(hc_reg(1, 0x14), BUF + 0x100);
    b.wr(hc_reg(1, 0x10), 16 | 2 << PKTCNT_SHIFT);
    for ch in [0u32, 1] { b.wr(hc_reg(ch, 0x0c), hcint::W1C); }
    b.wr(reg::HAINTMSK, 0b11);
    b.wr(hc_reg(0, 0x00), 8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPDIR | hcchar::EPTYPE_BULK << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT | hcchar::CHENA);
    b.wr(hc_reg(1, 0x00), 8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPDIR | hcchar::EPTYPE_BULK << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT | hcchar::CHENA);
    assert!(b.until(40_000, |b| b.rd(reg::HAINT) == 0b11), "both channels complete, HAINT={:#b}", b.rd(reg::HAINT));
    let mut a = [0u8; 16]; let mut c = [0u8; 16];
    b.mem.read(BUF, &mut a).unwrap();
    b.mem.read(BUF + 0x100, &mut c).unwrap();
    let toks = token_kinds(&st);
    assert_eq!(toks.len(), 4, "two packets per channel: {toks:?}");
    assert_eq!(a.to_vec(), (0..8u8).chain(16..24u8).collect::<Vec<_>>(), "ch0 took the first and third packets");
    assert_eq!(c.to_vec(), (8..16u8).chain(24..32u8).collect::<Vec<_>>(), "ch1 took the second and fourth");
}

// ---- host slave (FIFO) mode: DMAEN clear, payload through DFIFO staging + the shared RX
// FIFO's host GRXSTSP words, on the S3 FS core with the mock peer.
impl Bench {
    /// S3 FS core, host slave mode, mock peer plugged in, port reset to enabled, FIFO plan:
    /// RX 64 words at 0, NP TX 16 words at 64 (GNPTXFSIZ, struct.h:246-252), periodic TX
    /// 8 words at 80 (HPTXFSIZ, struct.h:351-357).
    fn host_slave_peer_bench(peer: PeerHandle) -> Self {
        let mut b = Bench::slave_fs();
        b.d.set_host_peer(Box::new(MockPeer(peer)), Speed::Full);
        b.host_init(); // GAHBCFG.GINT only: DMAEN stays clear, slave mode
        assert_eq!(b.rd(reg::GAHBCFG) & GAHBCFG_DMAEN, 0);
        b.wr(reg::GRXFSIZ, 64);
        b.wr(reg::GNPTXFSIZ, 16 << 16 | 64);
        b.wr(reg::HPTXFSIZ, 8 << 16 | 80);
        let m = b.rd(reg::GINTMSK);
        b.wr(reg::GINTMSK, m | gint::RXFLVL | gint::NPTXFEMP | gint::PTXFEMP);
        b.host_enabled();
        b
    }
    /// Stage one packet into host channel `ch`'s DFIFO window, whole words (pad zeros).
    fn host_dfifo_write(&mut self, ch: u32, bytes: &[u8]) {
        let mut padded = bytes.to_vec();
        while !padded.len().is_multiple_of(4) { padded.push(0); }
        for w in padded.as_chunks::<4>().0 { self.wr(reg::DFIFO0 + ch * reg::DFIFO_STRIDE, u32::from_le_bytes(*w)); }
    }
    /// Pop one host RX status word (GRXSTSP) and its packet bytes off DFIFO0:
    /// (channel, byte count, packet status, DPID field, bytes).
    fn host_pop_rx(&mut self) -> (u32, u32, u32, u32, Vec<u8>) {
        assert_ne!(self.rd(reg::GINTSTS) & gint::RXFLVL, 0, "RXFLVL while a host status word is queued");
        let w = self.rd(reg::GRXSTSP);
        let (chnum, bcnt, dpid, sts) = (w & 15, w >> 4 & 0x7ff, w >> 15 & 3, w >> 17 & 15);
        let mut bytes = Vec::new();
        for _ in 0..bcnt.div_ceil(4) { bytes.extend_from_slice(&self.dfifo_rd().to_le_bytes()); }
        bytes.truncate(bcnt as usize);
        (chnum, bcnt, sts, dpid, bytes)
    }
}
/// NP/periodic request-queue depths from GHWCFG2 (NPTxQDepth 23:22, PTxQDepth 25:24).
fn host_queue_depths(b: &mut Bench) -> (u32, u32) {
    let g = b.rd(0x048);
    let d = |bits: u32| match bits { 0 => 2, 1 => 4, _ => 8 };
    (d((g >> 22) & 3), d((g >> 24) & 3))
}

#[test]
fn host_slave_control_read_setup_in_status_out_via_fifos() {
    let st = peer_with(&desc18());
    let mut b = Bench::host_slave_peer_bench(std::rc::Rc::clone(&st));
    let setup = setup_get_desc();
    // the SETUP packet is staged into DFIFO0 (the shared NP TX FIFO port) before enabling
    b.host_dfifo_write(0, &setup);
    assert_eq!(b.rd(reg::GNPTXSTS) & 0xffff, 14, "8 staged bytes take 2 of the 16 NP FIFO words");
    assert_eq!(b.rd(reg::GINTSTS) & gint::NPTXFEMP, 0, "non-empty NP TX FIFO");
    // control EP0 at addr 5, SETUP pid, 26 bytes / 3 packets over MPS 64; HCDMA is not used
    b.host_program(64 | 5 << hcchar::DEVADDR_SHIFT, 26 | 3 << PKTCNT_SHIFT | 3 << HCTSIZ_PID_SHIFT);
    assert!(b.until(20_000, |b| b.rd(reg::HCINT0) & hcint::XFERCOMPL != 0), "XFERCOMPL, HCINT={:#x}", b.rd(reg::HCINT0));
    assert_ne!(b.rd(reg::HCINT0) & hcint::CHHLTD, 0, "channel halted at completion");
    assert_eq!(b.rd(reg::HCCHAR0) & hcchar::CHENA, 0);
    let tsiz = b.rd(reg::HCTSIZ0);
    assert_eq!(tsiz & 0xffff, 0, "XferSize decremented to 0 (setup + data stage)");
    assert_eq!(tsiz >> PKTCNT_SHIFT & 0x7f, 0, "PktCnt decremented to 0 (setup, data, status)");
    assert_eq!(b.rd(reg::GNPTXSTS) & 0xffff, 16, "the SETUP words left the NP FIFO");
    let toks = st.borrow().tokens.clone();
    assert_eq!(token_kinds(&st), vec![(Pid::Setup, 5, 0), (Pid::In(true), 5, 0), (Pid::Out(true), 5, 0)],
        "SETUP -> DATA1 IN -> DATA1 OUT status");
    assert_eq!(toks[0].3, setup, "peer saw the setup packet staged through DFIFO0");
    assert_eq!(toks[2].3.len(), 0, "status OUT is zero-length");
    // the IN data landed behind host GRXSTSP words: IN_DATA (DATA1, 18 bytes), then IN_COMPLETE
    let (chnum, bcnt, sts, dpid, bytes) = b.host_pop_rx();
    assert_eq!((chnum, bcnt, sts, dpid), (0, 18, host_rxsts::IN_DATA, 2), "host IN_DATA word, DPID DATA1");
    assert_eq!(bytes, desc18(), "IN packet bytes popped off DFIFO0");
    let (chnum, bcnt, sts, _, bytes) = b.host_pop_rx();
    assert_eq!((chnum, bcnt, sts), (0, 0, host_rxsts::IN_COMPLETE), "IN transfer complete word");
    assert!(bytes.is_empty());
    assert_eq!(b.rd(reg::GINTSTS) & gint::RXFLVL, 0, "RX status queue drained");
    assert_eq!(b.rd(out_reg(0, reg::EPINT)) & (epint::SETUP | epint::STPKTRX), 0,
        "host words never raise the device DOEPINT0 SETUP/STPKTRX");
}

#[test]
fn host_slave_gnptxsts_hptxsts_space_accounting_and_flushes() {
    let st = peer_with(&[]);
    let mut b = Bench::host_slave_peer_bench(st);
    let (npq, ptq) = host_queue_depths(&mut b);
    // empty FIFOs: full depth, full queue, empty levels up
    assert_eq!((b.rd(reg::GNPTXSTS) & 0xffff, b.rd(reg::GNPTXSTS) >> 16 & 0xff), (16, npq));
    assert_eq!((b.rd(reg::HPTXSTS) & 0xffff, b.rd(reg::HPTXSTS) >> 16 & 0xff), (8, ptq));
    assert_ne!(b.rd(reg::GINTSTS) & gint::NPTXFEMP, 0);
    assert_ne!(b.rd(reg::GINTSTS) & gint::PTXFEMP, 0);
    // staging on channel 0 consumes NP FIFO words; on a periodic channel, PTX words
    b.host_dfifo_write(0, &setup_get_desc());
    assert_eq!(b.rd(reg::GNPTXSTS) & 0xffff, 14);
    assert_eq!(b.rd(reg::GINTSTS) & gint::NPTXFEMP, 0);
    b.wr(hc_reg(1, 0x00), 64 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPTYPE_ISO << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT);
    b.host_dfifo_write(1, &[1, 2, 3, 4, 5, 6]);
    assert_eq!(b.rd(reg::HPTXSTS) & 0xffff, 6, "6 staged bytes take 2 of the 8 periodic words");
    assert_eq!(b.rd(reg::GNPTXSTS) & 0xffff, 14, "periodic staging does not touch the NP FIFO");
    assert_eq!(b.rd(reg::GINTSTS) & gint::PTXFEMP, 0);
    // enabling an NP channel takes one NP request-queue entry (no time passes: no token yet)
    let c = b.rd(reg::HCCHAR0);
    b.wr(reg::HCCHAR0, c | hcchar::CHENA);
    assert_eq!(b.rd(reg::GNPTXSTS) >> 16 & 0xff, npq - 1);
    let c = b.rd(reg::HCCHAR0);
    b.wr(reg::HCCHAR0, c | hcchar::CHDIS);
    assert_eq!(b.rd(reg::GNPTXSTS) >> 16 & 0xff, npq, "the halted channel's entry is back");
    // TxFNum 1 flushes the periodic FIFO (ll flush_ptx_fifo), TxFNum 0 the NP FIFO (flush_nptx)
    b.wr(reg::GRSTCTL, grstctl::TXFFLSH | 1 << 6);
    assert_eq!(b.rd(reg::HPTXSTS) & 0xffff, 8);
    assert_ne!(b.rd(reg::GINTSTS) & gint::PTXFEMP, 0);
    assert_eq!(b.rd(reg::GNPTXSTS) & 0xffff, 14, "NP staging survives the periodic flush");
    b.wr(reg::GRSTCTL, grstctl::TXFFLSH);
    assert_eq!(b.rd(reg::GNPTXSTS) & 0xffff, 16);
    assert_ne!(b.rd(reg::GINTSTS) & gint::NPTXFEMP, 0);
}

// ---- periodic scheduling: HCFG.PerSchedEna + HCCHAR.OddFrm against HFNUM parity
// (usb_dwc_struct.h:369-383,394-400; usb_dwc_ll.h:383-386,693-700), one packet per
// (micro)frame. The descriptor-DMA frame list at HFLBADDR is stored, not walked (seam).
#[test]
fn host_periodic_iso_in_gated_by_perschedena_and_oddframe_one_packet_per_frame() {
    let payload: Vec<u8> = (0..20).collect();
    let st = peer_with(&payload);
    let mut b = Bench::host_peer_bench(st.clone());
    b.wr(reg::HFLBADDR, 0x4ff0_2000);
    assert_eq!(b.rd(reg::HFLBADDR), 0x4ff0_2000, "HFLBADDR stored (frame-list walk is the named seam)");
    b.wr(reg::HCFG, hcfg::FR_LIST_EN); // a frame-list length is programmed; buffer-DMA scheduling does not walk it
    // iso IN on channel 1: MPS 8, 20 bytes / 3 packets, OddFrm 0
    b.host_program_ch(1, 8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPDIR | hcchar::EPTYPE_ISO << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT,
        20 | 3 << PKTCNT_SHIFT);
    b.advance_us(2_500);
    assert!(st.borrow().tokens.is_empty(), "no periodic scheduling while PerSchedEna is clear");
    let hcfg = b.rd(reg::HCFG) | hcfg::PER_SCHED_ENA;
    b.wr(reg::HCFG, hcfg);
    let mut times = Vec::new();
    for i in 0..3 {
        assert!(b.until(10_000, |b| { let _ = b; st.borrow().tokens.len() > i }), "iso packet {i} issued");
        times.push(b.us());
    }
    assert!(b.until(10_000, |b| b.rd(hc_reg(1, 0x08)) & hcint::XFERCOMPL != 0), "iso XFERCOMPL, HCINT1={:#x}", b.rd(hc_reg(1, 0x08)));
    assert_eq!(times[1] - times[0], 1000, "one iso packet per 1 ms frame: {times:?}");
    assert_eq!(times[2] - times[1], 1000, "one iso packet per 1 ms frame: {times:?}");
    assert_eq!(token_kinds(&st), vec![(Pid::In(false), 3, 1); 3], "isochronous packets stay DATA0");
    let mut got = [0u8; 20];
    b.mem.read(BUF, &mut got).unwrap();
    assert_eq!(got.to_vec(), payload);
    assert_ne!(b.rd(hc_reg(1, 0x00)) & hcchar::ODDFRM, 0, "OddFrm toggled after each of the 3 attempts (0 -> 1)");
    // host SOFs run off HFNUM while the port is enabled (the guest bInterval countdown cue)
    b.wr(reg::GINTSTS, gint::SOF);
    assert_eq!(b.rd(reg::GINTSTS) & gint::SOF, 0);
    let m = b.rd(reg::GINTMSK);
    b.wr(reg::GINTMSK, m | gint::SOF);
    b.advance_us(1_000);
    assert_ne!(b.rd(reg::GINTSTS) & gint::SOF, 0, "SOF at the next frame boundary in host mode");
    assert!(b.d.irq(), "SOF unmasked reaches the interrupt line");
}

// ---- descriptor-DMA frame list (HCFG.DescDMA + HFLBADDR + FRListEn, ll:398-421,529-531):
// the slot for the current HFNUM frnum modulo the FRListEn count gates periodic channels
// (OddFrm parity superseded in this mode); entry layout per `frlist` in usb_otg.rs.
const FLBASE: u32 = BASE + 0x2000;
fn fl_entry(ch: u32) -> u32 { frlist::chan_bit(ch as usize) }
impl Bench {
    fn fl_setup(&mut self, count_enc: u32, base: u32) {
        self.wr(reg::HFLBADDR, base);
        self.wr(reg::HCFG, hcfg::DESC_DMA | hcfg::PER_SCHED_ENA | count_enc << hcfg::FR_LIST_SHIFT);
    }
    fn fl_write(&mut self, idx: u32, ch: u32) { self.mem.write(FLBASE + idx * 4, &fl_entry(ch).to_le_bytes()).unwrap(); }
    fn hfnum_fr(&mut self) -> u32 { self.rd(reg::HFNUM) & 0xffff }
}

#[test]
fn host_frame_list_periodic_in_completes_at_scheduled_frames() {
    let payload: Vec<u8> = (0..20).collect();
    let st = peer_with(&payload);
    let mut b = Bench::host_peer_bench(st.clone());
    // FRListEn encoding 0 = 8 entries (ll:398-419); the base's low bits are masked off
    // by the walk (512-byte alignment, ll:529-531), the register stores the write as-is
    b.fl_setup(0, FLBASE | 0x1ff);
    assert_eq!(b.rd(reg::HFLBADDR), FLBASE | 0x1ff, "HFLBADDR stored as written");
    let f0 = b.hfnum_fr();
    let start = f0 + 2; // first scheduled absolute frame; slots start, start+1, start+2 (mod 8)
    for i in 0..3 { b.fl_write((start + i) % 8, 1); }
    b.host_program_ch(1, 8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPDIR | hcchar::EPTYPE_ISO << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT,
        20 | 3 << PKTCNT_SHIFT);
    assert!(b.until(10_000, |b| b.hfnum_fr() == start - 1), "the frame before the scheduled slot");
    assert!(st.borrow().tokens.is_empty(), "no token before the channel's frame-list slot");
    let mut seen = Vec::new();
    for i in 0..3 {
        assert!(b.until(10_000, |b| { let _ = b; st.borrow().tokens.len() > i }), "iso packet {i} issued");
        seen.push((b.us(), b.hfnum_fr()));
    }
    assert_eq!(seen.iter().map(|s| s.1).collect::<Vec<_>>(), vec![start, start + 1, start + 2],
        "one packet per scheduled frame-list slot (HFNUM): {seen:?}");
    assert_eq!(seen[1].0 - seen[0].0, 1000, "scheduled slots are one frame apart: {seen:?}");
    assert_eq!(seen[2].0 - seen[1].0, 1000, "scheduled slots are one frame apart: {seen:?}");
    assert!(b.until(10_000, |b| b.rd(hc_reg(1, 0x08)) & hcint::XFERCOMPL != 0), "iso XFERCOMPL, HCINT1={:#x}", b.rd(hc_reg(1, 0x08)));
    assert_eq!(token_kinds(&st), vec![(Pid::In(false), 3, 1); 3], "isochronous packets stay DATA0");
    let mut got = [0u8; 20];
    b.mem.read(BUF, &mut got).unwrap();
    assert_eq!(got.to_vec(), payload);
    assert_ne!(b.rd(hc_reg(1, 0x00)) & hcchar::ODDFRM, 0, "OddFrm still flips per attempt (readback), the slot gates");
}

#[test]
fn host_frame_list_entry_is_a_channel_bitmask_not_valid_chnl_fields() {
    // Sourced entry layout (hal.c:383-386 `|= 1 << chan_idx`, zero-init list): bit `ch`.
    // The retired VALID(31)/CHNL(30:27)/SCHED_INFO(26:19) encoding in a slot must not fire.
    let payload: Vec<u8> = (0..8).collect();
    let st = peer_with(&payload);
    let mut b = Bench::host_peer_bench(st.clone());
    b.fl_setup(0, FLBASE); // 8 entries
    let start = b.hfnum_fr() + 2;
    let old = 1u32 << 31 | 1 << 27 | 0xff << 19;
    b.mem.write(FLBASE + (start % 8) * 4, &old.to_le_bytes()).unwrap();
    b.host_program_ch(1, 8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPDIR | hcchar::EPTYPE_ISO << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT,
        8 | 1 << PKTCNT_SHIFT);
    assert!(b.until(10_000, |b| b.hfnum_fr() == start + 1), "past the old-format slot");
    assert!(st.borrow().tokens.is_empty(), "VALID/CHNL/SCHED_INFO entry bits do not schedule ch1");
    b.fl_write((start + 2) % 8, 1);
    assert!(b.until(10_000, |b| { let _ = b; !st.borrow().tokens.is_empty() }), "iso packet at the bitmask slot");
    assert_eq!(b.hfnum_fr(), start + 2, "packet issued in the slot whose bit 1 is set");
}

#[test]
fn host_frame_list_wraps_at_eight_entries() {
    let payload: Vec<u8> = (0..20).collect();
    let st = peer_with(&payload);
    let mut b = Bench::host_peer_bench(st.clone());
    b.fl_setup(0, FLBASE); // 8 entries: indices wrap modulo 8 (ll:398-419)
    // enable from slot 2 on, so slots 0/1 of this cycle are already past and the
    // channel's first match is the wrap sequence 7 -> 0 -> 1 below
    assert!(b.until(10_000, |b| b.hfnum_fr() % 8 == 2), "slot 2 of the current list cycle");
    let f0 = b.hfnum_fr();
    let delta = (7 + 8 - f0 % 8) % 8;
    let start = f0 + if delta == 0 { 8 } else { delta }; // next slot-7 frame, strictly ahead
    for i in 0..3 { b.fl_write((start + i) % 8, 1); } // slots 7, 0, 1: across the wrap
    b.host_program_ch(1, 8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPDIR | hcchar::EPTYPE_ISO << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT,
        20 | 3 << PKTCNT_SHIFT);
    let mut frnums = Vec::new();
    for i in 0..3 {
        assert!(b.until(20_000, |b| { let _ = b; st.borrow().tokens.len() > i }), "iso packet {i} issued");
        frnums.push(b.hfnum_fr());
    }
    assert_eq!(frnums, vec![start, start + 1, start + 2], "packets at slots 7, 0, 1 across the wrap");
    assert_eq!(frnums.iter().map(|f| f % 8).collect::<Vec<_>>(), vec![7, 0, 1]);
    assert!(b.until(10_000, |b| b.rd(hc_reg(1, 0x08)) & hcint::XFERCOMPL != 0), "iso XFERCOMPL, HCINT1={:#x}", b.rd(hc_reg(1, 0x08)));
    let mut got = [0u8; 20];
    b.mem.read(BUF, &mut got).unwrap();
    assert_eq!(got.to_vec(), payload);
}

#[test]
fn host_frame_list_invalid_base_faults_ahberr_not_panic() {
    let payload: Vec<u8> = (0..20).collect();
    let st = peer_with(&payload);
    let mut b = Bench::host_peer_bench(st.clone());
    b.fl_setup(0, 0x4ff2_0000); // outside the test Mem window: the entry read faults
    b.host_program_ch(1, 8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPDIR | hcchar::EPTYPE_ISO << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT,
        20 | 3 << PKTCNT_SHIFT);
    assert!(b.until(10_000, |b| b.rd(hc_reg(1, 0x08)) & hcint::AHBERR != 0), "AHBERR on the walk fault, HCINT1={:#x}", b.rd(hc_reg(1, 0x08)));
    let int = b.rd(hc_reg(1, 0x08));
    assert_eq!(int & (hcint::AHBERR | hcint::CHHLTD), hcint::AHBERR | hcint::CHHLTD, "fault halts the channel");
    assert_eq!(int & hcint::XFERCOMPL, 0, "a faulted walk never completes");
    assert_eq!(b.rd(hc_reg(1, 0x00)) & hcchar::CHENA, 0, "ChEna clears at the fault halt");
    assert_eq!(b.d.stats.dma_faults, 1);
    assert!(st.borrow().tokens.is_empty(), "no token issued on a faulted slot");
    // non-periodic channels never walk the list: a bulk IN on channel 2 (HCDMA buffer
    // path, the QTD-list seam below) completes under the same DescDMA/HFLBADDR program
    b.host_program_ch(2, 8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPDIR | hcchar::EPTYPE_BULK << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT,
        8 | 1 << PKTCNT_SHIFT);
    assert!(b.until(10_000, |b| b.rd(hc_reg(2, 0x08)) & hcint::XFERCOMPL != 0), "bulk XFERCOMPL, HCINT2={:#x}", b.rd(hc_reg(2, 0x08)));
    let mut got = [0u8; 8];
    b.mem.read(BUF, &mut got).unwrap();
    assert_eq!(got.to_vec(), payload[..8].to_vec());
}

// ---- slave datapath on channels past 0 (per-channel DFIFO windows), control write, and
// OUT NAK retry over staged bytes.
#[test]
fn host_slave_bulk_out_on_channel2_and_bulk_in_on_channel3_via_fifos() {
    // bulk OUT ch2: three MPS-8 packets staged through DFIFO2 before enabling
    let payload: Vec<u8> = (0..20).collect();
    let st = peer_with(&[]);
    let mut b = Bench::host_slave_peer_bench(st.clone());
    for chunk in payload.chunks(8) { b.host_dfifo_write(2, chunk); }
    assert_eq!(b.rd(reg::GNPTXSTS) & 0xffff, 11, "20 staged bytes take 5 of the 16 NP FIFO words");
    b.host_program_ch(2, 8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPTYPE_BULK << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT,
        20 | 3 << PKTCNT_SHIFT);
    assert!(b.until(20_000, |b| b.rd(hc_reg(2, 0x08)) & hcint::XFERCOMPL != 0), "ch2 XFERCOMPL, HCINT2={:#x}", b.rd(hc_reg(2, 0x08)));
    assert_eq!(st.borrow().out_data, payload, "staged packets reached the peer byte-exact");
    assert_eq!(token_kinds(&st), vec![(Pid::Out(false), 3, 1), (Pid::Out(true), 3, 1), (Pid::Out(false), 3, 1)]);
    assert_eq!(b.rd(reg::GNPTXSTS) & 0xffff, 16, "all staged words drained, pads included");
    assert_eq!(b.rd(reg::GINTSTS) & gint::RXFLVL, 0, "OUT transfers queue no RX status words");

    // bulk IN ch3: three packets land behind IN_DATA words (DATA0/1/0), then IN_COMPLETE
    let st = peer_with(&payload);
    let mut b = Bench::host_slave_peer_bench(st.clone());
    b.host_program_ch(3, 8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPDIR | hcchar::EPTYPE_BULK << hcchar::EPTYPE_SHIFT | 4 << hcchar::DEVADDR_SHIFT,
        20 | 3 << PKTCNT_SHIFT);
    assert!(b.until(20_000, |b| b.rd(hc_reg(3, 0x08)) & hcint::XFERCOMPL != 0), "ch3 XFERCOMPL, HCINT3={:#x}", b.rd(hc_reg(3, 0x08)));
    assert_eq!(token_kinds(&st), vec![(Pid::In(false), 4, 1), (Pid::In(true), 4, 1), (Pid::In(false), 4, 1)]);
    let expect = [(8u32, 0u32, &payload[0..8]), (8, 2, &payload[8..16]), (4, 0, &payload[16..20])];
    for (bcnt, dpid, bytes) in expect {
        let (chnum, got_bcnt, sts, got_dpid, got) = b.host_pop_rx();
        assert_eq!((chnum, got_bcnt, sts, got_dpid), (3, bcnt, host_rxsts::IN_DATA, dpid));
        assert_eq!(got, bytes);
    }
    let (chnum, bcnt, sts, _, _) = b.host_pop_rx();
    assert_eq!((chnum, bcnt, sts), (3, 0, host_rxsts::IN_COMPLETE));
    assert_eq!(b.rd(reg::GINTSTS) & gint::RXFLVL, 0);
}

#[test]
fn host_slave_control_write_out_via_fifo_status_in_complete_word() {
    let st = peer_with(&[]);
    let mut b = Bench::host_slave_peer_bench(st.clone());
    let setup = [0x00, 9, 1, 0, 0, 0, 4, 0];
    let data = [0xde, 0xad, 0xbe, 0xef];
    b.host_dfifo_write(0, &setup);
    b.host_dfifo_write(0, &data);
    b.host_program(64 | 5 << hcchar::DEVADDR_SHIFT, 12 | 3 << PKTCNT_SHIFT | 3 << HCTSIZ_PID_SHIFT);
    assert!(b.until(20_000, |b| b.rd(reg::HCINT0) & hcint::XFERCOMPL != 0), "XFERCOMPL, HCINT={:#x}", b.rd(reg::HCINT0));
    assert_eq!(token_kinds(&st), vec![(Pid::Setup, 5, 0), (Pid::Out(true), 5, 0), (Pid::In(true), 5, 0)],
        "SETUP -> DATA1 OUT -> DATA1 IN status");
    let toks = st.borrow().tokens.clone();
    assert_eq!(toks[0].3, setup);
    assert_eq!(toks[1].3, data, "the OUT data packet came off DFIFO0");
    assert_eq!(st.borrow().out_data, data);
    // the zero-length status IN completes in the RX FIFO with a single IN_COMPLETE word
    let (chnum, bcnt, sts, dpid, bytes) = b.host_pop_rx();
    assert_eq!((chnum, bcnt, sts, dpid), (0, 0, host_rxsts::IN_COMPLETE, 2));
    assert!(bytes.is_empty());
    assert_eq!(b.rd(reg::GINTSTS) & gint::RXFLVL, 0);
}

#[test]
fn host_slave_out_nak_retry_keeps_staged_bytes_and_periodic_in_slave() {
    // one NAKed OUT attempt: the staged packet must survive for the retry, byte-exact
    let st = peer_with(&[]);
    st.borrow_mut().nak_outs = 1;
    let mut b = Bench::host_slave_peer_bench(st.clone());
    b.host_dfifo_write(0, &[9u8; 8]);
    b.host_program(8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPTYPE_BULK << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT,
        8 | 1 << PKTCNT_SHIFT);
    assert!(b.until(20_000, |b| b.rd(reg::HCINT0) & hcint::XFERCOMPL != 0), "XFERCOMPL after the NAK, HCINT={:#x}", b.rd(reg::HCINT0));
    assert_ne!(b.rd(reg::HCINT0) & hcint::NAK, 0);
    assert_eq!(token_kinds(&st), vec![(Pid::Out(false), 3, 1), (Pid::Out(false), 3, 1)], "NAKed attempt, then the same DATA0 packet");
    assert_eq!(st.borrow().out_data, vec![9u8; 8], "the packet reached the peer exactly once");
    assert_eq!(b.rd(reg::GNPTXSTS) & 0xffff, 16);

    // periodic IN in slave mode: PerSchedEna-gated iso packets land in the RX FIFO as DATA0
    let payload: Vec<u8> = (0..16).collect();
    let st = peer_with(&payload);
    let mut b = Bench::host_slave_peer_bench(st.clone());
    let hcfg = b.rd(reg::HCFG) | hcfg::PER_SCHED_ENA;
    b.wr(reg::HCFG, hcfg);
    b.host_program_ch(1, 8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPDIR | hcchar::EPTYPE_ISO << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT,
        16 | 2 << PKTCNT_SHIFT);
    assert!(b.until(20_000, |b| b.rd(hc_reg(1, 0x08)) & hcint::XFERCOMPL != 0), "slave iso XFERCOMPL, HCINT1={:#x}", b.rd(hc_reg(1, 0x08)));
    assert_eq!(token_kinds(&st), vec![(Pid::In(false), 3, 1), (Pid::In(false), 3, 1)]);
    let (chnum, bcnt, sts, dpid, bytes) = b.host_pop_rx();
    assert_eq!((chnum, bcnt, sts, dpid), (1, 8, host_rxsts::IN_DATA, 0));
    assert_eq!(bytes, payload[..8]);
    let (chnum, bcnt, sts, _, _) = b.host_pop_rx();
    assert_eq!((chnum, bcnt, sts), (1, 8, host_rxsts::IN_DATA));
    let (chnum, bcnt, sts, _, _) = b.host_pop_rx();
    assert_eq!((chnum, bcnt, sts), (1, 0, host_rxsts::IN_COMPLETE));
}

// ---- descriptor-DMA QTD scatter/gather (HCFG.DescDMA + active head QTD at HCDMAn; QTD
// layout/setters per the `qtd` module in usb_otg.rs: IDF v5.5.4 hal/esp32p4 usb_dwc_ll.h
// :120-167,893-912,941-1028). Direction is HCCHAR.EPDir per activation (the QTD carries no
// direction bit), so a control transfer is three QTD-list activations: setup, data, status.
const QLIST: u32 = BASE + 0x3000; // 512-byte aligned list, 8-byte entries (ll:30,902)
const QBUF_A: u32 = BASE + 0x4000;
const QBUF_B: u32 = BASE + 0x5000;
const QBUF_C: u32 = BASE + 0x6000;
const QBUF_D: u32 = BASE + 0x7000;
fn qtd_in_word(xfer: u32, eol: bool) -> u32 { qtd::ACTIVE | xfer | qtd::INTR_CPLT | if eol { qtd::EOL } else { 0 } }
fn qtd_out_word(xfer: u32, eol: bool, setup: bool) -> u32 {
    qtd_in_word(xfer, eol) | if setup { qtd::IS_SETUP } else { 0 }
}
impl Bench {
    fn qtd_write(&mut self, idx: u32, word: u32, buf: u32) {
        let mut e = word.to_le_bytes().to_vec();
        e.extend_from_slice(&buf.to_le_bytes());
        self.mem.write(QLIST + idx * 8, &e).unwrap();
    }
    fn qtd_read(&mut self, idx: u32) -> (u32, u32) {
        let mut e = [0u8; 8];
        self.mem.read(QLIST + idx * 8, &mut e).unwrap();
        (u32::from_le_bytes(e[..4].try_into().unwrap()), u32::from_le_bytes(e[4..].try_into().unwrap()))
    }
    /// DescDMA on, channel `ch` pointed at the QTD list (index in HCDMAn[8:3]) and enabled;
    /// `tsiz` carries NTD in xfersize[15:8] and SCHED_INFO 0xff in [7:0] (ll:802,824-832).
    fn host_program_qtd(&mut self, ch: u32, chr: u32, tsiz: u32, idx: u32) {
        let h = self.rd(reg::HCFG);
        self.wr(reg::HCFG, h | hcfg::DESC_DMA);
        self.wr(hc_reg(ch, 0x14), QLIST | idx << qtd::IDX_SHIFT);
        self.wr(hc_reg(ch, 0x10), tsiz);
        self.wr(hc_reg(ch, 0x0c), hcint::W1C);
        let m = self.rd(reg::HAINTMSK);
        self.wr(reg::HAINTMSK, m | 1 << ch);
        self.wr(hc_reg(ch, 0x00), chr | hcchar::CHENA);
    }
    fn qtd_tsiz(ntd_last: u32) -> u32 { 0xff | ntd_last << qtd::NTD_SHIFT | 3 << PKTCNT_SHIFT }
}

#[test]
fn host_qtd_bulk_in_scatter_two_qtds_toggle_writeback_and_hdma_index() {
    let payload: Vec<u8> = (0..20).collect();
    let st = peer_with(&payload);
    let mut b = Bench::host_peer_bench(st.clone());
    b.qtd_write(0, qtd_in_word(16, false), QBUF_A);
    b.qtd_write(1, qtd_in_word(4, true), QBUF_B);
    b.host_program_qtd(0, 8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPDIR | hcchar::EPTYPE_BULK << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT,
        Bench::qtd_tsiz(1), 0);
    // intr_cplt raises XFERCOMPL at the first QTD already; the halt (CHHLTD) is the end
    assert!(b.until(20_000, |b| b.rd(reg::HCINT0) & hcint::CHHLTD != 0), "halt at the eol QTD, HCINT={:#x}", b.rd(reg::HCINT0));
    assert_ne!(b.rd(reg::HCINT0) & hcint::XFERCOMPL, 0, "completion reported");
    assert_eq!(b.rd(reg::HCCHAR0) & hcchar::CHENA, 0, "eol QTD halts the channel");
    assert_eq!(token_kinds(&st), vec![(Pid::In(false), 3, 1), (Pid::In(true), 3, 1), (Pid::In(false), 3, 1)],
        "MPS packets split across the QTDs, toggle flips per packet across the chain");
    let mut a = [0u8; 16]; let mut c = [0u8; 4];
    b.mem.read(QBUF_A, &mut a).unwrap(); b.mem.read(QBUF_B, &mut c).unwrap();
    assert_eq!(a.to_vec(), payload[..16].to_vec(), "first QTD buffer scattered");
    assert_eq!(c.to_vec(), payload[16..].to_vec(), "second QTD buffer scattered");
    for idx in 0..2 {
        let (word, buf) = b.qtd_read(idx);
        assert_eq!(word & qtd::ACTIVE, 0, "qtd{idx} active cleared at completion (ll:1020)");
        assert_eq!(word >> qtd::STATUS_SHIFT & 3, qtd::STATUS_SUCCESS, "qtd{idx} success writeback");
        assert_eq!(word & qtd::XFER_MASK_NONISO, 0, "qtd{idx} remaining length written back 0");
        assert_eq!(buf, if idx == 0 { QBUF_A } else { QBUF_B }, "qtd{idx} buffer word preserved");
    }
    assert_ne!(b.qtd_read(0).0 & qtd::INTR_CPLT, 0, "programmed intr_cplt preserved in writeback");
    assert_ne!(b.qtd_read(1).0 & qtd::EOL, 0, "programmed eol preserved in writeback");
    assert_eq!((b.rd(reg::HCDMA0) >> qtd::IDX_SHIFT) & 0x3f, 1, "HCDMA index at the last QTD (ll:908-911)");
}

#[test]
fn host_qtd_bulk_out_gather_across_qtds() {
    let payload: Vec<u8> = (0..12).collect();
    let st = peer_with(&[]);
    let mut b = Bench::host_peer_bench(st.clone());
    b.mem.write(QBUF_A, &payload[..8]).unwrap();
    b.mem.write(QBUF_B, &payload[8..]).unwrap();
    b.qtd_write(0, qtd_out_word(8, false, false), QBUF_A);
    b.qtd_write(1, qtd_out_word(4, true, false), QBUF_B);
    b.host_program_qtd(1, 8 | 2 << hcchar::EPNUM_SHIFT | hcchar::EPTYPE_BULK << hcchar::EPTYPE_SHIFT | 4 << hcchar::DEVADDR_SHIFT,
        Bench::qtd_tsiz(1), 0);
    assert!(b.until(20_000, |b| b.rd(hc_reg(1, 0x08)) & hcint::CHHLTD != 0), "halt at the eol QTD, HCINT1={:#x}", b.rd(hc_reg(1, 0x08)));
    assert_eq!(st.borrow().out_data, payload, "OUT gathered from both QTD buffers in order");
    assert_eq!(token_kinds(&st), vec![(Pid::Out(false), 4, 2), (Pid::Out(true), 4, 2)]);
    assert_eq!(b.qtd_read(1).0 & qtd::ACTIVE, 0, "eol QTD written back");
    assert_eq!(b.qtd_read(1).0 >> qtd::STATUS_SHIFT & 3, qtd::STATUS_SUCCESS);
}

#[test]
fn host_qtd_control_setup_data_status_three_activations() {
    let st = peer_with(&desc18());
    let mut b = Bench::host_peer_bench(st.clone());
    let setup = setup_get_desc();
    b.mem.write(QBUF_C, &setup).unwrap();
    // activation 1: OUT control channel, one is_setup QTD (ll:985), eol halts
    b.qtd_write(0, qtd_out_word(8, true, true), QBUF_C);
    b.host_program_qtd(0, 64 | 5 << hcchar::DEVADDR_SHIFT, Bench::qtd_tsiz(0), 0);
    assert!(b.until(20_000, |b| b.rd(reg::HCINT0) & hcint::XFERCOMPL != 0), "setup XFERCOMPL, HCINT={:#x}", b.rd(reg::HCINT0));
    assert_eq!(token_kinds(&st), vec![(Pid::Setup, 5, 0)]);
    assert_eq!(st.borrow().tokens[0].3, setup, "setup packet read from the QTD buffer");
    assert_eq!(b.qtd_read(0).0 & qtd::ACTIVE, 0, "setup QTD written back");
    assert_ne!(b.qtd_read(0).0 & qtd::IS_SETUP, 0, "is_setup bit preserved in writeback");
    // activation 2: IN data stage, DATA1 first (HCTSIZ.PID=2, ll:806-813)
    b.wr(reg::HCINT0, hcint::XFERCOMPL | hcint::CHHLTD);
    b.qtd_write(0, qtd_in_word(18, true), QBUF_D);
    b.host_program_qtd(0, 64 | hcchar::EPDIR | 5 << hcchar::DEVADDR_SHIFT,
        Bench::qtd_tsiz(0) | 2 << HCTSIZ_PID_SHIFT, 0);
    assert!(b.until(20_000, |b| b.rd(reg::HCINT0) & hcint::XFERCOMPL != 0), "data XFERCOMPL, HCINT={:#x}", b.rd(reg::HCINT0));
    let mut got = [0u8; 18];
    b.mem.read(QBUF_D, &mut got).unwrap();
    assert_eq!(got, desc18(), "data stage scattered into the QTD buffer");
    // activation 3: zero-length OUT status QTD, DATA1
    b.wr(reg::HCINT0, hcint::XFERCOMPL | hcint::CHHLTD);
    b.qtd_write(0, qtd_out_word(0, true, false), QBUF_D);
    b.host_program_qtd(0, 64 | 5 << hcchar::DEVADDR_SHIFT,
        Bench::qtd_tsiz(0) | 2 << HCTSIZ_PID_SHIFT, 0);
    assert!(b.until(20_000, |b| b.rd(reg::HCINT0) & hcint::XFERCOMPL != 0), "status XFERCOMPL, HCINT={:#x}", b.rd(reg::HCINT0));
    assert_eq!(token_kinds(&st), vec![(Pid::Setup, 5, 0), (Pid::In(true), 5, 0), (Pid::Out(true), 5, 0)],
        "SETUP -> DATA1 IN -> DATA1 OUT status, one QTD list per stage");
}

#[test]
fn host_qtd_null_entry_terminates_chain_and_inactive_head_keeps_buffer_path() {
    // NULL second entry (all-zero, ll:1002-1006): the chain ends after the first QTD
    let payload: Vec<u8> = (0..8).collect();
    let st = peer_with(&payload);
    let mut b = Bench::host_peer_bench(st.clone());
    b.qtd_write(0, qtd_in_word(8, false), QBUF_A);
    b.qtd_write(1, 0, 0);
    b.host_program_qtd(0, 8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPDIR | hcchar::EPTYPE_BULK << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT,
        Bench::qtd_tsiz(3), 0);
    assert!(b.until(20_000, |b| b.rd(reg::HCINT0) & hcint::XFERCOMPL != 0), "XFERCOMPL at the NULL, HCINT={:#x}", b.rd(reg::HCINT0));
    assert_eq!(token_kinds(&st), vec![(Pid::In(false), 3, 1)], "only the first QTD's packet");
    assert_eq!(b.qtd_read(0).0 & qtd::ACTIVE, 0, "first QTD completed before the NULL");
    // inactive head under DescDMA: the HCDMAn buffer path runs unchanged (the programmes
    // the frame-list tests used before QTDs were walked)
    let st = peer_with(&payload);
    let mut b = Bench::host_peer_bench(st.clone());
    b.wr(reg::HCFG, hcfg::DESC_DMA);
    b.host_program(8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPDIR | hcchar::EPTYPE_BULK << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT,
        8 | 1 << PKTCNT_SHIFT);
    assert!(b.until(20_000, |b| b.rd(reg::HCINT0) & hcint::XFERCOMPL != 0), "buffer XFERCOMPL, HCINT={:#x}", b.rd(reg::HCINT0));
    let mut got = [0u8; 8];
    b.mem.read(BUF, &mut got).unwrap();
    assert_eq!(got.to_vec(), payload, "buffer path filled HCDMA's buffer as before");
    assert_eq!(token_kinds(&st), vec![(Pid::In(false), 3, 1)]);
}

#[test]
fn host_qtd_periodic_iso_qtds_run_at_frame_list_slots() {
    let payload: Vec<u8> = (0..16).collect();
    let st = peer_with(&payload);
    let mut b = Bench::host_peer_bench(st.clone());
    b.fl_setup(0, FLBASE); // DescDMA + PerSchedEna + 8 entries (frame-list tests above)
    b.qtd_write(0, qtd_in_word(8, false), QBUF_A); // iso xfer_size is 12 bits, same word layout
    b.qtd_write(1, qtd_in_word(8, true), QBUF_B);
    let f0 = b.hfnum_fr();
    let start = f0 + 2;
    for i in 0..2 { b.fl_write((start + i) % 8, 1); }
    b.host_program_qtd(1, 8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPDIR | hcchar::EPTYPE_ISO << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT,
        Bench::qtd_tsiz(1), 0);
    let mut frames = Vec::new();
    for i in 0..2 {
        assert!(b.until(10_000, |b| { let _ = b; st.borrow().tokens.len() > i }), "iso packet {i} issued");
        frames.push(b.hfnum_fr());
    }
    assert_eq!(frames, vec![start, start + 1], "one QTD per scheduled frame slot: {frames:?}");
    assert!(b.until(10_000, |b| b.rd(hc_reg(1, 0x08)) & hcint::XFERCOMPL != 0), "iso XFERCOMPL, HCINT1={:#x}", b.rd(hc_reg(1, 0x08)));
    assert_eq!(token_kinds(&st), vec![(Pid::In(false), 3, 1), (Pid::In(false), 3, 1)], "iso packets stay DATA0 across QTDs");
    let mut a = [0u8; 8]; let mut c = [0u8; 8];
    b.mem.read(QBUF_A, &mut a).unwrap(); b.mem.read(QBUF_B, &mut c).unwrap();
    assert_eq!(a.to_vec(), payload[..8].to_vec());
    assert_eq!(c.to_vec(), payload[8..].to_vec());
    assert_eq!(b.qtd_read(1).0 & qtd::ACTIVE, 0, "eol iso QTD written back");
}

#[test]
fn host_qtd_faults_halt_ahberr_not_panic() {
    // QTD buffer outside the DMA window: OUT gather faults before any token, word written
    // back STATUS_BUFFER (ll:944), channel halted AHBERR|CHHLTD
    let st = peer_with(&[]);
    let mut b = Bench::host_peer_bench(st.clone());
    b.qtd_write(0, qtd_out_word(8, true, false), 0x4ff2_0000);
    b.host_program_qtd(0, 8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPTYPE_BULK << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT,
        Bench::qtd_tsiz(0), 0);
    assert!(b.until(20_000, |b| b.rd(reg::HCINT0) & hcint::AHBERR != 0), "AHBERR, HCINT={:#x}", b.rd(reg::HCINT0));
    let int = b.rd(reg::HCINT0);
    assert_eq!(int & (hcint::AHBERR | hcint::CHHLTD), hcint::AHBERR | hcint::CHHLTD);
    assert_eq!(int & hcint::XFERCOMPL, 0, "a faulted chain never completes");
    assert_eq!(b.d.stats.dma_faults, 1);
    assert!(st.borrow().tokens.is_empty(), "no token issued on a faulted gather");
    let (word, _) = b.qtd_read(0);
    assert_eq!(word & qtd::ACTIVE, 0, "faulting QTD written back inactive");
    assert_eq!(word >> qtd::STATUS_SHIFT & 3, qtd::STATUS_BUFFER, "AHB error status (ll:944)");
    assert_eq!(word & qtd::XFER_MASK_NONISO, 8, "remaining length written back");
    // list base itself outside the window: the head read faults (512-byte masked base)
    let st = peer_with(&[]);
    let mut b = Bench::host_peer_bench(st.clone());
    b.wr(reg::HCFG, hcfg::DESC_DMA);
    b.wr(reg::HCDMA0, 0x4ff2_0000);
    b.wr(reg::HCTSIZ0, Bench::qtd_tsiz(0));
    b.wr(reg::HCINTMSK0, hcint::W1C);
    b.wr(reg::HAINTMSK, 1);
    b.wr(reg::HCCHAR0, 8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPDIR | hcchar::EPTYPE_BULK << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT | hcchar::CHENA);
    assert!(b.until(20_000, |b| b.rd(reg::HCINT0) & hcint::AHBERR != 0), "AHBERR on the head read, HCINT={:#x}", b.rd(reg::HCINT0));
    assert_eq!(b.d.stats.dma_faults, 1);
    assert!(st.borrow().tokens.is_empty(), "no token issued on a faulted list");
}

// ---- split transactions (HCSPLTn SpltEna; esp32p4 usb_dwc_struct.h:548-558): SSPLIT and
// CSPLIT tokens wrap each data packet to the FS/LS device behind the hub; the mock peer is
// the hub+device combined, its token call carrying hub/port in addr/ep for hub tokens.
fn split_start(hub: u8, port: u8, xactpos: u8) -> Pid { Pid::SplitStart { hub, port, xactpos } }
fn split_complete(hub: u8, port: u8, xactpos: u8, complete: bool) -> Pid { Pid::SplitComplete { hub, port, xactpos, complete } }

#[test]
fn host_split_bulk_out_ssplit_csplit_around_each_packet_and_hcsplt_readback() {
    let payload: Vec<u8> = (0..12).collect();
    let st = peer_with(&[]);
    let mut b = Bench::host_peer_bench(st.clone());
    let splt = hcsplt::SPLTENA | 3 << hcsplt::HUBADDR_SHIFT | 1 << hcsplt::PRTADDR_SHIFT | 2 << hcsplt::XACTPOS_SHIFT;
    b.wr(hc_reg(1, 0x04), splt | 0x4000_0000); // reserved bit 30 must not stick
    assert_eq!(b.rd(hc_reg(1, 0x04)), splt, "HCSPLT readback masked to its sourced fields");
    b.mem.write(BUF, &payload).unwrap();
    b.host_program_ch(1, 8 | 2 << hcchar::EPNUM_SHIFT | hcchar::EPTYPE_BULK << hcchar::EPTYPE_SHIFT | 4 << hcchar::DEVADDR_SHIFT,
        12 | 2 << PKTCNT_SHIFT);
    assert!(b.until(20_000, |b| b.rd(hc_reg(1, 0x08)) & hcint::XFERCOMPL != 0), "XFERCOMPL, HCINT1={:#x}", b.rd(hc_reg(1, 0x08)));
    assert_eq!(st.borrow().out_data, payload, "both packets reached the device through the hub");
    assert_eq!(token_kinds(&st), vec![
        (split_start(3, 1, 2), 3, 1), (Pid::Out(false), 4, 2), (split_complete(3, 1, 2, false), 3, 1),
        (split_start(3, 1, 2), 3, 1), (Pid::Out(true), 4, 2), (split_complete(3, 1, 2, false), 3, 1)],
        "SSPLIT -> OUT -> CSPLIT around each packet, hub/port/xactpos verbatim from HCSPLT");
}

#[test]
fn host_split_in_csplit_nak_retries_whole_packet() {
    // one NAKed CSPLIT: no bookkeeping applied, so the packet is re-issued whole from
    // SSPLIT; the mock supplies the same 8 bytes again on the retry IN
    let packet: Vec<u8> = (0..8).collect();
    let mut twice = packet.clone();
    twice.extend_from_slice(&packet);
    let st = peer_with(&twice);
    st.borrow_mut().split_complete_naks = 1;
    let mut b = Bench::host_peer_bench(st.clone());
    b.wr(hc_reg(2, 0x04), hcsplt::SPLTENA | hcsplt::COMPSPLT | 2 << hcsplt::HUBADDR_SHIFT | 3 << hcsplt::PRTADDR_SHIFT | 1 << hcsplt::XACTPOS_SHIFT);
    b.host_program_ch(2, 8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPDIR | hcchar::EPTYPE_BULK << hcchar::EPTYPE_SHIFT | 6 << hcchar::DEVADDR_SHIFT,
        8 | 1 << PKTCNT_SHIFT);
    assert!(b.until(20_000, |b| b.rd(hc_reg(2, 0x08)) & hcint::XFERCOMPL != 0), "XFERCOMPL, HCINT2={:#x}", b.rd(hc_reg(2, 0x08)));
    assert_ne!(b.rd(hc_reg(2, 0x08)) & hcint::NAK, 0, "the CSPLIT NAK is reported");
    assert_eq!(token_kinds(&st), vec![
        (split_start(2, 3, 1), 2, 3), (Pid::In(false), 6, 1), (split_complete(2, 3, 1, true), 2, 3),
        (split_start(2, 3, 1), 2, 3), (Pid::In(false), 6, 1), (split_complete(2, 3, 1, true), 2, 3)],
        "SSPLIT -> IN -> CSPLIT(NAK) -> SSPLIT -> IN -> CSPLIT, toggle unflipped by the retry");
    let mut got = [0u8; 8];
    b.mem.read(BUF, &mut got).unwrap();
    assert_eq!(got.to_vec(), packet, "the retried packet landed once, at offset 0");
}

// ---- HS bulk-OUT PING (HCTSIZ.DoPING; esp32p4 usb_dwc_ll.h:834-848, the S3 setter is a
// FS no-op at ll:817-819): Ping first, Ack flows data, Nak/NYET retries are bounded.
impl Bench {
    /// P4 HS core, host DMA mode, mock peer at high speed, port reset to enabled.
    fn host_peer_bench_hs(peer: PeerHandle) -> Self {
        let mut b = Bench::new();
        b.d.set_host_peer(Box::new(MockPeer(peer)), Speed::High);
        b.host_init();
        dma_on(&mut b);
        b.host_enabled();
        b
    }
}

#[test]
fn host_hs_bulk_out_ping_nak_twice_then_ack_flows_data() {
    let payload: Vec<u8> = (0..8).collect();
    let st = peer_with(&[]);
    st.borrow_mut().ping_naks = 2;
    let mut b = Bench::host_peer_bench_hs(st.clone());
    b.mem.write(BUF, &payload).unwrap();
    b.host_program(8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPTYPE_BULK << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT,
        8 | 1 << PKTCNT_SHIFT | HCTSIZ_DOPNG);
    assert!(b.until(20_000, |b| b.rd(reg::HCINT0) & hcint::XFERCOMPL != 0), "XFERCOMPL, HCINT={:#x}", b.rd(reg::HCINT0));
    assert_ne!(b.rd(reg::HCINT0) & hcint::NAK, 0, "the PING NAKs are reported in HCINT");
    assert_eq!(token_kinds(&st), vec![(Pid::Ping, 3, 1), (Pid::Ping, 3, 1), (Pid::Ping, 3, 1), (Pid::Out(false), 3, 1)],
        "two NAKed PINGs, an ACKed PING, then the DATA0 packet");
    assert_eq!(st.borrow().out_data, payload, "data followed the ACKed PING");
}

#[test]
fn host_hs_bulk_out_ping_only_peer_times_out_bounded() {
    let st = peer_with(&[]);
    st.borrow_mut().ping_naks = 99; // Ping always NAKs: no data token ever flows
    let mut b = Bench::host_peer_bench_hs(st.clone());
    b.mem.write(BUF, &[7u8; 8]).unwrap();
    b.host_program(8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPTYPE_BULK << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT,
        8 | 1 << PKTCNT_SHIFT | HCTSIZ_DOPNG);
    assert!(b.until(30_000, |b| b.rd(reg::HCINT0) & hcint::XACTERR != 0), "XACTERR, HCINT={:#x}", b.rd(reg::HCINT0));
    let int = b.rd(reg::HCINT0);
    assert_eq!(int & (hcint::XACTERR | hcint::CHHLTD), hcint::XACTERR | hcint::CHHLTD);
    assert_eq!(int & hcint::XFERCOMPL, 0, "a PING timeout never completes");
    assert_eq!(b.rd(reg::HCCHAR0) & hcchar::CHENA, 0);
    assert_eq!(token_kinds(&st), vec![(Pid::Ping, 3, 1); 4], "initial PING plus three bounded retries, no OUT token");
    assert!(st.borrow().out_data.is_empty(), "no data packet was sent");
    assert_eq!(b.d.stats.naks, 4);
}

#[test]
fn host_hs_bulk_out_data_nyet_arms_ping_for_next_packet() {
    // DoPING clear: the first OUT draws NYET (packet taken, ll:837), so the second
    // packet is preceded by a Ping even though DoPING was never programmed
    let payload: Vec<u8> = (0..16).collect();
    let st = peer_with(&[]);
    st.borrow_mut().data_nyet_once = true;
    let mut b = Bench::host_peer_bench_hs(st.clone());
    b.mem.write(BUF, &payload).unwrap();
    b.host_program(8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPTYPE_BULK << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT,
        16 | 2 << PKTCNT_SHIFT);
    assert!(b.until(20_000, |b| b.rd(reg::HCINT0) & hcint::XFERCOMPL != 0), "XFERCOMPL, HCINT={:#x}", b.rd(reg::HCINT0));
    assert_ne!(b.rd(reg::HCINT0) & hcint::NYET, 0, "the data NYET is reported in HCINT");
    assert_eq!(token_kinds(&st), vec![(Pid::Out(false), 3, 1), (Pid::Ping, 3, 1), (Pid::Out(true), 3, 1)],
        "NYETed DATA0 taken, PING, then DATA1");
    assert_eq!(st.borrow().out_data, payload, "both packets reached the peer exactly once");
}

#[test]
fn host_fs_dopng_programmed_issues_no_ping() {
    // full-speed port: DoPING is a no-op (esp32s3 usb_dwc_ll.h:817-819), data flows direct
    let payload: Vec<u8> = (0..8).collect();
    let st = peer_with(&[]);
    let mut b = Bench::host_peer_bench(st.clone());
    b.mem.write(BUF, &payload).unwrap();
    b.host_program(8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPTYPE_BULK << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT,
        8 | 1 << PKTCNT_SHIFT | HCTSIZ_DOPNG);
    assert!(b.until(20_000, |b| b.rd(reg::HCINT0) & hcint::XFERCOMPL != 0), "XFERCOMPL, HCINT={:#x}", b.rd(reg::HCINT0));
    assert_eq!(token_kinds(&st), vec![(Pid::Out(false), 3, 1)], "no PING token at full speed");
    assert_eq!(st.borrow().out_data, payload);
}

// ---- HS periodic MultiCnt (HCCHAR EC[21:20] with SpltEna clear, see `hcchar` in
// usb_otg.rs): up to EC packets per (micro)frame slot on a high-speed periodic
// channel; EC 0/1 keep the one-packet-per-slot pace, FS ignores EC.
#[test]
fn host_hs_periodic_iso_multi3_three_packets_in_one_frame_then_next_frame() {
    let payload: Vec<u8> = (0..48).collect();
    let st = peer_with(&payload);
    let mut b = Bench::host_peer_bench_hs(st.clone());
    let hcfg = b.rd(reg::HCFG) | hcfg::PER_SCHED_ENA;
    b.wr(reg::HCFG, hcfg);
    // iso IN ch1: MPS 8, 48 bytes / 6 packets, MultiCnt 3
    b.host_program_ch(1, 8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPDIR | hcchar::EPTYPE_ISO << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT | 3 << hcchar::EC_SHIFT,
        48 | 6 << PKTCNT_SHIFT);
    let mut seen = Vec::new();
    for i in 0..6 {
        assert!(b.until(10_000, |b| { let _ = b; st.borrow().tokens.len() > i }), "iso packet {i} issued");
        seen.push((b.us(), b.hfnum_fr()));
    }
    let f = seen[0].1;
    assert_eq!(seen.iter().map(|s| s.1).collect::<Vec<_>>(), vec![f, f, f, f + 1, f + 1, f + 1],
        "three packets in the first frame slot, three in the next: {seen:?}");
    assert!(seen[2].0 - seen[0].0 < 125 && seen[5].0 - seen[3].0 < 125, "each trio inside one 125 us microframe: {seen:?}");
    assert!(b.until(10_000, |b| b.rd(hc_reg(1, 0x08)) & hcint::XFERCOMPL != 0), "iso XFERCOMPL, HCINT1={:#x}", b.rd(hc_reg(1, 0x08)));
    assert_eq!(token_kinds(&st), vec![(Pid::In(false), 3, 1); 6], "isochronous packets stay DATA0");
    let mut got = [0u8; 48];
    b.mem.read(BUF, &mut got).unwrap();
    assert_eq!(got.to_vec(), payload);
    assert_eq!(b.rd(hc_reg(1, 0x00)) & hcchar::ODDFRM, 0, "OddFrm flipped once per slot (2 slots), not per packet");
    assert_eq!(b.rd(hc_reg(1, 0x10)) >> PKTCNT_SHIFT & 0xff, 0, "PktCnt (total packets) drained to 0");
}

#[test]
fn host_hs_periodic_iso_multicnt_one_and_zero_keep_one_packet_per_frame() {
    for ec in [1u32, 0] {
        let payload: Vec<u8> = (0..24).collect();
        let st = peer_with(&payload);
        let mut b = Bench::host_peer_bench_hs(st.clone());
        let hcfg = b.rd(reg::HCFG) | hcfg::PER_SCHED_ENA;
        b.wr(reg::HCFG, hcfg);
        b.host_program_ch(1, 8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPDIR | hcchar::EPTYPE_ISO << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT | ec << hcchar::EC_SHIFT,
            24 | 3 << PKTCNT_SHIFT);
        let mut seen = Vec::new();
        for i in 0..3 {
            assert!(b.until(10_000, |b| { let _ = b; st.borrow().tokens.len() > i }), "iso packet {i} issued (EC={ec})");
            seen.push((b.us(), b.hfnum_fr()));
        }
        assert_eq!(seen[1].1, seen[0].1 + 1, "EC={ec}: one packet per microframe: {seen:?}");
        assert_eq!(seen[2].1, seen[1].1 + 1, "EC={ec}: one packet per microframe: {seen:?}");
        assert_eq!(seen[1].0 - seen[0].0, 125, "EC={ec}: 125 us apart: {seen:?}");
        assert_eq!(seen[2].0 - seen[1].0, 125, "EC={ec}: 125 us apart: {seen:?}");
        assert!(b.until(10_000, |b| b.rd(hc_reg(1, 0x08)) & hcint::XFERCOMPL != 0), "iso XFERCOMPL (EC={ec}), HCINT1={:#x}", b.rd(hc_reg(1, 0x08)));
        assert_eq!(token_kinds(&st), vec![(Pid::In(false), 3, 1); 3]);
    }
}

#[test]
fn host_fs_periodic_iso_ignores_multicnt() {
    // S3 FS core: EC=3 programmed, but FS SCHED_INFO is forced 0xFF and a FS
    // endpoint gets one transaction per 1 ms frame (esp32s3 ll:824-837)
    let payload: Vec<u8> = (0..24).collect();
    let st = peer_with(&payload);
    let mut b = Bench::host_peer_bench(st.clone());
    let hcfg = b.rd(reg::HCFG) | hcfg::PER_SCHED_ENA;
    b.wr(reg::HCFG, hcfg);
    b.host_program_ch(1, 8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPDIR | hcchar::EPTYPE_ISO << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT | 3 << hcchar::EC_SHIFT,
        24 | 3 << PKTCNT_SHIFT);
    let mut seen = Vec::new();
    for i in 0..3 {
        assert!(b.until(10_000, |b| { let _ = b; st.borrow().tokens.len() > i }), "iso packet {i} issued");
        seen.push((b.us(), b.hfnum_fr()));
    }
    assert_eq!(seen[1].1, seen[0].1 + 1, "FS: EC ignored, one packet per frame: {seen:?}");
    assert_eq!(seen[2].1, seen[1].1 + 1, "FS: EC ignored, one packet per frame: {seen:?}");
    assert_eq!(seen[1].0 - seen[0].0, 1000, "FS: 1 ms apart: {seen:?}");
    assert_eq!(seen[2].0 - seen[1].0, 1000, "FS: 1 ms apart: {seen:?}");
    assert!(b.until(10_000, |b| b.rd(hc_reg(1, 0x08)) & hcint::XFERCOMPL != 0), "iso XFERCOMPL, HCINT1={:#x}", b.rd(hc_reg(1, 0x08)));
    let mut got = [0u8; 24];
    b.mem.read(BUF, &mut got).unwrap();
    assert_eq!(got.to_vec(), payload);
}

#[test]
fn host_hs_periodic_intr_out_multi2_toggle_progression_within_frame() {
    let payload: Vec<u8> = (0..32).collect();
    let st = peer_with(&[]);
    let mut b = Bench::host_peer_bench_hs(st.clone());
    b.mem.write(BUF, &payload).unwrap();
    let hcfg = b.rd(reg::HCFG) | hcfg::PER_SCHED_ENA;
    b.wr(reg::HCFG, hcfg);
    // interrupt OUT ch1: MPS 8, 32 bytes / 4 packets, MultiCnt 2
    b.host_program_ch(1, 8 | 2 << hcchar::EPNUM_SHIFT | hcchar::EPTYPE_INTR << hcchar::EPTYPE_SHIFT | 4 << hcchar::DEVADDR_SHIFT | 2 << hcchar::EC_SHIFT,
        32 | 4 << PKTCNT_SHIFT);
    let mut frames = Vec::new();
    for i in 0..4 {
        assert!(b.until(10_000, |b| { let _ = b; st.borrow().tokens.len() > i }), "intr packet {i} issued");
        frames.push(b.hfnum_fr());
    }
    let f = frames[0];
    assert_eq!(frames, vec![f, f, f + 1, f + 1], "two packets per frame slot: {frames:?}");
    assert!(b.until(10_000, |b| b.rd(hc_reg(1, 0x08)) & hcint::XFERCOMPL != 0), "intr XFERCOMPL, HCINT1={:#x}", b.rd(hc_reg(1, 0x08)));
    assert_eq!(token_kinds(&st), vec![(Pid::Out(false), 4, 2), (Pid::Out(true), 4, 2), (Pid::Out(false), 4, 2), (Pid::Out(true), 4, 2)],
        "toggle flips per packet, across the frame boundary too");
    assert_eq!(st.borrow().out_data, payload);
}

#[test]
fn host_hs_qtd_periodic_iso_multi3_frame_list_slots_continue_qtd_chain() {
    // HS + descriptor DMA: the frame-list slot (chan_bit) gates, MultiCnt 3 issues
    // three packets of QTD0 in that slot, the next slot continues with QTD1
    let payload: Vec<u8> = (0..48).collect();
    let st = peer_with(&payload);
    let mut b = Bench::host_peer_bench_hs(st.clone());
    b.fl_setup(0, FLBASE); // DescDMA + PerSchedEna + 8 entries
    b.qtd_write(0, qtd_in_word(24, false), QBUF_A);
    b.qtd_write(1, qtd_in_word(24, true), QBUF_B);
    let start = b.hfnum_fr() + 2;
    for i in 0..2 { b.fl_write((start + i) % 8, 1); }
    b.host_program_qtd(1, 8 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPDIR | hcchar::EPTYPE_ISO << hcchar::EPTYPE_SHIFT | 3 << hcchar::DEVADDR_SHIFT | 3 << hcchar::EC_SHIFT,
        Bench::qtd_tsiz(1), 0);
    let mut frames = Vec::new();
    for i in 0..6 {
        assert!(b.until(10_000, |b| { let _ = b; st.borrow().tokens.len() > i }), "iso packet {i} issued");
        frames.push(b.hfnum_fr());
    }
    assert_eq!(frames, vec![start, start, start, start + 1, start + 1, start + 1],
        "QTD0's three packets in the first list slot, QTD1's in the next: {frames:?}");
    assert!(b.until(10_000, |b| b.rd(hc_reg(1, 0x08)) & hcint::CHHLTD != 0), "halt at the eol QTD, HCINT1={:#x}", b.rd(hc_reg(1, 0x08)));
    assert_eq!(token_kinds(&st), vec![(Pid::In(false), 3, 1); 6], "isochronous packets stay DATA0 across QTDs");
    let mut a = [0u8; 24]; let mut c = [0u8; 24];
    b.mem.read(QBUF_A, &mut a).unwrap(); b.mem.read(QBUF_B, &mut c).unwrap();
    assert_eq!(a.to_vec(), payload[..24].to_vec(), "first QTD scattered in the first slot");
    assert_eq!(c.to_vec(), payload[24..].to_vec(), "second QTD scattered in the next slot");
    for idx in 0..2 {
        let (word, _) = b.qtd_read(idx);
        assert_eq!(word & qtd::ACTIVE, 0, "qtd{idx} written back inactive");
        assert_eq!(word >> qtd::STATUS_SHIFT & 3, qtd::STATUS_SUCCESS, "qtd{idx} success writeback");
    }
}
