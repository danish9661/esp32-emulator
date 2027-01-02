//! The USB 2.0 On-The-Go controller: Synopsys' DesignWare Hi-Speed USB 2.0 OTG core (DWC2) as a
//! device with buffer DMA, as the ESP32-P4's high-speed port (0x50000000, UTMI+ PHY) has it and
//! the ESP32-S3's full-speed port (0x60080000) has a smaller copy of it, and the cable to a host
//! (`link`).
//!
//! Registers: IDF v5.5.3 components/soc/esp32p4/include/soc/usb_dwc_struct.h (the v4.30a HS
//! instance) and hal/esp32p4/include/hal/usb_dwc_ll.h; bit names and what the driver expects of
//! them: TinyUSB 0.21.0~2 (the `espressif__tinyusb` component) src/portable/synopsys/dwc2/
//! dwc2_type.h, dwc2_common.c and dcd_dwc2.c. What differs between instances is `Dwc2Config`.
//!
//! The core answers transactions the link asks of it (a SETUP, an IN token, an OUT data packet)
//! at once from its endpoint registers; the link decides when they happen. With `GAHBCFG.DMAEN`
//! set the payload moves through DMA (buffer DMA mode, as TinyUSB programs the P4's HS core);
//! with it clear the core is in slave (FIFO) mode, as TinyUSB programs the S2/S3's FS core and
//! Arduino-ESP32's TinyUSB path: OUT packets land in the shared RxFIFO behind GRXSTSP status
//! words (packet status 6 SETUP_RX, 2 RX_DATA, 3 RX_COMPLETE, 4 SETUP_DONE; `GINTSTS.RXFLVL`
//! while the status FIFO is non-empty) and are read back from the data FIFO at 0x1000, IN packets
//! are pushed into the per-endpoint TX FIFOs by writing 0x1000 + ep*0x1000 (TinyUSB's
//! `fifo[epnum]`) and `DTXFSTS`/`DIEPINT.TXFE` report the space left (the TXFE refill interrupt
//! through `DIEPEMPMSK`). FIFO sizing registers (`GRXFSIZ`, `GNPTXFSIZ`, `DIEPTXFn`) are stored
//! and bound the queued bytes and the RX backpressure.
//!
//! Host mode (`GUSBCFG.FHMOD`): the host window at 0x400-0x5fc (IDF v5.5.4
//! `components/soc/esp32s3/include/soc/usb_dwc_struct.h:1096-1109`) carries HCFG/HFIR/HFNUM,
//! HAINT/HAINTMSK, the HPRT port state machine (power on, connect detect, a bus reset held at
//! least the 50 ms of USB 2.0 TDRSTR, then PrtEna/PrtEnChng at PrtSpd; suspend and resume) and
//! host channels 0-7's HCCHAR/HCINT/HCINTMSK/HCTSIZ/HCDMA (0x20 stride, struct.h host channel
//! array; OTG_NUM_HOST_CHAN 8, usb_dwc_cfg.h:40), with PRTINT/HCHINT raised in GINTSTS
//! (struct.h:162-163) and HAINT the OR of the enabled channels' summaries. The downstream
//! device hangs on the `UsbHostPeer` slot installed by `set_host_peer` (the `link` cable's peer
//! is a *host*, the wrong end for tokens; the older `set_host_device(Option<Speed>)` slot
//! installs only presence/speed for the port machine and clears any peer). The host scheduler
//! issues one packet per tick-budget step, round-robin over the enabled channels (see
//! `host_sched_step`): a port with no device never enables, a peer that never answers halts
//! that channel bounded retries later with `CHHLTD|XACTERR`, and a vanished device likewise —
//! a completion is never faked. In DMA mode (`GAHBCFG.DMAEN`) packet payloads move through
//! HCDMAn; in slave mode (DMAEN clear) OUT/SETUP packets are popped from the DFIFO staging the
//! guest wrote (DFIFO0 for channel 0, the shared non-periodic TX FIFO port) and IN packets
//! land in the shared RX FIFO behind host GRXSTSP status words (see `host_rxsts`), read back
//! from DFIFO0. Periodic (isochronous/interrupt) channels are gated by `HCFG.PerSchedEna`
//! and HCCHAR.OddFrm against HFNUM (see `host_periodic_ready`); with descriptor DMA
//! enabled (`HCFG.DescDMA`) and a frame list at `HFLBADDR`, the frame-list slot for the
//! current HFNUM (see `host_frame_list_due`) gates them instead of the OddFrm parity.
//! A high-speed periodic channel without a split may also carry a MultiCnt
//! (HCCHAR.EC[21:20], see `hcchar`): up to that many packets issue in one
//! (micro)frame slot before the next slot is armed.
//! In descriptor-DMA mode (`HCFG.DescDMA`, IDF v5.5.4 hal/esp32p4/include/hal/usb_dwc_ll.h:
//! 442-444) an active head QTD at HCDMAn's list address runs as a scatter/gather chain
//! (see `qtd` and `host_qtd_complete`); HCSPLT split transactions and HS bulk-OUT PING
//! tokens wrap the scheduler's packets (see `hcsplt`, `Pid::Ping`/`Pid::SplitStart`).
pub mod link;
pub mod msc_peer;
pub use link::{BusEvent, Completion, Handshake, InReply, LinkFault, LinkStats, Outcome, PortStatus, Request, Speed, UsbFunction, UsbLink, UsbTiming};
pub use msc_peer::{DiskImage, MemoryDisk, MscPeer, BLOCK_SIZE as MSC_BLOCK_SIZE};
use crate::device::{Device, WriteEffect};
use crate::regram::RegRam;
use emu_core::ClockDomain;
use std::collections::VecDeque;

/// The memory the core's DMA reaches, as the SDMMC host's IDMAC sees it.
pub use crate::sdmmc::SdmmcMemory as DmaMemory;

/// What differs between the instances of the core.
#[derive(Clone, Copy, Debug)]
pub struct Dwc2Config {
    /// GSNPSID, GHWCFG1-4
    pub gsnpsid: u32,
    pub ghwcfg: [u32; 4],
    /// device OUT endpoints, endpoint 0 included (OTG_NUM_EPS + 1)
    pub eps: usize,
    /// device IN endpoints, endpoint 0 included (OTG_NUM_IN_EPS); IN endpoints past them, like
    /// endpoints past `eps`, read 0 and drop writes, and their TX FIFO registers too
    pub in_eps: usize,
    /// width of DxEPTSIZn.XferSize and PktCnt (OTG_TRANS_COUNT_WIDTH, OTG_PACKET_COUNT_WIDTH)
    pub xfer_bits: u32,
    pub pkt_bits: u32,
    /// the FIFO RAM in 32-bit words (OTG_DFIFO_DEPTH)
    pub fifo_words: u32,
    /// each TX FIFO's reset depth in words (OTG_TX_DINEP_DFIFO_DEPTH_n)
    pub tx_fifo_words: u32,
    /// UTMI+ high-speed PHY
    pub high_speed: bool,
    /// the clock `tick` counts
    pub hz: u64,
}

/// v4.30a, the version `usb_dwc_ll_grstctl_core_soft_reset` changes its reset sequence from
/// (IDF v5.5.3 hal/esp32p4/include/hal/usb_dwc_ll.h, USB_DWC_CORE_REG_GSNPSID_4_20a).
pub const GSNPSID_4_20A: u32 = 0x4F54_420A;

impl Dwc2Config {
    /// The ESP32-P4's HS instance: GSNPSID 4.30a (usb_dwc_struct.h, hal/usb_dwc_hal.c), GHWCFG1-4
    /// as TinyUSB 0.21.0~2 recorded them from silicon (dwc2_info.py, `ESP32-P4`), the counter
    /// widths, endpoints and FIFO RAM of soc/esp32p4/register/hw_ver1/soc/usb_dwc_cfg.h
    /// (OTG20_TRANS_COUNT_WIDTH 17, OTG20_PACKET_COUNT_WIDTH 8, OTG20_NUM_EPS 15, OTG20_NUM_IN_EPS 8,
    /// OTG20_DFIFO_DEPTH 1024; GHWCFG4.INEps 7 agrees). See docs/esp32p4.md, "USB".
    pub const fn esp32p4_hs(hz: u64) -> Self {
        Dwc2Config { gsnpsid: 0x4F54_430A, ghwcfg: [0, 0x215F_FFD0, 0x0380_5EB5, 0xDFF1_A030], eps: 16, in_eps: 8, xfer_bits: 17, pkt_bits: 8,
                     fifo_words: 1024, tx_fifo_words: 512, high_speed: true, hz }
    }

    /// The ESP32-S3's FS instance: GSNPSID 4.00a (IDF v5.5.4 hal/usb_dwc_hal.c accepts it as
    /// CORE_REG_GSNPSID_4_00a), GHWCFG1-4 as TinyUSB 0.21.0~6 recorded them from silicon
    /// (dwc2_info.py, `ESP32-S2/S3`), the counter widths, endpoints and FIFO RAM of IDF v5.5.4
    /// components/soc/esp32s3/include/soc/usb_dwc_cfg.h (OTG_TRANS_COUNT_WIDTH 16,
    /// OTG_PACKET_COUNT_WIDTH 7, OTG_NUM_EPS 6, OTG_NUM_IN_EPS 5, OTG_DFIFO_DEPTH 256,
    /// OTG_TX_DINEP_DFIFO_DEPTH_n 256; GHWCFG2.NumDevEps 6 and GHWCFG4.INEps 4 agree), the
    /// full-speed PHY (OTG_HSPHY_INTERFACE 0, OTG_FSPHY_INTERFACE 1).
    pub const fn esp32s3_fs(hz: u64) -> Self {
        Dwc2Config { gsnpsid: 0x4F54_400A, ghwcfg: [0, 0x224D_D930, 0x00C8_04B5, 0xD3F0_A030], eps: 7, in_eps: 5, xfer_bits: 16, pkt_bits: 7,
                     fifo_words: 256, tx_fifo_words: 256, high_speed: false, hz }
    }
}

/// Register offsets (usb_dwc_struct.h).
pub mod reg {
    pub const GOTGCTL: u32 = 0x000; pub const GOTGINT: u32 = 0x004; pub const GAHBCFG: u32 = 0x008; pub const GUSBCFG: u32 = 0x00c;
    pub const GRSTCTL: u32 = 0x010; pub const GINTSTS: u32 = 0x014; pub const GINTMSK: u32 = 0x018; pub const GRXSTSR: u32 = 0x01c;
    pub const GRXSTSP: u32 = 0x020; pub const GRXFSIZ: u32 = 0x024; pub const GNPTXFSIZ: u32 = 0x028; pub const GNPTXSTS: u32 = 0x02c;
    pub const GSNPSID: u32 = 0x040; pub const GHWCFG1: u32 = 0x044; pub const GHWCFG4: u32 = 0x050; pub const GDFIFOCFG: u32 = 0x05c;
    pub const DIEPTXF1: u32 = 0x104;
    /// HPTXFSIZ (0x100; usb_dwc_struct.h:351-357 ptxfstaddr/ptxfsize, layout :1090) sizes the
    /// host periodic TX FIFO; HPTXSTS (0x410, struct.h:402-409, layout :1100) reports its space.
    pub const HPTXFSIZ: u32 = 0x100; pub const HPTXSTS: u32 = 0x410;
    /// HFLBADDR (0x41c; struct.h:427-432, layout :1103): descriptor-DMA frame-list base.
    pub const HFLBADDR: u32 = 0x41c;
    /// Host window (usb_dwc_struct.h:1096-1109): HCFG/HFIR/HFNUM at 0x400, HAINT at 0x414, HPRT
    /// at 0x440, host channels 0-7 at 0x500 + 0x20 n (HCCHAR +0, HCSPLT +4, HCINT +8, HCINTMSK
    /// +0xc, HCTSIZ +0x10, HCDMA +0x14; struct.h:1028-1033 and the host channel array that
    /// follows it; OTG_NUM_HOST_CHAN 8 in usb_dwc_cfg.h:40). HCSPLT (+4) is per-channel state
    /// (`hcsplt` module; the field exists only in the esp32p4 struct, its host channel array
    /// at :1235 — the S3 struct has a reserved word there, :1029, FS only); the remaining
    /// reserved slots keep RAM storage.
    pub const HCFG: u32 = 0x400; pub const HFIR: u32 = 0x404; pub const HFNUM: u32 = 0x408;
    pub const HAINT: u32 = 0x414; pub const HAINTMSK: u32 = 0x418; pub const HPRT: u32 = 0x440;
    pub const HC0: u32 = 0x500; pub const HC_STRIDE: u32 = 0x20; pub const NUM_HOST_CHAN: usize = 8;
    pub const HCCHAR0: u32 = 0x500; pub const HCINT0: u32 = 0x508; pub const HCINTMSK0: u32 = 0x50c;
    pub const HCTSIZ0: u32 = 0x510; pub const HCDMA0: u32 = 0x514;
    pub const DCFG: u32 = 0x800; pub const DCTL: u32 = 0x804; pub const DSTS: u32 = 0x808; pub const DIEPMSK: u32 = 0x810;
    pub const DOEPMSK: u32 = 0x814; pub const DAINT: u32 = 0x818; pub const DAINTMSK: u32 = 0x81c; pub const DIEPEMPMSK: u32 = 0x834;
    pub const DEACHINT: u32 = 0x838;
    /// IN endpoint n at 0x900 + 0x20 n, OUT endpoint n at 0xB00 + 0x20 n: CTL, INT, TSIZ, DMA, (IN) DTXFSTS, DMAB
    pub const DIEP0: u32 = 0x900; pub const DOEP0: u32 = 0xb00; pub const EP_STRIDE: u32 = 0x20;
    /// Data FIFOs: endpoint n's at 0x1000 + 0x1000 n (TinyUSB `fifo[epnum]`; word accesses only,
    /// the pointer auto-shifts). FIFO 0 reads are the shared RxFIFO's words, writes to FIFO n are
    /// IN endpoint n's TX FIFO.
    pub const DFIFO0: u32 = 0x1000; pub const DFIFO_STRIDE: u32 = 0x1000;
    pub const EPCTL: u32 = 0x00; pub const EPINT: u32 = 0x08; pub const EPTSIZ: u32 = 0x10; pub const EPDMA: u32 = 0x14; pub const DTXFSTS: u32 = 0x18; pub const EPDMAB: u32 = 0x1c;
    pub const PCGCCTL: u32 = 0xe00;
}

