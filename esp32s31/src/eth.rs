//! ESP32-S31 Gigabit Ethernet MAC (GMAC): the classic DWC GMAC core subset — DMA channel 0
//! descriptor walks (TX to the relay seam, RX fill from it), MAC/DMA configuration and
//! status registers, and a Clause-22 PHY behind the MDIO registers — mounted at the S31
//! block placement behind the sourced clock gate.
//!
//! Sourcing (IDF v6.1 rev fff9895c82d744c7237be8847347bdd1b07c6643):
//! - Bases: `DR_REG_GMAC_BASE 0x20350000` (soc/esp32s31/register/soc/reg_base.h:16;
//!   ld/esp32s31.peripherals.ld:15), split for the HAL as EMAC_MAC 0x20350000,
//!   EMAC_PTP 0x20350700, EMAC_DMA 0x20351000 (peripherals.ld:17-19). The MAC block is
//!   therefore at GMAC+0x000 and DMA channel 0 at GMAC+0x1000 — swapped against classic
//!   ESP32 (DMA at the EMAC base, MAC at +0x1000, EXT at +0x800; there is no EXT block
//!   on the S31).
//! - MAC offsets (soc/esp32s31/register/soc/gmac_reg.h): MACCONFIGURATION +0x000 (:16),
//!   FRAMEFILTER +0x004 (:337), GMIIADDRESS +0x010 (:533), GMIIDATA +0x014 (:609),
//!   FLOWCONTROL +0x018 (:623), VLANTAG +0x01c (:722), VERSION +0x020 (:781), DEBUG
//!   +0x024 (:800), REMOTEWAKEUP +0x028 (:915), PMTCSR +0x02c (:935), LPI CSR +0x030
//!   (:1024), LPI TIMERS +0x034 (:1135), INTSTATUS +0x038 (:1161), INTMASK +0x03c (:1287),
//!   MACADDRESS0HIGH +0x040 (:1349), MACADDRESS0LOW +0x044 (:1370). Field order/bits are
//!   the classic `emac_mac_struct.h` on this tree (gmacconfig rx bit2 / tx bit3 / duplex
//!   bit11 read-only 1; gmiiaddress miireg at [10:6] after miicsrclk [5:2],
//!   emac_mac_struct.h:86-94), which the S31 `emac_ll.h` drives identically (its
//!   `emac_ll_set_port_speed` sets gmacconfig.mii/fespeed exactly as classic's).
//! - DMA channel 0 offsets (gmac_reg.h): BUSMODE +0x1000 (:3351), TXPOLL +0x1004 (:3558),
//!   RXPOLL +0x1008 (:3574), RXDESCADDR +0x100c (:3591), TXDESCADDR +0x1010 (:3606),
//!   STATUS +0x1014 (:3622), OPERATIONMODE +0x1018 (:3886), INTENABLE +0x101c (:4152),
//!   MISSED +0x1020 (:4303), TXCURDESC +0x1048 (:4535), RXCURDESC +0x104c (:4547),
//!   HWFEATURE +0x1058 (:4583) — the classic `emac_dma_struct.h` field order on this tree
//!   (start_stop_rx bit1, start_stop_transmission bit13, flush_tx_fifo bit20,
//!   emac_dma_struct.h:74-96). Channels 1/2 register blocks exist at +0x1100/+0x1200
//!   (gmac_reg.h:4781,6028) but the IDF HAL binds only channel 0 (EMAC_DMA, one struct);
//!   they are storage here.
//! - Descriptors: the shared generic HAL structs (esp_hal_emac/include/hal/emac_hal.h):
//!   32-byte descriptors (`EMAC_HAL_DMA_DESC_SIZE (32)` at :33 for non-P4), TDES0 Own
//!   bit31 (:85), TDES1 TransmitBuffer1Size [12:0] (:91), RDES0 FrameLength [29:16]
//!   with Own bit31 (:135-137). Same layout the classic model walks.
//! - Clock: `HP_SYS_CLKRST_EMAC_CTRL0_REG` at BASE+0xc8 (hp_sys_clkrst_reg.h:2194),
//!   EMAC_SYS_CLK_EN bit0 (:2195-2201) — the word `emac_ll_enable_bus_clock` drives
//!   (esp32s31 emac_ll.h:867-871). Reset is DMABUSMODE.SW_RST (`emac_ll_reset`,
//!   emac_ll.h:471-474); there is no DPORT reset word on this chip.
//! - Interrupt: `ETS_ETH_MAC_INTR_SOURCE` aliases `ETS_SBD_INTR_SOURCE` (interrupts.h:
//!   196-197), enum index 98 (interrupts.h:117).
//! - 1000 Mbps / IEEE1588v2 caps: soc_caps.h:117-118.
//!
//! Divergences from the classic model, and what this subset does about them:
//! - PTP block at MAC+0x700 (EMAC_PTP; timestamp control at gmac_reg.h:2486, the
//!   `emac_ptp_struct.h` fields the S31 ll drives): descriptor timestamp latch
//!   IS implemented, because this rev sources real triggers (unlike classic):
//!   TX latches when the first segment's TDES0 TransmitTimestampEnable bit25
//!   (emac_hal.h:40,79; the IDF DMA ts-enable sets exactly that bit,
//!   esp_eth_mac_esp_dma.c:126) is set AND the PTP `en_timestamp` bit0 is set
//!   (emac_ptp_struct.h:17, gmac_reg.h:2494 — with it clear the generator is
//!   suspended and no timestamp is added, gmac_reg.h:2488-2491); status bit15
//!   (emac_hal.h:73) returns on the last descriptor with TimeStampLow/High at
//!   +24/+28 (:102-103). RX latches when `en_timestamp` and `en_ts4all` bit8
//!   (emac_ptp_struct.h:24, gmac_reg.h:2553, "snapshot enabled for all frames")
//!   are both set, marking the shared RDES0 bit7 (:126, TSAvail-or-checksum-error)
//!   and writing +24/+28 (:180-181). Cadence is a model choice mirroring classic:
//!   +1 per executed `eth_step`, not PTP sec/ns — the sec/ns timebase, fine/coarse
//!   update/addend engine, target-time and PPS outputs, auxiliary snapshots and
//!   PTP-packet-type filtering beyond ts4all are not modelled. Named gaps.
//! - MAC-level interrupts ARE wired to source 98: INTSTATUS +0x38
//!   (gmac_reg.h:1161: RGSMIIIS bit0 :1170, PCSLCHGIS/PCSANCIS bits1-2, PMTIS
//!   bit3 :1203, TSIS bit9 :1258, LPIIS bit10 :1268, GPIIS bit11) masked by
//!   INTMASK +0x3c (:1287, same bit positions; emac_ll.h:140-143) mirrors into
//!   DMA STATUS GLI bit26 (gmac_reg.h:3827), GPI/PMT bit28 (:3852,
//!   emac_dma_struct.h:64), TTI bit29 (:3864, :65) and GLPII bit30 (:3877) —
//!   all RO, cleared only via their sources — and folds into `irq_sources`
//!   alongside the classic DMA summary path (there is no DMA inten bit for
//!   these: dmain_en reserves bits17-31, emac_dma_struct.h:115; the gmac texts
//!   state the sbd interrupt signal is high while each mirror is high,
//!   gmac_reg.h:3824,3847,3860). Generation: PMTIS from the PMT latch below,
//!   RGSMIIIS on a PHY-link seam change (cleared by reading the
//!   SGMII/RGMII/SMII status register at +0xd8, gmac_reg.h:2011,1165-1166).
//!   TSIS (target-time vs a sec/ns timebase we do not model), PCS/MMC/GPI
//!   sources (interfaces absent) are not generated. Named gaps.
//! - Burst length 32 intentionally undefined and descriptor alignment 8 on the S31 ll
//!   (emac_ll.h:86,95): register-level only, no effect here.
//! - Pause flow control (FLOWCONTROL +0x18, gmac_reg.h:623): RX PAUSE decode
//!   (RFE bit2 :660, UPFD bit3 :673) latches quanta into PT[31:16] (:714) and
//!   holds TX off one quanta per `eth_step` tick (the classic cadence choice:
//!   1 step = 1 quanta unit, not a 512-bit slot — no MII-rate clock modelled).
//!   TX generation: FCB_BPA bit0 (:640, the gmacfc.fcbba field,
//!   emac_mac_struct.h:104) written with TFE bit1 (:651) emits one PAUSE frame
//!   (dst 01:80:c2:00:00:01, EtherType 8808, opcode 0001, quanta = PT, SA =
//!   address0) and self-clears; the IDF software watermarks (pause when free
//!   RX descriptors < num/3, release above 2*num/3 — esp_eth_mac_esp.c:43-44,
//!   641-645 at the pinned rev) are translated to `rx_in` occupancy with
//!   hysteresis, edge-triggered in `eth_step`, with DZPQ bit7 (:703)
//!   zero-quanta de-assert on the release edge and one PLT[5:4] (:692)
//!   retransmit after (quanta − offset) steps. The IDF HAL's sideband pause
//!   request (`sbd_flowctrl_i`, emac_ll.h:1107-1109, a CNNT-domain word outside
//!   this window) is not modelled; the FLOWCONTROL trigger above is the
//!   in-window equivalent the register map exposes.
//! - Checksum offload: TX honours TDES0 ChecksumInsertControl[23:22]
//!   (emac_hal.h:42-44,77) in `eth_tx` (mode>=1 IPv4 header, >=2 TCP/UDP
//!   payload, 3 with pseudo-header); RX verifies under gmacconfig.ipc bit10
//!   (gmac_reg.h:117-136; emac_mac_struct.h:39 rxipcoffload, driven by
//!   emac_ll.h:232-235) and reports ExtendedStatus (descriptor +16,
//!   emac_hal.h:155-178) plus RDES0 ExtAvail/IPChecksumErr/ErrSummary bits
//!   (:119,126,134) in `eth_rx`. The S31 extended-status layout is the shared
//!   generic HAL layout — no S31-specific field order was found.
//! - PMT: a magic frame (dst == addr0 + FFx6 + 16x addr0 pattern) under
//!   MGKPKTEN (PMTCSR +0x2c, gmac_reg.h:935,955) latches MGKPRCVD (:973) and
//!   PMTIS; remote wake-up under RWKPKTEN (:964) latches RWKPRCVD (:983) for
//!   either a GLBLUCAST addr0 unicast (:992) or an RWUFFR filter (windowed
//!   register at +0x28 :915, RWKPTR[28:24] :1005 auto-incrementing per write,
//!   RWKFILTRST bit31 :1014 self-clearing; mask layout emac_mac_struct.h:140)
//!   whose masked-byte CRC16 (poly x16+x15+x2+1; LSB-first reflected form is a
//!   model choice — the headers name the polynomial only, as on classic)
//!   matches. Both rcvd bits clear on PMT_CSR read and drain PMTIS then.
//!   PWRDWN (:946) drops all frames in `push_rx` after the wake notes; a
//!   latched wake self-clears PWRDWN (gmac_reg.h:939-941, S31-specific vs
//!   classic) and the wake frame is consumed without queueing.
//! - LPI (LPI CSR +0x30 gmac_reg.h:1024, LPI TIMERS +0x34 :1135): TX+RX state
//!   machines step once per `eth_step` (1 step = 1 LS/TW unit, same cadence
//!   choice as pause holdoff). TX enters under LPIEN (:1090) + link up (PLS
//!   :1098) after LS idle steps; exit triggers on activity, LPIEN clear or link
//!   loss, setting TLPIEX after TW steps (and autoclearing LPIEN under LPITXA
//!   on TX activity). RX mirrors partner LPI while link is up and no frames are
//!   accepted. TLPIEN/TLPIEX/RLPIEN/RLPIEX are clear-on-read and drain LPIIS;
//!   LPIIS mirrors into DMA STATUS GLPII (bit30) and source 98.
//! - DA/SA filtering (FRAMEFILTER +0x04, gmac_reg.h:337): promiscuous bit0
//!   (:344) or receive-all bit31 (:497) pass all (checked first, so they also
//!   bypass the SA stage); broadcast passes unless DBF bit5 (:393); multicast
//!   passes under PM (pam) bit4 (:384), for control frames (EtherType 8808,
//!   PCF forwarding unmodelled as on classic), or on a perfect/hash match
//!   (inverse under DAIF bit3 :375); unicast needs a perfect match (or hash
//!   under HUC bit1 :355), inverse under DAIF. Perfect entries are addr0
//!   (always enabled) plus the sourced addr1-7 (gmac_reg.h:1385-1740 step 8:
//!   AE bit31 e.g. :1419, SA-role bit30 :1412, MBC mask bits29:24 :1403 — the
//!   S31 ll caps at 8 addresses total, emac_ll.h:152, and drives entries via
//!   emacaddr[addr_num-1] :410-418): an entry matches when every unmasked
//!   byte equals (mask bit24+j skips byte j). Hash uses the sourced table
//!   registers (+0x08/+0x0c, gmac_reg.h:506,519) with HMC bit2 (:366) /
//!   HPF bit10 (:453); the hash bit algorithm is DWC-generic from Linux
//!   dwmac1000 as on classic (named model choice — not in the IDF headers).
//!   SA stage: SAF bit9 (:442) clear forwards regardless; set requires an
//!   SA-role (bit30) entry match on SA bytes 6..12, inverse under SAIF bit8
//!   (:428). addr8-15 are BLOCKED as unsourced for S31: gmac_reg.h defines
//!   no registers at +0x80..+0xbf (next define is ANCONTROL at +0xc0 :1747)
//!   and the ll caps at 8 (:152), although the legacy emac_mac_struct.h
//!   array spans 15 entries (:224) — no bits invented for them. VLAN and
//!   Layer3/4 filters (VTFE bit16 :457, IPFE bit20 :466) remain unmodelled.
//! - MDIO polarity follows the S31 struct (miiwrite bit1 set = write,
//!   emac_mac_struct.h:87), as on P4; the classic model was corrected to the
//!   same polarity in the eth-native-proofs lane (its esp32 emac_mac_struct.h
//!   :87 carries the identical text), and all three models now launch a
//!   transfer only on a busy-bit0 write, matching emac_hal_set_phy_cmd.
//! - PHY: one Clause-22 register file behind GMIIADDR/GMIIDATA completing synchronously
//!   (busy bit0 never reads set), seeded BMCR/BMSR/ANAR/ANLPAR; PHYID1/2 are the same
//!   named model choice as classic (LAN8720A identifiers, no in-tree header sources
//!   them — the S31 board PHY is a board choice). Link state is the host seam
//!   `set_phy_link`. RGMII pad/CNNT routing is not modelled (no board pins here).

use crate::bus::S31Bus;
use emu_core::Fault;
use esp_periph::{Device, RegRam, WriteEffect};

// MAC block offsets (gmac_reg.h, emac_mac_struct.h field order).
const MAC_CONFIG: u32 = 0x00;
const MAC_FF: u32 = 0x04;
const MAC_GMIIADDR: u32 = 0x10;
const MAC_GMIIDATA: u32 = 0x14;
const MAC_ADDR0HI: u32 = 0x40;
const MAC_ADDR0LO: u32 = 0x44;
const MAC_RX: u32 = 1 << 2; // gmacconfig.rx
const MAC_TX: u32 = 1 << 3; // gmacconfig.tx
const MAC_DUPLEX: u32 = 1 << 11; // gmacconfig.duplex, "read only with default 1'b1"
const FF_PMODE: u32 = 1 << 0; // gmacff.pmode
const FF_DAIF: u32 = 1 << 3; // gmacff.daif: inverse DA filtering
const FF_DBF: u32 = 1 << 5; // gmacff.dbf: block broadcast
const FF_RECEIVE_ALL: u32 = 1 << 31; // gmacff.receive_all
// FRAMEFILTER bits sourced from gmac_reg.h: HUC1 (:355), HMC2 (:366), PM4
// (pass-all-multicast, :384), SAIF8 (:428), SAF9 (:442), HPF10 (:453).
const FF_HUC: u32 = 1 << 1;
const FF_HMC: u32 = 1 << 2;
const FF_PAM: u32 = 1 << 4;
const FF_SAIF: u32 = 1 << 8;
const FF_SAFE: u32 = 1 << 9;
const FF_HPF: u32 = 1 << 10;
// Multicast hash table words HASHTABLEHIGH/LOW (gmac_reg.h:506,519).
const MAC_HASH_HIGH: u32 = 0x08;
const MAC_HASH_LOW: u32 = 0x0c;
// Perfect-filter entries modelled: addr0..7 — EMAC_LL_MAX_MAC_ADDR_NUM 8
// (emac_ll.h:152); gmac_reg.h ADDR1..7 at +0x48..+0x7c. addr8-15 unsourced
// in gmac_reg.h (see module doc).
const DA_ENTRIES: usize = 8;
const GMII_WRITE: u32 = 1 << 1; // emacgmiiaddr.miiwrite bit1: set = write, clear = read
const MAC_FLOW: u32 = 0x18; // FLOWCONTROL (gmac_reg.h:623)
// FLOWCONTROL bits (gmac_reg.h:640-717; emac_mac_struct.h gmacfc:104-112):
// FCB_BPA0 initiate pause TX (MAC resets it to 0 after TX), TFE1 TX flow-control
// enable (clear: no Pause frames TX), RFE2 RX pause decode enable, UP3
// unicast-pause detect, PLT[5:4], DZPQ7 zero-quanta disable, PT[31:16].
const FC_FCBBA: u32 = 1 << 0;
const FC_TFCE: u32 = 1 << 1;
const FC_RFCE: u32 = 1 << 2;
const FC_UPFD: u32 = 1 << 3;
const FC_PLT_SHIFT: u32 = 4; // PLT[5:4] (gmac_reg.h:692)
const FC_DZPQ: u32 = 1 << 7; // DZPQ (:703): set disables zero-quanta de-assert
const PLT_OFFSETS: [u32; 4] = [4, 28, 144, 256]; // PT-4/28/144/256 slot-times (:685-690)
const PAUSE_DST: [u8; 6] = [0x01, 0x80, 0xc2, 0x00, 0x00, 0x01]; // MAC-control multicast
// RX-queue pause watermarks over QUEUE_CAP: no numeric HW threshold register
// exists on this core either, so the IDF software marks are translated to
// occupancy exactly as on classic: pause when free (= QUEUE_CAP-occ) <
// QUEUE_CAP/3, re-arm below QUEUE_CAP-2*(QUEUE_CAP/3) (esp_eth_mac_esp.c:43-44,
// 641-645).
const RX_PAUSE_DEACTIVATE: usize = QUEUE_CAP - (QUEUE_CAP / 3) * 2; // occ < 22 re-arms
const RX_PAUSE_ACTIVATE: usize = QUEUE_CAP - QUEUE_CAP / 3 + 1; // occ >= 44 pauses
// DMA channel 0 offsets (gmac_reg.h +0x1000, emac_dma_struct.h field order).
const DMA_BUSMODE: u32 = 0x00;
const DMA_TXPOLL: u32 = 0x04;
const DMA_RXPOLL: u32 = 0x08;
const DMA_RXBASE: u32 = 0x0c;
const DMA_TXBASE: u32 = 0x10;
const DMA_STATUS: u32 = 0x14;
const DMA_OPMODE: u32 = 0x18;
const DMA_INTEN: u32 = 0x1c;
const DMA_MISSED: u32 = 0x20;
const DMA_TXCUR: u32 = 0x48;
const DMA_RXCUR: u32 = 0x4c;
const BUS_SW_RST: u32 = 1 << 0; // dmabusmode.sw_rst (emac_ll_reset)
const OP_RX_START: u32 = 1 << 1; // dmaoperation_mode.start_stop_rx
const OP_TX_START: u32 = 1 << 13; // start_stop_transmission_command
const OP_FLUSH_TX: u32 = 1 << 20; // flush_tx_fifo, self-clearing
// dmastatus interrupt bits (emac_dma_struct.h): TI, TS, TU, TJT, ROL, UFL, RI, RU, RSE,
// RWT, ETI, FBI, ERI.
const ST_TI: u32 = 1 << 0;
const ST_TU: u32 = 1 << 2;
const ST_RI: u32 = 1 << 6;
const ST_RU: u32 = 1 << 7;
const ST_NORM: u32 = (1 << 0) | (1 << 2) | (1 << 6) | (1 << 14);
const ST_EVENTS: u32 = 0x7fff & !((1 << 11) | (1 << 12)); // bits 0-14 except reserved 11,12
const ABN_MASK: u32 = (1 << 1) | (1 << 3) | (1 << 4) | (1 << 5) | (1 << 7) | (1 << 8) | (1 << 9) | (1 << 10) | (1 << 13);
// Descriptor bits (emac_hal.h TDES0/RDES0/RDES1).
const TDES_OWN: u32 = 1 << 31;
const TDES_CHAINED: u32 = 1 << 20; // TDES0 SecondAddressChained
const TDES_LAST: u32 = 1 << 29;
#[cfg(test)]
const TDES_FIRST: u32 = 1 << 28;
const TDES_IOC: u32 = 1 << 30;
// TDES0 ChecksumInsertControl[23:22] (emac_hal.h:42-44,77): 0=disable,
// 1=IP header, 2=IP header+payload, 3=IP header+payload+pseudo-header.
const TDES_CIC_SHIFT: u32 = 22;
// gmacconfig.ipc bit10 (gmac_reg.h:117-136; emac_mac_struct.h:39): RX checksum engine enable.
const MAC_RXIPCOFFLOAD: u32 = 1 << 10;
// RDES0 bits (emac_hal.h:119,126,134): ExtendStatusAvailable bit0,
// TSAvailIPChecksumErrGiantFrame bit7, ErrSummary bit15.
const RDES_EXT_AVAIL: u32 = 1 << 0;
const RDES_IPCKSUM_ERR: u32 = 1 << 7;
const RDES_ERRSUM: u32 = 1 << 15;
// RX ExtendedStatus word (descriptor +16; emac_hal.h:157-162): IPHeadErr bit3,
// IPPayloadErr bit4, IPChecksumBypass bit5, IPv4PacketReceived bit6.
const EXT_IP_HEAD_ERR: u32 = 1 << 3;
const EXT_IP_PAYLOAD_ERR: u32 = 1 << 4;
const EXT_IP_CKSUM_BYPASS: u32 = 1 << 5;
const EXT_IPV4: u32 = 1 << 6;
const DESC_EXT_OFF: u32 = 16; // ExtendedStatus offset (emac_hal.h:155-178)
// Timestamp snapshot (emac_hal.h): TDES0 TX enable bit25 (:40,79), status
// bit15 (:73); descriptor TimeStampLow/High at +24/+28 in both TX (:102-103)
// and RX (:180-181) descriptors.
const TDES_TX_TS_EN: u32 = 1 << 25;
const TDES_TS_STATUS: u32 = 1 << 15;
const DESC_TS_LO: u32 = 24;
const DESC_TS_HI: u32 = 28;
// PTP timestamp control at MAC+0x700 (gmac_reg.h:2486): TSENA/en_timestamp
// bit0 (:2494, emac_ptp_struct.h:17), TSENALL/en_ts4all bit8 (gmac_reg.h:2553,
// emac_ptp_struct.h:24). Offset is within the MAC RegRam (block < 0x1000).
const PTP_TS_CTRL: u32 = 0x700;
const PTP_SSINC: u32 = 0x704;     // subsecond increment [7:0]
const PTP_STSR: u32 = 0x708;      // system time seconds (RO)
const PTP_STNSR: u32 = 0x70c;     // system time nanoseconds/subseconds [30:0] (RO)
const PTP_STSUR: u32 = 0x710;     // update seconds
const PTP_STNSUR: u32 = 0x714;    // update nanoseconds [30:0], ADDSUB bit31
const PTP_TSAR: u32 = 0x718;      // timestamp addend register
const PTP_TTSR: u32 = 0x71c;      // target time seconds
const PTP_TTNSR: u32 = 0x720;     // target time nanoseconds [30:0]
const PTP_TSR: u32 = 0x728;       // timestamp status (TSTARGT bit1, clear-on-read)
const PTP_EN_TS: u32 = 1 << 0;
const PTP_CFUPDT: u32 = 1 << 1;   // fine update mode (addend accumulator)
const PTP_TSINIT: u32 = 1 << 2;   // initialize time from STSUR/STNSUR (self-clearing)
const PTP_TSUPDT: u32 = 1 << 3;   // update time by adding/subtracting STSUR/STNSUR (self-clearing)
const PTP_TSTRIG: u32 = 1 << 4;   // arm target-time interrupt (self-clearing)
const PTP_TSADDREG: u32 = 1 << 5; // load addend (self-clearing)
const PTP_EN_TS4ALL: u32 = 1 << 8;
const PTP_CTRL_SSR: u32 = 1 << 9; // 1 = digital rollover (1e9 ns), 0 = binary (0x8000_0000)
const PTP_ADDSUB: u32 = 1 << 31;  // STNSUR sign bit: 1 = subtract
const PTP_TSR_TSTARGT: u32 = 1 << 1;
// PMT/INT regs (gmac_reg.h field order after DEBUG at 0x24): REMOTEWAKEUP
// (RWUFFR) 0x28 (:915), PMTCSR 0x2c (:935), LPI CSR 0x30 (:1024), LPI TIMERS
// 0x34 (:1135), INTSTATUS 0x38 (:1161), INTMASK 0x3c (:1287).
const MAC_PMT_RWUFFR: u32 = 0x28;
const MAC_PMT_CSR: u32 = 0x2c;
const MAC_LPI_CSR: u32 = 0x30; // LPI_CONTROL_STATUS (gmac_reg.h:1024)
const MAC_LPI_TIMERS: u32 = 0x34; // LPI_TIMERS_CONTROL (gmac_reg.h:1135)
const MAC_INTS: u32 = 0x38;
const MAC_INTMASK: u32 = 0x3c;
const MAC_RGMII_STS: u32 = 0xd8; // SGMII/RGMII/SMII Control and Status (gmac_reg.h:2011)
// LPI CSR bits (gmac_reg.h:1024-1134; emac_mac_struct.h gmaclpi_crs:160-171):
const LPI_TLPIEN: u32 = 1 << 0; // clear-on-read
const LPI_TLPIEX: u32 = 1 << 1; // clear-on-read
const LPI_RLPIEN: u32 = 1 << 2; // clear-on-read
const LPI_RLPIEX: u32 = 1 << 3; // clear-on-read
const LPI_TLPIST: u32 = 1 << 8; // transmitting LPI pattern
const LPI_RLPIST: u32 = 1 << 9; // receiving LPI pattern
const LPI_LPIEN: u32 = 1 << 16; // TX LPI enable
const LPI_PLS: u32 = 1 << 17; // PHY link status, composed from phy_link
const LPI_LPITXA: u32 = 1 << 19; // autoclear lpien on TX-activity exit
const LPI_COR_MASK: u32 = LPI_TLPIEN | LPI_TLPIEX | LPI_RLPIEN | LPI_RLPIEX;
// pmt_csr bits (gmac_reg.h:946-1017): pwrdwn0, mgkpkten1, rwkpkten2,
// mgkprcvd5, rwkprcvd6, glblucast9, rwkptr[28:24], rwkfiltrst31.
const PMT_PWRDN: u32 = 1 << 0;
const PMT_MGKPKTEN: u32 = 1 << 1;
const PMT_RWKPKTEN: u32 = 1 << 2;
const PMT_MGKPRCVD: u32 = 1 << 5;
const PMT_RWKPRCVD: u32 = 1 << 6; // clear-on-read (gmac_reg.h:980)
const PMT_GLBLUCAST: u32 = 1 << 9;
const PMT_RWKPTR_SHIFT: u32 = 24; // rwkptr[28:24] (:1005), RO window pointer
const PMT_RWKFILTRST: u32 = 1 << 31; // (:1014), self-clearing
const PMT_RCVD_MASK: u32 = 0x60; // mgkprcvd|rwkprcvd, both clear-on-read
// MAC INTSTATUS bits (gmac_reg.h:1170-1282); INTMASK bits share positions
// (:1293-1344; emac_ll.h:140-143 enable defines).
const INTS_RGSMIIIS: u32 = 1 << 0;
const INTS_PMTIS: u32 = 1 << 3;
const INTS_TSIS: u32 = 1 << 9;
const INTS_LPIIS: u32 = 1 << 10;
const INTS_GPIIS: u32 = 1 << 11;
// Bits folded into source 98: RGSMIIIS, PCSLCHGIS, PCSANCIS, PMTIS, TSIS,
// LPIIS, GPIIS (MMC bits4-7 excluded: MMC module not modelled).
const MAC_IRQ_MASK: u32 = 0x7 | INTS_PMTIS | INTS_TSIS | INTS_LPIIS | INTS_GPIIS;
// DMA STATUS MAC mirrors (gmac_reg.h:3827-3877; emac_dma_struct.h:64-65
// pmt_int/ts_tri_int; emac_ll.h:118-120 GLI/PWR_MANAGE/TS_TRIGGER defines).
const DMA_GLI: u32 = 1 << 26;
const DMA_GPI: u32 = 1 << 28;
const DMA_TTI: u32 = 1 << 29;
const DMA_GLPII: u32 = 1 << 30;
const RGMII_LNKSTS: u32 = 1 << 3; // Reg54 link status (gmac_reg.h:2033), composed from the seam
const RDES_FIRST: u32 = 1 << 9;
const RDES_LAST: u32 = 1 << 8;
const DESC_SIZE: u32 = 32; // EMAC_HAL_DMA_DESC_SIZE for ESP32-S31 (emac_hal.h:33)
const MAX_DESCS: usize = 256; // per-step walk cap (guest rings are far smaller)
const MAX_FRAME: usize = 16_384;
const QUEUE_CAP: usize = 64; // matches the Wi-Fi relay queue depth (esp-soc RELAY_QUEUE)
// Clause-22 PHY registers (IEEE 802.3) held in `phy_regs`.
const PHY_BMCR: usize = 0;
const PHY_BMSR: usize = 1;
const PHY_ID1: usize = 2;
const PHY_ID2: usize = 3;
const PHY_ANAR: usize = 4;
const PHY_ANLPAR: usize = 5;
const BMCR_RESET: u16 = 1 << 15; // self-clearing: writing it reseeds the PHY
const BMCR_AUTONEG: u16 = 1 << 12;
const BMCR_RESTART: u16 = 1 << 9; // self-clearing once autoneg completes (synchronous here)
const BMSR_CAPS: u16 = (1 << 14) | (1 << 13) | (1 << 12) | (1 << 11) | (1 << 4) | (1 << 0);
const BMSR_AN_COMPLETE: u16 = 1 << 5;
const BMSR_LINK: u16 = 1 << 2;
// Model-choice PHY identity: LAN8720A PHYIDENTIFIER1/2 (datasheet values, as on classic;
// no in-tree header sources a PHY part for this chip).
const PHY_ID1_VAL: u16 = 0x0007;
const PHY_ID2_VAL: u16 = 0xc0f1;
const PHY_ANAR_SEED: u16 = 0x01e1;
const PHY_ANLPAR_SEED: u16 = PHY_ANAR_SEED | (1 << 10);