/// GOTGCTL: the overrides of the session signals, the connector ID and the session-valid inputs.
pub mod gotgctl {
    pub const VBVALOEN: u32 = 1 << 2; pub const VBVALOVAL: u32 = 1 << 3; pub const AVALOEN: u32 = 1 << 4; pub const AVALOVAL: u32 = 1 << 5;
    pub const BVALOEN: u32 = 1 << 6; pub const BVALOVAL: u32 = 1 << 7; pub const CIDSTS: u32 = 1 << 16; pub const ASVLD: u32 = 1 << 18;
    pub const BSESVLD: u32 = 1 << 19; pub const OTGVER: u32 = 1 << 20;
    /// read/write: SRQ (1) up to EHEN (12), DBNCEFLTRBYPASS (15), OTGVER (20)
    pub const RW: u32 = 0x1ffe | 1 << 15 | OTGVER;
}
/// GOTGINT.SEDET: session end detected (B-session valid fell).
pub const GOTGINT_SEDET: u32 = 1 << 2;
pub const GAHBCFG_GINT: u32 = 1 << 0;
pub const GAHBCFG_DMAEN: u32 = 1 << 5;
/// GUSBCFG: the PHY selection survives a core soft reset; FHMOD forces host mode, FDMOD device mode.
pub mod gusbcfg {
    pub const PHYIF16: u32 = 1 << 3; pub const ULPI_UTMI_SEL: u32 = 1 << 4; pub const FSINTF: u32 = 1 << 5; pub const PHYSEL: u32 = 1 << 6;
    pub const DDRSEL: u32 = 1 << 7; pub const PHYLPCS: u32 = 1 << 15; pub const FHMOD: u32 = 1 << 29; pub const FDMOD: u32 = 1 << 30;
    pub const KEPT: u32 = PHYIF16 | ULPI_UTMI_SEL | FSINTF | PHYSEL | DDRSEL | PHYLPCS;
}
/// GRSTCTL: core soft reset, FIFO flushes (self-clearing), CSRSTDONE (write 1 to clear, from 4.20a), AHB idle.
pub mod grstctl {
    pub const CSRST: u32 = 1 << 0; pub const HSRST: u32 = 1 << 1; pub const FCRST: u32 = 1 << 2; pub const RXFFLSH: u32 = 1 << 4;
    pub const TXFFLSH: u32 = 1 << 5; pub const TXFNUM: u32 = 0x1f << 6; pub const CSRSTDONE: u32 = 1 << 29; pub const AHBIDL: u32 = 1 << 31;
}
/// GINTSTS / GINTMSK bits.
pub mod gint {
    pub const OTGINT: u32 = 1 << 2; pub const SOF: u32 = 1 << 3; pub const RXFLVL: u32 = 1 << 4; pub const NPTXFEMP: u32 = 1 << 5;
    pub const GINAKEFF: u32 = 1 << 6; pub const BOUTNAKEFF: u32 = 1 << 7;
    pub const ESUSP: u32 = 1 << 10; pub const USBSUSP: u32 = 1 << 11; pub const USBRST: u32 = 1 << 12; pub const ENUMDNE: u32 = 1 << 13;
    pub const IEPINT: u32 = 1 << 18; pub const OEPINT: u32 = 1 << 19; pub const RSTDET: u32 = 1 << 23;
    /// host mode (usb_dwc_struct.h:138,162-163,167): CURMOD, and PRTINT/HCHINT as levels over
    /// the HPRT/HCINT interrupt bits (cleared there, not by writing GINTSTS), DISCONNINT latched
    pub const CURMOD: u32 = 1; pub const PRTINT: u32 = 1 << 24; pub const HCHINT: u32 = 1 << 25; pub const DISCONNINT: u32 = 1 << 29;
    /// PTXFEMP (usb_dwc_ll.h:44): periodic TX FIFO empty, the periodic twin of NPTXFEMP (ll:62)
    pub const PTXFEMP: u32 = 1 << 26;
    pub const SRQINT: u32 = 1 << 30;
    pub const WKUINT: u32 = 1 << 31;
    /// the latched bits software clears by writing 1: MMIS, SOF, ESUSP to EOPF, IISOIXFR to RSTDET, CIDSCHG to WKUINT
    pub const W1C: u32 = 1 << 1 | SOF | 0x3f << 10 | 0xf << 20 | 0xf << 28;
}
/// DCFG: device speed (0 high, 1 full on a HS PHY, 3 full at 48 MHz), address.
pub const DCFG_DSPD: u32 = 3;
pub const DCFG_DAD_SHIFT: u32 = 4;
/// DCTL: remote wakeup signalling, soft disconnect, the global NAK status and strobes.
pub mod dctl {
    pub const RWUSIG: u32 = 1 << 0; pub const SDIS: u32 = 1 << 1; pub const GINSTS: u32 = 1 << 2; pub const GONSTS: u32 = 1 << 3;
    pub const SGINAK: u32 = 1 << 7; pub const CGINAK: u32 = 1 << 8; pub const SGONAK: u32 = 1 << 9; pub const CGONAK: u32 = 1 << 10;
    pub const POPRGDNE: u32 = 1 << 11;
    /// read/write: RWUSIG, SDIS, TCTL (6:4), POPRGDNE, GMC (14:13), IGNRFRMNUM (15), NAKONBBLE, ENCONTONBNA
    pub const RW: u32 = RWUSIG | SDIS | 7 << 4 | POPRGDNE | 3 << 13 | 7 << 15;
}
/// DxEPCTLn bits.
pub mod epctl {
    pub const MPSIZ: u32 = 0x7ff; pub const USBAEP: u32 = 1 << 15; pub const DPID: u32 = 1 << 16; pub const NAKSTS: u32 = 1 << 17;
    pub const EPTYP: u32 = 3 << 18; pub const SNPM: u32 = 1 << 20; pub const STALL: u32 = 1 << 21; pub const TXFNUM: u32 = 0xf << 22;
    pub const CNAK: u32 = 1 << 26; pub const SNAK: u32 = 1 << 27; pub const SD0PID: u32 = 1 << 28; pub const SD1PID: u32 = 1 << 29;
    pub const EPDIS: u32 = 1 << 30; pub const EPENA: u32 = 1 << 31;
    pub const EPTYP_ISO: u32 = 1 << 18;
}
/// DIEPINTn / DOEPINTn bits.
pub mod epint {
    pub const XFRC: u32 = 1 << 0; pub const EPDISD: u32 = 1 << 1; pub const AHBERR: u32 = 1 << 2; pub const SETUP: u32 = 1 << 3;
    pub const OTEPDIS: u32 = 1 << 4; pub const INEPNE: u32 = 1 << 6; pub const B2BSTUP: u32 = 1 << 6; pub const TXFE: u32 = 1 << 7;
    pub const BBLEERR: u32 = 1 << 12; pub const NAK: u32 = 1 << 13; pub const STPKTRX: u32 = 1 << 15;
}
/// GRXSTSP.PktSts (dwc2_type.h): the status words the shared RxFIFO reports in slave mode.
pub mod rxsts {
    pub const GLOBAL_OUT_NAK: u32 = 1; pub const RX_DATA: u32 = 2; pub const RX_COMPLETE: u32 = 3;
    pub const SETUP_DONE: u32 = 4; pub const SETUP_RX: u32 = 6;
}
/// Host GRXSTSP.PktSts: the same register (usb_dwc_struct.h:225-236: ChNum 3:0, BCnt 14:4,
/// DPID 16:15 (0 DATA0, 2 DATA1), PktSts 20:17, FN 24:21) carries these codes in host mode
/// (dwc2_type.h:163-169 host entries) — IN data received / IN transfer complete / data-toggle
/// error / channel halted. They are not the device codes above (SETUP_RX/SETUP_DONE have no
/// host meaning here, and 2/3 name IN packets, not OUT packets), so host status words are
/// built only from this module and never raise device DOEPINT0 SETUP/STPKTRX.
pub mod host_rxsts {
    pub const IN_DATA: u32 = 2; pub const IN_COMPLETE: u32 = 3;
    pub const DATA_TOGGLE_ERR: u32 = 5; pub const CHANNEL_HALTED: u32 = 7;
}
/// HCFG (usb_dwc_struct.h:369-380): the FS/LS clock select and support, the 32 kHz suspend
/// enable, RESVALID, descriptor DMA, the frame-list length and the periodic schedule enable.
pub mod hcfg {
    pub const FSLSPCLKSEL: u32 = 3; pub const FSLS_SUPP_ONLY: u32 = 1 << 2;
    /// read/write storage: FSLSPClkSel, FSLSSupp, ENA32KhzSusp (7), ResValid (15:8), DescDMA
    /// (23), FRListEn (25:24), PerSchedEna (26), ModeChTimEn (31)
    pub const RW: u32 = 0x8780_ff87;
    pub const DESC_DMA: u32 = 1 << 23; pub const FR_LIST_EN: u32 = 3 << 24; pub const PER_SCHED_ENA: u32 = 1 << 26;
    /// FRListEn (25:24, struct.h:369-380) frame-list length encoding
    /// (usb_dwc_ll_hcfg_set_num_frame_list_entries, usb_dwc_ll.h:398-419): 0=8, 1=16, 2=32, 3=64 entries
    pub const FR_LIST_SHIFT: u32 = 24;
}
/// Descriptor-DMA frame-list entry (one 32-bit word per (micro)frame slot in the list at
/// HFLBADDR, struct.h:427-432; base set by usb_dwc_ll_hflbaddr_set_base_addr, ll:529-531,
/// 512-byte aligned; length by FRListEn, ll:398-419): a host-channel bitmask — bit `ch` set
/// schedules channel `ch` in that slot. Sourced from the frame-list writers (no entry struct
/// exists in esp32s3/esp32p4/s2 usb_dwc_ll.h or usb_dwc_struct.h, nor in TinyUSB dwc2_type.h —
/// machine-wide search 2026-12-13: IDF v5.5.4 tree, Arduino-ESP32 3.3.10 libs (these headers
/// byte-identical), pico-sdk TinyUSB copies, QEMU dwc2-regs.h, ESP32-S3 TRM v1.8 ch.32; all
/// define only HFLBADDR/FRListEn, zero entry-layout hits): IDF v5.5.4 hal/usb_dwc_hal.c
/// schedules a periodic channel with `periodic_frame_list[index] |= 1 << chan_idx` (:383-386),
/// unschedules with `&= ~(1 << chan_idx)` (:326-328), hcd_dwc.c zeroing the list first
/// (:1007,1415,1566); mainline Linux dwc2_update_frame_list writes the identical
/// `frame_list[j] |= 1 << hc_num` (drivers/usb/dwc2/hcd_ddma.c:200-234). SCHED_INFO is not an
/// entry field — it is the per-channel HCTSIZn.XferSize[7:0] pattern
/// (usb_dwc_ll_hctsiz_set_sched_info; S3 FS ll:824-837 ignores tokens/offset and forces 0xFF,
/// P4 ll:859-888 computes it), and the walk does not gate on it. The earlier modelled
/// VALID(31)/CHNL(30:27)/SCHED_INFO(26:19) entry layout is gone: no writer produced it, and
/// an IDF/Linux-programmed list never matched it. Descriptor DMA itself is HCFG.DescDMA
/// (usb_dwc_ll_hcfg_en_scatt_gatt_dma, ll:418-421).
pub mod frlist {
    /// The entry bit scheduling host channel `ch` (HAL `1 << chan_idx`, hal.c:386).
    pub const fn chan_bit(ch: usize) -> u32 { 1 << ch }
}
/// Scatter/gather QTD (Queue Transfer Descriptor), 64 bits in guest DMA memory: word 0 is
/// `buffer_status_val`, word 1 the buffer pointer (IDF v5.5.4
/// hal/esp32p4/include/hal/usb_dwc_ll.h:120-167; the S3 copy is :112-166 and its setters
/// :890-977, the P4 setters :941-1028). Word 0 by flavour: in_non_iso xfer_size 16:0 (17 bits),
/// aqtd_offset 22:17, aqtd_valid 23, intr_cplt 25, eol 26, rx_status 29:28, active 31
/// (ll:122-133); in_iso xfer_size 11:0 (12 bits), intr_cplt 25, rx_status 29:28, active 31
/// (ll:135-142); out_non_iso xfer_size 16:0, is_setup 24, intr_cplt 25, eol 26, tx_status
/// 29:28, active 31 (ll:144-153; ll:985 sets is_setup for a control setup packet); out_iso
/// like in_iso with eol 26 (ll:155-163). The setters zero word 0, set xfer_size, intr_cplt+eol
/// when halt-on-complete, then active=1 (usb_dwc_ll_qtd_set_in ll:956-966, _set_out
/// ll:979-992); a NULL QTD is all-zero (usb_dwc_ll_qtd_set_null ll:1002-1006). On completion
/// the core clears active and writes status + remaining xfer_size back (software reads them
/// via usb_dwc_ll_qtd_get_status ll:1017-1028, statuses ll:941-945: 0 success, 1 packet
/// error, 3 AHB error; NOT_EXECUTED 4 is just "active still set"). The list is 512-byte
/// aligned (ll:30) at HCDMAn[31:9] with the current index in HCDMAn[8:3] (6 bits, 64 entries;
/// usb_dwc_ll_hcdma_set_qtd_list_addr ll:893-906, _get_cur_qtd_idx ll:908-912) and its length
/// NTD+1 in HCTSIZn.xfersize[15:8] (usb_dwc_ll_hctsiz_set_qtd_list_len ll:824-832;
/// xfersize[7:0] is SCHED_INFO, ll:802,853-888). There is no per-channel QTD-mode bit in the
/// ll or struct headers — descriptor DMA is the global HCFG.DescDMA (ll:442-444; HCFG
/// descdma at bit 23, esp32s3 usb_dwc_struct.h:369-383) — so this model enters QTD mode on a
/// channel whose head QTD is active (the setters' mark) and keeps the HCDMAn buffer path when
/// it is not, which is exactly the buffer programmes the frame-list tests ran under DescDMA.
pub mod qtd {
    pub const XFER_MASK_NONISO: u32 = 0x1_ffff; pub const XFER_MASK_ISO: u32 = 0xfff;
    pub const IS_SETUP: u32 = 1 << 24; pub const INTR_CPLT: u32 = 1 << 25; pub const EOL: u32 = 1 << 26;
    pub const STATUS_SHIFT: u32 = 28; pub const STATUS_MASK: u32 = 3 << STATUS_SHIFT; pub const ACTIVE: u32 = 1 << 31;
    pub const NTD_SHIFT: u32 = 8; pub const NTD_MASK: u32 = 0xff << NTD_SHIFT;
    pub const LIST_BASE_MASK: u32 = !0x1ff; pub const IDX_SHIFT: u32 = 3; pub const IDX_MASK: u32 = 0x3f << IDX_SHIFT;
    /// 512-byte list (ll:30), 8 bytes per QTD, 6-bit index (ll:902): at most 64 entries walked.
    pub const MAX_ENTRIES: u32 = 64;
    pub const STATUS_SUCCESS: u32 = 0; pub const STATUS_PKTERR: u32 = 1; pub const STATUS_BUFFER: u32 = 3;
    pub const STATUS_NOT_EXECUTED: u32 = 4;
}
/// HFIR (struct.h:387-388): frame interval in PHY clocks (IDF's usb_dwc_ll_hfir_set_frame_interval
/// writes 48000 at full speed, 6000 at low speed, hal/esp32s3/include/hal/usb_dwc_ll.h:453-464).
pub const HFIR_FRINT: u32 = 0xffff; pub const HFIR_RLDCTRL: u32 = 1 << 16;
/// HPRT, the root port (struct.h:436-449). The W1C bits are CONNDET/ENA/ENCHNG/OVRCURRCHNG
/// (USB_DWC_LL_HPRT_W1C_MSK 0x2e, usb_dwc_ll.h:77), and CONNDET/ENCHNG/OVRCURRCHNG OR into
/// GINTSTS.PRTINT (usb_dwc_ll.h:79-81); every ll write preserves the W1C bits by masking them
/// out, so a written 1 is the only way to clear them (ENA written 1 disables the port,
/// usb_dwc_ll_hprt_port_dis, usb_dwc_ll.h:643-649).
pub mod hprt {
    pub const CONNSTS: u32 = 1; pub const CONNDET: u32 = 1 << 1; pub const ENA: u32 = 1 << 2; pub const ENCHNG: u32 = 1 << 3;
    pub const OVRCURRACT: u32 = 1 << 4; pub const OVRCURRCHNG: u32 = 1 << 5; pub const RES: u32 = 1 << 6; pub const SUSP: u32 = 1 << 7;
    pub const RST: u32 = 1 << 8; pub const LNSTS_SHIFT: u32 = 9; pub const PWR: u32 = 1 << 12;
    pub const TSTCTL_SHIFT: u32 = 13; pub const SPD_SHIFT: u32 = 17;
    pub const W1C: u32 = 0x2e;
    /// PrtLnSts encodings used here: SE0 under reset or suspend, J (FS/HS idle) otherwise, SE0 unpowered
    pub const LNSTS_SE0: u32 = 0; pub const LNSTS_J: u32 = 2;
}
/// HCCHARn (struct.h:457-467: MPSiz 10:0, EPNum 14:11, EPDir 15, LSPDDev 17, EPType 19:18,
/// EC 21:20, DevAddr 28:22, OddFrm 29, ChDis 30, ChEna 31). ChEna is set by software (ll:678-683)
/// and cleared by the core on halt/complete; ChDis is a strobe whose write halts the channel
/// (ll:688-691), taking precedence over a ChEna written in the same read-modify-write.
/// EC[21:20] is dual-meaning: `ec` in both IDF structs (esp32p4
/// soc/usb_dwc_struct.h:539, esp32s3 :463), named `err_multi_count` in TinyUSB's
/// dwc2_type.h:425 ("Error (splitEn = 1) / Multi (SplitEn = 0) count", bits 20..21) and
/// `HCCHAR_MULTICNT_MASK (0x3 << 20)` in QEMU's dwc2-regs.h:761-762. With SpltEna clear
/// it is MultiCnt, the number of packets a periodic channel issues per (micro)frame
/// (mainline Linux dwc2: `ec_mc = chan->multi_count` for non-split, qh maxp_mult 1..3,
/// written to HCCHAR_MULTICNT in dwc2_hc_start_transfer{,_ddma}; 0 is reserved in the
/// databook, and the ll hcchar_init never sets the field, esp32p4 ll:759-767, so 0 is
/// modelled as the one-packet default). With SpltEna set the same bits are the split
/// error count and no multi-packet budget applies. Distinct from HCTSIZn's SCHED_INFO
/// (XferSize[7:0], the HS microframe bitmap, esp32p4 ll:859-888 tokens_per_frame
/// patterns) and from PktCnt[28:19] (struct.h esp32p4:604-605, the transfer's total
/// packet count, decremented per packet by `host_tsiz_dec`).
pub mod hcchar {
    pub const MPSIZ: u32 = 0x7ff; pub const EPNUM_SHIFT: u32 = 11; pub const EPDIR: u32 = 1 << 15;
    pub const LSPDEV: u32 = 1 << 17; pub const EPTYPE_SHIFT: u32 = 18; pub const EC_SHIFT: u32 = 20;
    /// EC[21:20] as MultiCnt when HCSPLTn.SpltEna is clear (see module doc); EC_SHIFT when set.
    pub const MULTICNT_SHIFT: u32 = EC_SHIFT;
    pub const DEVADDR_SHIFT: u32 = 22; pub const ODDFRM: u32 = 1 << 29; pub const CHDIS: u32 = 1 << 30; pub const CHENA: u32 = 1 << 31;
    /// the stored fields (ENA sticky-set, DIS strobe): MPSiz, EPNum, EPDir, LSPDDev, EPType, EC, DevAddr, OddFrm
    pub const RW: u32 = MPSIZ | 0xf << EPNUM_SHIFT | EPDIR | LSPDEV | 3 << EPTYPE_SHIFT | 3 << EC_SHIFT | 0x7f << DEVADDR_SHIFT | ODDFRM;
    /// EPType field values (19:18): control, isochronous, bulk, interrupt.
    pub const EPTYPE_CONTROL: u32 = 0; pub const EPTYPE_ISO: u32 = 1; pub const EPTYPE_BULK: u32 = 2; pub const EPTYPE_INTR: u32 = 3;
}
/// HCSPLTn (esp32p4 usb_dwc_struct.h:548-558, host channel +4 at :1235): PrtAddr 6:0 (the hub
/// port), HubAddr 13:7, XactPos 15:14 (start/middle/end position bits, carried verbatim — the
/// meanings are guest-programmed), CompSplt 16 (this activation is the complete-split),
/// SpltEna 31 (split transaction enable). The low-speed-behind-hub select is HCCHARn.LSPDDev
/// (bit 17, esp32p4 struct.h:537), already in `hcchar::RW`. No ll setter for HCSPLTn exists in
/// the IDF v5.5.4 tree (grep over hal/esp32p4 and usb_dwc_hal.c: 0 hits for `hcsplt`), and the
/// S3 struct keeps only a reserved word at +4 (:1029): fields are sourced, the SSPLIT/CSPLIT
/// invoice around each packet in `host_sched_step` is this model's sequencing.
pub mod hcsplt {
    pub const PRTADDR_SHIFT: u32 = 0; pub const PRTADDR_MASK: u32 = 0x7f << PRTADDR_SHIFT;
    pub const HUBADDR_SHIFT: u32 = 7; pub const HUBADDR_MASK: u32 = 0x7f << HUBADDR_SHIFT;
    pub const XACTPOS_SHIFT: u32 = 14; pub const XACTPOS_MASK: u32 = 3 << XACTPOS_SHIFT;
    pub const COMPSPLT: u32 = 1 << 16; pub const SPLTENA: u32 = 1 << 31;
    pub const RW: u32 = PRTADDR_MASK | HUBADDR_MASK | XACTPOS_MASK | COMPSPLT | SPLTENA;
}
/// HCINTn (struct.h:474-487): write-1-to-clear status (usb_dwc_ll_hcint_read_and_clear_intrs
/// writes the read value back, usb_dwc_ll.h:748-754). Raised by the scheduler and the port
/// machine: XFERCOMPL on completion, STALL on a stalled endpoint, XACTERR when retries run
/// out or the device vanishes, AHBERR on a DMA fault, CHHLTD whenever the channel halts.
pub mod hcint {
    pub const XFERCOMPL: u32 = 1; pub const CHHLTD: u32 = 1 << 1; pub const AHBERR: u32 = 1 << 2; pub const STALL: u32 = 1 << 3;
    pub const NAK: u32 = 1 << 4; pub const ACK: u32 = 1 << 5; pub const NYET: u32 = 1 << 6; pub const XACTERR: u32 = 1 << 7;
    pub const BBLEERR: u32 = 1 << 8; pub const FRMOVRUN: u32 = 1 << 9; pub const DATATGLERR: u32 = 1 << 10;
    pub const BNAINTR: u32 = 1 << 11; pub const XCSXACTERR: u32 = 1 << 12; pub const DESCLSTROLL: u32 = 1 << 13;
    pub const W1C: u32 = 0x3fff;
}
/// HCTSIZn (struct.h:516-519): XferSize, PktCnt at 28:19 (the device PKTCNT_SHIFT), PID at
/// 30:29 (0 DATA0, 2 DATA1 as usb_dwc_ll_hctsiz_set_pid stores it, usb_dwc_ll.h:782-789),
/// DoPING at 31. Field widths follow the instance's OTG_TRANS_COUNT_WIDTH /
/// OTG_PACKET_COUNT_WIDTH (usb_dwc_cfg.h:54-55 on the S3: 16 and 7), as DxEPTSIZ does.
pub const HCTSIZ_PID_SHIFT: u32 = 29; pub const HCTSIZ_DOPNG: u32 = 1 << 31;

/// The token the host scheduler issues to the downstream device (`UsbHostPeer::token`).
/// `Setup` is an OUT token whose data packet is the 8-byte setup packet; `Out(data1)` carries
/// a DATA0/DATA1 data packet (`data1` set for DATA1); `In(data1)` asks for a data packet whose
/// PID is that toggle (DATA1 first in a control data stage, `usb_dwc_ll_hctsiz_set_pid`,
/// usb_dwc_ll.h:782-789). `SplitStart`/`SplitComplete` are the hub tokens of a split
/// transaction (see `hcsplt`): the scheduler issues them around each data packet with the
/// hub address, port and transaction position taken verbatim from HCSPLTn (`addr`/`ep` of
/// the token call carry hub/port too), and the peer — in this model the hub+device combined
/// mock behind the one `UsbHostPeer` slot — answers them like the hub's handshake. The
/// fields are sourced (esp32p4 usb_dwc_struct.h:548-558); no ll setter for HCSPLTn exists in
/// the IDF v5.5.4 tree, so the around-each-packet sequencing is modelled here, not ll text.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pid {
    Setup, In(bool), Out(bool),
    /// HS bulk-OUT PING probe (no data packet): issued before an OUT data packet when
    /// HCTSIZn.DoPING is set (usb_dwc_ll_hctsiz_set_dopng, esp32p4 usb_dwc_ll.h:844-847,
    /// OUT only) or the previous packet drew NYET; Ack lets the data packet flow.
    Ping,
    SplitStart { hub: u8, port: u8, xactpos: u8 },
    SplitComplete { hub: u8, port: u8, xactpos: u8, complete: bool },
}

/// The downstream device's answer to a token, mirroring the USB 2.0 handshake flow: `Ack`
/// (packet taken / data returned), `Nak` (retry later), `Stall` (endpoint stalled), `None`
/// (no response at all, as from an absent device), `Nyet` (HS device accepted the packet
/// but cannot take the next yet — HCINT.NYET; esp32p4 usb_dwc_ll.h:837-838).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HostStatus { Ack, Nak, Stall, None, Nyet }

/// A downstream USB device function on the host port, at the token level: the mirror image of
/// `UsbFunction` (the device end a host drives), for the end this core drives as host. The
/// scheduler fills `data` before an `Out`/`Setup` token (the packet to send) and hands an
/// empty buffer of the packet capacity before an `In` token; the returned count is the bytes
/// placed for `In` (clamped to the buffer) and ignored for `Out`/`Setup`, whose packets are
/// atomic. A real device function (or a test mock) implements this; the speed it runs at is
/// given to `Dwc2::set_host_peer`.
pub trait UsbHostPeer {
    fn token(&mut self, pid: Pid, addr: u8, ep: u8, data: &mut [u8]) -> (HostStatus, usize);
}

/// The byte stream behind a [`CdcGadgetPeer`]'s CDC data interface, replacing the built-in
/// OUT→IN echo: `cdc_out` takes a bulk OUT packet's payload (the gadget has ACKed it),
/// `cdc_in` supplies the next bulk IN packet's bytes (an empty Vec makes the gadget NAK).
/// A TCP serial port (`--usb-device cdc-acm:tcp:HOST:PORT`) implements this; the default
/// echo behaviour needs no implementation.
pub trait CdcAcmData {
    fn cdc_out(&mut self, data: &[u8]);
    fn cdc_in(&mut self, max: usize) -> Vec<u8>;
}

/// A virtual USB CDC-ACM device function behind the DWC2 host port: the Rust port of the
/// reference JS gadget (`openhw-usb-cdc-gadget/logic.ts`, emulator branch
/// `agent/usb-virtual-device` a05db9a), token for token. Device/config/string descriptors
/// (VID/PID/serial parameterized, defaults 0x303a/0x4001/`USBHOSTCELL1` at construction in
/// the wasm export), SET_ADDRESS latched until the status stage completes, SET_CONFIGURATION,
/// CDC SET/GET_LINE_CODING and SET_CONTROL_LINE_STATE, bulk OUT echoed back on bulk IN, a
/// wrong address answered with `None`, an unknown endpoint or a stalled control transfer
/// with `Stall`, an empty bulk IN (or the notify endpoint) with `Nak`, and PING/split
/// tokens acked before the address check, exactly as the JS model answers them.
pub struct CdcGadgetPeer {
    vid: u16, pid: u16, mps0: u8, speed: Speed, serial: String,
    addr_now: u8, pending_addr: Option<u8>, configured: bool, config_value: u8,
    line_coding: [u8; 7], dtr: bool, rts: bool,
    ctrl_in: Vec<u8>, ctrl_in_pos: usize, ctrl_out_buf: Vec<u8>, ctrl_out_expect: usize,
    ctrl_out_is_line_coding: bool, ctrl_stall: bool, ctrl_active: bool,
    echo_buf: VecDeque<u8>, rx_count: u64, rx_tail: VecDeque<u8>,
    /// When set, bulk data moves through this instead of the echo buffer (TCP serial).
    data: Option<Box<dyn CdcAcmData>>,
    last_setup: [u8; 8],
    tokens: u64, stalls: u64, in_bytes: u64, out_bytes: u64, resets: u64,
}

fn string_desc(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + s.chars().count() * 2);
    out.push(0); out.push(3);
    for c in s.chars() { out.extend_from_slice(&(c as u16).to_le_bytes()); }
    out[0] = out.len() as u8;
    out
}

impl CdcGadgetPeer {
    /// Bulk OUT endpoint number (CDC data interface), as in the JS gadget.
    pub const BULK_OUT_EP: u8 = 1;
    /// Bulk IN endpoint number (CDC data interface).
    pub const BULK_IN_EP: u8 = 1;
    /// Interrupt notify endpoint number (CDC comm interface, IN only).
    pub const NOTIFY_EP: u8 = 2;

    /// A gadget at device address 0, unconfigured, with the JS defaults for
    /// serial (`USBHOSTCELL1`) and line coding (115200 8N1). `mps0` is EP0's
    /// packet size (the wasm export admits only 8/16/32/64, as the device-mode
    /// cable's submit_control does).
    pub fn new(vid: u16, pid: u16, mps0: u8, speed: Speed) -> Self {
        Self::with_serial(vid, pid, mps0, speed, "USBHOSTCELL1")
    }
    /// As `new`, with an explicit serial string (truncated to 32 characters, as the JS gadget).
    pub fn with_serial(vid: u16, pid: u16, mps0: u8, speed: Speed, serial: &str) -> Self {
        CdcGadgetPeer { vid, pid, mps0, speed, serial: serial.chars().take(32).collect(),
            addr_now: 0, pending_addr: None, configured: false, config_value: 0,
            line_coding: [0x00, 0xc2, 0x01, 0x00, 0x00, 0x00, 0x08], dtr: false, rts: false,
            ctrl_in: Vec::new(), ctrl_in_pos: 0, ctrl_out_buf: Vec::new(), ctrl_out_expect: 0,
            ctrl_out_is_line_coding: false, ctrl_stall: false, ctrl_active: false,
            echo_buf: VecDeque::new(), rx_count: 0, rx_tail: VecDeque::new(), data: None,
            last_setup: [0; 8], tokens: 0, stalls: 0, in_bytes: 0, out_bytes: 0, resets: 0 }
    }

    /// Install a byte-stream backend in place of the OUT→IN echo (TCP serial, ...); the
    /// gadget is otherwise unchanged (descriptors, control requests, line coding).
    pub fn with_data(mut self, data: Box<dyn CdcAcmData>) -> Self { self.data = Some(data); self }

    /// Bulk endpoint max packet size for the enumerated speed: 64 at full speed, 512 at high
    /// speed (USB 2.0 §5.8.3; EP0 stays 64 at both).
    fn bulk_mps(&self) -> u16 { if self.speed == Speed::High { 512 } else { 64 } }

    pub fn vid(&self) -> u16 { self.vid }
    pub fn pid(&self) -> u16 { self.pid }
    pub fn mps0(&self) -> u8 { self.mps0 }
    pub fn speed(&self) -> Speed { self.speed }
    /// The device address the gadget answers at now (0 until a SET_ADDRESS status stage ends).
    pub fn address(&self) -> u8 { self.addr_now }
    pub fn is_configured(&self) -> bool { self.configured }
    pub fn config_value(&self) -> u8 { self.config_value }
    pub fn line_coding(&self) -> [u8; 7] { self.line_coding }
    pub fn dtr(&self) -> bool { self.dtr }
    pub fn rts(&self) -> bool { self.rts }
    /// Bytes waiting in the bulk echo buffer for a bulk IN.
    pub fn echo_len(&self) -> usize { self.echo_buf.len() }
    pub fn last_setup(&self) -> [u8; 8] { self.last_setup }
    pub fn pending_address(&self) -> Option<u8> { self.pending_addr }
    pub fn control_active(&self) -> bool { self.ctrl_active }
    /// Total bulk-OUT bytes received since the last configure/reset (the JS gadget's `rxCount`).
    pub fn rx_count(&self) -> u64 { self.rx_count }
    pub fn tokens(&self) -> u64 { self.tokens }
    pub fn stalls(&self) -> u64 { self.stalls }
    pub fn in_bytes(&self) -> u64 { self.in_bytes }
    pub fn out_bytes(&self) -> u64 { self.out_bytes }
    pub fn resets(&self) -> u64 { self.resets }

    /// bDeviceDescriptor (18 bytes): USB 2.00, per-interface class, `mps0`, VID/PID,
    /// bcdDevice 1.00, string indices 1/2/3, one configuration.
    pub fn device_descriptor(&self) -> [u8; 18] {
        let mut d = [0u8; 18];
        d[0] = 18; d[1] = 1; d[3] = 0x02; d[7] = self.mps0;
        d[8..10].copy_from_slice(&self.vid.to_le_bytes());
        d[10..12].copy_from_slice(&self.pid.to_le_bytes());
        d[13] = 0x01; d[14] = 1; d[15] = 2; d[16] = 3; d[17] = 1;
        d
    }

    /// The configuration descriptor: CDC comm interface (notify EP 0x82 interrupt,
    /// 8 bytes) and CDC data interface (bulk OUT EP1 / bulk IN EP0x81, 64 bytes),
    /// byte-identical to the JS gadget's `configDescriptor()`.
    pub fn config_descriptor(&self) -> Vec<u8> {
        let ep = |addr: u8, attrs: u8, mps: u16, interval: u8, out: &mut Vec<u8>| {
            out.extend_from_slice(&[7, 5, addr, attrs, (mps & 0xff) as u8, (mps >> 8) as u8, interval]);
        };
        let mut body: Vec<u8> = vec![
            9, 4, 0, 0, 1, 0x02, 0x02, 0x01, 0,
            5, 0x24, 0x00, 0x10, 0x01,
            4, 0x24, 0x02, 0x02,
            5, 0x24, 0x06, 0, 1,
        ];
        ep(0x80 | Self::NOTIFY_EP, 3, 8, 16, &mut body);
        body.extend_from_slice(&[9, 4, 1, 0, 2, 0x0a, 0x00, 0x00, 0]);
        let bulk_mps = self.bulk_mps();
        ep(Self::BULK_OUT_EP, 2, bulk_mps, 0, &mut body);
        ep(0x80 | Self::BULK_IN_EP, 2, bulk_mps, 0, &mut body);
        let total = 9 + body.len();
        let mut out = vec![9, 2, (total & 0xff) as u8, (total >> 8) as u8, 2, 1, 0, 0x80, 50];
        out.extend_from_slice(&body);
        out
    }

    /// String descriptors: 0 = en-US (0x0409), 1/2/3 = manufacturer/product/serial.
    pub fn string_descriptor(&self, index: u8) -> Option<Vec<u8>> {
        match index {
            0 => Some(vec![4, 3, 0x09, 0x04]),
            1 => Some(string_desc("OpenHW")),
            2 => Some(string_desc("USB CDC Gadget")),
            3 => Some(string_desc(&self.serial)),
            _ => None,
        }
    }

    /// Bus reset: back to address 0, unconfigured (USB 2.0 §9.1.1), as the JS gadget's
    /// `resetDevice()`. The token seam carries no reset signal, so nothing in the engine
    /// calls this yet; it is the parity hook a future reset notification would drive.
    pub fn reset_device(&mut self) {
        self.addr_now = 0; self.pending_addr = None;
        self.configured = false; self.config_value = 0;
        self.ctrl_in.clear(); self.ctrl_in_pos = 0;
        self.ctrl_out_buf.clear(); self.ctrl_out_expect = 0;
        self.ctrl_out_is_line_coding = false; self.ctrl_stall = false; self.ctrl_active = false;
        self.echo_buf.clear(); self.rx_count = 0; self.rx_tail.clear();
        self.resets += 1;
    }

    fn serve_in(&mut self, payload: &[u8], wlength: u16, ack_n: usize) -> (HostStatus, usize) {
        let end = if wlength > 0 { (wlength as usize).min(payload.len()) } else { payload.len() };
        self.ctrl_in = payload[..end].to_vec();
        (HostStatus::Ack, ack_n)
    }
    fn expect_out(&mut self, n: usize, is_line_coding: bool, ack_n: usize) -> (HostStatus, usize) {
        self.ctrl_out_expect = n; self.ctrl_out_is_line_coding = is_line_coding;
        (HostStatus::Ack, ack_n)
    }
    fn stall_setup(&mut self, ack_n: usize) -> (HostStatus, usize) {
        // The SETUP packet itself acks; the data/status stage stalls.
        self.ctrl_stall = true;
        (HostStatus::Ack, ack_n)
    }

    fn on_setup(&mut self, data: &[u8]) -> (HostStatus, usize) {
        if data.len() < 8 { return (HostStatus::Stall, 0); }
        let s: [u8; 8] = data[..8].try_into().unwrap();
        self.last_setup = s;
        let (rt, req) = (s[0], s[1]);
        let wvalue = u16::from_le_bytes([s[2], s[3]]);
        let wlength = u16::from_le_bytes([s[6], s[7]]);
        let rtype = (rt >> 5) & 3;
        let ack_n = data.len();
        self.ctrl_in.clear(); self.ctrl_in_pos = 0;
        self.ctrl_out_buf.clear(); self.ctrl_out_expect = 0;
        self.ctrl_out_is_line_coding = false; self.ctrl_stall = false; self.ctrl_active = true;
        if rtype == 0 { // standard requests (USB 2.0 chapter 9)
            return match req {
                6 => { // GET_DESCRIPTOR
                    let (dtype, didx) = ((wvalue >> 8) as u8, (wvalue & 0xff) as u8);
                    match dtype {
                        1 => self.serve_in(&self.device_descriptor(), wlength, ack_n),
                        2 => { let d = self.config_descriptor(); self.serve_in(&d, wlength, ack_n) }
                        3 => match self.string_descriptor(didx) {
                            Some(d) => self.serve_in(&d, wlength, ack_n),
                            None => self.stall_setup(ack_n),
                        }
                        4 => self.serve_in(&[9, 4, didx, 0, 0, 0, 0, 0, 0], wlength, ack_n),
                        _ => self.stall_setup(ack_n),
                    }
                }
                5 => { self.pending_addr = Some((wvalue & 0x7f) as u8); (HostStatus::Ack, ack_n) } // SET_ADDRESS, latched
                7 => self.stall_setup(ack_n), // SET_DESCRIPTOR unsupported
                8 => self.serve_in(&[if self.configured { self.config_value } else { 0 }], wlength, ack_n),
                9 => { // SET_CONFIGURATION
                    self.configured = (wvalue & 0xff) != 0;
                    self.config_value = (wvalue & 0xff) as u8;
                    if self.configured { self.echo_buf.clear(); self.rx_count = 0; self.rx_tail.clear(); }
                    (HostStatus::Ack, ack_n)
                }
                10 => self.serve_in(&[0], wlength, ack_n), // GET_INTERFACE
                11 => (HostStatus::Ack, ack_n),            // SET_INTERFACE (alt 0 only)
                0 => self.serve_in(&[0, 0], wlength, ack_n), // GET_STATUS
                _ => self.stall_setup(ack_n),
            };
        }
        if rtype == 1 { // CDC class requests
            return match req {
                0x20 => self.expect_out(if wlength > 0 { wlength as usize } else { 7 }, true, ack_n), // SET_LINE_CODING
                0x21 => { let d = self.line_coding; self.serve_in(&d, wlength, ack_n) }                 // GET_LINE_CODING
                0x22 => { self.dtr = wvalue & 1 != 0; self.rts = wvalue & 2 != 0; (HostStatus::Ack, ack_n) } // SET_CONTROL_LINE_STATE
                0x23 => (HostStatus::Ack, ack_n), // SEND_BREAK
                _ => self.stall_setup(ack_n),
            };
        }
        self.stall_setup(ack_n)
    }

    fn end_control(&mut self) {
        if let Some(a) = self.pending_addr.take() { self.addr_now = a; }
        self.ctrl_active = false;
    }

    fn on_ctrl_in(&mut self, data: &mut [u8]) -> (HostStatus, usize) {
        if self.ctrl_stall { return (HostStatus::Stall, 0); }
        let rem = self.ctrl_in.len().saturating_sub(self.ctrl_in_pos);
        if rem == 0 { // status stage of a control write: ack, and a latched address takes effect
            self.end_control();
            return (HostStatus::Ack, 0);
        }
        let n = rem.min(data.len());
        data[..n].copy_from_slice(&self.ctrl_in[self.ctrl_in_pos..self.ctrl_in_pos + n]);
        self.ctrl_in_pos += n;
        self.in_bytes += n as u64;
        (HostStatus::Ack, n)
    }

    fn on_ctrl_out(&mut self, data: &mut [u8]) -> (HostStatus, usize) {
        if self.ctrl_stall { return (HostStatus::Stall, 0); }
        if self.ctrl_out_expect > 0 || !self.ctrl_out_buf.is_empty() {
            let cap = data.len().min(self.ctrl_out_expect.saturating_sub(self.ctrl_out_buf.len()));
            self.ctrl_out_buf.extend_from_slice(&data[..cap]);
            if self.ctrl_out_expect > 0 && self.ctrl_out_buf.len() >= self.ctrl_out_expect {
                if self.ctrl_out_is_line_coding && self.ctrl_out_buf.len() >= 7 {
                    self.line_coding.copy_from_slice(&self.ctrl_out_buf[..7]);
                }
                self.ctrl_out_expect = 0;
            }
            self.out_bytes += data.len() as u64;
            return (HostStatus::Ack, data.len());
        }
        // Status stage of a control read (OUT, zero length): ack and end (latching SET_ADDRESS).
        self.end_control();
        (HostStatus::Ack, data.len())
    }

    fn on_bulk_out(&mut self, ep: u8, data: &[u8]) -> (HostStatus, usize) {
        if ep != Self::BULK_OUT_EP || !self.configured { return (HostStatus::Stall, 0); }
        match self.data.as_mut() {
            Some(io) => io.cdc_out(data),
            None => self.echo_buf.extend(data.iter().copied()),
        }
        self.rx_count += data.len() as u64;
        self.rx_tail.extend(data.iter().copied());
        while self.rx_tail.len() > 32 { self.rx_tail.pop_front(); }
        self.out_bytes += data.len() as u64;
        (HostStatus::Ack, data.len())
    }

    fn on_bulk_in(&mut self, ep: u8, data: &mut [u8]) -> (HostStatus, usize) {
        if ep == Self::NOTIFY_EP { return (HostStatus::Nak, 0); }
        if ep != Self::BULK_IN_EP || !self.configured { return (HostStatus::Stall, 0); }
        if let Some(io) = self.data.as_mut() {
            let pkt = io.cdc_in(data.len());
            if pkt.is_empty() { return (HostStatus::Nak, 0); }
            let n = pkt.len().min(data.len());
            data[..n].copy_from_slice(&pkt[..n]);
            self.in_bytes += n as u64;
            return (HostStatus::Ack, n);
        }
        if self.echo_buf.is_empty() { return (HostStatus::Nak, 0); }
        let n = self.echo_buf.len().min(data.len());
        for slot in data[..n].iter_mut() { *slot = self.echo_buf.pop_front().unwrap(); }
        self.in_bytes += n as u64;
        (HostStatus::Ack, n)
    }
}

impl UsbHostPeer for CdcGadgetPeer {
    fn token(&mut self, pid: Pid, addr: u8, ep: u8, data: &mut [u8]) -> (HostStatus, usize) {
        self.tokens += 1;
        // PING and split tokens ack before the address check, as the JS gadget answers them.
        match pid {
            Pid::Ping | Pid::SplitStart { .. } | Pid::SplitComplete { .. } => return (HostStatus::Ack, 0),
            _ => {}
        }
        if addr & 0x7f != self.addr_now { return (HostStatus::None, 0); }
        let r = match pid {
            Pid::Setup if ep == 0 => self.on_setup(data),
            Pid::In(_) if ep == 0 => self.on_ctrl_in(data),
            Pid::Out(_) if ep == 0 => self.on_ctrl_out(data),
            Pid::Out(_) => self.on_bulk_out(ep, data),
            Pid::In(_) => self.on_bulk_in(ep, data),
            _ => (HostStatus::Stall, 0),
        };
        if r.0 == HostStatus::Stall { self.stalls += 1; }
        r
    }
}

#[cfg(test)]
mod cdc_gadget_tests {
    use super::*;

    fn gadget() -> CdcGadgetPeer { CdcGadgetPeer::new(0x303a, 0x4001, 64, Speed::Full) }
    fn setup_pkt(rt: u8, req: u8, wvalue: u16, wlength: u16) -> [u8; 8] {
        let mut s = [0u8; 8];
        s[0] = rt; s[1] = req;
        s[2..4].copy_from_slice(&wvalue.to_le_bytes());
        s[6..8].copy_from_slice(&wlength.to_le_bytes());
        s
    }
    fn do_setup(g: &mut CdcGadgetPeer, addr: u8, s: [u8; 8]) -> (HostStatus, usize) {
        let mut buf = s;
        g.token(Pid::Setup, addr, 0, &mut buf)
    }
    fn ctrl_in(g: &mut CdcGadgetPeer, addr: u8, buf: &mut [u8]) -> (HostStatus, usize) {
        g.token(Pid::In(true), addr, 0, buf)
    }
    fn ctrl_out(g: &mut CdcGadgetPeer, addr: u8, data: &[u8]) -> (HostStatus, usize) {
        let mut buf = data.to_vec();
        g.token(Pid::Out(false), addr, 0, &mut buf)
    }
    /// A full control-read transfer the way the DWC2 scheduler drives it: SETUP,
    /// DATA1 IN packets until `len` bytes arrive, then the OUT status stage.
    fn ctrl_read(g: &mut CdcGadgetPeer, addr: u8, s: [u8; 8], len: usize) -> Vec<u8> {
        assert_eq!(do_setup(g, addr, s), (HostStatus::Ack, 8), "SETUP acks");
        let mut out = Vec::new();
        while out.len() < len {
            let mut buf = [0u8; 64];
            let (st, n) = ctrl_in(g, addr, &mut buf);
            assert_eq!(st, HostStatus::Ack, "data IN acks");
            out.extend_from_slice(&buf[..n]);
            if n == 0 { break; }
        }
        assert_eq!(ctrl_out(g, addr, &[]), (HostStatus::Ack, 0), "status OUT acks");
        out
    }
    /// A control-write transfer with no data stage: SETUP, then the IN status stage
    /// (which is where a latched SET_ADDRESS takes effect).
    fn ctrl_write_no_data(g: &mut CdcGadgetPeer, addr: u8, s: [u8; 8]) {
        assert_eq!(do_setup(g, addr, s), (HostStatus::Ack, 8), "SETUP acks");
        let mut buf = [0u8; 8];
        assert_eq!(ctrl_in(g, addr, &mut buf), (HostStatus::Ack, 0), "status IN acks");
    }
    /// Enumerate to address 5 and configure configuration 1.
    fn enumerated(g: &mut CdcGadgetPeer) {
        ctrl_write_no_data(g, 0, setup_pkt(0x00, 5, 5, 0));
        assert_eq!(g.address(), 5);
        ctrl_write_no_data(g, 5, setup_pkt(0x00, 9, 1, 0));
        assert!(g.is_configured());
    }

    #[test]
    fn cdc_gadget_descriptors_match_the_js_reference() {
        let g = gadget();
        assert_eq!(g.device_descriptor(),
            [18, 1, 0x00, 0x02, 0, 0, 0, 64, 0x3a, 0x30, 0x01, 0x40, 0x00, 0x01, 1, 2, 3, 1]);
        let cfg = g.config_descriptor();
        assert_eq!(cfg.len(), 62);
        assert_eq!(&cfg[..9], &[9, 2, 62, 0, 2, 1, 0, 0x80, 50]);
        assert_eq!(&cfg[32..39], &[7, 5, 0x82, 3, 8, 0, 16], "notify EP interrupt, 8 bytes, interval 16");
        assert_eq!(&cfg[48..55], &[7, 5, 1, 2, 64, 0, 0], "bulk OUT EP1");
        assert_eq!(&cfg[55..62], &[7, 5, 0x81, 2, 64, 0, 0], "bulk IN EP1");
        assert_eq!(g.string_descriptor(0), Some(vec![4, 3, 0x09, 0x04]));
        assert_eq!(g.string_descriptor(1).unwrap()[0], 14);
        assert_eq!(g.string_descriptor(3).unwrap()[0], 2 + 12 * 2, "serial USBHOSTCELL1");
        assert_eq!(g.string_descriptor(4), None);
        let g8 = CdcGadgetPeer::new(0x1234, 0x5678, 8, Speed::High);
        assert_eq!(g8.device_descriptor()[7], 8, "mps0 lands in bMaxPacketSize0");
        assert_eq!(&g8.device_descriptor()[8..12], &[0x34, 0x12, 0x78, 0x56]);
        assert_eq!(g8.speed(), Speed::High);
    }

    #[test]
    fn cdc_gadget_enumeration_echo_and_stall_nak_semantics() {
        let mut g = gadget();
        // GET_DESCRIPTOR(device) at address 0 carries VID/PID.
        let d = ctrl_read(&mut g, 0, setup_pkt(0x80, 6, 0x0100, 18), 18);
        assert_eq!(&d[8..12], &[0x3a, 0x30, 0x01, 0x40]);
        // SET_ADDRESS(5) latches only at the status stage; until then addr 5 is silent.
        assert_eq!(do_setup(&mut g, 0, setup_pkt(0x00, 5, 5, 0)), (HostStatus::Ack, 8));
        assert_eq!(g.address(), 0, "not latched on the SETUP packet");
        assert_eq!(g.token(Pid::In(true), 5, 0, &mut [0u8; 4]), (HostStatus::None, 0));
        let mut status = [0u8; 4];
        assert_eq!(ctrl_in(&mut g, 0, &mut status), (HostStatus::Ack, 0), "status stage");
        assert_eq!(g.address(), 5, "latched after the status stage");
        assert_eq!(g.token(Pid::In(true), 0, 0, &mut status), (HostStatus::None, 0), "old address silent");
        // Config descriptor now answers at 5, truncated to wLength.
        let c = ctrl_read(&mut g, 5, setup_pkt(0x80, 6, 0x0200, 9), 9);
        assert_eq!(&c, &[9, 2, 62, 0, 2, 1, 0, 0x80, 50]);
        // Bulk before SET_CONFIGURATION stalls; the notify endpoint NAKs.
        assert_eq!(g.token(Pid::Out(false), 5, 1, &mut [1, 2]), (HostStatus::Stall, 0));
        assert_eq!(g.token(Pid::In(false), 5, 2, &mut [0u8; 4]), (HostStatus::Nak, 0));
        ctrl_write_no_data(&mut g, 5, setup_pkt(0x00, 9, 1, 0));
        // Empty IN NAKs, an unknown endpoint STALLs, OUT echoes back on IN.
        let mut buf = [0u8; 16];
        assert_eq!(g.token(Pid::In(false), 5, 1, &mut buf), (HostStatus::Nak, 0));
        assert_eq!(g.token(Pid::Out(false), 5, 3, &mut [9]), (HostStatus::Stall, 0));
        let mut echo = *b"echo-me";
        assert_eq!(g.token(Pid::Out(false), 5, 1, &mut echo), (HostStatus::Ack, 7));
        assert_eq!(g.token(Pid::In(false), 5, 1, &mut buf), (HostStatus::Ack, 7));
        assert_eq!(&buf[..7], b"echo-me");
        assert_eq!(g.token(Pid::In(false), 5, 1, &mut buf), (HostStatus::Nak, 0), "echo drained");
        // Wrong address: no answer at all.
        let mut one = [0u8; 1];
        assert_eq!(g.token(Pid::Out(false), 9, 1, &mut one), (HostStatus::None, 0));
    }

    #[test]
    fn cdc_gadget_line_coding_control_line_state_and_unknown_requests() {
        let mut g = gadget();
        enumerated(&mut g);
        // SET_LINE_CODING (class OUT, 7 bytes at 9600 8N1) then read it back.
        assert_eq!(do_setup(&mut g, 5, setup_pkt(0x21, 0x20, 0, 7)), (HostStatus::Ack, 8));
        let coding = [0x80, 0x25, 0x00, 0x00, 0x00, 0x00, 0x08];
        assert_eq!(ctrl_out(&mut g, 5, &coding), (HostStatus::Ack, 7));
        let mut status = [0u8; 4];
        assert_eq!(ctrl_in(&mut g, 5, &mut status), (HostStatus::Ack, 0), "status IN");
        assert_eq!(g.line_coding(), coding);
        let back = ctrl_read(&mut g, 5, setup_pkt(0xa1, 0x21, 0, 7), 7);
        assert_eq!(&back[..], &coding[..]);
        // SET_CONTROL_LINE_STATE asserts DTR+RTS from wValue bits 0/1.
        ctrl_write_no_data(&mut g, 5, setup_pkt(0x21, 0x22, 3, 0));
        assert!(g.dtr() && g.rts());
        // An unknown CDC request acks its SETUP then stalls the data stage.
        assert_eq!(do_setup(&mut g, 5, setup_pkt(0xa1, 0x99, 0, 7)), (HostStatus::Ack, 8));
        let mut buf = [0u8; 8];
        assert_eq!(ctrl_in(&mut g, 5, &mut buf), (HostStatus::Stall, 0));
        // An unknown descriptor type stalls the same way.
        assert_eq!(do_setup(&mut g, 5, setup_pkt(0x80, 6, 0x6300, 18)), (HostStatus::Ack, 8));
        assert_eq!(ctrl_in(&mut g, 5, &mut buf), (HostStatus::Stall, 0));
        assert!(g.stalls() >= 2);
    }

    #[test]
    fn cdc_gadget_ping_split_setup_edges_and_reset() {
        let mut g = gadget();
        // PING and split tokens ack ahead of the address check, even at a foreign address.
        assert_eq!(g.token(Pid::Ping, 99, 1, &mut []), (HostStatus::Ack, 0));
        assert_eq!(g.token(Pid::SplitStart { hub: 1, port: 2, xactpos: 0 }, 99, 1, &mut []), (HostStatus::Ack, 0));
        assert_eq!(g.token(Pid::SplitComplete { hub: 1, port: 2, xactpos: 3, complete: true }, 99, 1, &mut []), (HostStatus::Ack, 0));
        // A SETUP to a non-control endpoint stalls; a short SETUP packet stalls.
        assert_eq!(g.token(Pid::Setup, 0, 1, &mut [0u8; 8]), (HostStatus::Stall, 0));
        assert_eq!(g.token(Pid::Setup, 0, 0, &mut [0x80, 6, 0]), (HostStatus::Stall, 0));
        // reset_device returns to address 0, unconfigured, echo cleared.
        enumerated(&mut g);
        let mut xy = *b"xy";
        assert_eq!(g.token(Pid::Out(false), 5, 1, &mut xy), (HostStatus::Ack, 2));
        g.reset_device();
        assert_eq!((g.address(), g.is_configured(), g.echo_len()), (0, false, 0));
        assert_eq!(g.token(Pid::Ping, 0, 1, &mut []), (HostStatus::Ack, 0));
        assert_eq!(do_setup(&mut g, 0, setup_pkt(0x80, 6, 0x0100, 18)).0, HostStatus::Ack);
    }
}