pub struct S31Emac {
    dma: RegRam,
    mac: RegRam,
    status: u32, // dmastatus interrupt bits only; summaries/FSM composed on read
    tx_cur: u32,
    rx_cur: u32,
    tx_poll: bool,
    rx_poll: bool,
    tx_suspended: bool,
    rx_suspended: bool,
    /// HP_SYS_CLKRST EMAC_CTRL0 word (EMAC_SYS_CLK_EN bit0 gates the register file).
    pub clock: u32,
    pub relay: bool,
    phy_regs: [u16; 32],
    phy_link: bool, // host-seam link state (`set_phy_link`); seeded up
    pub pause_frames: u32, // RX MAC-control PAUSE frames parsed (RFE-gated decode)
    pub pause_tx_frames: u32, // PAUSE frames generated into tx_out (TFE-gated)
    pause_gen_asserted: bool, // watermark sent; re-arms below RX_PAUSE_DEACTIVATE
    plt_left: u32,            // PLT retransmit countdown in eth_steps (0 = none pending)
    pub pause_quanta: u16, // remaining holdoff quanta; latched into MAC_FLOW[31:16], decremented by eth_tx
    pub ts_counter: u64,     // timestamp ticks, +1 per executed eth_step (cadence model, module doc)
    pub ts_tx_snapshot: u64, // counter latched on last TX delivery with TDES_TX_TS_EN set
    pub ts_rx_snapshot: u64, // counter latched on last RX delivery under TSENA+TSENALL
    pub pmt_magic_frames: u32, // magic frames that latched the PMT wake status (mgkpkten gate)
    pub pmt_wakeup_frames: u32, // remote wake-up frames that latched rwkprcvd (rwkpkten gate)
    rwk_ptr: u32,            // RWKPTR window 0..7 (auto-increments on RWUFFR writes, gmac_reg.h:1005)
    rwk_masks: [u32; 4],     // filter 0-3 byte masks (RWUFFR ptr0-3, emac_mac_struct.h:140)
    rwk_ctrl: u32,           // ptr4 lanes: bit8f enable, bit8f+3 multicast-only
    rwk_offsets: u32,        // ptr5 packed byte lanes: filter f offset at bits[8f+7:8f]
    rwk_crcs: [u16; 4],      // ptr6 (f0 lo, f1 hi) + ptr7 (f2 lo, f3 hi) CRC16s
    act_rx: bool,            // RX frame accepted since last lpi_step
    lpi_idle: u32,           // TX consecutive idle eth_steps toward LS
    lpi_in: bool,            // TX LPI pattern active (tlpist)
    lpi_exiting: bool,       // TX TW countdown running after exit trigger
    lpi_exit_left: u32,
    rlpi_idle: u32,          // RX consecutive idle eth_steps toward LS
    rlpi_in: bool,           // RX LPI pattern active (rlpist)
    rlpi_exiting: bool,      // RX TW countdown running after exit trigger
    rlpi_exit_left: u32,
    ptp_sec: u32,            // IEEE 1588v2 system time seconds (STSR)
    ptp_nsec: u32,           // IEEE 1588v2 system time nanoseconds/subseconds (STNSR)
    ptp_accum: u32,          // fine-mode addend accumulator
    ptp_addend: u32,         // active addend loaded via TSADDREG
    ptp_trig_armed: bool,    // target-time comparator armed via TSTRIG
    ptp_status: u32,         // PTP_TSR (bit1 TSTARGT, clear-on-read)
    tx_out: Vec<Vec<u8>>, // host-bound frames (Soc take_ethernet_frames merges these)
    rx_in: Vec<Vec<u8>>,  // host-injected frames awaiting RX descriptors
}

impl Default for S31Emac {
    fn default() -> Self {
        Self::new()
    }
}

impl S31Emac {
    pub fn new() -> Self {
        let mut e = Self { dma: RegRam::new(), mac: RegRam::new(), status: 0, tx_cur: 0, rx_cur: 0, tx_poll: false, rx_poll: false, tx_suspended: false, rx_suspended: false, clock: 0, relay: false, phy_regs: [0; 32], phy_link: true, pause_frames: 0, pause_tx_frames: 0, pause_gen_asserted: false, plt_left: 0, pause_quanta: 0, ts_counter: 0, ts_tx_snapshot: 0, ts_rx_snapshot: 0, pmt_magic_frames: 0, pmt_wakeup_frames: 0, rwk_ptr: 0, rwk_masks: [0; 4], rwk_ctrl: 0, rwk_offsets: 0, rwk_crcs: [0; 4], act_rx: false, lpi_idle: 0, lpi_in: false, lpi_exiting: false, lpi_exit_left: 0, rlpi_idle: 0, rlpi_in: false, rlpi_exiting: false, rlpi_exit_left: 0, ptp_sec: 0, ptp_nsec: 0, ptp_accum: 0, ptp_addend: 0, ptp_trig_armed: false, ptp_status: 0, tx_out: Vec::new(), rx_in: Vec::new() };
        e.phy_seed();
        e.mac.write(MAC_CONFIG, MAC_DUPLEX);
        e.mac.write(MAC_ADDR0HI, 1 << 31); // address_enable0 always set
        // DWC GMAC LPI_TIMERS reset default: lpi_ls_timer[25:16] = 0x3e8 (1000 ms,
        // gmac_reg.h:1135ff) so idle RX does not enter LPI on the very first step.
        e.mac.write(MAC_LPI_TIMERS, 0x03e8_0000);
        e
    }

    pub fn clock_on(&self) -> bool {
        self.clock & 1 != 0
    }

    pub fn clock_read(&self) -> u32 {
        self.clock
    }

    pub fn clock_write(&mut self, value: u32) -> Result<(), Fault> {
        self.clock = value & 1;
        Ok(())
    }

    pub fn irq(&self) -> bool {
        self.clock_on() && Device::irq_sources(self) != 0
    }

    /// Host PHY link seam, mirroring classic's `set_phy_link`: drives BMSR
    /// link/autoneg-complete. The seeded state survives a MAC SW_RST.
    pub fn set_phy_link(&mut self, link: bool) -> bool {
        if link != self.phy_link {
            self.phy_link = link;
            // RGMII/SMII link-status change sets RGSMIIIS (gmac_reg.h:1163-1168);
            // cleared by reading the Reg54 status register at +0xd8 (:2011).
            let ints = self.mac.read(MAC_INTS);
            self.mac.write(MAC_INTS, ints | INTS_RGSMIIIS);
        }
        true
    }

    pub fn phy_link_up(&self) -> bool {
        self.phy_link
    }

    fn phy_seed(&mut self) {
        self.phy_regs = [0; 32];
        self.phy_regs[PHY_BMCR] = BMCR_AUTONEG;
        self.phy_regs[PHY_ID1] = PHY_ID1_VAL;
        self.phy_regs[PHY_ID2] = PHY_ID2_VAL;
        self.phy_regs[PHY_ANAR] = PHY_ANAR_SEED;
        self.phy_regs[PHY_ANLPAR] = PHY_ANLPAR_SEED;
    }

    fn phy_read(&self, reg: usize) -> u16 {
        match reg {
            PHY_BMSR => {
                let mut v = BMSR_CAPS;
                if self.phy_link {
                    v |= BMSR_LINK;
                    if self.phy_regs[PHY_BMCR] & BMCR_AUTONEG != 0 {
                        v |= BMSR_AN_COMPLETE;
                    }
                }
                v
            }
            _ => self.phy_regs[reg],
        }
    }

    fn phy_write(&mut self, reg: usize, val: u16) {
        match reg {
            PHY_BMCR => {
                if val & BMCR_RESET != 0 {
                    self.phy_seed();
                } else {
                    self.phy_regs[PHY_BMCR] = val & !BMCR_RESTART;
                }
            }
            PHY_BMSR | PHY_ID1 | PHY_ID2 | PHY_ANLPAR => {} // status / identity / partner ability: read-only
            _ => self.phy_regs[reg] = val,
        }
    }

    /// One MDIO transfer through GMIIADDR, launched only by a write with the
    /// busy bit0 set (the IDF's final emac_ll_set_busy RMW step, emac_hal.c
    /// emac_hal_set_phy_cmd) and completing synchronously (busy reads 0).
    /// Field-only writes (busy 0: csr-clock division, phy-addr/reg/write-mode
    /// setup) are storage only, as on hardware. miireg is at [10:6]
    /// (emac_mac_struct.h:89); the single PHY answers at any Clause-22 address
    /// (phy-addr field ignored).
    fn mdio_gmii_addr(&mut self, v: u32) {
        if v & 1 == 0 {
            self.mac.write(MAC_GMIIADDR, v);
            return;
        }
        let reg = ((v >> 6) & 0x1f) as usize;
        // miiwrite bit1 set = write (emac_mac_struct.h:87); clear = read.
        if v & GMII_WRITE != 0 {
            let data = self.mac.read(MAC_GMIIDATA) as u16;
            self.phy_write(reg, data);
        } else {
            let data = self.phy_read(reg);
            self.mac.write(MAC_GMIIDATA, data as u32);
        }
        self.mac.write(MAC_GMIIADDR, v & !1);
    }

    /// Latch a MAC-control PAUSE frame's quanta (802.3x clause 31: dst
    /// 01:80:c2:00:00:01, EtherType 0x8808, opcode 0x0001, quanta big-endian).
    /// The latched quanta drives the TX holdoff in `eth_tx` (see there).
    fn note_rx_pause(&mut self, frame: &[u8]) {
        // RFE bit2 (gmac_reg.h:660): with decode disabled the Pause frame is
        // ignored entirely (no latch/count/holdoff — quanta below are decode effects).
        let flow = self.mac.read(MAC_FLOW);
        if flow & FC_RFCE == 0 { return; }
        if frame.len() < 18 || frame[12..14] != [0x88, 0x08] || frame[14..16] != [0, 1] { return; }
        // UP bit3 (:673): a unicast Pause to address0 also decodes when set.
        if frame[..6] != PAUSE_DST && !(flow & FC_UPFD != 0 && frame[..6] == self.own_mac()) { return; }
        let quanta = u16::from_be_bytes([frame[16], frame[17]]);
        self.pause_frames = self.pause_frames.wrapping_add(1);
        self.pause_quanta = quanta;
        self.mac.write(MAC_FLOW, (flow & 0xffff) | ((quanta as u32) << 16));
    }
    /// Queue one generated PAUSE control frame (60B minimum frame, zero pad):
    /// dst multicast, SA = address0 (:1349 EMACADDR0), quanta from PT (:714).
    fn emit_pause(&mut self, quanta: u16) -> bool {
        if self.tx_out.len() >= QUEUE_CAP { return false; }
        let mut f = [0u8; 60];
        f[..6].copy_from_slice(&PAUSE_DST);
        f[6..12].copy_from_slice(&self.own_mac());
        f[12..14].copy_from_slice(&[0x88, 0x08]);
        f[14..16].copy_from_slice(&[0, 1]);
        f[16..18].copy_from_slice(&quanta.to_be_bytes());
        self.tx_out.push(f.to_vec());
        self.pause_tx_frames = self.pause_tx_frames.wrapping_add(1);
        true
    }
    /// PLT retransmit delay for a generated PAUSE of `quanta` slot-times:
    /// PT minus the PLT[5:4]-selected offset (:685-690); 0 when quanta does
    /// not exceed the offset (thresholds must stay below pause time, :680).
    fn plt_delay(flow: u32, quanta: u16) -> u32 {
        let off = PLT_OFFSETS[((flow >> FC_PLT_SHIFT) & 3) as usize];
        (quanta as u32).saturating_sub(off)
    }
    /// Pause generation, evaluated once per eth_step and gated on TFE
    /// (:651: clear, the MAC transmits no Pause frames). FCB_BPA (:640) emits
    /// immediately and self-clears after the frame queues; the FIFO watermark
    /// path emits once on the upward crossing (edge, hysteresis re-arm) and,
    /// with DZPQ clear (:703), once with quanta=0 on the release edge.
    /// While asserted, the PLT countdown (:677) may emit one retransmit.
    /// A full tx_out leaves FCB_BPA/the edges pending for the next step.
    fn pause_gen_step(&mut self) {
        let flow = self.mac.read(MAC_FLOW);
        if flow & FC_TFCE == 0 { self.pause_gen_asserted = false; self.plt_left = 0; return; }
        let occ = self.rx_in.len();
        let quanta = (flow >> 16) as u16;
        if flow & FC_FCBBA != 0 {
            if self.emit_pause(quanta) {
                self.mac.write(MAC_FLOW, flow & !FC_FCBBA);
                self.pause_gen_asserted = occ >= RX_PAUSE_ACTIVATE;
                self.plt_left = if self.pause_gen_asserted { Self::plt_delay(flow, quanta) } else { 0 };
            }
            return;
        }
        if self.pause_gen_asserted {
            if occ < RX_PAUSE_DEACTIVATE {
                if flow & FC_DZPQ != 0 {
                    self.pause_gen_asserted = false; // de-asserted, generation disabled (:703)
                    self.plt_left = 0;
                } else if self.emit_pause(0) {
                    self.pause_gen_asserted = false;
                    self.plt_left = 0;
                } // tx_out full: edge stays pending for the next step
            } else if self.plt_left > 0 {
                self.plt_left -= 1;
                if self.plt_left == 0 && !self.emit_pause(quanta) { self.plt_left = 1; } // retry; one retransmit only
            }
        } else if occ >= RX_PAUSE_ACTIVATE && self.emit_pause(quanta) {
            self.pause_gen_asserted = true;
            self.plt_left = Self::plt_delay(flow, quanta);
        }
    }