/// One queued RxFIFO status word (slave mode): endpoint/channel, byte count, packet status,
/// data PID (device: bit 15 only, 0/1 as before; host: the 2-bit DPID field, DATA1 = 2).
#[derive(Clone, Copy, Debug)]
struct RxStatus { ep: u8, bcnt: u16, pktsts: u32, dpid: u8 }
/// DOEPTSIZ0.STUPCNT (30:29): back-to-back SETUP packets endpoint 0 may still take.
pub const STUPCNT_SHIFT: u32 = 29;
pub const PKTCNT_SHIFT: u32 = 19;

#[derive(Clone, Copy, Default, Debug)]
struct Ep { ctl: u32, int: u32, tsiz: u32, dma: u32, pid: bool }

/// One host channel's registers (`char` holds the stored HCCHAR fields with CHENA sticky until
/// a halt clears it; the scheduler snapshot below reads them at enable). Channels 0-7 share
/// this (usb_dwc_struct.h host channel array at 0x500, 0x20 stride).
#[derive(Clone, Copy, Default, Debug)]
struct HostChan { char: u32, splt: u32, int: u32, intmsk: u32, tsiz: u32, dma: u32 }

/// One packet attempt may fail (NAK or no answer) this many retries before the channel halts
/// with XACTERR: the initial try plus `HOST_MAX_RETRIES` retries.
const HOST_MAX_RETRIES: u8 = 3;
/// MPSiz is 11 bits (HCCHAR MPSiz 10:0, struct.h:457-467), so one packet fits this stack buffer.
const HOST_MAX_PACKET: usize = 2048;

/// The host scheduler's phase within one channel activation (one ChEna rising edge to halt):
/// the SETUP packet of a control transfer begun with HCTSIZ.PID=SETUP, its data packets, then
/// the reverse-direction zero-length status packet.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum HostPhase { Setup, Data, Status }

/// Outcome of one frame-list slot walk for a periodic channel (`host_frame_list_due`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FlDue { Match, Defer, Fault }

/// One channel's activation snapshot, taken from its HCCHAR/HCTSIZ/HCDMA at the first scheduler
/// step after ChEna rises (the ll programs channel then enables it, usb_dwc_ll.h:678-683; the
/// host channel layout is struct.h:457-519). `offset`/`data_rem` count bytes moved against
/// `dma_base`, the setup packet included for a full control activation; HCTSIZ's XferSize/
/// PktCnt readback is decremented per packet alongside.
#[derive(Clone, Copy, Debug)]
struct HostSched {
    active: bool, phase: HostPhase,
    /// the activation began at the SETUP pid: data and status stages follow in this activation
    control_full: bool,
    /// SETUP with PktCnt 1: a setup-only stage, completing right after the setup packet
    setup_only: bool,
    devaddr: u8, ep: u8, ep_type: u32, mps: usize,
    /// data-stage direction (from the setup packet's bmRequestType for a full control
    /// activation, else HCCHAR.EPDir)
    dir_in: bool,
    dma_base: u32, offset: u32, data_rem: u32,
    /// next data packet's toggle (HCTSIZ.PID's DATA1 for a data activation, DATA1 first after
    /// SETUP; isochronous stays DATA0)
    toggle: bool,
    /// status stage direction for a full control activation
    status_in: bool,
    retries: u8,
    /// descriptor-DMA QTD chain (`qtd` module): list base/index/count from HCDMAn/HCTSIZn at
    /// the snapshot, the current QTD's word 0, buffer and bytes left in it (`qtd_rem` is
    /// written back into word 0's xfer_size at completion), and its eol/intr_cplt bits
    qtd: bool, qtd_base: u32, qtd_idx: u32, qtd_count: u32, qtd_word: u32, qtd_buf: u32,
    qtd_rem: u32, qtd_off: u32, qtd_eol: bool, qtd_intr: bool,
    /// split transaction (`hcsplt`): SpltEna snapshot and its hub/port/xactpos/compsplt bits
    split: bool, split_hub: u8, split_port: u8, split_xactpos: u8, split_complete: bool,
    /// HS bulk-OUT PING: HCTSIZ.DoPING snapshot, and the auto-PING armed by a NYET data
    /// handshake for the next packet (esp32p4 usb_dwc_ll.h:837-838)
    ping: bool, ping_next: bool,
    /// HS periodic multi-packet budget (`hcchar` MultiCnt): packets allowed in the
    /// current (micro)frame slot, and how many ACKed/NYET-taken packets have issued
    /// in it; `host_sched_next` (the next-slot arming on every defer/retry/end path)
    /// resets the count, a QTD advance inside one activation does not
    multi: u8, multi_used: u8,
}
impl Default for HostSched {
    fn default() -> Self { HostSched { active: false, phase: HostPhase::Data, control_full: false, setup_only: false,
        devaddr: 0, ep: 0, ep_type: 0, mps: 0, dir_in: false, dma_base: 0, offset: 0, data_rem: 0, toggle: false, status_in: false, retries: 0,
        qtd: false, qtd_base: 0, qtd_idx: 0, qtd_count: 0, qtd_word: 0, qtd_buf: 0, qtd_rem: 0, qtd_off: 0, qtd_eol: false, qtd_intr: false,
        split: false, split_hub: 0, split_port: 0, split_xactpos: 0, split_complete: false, ping: false, ping_next: false,
        multi: 1, multi_used: 0 } }
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Dwc2Stats {
    pub setups: u64, pub packets_in: u64, pub packets_out: u64, pub bytes_in: u64, pub bytes_out: u64, pub naks: u64, pub stalls: u64,
    pub resets: u64, pub dma_faults: u64, pub fifo_errors: u64, pub toggle_discards: u64,
}

pub struct Dwc2 {
    pub cfg: Dwc2Config,
    gotgctl: u32, gotgint: u32, gahbcfg: u32, gusbcfg: u32, grstctl: u32, gintsts: u32, gintmsk: u32,
    grxfsiz: u32, gnptxfsiz: u32, gdfifocfg: u32, dieptxf: [u32; 15], pcgcctl: u32,
    hcfg: u32, hfir: u32, haintmsk: u32, hc: [HostChan; 8], hptxfsiz: u32, hflbaddr: u32,
    /// host slave mode: bytes the guest wrote to DFIFO[ch] (DFIFO0 = channel 0 / the shared
    /// NP TX FIFO port), popped packet by packet by the scheduler; counted against the
    /// GNPTXFSIZ/HPTXFSIZ depths by each channel's EPType for GNPTXSTS/HPTXSTS
    host_tx: [VecDeque<u8>; 8],
    /// the downstream device on the host port (the scheduler seam's slot; the speed is sampled
    /// at reset completion, as the PHY detects it then) and the HPRT port state; `host_peer`
    /// is the device function tokens are issued to when one is installed (`set_host_peer`),
    /// `host_device` alone is presence/speed only
    host_device: Option<Speed>, host_speed: Option<Speed>, host_peer: Option<Box<dyn UsbHostPeer>>,
    hprt_power: bool, hprt_connsts: bool, hprt_conndet: bool, hprt_prtena: bool, hprt_enchng: bool, hprt_ovrchng: bool,
    hprt_susp: bool, hprt_res: bool, hprt_tstctl: u32,
    host_reset_active: bool, host_reset_pending: bool, host_reset_at: u64, host_resume_at: Option<u64>, host_enabled_at: u64,
    /// per-channel scheduler activations and when each next packet may issue (one per frame,
    /// round-robin across channels), and the round-robin cursor
    host_sched: [HostSched; 8], host_sched_at: [Option<u64>; 8], host_sched_rr: usize,
    dcfg: u32, dctl: u32, diepmsk: u32, doepmsk: u32, daintmsk: u32, diepempmsk: u32,
    ep_in: [Ep; 16], ep_out: [Ep; 16],
    /// slave mode: the shared RxFIFO (status words, then each packet's words padded to a word)
    /// and each IN endpoint's TX FIFO (bytes DFIFO writes pushed, IN tokens pop)
    rx_status: VecDeque<RxStatus>, rx_data: VecDeque<u8>, tx_data: [VecDeque<u8>; 16],
    ram: RegRam,
    /// what the cable presents: B-session valid, the speed the last bus reset ended in, SOFs since
    vbus: bool,
    speed: Option<Speed>,
    sof_since: Option<u64>,
    sof_ack: u64,
    suspended: bool,
    /// a SETUP was taken and the token after it has not come yet: SETUP phase done then
    setup_phase: bool,
    /// a SETUP that arrived while control OUT 0 was not enabled, waiting in the RxFIFO
    setup_stash: Option<[u8; 8]>,
    pullup_seen: bool,
    /// time in `cfg.hz` ticks, kept while a cable is attached
    pub now: u64,
    pub link: Option<Box<UsbLink>>,
    pending: bool,
    /// the block's reset line is asserted: registers at reset values, writes ignored
    held: bool,
    /// the PHY carries the core's D+/D- to the cable (the S3 shares its one internal PHY with
    /// USB-Serial-JTAG; `set_phy`)
    phy: bool,
    /// a (micro)frame in ticks at the enumerated speed
    frame: u64,
    pub stats: Dwc2Stats,
    log: bool,
}

impl Dwc2 {
    pub fn new(cfg: Dwc2Config) -> Self {
        let mut d = Dwc2 { cfg, gotgctl: 0, gotgint: 0, gahbcfg: 0, gusbcfg: 0, grstctl: 0, gintsts: 0, gintmsk: 0, grxfsiz: 0, gnptxfsiz: 0, gdfifocfg: 0,
            dieptxf: [0; 15], pcgcctl: 0, hcfg: 0, hfir: 0, haintmsk: 0, hc: [HostChan::default(); 8], hptxfsiz: 0, hflbaddr: 0,
            host_tx: std::array::from_fn(|_| VecDeque::new()),
            host_device: None, host_speed: None, host_peer: None, hprt_power: false, hprt_connsts: false, hprt_conndet: false,
            hprt_prtena: false, hprt_enchng: false, hprt_ovrchng: false, hprt_susp: false, hprt_res: false, hprt_tstctl: 0,
            host_reset_active: false, host_reset_pending: false, host_reset_at: 0, host_resume_at: None, host_enabled_at: 0,
            host_sched: [HostSched::default(); 8], host_sched_at: [None; 8], host_sched_rr: 0,
            dcfg: 0, dctl: 0, diepmsk: 0, doepmsk: 0, daintmsk: 0, diepempmsk: 0,
            ep_in: [Ep::default(); 16], ep_out: [Ep::default(); 16], rx_status: VecDeque::new(), rx_data: VecDeque::new(),
            tx_data: std::array::from_fn(|_| VecDeque::new()), ram: RegRam::new(), vbus: false, speed: None, sof_since: None,
            sof_ack: 0, suspended: false, setup_phase: false, setup_stash: None, pullup_seen: false, now: 0, link: None, pending: false,
            held: false, phy: true, frame: 0, stats: Dwc2Stats::default(), log: false };
        d.set_speed(None);
        d.reset_registers();
        d
    }

    /// The block's reset (LP_CLKRST RST_EN_USB_OTG20 on the P4): every register to its reset
    /// value; the cable stays. GRXFSIZ, the TX FIFO sizes and GDFIFOCFG reset to the
    /// configuration's FIFO depths (usb_dwc_cfg.h OTG20_RX_DFIFO_DEPTH, OTG20_TX_DINEP_DFIFO_DEPTH_n,
    /// OTG20_DFIFO_DEPTH on the P4, the OTG_ ones on the S3); GUSBCFG to USBTrdTim 5. DCTL.SDIS
    /// resets to 1, so nothing pulls D+ up before the firmware connects.
    pub fn reset_registers(&mut self) {
        let (words, tx) = (self.cfg.fifo_words, self.cfg.tx_fifo_words);
        self.gusbcfg = 5 << 10;
        self.dcfg = 0;
        self.dctl = dctl::SDIS;
        self.pcgcctl = 0;
        self.soft_reset();
        self.grstctl = grstctl::AHBIDL;
        self.grxfsiz = words;
        self.gnptxfsiz = tx << 16 | words;
        for (n, f) in self.dieptxf.iter_mut().enumerate() { *f = tx << 16 | (words + tx * (n as u32 + 1)); }
        self.gdfifocfg = words << 16 | words;
        self.ram = RegRam::new();
        self.notify_pullup();
    }

    /// Core soft reset: the interrupts, the endpoints and every CSR except the PHY selection in
    /// GUSBCFG, DCFG.DevSpd, DCTL.SftDiscon and PCGCCTL; the FIFOs flush.
    fn soft_reset(&mut self) {
        self.gotgctl = 0; self.gotgint = 0; self.gahbcfg = 0; self.gusbcfg &= gusbcfg::KEPT | 0xf << 10; self.gintsts = 0; self.gintmsk = 0;
        self.dcfg &= DCFG_DSPD; self.dctl &= dctl::SDIS; self.diepmsk = 0; self.doepmsk = 0; self.daintmsk = 0; self.diepempmsk = 0;
        self.ep_in = [Ep::default(); 16]; self.ep_out = [Ep::default(); 16];
        // host window to reset values (masks at 0: the driver unmasks, usb_dwc_ll_hcintmsk_set_intr_mask,
        // usb_dwc_ll.h:758); the plugged-in downstream device stays, like the cable and VBUS
        self.hcfg = 0; self.hfir = 0; self.haintmsk = 0; self.hc = [HostChan::default(); 8]; self.hptxfsiz = 0; self.hflbaddr = 0;
        for f in &mut self.host_tx { f.clear(); }
        self.host_sched = [HostSched::default(); 8]; self.host_sched_at = [None; 8]; self.host_sched_rr = 0;
        self.host_speed = None; self.hprt_power = false; self.hprt_connsts = false; self.hprt_conndet = false;
        self.hprt_prtena = false; self.hprt_enchng = false; self.hprt_ovrchng = false;
        self.hprt_susp = false; self.hprt_res = false; self.hprt_tstctl = 0;
        self.host_reset_active = false; self.host_reset_pending = false; self.host_resume_at = None;
        self.ep_in[0].ctl = epctl::USBAEP;
        self.ep_out[0].ctl = epctl::USBAEP;
        self.rx_status.clear(); self.rx_data.clear();
        for f in &mut self.tx_data { f.clear(); }
        self.setup_phase = false; self.setup_stash = None;
        self.stats.resets += 1;
    }

    /// The block's reset line (LP_CLKRST RST_EN_USB_OTG20 on the P4): asserting it resets the
    /// registers, which ignore writes until it is released.
    pub fn set_reset(&mut self, asserted: bool) {
        if asserted && !self.held { self.reset_registers(); }
        self.held = asserted;
    }

    fn set_speed(&mut self, speed: Option<Speed>) {
        self.speed = speed;
        let ns = if speed == Some(Speed::High) { 125_000 } else { 1_000_000 };
        self.frame = ((ns as u128 * self.cfg.hz as u128 / 1_000_000_000) as u64).max(1);
    }

    /// Attach a cable to a host: it sees whatever the core presents from now on.
    pub fn attach(&mut self, now: u64, link: UsbLink) {
        self.now = now;
        self.link = Some(Box::new(link));
        self.pullup_seen = false;
        self.notify_pullup();
    }

    /// After a chip reset: the same cable, at the time it had, on a core back at its reset values.
    pub fn reattach(&mut self, now: u64, link: Box<UsbLink>) {
        self.vbus = link.port().power;
        self.now = now;
        self.link = Some(link);
        self.pullup_seen = true;
        self.notify_pullup();
    }

    /// The cable's work is due: `run` it with the memory the DMA reaches.
    #[inline]
    pub fn pending(&self) -> bool { self.pending }

    /// Let the link carry out what is due at the current time, and (in host DMA mode) issue
    /// the one scheduler packet `tick` armed: both move payload through `mem`.
    pub fn run(&mut self, mem: &mut dyn DmaMemory) {
        self.pending = false;
        if self.gusbcfg & gusbcfg::FHMOD != 0 { self.host_sched_step(mem); }
        let Some(mut link) = self.link.take() else { return };
        link.service(self.now, self, mem);
        self.link = Some(link);
        self.notify_pullup();
    }

    /// `--debug usb_otg` is on.
    pub fn logging(&self) -> bool { self.log }

    fn frame_ticks(&self) -> u64 { self.frame }

    /// Next host (micro)frame boundary after now (HFNUM frames run from port enable).
    fn host_next_frame_at(&self) -> u64 {
        let f = self.frame_ticks().max(1);
        self.host_enabled_at.saturating_add((self.now.saturating_sub(self.host_enabled_at) / f + 1) * f)
    }

    /// GINTSTS.SOF: a (micro)frame has started since software last cleared it. In host
    /// mode the frame counter is HFNUM's (struct.h:394-400 frnum/frrem from port enable),
    /// so SOFs are generated there too — the guest's cue for its own bInterval countdown
    /// over periodic channels (TinyUSB handle_sof_irq's uframe_countdown).
    fn sof_due(&self) -> bool {
        if self.gusbcfg & gusbcfg::FHMOD != 0 && self.hprt_prtena && !self.host_reset_active {
            if self.now < self.host_enabled_at { return false; }
            let f = self.frame_ticks().max(1);
            let last = self.host_enabled_at + (self.now - self.host_enabled_at) / f * f;
            return last > self.sof_ack;
        }
        let Some(since) = self.sof_since else { return false };
        let f = self.frame_ticks().max(1);
        let last = self.now / f * f;
        last >= since && last > self.sof_ack
    }

    /// B-session valid, or its override (GOTGCTL.BVALOEN/BVALOVAL).
    fn bvalid(&self) -> bool { if self.gotgctl & gotgctl::BVALOEN != 0 { self.gotgctl & gotgctl::BVALOVAL != 0 } else { self.vbus } }

    /// D+ pulled up where the host sees it: a session, device mode, no soft disconnect, and a
    /// PHY connecting the core to the cable. With FHMOD the PHY belongs to the host port
    /// (HPRT.PrtPwr drives VBUS instead), so the device pull-up yields and reads disconnected.
    pub fn pullup(&self) -> bool { self.phy && self.bvalid() && self.gusbcfg & gusbcfg::FHMOD == 0 && self.dctl & dctl::SDIS == 0 }

    /// Connect the core to the cable's PHY or take it away. Without one the host sees no pull-up,
    /// so it never resets or enumerates the device.
    pub fn set_phy(&mut self, on: bool) {
        if on == self.phy { return; }
        self.phy = on;
        self.notify_pullup();
        if self.gusbcfg & gusbcfg::FHMOD != 0 { self.host_port_sync(); }
    }

    fn notify_pullup(&mut self) {
        let p = self.pullup();
        if p == self.pullup_seen { return; }
        let now = self.now;
        if let Some(l) = &mut self.link { self.pullup_seen = p; l.device_pullup(now, p); }
    }

    // ---- host mode (GUSBCFG.FHMOD set; every entry below is gated on it, so device mode pays
    // one bit test): the root-port state machine, host channel 0, and the channel-0 token
    // scheduler (`host_sched_step`, DMA mode) issuing tokens to the `UsbHostPeer` in
    // `host_peer` (a speed-only `host_device` leaves tokens unanswered).

    /// `ms` in `cfg.hz` ticks, at least 1 (the reset/resume widths the port machine holds).
    fn host_ms_ticks(&self, ms: u64) -> u64 { ((self.cfg.hz as u128 * ms as u128 / 1000) as u64).max(1) }
    /// Bus-reset width: TDRSTR, 50 ms from a root port (USB 2.0 §7.1.7.5; `UsbTiming`'s
    /// `reset_ns` default in link.rs is the same 50 ms).
    fn host_reset_ticks(&self) -> u64 { self.host_ms_ticks(50) }
    /// Resume signaling width: TDRSMDN, 20 ms (USB 2.0 §7.1.7.7; link.rs `resume_ns`).
    fn host_resume_ticks(&self) -> u64 { self.host_ms_ticks(20) }

    /// Plug (or unplug) the downstream device on the root port, presence and speed only: no
    /// token function hangs on the port, so the scheduler's tokens go unanswered. Connect is
    /// only detected with host mode forced, the PHY routed to this core and HPRT.PrtPwr set,
    /// as on the wire.
    pub fn set_host_device(&mut self, dev: Option<Speed>) {
        self.host_peer = None;
        self.host_device = dev;
        if self.gusbcfg & gusbcfg::FHMOD != 0 { self.host_port_sync(); }
    }
    /// The downstream device currently plugged in, if any.
    pub fn host_device(&self) -> Option<Speed> { self.host_device }
    /// Plug a downstream device function (`UsbHostPeer`) in on the root port at `speed`: the
    /// token slot of the host scheduler, and the presence the port machine connects to (it
    /// replaces any earlier peer). The speed stands until `set_host_device`/`set_host_peer`
    /// replaces the device.
    pub fn set_host_peer(&mut self, peer: Box<dyn UsbHostPeer>, speed: Speed) {
        self.host_peer = Some(peer);
        self.host_device = Some(speed);
        if self.gusbcfg & gusbcfg::FHMOD != 0 { self.host_port_sync(); }
    }
    /// A downstream device function is installed on the port (tokens have somewhere to go).
    pub fn has_host_peer(&self) -> bool { self.host_peer.is_some() }

    /// PrtConnSts follows power & presence; a rising edge latches PrtConnDet, a falling edge
    /// latches GINTSTS.DisconnInt, disables the port (PrtEnChng) and halts every channel — the
    /// timeout-shaped status a vanished device gets, never a completion.
    fn host_port_sync(&mut self) {
        let conn = self.gusbcfg & gusbcfg::FHMOD != 0 && self.phy && self.hprt_power && self.host_device.is_some();
        if conn == self.hprt_connsts { return; }
        self.hprt_connsts = conn;
        if conn { self.hprt_conndet = true; return; }
        self.gintsts |= gint::DISCONNINT;
        if self.hprt_prtena { self.hprt_prtena = false; self.hprt_enchng = true; }
        self.hprt_susp = false; self.hprt_res = false; self.host_resume_at = None; self.host_speed = None;
        for ch in 0..reg::NUM_HOST_CHAN {
            self.host_sched[ch] = HostSched::default(); self.host_sched_at[ch] = None;
            if self.hc[ch].char & hcchar::CHENA != 0 { self.hc[ch].char &= !hcchar::CHENA; self.hc[ch].int |= hcint::CHHLTD | hcint::XACTERR; }
        }
    }

    /// A bus reset whose minimum width has elapsed and whose deassert is written or fallen due:
    /// with a device connected the port enables at its speed (PrtSpd: high 0, full 1, low 2 —
    /// `usb_dwc_speed_t`, IDF v5.5.4 hal/include/hal/usb_dwc_types.h:27-29; no low-speed device
    /// exists in `Speed`), with none it simply ends.
    fn complete_host_reset(&mut self) {
        self.host_reset_active = false; self.host_reset_pending = false;
        self.hprt_susp = false; self.hprt_res = false; self.host_resume_at = None;
        if self.hprt_connsts {
            if let Some(spd) = self.host_device {
                self.hprt_prtena = true; self.hprt_enchng = true;
                self.host_speed = Some(spd); self.host_enabled_at = self.now; self.sof_ack = self.now;
                self.set_speed(Some(spd));
            }
        }
    }