    /// Programmed address entry `i` as (addr bytes, mask, source-role):
    /// addr0 always enabled and never SA-role/masked (its HIGH register has
    /// only address0_hi + address_enable0-always-1, gmac_reg.h:1349ff;
    /// emac_mac_struct.h:217-223); addr1-7 live at +0x48+8*(i-1)
    /// (gmac_reg.h:1385,1442,1493,1543,1593,1644,1695) and need address_enable
    /// bit31 (AE_n, e.g. :1419); source_address bit30 (SA_n :1412) selects the
    /// SA role; mask_byte_control bits29:24 (MBC_n :1403) mask wire byte j
    /// at bit24+j (bit29 = HIGH[15:8] = byte5 ... bit24 = LOW[7:0] = byte0,
    /// gmac_reg.h:1395-1402 MBC_1 text, under the emac_ll_set_addr encoding
    /// of the reconstruction below).
    fn addr_entry(&self, i: usize) -> Option<([u8; 6], u32, bool)> {
        let (hi, lo, mask, sa) = if i == 0 {
            (self.mac.read(MAC_ADDR0HI) & 0xffff, self.mac.read(MAC_ADDR0LO), 0, false)
        } else {
            let off = 0x48 + 8 * (i as u32 - 1);
            let hi = self.mac.read(off);
            if hi & (1 << 31) == 0 { return None; }
            (hi & 0xffff, self.mac.read(off + 4), (hi >> 24) & 0x3f, hi & (1 << 30) != 0)
        };
        // IDF emac_ll_set_addr encoding (esp32 emac_ll.h:395-398, esp32p4
        // emac_ll.h:376-379): hi=(a5<<8)|a4, lo=(a3<<24)|(a2<<16)|(a1<<8)|a0,
        // so wire byte j is lo byte j (j<4) / hi byte j-4 (j>=4).
        let addr = [lo as u8, (lo >> 8) as u8, (lo >> 16) as u8, (lo >> 24) as u8, hi as u8, (hi >> 8) as u8];
        Some((addr, mask, sa))
    }
    fn entry_matches(entry: &([u8; 6], u32, bool), addr: &[u8]) -> bool {
        // entry.1 is the MBC field bits29:24 already shifted down, so wire
        // byte j is masked by field bit j (raw bit24+j, MBC_1 text).
        addr.len() >= 6 && (0..6).all(|j| entry.1 & (1 << j) != 0 || entry.0[j] == addr[j])
    }
    /// Perfect DA match against programmed entry `i`: SA-role entries
    /// (source_address bit30, gmac_reg.h:1412) compare SA, not DA, and are skipped.
    fn mac_addr_match(&self, i: usize, dst: &[u8]) -> bool {
        self.addr_entry(i).is_some_and(|e| !e.2 && Self::entry_matches(&e, dst))
    }
    /// Perfect SA match against SA-role entry `i` (1..=7 only; addr0 has no SA role).
    fn sa_addr_match(&self, i: usize, src: &[u8]) -> bool {
        i >= 1 && self.addr_entry(i).is_some_and(|e| e.2 && Self::entry_matches(&e, src))
    }
    fn own_mac(&self) -> [u8; 6] {
        self.addr_entry(0).map(|e| e.0).unwrap_or([0; 6])
    }
    /// Multicast/unicast hash-table match: DWC-generic hash bit (see
    /// `multicast_hash_bit`); the top hash bit selects HIGH/LOW word
    /// (gmac_reg.h:506,519).
    fn hash_match(&self, dst: &[u8]) -> bool {
        let bit = multicast_hash_bit(dst);
        let word = if bit >= 32 { self.mac.read(MAC_HASH_HIGH) } else { self.mac.read(MAC_HASH_LOW) };
        word & (1 << (bit & 31)) != 0
    }
    /// DA match result before DAIF inversion: perfect match over entries
    /// 0..DA_ENTRIES, combined with the hash result under the HUC/HMC hash
    /// enable (`hash_en`) per HPF (gmac_reg.h:453: HPF set = perfect OR hash;
    /// HPF clear with hash enabled = hash only).
    fn da_matched(&self, dst: &[u8], hash_en: u32, ff: u32) -> bool {
        let perfect = (0..DA_ENTRIES).any(|i| self.mac_addr_match(i, dst));
        if ff & hash_en == 0 { return perfect; }
        let hash = self.hash_match(dst);
        if ff & FF_HPF != 0 { perfect || hash } else { hash }
    }
    /// RX address-filter decision for `push_rx` (see module doc):
    /// promiscuous / receive-all pass all (checked first, so they also bypass
    /// the SA stage: gmac_reg.h:339-342,490-492); broadcast passes unless DBF
    /// (:393); multicast passes under PM (:384), or for control frames
    /// (EtherType 8808, PCF :417 forwarding unmodelled — keeps PAUSE
    /// decode/queue behaviour), or on a perfect/hash match (inverse under
    /// DAIF :375, which covers multicast explicitly); unicast needs a
    /// perfect match (or hash under HUC :355), inverse under DAIF. Then the
    /// SA stage: SAF clear (:442) forwards regardless; SAF set requires an
    /// SA-role match, inverse when SAIF (:428) is set.
    fn rx_accept(&self, frame: &[u8]) -> bool {
        if frame.len() < 6 { return false; }
        let ff = self.mac.read(MAC_FF);
        if ff & (FF_PMODE | FF_RECEIVE_ALL) != 0 { return true; }
        let dst = &frame[..6];
        let da_ok = if dst == [0xff; 6] {
            ff & FF_DBF == 0
        } else if dst[0] & 1 != 0 {
            if ff & FF_PAM != 0 || (frame.len() >= 14 && frame[12..14] == [0x88, 0x08]) {
                true
            } else {
                let matched = self.da_matched(dst, FF_HMC, ff);
                if ff & FF_DAIF != 0 { !matched } else { matched }
            }
        } else {
            let matched = self.da_matched(dst, FF_HUC, ff);
            if ff & FF_DAIF != 0 { !matched } else { matched }
        };
        if !da_ok { return false; }
        if ff & FF_SAFE == 0 { return true; }
        if frame.len() < 12 { return false; }
        let matched = (1..DA_ENTRIES).any(|i| self.sa_addr_match(i, &frame[6..12]));
        if ff & FF_SAIF != 0 { !matched } else { matched }
    }

    /// PMT magic-frame wake latch: dst == addr0 and an FFx6 + 16x-addr0 pattern
    /// anywhere after the destination field, gated on pmt_csr.mgkpkten
    /// (gmac_reg.h:955). Sets mgkprcvd (:973) + PMTIS via `latch_pmt`.
    fn note_rx_magic(&mut self, frame: &[u8]) {
        if self.mac.read(MAC_PMT_CSR) & PMT_MGKPKTEN == 0 { return; }
        let mac = self.own_mac();
        if frame.len() < 6 + 102 || frame[..6] != mac { return; }
        for i in 6..=frame.len() - 102 {
            if frame[i] == 0xff
                && frame[i..i + 6] == [0xff; 6]
                && (0..16).all(|r| frame[i + 6 + r * 6..i + 12 + r * 6] == mac)
            {
                self.pmt_magic_frames = self.pmt_magic_frames.wrapping_add(1);
                self.latch_pmt(PMT_MGKPRCVD);
                return;
            }
        }
    }
    /// Shared PMT wake latch: rcvd bit in PMT CSR + INTSTATUS.PMTIS
    /// (gmac_reg.h:1203). PWRDWN self-clears on the wake event (:939-941).
    /// The DMA GPI mirror (bit28) is composed in `status_read`, gated by
    /// INTMASK.PMTIM (bit3, :1320; emac_ll.h:452-465 enable/disable helpers).
    fn latch_pmt(&mut self, rcvd_bit: u32) {
        let csr = self.mac.read(MAC_PMT_CSR);
        self.mac.write(MAC_PMT_CSR, (csr | rcvd_bit) & !PMT_PWRDN);
        let ints = self.mac.read(MAC_INTS);
        self.mac.write(MAC_INTS, ints | INTS_PMTIS);
    }
    /// Remote wake-up detect, gated on rwkpkten (gmac_reg.h:964): glblucast
    /// addr0 unicast (:992), or an enabled RWUFFR filter whose masked-byte
    /// CRC16 matches its programmed CRC (address-type lane honoured,
    /// emac_mac_struct.h:140). An empty mask CRCs to 0 and matches any frame
    /// of the lane's type.
    fn note_rx_wakeup(&mut self, frame: &[u8]) {
        if frame.len() < 6 { return; }
        let csr = self.mac.read(MAC_PMT_CSR);
        if csr & PMT_RWKPKTEN == 0 { return; }
        let multicast = frame[0] & 1 != 0;
        let filtered = (0..4u32).any(|f| {
            let lane = f * 8;
            if self.rwk_ctrl & (1 << lane) == 0 { return false; } // enable bit (emac_mac_struct.h:140, ptr4)
            if (self.rwk_ctrl & (1 << (lane + 3)) != 0) != multicast { return false; }
            let off = ((self.rwk_offsets >> lane) & 0xff) as usize;
            let mut crc = 0u16;
            for j in 0..31u32 {
                if self.rwk_masks[f as usize] & (1 << j) == 0 { continue; }
                let Some(&b) = frame.get(off + j as usize) else { return false; }; // bounds-checked
                crc = wakeup_crc16_step(crc, b);
            }
            crc == self.rwk_crcs[f as usize]
        });
        let glb = csr & PMT_GLBLUCAST != 0 && !multicast && frame[..6] == self.own_mac();
        if glb || filtered {
            self.pmt_wakeup_frames = self.pmt_wakeup_frames.wrapping_add(1);
            self.latch_pmt(PMT_RWKPRCVD);
        }
    }
    /// RWUFFR window read at the current RWKPTR (gmac_reg.h:1005).
    fn rwk_read(&self) -> u32 {
        match self.rwk_ptr {
            0..=3 => self.rwk_masks[self.rwk_ptr as usize],
            4 => self.rwk_ctrl,
            5 => self.rwk_offsets,
            6 => (self.rwk_crcs[0] as u32) | ((self.rwk_crcs[1] as u32) << 16),
            _ => (self.rwk_crcs[2] as u32) | ((self.rwk_crcs[3] as u32) << 16),
        }
    }
    /// RWUFFR write into the current window slot, then RWKPTR++ (saturates
    /// at 7, gmac_reg.h:1002). Mask MSB must be zero (emac_mac_struct.h:140):
    /// bit31 is dropped on store. Eight sequential writes at +0x28 load all
    /// eight window registers (gmac_reg.h:920-922).
    fn rwk_write(&mut self, v: u32) {
        match self.rwk_ptr {
            0..=3 => self.rwk_masks[self.rwk_ptr as usize] = v & 0x7fff_ffff,
            4 => self.rwk_ctrl = v,
            5 => self.rwk_offsets = v,
            6 => { self.rwk_crcs[0] = v as u16; self.rwk_crcs[1] = (v >> 16) as u16; }
            _ => { self.rwk_crcs[2] = v as u16; self.rwk_crcs[3] = (v >> 16) as u16; }
        }
        self.rwk_ptr = (self.rwk_ptr + 1).min(7);
    }
    /// Once both rcvd bits are 0 (clear-on-read or guest write), PMTIS drains
    /// (gmac_reg.h:1199-1200); the DMA GPI mirror then falls in `status_read`.
    fn pmt_sync(&mut self) {
        if self.mac.read(MAC_PMT_CSR) & PMT_RCVD_MASK == 0 {
            let ints = self.mac.read(MAC_INTS);
            self.mac.write(MAC_INTS, ints & !INTS_PMTIS);
        }
    }
    /// Unmasked MAC-level interrupt pending (INTSTATUS & !INTMASK, sourced bits).
    fn mac_irq_active(&self) -> bool {
        self.mac.read(MAC_INTS) & !self.mac.read(MAC_INTMASK) & MAC_IRQ_MASK != 0
    }

    /// Register reset (DMABUSMODE.SW_RST). Host queues and the relay selection belong
    /// to the host side, as on classic, so they stay.
    pub fn reset(&mut self) {
        let (tx, rx, relay, clock, link) = (std::mem::take(&mut self.tx_out), std::mem::take(&mut self.rx_in), self.relay, self.clock, self.phy_link);
        *self = Self::new();
        self.tx_out = tx;
        self.rx_in = rx;
        self.relay = relay;
        self.clock = clock;
        self.phy_link = link;
    }

    fn opmode(&self) -> u32 {
        self.dma.read(DMA_OPMODE)
    }

    pub fn active(&self) -> bool {
        self.opmode() & (OP_RX_START | OP_TX_START) != 0
    }

    fn rx_armed(&self) -> bool {
        self.clock_on() && self.opmode() & OP_RX_START != 0 && self.mac.read(MAC_CONFIG) & MAC_RX != 0
    }

    fn tx_armed(&self) -> bool {
        self.clock_on() && self.opmode() & OP_TX_START != 0 && self.mac.read(MAC_CONFIG) & MAC_TX != 0
    }

    /// Soc::receive_ethernet_frame seam: queue for RX descriptors when the GMAC RX
    /// runs. Frames outside 14..=1518 bytes or beyond the queue depth are refused.
    pub fn push_rx(&mut self, frame: &[u8]) -> bool {
        if !(14..=1518).contains(&frame.len()) || self.rx_in.len() >= QUEUE_CAP || !self.rx_armed() {
            return false;
        }
        // Order: PMT magic/wakeup notes first (they must see pwrdwn-dropped
        // frames, gmac_reg.h:938), then pwrdwn drop, pause decode, DA filter,
        // queue. pwrdwn is captured before the notes because a latched wake
        // self-clears it (:939); the wake frame is consumed here (true)
        // without queueing, classic-style.
        let (mgk0, rwk0) = (self.pmt_magic_frames, self.pmt_wakeup_frames);
        let pwrdwn_before = self.mac.read(MAC_PMT_CSR) & PMT_PWRDN != 0;
        self.note_rx_magic(frame);
        self.note_rx_wakeup(frame);
        if pwrdwn_before {
            return self.pmt_magic_frames != mgk0 || self.pmt_wakeup_frames != rwk0;
        }
        // Pause decode runs before the DA filter (as on classic): a latched
        // quanta takes effect even if the frame itself is then filtered out.
        self.note_rx_pause(frame);
        if !self.rx_accept(frame) {
            return false;
        }
        self.rx_in.push(frame.to_vec());
        true
    }

    pub fn rx_armed_pub(&self) -> bool {
        self.rx_armed()
    }

    /// Soc::take_ethernet_frames seam: only in relay mode, like classic's EMAC queue.
    pub fn take_tx(&mut self) -> Vec<Vec<u8>> {
        if self.relay { std::mem::take(&mut self.tx_out) } else { Vec::new() }
    }

    fn raise(&mut self, bits: u32) {
        self.status |= bits & ST_EVENTS;
    }

    fn lpi_set(&mut self, set: u32, clear: u32) {
        let v = self.mac.read(MAC_LPI_CSR);
        self.mac.write(MAC_LPI_CSR, (v | set) & !clear);
    }

    fn lpi_raise_int(&mut self) {
        let v = self.mac.read(MAC_INTS);
        self.mac.write(MAC_INTS, v | INTS_LPIIS);
    }

    fn lpi_sync(&mut self) {
        if self.mac.read(MAC_LPI_CSR) & LPI_COR_MASK == 0 {
            let ints = self.mac.read(MAC_INTS);
            self.mac.write(MAC_INTS, ints & !INTS_LPIIS);
        }
    }

    /// LPI TX+RX state machines, once per eth_step after eth_tx/eth_rx.
    fn lpi_step(&mut self, tx_activity: bool) {
        let rx_activity = std::mem::take(&mut self.act_rx);
        let csr = self.mac.read(MAC_LPI_CSR);
        let lpien = csr & LPI_LPIEN != 0;
        let timers = self.mac.read(MAC_LPI_TIMERS);
        let tw = timers & 0xffff;
        let ls = (timers >> 16) & 0x3ff;
        if self.lpi_in {
            if !self.phy_link || !lpien || tx_activity || rx_activity {
                self.lpi_in = false;
                self.lpi_set(0, LPI_TLPIST);
                if tx_activity && lpien && csr & LPI_LPITXA != 0 {
                    self.lpi_set(0, LPI_LPIEN);
                }
                self.lpi_idle = 0;
                if tw == 0 {
                    self.lpi_set(LPI_TLPIEX, 0);
                    self.lpi_raise_int();
                } else {
                    self.lpi_exit_left = tw;
                    self.lpi_exiting = true;
                }
            }
        } else if self.lpi_exiting {
            self.lpi_exit_left = self.lpi_exit_left.saturating_sub(1);
            if self.lpi_exit_left == 0 {
                self.lpi_exiting = false;
                self.lpi_set(LPI_TLPIEX, 0);
                self.lpi_raise_int();
                self.lpi_idle = 0;
            }
        } else if !lpien || !self.phy_link || tx_activity || rx_activity {
            self.lpi_idle = 0;
        } else {
            self.lpi_idle = self.lpi_idle.saturating_add(1);
            if self.lpi_idle >= ls {
                self.lpi_in = true;
                self.lpi_idle = 0;
                self.lpi_set(LPI_TLPIEN | LPI_TLPIST, 0);
                self.lpi_raise_int();
            }
        }
        if self.rlpi_in && csr & LPI_RLPIST == 0 {
            self.rlpi_in = false;
            self.rlpi_idle = 0;
        }
        if self.rlpi_in {
            if !self.phy_link || rx_activity {
                self.rlpi_in = false;
                self.lpi_set(0, LPI_RLPIST);
                self.rlpi_idle = 0;
                if tw == 0 {
                    self.lpi_set(LPI_RLPIEX, 0);
                    self.lpi_raise_int();
                } else {
                    self.rlpi_exit_left = tw;
                    self.rlpi_exiting = true;
                }
            }
        } else if self.rlpi_exiting {
            self.rlpi_exit_left = self.rlpi_exit_left.saturating_sub(1);
            if self.rlpi_exit_left == 0 {
                self.rlpi_exiting = false;
                self.lpi_set(LPI_RLPIEX, 0);
                self.lpi_raise_int();
                self.rlpi_idle = 0;
            }
        } else if !self.phy_link || rx_activity {
            self.rlpi_idle = 0;
        } else {
            self.rlpi_idle = self.rlpi_idle.saturating_add(1);
            if self.rlpi_idle >= ls {
                self.rlpi_in = true;
                self.rlpi_idle = 0;
                self.lpi_set(LPI_RLPIEN | LPI_RLPIST, 0);
                self.lpi_raise_int();
            }
        }
    }

    fn ptp_rollover(&self) -> u32 {
        if self.mac.read(PTP_TS_CTRL) & PTP_CTRL_SSR != 0 { 1_000_000_000 } else { 0x8000_0000 }
    }

    fn ptp_step(&mut self) {
        let ctrl = self.mac.read(PTP_TS_CTRL);
        if ctrl & PTP_EN_TS == 0 { return; }
        let inc = self.mac.read(PTP_SSINC) & 0xff;
        let advance = if ctrl & PTP_CFUPDT != 0 {
            let (sum, carry) = self.ptp_accum.overflowing_add(self.ptp_addend);
            self.ptp_accum = sum;
            carry
        } else {
            true
        };
        if advance && inc != 0 {
            let roll = self.ptp_rollover();
            let ns = self.ptp_nsec.saturating_add(inc);
            if ns >= roll {
                self.ptp_nsec = ns - roll;
                self.ptp_sec = self.ptp_sec.wrapping_add(1);
            } else {
                self.ptp_nsec = ns;
            }
        }
        if self.ptp_trig_armed {
            let tsec = self.mac.read(PTP_TTSR);
            let tnsec = self.mac.read(PTP_TTNSR) & 0x7fff_ffff;
            if self.ptp_sec > tsec || (self.ptp_sec == tsec && self.ptp_nsec >= tnsec) {
                self.ptp_trig_armed = false;
                self.ptp_status |= PTP_TSR_TSTARGT;
                let ints = self.mac.read(MAC_INTS);
                self.mac.write(MAC_INTS, ints | INTS_TSIS);
            }
        }
    }

    fn ptp_write_ctrl(&mut self, v: u32) {
        if v & PTP_TSINIT != 0 {
            self.ptp_sec = self.mac.read(PTP_STSUR);
            self.ptp_nsec = self.mac.read(PTP_STNSUR) & 0x7fff_ffff;
            self.ptp_accum = 0;
        }
        if v & PTP_TSUPDT != 0 {
            let usec = self.mac.read(PTP_STSUR);
            let raw_ns = self.mac.read(PTP_STNSUR);
            let unsec = raw_ns & 0x7fff_ffff;
            let roll = self.ptp_rollover();
            if raw_ns & PTP_ADDSUB != 0 {
                if self.ptp_nsec < unsec {
                    self.ptp_nsec = self.ptp_nsec + roll - unsec.min(roll);
                    self.ptp_sec = self.ptp_sec.wrapping_sub(usec.wrapping_add(1));
                } else {
                    self.ptp_nsec -= unsec;
                    self.ptp_sec = self.ptp_sec.wrapping_sub(usec);
                }
            } else {
                let ns = u64::from(self.ptp_nsec) + u64::from(unsec);
                let carry = ns / u64::from(roll);
                self.ptp_nsec = (ns % u64::from(roll)) as u32;
                self.ptp_sec = self.ptp_sec.wrapping_add(usec).wrapping_add(carry as u32);
            }
        }
        if v & PTP_TSADDREG != 0 {
            self.ptp_addend = self.mac.read(PTP_TSAR);
        }
        if v & PTP_TSTRIG != 0 {
            self.ptp_trig_armed = true;
        }
        self.mac.write(PTP_TS_CTRL, v & !(PTP_TSINIT | PTP_TSUPDT | PTP_TSTRIG | PTP_TSADDREG));
    }

    fn status_read(&self) -> u32 {
        let en = self.dma.read(DMA_INTEN);
        let abn = self.status & en & ABN_MASK != 0;
        let norm = self.status & en & ST_NORM != 0;
        let rx_state: u32 = if self.opmode() & OP_RX_START == 0 { 0 } else if self.rx_suspended { 4 } else { 3 };
        let tx_state: u32 = if self.opmode() & OP_TX_START == 0 { 0 } else if self.tx_suspended { 4 } else { 3 };
        // MAC-level mirrors, RO-composed (gmac_reg.h:3813-3880): GLI26 from
        // RGSMII/PCS status bits0-2, GPI28 from PMTIS, TTI29 from TSIS,
        // GLPII30 from LPIIS — each gated by its INTMASK bit (same position).
        let unmasked = self.mac.read(MAC_INTS) & !self.mac.read(MAC_INTMASK);
        let mut mirrors = 0u32;
        if unmasked & 0x7 != 0 { mirrors |= DMA_GLI; }
        if unmasked & INTS_PMTIS != 0 { mirrors |= DMA_GPI; }
        if unmasked & INTS_TSIS != 0 { mirrors |= DMA_TTI; }
        if unmasked & INTS_LPIIS != 0 { mirrors |= DMA_GLPII; }
        (self.status & !(0x1f << 17)) | (rx_state << 17) | (tx_state << 20) | ((abn as u32) << 15) | ((norm as u32) << 16) | mirrors
    }
}

impl Device for S31Emac {
    /// `off` is from DR_REG_GMAC_BASE: MAC block [0x000,0x1000) (PTP at +0x700 is plain
    /// storage in the same RegRam), DMA channel 0 at [0x1000,0x2000).
    fn read(&mut self, off: u32) -> u32 {
        if off < 0x1000 {
            let v = self.mac.read(off);
            match off {
                MAC_CONFIG => v | MAC_DUPLEX,
                MAC_ADDR0HI => v | (1 << 31),
                MAC_PMT_RWUFFR => self.rwk_read(),
                // mgkprcvd/rwkprcvd clear on read (gmac_reg.h:971,980); draining
                // them clears PMTIS. RWKPTR[28:24] (:1005) is RO, composed here.
                MAC_PMT_CSR => {
                    let stored = v & !PMT_RCVD_MASK & !(0x1f << PMT_RWKPTR_SHIFT) & !PMT_RWKFILTRST;
                    self.mac.write(off, stored);
                    self.pmt_sync();
                    (v & !(0x1f << PMT_RWKPTR_SHIFT) & !PMT_RWKFILTRST) | (self.rwk_ptr << PMT_RWKPTR_SHIFT)
                }
                // tlpi*/rlpi* clear on read (gmac_reg.h:1024ff); PLS composed from phy_link.
                MAC_LPI_CSR => {
                    self.mac.write(off, v & !LPI_COR_MASK);
                    self.lpi_sync();
                    if self.phy_link { v | LPI_PLS } else { v & !LPI_PLS }
                }
                // Reg54 read clears RGSMIIIS (gmac_reg.h:1165-1166); LNKSTS
                // bit3 (:2033) is composed from the PHY link seam.
                MAC_RGMII_STS => {
                    let ints = self.mac.read(MAC_INTS);
                    self.mac.write(MAC_INTS, ints & !INTS_RGSMIIIS);
                    if self.phy_link { v | RGMII_LNKSTS } else { v & !RGMII_LNKSTS }
                }
                PTP_STSR => self.ptp_sec,
                PTP_STNSR => self.ptp_nsec & 0x7fff_ffff,
                PTP_TSR => {
                    let st = self.ptp_status;
                    self.ptp_status = 0;
                    let ints = self.mac.read(MAC_INTS);
                    self.mac.write(MAC_INTS, ints & !INTS_TSIS);
                    st
                }
                _ => v,
            }
        } else {
            let o = off - 0x1000;
            match o {
                DMA_TXPOLL | DMA_RXPOLL => 0, // write-only strobes
                DMA_STATUS => self.status_read(),
                DMA_OPMODE => self.opmode() & !OP_FLUSH_TX,
                DMA_MISSED => {
                    let v = self.dma.read(DMA_MISSED);
                    self.dma.write(DMA_MISSED, v & !0xffff);
                    v
                } // counter clears on read
                DMA_TXCUR => {
                    if self.tx_cur != 0 { self.tx_cur } else { self.dma.read(DMA_TXBASE) }
                }
                DMA_RXCUR => {
                    if self.rx_cur != 0 { self.rx_cur } else { self.dma.read(DMA_RXBASE) }
                }
                _ => self.dma.read(o),
            }
        }
    }

    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        if off < 0x1000 {
            match off {
                MAC_CONFIG => self.mac.write(off, (v & !MAC_DUPLEX) | MAC_DUPLEX),
                MAC_ADDR0HI => self.mac.write(off, (v & 0xffff) | (1 << 31)),
                MAC_GMIIADDR => self.mdio_gmii_addr(v), // busy bit0 completes synchronously
                MAC_PMT_RWUFFR => self.rwk_write(v),
                MAC_PMT_CSR => {
                    // rwkfiltrst (gmac_reg.h:1014) self-clears and resets RWKPTR
                    // to 0; RWKPTR writes ignored (RO :996).
                    if v & PMT_RWKFILTRST != 0 { self.rwk_ptr = 0; }
                    self.mac.write(off, v & !PMT_RWKFILTRST & !(0x1f << PMT_RWKPTR_SHIFT));
                    self.pmt_sync();
                }
                MAC_INTS => {} // RO status (gmac_reg.h:1162ff): hardware-latched only
                PTP_TS_CTRL => self.ptp_write_ctrl(v),
                PTP_STSR | PTP_STNSR | PTP_TSR => {} // RO time/status
                _ => self.mac.write(off, v),
            }
        } else {
            let o = off - 0x1000;
            match o {
                DMA_BUSMODE => {
                    if v & BUS_SW_RST != 0 { self.reset(); } else { self.dma.write(o, v & !BUS_SW_RST); }
                }
                DMA_TXPOLL => self.tx_poll = true,
                DMA_RXPOLL => self.rx_poll = true,
                DMA_RXBASE => {
                    let a = v & !3;
                    self.dma.write(o, a);
                    self.rx_cur = a;
                }
                DMA_TXBASE => {
                    let a = v & !3;
                    self.dma.write(o, a);
                    self.tx_cur = a;
                }
                DMA_STATUS => self.status &= !v & ST_EVENTS, // W1C interrupt bits
                DMA_OPMODE => {
                    let old = self.opmode();
                    self.dma.write(o, v & !OP_FLUSH_TX);
                    if old & OP_TX_START == 0 && v & OP_TX_START != 0 {
                        self.tx_cur = self.dma.read(DMA_TXBASE);
                        self.tx_suspended = false;
                    }
                    if old & OP_RX_START == 0 && v & OP_RX_START != 0 {
                        self.rx_cur = self.dma.read(DMA_RXBASE);
                        self.rx_suspended = false;
                    }
                }
                DMA_MISSED | DMA_TXCUR | DMA_RXCUR => {} // counters / DMA-owned pointers
                _ => self.dma.write(o, v),
            }
        }
        WriteEffect::NONE
    }

    fn irq_sources(&self) -> u64 {
        // Classic DMA summary path, plus the MAC-level path: unmasked
        // INTSTATUS bits raise source 98 directly (no DMA inten bit exists
        // for them, emac_dma_struct.h:115; mirrors state sbd_intr_o high,
        // gmac_reg.h:3824-3825). The IDF ISR reads the DMA GLI/TTI bits with
        // no inten gating (esp_eth_mac_esp.c:767,790).
        (self.status & self.dma.read(DMA_INTEN) & ST_EVENTS != 0 || self.mac_irq_active()) as u64
    }
}

/// Host PHY link seam at the bus level, mirroring classic's `SocBus::set_phy_link`.
impl crate::soc::SocBus {
    pub fn set_phy_link(&mut self, up: bool) -> bool {
        self.inner.emac.set_phy_link(up)
    }
}

/// One wakeup-filter CRC16 step: poly x16+x15+x2+1 in LSB-first reflected
/// form (0xA001, init 0 — CRC-16/ARC; bit ordering is a documented model
/// choice, the headers name the polynomial only — as on classic).
fn wakeup_crc16_step(crc: u16, b: u8) -> u16 {
    let mut c = crc ^ b as u16;
    for _ in 0..8 { c = if c & 1 != 0 { (c >> 1) ^ 0xA001 } else { c >> 1 }; }
    c
}

/// DWC GMAC multicast hash bit (0..64) for a 6-byte DA:
/// bitrev32(~crc32_le(~0, DA)) >> 26 (Linux dwmac1000_core.c:173-180,
/// 64-entry table); crc32_le is the reflected CRC32 (poly 0xEDB88320) in
/// Linux seed semantics; its complement is the standard Ethernet CRC32.
/// Named model choice for S31: the hash table registers are sourced in
/// gmac_reg.h:506,519 but the IDF headers do not publish the bit algorithm;
/// the DWC-generic Linux formula is the same one classic models.
fn multicast_hash_bit(dst: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in dst {
        crc ^= b as u32;
        for _ in 0..8 { crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 }; }
    }
    (!crc).reverse_bits() >> 26
}

/// Bounded IPv4 location inside an Ethernet frame (VLAN-tagged or not).
struct IpInfo { ip: usize, ihl: usize, proto: u8, seg_off: usize, seg_len: usize }

fn parse_ipv4(frame: &[u8]) -> Option<IpInfo> {
    let mut ip = 14usize;
    if frame.len() < 18 { return None; }
    if frame[12..14] == [0x81, 0x00] { ip = 18; } // VLAN TPID: inner EtherType at 16, IP at 18
    if frame.len() < ip + 20 || frame[ip] >> 4 != 4 { return None; }
    let ihl = (frame[ip] & 0x0f) as usize * 4;
    if ihl < 20 || ip + ihl > frame.len() { return None; }
    let total = u16::from_be_bytes([frame[ip + 2], frame[ip + 3]]) as usize;
    let avail = frame.len() - ip - ihl;
    // Trust total-length only when it fits the frame; else fall back to bytes present.
    let seg_len = if total >= ihl && ihl + avail >= total { total - ihl } else { avail };
    Some(IpInfo { ip, ihl, proto: frame[ip + 9], seg_off: ip + ihl, seg_len })
}

/// One's-complement sum of BE16 words; word at byte offset `zero_at` (if any) counts as 0.
fn cksum_sum(data: &[u8], zero_at: Option<usize>) -> u32 {
    let mut sum = 0u32;
    let mut i = 0usize;
    while i + 1 < data.len() {
        if zero_at != Some(i) { sum += u16::from_be_bytes([data[i], data[i + 1]]) as u32; }
        i += 2;
    }
    if i < data.len() && zero_at != Some(i) { sum += (data[i] as u32) << 8; }
    sum
}
fn cksum_fold(mut sum: u32) -> u16 {
    while sum >> 16 != 0 { sum = (sum & 0xffff) + (sum >> 16); }
    sum as u16
}
fn cksum_pseudo(frame: &[u8], info: &IpInfo) -> u32 {
    let ip = info.ip;
    cksum_sum(&frame[ip + 12..ip + 20], None) + info.proto as u32 + info.seg_len as u32
}
/// TX insert (TDES0 CIC, emac_hal.h:42-44): mode>=1 IPv4 header; mode>=2 TCP/UDP
/// payload, mode 3 including the pseudo-header, mode 2 payload words only.
/// Malformed/non-IPv4 frames pass through unchanged; never panics.
fn cksum_insert(frame: &mut [u8], mode: u32) {
    if mode == 0 { return; }
    let Some(info) = parse_ipv4(frame) else { return };
    let ip = info.ip;
    let hdr = cksum_fold(cksum_sum(&frame[ip..ip + info.ihl], Some(10)));
    frame[ip + 10..ip + 12].copy_from_slice(&(!hdr).to_be_bytes());
    if mode < 2 || (info.proto != 6 && info.proto != 17) { return; }
    let (off, min) = if info.proto == 6 { (16usize, 20usize) } else { (6usize, 8usize) };
    if info.seg_len < min { return; }
    let seg = &frame[info.seg_off..info.seg_off + info.seg_len];
    let mut sum = if mode >= 3 { cksum_pseudo(frame, &info) } else { 0 };
    sum += cksum_sum(seg, Some(off));
    let mut ck = !cksum_fold(sum);
    if info.proto == 17 && ck == 0 { ck = 0xffff; } // RFC768: zero on wire means "no checksum"
    let at = info.seg_off + off;
    frame[at..at + 2].copy_from_slice(&ck.to_be_bytes());
}
struct RxCksum { ipv4: bool, head_err: bool, payload_err: bool, bypass: bool }
/// RX verify (gmacconfig.ipc): header sum + TCP/UDP pseudo-header payload sum
/// must each fold to 0xffff. UDP checksum 0 = bypass; non-IP/other bypass.
fn cksum_verify(frame: &[u8]) -> RxCksum {
    let Some(info) = parse_ipv4(frame) else { return RxCksum { ipv4: false, head_err: false, payload_err: false, bypass: true } };
    let ip = info.ip;
    let head_err = cksum_fold(cksum_sum(&frame[ip..ip + info.ihl], None)) != 0xffff;
    let mut payload_err = false;
    let mut bypass = true;
    if info.proto == 6 || info.proto == 17 {
        let (off, min) = if info.proto == 6 { (16usize, 20usize) } else { (6usize, 8usize) };
        if info.seg_len >= min {
            let at = info.seg_off + off;
            if info.proto == 17 && frame[at..at + 2] == [0, 0] {
                // UDP "no checksum": bypass, already set
            } else {
                bypass = false;
                let seg = &frame[info.seg_off..info.seg_off + info.seg_len];
                payload_err = cksum_fold(cksum_pseudo(frame, &info) + cksum_sum(seg, None)) != 0xffff;
            }
        }
    }
    RxCksum { ipv4: true, head_err, payload_err, bypass }
}

impl S31Bus {
    /// GMAC DMA descriptor walks, bounded, against the bus memory view. Called from
    /// `SocBus::tick` only while the EMAC clock gate is on and a DMA direction runs;
    /// a faulting descriptor or buffer stops the walk with nothing delivered for the
    /// incomplete frame (own bits kept), as on classic.
    pub(crate) fn eth_step(&mut self) {
        if !self.emac.clock_on() || !self.emac.active() {
            return;
        }
        let tx_before = self.emac.tx_out.len();
        self.emac.ts_counter = self.emac.ts_counter.wrapping_add(1);
        self.emac.ptp_step();
        self.emac.pause_gen_step();
        self.eth_tx();
        self.eth_rx();
        let tx_activity = self.emac.tx_out.len() != tx_before;
        self.emac.lpi_step(tx_activity);
    }

    fn eth_word(&mut self, addr: u32) -> Option<u32> {
        let mut b = [0u8; 4];
        self.eth_dma_read(addr, &mut b).ok()?;
        Some(u32::from_le_bytes(b))
    }

    fn eth_put_word(&mut self, addr: u32, w: u32) -> bool {
        self.eth_dma_write(addr, &w.to_le_bytes()).is_ok()
    }

    fn eth_tx(&mut self) {
        if !self.emac.tx_armed() {
            self.emac.tx_poll = false;
            return;
        }
        // PAUSE holdoff (RFE semantics, gmac_reg.h:656-658): while quanta
        // remain, consume exactly one unit per eth_step call and return
        // without touching descriptors (own-bits preserved, tx_poll kept).
        // Cadence choice: 1 quanta = 1 eth_step, NOT the hardware 512-bit-time
        // slot (:689) — no MII-rate clock is modelled, so the guest-visible
        // stall length is `quanta` eth_step calls. The remaining quanta is
        // mirrored into FLOWCONTROL[31:16] each step.
        if self.emac.pause_quanta > 0 {
            self.emac.pause_quanta -= 1;
            let flow = self.emac.mac.read(MAC_FLOW);
            let rem = self.emac.pause_quanta as u32;
            self.emac.mac.write(MAC_FLOW, (flow & 0xffff) | (rem << 16));
            return;
        }
        let polled = std::mem::take(&mut self.emac.tx_poll);
        let mut cur = self.emac.tx_cur;
        if cur == 0 {
            cur = self.emac.dma.read(DMA_TXBASE);
        }
        let mut frame: Vec<u8> = Vec::new();
        let mut segs: Vec<(u32, u32)> = Vec::new(); // (desc, tdes0) awaiting own-clear on LS
        let mut steps = 0usize;
        while cur != 0 && steps < MAX_DESCS {
            steps += 1;
            let (Some(t0), Some(t1), Some(buf1), Some(next)) = (self.eth_word(cur), self.eth_word(cur + 4), self.eth_word(cur + 8), self.eth_word(cur + 12)) else { break };
            if t0 & TDES_OWN == 0 {
                break;
            }
            let chained = t0 & TDES_CHAINED != 0;
            // Buffer1 always; buffer2 only in unchained (second-buffer) mode, where
            // `next` holds buffer2's address, not a descriptor pointer.
            let mut ok = true;
            let size1 = (t1 & 0x1fff) as usize;
            let start = frame.len();
            frame.resize(start + size1, 0);
            if frame.len() > MAX_FRAME || self.eth_dma_read(buf1, &mut frame[start..]).is_err() {
                frame.truncate(start);
                ok = false;
            }
            if ok && !chained {
                let size2 = ((t1 >> 16) & 0x1fff) as usize;
                if size2 != 0 {
                    let start = frame.len();
                    frame.resize(start + size2, 0);
                    if frame.len() > MAX_FRAME || self.eth_dma_read(next, &mut frame[start..]).is_err() {
                        frame.truncate(start);
                        ok = false;
                    }
                }
            }
            if !ok {
                break;
            }
            segs.push((cur, t0));
            let last = t0 & TDES_LAST != 0;
            cur = if chained { next } else { cur + DESC_SIZE };
            if last {
                // TX timestamp snapshot (emac_hal.h:40,73,79,102-103): gated on
                // TDES0 bit25 of the first segment AND PTP en_timestamp
                // (gmac_reg.h:2488-2491: clear suspends the generator); latches
                // into the last descriptor's TimeStampLow/High, status bit15 on return.
                let ptp_ctrl = self.emac.mac.read(PTP_TS_CTRL);
                let ts_on = segs.first().is_some_and(|&(_, t)| t & TDES_TX_TS_EN != 0) && ptp_ctrl & PTP_EN_TS != 0;
                if ts_on { self.emac.ts_tx_snapshot = self.emac.ts_counter; }
                let nseg = segs.len();
                for (i, &(desc, tdes0)) in segs.iter().enumerate() {
                    let mut ret = tdes0 & !TDES_OWN;
                    if ts_on && i + 1 == nseg { ret |= TDES_TS_STATUS; }
                    if !self.eth_put_word(desc, ret) {
                        ok = false;
                    }
                }
                if ts_on {
                    if let Some(&(ldesc, _)) = segs.last() {
                        let snap = self.emac.ts_tx_snapshot;
                        self.eth_put_word(ldesc + DESC_TS_LO, snap as u32);
                        self.eth_put_word(ldesc + DESC_TS_HI, (snap >> 32) as u32);
                    }
                }
                if segs.last().is_some_and(|&(_, t)| t & TDES_IOC != 0) {
                    self.emac.raise(ST_TI);
                }
                if !frame.is_empty() && self.emac.tx_out.len() < QUEUE_CAP {
                    // CIC from the first segment's TDES0 (guest sets it there).
                    let cic = (segs[0].1 >> TDES_CIC_SHIFT) & 3;
                    cksum_insert(&mut frame, cic);
                    self.emac.tx_out.push(std::mem::take(&mut frame));
                } else {
                    frame.clear();
                }
                segs.clear();
                self.emac.tx_suspended = false;
                if !ok {
                    break;
                }
            }
            if !last && cur == 0 {
                break;
            }
        }
        // Incomplete frame at ring end: nothing delivered, segment ownership kept.
        self.emac.tx_cur = if segs.is_empty() { cur } else { segs[0].0 };
        if segs.is_empty() && polled && cur != 0 {
            // Poll demand found the next descriptor host-owned: TU + suspended.
            if self.eth_word(self.emac.tx_cur).is_some_and(|t| t & TDES_OWN == 0) {
                self.emac.raise(ST_TU);
                self.emac.tx_suspended = true;
            }
        }
        let c = self.emac.tx_cur;
        self.emac.dma.write(DMA_TXCUR, c);
    }