    /// HPRT readback: RO status composed from the port state, RW bits as stored.
    fn hprt(&self) -> u32 {
        let lnsts = if self.hprt_power && self.hprt_connsts && !self.host_reset_active && !self.hprt_susp { hprt::LNSTS_J } else { hprt::LNSTS_SE0 };
        let spd = if self.hprt_prtena { match self.host_speed { Some(Speed::High) => 0, Some(Speed::Full) | None => 1 } } else { 0 };
        (self.hprt_connsts as u32) | (self.hprt_conndet as u32) << 1 | (self.hprt_prtena as u32) << 2 | (self.hprt_enchng as u32) << 3
            | (self.hprt_ovrchng as u32) << 5 | (self.hprt_res as u32) << 6 | (self.hprt_susp as u32) << 7
            | (self.host_reset_active as u32) << 8 | lnsts << hprt::LNSTS_SHIFT | (self.hprt_power as u32) << 12
            | self.hprt_tstctl << hprt::TSTCTL_SHIFT | (spd & 3) << hprt::SPD_SHIFT
    }

    /// HPRT write, as the ll read-modify-writes present it (usb_dwc_ll.h:562-671): W1C bits clear
    /// on a written 1, RW bits (Pwr/Res/Susp/Rst/TstCtl) take the written level. The reset level
    /// is held for at least the bus-reset width: deasserting early leaves PrtRst reading 1 until
    /// the width elapses (`host_tick` completes it), deasserting late completes at the write.
    fn write_hprt(&mut self, v: u32) {
        if v & hprt::CONNDET != 0 { self.hprt_conndet = false; }
        if v & hprt::ENCHNG != 0 { self.hprt_enchng = false; }
        if v & hprt::OVRCURRCHNG != 0 { self.hprt_ovrchng = false; }
        if v & hprt::ENA != 0 && self.hprt_prtena {
            self.hprt_prtena = false; self.hprt_enchng = true; self.hprt_susp = false; self.hprt_res = false;
            self.host_resume_at = None; self.host_speed = None;
        }
        self.hprt_tstctl = (v >> hprt::TSTCTL_SHIFT) & 0xf;
        if v & hprt::RST != 0 {
            if !self.host_reset_active {
                self.host_reset_active = true; self.host_reset_at = self.now;
                self.hprt_prtena = false; self.host_speed = None; self.hprt_susp = false; self.hprt_res = false; self.host_resume_at = None;
            }
            self.host_reset_pending = false;
        } else if self.host_reset_active {
            if self.now >= self.host_reset_at.saturating_add(self.host_reset_ticks()) { self.complete_host_reset(); } else { self.host_reset_pending = true; }
        }
        self.hprt_susp = v & hprt::SUSP != 0 && !self.host_reset_active;
        if v & hprt::RES != 0 && !self.hprt_res {
            // resume signaling: K for the resume width, suspend dropped; the core clears PrtRes
            self.hprt_res = true; self.hprt_susp = false; self.host_resume_at = Some(self.now.saturating_add(self.host_resume_ticks()));
        } else if v & hprt::RES == 0 { self.hprt_res = false; self.host_resume_at = None; }
        self.hprt_power = v & hprt::PWR != 0;
        if !self.hprt_power {
            if self.hprt_prtena { self.hprt_enchng = true; }
            self.hprt_prtena = false; self.hprt_susp = false; self.hprt_res = false; self.host_resume_at = None;
            self.host_reset_active = false; self.host_reset_pending = false; self.host_speed = None;
        }
        self.host_port_sync();
    }

    /// HCCHARn write (usb_dwc_struct.h:457-467): stored fields take the written value, ChEna is
    /// sticky-set-only (the ll enables with a bitfield set, usb_dwc_ll.h:678-683), and a ChDis
    /// write halts the channel (ll:688-691) — ChEna cleared, CHHLTD raised — whatever ChEna the
    /// same write carried.
    fn write_hcchar(&mut self, ch: usize, v: u32) {
        let old = self.hc[ch].char;
        let mut c = (old & !hcchar::RW) | (v & hcchar::RW);
        if v & hcchar::CHENA != 0 || old & hcchar::CHENA != 0 { c |= hcchar::CHENA; }
        self.hc[ch].char = c;
        // a rising ChEna starts a fresh scheduler activation, due at the next tick
        if old & hcchar::CHENA == 0 && v & hcchar::CHENA != 0 { self.host_sched[ch] = HostSched::default(); self.host_sched_at[ch] = Some(self.now); }
        if v & hcchar::CHDIS != 0 { self.hc[ch].char &= !hcchar::CHENA; self.hc[ch].int |= hcint::CHHLTD; self.host_sched[ch] = HostSched::default(); self.host_sched_at[ch] = None; }
    }

    /// HCTSIZn's stored mask for this instance (see `hctsiz`): guest values masked, never panic.
    fn hctsiz_mask(&self) -> u32 { self.xfer_mask(1) | (self.pkt_mask(1, false) << PKTCNT_SHIFT) | 3 << HCTSIZ_PID_SHIFT | HCTSIZ_DOPNG }

    /// Decode a host channel register offset (0x500 + 0x20 n, field at +0/+4/+8/+0xc/+0x10/+0x14,
    /// usb_dwc_struct.h host channel array): `Some((channel, field offset))`, else `None` so
    /// the remaining reserved slots keep their RAM storage.
    fn host_chan_reg(off: u32) -> Option<(usize, u32)> {
        if !(reg::HC0..reg::HC0 + reg::NUM_HOST_CHAN as u32 * reg::HC_STRIDE).contains(&off) { return None; }
        let rel = off - reg::HC0;
        Some(((rel / reg::HC_STRIDE) as usize, rel % reg::HC_STRIDE))
    }

    /// HAINT: each channel's summary bit (HCINTn & HCINTMSKn non-empty), as the databook ORs channels.
    fn haint(&self) -> u32 {
        let mut v = 0;
        for (ch, c) in self.hc.iter().enumerate() { if c.int & c.intmsk != 0 { v |= 1 << ch; } }
        v
    }

    /// HFNUM: frames since the port enabled, and ticks left in the current frame (tick-domain
    /// FrRem; periodic scheduling is the deferred scheduler's business, not readback's).
    fn hfnum(&self) -> u32 {
        if !self.hprt_prtena || self.hprt_susp || self.host_reset_active { return 0; }
        let f = self.frame_ticks().max(1);
        let e = self.now.saturating_sub(self.host_enabled_at);
        ((e / f) & 0xffff) as u32 | ((f - e % f).min(0xffff) as u32) << 16
    }

    /// The host machine's next absolute deadline (reset-width completion, resume end).
    fn host_deadline(&self) -> Option<u64> {
        let rst = (self.host_reset_pending && self.host_reset_active).then(|| self.host_reset_at.saturating_add(self.host_reset_ticks()));
        match (rst, self.host_resume_at) { (Some(a), Some(b)) => Some(a.min(b)), (a, b) => a.or(b) }
    }

    /// One host tick: connect edges, a due reset completion, a finished resume signal.
    fn host_tick(&mut self) {
        self.host_port_sync();
        if self.host_reset_pending && self.host_reset_active && self.now >= self.host_reset_at.saturating_add(self.host_reset_ticks()) { self.complete_host_reset(); }
        if let Some(at) = self.host_resume_at { if self.now >= at { self.hprt_res = false; self.host_resume_at = None; } }
        // a due scheduler packet arms `run` (the DMA-memory seam): `tick` has no memory, so
        // the packet itself issues there, one per armed tick
        if (0..reg::NUM_HOST_CHAN).any(|ch| self.host_sched_due(ch)) { self.pending = true; }
    }

    // ---- host scheduler, channels 0-7: one packet per armed tick, round-robin over the
    // enabled channels, paced one packet per channel per (micro)frame. DMA mode moves
    // payload through HCDMAn; slave mode (GAHBCFG.DMAEN clear) pops OUT/SETUP packets from
    // the guest's DFIFO[ch] staging (DFIFO0 for channel 0, the shared NP TX FIFO port, also
    // the fallback NP source) and pushes IN packets into the shared RX FIFO behind host
    // GRXSTSP words (`host_rxsts`). Seams, named: QTD scatter/gather, HCSPLT split
    // transactions, and HS bulk-OUT PING (HCTSIZ.DoPING) are modelled as detailed below;
    // a data activation (PID DATA0/DATA1) runs its packets with no status stage, a SETUP
    // activation (control endpoint 0 only, on any channel) runs setup+data+status whole
    // (a SETUP programmed with PktCnt 1 completes as a setup-only stage).
    //
    // Slave-mode host datapath: `rxsts` carries only the device GRXSTSP codes (used only
    // when FHMOD is clear; `pop_rx_status` raises DOEPINT0 SETUP/STPKTRX for those alone),
    // host status words come from `host_rxsts`, DFIFO writes under FHMOD stage per host
    // channel (`host_tx[ch]`) instead of per device IN endpoint, and GNPTXSTS/HPTXSTS
    // report the staged FIFO/queue space (`gnptxsts_host`/`hptxsts_host`). Device-mode
    // FIFO behaviour is unchanged: every host branch above is gated on FHMOD.

    // Periodic scheduling assessment: modelled here is the buffer-DMA/slave path —
    // PerSchedEna + OddFrm/HFNUM parity (`host_periodic_ready`), one packet per channel
    // per (micro)frame, host SOFs from HFNUM for a guest bInterval countdown — plus, when
    // HCFG.DescDMA is set (usb_dwc_ll_hcfg_en_scatt_gatt_dma, usb_dwc_ll.h:418-421) and
    // HFLBADDR is non-zero, the descriptor-DMA frame-list walk (`host_frame_list_due`):
    // FRListEn (struct.h:377; usb_dwc_ll_hcfg_set_num_frame_list_entries, ll:398-419:
    // 8/16/32/64 entries) sizes the list in memory at HFLBADDR (struct.h:427-432;
    // usb_dwc_ll_hflbaddr_set_base_addr, ll:529-531, 512-byte aligned, masked here), each
    // entry's channel bitmask per `frlist` above; the slot for the current HFNUM
    // gates periodic channels (the OddFrm parity is superseded in this mode, PerSchedEna
    // still applies), non-periodic channels run as before. Within a due slot, a
    // high-speed periodic channel with HCCHAR MultiCnt > 1 (no split; see `hcchar`)
    // issues up to that many packets before the next slot is armed: the frame-list
    // walk (or the OddFrm parity, unflipped until the slot's last attempt) still
    // gates the slot, MPS/QTD boundaries and per-packet toggle progression apply
    // per packet inside it, and the budget resets at every next-slot arming
    // (`host_sched_next`). At full speed the budget is 1 whatever EC holds: the FS
    // SCHED_INFO setter ignores tokens_per_frame and forces 0xFF (esp32s3
    // usb_dwc_ll.h:824-837; hal.c:388-403 "For FS endpoints sched_info is always
    // 0xFF"), and a FS endpoint's maxp_mult is 1. The three seams that were
    // deferred here are sourced from the IDF v5.5.4 tree on the build machine (the headers
    // are not in this repo tree; paths are ~/esp-idf-v5.5.4/...):
    // - QTD scatter/gather: struct + setters in hal/esp32p4/include/hal/usb_dwc_ll.h:120-167,
    //   941-1028 (S3 copy ll:112-166, 890-977); walked by `host_qtd_complete` below when the
    //   head QTD at HCDMAn is active (no per-channel mode bit exists — see `qtd` module).
    // - Split transactions: HCSPLTn fields in soc/esp32p4/include/soc/usb_dwc_struct.h:
    //   548-558 (the S3 struct has only a reserved word at +4, :1028-1036, S3 is FS-only);
    //   no ll setter exists in the IDF tree (grep hcsplt over hal/esp32p4 + usb_dwc_hal.c:
    //   0 hits), so SSPLIT/CSPLIT sequencing around each packet is this model's, flagged as
    //   such at `Pid::SplitStart`.
    // - HS bulk-OUT PING: usb_dwc_ll_hctsiz_set_dopng, hal/esp32p4 usb_dwc_ll.h:834-848
    //   (dopng = enable && !epdir; NYET in scatter/gather auto-enables PING, the application
    //   disables it for the next transfer; the S3 setter is a no-op, ll:817-819, FS only).
    //
    /// Host slave (FIFO) mode: FHMOD forced and DMAEN clear. Device slave mode is the same
    /// DMAEN bit without FHMOD; the two datapaths dispatch on FHMOD at DFIFO/RX-status time.
    fn host_slave(&self) -> bool { self.gusbcfg & gusbcfg::FHMOD != 0 && self.slave_mode() }
    /// Channel `ch` is periodic by its live HCCHAR EPType (isochronous/interrupt,
    /// struct.h HCCHAR eptype 19:18): its TX staging counts against the periodic FIFO.
    fn host_is_periodic(&self, ch: usize) -> bool {
        let t = (self.hc[ch].char >> hcchar::EPTYPE_SHIFT) & 3;
        t == hcchar::EPTYPE_ISO || t == hcchar::EPTYPE_INTR
    }
    /// Request-queue depth of the NP/periodic TX queue (GHWCFG2 NPTxQDepth 23:22 /
    /// PTxQDepth 25:24, dwc2_type.h dwc2_ghwcfg2_t: 0 = 2, 1 = 4, 2 = 8).
    fn host_queue_depth(&self, periodic: bool) -> u32 {
        let bits = if periodic { (self.cfg.ghwcfg[1] >> 24) & 3 } else { (self.cfg.ghwcfg[1] >> 22) & 3 };
        match bits { 0 => 2, 1 => 4, _ => 8 }
    }
    /// Bytes staged in DFIFO windows of channels of one class (NP or periodic) at once.
    fn host_tx_staged(&self, periodic: bool) -> usize {
        let mut n = 0;
        for ch in 0..reg::NUM_HOST_CHAN { if self.host_is_periodic(ch) == periodic { n += self.host_tx[ch].len(); } }
        n
    }
    fn host_tx_empty(&self, periodic: bool) -> bool { self.host_tx_staged(periodic) == 0 }
    /// Free words of the NP (GNPTXFSIZ depth, struct.h:246-252) or periodic (HPTXFSIZ depth,
    /// struct.h:351-357) TX FIFO: depth less the staged whole words.
    fn host_tx_free_words(&self, periodic: bool) -> u32 {
        let depth = if periodic { (self.hptxfsiz >> 16) & 0xffff } else { (self.gnptxfsiz >> 16) & 0xffff };
        depth.saturating_sub(self.host_tx_staged(periodic).div_ceil(4) as u32)
    }
    /// Queue space left: depth less one request entry per enabled channel of the class
    /// (the entry an IN token or an OUT packet occupies in this model); QTop reads 0 idle.
    fn host_req_avail(&self, periodic: bool) -> u32 {
        let mut used = 0;
        for ch in 0..reg::NUM_HOST_CHAN { if self.host_is_periodic(ch) == periodic && self.hc[ch].char & hcchar::CHENA != 0 { used += 1; } }
        self.host_queue_depth(periodic).saturating_sub(used)
    }
    /// GNPTXSTS (struct.h:254-262) in host slave mode: NP FIFO space + NP queue space.
    fn gnptxsts_host(&self) -> u32 { self.host_tx_free_words(false) | self.host_req_avail(false) << 16 }
    /// HPTXSTS (struct.h:402-409, 0x410) in host slave mode: periodic FIFO + queue space
    /// (usb_dwc_ll_hptxsts_get_ptxq_space_avail / usb_dwc_ll_ptxsts_get_ptxf_space_avail,
    /// usb_dwc_ll.h:487-494).
    fn hptxsts_host(&self) -> u32 { self.host_tx_free_words(true) | self.host_req_avail(true) << 16 }
    /// Copy the next `len` staged bytes for channel `ch` without consuming them (a NAKed
    /// packet stays queued for its retry, as a DMA buffer does). False when the packet is
    /// not fully staged yet: the scheduler defers a frame rather than issuing a short or
    /// fabricated packet. Source order: the channel's own DFIFO window, then (non-periodic
    /// only) DFIFO0's shared NP staging.
    fn host_fifo_peek(&self, ch: usize, periodic: bool, len: usize, buf: &mut [u8]) -> bool {
        let src = if self.host_tx[ch].len() >= len { Some(ch) }
            else if !periodic && ch != 0 && !self.host_is_periodic(0) && self.host_tx[0].len() >= len { Some(0) } else { None };
        let Some(src) = src else { return false };
        for (i, slot) in buf[..len].iter_mut().enumerate() { *slot = self.host_tx[src][i]; }
        true
    }
    /// Consume one ACKed packet from the staging `host_fifo_peek` read, pad bytes of its
    /// last word included (DFIFO writes are whole words, as in device slave TX).
    fn host_fifo_drain(&mut self, ch: usize, len: usize) {
        if len == 0 { return; }
        let src = if self.host_tx[ch].len() >= len { ch } else { 0 };
        let n = len.min(self.host_tx[src].len());
        self.host_tx[src].drain(..n).count();
        let pad = (4 - len % 4) % 4;
        let keep = pad.min(self.host_tx[src].len());
        self.host_tx[src].drain(..keep).count();
    }
    /// Push one IN packet's host RX status (+ a complete status at a stage/transfer end):
    /// IN_DATA with the packet's bytes (padded by `push_rx` as the FIFO stores them), then
    /// IN_COMPLETE with BCnt 0. A zero-length packet carries no IN_DATA word.
    fn host_push_in(&mut self, ch: usize, data: &[u8], toggle: bool, complete: bool) {
        let dpid = if toggle { 2 } else { 0 }; // DPID field (struct.h:225-236): DATA1 = 2
        if !data.is_empty() { self.push_rx(ch as u8, data.len() as u16, host_rxsts::IN_DATA, dpid, data); }
        if complete { self.push_rx(ch as u8, 0, host_rxsts::IN_COMPLETE, dpid, &[]); }
    }