    fn eth_rx(&mut self) {
        if !self.emac.rx_armed() {
            self.emac.rx_poll = false;
            return;
        }
        let _polled = std::mem::take(&mut self.emac.rx_poll);
        while let Some(frame) = self.emac.rx_in.first().cloned() {
            let total = frame.len() + 4; // + FCS (the driver subtracts 4)
            // Pre-walk: collect (desc, rdes1, buf, next) until capacity covers the frame.
            let start = if self.emac.rx_cur != 0 { self.emac.rx_cur } else { self.emac.dma.read(DMA_RXBASE) };
            let mut descs: Vec<(u32, u32, u32, u32)> = Vec::new();
            let mut cap = 0usize;
            let mut cur = start;
            while cur != 0 && descs.len() < MAX_DESCS {
                let (Some(r0), Some(r1), Some(buf), Some(next)) = (self.eth_word(cur), self.eth_word(cur + 4), self.eth_word(cur + 8), self.eth_word(cur + 12)) else { break };
                if r0 & TDES_OWN == 0 {
                    break;
                }
                let chained = r1 & TDES_CHAINED != 0;
                let mut dcap = (r1 & 0x1fff) as usize;
                if !chained {
                    dcap += ((r1 >> 16) & 0x1fff) as usize;
                }
                descs.push((cur, r1, buf, next));
                cap += dcap;
                if cap >= total {
                    break;
                }
                cur = if chained { next } else { cur + DESC_SIZE };
            }
            if cap < total || descs.is_empty() {
                self.emac.raise(ST_RU);
                self.emac.rx_suspended = true;
                // missed-frame counter (DMA_MISSED low 16 bits), cleared on read.
                let missed = self.emac.dma.read(DMA_MISSED);
                self.emac.dma.write(DMA_MISSED, missed.wrapping_add(1));
                break;
            }
            // Fill frame+FCS across the collected buffers.
            let mut payload = frame.clone();
            payload.extend_from_slice(&esp_soc::wifi::fcs(&frame).to_le_bytes());
            let mut pos = 0usize;
            let mut fill_ok = true;
            for &(_, r1, buf, next) in &descs {
                let chained = r1 & TDES_CHAINED != 0;
                let take1 = (r1 & 0x1fff) as usize;
                let take = take1.min(total - pos);
                if self.eth_dma_write(buf, &payload[pos..pos + take]).is_err() {
                    fill_ok = false;
                    break;
                }
                pos += take;
                if pos < total && !chained {
                    let take2 = (((r1 >> 16) & 0x1fff) as usize).min(total - pos);
                    if self.eth_dma_write(next, &payload[pos..pos + take2]).is_err() {
                        fill_ok = false;
                        break;
                    }
                    pos += take2;
                }
                if pos >= total {
                    break;
                }
            }
            if !fill_ok || pos < total {
                self.emac.raise(ST_RU);
                break;
            }
            // Descriptors actually used: those touched above (pos reached total).
            let mut used = 0usize;
            let mut p = 0usize;
            for &(_, r1, _, _) in &descs {
                let chained = r1 & TDES_CHAINED != 0;
                p += (r1 & 0x1fff) as usize;
                if !chained && p < total {
                    p += ((r1 >> 16) & 0x1fff) as usize;
                }
                used += 1;
                if p >= total {
                    break;
                }
            }
            // RX checksum verify only under gmacconfig.ipc (gmac_reg.h:117);
            // status lands in the last descriptor's ExtendedStatus (+16).
            let offload = self.emac.mac.read(MAC_CONFIG) & MAC_RXIPCOFFLOAD != 0;
            let cks = if offload { cksum_verify(&frame) } else { RxCksum { ipv4: false, head_err: false, payload_err: false, bypass: true } };
            // RX timestamp capture (emac_hal.h:180-181): gated on PTP
            // en_timestamp + en_ts4all (gmac_reg.h:2550-2551 "snapshot enabled
            // for all frames"). RDES0 bit7 is the shared TSAvail/IPChecksumErr
            // bit (:126), so a latch sets it alongside any checksum error.
            let ptp_ctrl = self.emac.mac.read(PTP_TS_CTRL);
            let ts_rx_on = ptp_ctrl & PTP_EN_TS != 0 && ptp_ctrl & PTP_EN_TS4ALL != 0;
            if ts_rx_on { self.emac.ts_rx_snapshot = self.emac.ts_counter; }
            for (i, &(desc, r1, _, _)) in descs[..used].iter().enumerate() {
                let first = i == 0;
                let last = i == used - 1;
                let mut rdes0 = 0u32;
                if first {
                    rdes0 |= RDES_FIRST;
                }
                if last {
                    rdes0 |= RDES_LAST | ((total as u32) << 16);
                    if offload { rdes0 |= RDES_EXT_AVAIL; }
                    if cks.head_err || cks.payload_err { rdes0 |= RDES_IPCKSUM_ERR | RDES_ERRSUM; }
                    if ts_rx_on { rdes0 |= RDES_IPCKSUM_ERR; } // TSAvail share of bit7 (emac_hal.h:126)
                    if r1 & (1 << 31) == 0 {
                        self.emac.raise(ST_RI);
                    } // !DisableInterruptOnComplete
                }
                self.eth_put_word(desc, rdes0); // Own=0 (CPU), status fresh
                if last && offload {
                    let mut ext = 0u32;
                    if cks.head_err { ext |= EXT_IP_HEAD_ERR; }
                    if cks.payload_err { ext |= EXT_IP_PAYLOAD_ERR; }
                    if cks.bypass { ext |= EXT_IP_CKSUM_BYPASS; }
                    if cks.ipv4 { ext |= EXT_IPV4; }
                    self.eth_put_word(desc + DESC_EXT_OFF, ext); // ExtendedStatus (emac_hal.h:155-178)
                }
            }
            if ts_rx_on {
                let snap = self.emac.ts_rx_snapshot;
                let ld = descs[used - 1].0;
                self.eth_put_word(ld + DESC_TS_LO, snap as u32);
                self.eth_put_word(ld + DESC_TS_HI, (snap >> 32) as u32);
            }
            let last_desc = descs[used - 1];
            self.emac.rx_cur = if last_desc.1 & TDES_CHAINED != 0 { last_desc.3 } else { last_desc.0 + DESC_SIZE };
            self.emac.rx_suspended = false;
            self.emac.dma.write(DMA_RXCUR, self.emac.rx_cur);
            self.emac.rx_in.remove(0);
            self.emac.act_rx = true;
            if used == 0 {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::{GMAC, SRAM_BASE};
    use crate::periph::EMAC_CLOCK;
    use emu_core::Bus;

    const MAC: u32 = GMAC;
    const DMA: u32 = GMAC + 0x1000;

    fn eth_setup(b: &mut S31Bus) {
        b.write32(EMAC_CLOCK, 1).unwrap();
        b.write32(MAC + MAC_CONFIG, MAC_DUPLEX | MAC_RX | MAC_TX).unwrap();
        b.write32(DMA + DMA_INTEN, 0x1_0041).unwrap(); // TI|RI|NIS (dmain_en bits 0,6,16)
        b.write32(DMA + DMA_OPMODE, OP_RX_START | OP_TX_START).unwrap();
    }

    fn put_bytes(b: &mut S31Bus, addr: u32, data: &[u8]) {
        b.load(addr, data, data.len()).unwrap();
    }

    fn get_bytes(b: &mut S31Bus, addr: u32, len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        for i in 0..len.div_ceil(4) {
            out.extend_from_slice(&b.read32(addr + 4 * i as u32).unwrap().to_le_bytes());
        }
        out.truncate(len);
        out
    }

    #[test]
    fn reset_readbacks_and_clock_gate() {
        let mut b = S31Bus::new();
        // Unclocked: the HP_SYS_CLKRST gate refuses the GMAC window — the S31 bus
        // reads 0 and drops writes, counting the refusal (`refusal_only`).
        assert_eq!(b.read32(MAC), Ok(0));
        assert!(b.refused.contains_key(&MAC));
        b.write32(MAC + MAC_CONFIG, 0xffff).unwrap(); // dropped while gated
        b.write32(EMAC_CLOCK, 1).unwrap();
        assert_eq!(b.read32(MAC).unwrap(), MAC_DUPLEX, "gated write never landed");
        assert_eq!(b.read32(DMA).unwrap(), 0, "DMABUSMODE resets 0");
        assert_eq!(b.read32(DMA + DMA_STATUS).unwrap(), 0, "DMASTATUS");
        assert_eq!(b.read32(DMA + DMA_TXBASE).unwrap(), 0, "TXBASE");
        assert_eq!(b.read32(MAC).unwrap(), MAC_DUPLEX, "GMACCONFIG duplex default 1");
        assert_eq!(b.read32(MAC + MAC_ADDR0HI).unwrap(), 1 << 31, "ADDR0HI enable always 1");
        // duplex bit is read-only: writing 0 keeps it.
        b.write32(MAC + MAC_CONFIG, 0).unwrap();
        assert_eq!(b.read32(MAC).unwrap(), MAC_DUPLEX);
        // SW_RST (emac_ll_reset) clears config and status.
        b.write32(MAC + MAC_CONFIG, MAC_RX | MAC_TX).unwrap();
        b.write32(DMA + DMA_OPMODE, OP_RX_START).unwrap();
        b.write32(DMA + DMA_BUSMODE, BUS_SW_RST).unwrap();
        assert_eq!(b.read32(MAC).unwrap(), MAC_DUPLEX);
        assert_eq!(b.read32(DMA + DMA_OPMODE).unwrap(), 0);
        assert_eq!(b.read32(DMA + DMA_STATUS).unwrap(), 0);
        // Clock word stores only the routed bit.
        b.write32(EMAC_CLOCK, 0xffff_ffff).unwrap();
        assert_eq!(b.read32(EMAC_CLOCK).unwrap(), 1);
    }

    /// The guest pattern that faulted at GMAC+0x46 in the S31 Ethernet fixture
    /// (MEPC 0x4000f652): IDF v6.1 `emac_ll_get_addr`
    /// (esp_hal_emac/esp32s31/include/hal/emac_ll.h:399-407) extracts the four
    /// bytes of the plain (non-volatile) `emacaddr0low` word
    /// (soc/esp32s31/register/soc/emac_mac_struct.h:223) with four reads, and
    /// GCC narrows the `>>16`/`>>24` extracts to a naturally-aligned LHU at
    /// +0x46 and LBU at +0x47. Those must return the register lanes, not trap.
    #[test]
    fn subword_gmac_loads_return_the_guest_mac_bytes() {
        let mut b = S31Bus::new();
        b.write32(EMAC_CLOCK, 1).unwrap();
        // emac_ll_set_addr encoding (emac_ll.h:392-397): lo = a3<<24|a2<<16|a1<<8|a0,
        // hi = a5<<8|a4 (plus the always-set enable bit31 in the model).
        let mac = [0x02u8, 0x11, 0x22, 0x33, 0x44, 0x55];
        b.write32(MAC + MAC_ADDR0LO, 0x3322_1102).unwrap();
        b.write32(MAC + MAC_ADDR0HI, 0x5544).unwrap();
        // The exact fixture sequence at 0x4000f644..0x4000f672.
        let a0 = b.read32(MAC + MAC_ADDR0LO).unwrap() & 0xff;
        let a1 = (b.read32(MAC + MAC_ADDR0LO).unwrap() >> 8) & 0xff;
        let a2 = b.read16(MAC + MAC_ADDR0LO + 2).unwrap() & 0xff; // LHU +0x46: was Fault::Misaligned
        let a3 = b.read8(MAC + MAC_ADDR0LO + 3).unwrap(); // LBU +0x47
        let a4 = b.read32(MAC + MAC_ADDR0HI).unwrap() & 0xff;
        let a5 = (b.read32(MAC + MAC_ADDR0HI).unwrap() >> 8) & 0xff;
        assert_eq!([a0 as u8, a1 as u8, a2 as u8, a3, a4 as u8, a5 as u8], mac);
        // Naturally-aligned sub-word stores merge into the containing word.
        b.write16(MAC + MAC_ADDR0LO + 2, 0xaabb).unwrap();
        b.write8(MAC + MAC_ADDR0LO, 0xcc).unwrap();
        assert_eq!(b.read32(MAC + MAC_ADDR0LO).unwrap(), 0xaabb_11cc);
        // Truly misaligned accesses still trap (mcause 4/6 on the modelled bus).
        assert_eq!(b.read16(MAC + MAC_ADDR0LO + 3), Err(emu_core::Fault::Misaligned));
        assert_eq!(b.read32(MAC + MAC_ADDR0LO + 2), Err(emu_core::Fault::Misaligned));
        assert_eq!(b.write16(MAC + MAC_ADDR0LO + 1, 0), Err(emu_core::Fault::Misaligned));
        assert_eq!(b.write32(MAC + MAC_ADDR0LO + 2, 0), Err(emu_core::Fault::Misaligned));
    }

    #[test]
    fn tx_descriptor_delivers_exact_frame_and_raises_ti() {
        let mut b = S31Bus::new();
        eth_setup(&mut b);
        let frame: Vec<u8> = (0..60u8).map(|i| i.wrapping_mul(7).wrapping_add(1)).collect();
        let desc = SRAM_BASE + 0x8000;
        let buf = SRAM_BASE + 0x9000;
        put_bytes(&mut b, buf, &frame);
        b.write32(desc, TDES_OWN | TDES_CHAINED | TDES_FIRST | TDES_LAST | TDES_IOC).unwrap();
        b.write32(desc + 4, frame.len() as u32).unwrap();
        b.write32(desc + 8, buf).unwrap();
        b.write32(desc + 12, desc + DESC_SIZE).unwrap();
        b.write32(desc + DESC_SIZE, 0).unwrap(); // next desc host-owned
        b.write32(DMA + DMA_TXBASE, desc).unwrap();
        b.write32(DMA + DMA_TXPOLL, 1).unwrap();
        b.emac.relay = true;
        // Clock gated off: the walk must not move while gated (eth_step no-ops).
        b.write32(EMAC_CLOCK, 0).unwrap();
        b.eth_step();
        assert_ne!(b.read32(desc).unwrap() & TDES_OWN, 0, "own-bit held while gated");
        b.write32(EMAC_CLOCK, 1).unwrap();
        b.eth_step();
        assert_eq!(b.read32(desc).unwrap() & TDES_OWN, 0, "DMA hands descriptor back");
        assert_ne!(b.read32(DMA + DMA_STATUS).unwrap() & ST_TI, 0, "transmit interrupt bit0");
        assert_eq!(Device::irq_sources(&b.emac), 1);
        assert!(b.peripheral_irqs().sources().contains(&(crate::interrupts::EMAC_SOURCE, true)));
        assert_eq!(b.emac.take_tx(), vec![frame]);
        // W1C clears the interrupt.
        b.write32(DMA + DMA_STATUS, ST_TI).unwrap();
        assert_eq!(Device::irq_sources(&b.emac), 0);
    }

    #[test]
    fn rx_injected_frame_fills_descriptor_and_raises_ri() {
        let mut b = S31Bus::new();
        eth_setup(&mut b);
        let desc = SRAM_BASE + 0xa000;
        let buf = SRAM_BASE + 0xb000;
        let mut frame = vec![0xabu8; 42];
        frame[..6].copy_from_slice(&[0xff; 6]); // broadcast passes the DA filter
        frame[6..12].copy_from_slice(&[2, 0, 0, 0, 0, 1]);
        frame[12] = 0x08;
        frame[13] = 0x00;
        b.write32(desc, TDES_OWN).unwrap(); // RDES0 own=DMA
        b.write32(desc + 4, 2048 | TDES_CHAINED).unwrap(); // buf1 size | chained
        b.write32(desc + 8, buf).unwrap();
        b.write32(desc + 12, desc).unwrap(); // ring of one
        b.write32(DMA + DMA_RXBASE, desc).unwrap();
        assert!(b.emac.push_rx(&frame));
        b.eth_step();
        let rdes0 = b.read32(desc).unwrap();
        assert_eq!(rdes0 & TDES_OWN, 0, "descriptor back to CPU");
        assert_ne!(rdes0 & RDES_FIRST, 0);
        assert_ne!(rdes0 & RDES_LAST, 0);
        assert_eq!((rdes0 >> 16) & 0x3fff, (frame.len() + 4) as u32, "FrameLength incl FCS");
        assert_ne!(b.read32(DMA + DMA_STATUS).unwrap() & ST_RI, 0, "recv_int bit6");
        assert_eq!(Device::irq_sources(&b.emac), 1);
        assert_eq!(get_bytes(&mut b, buf, frame.len()), frame);
        let fcs_off = buf + frame.len() as u32;
        let fcs = b.read32(fcs_off & !3).unwrap();
        assert_eq!((fcs >> ((fcs_off & 3) * 8)) & 0xff, esp_soc::wifi::fcs(&frame) & 0xff, "FCS first byte at frame end");
        // SW_RST clears the IRQ again.
        b.write32(DMA + DMA_BUSMODE, BUS_SW_RST).unwrap();
        assert_eq!(Device::irq_sources(&b.emac), 0);
        assert_eq!(b.read32(DMA + DMA_STATUS).unwrap() & ST_RI, 0);
    }

    /// Single-descriptor chained TX ring at fixed SRAM addrs; `extra` ORs into TDES0.
    fn tx_ring(b: &mut S31Bus, frame: &[u8], extra: u32) -> u32 {
        let desc = SRAM_BASE + 0x8000;
        let buf = SRAM_BASE + 0x9000;
        put_bytes(b, buf, frame);
        b.write32(desc, TDES_OWN | TDES_CHAINED | TDES_FIRST | TDES_LAST | TDES_IOC | extra).unwrap();
        b.write32(desc + 4, frame.len() as u32).unwrap();
        b.write32(desc + 8, buf).unwrap();
        b.write32(desc + 12, desc + DESC_SIZE).unwrap();
        b.write32(desc + DESC_SIZE, 0).unwrap(); // next desc host-owned
        b.write32(DMA + DMA_TXBASE, desc).unwrap();
        b.write32(DMA + DMA_TXPOLL, 1).unwrap();
        desc
    }

    fn pause_frame(dst: [u8; 6], quanta: u16) -> Vec<u8> {
        let mut f = vec![0u8; 60];
        f[..6].copy_from_slice(&dst);
        f[6..12].copy_from_slice(&[2, 0, 0, 0, 0, 1]);
        f[12..14].copy_from_slice(&[0x88, 0x08]);
        f[14..16].copy_from_slice(&[0, 1]);
        f[16..18].copy_from_slice(&quanta.to_be_bytes());
        f
    }

    #[test]
    fn pause_holdoff_stalls_tx_then_resumes_own_held() {
        let mut b = S31Bus::new();
        eth_setup(&mut b);
        b.emac.relay = true;
        let frame: Vec<u8> = (0..60u8).map(|i| i.wrapping_mul(7).wrapping_add(1)).collect();
        let desc = tx_ring(&mut b, &frame, 0);
        // TFE+RFE: RX decode needs RFE (gmac_reg.h:660); low half survives the latch.
        b.write32(MAC + MAC_FLOW, FC_TFCE | FC_RFCE).unwrap();
        assert!(b.emac.push_rx(&pause_frame(PAUSE_DST, 2)));
        assert_eq!(b.emac.pause_quanta, 2);
        assert_eq!(b.read32(MAC + MAC_FLOW).unwrap() & 0xffff, FC_TFCE | FC_RFCE, "flow-control low half preserved");
        // One quanta per eth_step: two stalled steps, own-bit held, nothing relayed.
        b.eth_step();
        assert_eq!(b.emac.pause_quanta, 1);
        assert_eq!(b.read32(MAC + MAC_FLOW).unwrap() >> 16, 1, "remaining quanta mirrored");
        assert_ne!(b.read32(desc).unwrap() & TDES_OWN, 0, "own-bit held during pause");
        assert_eq!(b.read32(DMA + DMA_STATUS).unwrap() & ST_TI, 0);
        b.eth_step();
        assert_eq!(b.emac.pause_quanta, 0);
        assert_ne!(b.read32(desc).unwrap() & TDES_OWN, 0, "last quanta step still stalls");
        // Quanta exhausted: TX resumes on the next step.
        b.eth_step();
        assert_eq!(b.read32(desc).unwrap() & TDES_OWN, 0, "resumed after quanta");
        assert_eq!(b.emac.take_tx(), vec![frame]);
    }

    #[test]
    fn rx_pause_frame_latches_quanta_and_counts() {
        let mut b = S31Bus::new();
        eth_setup(&mut b);
        b.write32(MAC + MAC_FLOW, FC_RFCE).unwrap(); // decode enable (gmac_reg.h:660)
        assert!(b.emac.push_rx(&pause_frame(PAUSE_DST, 37)));
        assert_eq!(b.emac.pause_frames, 1);
        assert_eq!(b.emac.pause_quanta, 37);
        assert_eq!(b.read32(MAC + MAC_FLOW).unwrap() >> 16, 37, "quanta latched into PT");
        // A plain data frame and a non-PAUSE control frame do not count.
        let mut data = vec![0xabu8; 60];
        data[..6].copy_from_slice(&[0xff; 6]);
        assert!(b.emac.push_rx(&data));
        let mut other = pause_frame(PAUSE_DST, 37);
        other[14..16].copy_from_slice(&[0, 2]);
        assert!(b.emac.push_rx(&other));
        assert_eq!(b.emac.pause_frames, 1);
        assert_eq!(b.emac.pause_quanta, 37);
    }

    #[test]
    fn pause_rx_ignored_when_rfce_clear_and_upfd_unicast() {
        let mut b = S31Bus::new();
        eth_setup(&mut b);
        b.write32(MAC + MAC_ADDR0HI, 0x0100).unwrap();
        b.write32(MAC + MAC_ADDR0LO, 2).unwrap();
        b.write32(MAC + MAC_FLOW, FC_TFCE).unwrap(); // RFE=0: decode disabled (gmac_reg.h:660)
        assert!(b.emac.push_rx(&pause_frame(PAUSE_DST, 37)));
        assert_eq!(b.emac.pause_frames, 0, "RFE=0: PAUSE ignored (no count)");
        assert_eq!(b.emac.pause_quanta, 0, "RFE=0: no holdoff latched");
        assert_eq!(b.read32(MAC + MAC_FLOW).unwrap() >> 16, 0);
        // RFE set: multicast PAUSE decodes and latches.
        b.write32(MAC + MAC_FLOW, FC_TFCE | FC_RFCE).unwrap();
        assert!(b.emac.push_rx(&pause_frame(PAUSE_DST, 37)));
        assert_eq!(b.emac.pause_frames, 1);
        assert_eq!(b.emac.pause_quanta, 37);
        // Unicast-to-addr0 PAUSE only with UP (gmac_reg.h:673).
        assert!(b.emac.push_rx(&pause_frame([2, 0, 0, 0, 0, 1], 9)));
        assert_eq!(b.emac.pause_frames, 1, "UP=0: unicast PAUSE ignored");
        assert_eq!(b.emac.pause_quanta, 37);
        b.write32(MAC + MAC_FLOW, FC_TFCE | FC_RFCE | FC_UPFD).unwrap();
        assert!(b.emac.push_rx(&pause_frame([2, 0, 0, 0, 0, 1], 9)));
        assert_eq!(b.emac.pause_frames, 2, "UP=1: unicast PAUSE decodes");
        assert_eq!(b.emac.pause_quanta, 9);
    }

    #[test]
    fn pause_generation_rx_fifo_watermark_edge_and_fcbba() {
        let mut b = S31Bus::new();
        eth_setup(&mut b);
        b.emac.relay = true;
        b.write32(MAC + MAC_ADDR0HI, 0x0100).unwrap();
        b.write32(MAC + MAC_ADDR0LO, 2).unwrap(); // addr0 02:00:00:00:00:01 (PAUSE SA)
        // TFE set, pause_time quanta sourced from PT[31:16] (gmac_reg.h:714).
        b.write32(MAC + MAC_FLOW, (0x1234 << 16) | FC_TFCE).unwrap();
        let mut dummy = vec![0xabu8; 60];
        dummy[..6].copy_from_slice(&[0xff; 6]);
        for _ in 0..RX_PAUSE_ACTIVATE - 1 { assert!(b.emac.push_rx(&dummy)); }
        b.eth_step();
        assert_eq!(b.emac.pause_tx_frames, 0, "below activate watermark: no PAUSE");
        assert!(b.emac.push_rx(&dummy)); // occupancy crosses RX_PAUSE_ACTIVATE
        b.eth_step();
        assert_eq!(b.emac.pause_tx_frames, 1, "crossing emits exactly one PAUSE");
        let got = b.emac.take_tx();
        assert_eq!(got.len(), 1);
        let f = &got[0];
        assert_eq!(f.len(), 60);
        assert_eq!(f[..6], PAUSE_DST, "dst 01:80:c2:00:00:01");
        assert_eq!(f[6..12], [2, 0, 0, 0, 0, 1], "SA = address0");
        assert_eq!(f[12..14], [0x88, 0x08]);
        assert_eq!(f[14..16], [0, 1], "PAUSE opcode");
        assert_eq!(f[16..18], 0x1234u16.to_be_bytes(), "quanta = PT");
        b.eth_step();
        assert_eq!(b.emac.pause_tx_frames, 1, "edge-triggered: no repeat above watermark");
        assert!(b.emac.take_tx().is_empty());
        // FCB_BPA (gmac_reg.h:640) initiates one PAUSE and self-clears after TX.
        let flow = b.read32(MAC + MAC_FLOW).unwrap();
        b.write32(MAC + MAC_FLOW, flow | FC_FCBBA).unwrap();
        b.eth_step();
        assert_eq!(b.emac.pause_tx_frames, 2);
        assert_eq!(b.read32(MAC + MAC_FLOW).unwrap() & FC_FCBBA, 0, "FCB_BPA self-clears (gmac_reg.h:631)");
        let got = b.emac.take_tx();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0][16..18], 0x1234u16.to_be_bytes());
        // TFE clear (gmac_reg.h:651): FCB_BPA must not transmit any Pause frame.
        let flow = b.read32(MAC + MAC_FLOW).unwrap();
        b.write32(MAC + MAC_FLOW, (flow & !FC_TFCE) | FC_FCBBA).unwrap();
        b.eth_step();
        assert_eq!(b.emac.pause_tx_frames, 2, "TFE=0 blocks generation");
        assert!(b.emac.take_tx().is_empty());
    }

    #[test]
    fn pause_release_edge_emits_one_zero_quanta_and_tfce_dzpq_suppress() {
        let mut dummy = vec![0xabu8; 60];
        dummy[..6].copy_from_slice(&[0xff; 6]);
        // Watermark bus: assert, drain rx_in below DEACTIVATE, release edge.
        let mut b = S31Bus::new();
        eth_setup(&mut b);
        b.emac.relay = true;
        b.write32(MAC + MAC_FLOW, (10 << 16) | FC_TFCE).unwrap(); // DZPQ clear (gmac_reg.h:703)
        for _ in 0..RX_PAUSE_ACTIVATE { assert!(b.emac.push_rx(&dummy)); }
        b.eth_step();
        assert_eq!(b.emac.pause_tx_frames, 1, "activate edge emits PAUSE");
        assert_eq!(b.emac.plt_left, 6, "PLT=0: PT(10)-4 scheduled (gmac_reg.h:685)");
        let got = b.emac.take_tx();
        assert_eq!(got[0][16..18], 10u16.to_be_bytes());
        // Release: occupancy dropped below DEACTIVATE (free > 2*num/3 side).
        b.emac.rx_in.clear();
        b.eth_step();
        assert_eq!(b.emac.pause_tx_frames, 2, "release edge emits de-assert");
        let got = b.emac.take_tx();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0][..6], PAUSE_DST);
        assert_eq!(got[0][16..18], 0u16.to_be_bytes(), "zero-quanta de-assert (gmac_reg.h:697)");
        b.eth_step();
        assert_eq!(b.emac.pause_tx_frames, 2, "once per release crossing");
        // TFE clear suppresses generation entirely (gmac_reg.h:651).
        let mut b = S31Bus::new();
        eth_setup(&mut b);
        b.emac.relay = true;
        b.write32(MAC + MAC_FLOW, (10 << 16) | FC_TFCE).unwrap();
        for _ in 0..RX_PAUSE_ACTIVATE { assert!(b.emac.push_rx(&dummy)); }
        b.eth_step();
        assert_eq!(b.emac.pause_tx_frames, 1);
        let _ = b.emac.take_tx();
        b.write32(MAC + MAC_FLOW, 10 << 16).unwrap(); // TFE clear
        b.emac.rx_in.clear();
        b.eth_step();
        assert_eq!(b.emac.pause_tx_frames, 1, "TFE=0 suppresses zero-quanta frame");
        assert!(b.emac.take_tx().is_empty());
        // DZPQ set disables automatic zero-quanta generation (gmac_reg.h:703).
        let mut b = S31Bus::new();
        eth_setup(&mut b);
        b.emac.relay = true;
        b.write32(MAC + MAC_FLOW, (10 << 16) | FC_TFCE | FC_DZPQ).unwrap();
        for _ in 0..RX_PAUSE_ACTIVATE { assert!(b.emac.push_rx(&dummy)); }
        b.eth_step();
        assert_eq!(b.emac.pause_tx_frames, 1, "DZPQ does not block asserted PAUSE");
        let _ = b.emac.take_tx();
        b.emac.rx_in.clear();
        b.eth_step();
        assert_eq!(b.emac.pause_tx_frames, 1, "DZPQ=1: no zero-quanta de-assert");
        assert!(b.emac.take_tx().is_empty());
    }

    #[test]
    fn pause_plt_retransmit_after_pt_minus_offset_steps() {
        let mut b = S31Bus::new();
        eth_setup(&mut b);
        b.emac.relay = true;
        b.write32(MAC + MAC_FLOW, (10 << 16) | FC_TFCE).unwrap(); // PLT=2'b00: PT-4 (gmac_reg.h:685)
        let mut dummy = vec![0xabu8; 60];
        dummy[..6].copy_from_slice(&[0xff; 6]);
        for _ in 0..RX_PAUSE_ACTIVATE { assert!(b.emac.push_rx(&dummy)); }
        b.eth_step();
        assert_eq!(b.emac.pause_tx_frames, 1);
        assert_eq!(b.emac.plt_left, 6);
        for _ in 0..5 { b.eth_step(); }
        assert_eq!(b.emac.pause_tx_frames, 1, "no retransmit before PT-4 threshold");
        b.eth_step(); // 6th countdown step reaches the threshold
        assert_eq!(b.emac.pause_tx_frames, 2, "one automatic PLT retransmit (gmac_reg.h:677)");
        let got = b.emac.take_tx();
        assert_eq!(got.len(), 2);
        assert_eq!(got[1][16..18], 10u16.to_be_bytes());
        b.eth_step();
        assert_eq!(b.emac.pause_tx_frames, 2, "one retransmit only (model choice, classic cadence)");
    }

    /// Test-local one's-complement checksum (independent of the production helpers).
    fn t_cksum(data: &[u8]) -> u16 {
        let mut s: u32 = 0;
        let mut i = 0;
        while i + 1 < data.len() { s += u16::from_be_bytes([data[i], data[i + 1]]) as u32; i += 2; }
        if i < data.len() { s += (data[i] as u32) << 8; }
        while s >> 16 != 0 { s = (s & 0xffff) + (s >> 16); }
        !(s as u16)
    }
    /// Ethernet/IPv4/TCP frame with zeroed IP+TCP checksums (payload len 15, odd on purpose).
    fn ipv4_tcp_zeroed() -> Vec<u8> {
        let payload = b"hello-checksum!";
        let mut f = vec![0u8; 14 + 20 + 20 + payload.len()];
        f[..6].copy_from_slice(&[0xff; 6]);
        f[6..12].copy_from_slice(&[2, 0, 0, 0, 0, 1]);
        f[12..14].copy_from_slice(&[0x08, 0x00]);
        let ip = 14;
        f[ip] = 0x45;
        f[ip + 2..ip + 4].copy_from_slice(&((20 + 20 + payload.len()) as u16).to_be_bytes());
        f[ip + 4..ip + 6].copy_from_slice(&0x1234u16.to_be_bytes());
        f[ip + 8] = 64;
        f[ip + 9] = 6; // TCP
        f[ip + 12..ip + 16].copy_from_slice(&[192, 168, 0, 2]);
        f[ip + 16..ip + 20].copy_from_slice(&[192, 168, 0, 1]);
        let tcp = ip + 20;
        f[tcp..tcp + 2].copy_from_slice(&1234u16.to_be_bytes());
        f[tcp + 2..tcp + 4].copy_from_slice(&80u16.to_be_bytes());
        f[tcp + 12] = 0x50;
        f[tcp + 13] = 0x18;
        f[tcp + 14..tcp + 16].copy_from_slice(&8192u16.to_be_bytes());
        f[tcp + 20..].copy_from_slice(payload);
        f
    }
    fn t_expected_tcp(seg_with_zero_ck: &[u8], ip_src_dst: &[u8]) -> u16 {
        let mut p = ip_src_dst.to_vec();
        p.extend_from_slice(&[0, 6]);
        p.extend_from_slice(&(seg_with_zero_ck.len() as u16).to_be_bytes());
        p.extend_from_slice(seg_with_zero_ck);
        t_cksum(&p)
    }
    #[test]
    fn tx_checksum_insert_hdr_payload_pseudo_and_hdr_only() {
        let zeroed = ipv4_tcp_zeroed();
        let exp_ip = t_cksum(&zeroed[14..34]);
        let exp_tcp = t_expected_tcp(&zeroed[34..], &zeroed[26..34]);
        // CIC=3 (emac_hal.h:44): IP header + TCP payload with pseudo-header.
        let mut b = S31Bus::new();
        eth_setup(&mut b);
        b.emac.relay = true;
        let desc = tx_ring(&mut b, &zeroed, 3 << TDES_CIC_SHIFT);
        b.eth_step();
        assert_eq!(b.read32(desc).unwrap() & TDES_OWN, 0);
        let got = b.emac.take_tx();
        let mut want = zeroed.clone();
        want[24..26].copy_from_slice(&exp_ip.to_be_bytes());
        want[50..52].copy_from_slice(&exp_tcp.to_be_bytes());
        assert_eq!(got, vec![want], "CIC=3 inserts independently computed IP+TCP checksums");
        // CIC=1 (emac_hal.h:42): header only; TCP checksum field stays zero.
        let mut b = S31Bus::new();
        eth_setup(&mut b);
        b.emac.relay = true;
        tx_ring(&mut b, &zeroed, 1 << TDES_CIC_SHIFT);
        b.eth_step();
        let got = b.emac.take_tx();
        let mut want = zeroed.clone();
        want[24..26].copy_from_slice(&exp_ip.to_be_bytes());
        assert_eq!(got, vec![want], "CIC=1 inserts header checksum only");
        // CIC=0: untouched.
        let mut b = S31Bus::new();
        eth_setup(&mut b);
        b.emac.relay = true;
        tx_ring(&mut b, &zeroed, 0);
        b.eth_step();
        assert_eq!(b.emac.take_tx(), vec![zeroed]);
    }
    fn rx_ipv4_run(frame: &[u8], offload: bool) -> (u32, u32) {
        let mut b = S31Bus::new();
        eth_setup(&mut b);
        if offload { b.write32(MAC + MAC_CONFIG, MAC_DUPLEX | MAC_RX | MAC_TX | MAC_RXIPCOFFLOAD).unwrap(); }
        let desc = SRAM_BASE + 0xa000;
        let buf = SRAM_BASE + 0xb000;
        b.write32(desc, TDES_OWN).unwrap();
        b.write32(desc + 4, 2048 | TDES_CHAINED).unwrap();
        b.write32(desc + 8, buf).unwrap();
        b.write32(desc + 12, desc).unwrap();
        b.write32(desc + DESC_EXT_OFF, 0).unwrap();
        b.write32(DMA + DMA_RXBASE, desc).unwrap();
        assert!(b.emac.push_rx(frame));
        b.eth_step();
        (b.read32(desc).unwrap(), b.read32(desc + DESC_EXT_OFF).unwrap())
    }
    #[test]
    fn rx_checksum_verify_good_bad_and_off() {
        let zeroed = ipv4_tcp_zeroed();
        let mut good = zeroed.clone();
        good[24..26].copy_from_slice(&t_cksum(&zeroed[14..34]).to_be_bytes());
        good[50..52].copy_from_slice(&t_expected_tcp(&zeroed[34..], &zeroed[26..34]).to_be_bytes());
        let (r0, ext) = rx_ipv4_run(&good, true);
        assert_eq!(r0 & RDES_EXT_AVAIL, RDES_EXT_AVAIL);
        assert_eq!(r0 & (RDES_IPCKSUM_ERR | RDES_ERRSUM), 0, "good checksums: no error bits");
        assert_ne!(ext & EXT_IPV4, 0);
        assert_eq!(ext & (EXT_IP_HEAD_ERR | EXT_IP_PAYLOAD_ERR | EXT_IP_CKSUM_BYPASS), 0, "good: ext clean");
        // Corrupt the IP header checksum field: header error only.
        let mut bad_hdr = good.clone();
        bad_hdr[24] ^= 1;
        let (r0, ext) = rx_ipv4_run(&bad_hdr, true);
        assert_ne!(ext & EXT_IP_HEAD_ERR, 0);
        assert_eq!(ext & EXT_IP_PAYLOAD_ERR, 0);
        assert_ne!(r0 & RDES_ERRSUM, 0);
        assert_ne!(r0 & RDES_IPCKSUM_ERR, 0);
        // Corrupt a payload byte: payload error only.
        let mut bad_pay = good.clone();
        let last = bad_pay.len() - 1;
        bad_pay[last] ^= 0xff;
        let (r0, ext) = rx_ipv4_run(&bad_pay, true);
        assert_eq!(ext & EXT_IP_HEAD_ERR, 0);
        assert_ne!(ext & EXT_IP_PAYLOAD_ERR, 0);
        assert_ne!(r0 & RDES_ERRSUM, 0);
        // Offload off: no verify, no extended status written.
        let (r0, ext) = rx_ipv4_run(&bad_pay, false);
        assert_eq!(r0 & (RDES_EXT_AVAIL | RDES_IPCKSUM_ERR | RDES_ERRSUM), 0);
        assert_eq!(ext, 0);
    }

    #[test]
    fn tx_timestamp_latch_gated_by_tdes25_and_ptp_en_ts() {
        let frame: Vec<u8> = (0..60u8).map(|i| i.wrapping_mul(7).wrapping_add(1)).collect();
        // Both gates on (TDES25 emac_hal.h:40 + PTP en_timestamp gmac_reg.h:2494):
        // status bit15 (:73) on return, counter in TimeStampLow/High (+24/+28).
        let mut b = S31Bus::new();
        eth_setup(&mut b);
        b.emac.relay = true;
        b.write32(MAC + PTP_TS_CTRL, PTP_EN_TS).unwrap();
        let desc = tx_ring(&mut b, &frame, TDES_TX_TS_EN);
        b.eth_step(); // first executed step: counter 0 -> 1
        assert_eq!(b.emac.ts_tx_snapshot, 1);
        assert_ne!(b.read32(desc).unwrap() & TDES_TS_STATUS, 0, "TxTimestampStatus (:73)");
        assert_eq!(b.read32(desc + DESC_TS_LO).unwrap(), 1, "TimeStampLow (:102)");
        assert_eq!(b.read32(desc + DESC_TS_HI).unwrap(), 0, "TimeStampHigh (:103)");
        // TDES25 set, PTP en_timestamp clear: generator suspended (gmac_reg.h:2488).
        let mut b = S31Bus::new();
        eth_setup(&mut b);
        b.emac.relay = true;
        let desc = tx_ring(&mut b, &frame, TDES_TX_TS_EN);
        b.eth_step();
        assert_eq!(b.read32(desc).unwrap() & TDES_TS_STATUS, 0, "en_timestamp=0: no latch");
        assert_eq!(b.read32(desc + DESC_TS_LO).unwrap(), 0);
        // PTP on, TDES25 clear: no latch.
        let mut b = S31Bus::new();
        eth_setup(&mut b);
        b.emac.relay = true;
        b.write32(MAC + PTP_TS_CTRL, PTP_EN_TS).unwrap();
        let desc = tx_ring(&mut b, &frame, 0);
        b.eth_step();
        assert_eq!(b.read32(desc).unwrap() & TDES_TS_STATUS, 0, "TDES25=0: no latch");
    }

    #[test]
    fn rx_timestamp_latch_gated_by_ptp_en_ts_and_ts4all() {
        let mut frame = vec![0xabu8; 42];
        frame[..6].copy_from_slice(&[0xff; 6]); // broadcast passes the DA filter
        frame[12] = 0x08;
        frame[13] = 0x00;
        let rx_run = |ptp_ctrl: u32| {
            let mut b = S31Bus::new();
            eth_setup(&mut b);
            if ptp_ctrl != 0 { b.write32(MAC + PTP_TS_CTRL, ptp_ctrl).unwrap(); }
            let desc = SRAM_BASE + 0xa000;
            let buf = SRAM_BASE + 0xb000;
            b.write32(desc, TDES_OWN).unwrap();
            b.write32(desc + 4, 2048 | TDES_CHAINED).unwrap();
            b.write32(desc + 8, buf).unwrap();
            b.write32(desc + 12, desc).unwrap();
            b.write32(DMA + DMA_RXBASE, desc).unwrap();
            assert!(b.emac.push_rx(&frame));
            b.eth_step();
            (b, desc)
        };
        // en_timestamp + en_ts4all (gmac_reg.h:2550): latch + shared bit7 (emac_hal.h:126).
        let (mut b, desc) = rx_run(PTP_EN_TS | PTP_EN_TS4ALL);
        assert_eq!(b.emac.ts_rx_snapshot, 1);
        assert_eq!(b.read32(desc + DESC_TS_LO).unwrap(), 1, "TimeStampLow (:180)");
        assert_eq!(b.read32(desc + DESC_TS_HI).unwrap(), 0, "TimeStampHigh (:181)");
        assert_ne!(b.read32(desc).unwrap() & RDES_IPCKSUM_ERR, 0, "TSAvail share of shared bit7 (:126)");
        // Either gate clear: no latch, bit7 clear (checksum offload is off here).
        for ctrl in [PTP_EN_TS, PTP_EN_TS4ALL, 0] {
            let (mut b, desc) = rx_run(ctrl);
            assert_eq!(b.emac.ts_rx_snapshot, 0, "ctrl {ctrl:#x}: no latch");
            assert_eq!(b.read32(desc + DESC_TS_LO).unwrap(), 0);
            assert_eq!(b.read32(desc).unwrap() & RDES_IPCKSUM_ERR, 0);
        }
    }

    fn pmt_setup(enable: bool) -> S31Bus {
        let mut b = S31Bus::new();
        eth_setup(&mut b);
        b.write32(MAC + MAC_ADDR0HI, 0x0100).unwrap();
        b.write32(MAC + MAC_ADDR0LO, 2).unwrap(); // addr0 = 02:00:00:00:00:01
        if enable { b.write32(MAC + MAC_PMT_CSR, PMT_PWRDN | PMT_MGKPKTEN).unwrap(); }
        b
    }
    fn magic_frame(dst: [u8; 6], repeats: usize) -> Vec<u8> {
        let mut f = vec![0u8; 14 + 6 + repeats * 6];
        f[..6].copy_from_slice(&dst);
        f[6..12].copy_from_slice(&[2, 0, 0, 0, 9, 9]);
        f[12..14].copy_from_slice(&[0x08, 0x00]);
        f[14..20].copy_from_slice(&[0xff; 6]);
        for r in 0..repeats { f[20 + r * 6..26 + r * 6].copy_from_slice(&dst); }
        f
    }
    #[test]
    fn pmt_magic_frame_latches_then_clear_on_read_drains() {
        let own = [2, 0, 0, 0, 0, 1];
        let mut b = pmt_setup(true);
        assert!(b.emac.push_rx(&magic_frame(own, 16)));
        assert_eq!(b.emac.pmt_magic_frames, 1);
        assert_ne!(b.read32(MAC + MAC_INTS).unwrap() & INTS_PMTIS, 0, "INTSTATUS.PMTIS (gmac_reg.h:1203)");
        assert_ne!(b.read32(DMA + DMA_STATUS).unwrap() & DMA_GPI, 0, "DMA GPI mirror bit28 (gmac_reg.h:3852)");
        assert_eq!(Device::irq_sources(&b.emac), 1, "MAC-level PMT folds into source 98");
        assert!(b.peripheral_irqs().sources().contains(&(crate::interrupts::EMAC_SOURCE, true)));
        // First PMT_CSR read: mgkprcvd set, PWRDWN already self-cleared by the latch (:939).
        let csr = b.read32(MAC + MAC_PMT_CSR).unwrap();
        assert_ne!(csr & PMT_MGKPRCVD, 0, "mgkprcvd wake latch (:973)");
        assert_eq!(csr & PMT_PWRDN, 0, "PWRDWN self-clears on wake (:939)");
        assert_eq!(b.read32(MAC + MAC_PMT_CSR).unwrap() & PMT_MGKPRCVD, 0, "clear-on-read (:971)");
        assert_eq!(b.read32(MAC + MAC_INTS).unwrap() & INTS_PMTIS, 0, "PMTIS drained (:1199)");
        assert_eq!(b.read32(DMA + DMA_STATUS).unwrap() & DMA_GPI, 0, "GPI mirror drained");
        assert_eq!(Device::irq_sources(&b.emac), 0);
        // 15 repeats and a foreign dst do not trigger; nor does disabled mgkpkten.
        // pwrdwn consumes only a latched wake frame: non-wake pushes under
        // pwrdwn drop (false); with mgkpkten disabled (pwrdwn=0) the addr0
        // unicast passes the DA filter and queues (true).
        for (dst, reps, en) in [(own, 15usize, true), ([2, 0, 0, 0, 0, 2], 16, true), (own, 16, false)] {
            let mut b = pmt_setup(en);
            assert_eq!(b.emac.push_rx(&magic_frame(dst, reps)), dst == own && (!en || reps == 16));
            assert_eq!(b.emac.pmt_magic_frames, 0);
            assert_eq!(b.read32(MAC + MAC_PMT_CSR).unwrap() & PMT_MGKPRCVD, 0);
            assert_eq!(b.read32(MAC + MAC_INTS).unwrap() & INTS_PMTIS, 0);
            assert_eq!(b.read32(DMA + DMA_STATUS).unwrap() & DMA_GPI, 0);
        }
    }
    /// Test-local wakeup CRC16 (documented LSB-first poly x16+x15+x2+1, init 0).
    fn t_wakeup_crc(bytes: &[u8]) -> u16 {
        let mut crc = 0u16;
        for &b in bytes {
            crc ^= b as u16;
            for _ in 0..8 { crc = if crc & 1 != 0 { (crc >> 1) ^ 0xA001 } else { crc >> 1 }; }
        }
        crc
    }
    fn wakeup_setup() -> S31Bus {
        let mut b = S31Bus::new();
        eth_setup(&mut b);
        b.write32(MAC + MAC_ADDR0HI, 0x0100).unwrap();
        b.write32(MAC + MAC_ADDR0LO, 2).unwrap(); // addr0 = 02:00:00:00:00:01
        b.write32(MAC + MAC_PMT_CSR, PMT_PWRDN | PMT_RWKPKTEN | PMT_RWKFILTRST).unwrap(); // RWKPTR:=0
        b
    }
    /// Program filter 0 via the RWKPTR window (ptr0..7 successive RWUFFR writes).
    fn program_filter0(b: &mut S31Bus, mask: u32, offset: u32, ctrl: u32, crc: u16) {
        for v in [mask, 0, 0, 0, ctrl, offset, crc as u32, 0] { b.write32(MAC + MAC_PMT_RWUFFR, v).unwrap(); }
    }
    fn wake_frame(dst: [u8; 6], at14: [u8; 4]) -> Vec<u8> {
        let mut f = vec![0u8; 60];
        f[..6].copy_from_slice(&dst);
        f[6..12].copy_from_slice(&[2, 0, 0, 0, 9, 9]);
        f[12..14].copy_from_slice(&[0x08, 0x00]);
        f[14..18].copy_from_slice(&at14);
        f
    }
    #[test]
    fn rwuffr_window_pointer_autoinc_and_bit31_zero() {
        let mut b = wakeup_setup();
        assert_eq!((b.read32(MAC + MAC_PMT_CSR).unwrap() >> PMT_RWKPTR_SHIFT) & 0x1f, 0, "rwkfiltrst reset the window (gmac_reg.h:1014)");
        b.write32(MAC + MAC_PMT_RWUFFR, 0x8000_0007).unwrap(); // ptr0 mask, MSB must be zero (emac_mac_struct.h:140)
        assert_eq!(b.read32(MAC + MAC_PMT_RWUFFR).unwrap(), 0, "window advanced to ptr1 (zero)");
        assert_eq!((b.read32(MAC + MAC_PMT_CSR).unwrap() >> PMT_RWKPTR_SHIFT) & 0x1f, 1, "ptr auto-increments per write (reads do not)");
        b.write32(MAC + MAC_PMT_CSR, PMT_PWRDN | PMT_RWKPKTEN | PMT_RWKFILTRST).unwrap();
        assert_eq!(b.read32(MAC + MAC_PMT_RWUFFR).unwrap(), 7, "ptr0 readback: bit31 dropped on store");
        assert_eq!(b.read32(MAC + MAC_PMT_CSR).unwrap() & PMT_RWKFILTRST, 0, "rwkfiltrst self-clears");
    }
    #[test]
    fn remote_wakeup_crc_filter_mask_addrtype_and_gates() {
        let pat = [0xde, 0xad, 0xbe, 0xef];
        let crc = t_wakeup_crc(&pat[..3]); // mask j0..2 over offset 14
        let uni = [2, 0, 0, 0, 0, 2];
        // Pattern match (unicast lane): latches rwkprcvd + PMTIS + GPI mirror.
        let mut b = wakeup_setup();
        program_filter0(&mut b, 0b111, 14, 1, crc); // lane0: enable=1, addr-type=unicast
        assert_eq!((b.read32(MAC + MAC_PMT_CSR).unwrap() >> PMT_RWKPTR_SHIFT) & 0x1f, 7, "window saturates at ptr7");
        assert!(b.emac.push_rx(&wake_frame(uni, pat)));
        assert_eq!(b.emac.pmt_wakeup_frames, 1);
        assert_ne!(b.read32(MAC + MAC_INTS).unwrap() & INTS_PMTIS, 0, "PMTIS via shared PMT path (gmac_reg.h:1203)");
        assert_ne!(b.read32(DMA + DMA_STATUS).unwrap() & DMA_GPI, 0, "DMA GPI mirror");
        assert_ne!(b.read32(MAC + MAC_PMT_CSR).unwrap() & PMT_RWKPRCVD, 0, "rwkprcvd latch (gmac_reg.h:983)");
        assert_eq!(b.read32(MAC + MAC_PMT_CSR).unwrap() & PMT_RWKPRCVD, 0, "clear-on-read drains it");
        assert_eq!(b.read32(MAC + MAC_INTS).unwrap() & INTS_PMTIS, 0);
        // Mask honored: byte at offset+3 is unmasked (j3 clear) so changing it still matches.
        let mut b = wakeup_setup();
        program_filter0(&mut b, 0b111, 14, 1, crc);
        assert!(b.emac.push_rx(&wake_frame(uni, [0xde, 0xad, 0xbe, 0x00])));
        assert_eq!(b.emac.pmt_wakeup_frames, 1, "unmasked byte variation still matches");
        // Non-match: a masked byte differs -> CRC differs -> no latch.
        let mut b = wakeup_setup();
        program_filter0(&mut b, 0b111, 14, 1, crc);
        assert!(!b.emac.push_rx(&wake_frame(uni, [0xde, 0xae, 0xbe, 0xef])), "pwrdwn drops non-wake frames (gmac_reg.h:938)");
        assert_eq!(b.emac.pmt_wakeup_frames, 0);
        assert_eq!(b.read32(MAC + MAC_PMT_CSR).unwrap() & PMT_RWKPRCVD, 0);
        // Address-type lane: multicast-only filter ignores unicast, accepts multicast.
        let mut b = wakeup_setup();
        program_filter0(&mut b, 0b111, 14, 1 | (1 << 3), crc);
        assert!(!b.emac.push_rx(&wake_frame(uni, pat)), "pwrdwn drop: lane ignores unicast");
        assert_eq!(b.emac.pmt_wakeup_frames, 0, "multicast-only lane ignores unicast (emac_mac_struct.h:140)");
        assert!(b.emac.push_rx(&wake_frame([1, 0, 0, 0, 0, 2], pat)));
        assert_eq!(b.emac.pmt_wakeup_frames, 1, "multicast lane accepts multicast dst");
        // rwkpkten gate (gmac_reg.h:964): filter match without the enable does not latch.
        let mut b = wakeup_setup();
        program_filter0(&mut b, 0b111, 14, 1, crc);
        b.write32(MAC + MAC_PMT_CSR, PMT_PWRDN).unwrap(); // rwkpkten=0
        assert!(!b.emac.push_rx(&wake_frame(uni, pat)), "pwrdwn drop: no wake latch");
        assert_eq!(b.emac.pmt_wakeup_frames, 0, "rwkpkten=0 blocks wakeup events");
        // glblucast (gmac_reg.h:992): any addr0 unicast is a wakeup frame, filters disabled.
        let mut b = wakeup_setup();
        b.write32(MAC + MAC_PMT_CSR, PMT_PWRDN | PMT_RWKPKTEN | PMT_GLBLUCAST).unwrap();
        assert!(b.emac.push_rx(&wake_frame([2, 0, 0, 0, 0, 1], pat)));
        assert_eq!(b.emac.pmt_wakeup_frames, 1, "glblucast addr0 unicast wakes");
        assert_ne!(b.read32(MAC + MAC_PMT_CSR).unwrap() & PMT_RWKPRCVD, 0);
        // After the wake PWRDWN has self-cleared (:939); the foreign unicast is
        // now rejected by the DA filter instead (dst != addr0).
        assert!(!b.emac.push_rx(&wake_frame(uni, pat)), "foreign unicast: no wake, DA-filtered out");
        assert_eq!(b.emac.pmt_wakeup_frames, 1, "foreign unicast is not glblucast for addr0");
    }
    #[test]
    fn mac_level_interrupts_rgmii_link_change_masks_and_ro_status() {
        let mut b = S31Bus::new();
        eth_setup(&mut b);
        assert_eq!(Device::irq_sources(&b.emac), 0);
        // Link seam change latches RGSMIIIS (gmac_reg.h:1163) -> GLI mirror + source 98.
        assert!(b.emac.set_phy_link(false));
        assert_ne!(b.read32(MAC + MAC_INTS).unwrap() & INTS_RGSMIIIS, 0, "RGSMIIIS (:1170)");
        assert_ne!(b.read32(DMA + DMA_STATUS).unwrap() & DMA_GLI, 0, "GLI mirror bit26 (:3827)");
        assert_eq!(Device::irq_sources(&b.emac), 1);
        assert!(b.peripheral_irqs().sources().contains(&(crate::interrupts::EMAC_SOURCE, true)));
        // Reg54 (+0xd8) read clears RGSMIIIS (:1166) and composes LNKSTS=0 (link down).
        let v = b.read32(MAC + MAC_RGMII_STS).unwrap();
        assert_eq!(v & RGMII_LNKSTS, 0, "LNKSTS follows the seam (down)");
        assert_eq!(b.read32(MAC + MAC_INTS).unwrap() & INTS_RGSMIIIS, 0, "Reg54 read clears (:1166)");
        assert_eq!(Device::irq_sources(&b.emac), 0);
        assert!(b.emac.set_phy_link(true));
        assert_eq!(Device::irq_sources(&b.emac), 1, "link-up change latches again");
        let v = b.read32(MAC + MAC_RGMII_STS).unwrap();
        assert_ne!(v & RGMII_LNKSTS, 0, "LNKSTS up");
        assert_eq!(Device::irq_sources(&b.emac), 0);
        // INTMASK.RGSMIIIM (gmac_reg.h:1293) gates GLI + source 98, not the latch.
        assert!(b.emac.set_phy_link(false));
        b.write32(MAC + MAC_INTMASK, INTS_RGSMIIIS).unwrap();
        assert_ne!(b.read32(MAC + MAC_INTS).unwrap() & INTS_RGSMIIIS, 0, "status still latched");
        assert_eq!(b.read32(DMA + DMA_STATUS).unwrap() & DMA_GLI, 0, "masked GLI mirror");
        assert_eq!(Device::irq_sources(&b.emac), 0, "masked: no source 98");
        b.write32(MAC + MAC_INTMASK, 0).unwrap();
        assert_eq!(Device::irq_sources(&b.emac), 1, "unmasked again");
        let _ = b.read32(MAC + MAC_RGMII_STS).unwrap(); // clear RGSMIIIS
        // INTSTATUS is RO: guest writes cannot forge or clear bits (gmac_reg.h:1162ff).
        b.write32(MAC + MAC_INTS, 0xffff).unwrap();
        assert_eq!(b.read32(MAC + MAC_INTS).unwrap() & MAC_IRQ_MASK, 0, "RO: write ignored");
        // INTMASK.PMTIM (gmac_reg.h:1320) gates the PMT mirror/IRQ the same way.
        let own = [2, 0, 0, 0, 0, 1];
        b.write32(MAC + MAC_ADDR0HI, 0x0100).unwrap();
        b.write32(MAC + MAC_ADDR0LO, 2).unwrap();
        b.write32(MAC + MAC_INTMASK, INTS_PMTIS).unwrap();
        b.write32(MAC + MAC_PMT_CSR, PMT_PWRDN | PMT_MGKPKTEN).unwrap();
        assert!(b.emac.push_rx(&magic_frame(own, 16)));
        assert_ne!(b.read32(MAC + MAC_INTS).unwrap() & INTS_PMTIS, 0, "PMTIS latched");
        assert_eq!(b.read32(DMA + DMA_STATUS).unwrap() & DMA_GPI, 0, "PMTIM masks GPI mirror");
        assert_eq!(Device::irq_sources(&b.emac), 0, "PMTIM masks source 98");
        b.write32(MAC + MAC_INTMASK, 0).unwrap();
        assert_eq!(Device::irq_sources(&b.emac), 1, "unmasked PMT raises source 98");
    }

    fn da_setup() -> S31Bus {
        let mut b = S31Bus::new();
        eth_setup(&mut b);
        b.write32(MAC + MAC_ADDR0HI, 0x0100).unwrap();
        b.write32(MAC + MAC_ADDR0LO, 2).unwrap(); // addr0 = 02:00:00:00:00:01, gmacff=0
        b
    }
    fn da_frame(dst: [u8; 6]) -> Vec<u8> {
        let mut f = vec![0xabu8; 60];
        f[..6].copy_from_slice(&dst);
        f[6..12].copy_from_slice(&[2, 0, 0, 0, 0, 1]);
        f[12] = 0x08;
        f[13] = 0x00;
        f
    }
    #[test]
    fn da_filter_addr3_accepted_foreign_unicast_dropped_and_promiscuous() {
        let mut b = da_setup();
        let own = [2, 0, 0, 0, 0, 1];
        let a3 = [2, 0, 0, 0, 0, 3];
        let foreign = [2, 0, 0, 0, 0, 9];
        assert!(b.emac.push_rx(&da_frame(own)), "addr0 unicast accepted");
        assert!(!b.emac.push_rx(&da_frame(a3)), "addr3 not yet programmed: dropped");
        // Program addr3 (hi 0x58, lo 0x5c; gmac_reg.h:1493,1530) with AE bit31 (:1518).
        b.write32(MAC + 0x58, (1 << 31) | 0x0300).unwrap();
        b.write32(MAC + 0x5c, 2).unwrap();
        assert!(b.emac.push_rx(&da_frame(a3)), "addr3 unicast accepted");
        let queued = b.emac.rx_in.len();
        assert!(!b.emac.push_rx(&da_frame(foreign)), "foreign unicast dropped");
        assert_eq!(b.emac.rx_in.len(), queued);
        assert!(b.emac.push_rx(&da_frame([0xff; 6])), "broadcast passes (DBF clear, gmac_reg.h:393)");
        // Mask byte control (MBC_3 bit29, gmac_reg.h:1506): masks the last byte.
        b.write32(MAC + 0x58, (1 << 31) | (1 << 29) | 0x0300).unwrap();
        assert!(b.emac.push_rx(&da_frame([2, 0, 0, 0, 0, 0x77])), "masked last byte still matches addr3");
        // Clearing AE removes the entry (gmac_reg.h:1518).
        b.write32(MAC + 0x58, 0x0300).unwrap();
        assert!(!b.emac.push_rx(&da_frame(a3)), "disabled addr3 no longer matches");
        // SA-role entry (bit30, gmac_reg.h:1514) is not a DA entry.
        b.write32(MAC + 0x58, (1 << 31) | (1 << 30) | 0x0300).unwrap();
        assert!(!b.emac.push_rx(&da_frame(a3)), "SA-role addr3 does not match DA");
        // Promiscuous pmode (gmac_reg.h:344) passes foreign unicast again.
        b.write32(MAC + MAC_FF, FF_PMODE).unwrap();
        assert!(b.emac.push_rx(&da_frame(foreign)), "pmode passes all frames (:344)");
        // Receive-all bit31 (:497) likewise with pmode clear.
        b.write32(MAC + MAC_FF, FF_RECEIVE_ALL).unwrap();
        assert!(b.emac.push_rx(&da_frame(foreign)), "receive_all passes all frames (:497)");
    }
    #[test]
    fn sa_filter_safe_match_foreign_drop_mask_saif_inverse_and_pmode() {
        let mut b = da_setup();
        let frame = |sa: [u8; 6]| {
            let mut f = vec![0xabu8; 60];
            f[..6].copy_from_slice(&[2, 0, 0, 0, 0, 1]); // DA = addr0: DA stage passes
            f[6..12].copy_from_slice(&sa);
            f[12] = 0x08;
            f[13] = 0x00;
            f
        };
        let sa_ok = [2, 0, 0, 0, 0, 7];
        let sa_foreign = [2, 0, 0, 0, 0, 9];
        // SAF=0 (reset/IDF init): SA is not compared, all pass (gmac_reg.h:442).
        assert!(b.emac.push_rx(&frame(sa_foreign)), "SAF=0 forwards foreign SA (:442)");
        // Program SA-role addr1 (hi 0x48, lo 0x4c; gmac_reg.h:1385,1428):
        // AE bit31 (:1419) + SA bit30 (:1412), SA = 02:00:00:00:00:07.
        b.write32(MAC + 0x48, (1 << 31) | (1 << 30) | 0x0700).unwrap();
        b.write32(MAC + 0x4c, 2).unwrap();
        assert!(b.emac.push_rx(&frame(sa_foreign)), "SAF still 0: programmed SA not yet enforced");
        // SAF=1 (:442): match passes, foreign drops.
        b.write32(MAC + MAC_FF, FF_SAFE).unwrap();
        assert!(b.emac.push_rx(&frame(sa_ok)), "SA match passes with SAF=1 (:442)");
        let queued = b.emac.rx_in.len();
        assert!(!b.emac.push_rx(&frame(sa_foreign)), "foreign SA dropped with SAF=1 (:442)");
        assert_eq!(b.emac.rx_in.len(), queued);
        // Mask byte control (MBC_1 bit29, gmac_reg.h:1403): masks the last SA byte.
        b.write32(MAC + 0x48, (1 << 31) | (1 << 30) | (1 << 29) | 0x0700).unwrap();
        assert!(b.emac.push_rx(&frame([2, 0, 0, 0, 0, 0x77])), "masked last SA byte still matches (:1403)");
        assert!(!b.emac.push_rx(&frame([3, 0, 0, 0, 0, 7])), "unmasked SA byte mismatch drops");
        // SAIF=1 (gmac_reg.h:428): inverse — matches marked failing, foreign passes.
        b.write32(MAC + 0x48, (1 << 31) | (1 << 30) | 0x0700).unwrap();
        b.write32(MAC + MAC_FF, FF_SAFE | FF_SAIF).unwrap();
        assert!(!b.emac.push_rx(&frame(sa_ok)), "SAIF=1: SA match marked failing (:428)");
        assert!(b.emac.push_rx(&frame(sa_foreign)), "SAIF=1: foreign SA passes (:428)");
        // SAIF alone (SAF=0) forwards regardless (gmac_reg.h:442).
        b.write32(MAC + MAC_FF, FF_SAIF).unwrap();
        assert!(b.emac.push_rx(&frame(sa_ok)), "SAF=0 forwards even SA matches (:442)");
        // Clearing SA bit makes addr1 a DA entry: no longer an SA register,
        // so with SAF=1 nothing matches SA and frames drop.
        b.write32(MAC + 0x48, (1 << 31) | (1 << 24) | 0x0700).unwrap();
        b.write32(MAC + MAC_FF, FF_SAFE).unwrap();
        assert!(!b.emac.push_rx(&frame(sa_ok)), "DA-role entry is not an SA register (:1412)");
        // pmode passes irrespective of SA (gmac_reg.h:344) even with SAF=1.
        b.write32(MAC + MAC_FF, FF_SAFE | FF_PMODE).unwrap();
        assert!(b.emac.push_rx(&frame(sa_foreign)), "pmode passes foreign SA (:344)");
    }
    /// Test-local multicast hash bit (dwmac1000_core.c:173-180 formula):
    /// bitrev32(~crc32_le(~0, DA)) >> 26 over a reflected CRC32.
    fn t_multicast_hash_bit(dst: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &b in dst {
            crc ^= b as u32;
            for _ in 0..8 { crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 }; }
        }
        (!crc).reverse_bits() >> 26
    }
    #[test]
    fn multicast_hash_filter_pam_perfect_daif_and_broadcast_unchanged() {
        let mdns = [0x01, 0x00, 0x5e, 0x00, 0x00, 0xfb]; // 224.0.0.251
        let v6all = [0x33, 0x33, 0x00, 0x00, 0x00, 0x01]; // ff02::1 link-local all-nodes
        // Anchors computed independently (Python binascii.crc32: mdns
        // 0x7b232103 -> bit 48 = HIGH bit16; v6all 0xa2aa2660 -> bit 1 =
        // LOW bit1), per bitrev32(crc)>>26 (dwmac1000_core.c:173-180).
        assert_eq!(t_multicast_hash_bit(&mdns), 48, "mDNS hash bit: HIGH word bit16");
        assert_eq!(t_multicast_hash_bit(&v6all), 1, "IPv6 all-nodes hash bit: LOW word bit1");
        let mut b = da_setup(); // addr0 = 02:00:00:00:00:01, gmacff=0, hash=0
        let data = |dst: [u8; 6]| da_frame(dst);
        // Default (PM/HMC clear, no perfect match): multicast dropped
        // (no longer permissive — strict classic/S31 filter semantics).
        assert!(!b.emac.push_rx(&data(mdns)), "foreign multicast dropped by default");
        // HMC set (gmac_reg.h:366), table zero: still dropped; setting the
        // sourced bit in the sourced word accepts; clearing drops again.
        b.write32(MAC + MAC_FF, FF_HMC).unwrap();
        assert!(!b.emac.push_rx(&data(mdns)), "HMC on, hash bit clear: dropped (:366)");
        b.write32(MAC + MAC_HASH_HIGH, 1 << 16).unwrap();
        assert_eq!(b.read32(MAC + MAC_HASH_HIGH).unwrap(), 1 << 16, "HASH_HIGH +0x08 storage (gmac_reg.h:506)");
        assert!(b.emac.push_rx(&data(mdns)), "HMC on, HIGH bit16 set: mDNS accepted");
        b.write32(MAC + MAC_HASH_HIGH, 0).unwrap();
        assert!(!b.emac.push_rx(&data(mdns)), "hash bit cleared: dropped again");
        // LOW word carries bits 0..32.
        b.write32(MAC + MAC_HASH_LOW, 1 << 1).unwrap();
        assert_eq!(b.read32(MAC + MAC_HASH_LOW).unwrap(), 1 << 1, "HASH_LOW +0x0c storage (gmac_reg.h:519)");
        assert!(b.emac.push_rx(&data(v6all)), "HMC on, LOW bit1 set: IPv6 all-nodes accepted");
        assert!(!b.emac.push_rx(&data(mdns)), "LOW bit does not accept HIGH-bit address");
        // HPF clear with HMC set = hash only (gmac_reg.h:447-451): a perfect
        // entry alone does not accept while its hash bit is clear.
        b.write32(MAC + 0x50, (1 << 31) | 0xfb00).unwrap(); // addr2 hi (gmac_reg.h:1442)
        b.write32(MAC + 0x54, 0x005e_0001).unwrap(); // addr2 lo (:1479)
        assert!(!b.emac.push_rx(&data(mdns)), "HPF=0,HMC=1: perfect alone does not pass (:453)");
        // HPF set = perfect OR hash (gmac_reg.h:447): perfect now accepts.
        b.write32(MAC + MAC_FF, FF_HMC | FF_HPF).unwrap();
        assert!(b.emac.push_rx(&data(mdns)), "HPF=1: perfect match accepted (:453)");
        // PM (pam, gmac_reg.h:384) passes all multicast with the table cleared.
        b.write32(MAC + MAC_HASH_LOW, 0).unwrap();
        b.write32(MAC + MAC_FF, FF_PAM).unwrap();
        assert!(b.emac.push_rx(&data(mdns)), "PM passes all multicast (:384)");
        // Perfect match with pam/HMC clear (addr2 already programmed above).
        b.write32(MAC + MAC_FF, 0).unwrap();
        assert!(b.emac.push_rx(&data(mdns)), "perfect multicast match accepted");
        // Masking byte0 (MBC_2 bit24, gmac_reg.h:1451) accepts any odd first byte.
        b.write32(MAC + 0x50, (1 << 31) | (1 << 24) | 0xfb00).unwrap();
        assert!(b.emac.push_rx(&data([0x03, 0x00, 0x5e, 0x00, 0x00, 0xfb])), "masked group multicast accepted (:1451)");
        // Disabling addr2 removes the perfect match again.
        b.write32(MAC + 0x50, 0xfb00).unwrap();
        assert!(!b.emac.push_rx(&data(mdns)), "disabled entry: multicast dropped again");
        // DAIF (gmac_reg.h:375) covers multicast: inverse of the hash result.
        b.write32(MAC + MAC_FF, FF_HMC | FF_DAIF).unwrap();
        b.write32(MAC + MAC_HASH_HIGH, 1 << 16).unwrap();
        assert!(!b.emac.push_rx(&data(mdns)), "DAIF=1: hash-matched multicast marked failing (:375)");
        b.write32(MAC + MAC_HASH_HIGH, 0).unwrap();
        assert!(b.emac.push_rx(&data(mdns)), "DAIF=1: hash-unmatched multicast passes (:375)");
        // DAIF unicast pin: inverse perfect match.
        let own = data([2, 0, 0, 0, 0, 1]);
        let foreign_uni = data([2, 0, 0, 0, 0, 9]);
        assert!(!b.emac.push_rx(&own), "DAIF=1: addr0 unicast marked failing (:375)");
        assert!(b.emac.push_rx(&foreign_uni), "DAIF=1: foreign unicast passes (:375)");
        // Broadcast path unchanged: DBF decides even with PM/HMC/table on.
        b.write32(MAC + MAC_FF, FF_PAM | FF_HMC).unwrap();
        b.write32(MAC + MAC_HASH_HIGH, 0xffff_ffff).unwrap();
        b.write32(MAC + MAC_HASH_LOW, 0xffff_ffff).unwrap();
        assert!(b.emac.push_rx(&data([0xff; 6])), "broadcast passes with DBF clear (:393)");
        b.write32(MAC + MAC_FF, FF_PAM | FF_HMC | FF_DBF).unwrap();
        assert!(!b.emac.push_rx(&data([0xff; 6])), "DBF blocks broadcast regardless (:393)");
        // Control frames bypass the DA stage (PAUSE behaviour preserved);
        // the same DA as a data frame is filtered.
        b.write32(MAC + MAC_FF, 0).unwrap();
        b.write32(MAC + MAC_HASH_HIGH, 0).unwrap();
        b.write32(MAC + MAC_HASH_LOW, 0).unwrap();
        let mut ctrl = da_frame(PAUSE_DST);
        ctrl[12..14].copy_from_slice(&[0x88, 0x08]);
        assert!(b.emac.push_rx(&ctrl), "control frame (8808) bypasses DA stage");
        assert!(!b.emac.push_rx(&da_frame(PAUSE_DST)), "same DA as data frame is filtered");
    }

    fn mdio_write(b: &mut S31Bus, reg: u32, data: u16) {
        // IDF emac_esp32_write_phy_reg: data first, then the busy-launched cmd.
        b.write32(MAC + MAC_GMIIDATA, data as u32).unwrap();
        b.write32(MAC + MAC_GMIIADDR, (reg << 6) | GMII_WRITE | 1).unwrap(); // miiwrite=1 + busy
    }

    fn mdio_read(b: &mut S31Bus, reg: u32) -> u32 {
        // emac_esp32_read_phy_reg: miiwrite=0 (read) + busy=1 launch, poll busy.
        b.write32(MAC + MAC_GMIIADDR, (reg << 6) | 1).unwrap();
        assert_eq!(b.read32(MAC + MAC_GMIIADDR).unwrap() & 1, 0, "busy completes synchronously");
        b.read32(MAC + MAC_GMIIDATA).unwrap() & 0xffff
    }

    /// One GMIIADDR bitfield RMW step, exactly as the IDF emac_ll setters
    /// update the register field by field (emac_hal_set_phy_cmd, emac_hal.c;
    /// emac_ll.h esp32p4 :160-183, same ll shapes the S31 model cites).
    fn gmii_rmw(b: &mut S31Bus, mask: u32, val: u32) {
        let v = b.read32(MAC + MAC_GMIIADDR).unwrap();
        b.write32(MAC + MAC_GMIIADDR, (v & !mask) | val).unwrap();
    }

    /// IDF emac_hal_set_phy_cmd field RMWs in driver order (phy addr, reg,
    /// write-mode), then the busy=1 launch store; poll busy clear.
    fn idf_phy_read(b: &mut S31Bus, phy: u32, reg: u32) -> u32 {
        assert_eq!(b.read32(MAC + MAC_GMIIADDR).unwrap() & 1, 0, "MII not busy before cmd");
        gmii_rmw(b, 0x1f << 11, phy << 11);
        gmii_rmw(b, 0x1f << 6, reg << 6);
        gmii_rmw(b, GMII_WRITE, 0);
        gmii_rmw(b, 1, 1);
        assert_eq!(b.read32(MAC + MAC_GMIIADDR).unwrap() & 1, 0, "busy completes synchronously");
        b.read32(MAC + MAC_GMIIDATA).unwrap() & 0xffff
    }

    /// IDF emac_esp32_write_phy_reg: set PHY data first, then the
    /// busy-launched write-mode cmd (esp_eth_mac_esp.c:117-132).
    fn idf_phy_write(b: &mut S31Bus, phy: u32, reg: u32, data: u16) {
        b.write32(MAC + MAC_GMIIDATA, data as u32).unwrap();
        gmii_rmw(b, 0x1f << 11, phy << 11);
        gmii_rmw(b, 0x1f << 6, reg << 6);
        gmii_rmw(b, GMII_WRITE, GMII_WRITE);
        gmii_rmw(b, 1, 1);
        assert_eq!(b.read32(MAC + MAC_GMIIADDR).unwrap() & 1, 0, "busy completes synchronously");
    }

    #[test]
    fn mdio_phy_registers_link_seam_and_bmcr_reset() {
        let mut b = S31Bus::new();
        b.write32(EMAC_CLOCK, 1).unwrap();
        assert_eq!(mdio_read(&mut b, PHY_ID1 as u32), 0x0007, "PHYID1 model choice (LAN8720A)");
        assert_eq!(mdio_read(&mut b, PHY_ID2 as u32), 0xc0f1, "PHYID2 model choice (LAN8720A)");
        mdio_write(&mut b, PHY_ANAR as u32, 0x1234);
        assert_eq!(mdio_read(&mut b, PHY_ANAR as u32), 0x1234);
        mdio_write(&mut b, PHY_ID1 as u32, 0x9999);
        assert_eq!(mdio_read(&mut b, PHY_ID1 as u32), 0x0007, "PHYID ignores writes");
        // BMSR: link + autoneg complete while the seam says up and BMCR autoneg is on.
        let bmsr = mdio_read(&mut b, PHY_BMSR as u32);
        assert_ne!(bmsr & BMSR_LINK as u32, 0);
        assert_ne!(bmsr & BMSR_AN_COMPLETE as u32, 0);
        assert!(b.emac.set_phy_link(false));
        let bmsr = mdio_read(&mut b, PHY_BMSR as u32) as u16;
        assert_eq!(bmsr & BMSR_LINK, 0, "link down through the seam");
        assert!(b.emac.set_phy_link(true));
        // BMCR reset reseeds the PHY (reset bit self-clears).
        mdio_write(&mut b, PHY_BMCR as u32, BMCR_RESET);
        assert_eq!(mdio_read(&mut b, PHY_BMCR as u32) & BMCR_RESET as u32, 0);
        assert_eq!(mdio_read(&mut b, PHY_ANAR as u32), PHY_ANAR_SEED as u32);
    }

    #[test]
    fn socbus_relay_seam_tx_rx_and_phy_link() {
        let mut b = crate::soc::SocBus::new(0, [0; 6]);
        b.inner.write32(EMAC_CLOCK, 1).unwrap();
        b.inner.write32(MAC + MAC_CONFIG, MAC_DUPLEX | MAC_RX | MAC_TX).unwrap();
        b.inner.write32(DMA + DMA_INTEN, 0x1_0041).unwrap();
        b.inner.write32(DMA + DMA_OPMODE, OP_RX_START | OP_TX_START).unwrap();
        assert!(b.set_phy_link(true));
        assert!(b.inner.emac.phy_link_up());
        // TX: one chained descriptor delivers through the trait seam on tick.
        let frame: Vec<u8> = (0..60u8).map(|i| i.wrapping_mul(3).wrapping_add(2)).collect();
        let desc = SRAM_BASE + 0xc000;
        let buf = SRAM_BASE + 0xd000;
        put_bytes(&mut b.inner, buf, &frame);
        b.inner.write32(desc, TDES_OWN | TDES_CHAINED | TDES_FIRST | TDES_LAST | TDES_IOC).unwrap();
        b.inner.write32(desc + 4, frame.len() as u32).unwrap();
        b.inner.write32(desc + 8, buf).unwrap();
        b.inner.write32(desc + 12, desc + DESC_SIZE).unwrap();
        b.inner.write32(desc + DESC_SIZE, 0).unwrap();
        b.inner.write32(DMA + DMA_TXBASE, desc).unwrap();
        b.inner.write32(DMA + DMA_TXPOLL, 1).unwrap();
        // Without relay the frames stay queued in the model.
        Bus::tick(&mut b, 64);
        assert!(esp_soc::SocBus::take_ethernet_frames(&mut b).is_empty());
        esp_soc::SocBus::set_ethernet_relay(&mut b, true).unwrap();
        assert_eq!(esp_soc::SocBus::take_ethernet_frames(&mut b), vec![frame.clone()]);
        // RX: the trait seam queues into the armed RX ring.
        let rdesc = SRAM_BASE + 0xe000;
        let rbuf = SRAM_BASE + 0xe100;
        let mut rframe = vec![0x5au8; 42];
        rframe[..6].copy_from_slice(&[0xff; 6]);
        rframe[12] = 0x08;
        b.inner.write32(rdesc, TDES_OWN).unwrap();
        b.inner.write32(rdesc + 4, 2048 | TDES_CHAINED).unwrap();
        b.inner.write32(rdesc + 8, rbuf).unwrap();
        b.inner.write32(rdesc + 12, rdesc).unwrap();
        b.inner.write32(DMA + DMA_RXBASE, rdesc).unwrap();
        esp_soc::SocBus::receive_ethernet_frame(&mut b, &rframe).unwrap();
        Bus::tick(&mut b, 64);
        let rdes0 = b.inner.read32(rdesc).unwrap();
        assert_eq!((rdes0 >> 16) & 0x3fff, (rframe.len() + 4) as u32);
        assert_eq!(get_bytes(&mut b.inner, rbuf, rframe.len()), rframe);
    }

    /// Full IDF driver init sequence on the S31 GMAC, field-RMW faithful:
    /// clock gate on (HP_SYS_CLKRST EMAC_CTRL0, model header citing IDF v6.1
    /// emac_ll.h:867-871), SW_RST poll (emac_ll_reset), csr-clock field,
    /// init_mac/dma_default storage, set_address, emac_esp_dma_reset rings
    /// (esp_eth_mac_esp_dma.c:63-110), lan87xx PHY init over RMW MDIO
    /// (detect, pwrctl, BMCR reset, OUI/model, ANAR write, autoneg restart,
    /// BMSR link poll + RGSMIIIS link-up event), emac_hal_start, one TX and
    /// one RX frame. GMAC register offsets cite the in-tree model header
    /// (IDF v6.1 rev fff9895c82d744c7237be8847347bdd1b07c6643, gmac_reg.h);
    /// driver/PHY flow cites IDF v5.5.4 esp_eth (shared esp_eth tree).
    /// Regression: field-only GMIIADDR writes must not strobe a transfer.
    #[test]
    fn driver_init_sequence_reset_mdio_link_tx_rx() {
        let mut b = crate::soc::SocBus::new(0, [0; 6]);
        // Bus clock on first: the S31 bus refuses the GMAC window while gated.
        b.inner.write32(EMAC_CLOCK, 1).unwrap();
        // SW_RST (emac_ll_reset) + poll clear on first read.
        b.inner.write32(DMA + DMA_BUSMODE, BUS_SW_RST).unwrap();
        assert_eq!(b.inner.read32(DMA + DMA_BUSMODE).unwrap() & BUS_SW_RST, 0, "sw_rst poll done");
        assert_eq!(b.inner.read32(MAC).unwrap(), MAC_DUPLEX, "MAC reset default");
        // CSR clock division field RMW [5:2]=1: storage only, no launch.
        gmii_rmw(&mut b.inner, 0xf << 2, 1 << 2);
        assert_eq!((b.inner.read32(MAC + MAC_GMIIADDR).unwrap() >> 2) & 0xf, 1, "csrclk div stored");
        assert_eq!(b.inner.read32(MAC + MAC_GMIIADDR).unwrap() & 1, 0);
        // init_mac_default: 100M mii/fespeed, rxown, rxipcoffload(ipc bit10),
        // retry (duplex RO on top); FRAMEFILTER=0 (broadcast pass, filters off).
        let mac_cfg = (1 << 15) | (1 << 14) | (1 << 13) | (1 << 10) | (1 << 9);
        b.inner.write32(MAC + MAC_CONFIG, mac_cfg).unwrap();
        assert_eq!(b.inner.read32(MAC).unwrap(), mac_cfg | MAC_DUPLEX);
        b.inner.write32(MAC + MAC_FF, 0).unwrap();
        // init_dma_default storage: OPMODE TCP-err drop26 + rx store-fwd25 +
        // opt-second-frame2 (flush20 self-clears); BUSMODE mixed26/align25/PBL.
        b.inner.write32(DMA + DMA_OPMODE, (1 << 26) | (1 << 25) | (1 << 2) | OP_FLUSH_TX).unwrap();
        assert_eq!(b.inner.read32(DMA + DMA_OPMODE).unwrap(), (1 << 26) | (1 << 25) | (1 << 2));
        b.inner.write32(DMA + DMA_BUSMODE, (1 << 26) | (1 << 25) | (2 << 8)).unwrap();
        assert_eq!(b.inner.read32(DMA + DMA_BUSMODE).unwrap(), (1 << 26) | (1 << 25) | (2 << 8));
        // set_address 02:00:00:00:00:01.
        b.inner.write32(MAC + MAC_ADDR0HI, 0x0100).unwrap();
        b.inner.write32(MAC + MAC_ADDR0LO, 0x0000_0002).unwrap();
        assert_eq!(b.inner.read32(MAC + MAC_ADDR0HI).unwrap(), (1 << 31) | 0x0100);
        // emac_esp_dma_reset: 2-entry chained circular rings, 32B stride.
        let (tdesc, tbuf) = (SRAM_BASE + 0x8000, SRAM_BASE + 0x9000);
        let (rdesc, rbuf) = (SRAM_BASE + 0xa000, SRAM_BASE + 0xb000);
        let frame: Vec<u8> = (0..60u32).map(|i| (i * 5 + 3) as u8).collect();
        put_bytes(&mut b.inner, tbuf, &frame);
        b.inner.write32(tdesc, TDES_CHAINED | TDES_FIRST | TDES_LAST | TDES_IOC).unwrap();
        b.inner.write32(tdesc + 4, frame.len() as u32).unwrap();
        b.inner.write32(tdesc + 8, tbuf).unwrap();
        b.inner.write32(tdesc + 12, tdesc + DESC_SIZE).unwrap();
        b.inner.write32(tdesc + DESC_SIZE, TDES_CHAINED).unwrap();
        b.inner.write32(tdesc + DESC_SIZE + 12, tdesc).unwrap();
        b.inner.write32(rdesc, TDES_OWN).unwrap();
        b.inner.write32(rdesc + 4, 2048 | TDES_CHAINED).unwrap();
        b.inner.write32(rdesc + 8, rbuf).unwrap();
        b.inner.write32(rdesc + 12, rdesc + DESC_SIZE).unwrap();
        b.inner.write32(rdesc + DESC_SIZE, TDES_OWN).unwrap();
        b.inner.write32(rdesc + DESC_SIZE + 4, 2048 | TDES_CHAINED).unwrap();
        b.inner.write32(rdesc + DESC_SIZE + 8, rbuf + 0x1000).unwrap();
        b.inner.write32(rdesc + DESC_SIZE + 12, rdesc).unwrap();
        b.inner.write32(DMA + DMA_TXBASE, tdesc).unwrap();
        b.inner.write32(DMA + DMA_RXBASE, rdesc).unwrap();
        assert_eq!(b.inner.read32(DMA + DMA_TXBASE).unwrap(), tdesc);
        assert_eq!(b.inner.read32(DMA + DMA_RXBASE).unwrap(), rdesc);
        // PHY init, link seam down; drain the RGSMIIIS the down-transition set
        // by reading the RGMII status register (+0xd8, gmac_reg.h:2011).
        assert!(b.set_phy_link(false));
        let _ = b.inner.read32(MAC + MAC_RGMII_STS).unwrap();
        assert_eq!(b.inner.read32(MAC + MAC_INTS).unwrap() & INTS_RGSMIIIS, 0, "link-event drained");
        // detect_phy_addr + pwrctl(true) + BMCR reset, all over RMW MDIO.
        assert_eq!(idf_phy_read(&mut b.inner, 0, PHY_ID1 as u32), 0x0007, "IDR1 detect");
        let bmcr = idf_phy_read(&mut b.inner, 0, PHY_BMCR as u32);
        idf_phy_write(&mut b.inner, 0, PHY_BMCR as u32, (bmcr as u16) & !(1 << 11));
        idf_phy_write(&mut b.inner, 0, PHY_BMCR as u32, BMCR_RESET);
        assert_eq!(idf_phy_read(&mut b.inner, 0, PHY_BMCR as u32) & BMCR_RESET as u32, 0, "BMCR reset done");
        // lan87xx OUI/model check (lan87xx.c:337-357): oui 0x1F0, model 0x0F.
        let id1 = idf_phy_read(&mut b.inner, 0, PHY_ID1 as u32);
        let id2 = idf_phy_read(&mut b.inner, 0, PHY_ID2 as u32);
        assert_eq!((id1 << 6) | ((id2 >> 10) & 0x3f), 0x1f0, "LAN87xx OUI check");
        assert_eq!((id2 >> 4) & 0x3f, 0x0f, "LAN8720A model number");
        // ANAR RMW write lands exact; following read intact (busy-launch).
        idf_phy_write(&mut b.inner, 0, PHY_ANAR as u32, 0x0fe1);
        assert_eq!(idf_phy_read(&mut b.inner, 0, PHY_ANAR as u32), 0x0fe1, "ANAR write landed");
        assert_eq!(idf_phy_read(&mut b.inner, 0, PHY_ID1 as u32), 0x0007, "read after write intact");
        // Autoneg restart write; restart bit self-clears, autoneg stays on.
        let bmcr = idf_phy_read(&mut b.inner, 0, PHY_BMCR as u32);
        idf_phy_write(&mut b.inner, 0, PHY_BMCR as u32, (bmcr as u16) | BMCR_RESTART);
        assert_eq!(idf_phy_read(&mut b.inner, 0, PHY_BMCR as u32), BMCR_AUTONEG as u32);
        // get_link trio: link down through the seam.
        assert_eq!(idf_phy_read(&mut b.inner, 0, PHY_ANLPAR as u32), PHY_ANLPAR_SEED as u32);
        assert_eq!(idf_phy_read(&mut b.inner, 0, PHY_BMSR as u32) & BMSR_LINK as u32, 0, "link down poll");
        // Link-up event: seam up latches RGSMIIIS and raises source 98;
        // reading RGMII status (+0xd8) clears it (gmac_reg.h:1165-1166).
        assert!(b.set_phy_link(true));
        assert_ne!(b.inner.read32(MAC + MAC_INTS).unwrap() & INTS_RGSMIIIS, 0, "RGSMIIIS on link up");
        assert!(b.inner.emac.irq(), "MAC link event raises the GMAC source");
        let bmsr = idf_phy_read(&mut b.inner, 0, PHY_BMSR as u32);
        assert_ne!(bmsr & BMSR_LINK as u32, 0, "link up poll");
        assert_ne!(bmsr & BMSR_AN_COMPLETE as u32, 0, "autoneg complete poll");
        let _ = b.inner.read32(MAC + MAC_RGMII_STS).unwrap();
        assert_eq!(b.inner.read32(MAC + MAC_INTS).unwrap() & INTS_RGSMIIIS, 0, "Reg54 read clears RGSMIIIS");
        // emac_hal_start in HAL order: inten, clear pending, MAC TX, DMA TX,
        // DMA RX, MAC RX.
        b.inner.write32(DMA + DMA_INTEN, 0x1_0041).unwrap();
        b.inner.write32(DMA + DMA_STATUS, 0x7fff).unwrap();
        let mc = b.inner.read32(MAC).unwrap();
        b.inner.write32(MAC, mc | MAC_TX).unwrap();
        let om = b.inner.read32(DMA + DMA_OPMODE).unwrap();
        b.inner.write32(DMA + DMA_OPMODE, om | OP_TX_START).unwrap();
        let om = b.inner.read32(DMA + DMA_OPMODE).unwrap();
        b.inner.write32(DMA + DMA_OPMODE, om | OP_RX_START).unwrap();
        let mc = b.inner.read32(MAC).unwrap();
        b.inner.write32(MAC, mc | MAC_RX).unwrap();
        assert_ne!(b.inner.read32(MAC + MAC_CONFIG).unwrap() & (MAC_RX | MAC_TX), 0);
        assert_ne!(b.inner.read32(DMA + DMA_OPMODE).unwrap() & (OP_RX_START | OP_TX_START), 0);
        // TX frame out through the relay seam, exact bytes + TI on source 98.
        esp_soc::SocBus::set_ethernet_relay(&mut b, true).unwrap();
        b.inner.write32(tdesc, TDES_OWN | TDES_CHAINED | TDES_FIRST | TDES_LAST | TDES_IOC).unwrap();
        b.inner.write32(DMA + DMA_TXPOLL, 1).unwrap();
        Bus::tick(&mut b, 64);
        assert_eq!(b.inner.read32(tdesc).unwrap() & TDES_OWN, 0, "TX descriptor returned to CPU");
        assert_ne!(b.inner.read32(DMA + DMA_STATUS).unwrap() & ST_TI, 0, "TI bit0");
        assert!(b.inner.peripheral_irqs().sources().contains(&(crate::interrupts::EMAC_SOURCE, true)), "source 98 TI");
        assert_eq!(esp_soc::SocBus::take_ethernet_frames(&mut b), vec![frame], "exact TX frame to relay seam");
        b.inner.write32(DMA + DMA_STATUS, ST_TI).unwrap();
        // RX unicast to addr0 in through the trait seam, exact bytes + FCS.
        let mut rframe = vec![0x5au8; 42];
        rframe[..6].copy_from_slice(&[2, 0, 0, 0, 0, 1]);
        rframe[6..12].copy_from_slice(&[2, 0, 0, 0, 0, 9]);
        rframe[12] = 0x08;
        rframe[13] = 0x00;
        esp_soc::SocBus::receive_ethernet_frame(&mut b, &rframe).unwrap();
        Bus::tick(&mut b, 64);
        let rdes0 = b.inner.read32(rdesc).unwrap();
        assert_eq!(rdes0 & TDES_OWN, 0, "RX descriptor back to CPU");
        assert_ne!(rdes0 & RDES_FIRST, 0);
        assert_ne!(rdes0 & RDES_LAST, 0);
        assert_eq!((rdes0 >> 16) & 0x3fff, (rframe.len() + 4) as u32, "FrameLength incl FCS");
        assert_ne!(b.inner.read32(DMA + DMA_STATUS).unwrap() & ST_RI, 0, "RI bit6");
        assert!(b.inner.peripheral_irqs().sources().contains(&(crate::interrupts::EMAC_SOURCE, true)), "source 98 RI");
        assert_eq!(get_bytes(&mut b.inner, rbuf, rframe.len()), rframe, "exact RX payload in guest buffer");
    }

    #[test]
    fn s31_lpi_tx_and_rx_entry_exit_and_cor() {
        let mut b = S31Bus::new();
        eth_setup(&mut b);
        // Set LS=2, TW=1.
        b.write32(MAC + MAC_LPI_TIMERS, (2 << 16) | 1).unwrap();
        b.write32(MAC + MAC_LPI_CSR, LPI_LPIEN | LPI_LPITXA).unwrap();
        // Step 1: idle=1 < LS=2, not yet in LPI.
        b.eth_step();
        assert_eq!(b.read32(MAC + MAC_LPI_CSR).unwrap() & (LPI_TLPIST | LPI_RLPIST), 0);
        // Step 2: idle=2 >= LS=2 -> enters TX and RX LPI, raises INTS_LPIIS and DMA_GLPII.
        b.eth_step();
        assert_ne!(b.read32(MAC + MAC_INTS).unwrap() & INTS_LPIIS, 0);
        assert_ne!(b.read32(DMA + DMA_STATUS).unwrap() & DMA_GLPII, 0);
        let csr = b.read32(MAC + MAC_LPI_CSR).unwrap();
        assert_ne!(csr & LPI_TLPIEN, 0);
        assert_ne!(csr & LPI_TLPIST, 0);
        assert_ne!(csr & LPI_RLPIEN, 0);
        assert_ne!(csr & LPI_RLPIST, 0);
        assert_ne!(csr & LPI_PLS, 0);
        // Reading MAC_LPI_CSR cleared the COR bits and drained LPIIS/GLPII.
        assert_eq!(b.read32(MAC + MAC_INTS).unwrap() & INTS_LPIIS, 0);
        assert_eq!(b.read32(DMA + DMA_STATUS).unwrap() & DMA_GLPII, 0);
        // Clear LPIEN -> TX starts exiting (TW=1), clears TLPIST.
        b.write32(MAC + MAC_LPI_CSR, csr & !LPI_LPIEN & !LPI_COR_MASK).unwrap();
        b.eth_step();
        assert_eq!(b.read32(MAC + MAC_LPI_CSR).unwrap() & LPI_TLPIST, 0);
        // Next step completes TW countdown -> sets TLPIEX and raises LPIIS.
        b.eth_step();
        assert_ne!(b.read32(MAC + MAC_INTS).unwrap() & INTS_LPIIS, 0);
        let csr2 = b.read32(MAC + MAC_LPI_CSR).unwrap();
        assert_ne!(csr2 & LPI_TLPIEX, 0);
        assert_eq!(b.read32(MAC + MAC_INTS).unwrap() & INTS_LPIIS, 0);
    }

    #[test]
    fn s31_ptp_timebase_init_update_rollover_and_target_irq() {
        let mut b = S31Bus::new();
        eth_setup(&mut b);
        b.write32(MAC + PTP_SSINC, 100).unwrap();
        // Digital rollover (1e9 ns), initialize to (10s, 999_999_950ns).
        b.write32(MAC + PTP_STSUR, 10).unwrap();
        b.write32(MAC + PTP_STNSUR, 999_999_950).unwrap();
        b.write32(MAC + PTP_TS_CTRL, PTP_EN_TS | PTP_CTRL_SSR | PTP_TSINIT).unwrap();
        assert_eq!(b.read32(MAC + PTP_TS_CTRL).unwrap() & PTP_TSINIT, 0, "TSINIT self-clears");
        assert_eq!((b.read32(MAC + PTP_STSR).unwrap(), b.read32(MAC + PTP_STNSR).unwrap()), (10, 999_999_950));
        // Arm target at (11s, 40ns).
        b.write32(MAC + PTP_TTSR, 11).unwrap();
        b.write32(MAC + PTP_TTNSR, 40).unwrap();
        b.write32(MAC + PTP_TS_CTRL, PTP_EN_TS | PTP_CTRL_SSR | PTP_TSTRIG).unwrap();
        // One step adds 100ns -> rolls over to (11s, 50ns) >= target -> sets TSIS & DMA_TTI.
        b.eth_step();
        assert_eq!((b.read32(MAC + PTP_STSR).unwrap(), b.read32(MAC + PTP_STNSR).unwrap()), (11, 50));
        assert_ne!(b.read32(MAC + MAC_INTS).unwrap() & INTS_TSIS, 0);
        assert_ne!(b.read32(DMA + DMA_STATUS).unwrap() & DMA_TTI, 0);
        // Clear-on-read PTP_TSR drains TSIS and DMA_TTI.
        assert_ne!(b.read32(MAC + PTP_TSR).unwrap() & PTP_TSR_TSTARGT, 0);
        assert_eq!(b.read32(MAC + MAC_INTS).unwrap() & INTS_TSIS, 0);
        assert_eq!(b.read32(DMA + DMA_STATUS).unwrap() & DMA_TTI, 0);
        // Subtract 1s, 100ns via TSUPDT + ADDSUB -> (9s, 999_999_950ns).
        b.write32(MAC + PTP_STSUR, 1).unwrap();
        b.write32(MAC + PTP_STNSUR, PTP_ADDSUB | 100).unwrap();
        b.write32(MAC + PTP_TS_CTRL, PTP_EN_TS | PTP_CTRL_SSR | PTP_TSUPDT).unwrap();
        assert_eq!((b.read32(MAC + PTP_STSR).unwrap(), b.read32(MAC + PTP_STNSR).unwrap()), (9, 999_999_950));
    }
}