    /// Base enable for channel `ch`, time and schedule aside: FHMOD, port enabled and not
    /// suspended or resetting, ChEna set and ChDis clear (HCCHARn/HCTSIZn/HCDMAn layout,
    /// usb_dwc_struct.h:457-519; channel enable/disable sequencing usb_dwc_ll.h:678-691).
    fn host_chan_enabled(&self, ch: usize) -> bool {
        self.gusbcfg & gusbcfg::FHMOD != 0 && self.hprt_prtena && !self.hprt_susp && !self.host_reset_active
            && self.hc[ch].char & hcchar::CHENA != 0 && self.hc[ch].char & hcchar::CHDIS == 0
    }
    /// Periodic frame gate (usb_dwc_struct.h:369-383 HCFG perschedena/frlisten; HCCHAR
    /// OddFrm; HFNUM frnum struct.h:394-400): a periodic channel issues only while
    /// HCFG.PerSchedEna (usb_dwc_ll_hcfg_en_perio_sched, usb_dwc_ll.h:383-386) is set and —
    /// in buffer-DMA/slave mode — the frame counter's parity matches HCCHAR.OddFrm
    /// (usb_dwc_ll_hcchar_set_odd_frame / _set_even_frame, ll:693-700). In descriptor-DMA
    /// frame-list mode (`host_frame_list_active`) the frame-list slot is the gate instead
    /// (`host_frame_list_due`, checked with DMA memory in `host_sched_step`); the parity
    /// check is superseded there, not duplicated (a slot recurs at one parity only, so
    /// applying both would deadlock a channel scheduled every Nth frame). Non-periodic
    /// channels always pass. The core flips OddFrm after each periodic attempt that
    /// ends its slot (`host_sched_step`; a MultiCnt channel's intra-slot packets leave
    /// it unflipped, so this parity still matches the current (micro)frame for them),
    /// so successive packets land in successive (micro)frames at the
    /// one-packet-per-frame pace `host_sched_next` sets (MultiCnt: up to that many
    /// packets in the slot first, see `hcchar`).
    fn host_periodic_ready(&self, ch: usize) -> bool {
        if !self.host_is_periodic(ch) { return true; }
        if self.hcfg & hcfg::PER_SCHED_ENA == 0 { return false; }
        if self.host_frame_list_active() { return true; }
        ((self.hfnum() & 1) != 0) == (self.hc[ch].char & hcchar::ODDFRM != 0)
    }
    /// Frame-list walk active: descriptor DMA on (HCFG.DescDMA, ll:418-421) with a
    /// programmed base (HFLBADDR, struct.h:427-432). FRListEn always encodes a length
    /// (ll:398-419), so it needs no separate enable; with DescDMA clear the list is never
    /// walked and buffer-DMA periodic scheduling (OddFrm parity above) applies, as before.
    fn host_frame_list_active(&self) -> bool { self.hcfg & hcfg::DESC_DMA != 0 && self.hflbaddr != 0 }
    /// Frame-list length in entries (FRListEn, ll:398-419: 0=8, 1=16, 2=32, 3=64); the
    /// walk is capped at this count, the index wrapping modulo it.
    fn host_frame_list_count(&self) -> u32 {
        match (self.hcfg >> hcfg::FR_LIST_SHIFT) & 3 { 0 => 8, 1 => 16, 2 => 32, _ => 64 }
    }
    /// The current frame's slot: HFNUM frnum (struct.h:394-400) modulo the list length
    /// (FS frames and HS microframes alike in this model, HFNUM counting each).
    fn host_frame_list_index(&self) -> u32 { (self.hfnum() & 0xffff) % self.host_frame_list_count() }
    /// Walk the current frame-list slot for periodic channel `ch` (DescDMA + HFLBADDR
    /// active, see `host_frame_list_active`): read the 32-bit entry at the 512-byte-masked
    /// HFLBADDR (ll:529-531) plus `index` words through the DMA seam — never a guest-pointer
    /// dereference, so an unmapped base is a DMA fault, not a panic. `Match` when the entry
    /// has channel `ch`'s bit set (`frlist` channel-bitmask layout, hal.c:383-386); `Defer`
    /// when the slot is empty or names only other channels (the caller retries next frame);
    /// `Fault` when the entry read faults — `ch` is halted at once with AHBERR|CHHLTD
    /// (`host_dma_fault`, HCINT struct.h:474-487) and counted in `stats.dma_faults`.
    fn host_frame_list_due(&mut self, mem: &mut dyn DmaMemory, ch: usize) -> FlDue {
        let addr = (self.hflbaddr & !0x1ff).wrapping_add(self.host_frame_list_index() * 4);
        let mut b = [0u8; 4];
        if mem.read(addr, &mut b).is_err() { self.host_dma_fault(ch); return FlDue::Fault; }
        let e = u32::from_le_bytes(b);
        if e & frlist::chan_bit(ch) != 0 { FlDue::Match } else { FlDue::Defer }
    }
    /// Channel `ch` may issue a packet now, time aside: base enable plus the periodic
    /// frame gate. Both datapaths are modelled, so GAHBCFG.DMAEN no longer gates
    /// readiness; it selects the payload source instead (see `host_sched_step`).
    fn host_ready(&self, ch: usize) -> bool { self.host_chan_enabled(ch) && self.host_periodic_ready(ch) }
    fn host_sched_due(&self, ch: usize) -> bool { self.host_ready(ch) && self.host_sched_at[ch].is_none_or(|at| self.now >= at) }
    /// Halt channel `ch` with `bits` (CHHLTD always): ChEna cleared, scheduler activation ended.
    fn host_channel_halt(&mut self, ch: usize, bits: u32) {
        self.hc[ch].int |= bits | hcint::CHHLTD;
        self.hc[ch].char &= !hcchar::CHENA;
        self.host_sched[ch] = HostSched::default(); self.host_sched_at[ch] = None;
    }
    fn host_dma_fault(&mut self, ch: usize) { self.stats.dma_faults += 1; self.host_channel_halt(ch, hcint::AHBERR); }
    /// HCTSIZn's XferSize/PktCnt fields (instance counter widths, as `hctsiz_mask`).
    fn host_tsiz_fields(&self, ch: usize) -> (u32, u32) {
        (self.hc[ch].tsiz & self.xfer_mask(1), self.hc[ch].tsiz >> PKTCNT_SHIFT & self.pkt_mask(1, false))
    }
    /// Decrement XferSize by `bytes` and PktCnt by one (saturating, masked); returns PktCnt left.
    fn host_tsiz_dec(&mut self, ch: usize, bytes: u32) -> u32 {
        let (x, p) = self.host_tsiz_fields(ch);
        let (x, p) = (x.saturating_sub(bytes), p.saturating_sub(1));
        self.hc[ch].tsiz = (self.hc[ch].tsiz & !(self.xfer_mask(1) | self.pkt_mask(1, false) << PKTCNT_SHIFT))
            | (x & self.xfer_mask(1)) | (p & self.pkt_mask(1, false)) << PKTCNT_SHIFT;
        p
    }
    /// Bounded retry after a Nak/no-answer token (data, SSPLIT or CSPLIT): NAK is reported in
    /// HCINT, the activation retries next frame and halts XACTERR past `HOST_MAX_RETRIES`
    /// (the current QTD, if any, is written back PKTERR first). Always returns: the caller
    /// ends its step here (deferred or halted).
    fn host_token_retry(&mut self, mem: &mut dyn DmaMemory, ch: usize, status: HostStatus, qtd_mode: bool) {
        if status == HostStatus::Nak { self.hc[ch].int |= hcint::NAK; self.stats.naks += 1; }
        if status == HostStatus::Nyet { self.hc[ch].int |= hcint::NYET; }
        let r = self.host_sched[ch].retries + 1;
        self.host_sched[ch].retries = r;
        if r > HOST_MAX_RETRIES {
            if qtd_mode { self.host_qtd_writeback(mem, ch, qtd::STATUS_PKTERR); }
            self.host_channel_halt(ch, hcint::XACTERR); return;
        }
        self.host_sched_next(ch);
    }
    /// Issue one token to the installed peer; no peer installed answers `None` (no response).
    fn host_peer_token(&mut self, pid: Pid, addr: u8, ep: u8, data: &mut [u8]) -> (HostStatus, usize) {
        let Some(mut peer) = self.host_peer.take() else { return (HostStatus::None, 0) };
        let r = peer.token(pid, addr, ep, data);
        self.host_peer = Some(peer);
        r
    }
    /// One QTD at `base + idx*8` through the DMA seam: (word 0, buffer pointer). The address
    /// arithmetic wraps and the seam bounds-checks, so a wild list base is an Err, never a
    /// panic on a guest pointer (`qtd` module layouts).
    fn host_qtd_read(mem: &mut dyn DmaMemory, base: u32, idx: u32) -> Result<(u32, u32), ()> {
        let mut b = [0u8; 8];
        mem.read(base.wrapping_add(idx.wrapping_mul(8)), &mut b).map_err(|_| ())?;
        Ok((u32::from_le_bytes(b[..4].try_into().unwrap()), u32::from_le_bytes(b[4..].try_into().unwrap())))
    }
    /// QTD word 0's xfer_size mask for this endpoint type (12 bits areochronous, else 17,
    /// usb_dwc_ll.h:122-163).
    fn host_qtd_xfer_mask(ep_type: u32) -> u32 { if ep_type == hcchar::EPTYPE_ISO { qtd::XFER_MASK_ISO } else { qtd::XFER_MASK_NONISO } }
    /// Write back the current QTD: active cleared (ll:1020-1024 read it as NOT_EXECUTED while
    /// set), status code and the bytes remaining in word 0's xfer_size, every other programmed
    /// bit (intr_cplt/eol/is_setup/aqtd) preserved. Best-effort: a faulting writeback address
    /// was read fault-free moments ago, and the caller halts AHBERR on the fault that matters.
    fn host_qtd_writeback(&mut self, mem: &mut dyn DmaMemory, ch: usize, status_code: u32) {
        let s = self.host_sched[ch];
        let mask = Self::host_qtd_xfer_mask(s.ep_type);
        let word = (s.qtd_word & !(qtd::ACTIVE | qtd::STATUS_MASK | mask))
            | (s.qtd_rem & mask) | (status_code & 3) << qtd::STATUS_SHIFT;
        let _ = mem.write(s.qtd_base.wrapping_add(s.qtd_idx.wrapping_mul(8)), &word.to_le_bytes());
    }
    /// Finish the current QTD successfully (writeback `STATUS_SUCCESS`): halt the channel
    /// XFERCOMPL when its eol bit is set (ll:961-964 "halt the channel at this qtd"), when
    /// the NTD count is exhausted, or when the next entry is NULL/inactive (the all-zero
    /// null QTD, ll:1002-1006, terminates the chain here); otherwise load the next QTD —
    /// a read fault halts AHBERR — and mirror its index into HCDMAn[8:3] (ll:901-902,908-911).
    /// Returns true when the channel halted (the caller returns without arming a packet).
    fn host_qtd_complete(&mut self, mem: &mut dyn DmaMemory, ch: usize) -> bool {
        self.host_qtd_writeback(mem, ch, qtd::STATUS_SUCCESS);
        let s = self.host_sched[ch];
        if s.qtd_intr { self.hc[ch].int |= hcint::XFERCOMPL; } // intr_cplt: interrupt at this QTD (ll:961-963)
        if s.qtd_eol || s.qtd_idx + 1 >= s.qtd_count { self.host_channel_halt(ch, hcint::XFERCOMPL); return true; }
        let (word, buf) = match Self::host_qtd_read(mem, s.qtd_base, s.qtd_idx + 1) {
            Ok(v) => v, Err(()) => { self.host_dma_fault(ch); return true; }
        };
        if word & qtd::ACTIVE == 0 { self.host_channel_halt(ch, hcint::XFERCOMPL); return true; }
        let mask = Self::host_qtd_xfer_mask(s.ep_type);
        let sc = &mut self.host_sched[ch];
        sc.qtd_idx += 1; sc.qtd_word = word; sc.qtd_buf = buf;
        sc.qtd_rem = word & mask; sc.qtd_off = 0; sc.data_rem = sc.qtd_rem;
        sc.qtd_eol = word & qtd::EOL != 0; sc.qtd_intr = word & qtd::INTR_CPLT != 0;
        sc.phase = if word & qtd::IS_SETUP != 0 && !sc.dir_in && sc.ep_type == hcchar::EPTYPE_CONTROL { HostPhase::Setup } else { HostPhase::Data };
        self.hc[ch].dma = (self.hc[ch].dma & qtd::LIST_BASE_MASK) | (sc.qtd_idx & 0x3f) << qtd::IDX_SHIFT;
        false
    }
    /// Snapshot one activation from HCCHARn/HCTSIZn/HCDMAn; false when it halted at once
    /// (MPSiz 0 cannot move a packet, or a SETUP PID outside control EP0 — SETUP is a control
    /// EP0 token only, usb_dwc_ll_hctsiz_set_pid, usb_dwc_ll.h:782-789, and the hardware
    /// defines no SETUP packet for bulk/interrupt channels, so none is faked). In descriptor
    /// DMA (`HCFG.DescDMA`, ll:442-444) with DMA mode on, an active head QTD at the HCDMAn
    /// list address (base masked to 512 bytes, index [8:3], ll:893-906) selects the QTD
    /// chain instead: its is_setup bit (OUT control only) or the channel direction picks the
    /// first phase, its xfer_size the first QTD's byte count, and NTD+1 (capped at the
    /// 64-entry list, ll:30,824-832) the chain length; a faulting head read halts AHBERR.
    /// An inactive head keeps the buffer path below byte-for-byte (see the `qtd` module).
    fn host_sched_snapshot(&mut self, ch: usize, mem: &mut dyn DmaMemory) -> bool {
        let (c, t) = (self.hc[ch].char, self.hc[ch].tsiz);
        let (xfer, pkt) = self.host_tsiz_fields(ch);
        let pidf = t >> HCTSIZ_PID_SHIFT & 3;
        let ep_type = (c >> hcchar::EPTYPE_SHIFT) & 3;
        let ep = ((c >> hcchar::EPNUM_SHIFT) & 0xf) as u8;
        let setup = pidf == 3 && ep_type == hcchar::EPTYPE_CONTROL && ep == 0;
        let mps = (c & hcchar::MPSIZ) as usize;
        let dir_in = c & hcchar::EPDIR != 0;
        let sp = self.hc[ch].splt;
        let (split, split_hub, split_port, split_xactpos, split_complete) = (
            sp & hcsplt::SPLTENA != 0, ((sp >> hcsplt::HUBADDR_SHIFT) & 0x7f) as u8,
            ((sp >> hcsplt::PRTADDR_SHIFT) & 0x7f) as u8, ((sp >> hcsplt::XACTPOS_SHIFT) & 3) as u8,
            sp & hcsplt::COMPSPLT != 0);
        // MultiCnt budget for this activation (`hcchar`): HS periodic only, and only
        // with no split (split re-reads EC as its error count). EC 0 (databook-reserved,
        // the value the ll hcchar_init leaves) and 1 both mean one packet per slot, as
        // before; FS ignores the field (see the periodic assessment above).
        let ec = ((c >> hcchar::MULTICNT_SHIFT) & 3) as u8;
        let multi = if (ep_type == hcchar::EPTYPE_ISO || ep_type == hcchar::EPTYPE_INTR)
            && !split && self.host_speed == Some(Speed::High) && ec > 1 { ec } else { 1 };
        if self.hcfg & hcfg::DESC_DMA != 0 && !self.host_slave() {
            let (base, idx) = (self.hc[ch].dma & qtd::LIST_BASE_MASK, (self.hc[ch].dma >> qtd::IDX_SHIFT) & 0x3f);
            match Self::host_qtd_read(mem, base, idx) {
                Err(()) => { self.host_dma_fault(ch); return false; }
                Ok((word, buf)) if word & qtd::ACTIVE != 0 => {
                    let rem = word & Self::host_qtd_xfer_mask(ep_type);
                    let qsetup = word & qtd::IS_SETUP != 0 && !dir_in && ep_type == hcchar::EPTYPE_CONTROL;
                    self.host_sched[ch] = HostSched { active: true, phase: if qsetup { HostPhase::Setup } else { HostPhase::Data },
                        control_full: false, setup_only: false,
                        devaddr: ((c >> hcchar::DEVADDR_SHIFT) & 0x7f) as u8, ep,
                        ep_type, mps, dir_in, dma_base: self.hc[ch].dma, offset: 0, data_rem: rem,
                        toggle: pidf == 2, status_in: !dir_in, retries: 0,
                        qtd: true, qtd_base: base, qtd_idx: idx,
                        qtd_count: (((t >> qtd::NTD_SHIFT) & 0xff) + 1).min(qtd::MAX_ENTRIES),
                        qtd_word: word, qtd_buf: buf, qtd_rem: rem, qtd_off: 0,
                        qtd_eol: word & qtd::EOL != 0, qtd_intr: word & qtd::INTR_CPLT != 0,
                        split, split_hub, split_port, split_xactpos, split_complete,
                        ping: t & HCTSIZ_DOPNG != 0, ping_next: false, multi, multi_used: 0 };
                    if mps == 0 { self.host_channel_halt(ch, hcint::XACTERR); return false; }
                    return true;
                }
                Ok(_) => {}
            }
        }
        self.host_sched[ch] = HostSched { active: true, phase: if setup { HostPhase::Setup } else { HostPhase::Data },
            control_full: setup, setup_only: setup && pkt == 1,
            devaddr: ((c >> hcchar::DEVADDR_SHIFT) & 0x7f) as u8, ep,
            ep_type, mps, dir_in, dma_base: self.hc[ch].dma, offset: 0, data_rem: xfer,
            toggle: pidf == 2, status_in: c & hcchar::EPDIR == 0, retries: 0,
            split, split_hub, split_port, split_xactpos, split_complete,
            ping: t & HCTSIZ_DOPNG != 0, ping_next: false, multi, multi_used: 0,
            ..HostSched::default() };
        if mps == 0 || (pidf == 3 && !setup) { self.host_channel_halt(ch, hcint::XACTERR); return false; }
        true
    }
    /// Arm channel `ch`'s next packet one (micro)frame out (NAK retries wait a frame, as on the wire).
    /// This is the next-slot arming every defer/retry/end path takes, so it also resets
    /// the MultiCnt budget count for the slot being entered.
    fn host_sched_next(&mut self, ch: usize) {
        self.host_sched[ch].multi_used = 0;
        self.host_sched_at[ch] = Some(self.now.saturating_add(self.frame_ticks().max(1)));
    }

    /// One scheduler packet: the armed step of `tick`, executed here because only `run`
    /// carries DMA memory (device endpoints move theirs the same way, `token_in`/`token_out`).
    /// SETUP reads its 8 bytes from HCDMAn (DMA mode) or DFIFO staging (slave mode) and the
    /// data stage follows the setup packet's bmRequestType/wLength in the same activation;
    /// IN packets fill the DMA buffer at `offset` or land in the RX FIFO behind host GRXSTSP
    /// words, OUT packets drain the buffer or the DFIFO staging, next packet's toggle flips
    /// after each (control data starts DATA1). Channels are picked round-robin from the due
    /// set (one packet per step, as before for the single-channel case); in descriptor-DMA
    /// frame-list mode a due periodic channel first walks its frame slot (`host_frame_list_due`).
    /// A QTD activation (snapshot took an active head QTD, `qtd` module) moves each packet
    /// in/out of the current QTD's own buffer instead, writes the QTD back at its end and
    /// advances the chain (`host_qtd_complete`); HCTSIZn is not decremented there.
    /// One step issues one packet; a HS periodic MultiCnt channel whose slot budget
    /// is not yet spent re-arms at `now` instead of next slot (see the tail below),
    /// so its next packet is the next step in the same (micro)frame.
    fn host_sched_step(&mut self, mem: &mut dyn DmaMemory) {
        let start = self.host_sched_rr % reg::NUM_HOST_CHAN;
        // frame-list mode: a due periodic channel runs only in its frame slot (walked here,
        // the one place with DMA memory); a slot mismatch defers it one frame and offers
        // this step to the next due channel, a walk fault halts it AHBERR and ends the step
        let mut picked = None;
        for i in 0..reg::NUM_HOST_CHAN {
            let c = (start + i) % reg::NUM_HOST_CHAN;
            if !self.host_sched_due(c) { continue; }
            if self.host_is_periodic(c) && self.host_frame_list_active() {
                match self.host_frame_list_due(mem, c) {
                    FlDue::Match => { picked = Some(c); break; }
                    FlDue::Defer => { self.host_sched_next(c); continue; }
                    FlDue::Fault => { self.host_sched_rr = c + 1; return; }
                }
            }
            picked = Some(c); break;
        }
        let Some(ch) = picked else { return };
        self.host_sched_rr = ch + 1;
        if !self.host_sched[ch].active && !self.host_sched_snapshot(ch, mem) { return; }
        let s = self.host_sched[ch];
        let slave = self.host_slave();
        let periodic = s.ep_type == hcchar::EPTYPE_ISO || s.ep_type == hcchar::EPTYPE_INTR;
        let mut buf = [0u8; HOST_MAX_PACKET];
        let (pid, packet_len) = match s.phase {
            HostPhase::Setup => {
                if slave {
                    if !self.host_fifo_peek(ch, periodic, 8, &mut buf) { self.host_sched_next(ch); return; }
                } else if s.qtd {
                    if mem.read(s.qtd_buf.wrapping_add(s.qtd_off), &mut buf[..8]).is_err() { self.host_qtd_writeback(mem, ch, qtd::STATUS_BUFFER); self.host_dma_fault(ch); return; }
                } else if mem.read(s.dma_base.wrapping_add(s.offset), &mut buf[..8]).is_err() { self.host_dma_fault(ch); return; }
                (Pid::Setup, 8usize)
            }
            HostPhase::Data if s.dir_in => (Pid::In(s.toggle), s.mps.min((if s.qtd { s.qtd_rem } else { s.data_rem }) as usize)),
            HostPhase::Data => {
                let n = s.mps.min((if s.qtd { s.qtd_rem } else { s.data_rem }) as usize);
                if slave {
                    if !self.host_fifo_peek(ch, periodic, n, &mut buf) { self.host_sched_next(ch); return; }
                } else if s.qtd {
                    if n > 0 && mem.read(s.qtd_buf.wrapping_add(s.qtd_off), &mut buf[..n]).is_err() { self.host_qtd_writeback(mem, ch, qtd::STATUS_BUFFER); self.host_dma_fault(ch); return; }
                } else if n > 0 && mem.read(s.dma_base.wrapping_add(s.offset), &mut buf[..n]).is_err() { self.host_dma_fault(ch); return; }
                (Pid::Out(s.toggle), n)
            }
            HostPhase::Status if s.status_in => (Pid::In(true), 0usize),
            HostPhase::Status => (Pid::Out(true), 0usize),
        };
        // split transaction (`hcsplt`): SSPLIT to the hub wraps the data packet, CSPLIT
        // after it (below) — the packet's bookkeeping (offset/toggle/QTD advance) applies
        // only once both hub handshakes Ack, so a failed CSPLIT retries the whole packet
        if s.split {
            let spid = Pid::SplitStart { hub: s.split_hub, port: s.split_port, xactpos: s.split_xactpos };
            let (st, _) = self.host_peer_token(spid, s.split_hub, s.split_port, &mut []);
            match st {
                HostStatus::Ack => {}
                HostStatus::Stall => {
                    self.stats.stalls += 1;
                    if s.qtd { self.host_qtd_writeback(mem, ch, qtd::STATUS_PKTERR); }
                    self.host_channel_halt(ch, hcint::STALL); return;
                }
                HostStatus::Nak | HostStatus::None | HostStatus::Nyet => { self.host_token_retry(mem, ch, st, s.qtd); return; }
            }
        }
        // HS bulk-OUT PING (esp32p4 usb_dwc_ll.h:834-848: dopng = enable && !epdir, OUT
        // only; the S3 setter is a no-op for FS, ll:817-819): a Ping token precedes the
        // data packet when DoPING is programmed or the last packet drew NYET, at high
        // speed on the enabled port snapshot. Ack lets the data flow below; Nak/Nyet/
        // no-answer retry the Ping bounded (`host_token_retry`), never the data packet.
        if !s.split && !s.dir_in && s.phase == HostPhase::Data && s.ep_type == hcchar::EPTYPE_BULK
            && self.host_speed == Some(Speed::High) && (s.ping || s.ping_next) {
            let (pst, _) = self.host_peer_token(Pid::Ping, s.devaddr, s.ep, &mut []);
            match pst {
                HostStatus::Ack => { self.host_sched[ch].ping_next = false; }
                HostStatus::Stall => {
                    self.stats.stalls += 1;
                    if s.qtd { self.host_qtd_writeback(mem, ch, qtd::STATUS_PKTERR); }
                    self.host_channel_halt(ch, hcint::STALL); return;
                }
                HostStatus::Nak | HostStatus::None | HostStatus::Nyet => { self.host_token_retry(mem, ch, pst, s.qtd); return; }
            }
        }
        let (status, ret) = self.host_peer_token(pid, s.devaddr, s.ep, &mut buf[..packet_len]);
        // The core toggles OddFrm after each periodic transaction attempt that ends
        // its slot, so the next packet's frame parity is the next (micro)frame's
        // (see `host_periodic_ready`). A MultiCnt channel's intra-slot packets
        // (Ack/Nyet-taken, budget left) leave OddFrm unflipped: parity still matches
        // this (micro)frame, and the flip lands with the slot-final attempt, a
        // retry (Nak/no-answer re-arms next slot in `host_token_retry`) or a Stall.
        let slot_final = s.multi_used + 1 >= s.multi || !matches!(status, HostStatus::Ack | HostStatus::Nyet);
        if periodic && slot_final { self.hc[ch].char ^= hcchar::ODDFRM; }
        match status {
            HostStatus::Stall => {
                self.stats.stalls += 1;
                if self.log { eprintln!("[usb_otg] host ch{} {:?} ep{} STALL", ch, pid, s.ep); }
                if s.qtd { self.host_qtd_writeback(mem, ch, qtd::STATUS_PKTERR); }
                self.host_channel_halt(ch, hcint::STALL);
                return;
            }
            HostStatus::Nak | HostStatus::None => { self.host_token_retry(mem, ch, status, s.qtd); return; }
            HostStatus::Nyet => {
                // HS data NYET (ll:837): the packet was taken (bookkeeping below applies
                // as on Ack) but the device cannot take the next yet — PING is enabled
                // for it; HCINT.NYET records the handshake
                self.hc[ch].int |= hcint::NYET;
                if matches!(pid, Pid::Out(_)) { self.host_sched[ch].ping_next = true; }
            }
            HostStatus::Ack => {}
        }
        if s.split {
            let cpid = Pid::SplitComplete { hub: s.split_hub, port: s.split_port, xactpos: s.split_xactpos, complete: s.split_complete };
            let (cst, _) = self.host_peer_token(cpid, s.split_hub, s.split_port, &mut []);
            match cst {
                HostStatus::Ack => {}
                HostStatus::Stall => {
                    self.stats.stalls += 1;
                    if s.qtd { self.host_qtd_writeback(mem, ch, qtd::STATUS_PKTERR); }
                    self.host_channel_halt(ch, hcint::STALL); return;
                }
                HostStatus::Nak | HostStatus::None | HostStatus::Nyet => { self.host_token_retry(mem, ch, cst, s.qtd); return; }
            }
        }
        self.host_sched[ch].retries = 0;
        // the packet is taken (Ack, or Nyet-as-taken above; a failed CSPLIT returned
        // on its retry path): count it against this slot's MultiCnt budget
        if periodic { self.host_sched[ch].multi_used += 1; }
        match s.phase {
            HostPhase::Setup if s.qtd => {
                // a setup QTD (ll:979-992): its 8 bytes are the whole QTD; the following
                // QTDs carry the data/status stages the software queued, toggle DATA1 first
                // for the data stage (as the buffer control path does), HCTSIZ untouched —
                // in descriptor DMA its xfersize field holds NTD/SCHED_INFO, not a byte count
                self.stats.packets_out += 1; self.stats.bytes_out += 8;
                self.host_sched[ch].qtd_rem = 0; self.host_sched[ch].toggle = true;
                if self.host_qtd_complete(mem, ch) { return; }
            }
            HostPhase::Setup => {
                self.host_tsiz_dec(ch, 8);
                if slave { self.host_fifo_drain(ch, 8); }
                self.stats.packets_out += 1; self.stats.bytes_out += 8;
                let wlen = u32::from(u16::from_le_bytes([buf[6], buf[7]]));
                let dir_in = buf[0] & 0x80 != 0;
                let setup_only = self.host_sched[ch].setup_only;
                let sc = &mut self.host_sched[ch];
                sc.offset += 8; sc.dir_in = dir_in; sc.data_rem = wlen; sc.toggle = true; sc.status_in = !dir_in;
                sc.phase = if wlen == 0 { HostPhase::Status } else { HostPhase::Data };
                if setup_only { self.host_channel_halt(ch, hcint::XFERCOMPL); return; }
            }
            HostPhase::Data if s.qtd && s.dir_in => {
                // scatter: this packet lands in the current QTD's buffer at its offset; the
                // QTD ends when its bytes are spent or the device answers short (a short
                // packet against a multi-packet QTD, whose xfer_size software promises as a
                // multiple of MPS, ll:953), then the chain advances (`host_qtd_complete`)
                let n = ret.min(packet_len);
                if n > 0 && mem.write(s.qtd_buf.wrapping_add(s.qtd_off), &buf[..n]).is_err() {
                    self.host_qtd_writeback(mem, ch, qtd::STATUS_BUFFER); self.host_dma_fault(ch); return;
                }
                self.stats.packets_in += 1; self.stats.bytes_in += n as u64;
                let done = {
                    let sc = &mut self.host_sched[ch];
                    sc.qtd_off += n as u32; sc.qtd_rem = sc.qtd_rem.saturating_sub(n as u32); sc.data_rem = sc.qtd_rem;
                    if sc.ep_type != hcchar::EPTYPE_ISO { sc.toggle = !sc.toggle; }
                    sc.qtd_rem == 0 || n < packet_len
                };
                if done && self.host_qtd_complete(mem, ch) { return; }
            }
            HostPhase::Data if s.dir_in => {
                let n = ret.min(packet_len);
                if !slave && n > 0 && mem.write(s.dma_base.wrapping_add(s.offset), &buf[..n]).is_err() { self.host_dma_fault(ch); return; }
                let pkt_left = self.host_tsiz_dec(ch, n as u32);
                self.stats.packets_in += 1; self.stats.bytes_in += n as u64;
                let done = {
                    let sc = &mut self.host_sched[ch];
                    sc.offset += n as u32; sc.data_rem = sc.data_rem.saturating_sub(n as u32);
                    if sc.ep_type != hcchar::EPTYPE_ISO { sc.toggle = !sc.toggle; }
                    sc.data_rem == 0 || pkt_left == 0 || (n < s.mps && sc.ep_type != hcchar::EPTYPE_ISO)
                };
                // slave IN: the packet lands behind a host IN_DATA word, and a stage or
                // transfer end adds IN_COMPLETE (the status stage then follows, if any)
                if slave { self.host_push_in(ch, &buf[..n], s.toggle, done); }
                if done {
                    if self.host_sched[ch].control_full { self.host_sched[ch].phase = HostPhase::Status; }
                    else { self.host_channel_halt(ch, hcint::XFERCOMPL); return; }
                }
            }
            HostPhase::Data if s.qtd => {
                // gather: this packet came out of the current QTD's buffer at its offset
                // (a zero-length QTD sends exactly one ZLP packet, ll:952), toggle flips
                // per packet across the chain; spent QTDs advance the chain
                self.stats.packets_out += 1; self.stats.bytes_out += packet_len as u64;
                let done = {
                    let sc = &mut self.host_sched[ch];
                    sc.qtd_off += packet_len as u32; sc.qtd_rem = sc.qtd_rem.saturating_sub(packet_len as u32); sc.data_rem = sc.qtd_rem;
                    if sc.ep_type != hcchar::EPTYPE_ISO { sc.toggle = !sc.toggle; }
                    sc.qtd_rem == 0
                };
                if done && self.host_qtd_complete(mem, ch) { return; }
            }
            HostPhase::Data => {
                let pkt_left = self.host_tsiz_dec(ch, packet_len as u32);
                if slave { self.host_fifo_drain(ch, packet_len); }
                self.stats.packets_out += 1; self.stats.bytes_out += packet_len as u64;
                let done = {
                    let sc = &mut self.host_sched[ch];
                    sc.offset += packet_len as u32; sc.data_rem = sc.data_rem.saturating_sub(packet_len as u32);
                    if sc.ep_type != hcchar::EPTYPE_ISO { sc.toggle = !sc.toggle; }
                    // a bulk OUT whose count still has a packet left after XferSize sends its ZLP
                    let zlp = !sc.control_full && sc.ep_type == hcchar::EPTYPE_BULK && sc.data_rem == 0 && pkt_left > 0;
                    if sc.control_full { sc.data_rem == 0 } else { !zlp && (sc.data_rem == 0 || pkt_left == 0) }
                };
                if done {
                    if self.host_sched[ch].control_full { self.host_sched[ch].phase = HostPhase::Status; }
                    else { self.host_channel_halt(ch, hcint::XFERCOMPL); return; }
                }
            }
            HostPhase::Status => {
                self.host_tsiz_dec(ch, 0);
                match pid { Pid::In(_) => self.stats.packets_in += 1, _ => self.stats.packets_out += 1 }
                // a slave status IN completes the transfer in the RX FIFO (BCnt 0, DATA1)
                if slave && matches!(pid, Pid::In(_)) { self.host_push_in(ch, &[], true, true); }
                self.host_channel_halt(ch, hcint::XFERCOMPL);
                return;
            }
        }
        if self.log { eprintln!("[usb_otg] host ch{} {:?} addr{} ep{} {:?}", ch, pid, s.devaddr, s.ep, status); }
        // MultiCnt budget left in this slot (and the activation is still running —
        // halted paths returned above): re-arm at once so the next packet issues in
        // the same (micro)frame, through the same pick/frame-list walk as any other
        // step; the slot-final packet takes the usual next-slot arming (and resets
        // the budget count there). Control phases never get here with multi > 1
        // (snapshot sets 1 off periodic types), so this is data packets only.
        let sc = &self.host_sched[ch];
        if periodic && sc.active && sc.multi_used < sc.multi { self.host_sched_at[ch] = Some(self.now); }
        else { self.host_sched_next(ch); }
    }

    /// Max packet size; both control endpoints take DIEPCTL0's (64, 32, 16 or 8 bytes).
    fn mps(&self, ep: usize, out: bool) -> usize {
        let ctl = if out { self.ep_out[ep].ctl } else { self.ep_in[ep].ctl };
        if ep == 0 { [64, 32, 16, 8][(self.ep_in[0].ctl & 3) as usize] } else { (ctl & epctl::MPSIZ) as usize }
    }

    fn xfer_mask(&self, ep: usize) -> u32 { if ep == 0 { 0x7f } else { (1 << self.cfg.xfer_bits) - 1 } }
    fn pkt_mask(&self, ep: usize, out: bool) -> u32 { if ep == 0 { if out { 1 } else { 3 } } else { (1 << self.cfg.pkt_bits) - 1 } }

    fn tsiz(&self, ep: usize, out: bool) -> (u32, u32) {
        let t = if out { self.ep_out[ep].tsiz } else { self.ep_in[ep].tsiz };
        (t & self.xfer_mask(ep), t >> PKTCNT_SHIFT & self.pkt_mask(ep, out))
    }
    fn set_tsiz(&mut self, ep: usize, out: bool, xfer: u32, pkt: u32) {
        let (xm, pm) = (self.xfer_mask(ep), self.pkt_mask(ep, out));
        let e = if out { &mut self.ep_out[ep] } else { &mut self.ep_in[ep] };
        e.tsiz = (e.tsiz & !(xm | pm << PKTCNT_SHIFT)) | (xfer & xm) | (pkt & pm) << PKTCNT_SHIFT;
    }

    /// The bytes of IN endpoint `ep`'s TX FIFO (DIEPCTLn.TxFNum selects DIEPTXFn; endpoint 0 has GNPTXFSIZ).
    fn tx_fifo_bytes(&self, ep: usize) -> usize {
        let n = if ep == 0 { 0 } else { (self.ep_in[ep].ctl & epctl::TXFNUM) >> 22 } as usize;
        let f = if n == 0 { self.gnptxfsiz } else { self.dieptxf[n - 1] };
        (f >> 16) as usize * 4
    }

    /// Slave (FIFO) mode: GAHBCFG.DMAEN clear (TinyUSB programs it for the S2/S3 FS core and
    /// never sets it; buffer DMA sets it in core init before any transfer).
    fn slave_mode(&self) -> bool { self.gahbcfg & GAHBCFG_DMAEN == 0 }

    /// DIEPINT.TXFE: in slave mode the level "TX FIFO empty" (refill through DIEPEMPMSK); in DMA
    /// mode the FIFO is empty between transactions, as before.
    fn txfe(&self, ep: usize) -> bool { !self.slave_mode() || self.tx_data[ep].is_empty() }

    /// Free words of IN endpoint `ep`'s TX FIFO (its DIEPTXFn depth less what slave-mode DFIFO
    /// writes queued, whole words).
    fn tx_free_words(&self, ep: usize) -> u32 {
        let used = (self.tx_data[ep].len() as u32).div_ceil(4);
        (self.tx_fifo_bytes(ep) as u32 / 4).saturating_sub(used)
    }

    /// Queue one RxFIFO status word and its packet bytes (padded to whole words, as the FIFO
    /// stores them; the driver reads ceil(bcnt/4) words and discards the pad).
    fn push_rx(&mut self, ep: u8, bcnt: u16, pktsts: u32, dpid: u8, data: &[u8]) {
        self.rx_status.push_back(RxStatus { ep, bcnt, pktsts, dpid });
        self.rx_data.extend(data.iter().copied());
        for _ in data.len()..data.len().div_ceil(4) * 4 { self.rx_data.push_back(0); }
    }
    /// GRXSTSP word (struct.h:225-236): EP/ChNum 3:0, BCnt 14:4, DPID 16:15, PktSts 20:17,
    /// frame number 24:21 (device SOFN low bits; host HFNUM low bits under FHMOD).
    fn rx_word(&self, s: &RxStatus) -> u32 {
        let frame = if self.gusbcfg & gusbcfg::FHMOD != 0 { self.hfnum() & 0xf } else { self.dsts() >> 8 & 0xf };
        u32::from(s.ep & 15) | (u32::from(s.bcnt) & 0x7ff) << 4 | u32::from(s.dpid & 3) << 15 | (s.pktsts & 15) << 17 | frame << 21
    }
    /// GRXSTSP: pop the status word. Popping SETUP_DONE raises DOEPINT0's SETUP (and STPKTRX,
    /// which the slave driver clears with it); popping SETUP_RX raises STPKTRX. Host words
    /// never raise those (FHMOD gate): host codes are `host_rxsts`, not the device codes.
    fn pop_rx_status(&mut self) -> u32 {
        let Some(s) = self.rx_status.pop_front() else { return 0 };
        if self.gusbcfg & gusbcfg::FHMOD == 0 {
            if s.pktsts == rxsts::SETUP_DONE { self.ep_out[0].int |= epint::SETUP | epint::STPKTRX; }
            if s.pktsts == rxsts::SETUP_RX { self.ep_out[0].int |= epint::STPKTRX; }
        }
        self.rx_word(&s)
    }

    /// DAINT: an endpoint's bit is set while its interrupt register has a bit DIEPMSK/DOEPMSK lets
    /// through (TXFE goes through DIEPEMPMSK); DAINTMSK does not gate it.
    fn daint(&self) -> u32 {
        let mut v = 0;
        for n in 0..self.cfg.eps {
            let i = self.ep_in[n].int;
            let txfe = if self.slave_mode() { self.tx_data[n].is_empty() } else { i & epint::TXFE != 0 };
            if i & self.diepmsk & 0x7f7f != 0 || (txfe && self.diepempmsk & (1 << n) != 0) { v |= 1 << n; }
            if self.ep_out[n].int & self.doepmsk & 0xffff != 0 { v |= 1 << (16 + n); }
        }
        v
    }

    fn gintsts_now(&self) -> u32 {
        let mut v = self.gintsts & gint::W1C;
        if self.gotgint != 0 { v |= gint::OTGINT; }
        if self.dctl & dctl::GINSTS != 0 { v |= gint::GINAKEFF; }
        if self.dctl & dctl::GONSTS != 0 { v |= gint::BOUTNAKEFF; }
        let d = self.daint() & self.daintmsk;
        if d & 0xffff != 0 { v |= gint::IEPINT; }
        if d >> 16 != 0 { v |= gint::OEPINT; }
        if self.sof_due() { v |= gint::SOF; }
        if self.slave_mode() && !self.rx_status.is_empty() { v |= gint::RXFLVL; }
        // host slave TX FIFO empty levels (struct.h GINTSTS nptxfemp/ptxfemp; ll:44,62):
        // the guest's cue to stage the next OUT packet into DFIFO
        if self.host_slave() {
            if self.host_tx_empty(false) { v |= gint::NPTXFEMP; }
            if self.host_tx_empty(true) { v |= gint::PTXFEMP; }
        }
        // host levels: CURMOD from FHMOD, PRTINT over HPRT's interrupt bits, HCHINT over
        // HAINT & HAINTMSK over all channels; DISCONNINT is latched in `gintsts` above
        if self.gusbcfg & gusbcfg::FHMOD != 0 { v |= gint::CURMOD; }
        if self.hprt_conndet || self.hprt_enchng || self.hprt_ovrchng { v |= gint::PRTINT; }
        if self.haint() & self.haintmsk != 0 { v |= gint::HCHINT; }
        v
    }

    /// The core's interrupt: GAHBCFG.GINT and an unmasked GINTSTS bit.
    pub fn irq(&self) -> bool { self.gahbcfg & GAHBCFG_GINT != 0 && self.gintsts_now() & self.gintmsk != 0 }

    fn dsts(&self) -> u32 {
        // DSTS.EnumSpd: 0 high speed, 1 full speed on a high-speed PHY, 3 full speed on a
        // full-speed PHY at 48 MHz (TinyUSB 0.21.0~6 dwc2_type.h, DSTS_ENUMSPD_FS)
        let spd = match self.speed { Some(Speed::High) | None => 0, Some(Speed::Full) => if self.cfg.high_speed { 1 } else { 3 } };
        let f = self.frame_ticks().max(1);
        // SOFFN: the (micro)frame number of the last SOF; at high speed it counts microframes
        let soffn = match self.sof_since { Some(s) if self.now >= s => ((self.now / f) & 0x3fff) as u32, _ => 0 };
        (self.suspended as u32) | spd << 1 | soffn << 8
    }

    fn write_epctl(&mut self, ep: usize, out: bool, v: u32) {
        use epctl::*;
        let e = if out { &mut self.ep_out[ep] } else { &mut self.ep_in[ep] };
        let old = e.ctl;
        let rw = match (ep, out) { (0, false) => 3 | STALL | TXFNUM, (0, true) => SNPM | STALL, (_, false) => MPSIZ | USBAEP | EPTYP | STALL | TXFNUM, _ => MPSIZ | USBAEP | EPTYP | SNPM | STALL };
        let mut ctl = (old & !rw) | (v & rw);
        // A control endpoint's STALL is set by software and cleared by the core on a SETUP.
        if ep == 0 { ctl |= old & STALL; }
        if v & SNAK != 0 { ctl |= NAKSTS; if !out { e.int |= epint::INEPNE; } }
        if v & CNAK != 0 { ctl &= !NAKSTS; }
        if v & SD0PID != 0 { e.pid = false; }
        if v & SD1PID != 0 { e.pid = true; }
        if v & EPENA != 0 { ctl |= EPENA; }
        // EPDIS asks to disable an enabled endpoint (control OUT 0 cannot be); it stays set until
        // the disable can complete (`finish_disable`).
        if v & EPDIS != 0 && old & EPENA != 0 && !(out && ep == 0) { ctl |= EPDIS; }
        if ep == 0 { ctl |= USBAEP; }
        e.ctl = ctl & !(SNAK | CNAK | SD0PID | SD1PID);
        self.finish_disable(ep, out);
        if !out && ctl & EPENA != 0 && old & EPENA == 0 && self.tx_fifo_bytes(ep) < self.mps(ep, false) {
            self.stats.fifo_errors += 1;
            if self.log { eprintln!("[usb_otg] IN{} enabled with a {}-byte TX FIFO for {}-byte packets", ep, self.tx_fifo_bytes(ep), self.mps(ep, false)); }
        }
    }

    /// A pending EPDIS completes (EPENA and EPDIS cleared, EPDISD) once its endpoint NAKs: an IN
    /// endpoint with NAK set (INEPNE), an OUT endpoint under the global OUT NAK (BOUTNAKEFF), the
    /// order dcd_dwc2's edpt_disable follows.
    fn finish_disable(&mut self, ep: usize, out: bool) {
        let gonak = self.dctl & dctl::GONSTS != 0;
        let e = if out { &mut self.ep_out[ep] } else { &mut self.ep_in[ep] };
        if e.ctl & epctl::EPDIS == 0 { return; }
        if if out { gonak } else { e.ctl & epctl::NAKSTS != 0 } { e.ctl &= !(epctl::EPENA | epctl::EPDIS); e.int |= epint::EPDISD; }
    }

    fn write_grstctl(&mut self, v: u32) {
        let old = self.grstctl;
        let new_id = self.cfg.gsnpsid >= GSNPSID_4_20A;
        if v & grstctl::CSRST != 0 && old & grstctl::CSRST == 0 {
            self.soft_reset();
            self.notify_pullup();
            // From 4.20a CSRST stays set until software clears it after CSRSTDONE.
            self.grstctl = if new_id { grstctl::CSRST | grstctl::CSRSTDONE } else { 0 };
        } else if new_id {
            let done = self.grstctl & grstctl::CSRSTDONE & !(v & grstctl::CSRSTDONE);
            self.grstctl = (v & grstctl::CSRST) | done;
        } else {
            self.grstctl = 0;
        }
        // The flushes finish at once; TxFNum reads back. Slave-mode FIFO contents go with them:
        // TxFNum is the FIFO (endpoint) number, 0x10 all of them (dfifo_flush_tx). Under FHMOD
        // it selects the host FIFOs instead (usb_dwc_ll_grstctl_flush_nptx_fifo txfnum 0,
        // usb_dwc_ll.h:241-246; flush_ptx_fifo txfnum 1, ll:251-256).
        if v & grstctl::RXFFLSH != 0 { self.rx_status.clear(); self.rx_data.clear(); }
        if v & grstctl::TXFFLSH != 0 {
            let n = (v & grstctl::TXFNUM) >> 6;
            if self.host_slave() {
                let class = |d: &Dwc2, ch: usize| n == 0x10 || (n == 0 && !d.host_is_periodic(ch)) || (n == 1 && d.host_is_periodic(ch));
                for ch in 0..reg::NUM_HOST_CHAN { if class(self, ch) { self.host_tx[ch].clear(); } }
            } else if n == 0x10 { for f in &mut self.tx_data { f.clear(); } }
            else if (n as usize) < 16 { self.tx_data[n as usize].clear(); }
        }
        self.grstctl = (self.grstctl & (grstctl::CSRST | grstctl::CSRSTDONE)) | (v & grstctl::TXFNUM) | grstctl::AHBIDL;
    }

    fn write_dctl(&mut self, v: u32) {
        let mut d = (self.dctl & (dctl::GINSTS | dctl::GONSTS)) | (v & dctl::RW);
        if v & dctl::SGINAK != 0 { d |= dctl::GINSTS; }
        if v & dctl::CGINAK != 0 { d &= !dctl::GINSTS; }
        if v & dctl::SGONAK != 0 { d |= dctl::GONSTS; }
        if v & dctl::CGONAK != 0 { d &= !dctl::GONSTS; }
        let wake = d & dctl::RWUSIG != 0 && self.dctl & dctl::RWUSIG == 0;
        self.dctl = d;
        if d & dctl::GONSTS != 0 { for n in 1..self.cfg.eps { self.finish_disable(n, true); } }
        self.notify_pullup();
        if wake { let now = self.now; if let Some(l) = &mut self.link { l.device_remote_wakeup(now); } }
    }

    fn ep_regs(off: u32) -> Option<(usize, bool, u32)> {
        match off {
            0x900..=0xaff => Some((((off - reg::DIEP0) / reg::EP_STRIDE) as usize, false, off & 0x1f)),
            0xb00..=0xcff => Some((((off - reg::DOEP0) / reg::EP_STRIDE) as usize, true, off & 0x1f)),
            _ => None,
        }
    }

    fn deliver_setup(&mut self, mem: &mut dyn DmaMemory, pkt: [u8; 8]) {
        let o = &mut self.ep_out[0];
        let cnt = o.tsiz >> STUPCNT_SHIFT & 3;
        // Past three back-to-back SETUPs the last slot is written again (B2BSTUP).
        let at = if cnt == 0 { o.int |= epint::B2BSTUP; o.dma.wrapping_sub(8) } else { o.dma };
        if mem.write(at, &pkt).is_err() { o.int |= epint::AHBERR; self.stats.dma_faults += 1; return; }
        if cnt > 0 { o.dma = o.dma.wrapping_add(8); o.tsiz = (o.tsiz & !(3 << STUPCNT_SHIFT)) | (cnt - 1) << STUPCNT_SHIFT; }
        o.int |= epint::STPKTRX;
    }

    /// The token after a SETUP ends its setup phase: SETUP (DOEPINT0 bit 3), and the core gives
    /// control OUT 0 back to the CPU (EPENA cleared) so the driver can read the packet. In slave
    /// mode the SETUP already sits in the RxFIFO behind a SETUP_RX status; the token queues the
    /// SETUP_DONE status behind it, and popping that word raises DOEPINT0.SETUP.
    fn end_setup_phase(&mut self, mem: &mut dyn DmaMemory) -> bool {
        if !self.setup_phase { return true; }
        if self.slave_mode() {
            self.setup_phase = false;
            self.push_rx(0, 0, rxsts::SETUP_DONE, 1, &[]);
            return true;
        }
        if let Some(pkt) = self.setup_stash {
            if self.ep_out[0].ctl & epctl::EPENA == 0 { return false; }
            self.setup_stash = None;
            self.deliver_setup(mem, pkt);
        }
        self.setup_phase = false;
        self.ep_out[0].int |= epint::SETUP;
        self.ep_out[0].ctl &= !epctl::EPENA;
        true
    }
}

impl UsbFunction for Dwc2 {
    fn vbus(&mut self, _now: u64, on: bool) {
        if on && !self.vbus { self.gintsts |= gint::SRQINT; }
        if !on && self.vbus { self.gotgint |= GOTGINT_SEDET; self.set_speed(None); self.sof_since = None; self.suspended = false; }
        self.vbus = on;
    }
    fn pullup(&self) -> bool { Dwc2::pullup(self) }
    fn speed_capability(&self) -> Speed { if self.cfg.high_speed && self.dcfg & DCFG_DSPD == 0 { Speed::High } else { Speed::Full } }
    fn bus_reset(&mut self, _now: u64) {
        if self.suspended { self.gintsts |= gint::RSTDET; }
        self.gintsts |= gint::USBRST;
        self.suspended = false;
        self.sof_since = None;
        self.setup_phase = false;
        self.setup_stash = None;
        // the reset flushes both FIFOs (handle_bus_reset's dfifo_flush_tx/rx)
        self.rx_status.clear(); self.rx_data.clear();
        for f in &mut self.tx_data { f.clear(); }
        // USB reset clears USBActEP on every endpoint but 0.
        for e in self.ep_in.iter_mut().chain(self.ep_out.iter_mut()) { e.ctl &= !epctl::USBAEP; }
        self.ep_in[0].ctl |= epctl::USBAEP;
        self.ep_out[0].ctl |= epctl::USBAEP;
        if self.log { eprintln!("[usb_otg] bus reset"); }
    }
    fn enumerated(&mut self, _now: u64, speed: Speed) {
        self.set_speed(Some(speed));
        self.gintsts |= gint::ENUMDNE;
        if self.log { eprintln!("[usb_otg] enumeration done, {:?} speed", speed); }
    }
    fn bus_event(&mut self, now: u64, e: BusEvent) {
        match e {
            BusEvent::SofStart => { self.sof_since = Some(now); self.sof_ack = now; }
            BusEvent::SofStop => self.sof_since = None,
            BusEvent::EarlySuspend => self.gintsts |= gint::ESUSP,
            BusEvent::Suspend => { self.gintsts |= gint::USBSUSP; self.suspended = true; }
            BusEvent::Resume => { self.gintsts |= gint::WKUINT; self.suspended = false; }
        }
        if self.log { eprintln!("[usb_otg] {:?}", e); }
    }

    fn setup(&mut self, mem: &mut dyn DmaMemory, pkt: [u8; 8]) {
        self.stats.setups += 1;
        // A SETUP clears a STALL on the control endpoint (USB 2.0 §8.5.3.4) and the core sets NAK
        // on both control endpoints until the driver clears it.
        for e in [&mut self.ep_in[0], &mut self.ep_out[0]] { e.ctl = (e.ctl & !epctl::STALL) | epctl::NAKSTS; }
        self.ep_in[0].pid = true;
        self.ep_out[0].pid = true;
        self.setup_phase = true;
        if self.slave_mode() {
            // SETUP_RX into the shared RxFIFO (8 bytes); STUPCNT counts down and the slave
            // driver re-arms it to 3 when it pops SETUP_DONE. EP0 OUT need not be EPENA.
            let o = &mut self.ep_out[0];
            let cnt = o.tsiz >> STUPCNT_SHIFT & 3;
            if cnt > 0 { o.tsiz = (o.tsiz & !(3 << STUPCNT_SHIFT)) | (cnt - 1) << STUPCNT_SHIFT; }
            self.push_rx(0, 8, rxsts::SETUP_RX, 1, &pkt);
            if self.log { eprintln!("[usb_otg] SETUP {:02x?} (slave RxFIFO)", pkt); }
            return;
        }
        if self.ep_out[0].ctl & epctl::EPENA != 0 { self.deliver_setup(mem, pkt); } else { self.setup_stash = Some(pkt); }
        if self.log { eprintln!("[usb_otg] SETUP {:02x?}", pkt); }
    }

    fn token_in(&mut self, mem: &mut dyn DmaMemory, ep: u8, max: usize) -> InReply {
        let n = ep as usize & 15;
        if n == 0 && !self.end_setup_phase(mem) { self.stats.naks += 1; return InReply::Nak; }
        if n >= self.cfg.in_eps { return InReply::Nak; }
        let e = self.ep_in[n];
        if e.ctl & epctl::STALL != 0 { self.stats.stalls += 1; return InReply::Stall; }
        let (xfer, pkt) = self.tsiz(n, false);
        let mps = self.mps(n, false);
        if self.slave_mode() {
            // The packet comes out of the TX FIFO the driver filled through DFIFO; an armed
            // endpoint whose FIFO has not been (re)filled yet NAKs, a zero-length transfer
            // (XferSize 0) sends its ZLP from the empty FIFO.
            if e.ctl & epctl::EPENA == 0 || e.ctl & epctl::NAKSTS != 0 || self.dctl & dctl::GINSTS != 0 || pkt == 0 {
                self.ep_in[n].int |= epint::NAK;
                self.stats.naks += 1;
                return InReply::Nak;
            }
            let want = (xfer as usize).min(mps).min(max);
            if want > 0 && self.tx_data[n].is_empty() {
                self.ep_in[n].int |= epint::NAK;
                self.stats.naks += 1;
                return InReply::Nak;
            }
            let len = want.min(self.tx_data[n].len());
            let data: Vec<u8> = self.tx_data[n].drain(..len).collect();
            // DFIFO writes are whole words: the pad bytes after a packet's last byte leave
            // with its final word, so the next packet stays word-aligned in the queue.
            let pad = (4 - len % 4) % 4;
            let drop = pad.min(self.tx_data[n].len());
            self.tx_data[n].drain(..drop);
            let pid = e.pid;
            let x = &mut self.ep_in[n];
            if x.ctl & epctl::EPTYP != epctl::EPTYP_ISO { x.pid = !x.pid; }
            self.set_tsiz(n, false, xfer - len as u32, pkt - 1);
            if pkt == 1 { let x = &mut self.ep_in[n]; x.int |= epint::XFRC; x.ctl &= !epctl::EPENA; }
            self.stats.packets_in += 1;
            self.stats.bytes_in += len as u64;
            if self.log { eprintln!("[usb_otg] IN{} {} bytes DATA{}{} (slave TXFIFO)", n, len, pid as u8, if pkt == 1 { ", transfer complete" } else { "" }); }
            return InReply::Data(data, pid);
        }
        if e.ctl & epctl::EPENA == 0 || e.ctl & epctl::NAKSTS != 0 || self.dctl & dctl::GINSTS != 0 || pkt == 0 || self.tx_fifo_bytes(n) < mps.min(xfer as usize) {
            self.ep_in[n].int |= epint::NAK;
            self.stats.naks += 1;
            return InReply::Nak;
        }
        let len = (xfer as usize).min(mps).min(max);
        let mut data = vec![0u8; len];
        if len > 0 && mem.read(e.dma, &mut data).is_err() {
            self.ep_in[n].int |= epint::AHBERR;
            self.stats.dma_faults += 1;
            return InReply::Nak;
        }
        let pid = e.pid;
        let x = &mut self.ep_in[n];
        x.dma = x.dma.wrapping_add(len as u32);
        if x.ctl & epctl::EPTYP != epctl::EPTYP_ISO { x.pid = !x.pid; }
        self.set_tsiz(n, false, xfer - len as u32, pkt - 1);
        if pkt == 1 { let x = &mut self.ep_in[n]; x.int |= epint::XFRC; x.ctl &= !epctl::EPENA; }
        self.stats.packets_in += 1;
        self.stats.bytes_in += len as u64;
        if self.log { eprintln!("[usb_otg] IN{} {} bytes DATA{}{}", n, len, pid as u8, if pkt == 1 { ", transfer complete" } else { "" }); }
        InReply::Data(data, pid)
    }

    fn token_out(&mut self, mem: &mut dyn DmaMemory, ep: u8, data1: bool, data: &[u8]) -> Handshake {
        let n = ep as usize & 15;
        if n == 0 && !self.end_setup_phase(mem) { self.stats.naks += 1; return Handshake::Nak; }
        if n >= self.cfg.eps { return Handshake::Nak; }
        let e = self.ep_out[n];
        if e.ctl & epctl::STALL != 0 { self.stats.stalls += 1; return Handshake::Stall; }
        let (xfer, pkt) = self.tsiz(n, true);
        if e.ctl & epctl::EPENA == 0 || e.ctl & epctl::NAKSTS != 0 || self.dctl & dctl::GONSTS != 0 || pkt == 0 {
            let x = &mut self.ep_out[n];
            x.int |= epint::NAK;
            if n == 0 && e.ctl & epctl::EPENA == 0 { x.int |= epint::OTEPDIS; }
            self.stats.naks += 1;
            return Handshake::Nak;
        }
        // A data PID that does not match is a retry of a packet already taken: acknowledged and
        // dropped (USB 2.0 §8.6.4).
        if e.ctl & epctl::EPTYP != epctl::EPTYP_ISO && data1 != e.pid {
            self.stats.toggle_discards += 1;
            if self.log { eprintln!("[usb_otg] OUT{} DATA{} dropped, expected DATA{}", n, data1 as u8, e.pid as u8); }
            return Handshake::Ack;
        }
        let mps = self.mps(n, true);
        if self.slave_mode() {
            // Backpressure: the core takes a packet only while the RxFIFO's free space can
            // hold it (GRXFSIZ words, status words included); otherwise NAK and the host retries.
            let cap = (self.grxfsiz & 0xffff) as usize * 4;
            let padded = data.len().div_ceil(4) * 4;
            if cap > 0 && self.rx_data.len() + self.rx_status.len() * 4 + padded > cap {
                self.ep_out[n].int |= epint::NAK;
                self.stats.naks += 1;
                return Handshake::Nak;
            }
            let len = data.len().min(xfer as usize);
            self.push_rx(n as u8, data.len() as u16, rxsts::RX_DATA, data1 as u8, data);
            let x = &mut self.ep_out[n];
            if data.len() > len { x.int |= epint::BBLEERR; }
            if x.ctl & epctl::EPTYP != epctl::EPTYP_ISO { x.pid = !x.pid; }
            self.set_tsiz(n, true, xfer - len as u32, pkt - 1);
            // a short packet or the last of the count ends the transfer behind an RX_COMPLETE
            let done = pkt == 1 || data.len() < mps;
            if done {
                let x = &mut self.ep_out[n]; x.int |= epint::XFRC; x.ctl = (x.ctl & !epctl::EPENA) | epctl::NAKSTS;
                self.push_rx(n as u8, 0, rxsts::RX_COMPLETE, 1, &[]);
            }
            self.stats.packets_out += 1;
            self.stats.bytes_out += len as u64;
            if self.log { eprintln!("[usb_otg] OUT{} {} bytes DATA{}{} (slave RxFIFO)", n, data.len(), data1 as u8, if done { ", transfer complete" } else { "" }); }
            return Handshake::Ack;
        }
        let len = data.len().min(xfer as usize);
        if len > 0 && mem.write(e.dma, &data[..len]).is_err() {
            self.ep_out[n].int |= epint::AHBERR;
            self.stats.dma_faults += 1;
            return Handshake::Nak;
        }
        let x = &mut self.ep_out[n];
        if data.len() > len { x.int |= epint::BBLEERR; }
        x.dma = x.dma.wrapping_add(len as u32);
        if x.ctl & epctl::EPTYP != epctl::EPTYP_ISO { x.pid = !x.pid; }
        self.set_tsiz(n, true, xfer - len as u32, pkt - 1);
        // A short packet or the last of the count ends the transfer; the endpoint then NAKs.
        let done = pkt == 1 || data.len() < mps;
        if done { let x = &mut self.ep_out[n]; x.int |= epint::XFRC; x.ctl = (x.ctl & !epctl::EPENA) | epctl::NAKSTS; }
        self.stats.packets_out += 1;
        self.stats.bytes_out += len as u64;
        if self.log { eprintln!("[usb_otg] OUT{} {} bytes DATA{}{}", n, data.len(), data1 as u8, if done { ", transfer complete" } else { "" }); }
        Handshake::Ack
    }

    fn remote_wakeup(&self) -> bool { self.dctl & dctl::RWUSIG != 0 }
}

impl Device for Dwc2 {
    fn read(&mut self, off: u32) -> u32 {
        use reg::*;
        if (DFIFO0..DFIFO0 + 16 * DFIFO_STRIDE).contains(&off) {
            if !self.slave_mode() { return self.ram.read(off); }
            // data FIFO read (FIFO 0): the next RxFIFO word, little-endian, 0 once drained
            if off < DFIFO0 + DFIFO_STRIDE {
                let mut b = [0u8; 4];
                for slot in &mut b { match self.rx_data.pop_front() { Some(v) => *slot = v, None => break } }
                return u32::from_le_bytes(b);
            }
            return 0;
        }
        if let Some((n, out, r)) = Self::ep_regs(off) {
            if n >= if out { self.cfg.eps } else { self.cfg.in_eps } { return 0; }
            let e = if out { self.ep_out[n] } else { self.ep_in[n] };
            return match r {
                // control OUT 0's packet size is control IN 0's
                EPCTL if n == 0 && out => (e.ctl & !3) | (self.ep_in[0].ctl & 3),
                EPCTL => e.ctl | if n > 0 { (e.pid as u32) << 16 } else { 0 },
                // TXFE: the TX FIFO is empty (slave: level from the queued bytes; DMA: as before)
                EPINT => e.int | if out || !self.txfe(n) { 0 } else { epint::TXFE },
                EPTSIZ => e.tsiz,
                EPDMA => e.dma,
                DTXFSTS if !out => if self.slave_mode() { self.tx_free_words(n) } else { (self.tx_fifo_bytes(n) / 4) as u32 },
                _ => 0,
            };
        }
        // host channels 0-7 (usb_dwc_struct.h host channel array, 0x500 + 0x20 n): the six
        // modelled fields come from per-channel state; reserved slots keep RAM storage
        if let Some((ch, f)) = Self::host_chan_reg(off) {
            return match f {
                0x00 => self.hc[ch].char,
                0x04 => self.hc[ch].splt,
                0x08 => self.hc[ch].int,
                0x0c => self.hc[ch].intmsk,
                0x10 => self.hc[ch].tsiz,
                0x14 => self.hc[ch].dma,
                _ => self.ram.read(off),
            };
        }
        match off {
            GOTGCTL => (self.gotgctl & gotgctl::RW) | gotgctl::CIDSTS | (self.bvalid() as u32) << 19
                | if self.gotgctl & gotgctl::AVALOEN != 0 && self.gotgctl & gotgctl::AVALOVAL != 0 { gotgctl::ASVLD } else { 0 },
            GOTGINT => self.gotgint,
            GAHBCFG => self.gahbcfg,
            GUSBCFG => self.gusbcfg,
            GRSTCTL => self.grstctl,
            GINTSTS => self.gintsts_now(),
            GINTMSK => self.gintmsk,
            // GRXSTSR peeks the status word, GRXSTSP pops it (slave mode's RXFLVL driver loop)
            GRXSTSR => self.rx_status.front().map_or(0, |s| self.rx_word(s)),
            GRXSTSP => self.pop_rx_status(),
            GRXFSIZ => self.grxfsiz,
            GNPTXFSIZ => self.gnptxfsiz,
            // non-periodic TX queue: four free entries; device slave mode counts EP0 FIFO's
            // free words; host slave mode counts the staged NP FIFO/queue space
            GNPTXSTS => if self.host_slave() { self.gnptxsts_host() } else { 4 << 16 | if self.slave_mode() { self.tx_free_words(0) & 0xffff } else { self.gnptxfsiz >> 16 } },
            HPTXFSIZ => self.hptxfsiz,
            // periodic TX FIFO/queue status (struct.h:402-409): computed in host slave mode,
            // plain RAM storage otherwise (as before, device/DMA behaviour unchanged)
            HPTXSTS => if self.host_slave() { self.hptxsts_host() } else { self.ram.read(off) },
            GSNPSID => self.cfg.gsnpsid,
            0x044..=0x050 => self.cfg.ghwcfg[((off - GHWCFG1) / 4) as usize],
            GDFIFOCFG => self.gdfifocfg,
            0x104..=0x13c => { let i = ((off - DIEPTXF1) / 4) as usize; if i + 1 < self.cfg.in_eps { self.dieptxf[i] } else { 0 } }
            DCFG => self.dcfg,
            DCTL => self.dctl,
            DSTS => self.dsts(),
            DIEPMSK => self.diepmsk,
            DOEPMSK => self.doepmsk,
            DAINT => self.daint(),
            DAINTMSK => self.daintmsk,
            DIEPEMPMSK => self.diepempmsk,
            DEACHINT => 0,
            HCFG => self.hcfg,
            HFIR => self.hfir,
            HFNUM => self.hfnum(),
            HFLBADDR => self.hflbaddr,
            HAINT => self.haint(),
            HAINTMSK => self.haintmsk,
            HPRT => self.hprt(),
            PCGCCTL => self.pcgcctl,
            _ => self.ram.read(off),
        }
    }

    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        use reg::*;
        if self.held { return WriteEffect::NONE; }
        if (DFIFO0..DFIFO0 + 16 * DFIFO_STRIDE).contains(&off) {
            if !self.slave_mode() { self.ram.write(off, v); return WriteEffect::NONE; }
            let ep = ((off - DFIFO0) / DFIFO_STRIDE) as usize;
            // host slave: one word into host channel ep's TX staging (HCFIFO(ch) windows;
            // DFIFO0 is channel 0 / the shared NP TX FIFO). Device slave keeps its
            // per-IN-endpoint TX FIFO keyed by the same index, unchanged.
            if self.host_slave() {
                if ep < reg::NUM_HOST_CHAN { self.host_tx[ep].extend(v.to_le_bytes().iter().copied()); }
                return WriteEffect::NONE;
            }
            // data FIFO write: one word into IN endpoint (off-0x1000)/0x1000's TX FIFO
            self.tx_data[ep].extend(v.to_le_bytes().iter().copied());
            return WriteEffect::NONE;
        }
        if let Some((n, out, r)) = Self::ep_regs(off) {
            if n >= if out { self.cfg.eps } else { self.cfg.in_eps } { return WriteEffect::NONE; }
            match r {
                EPCTL => self.write_epctl(n, out, v),
                EPINT => { let e = if out { &mut self.ep_out[n] } else { &mut self.ep_in[n] }; e.int &= !v; }
                EPTSIZ => {
                    // bits 30:29: STUPCNT on control OUT 0, MC / RxDPID elsewhere; none on IN 0
                    let upper = if n == 0 && !out { 0 } else { 3 << 29 };
                    let e = if out { &mut self.ep_out[n] } else { &mut self.ep_in[n] };
                    e.tsiz = v & upper;
                    self.set_tsiz(n, out, v, v >> PKTCNT_SHIFT);
                }
                EPDMA => { if out { self.ep_out[n].dma = v } else { self.ep_in[n].dma = v } }
                _ => {}
            }
            return WriteEffect::NONE;
        }
        // host channels 0-7 (usb_dwc_struct.h host channel array): HCCHAR/HCSPLT/HCINT(W1C)/
        // HCINTMSK/HCTSIZ/HCDMA are per-channel state (usb_dwc_ll.h:678-691,748-754,782-789);
        // reserved slots keep RAM storage
        if let Some((ch, f)) = Self::host_chan_reg(off) {
            match f {
                0x00 => self.write_hcchar(ch, v),
                0x04 => self.hc[ch].splt = v & hcsplt::RW,
                0x08 => self.hc[ch].int &= !(v & hcint::W1C),
                0x0c => self.hc[ch].intmsk = v & hcint::W1C,
                0x10 => self.hc[ch].tsiz = v & self.hctsiz_mask(),
                0x14 => self.hc[ch].dma = v,
                _ => self.ram.write(off, v),
            }
            return WriteEffect::NONE;
        }
        match off {
            GOTGCTL => { self.gotgctl = v & gotgctl::RW; self.notify_pullup(); }
            GOTGINT => self.gotgint &= !v,
            GAHBCFG => self.gahbcfg = v & 0x01e0_01bf,
            GUSBCFG => {
                let was_host = self.gusbcfg & gusbcfg::FHMOD != 0;
                self.gusbcfg = v;
                self.notify_pullup();
                // forcing host mode hands the PHY to the port; leaving it disconnects the port
                if was_host || v & gusbcfg::FHMOD != 0 { self.host_port_sync(); }
            }
            GRSTCTL => self.write_grstctl(v),
            GINTSTS => { self.gintsts &= !(v & gint::W1C); if v & gint::SOF != 0 { self.sof_ack = self.now; } }
            GINTMSK => self.gintmsk = v,
            GRXFSIZ => self.grxfsiz = v & 0xffff,
            GNPTXFSIZ => self.gnptxfsiz = v,
            GDFIFOCFG => self.gdfifocfg = v,
            HPTXFSIZ => self.hptxfsiz = v,
            0x104..=0x13c => { let i = ((off - DIEPTXF1) / 4) as usize; if i + 1 < self.cfg.in_eps { self.dieptxf[i] = v; } }
            // HPTXSTS is read-only computed in host slave mode; elsewhere RAM as before
            HPTXSTS if self.host_slave() => {}
            GSNPSID | 0x044..=0x050 | GRXSTSR | GRXSTSP | GNPTXSTS | DSTS | DAINT | DEACHINT => {}
            DCFG => self.dcfg = v,
            DCTL => self.write_dctl(v),
            DIEPMSK => self.diepmsk = v,
            DOEPMSK => self.doepmsk = v,
            DAINTMSK => self.daintmsk = v,
            DIEPEMPMSK => self.diepempmsk = v & 0xffff,
            HCFG => self.hcfg = v & hcfg::RW,
            HFIR => self.hfir = v & (HFIR_FRINT | HFIR_RLDCTRL),
            HFLBADDR => self.hflbaddr = v,
            HAINT => {}
            HAINTMSK => self.haintmsk = v & 0xff,
            HPRT => self.write_hprt(v),
            PCGCCTL => self.pcgcctl = v,
            _ => self.ram.write(off, v),
        }
        WriteEffect::NONE
    }

    fn irq_sources(&self) -> u64 { self.irq() as u64 }

    /// Time runs while a cable is attached, and in host mode the port machine needs the CPU
    /// clock even with no device-mode cable: FHMOD alone claims it, nothing else changes.
    fn clock(&self) -> Option<ClockDomain> { (self.link.is_some() || self.gusbcfg & gusbcfg::FHMOD != 0).then_some(ClockDomain::Cpu) }

    fn tick(&mut self, ticks: u64) {
        self.now += ticks;
        if let Some(l) = &mut self.link { if l.tick_to(self.now) { self.pending = true; } }
        if self.gusbcfg & gusbcfg::FHMOD != 0 { self.host_tick(); }
    }

    fn has_deadline(&self) -> bool { true }

    /// The link's next event, the next SOF while its interrupt is unmasked, and (in host mode)
    /// the port machine's next deadline; the earliest absolute time, as ticks from now.
    fn next_deadline(&self) -> Option<u64> {
        let mut best = self.link.as_ref().and_then(|l| l.wake_at());
        let host_sof = self.gusbcfg & gusbcfg::FHMOD != 0 && self.hprt_prtena && !self.host_reset_active;
        let sof = ((self.sof_since.is_some() || host_sof) && self.gintmsk & gint::SOF != 0 && self.gahbcfg & GAHBCFG_GINT != 0)
            .then(|| if host_sof && self.sof_since.is_none() { self.host_next_frame_at() } else { let f = self.frame_ticks().max(1); (self.now / f + 1) * f });
        if let Some(b) = sof { best = Some(best.map_or(b, |a| a.min(b))); }
        if self.gusbcfg & gusbcfg::FHMOD != 0 {
            if let Some(b) = self.host_deadline() { best = Some(best.map_or(b, |a| a.min(b))); }
            // the scheduler's next packet time (a due packet reads as no deadline here: the
            // armed `pending` step runs at the next `run`, it does not spin the clock);
            // a periodic channel waiting for its frame parity wakes at the frame boundary
            for ch in 0..reg::NUM_HOST_CHAN {
                if self.host_ready(ch) { if let Some(at) = self.host_sched_at[ch].filter(|at| *at > self.now) { best = Some(best.map_or(at, |a| a.min(at))); } }
                if self.host_chan_enabled(ch) && self.host_is_periodic(ch) && self.hcfg & hcfg::PER_SCHED_ENA != 0 && !self.host_periodic_ready(ch) {
                    let at = self.host_next_frame_at();
                    best = Some(best.map_or(at, |a| a.min(at)));
                }
            }
        }
        Some(best?.saturating_sub(self.now))
    }

    fn debug(&mut self, on: bool) { self.log = on; if let Some(l) = &mut self.link { l.log = on; } }
}

#[cfg(test)]
mod tests;
