//! Classic ESP32 Ethernet MAC (EMAC): Synopsys GMAC DMA + MAC + ESP32 EXT regs.
//! Register layout: IDF v5.5.4 components/soc/esp32/ld/esp32.peripherals.ld:35-37
//! (EMAC_DMA=0x3ff69000, EMAC_EXT=0x3ff69800, EMAC_MAC=0x3ff6a000; DR_REG_EMAC_BASE
//! register/soc/reg_base.h:54). Field order/bits: register/soc/emac_dma_struct.h,
//! emac_mac_struct.h, emac_ext_struct.h (same tree). Descriptors (32B):
//! components/hal/include/hal/emac_hal.h:61-180 (eth_dma_tx/rx_descriptor_t).
//! IRQ: ETS_ETH_MAC_INTR_SOURCE=38, components/soc/esp32/include/soc/interrupts.h:56
//! (enum count from 0 at :11; SDIO_HOST=37 precedes it).
//! Clock/reset: DPORT_WIFI_CLK_EMAC_EN bit14 of DPORT_WIFI_CLK_EN_REG (+0xcc) and
//! DPORT_EMAC_RST bit7 of DPORT_CORE_RST_EN_REG (+0xd0), register/soc/dport_reg.h:1061,1074.
//! The Wi-Fi relay sink (esp_soc StationLink eth_tx/eth_rx) is station-bound 802.11
//! state with no generic Ethernet push API, so EMAC keeps host-side queues here and
//! Soc merges them into the same take_ethernet_frames() seam (soc.rs); the missing
//! esp_soc-level generic `push_ethernet_frame/take` API is the named wiring gap.
//! One Clause-22 PHY sits behind the GMII/MDIO registers (below): BMCR/BMSR/ANAR/
//! ANLPAR/PHYID1/2 plus vendor-register storage, MDIO transfers completing
//! synchronously as before (busy bit0 never reads set). Link state is the host
//! seam `ClassicEmac::set_phy_link`. PHYID is a named model choice (LAN8720A
//! datasheet identifiers 0x0007/0xc0f1); no in-tree header sources it. Incoming
//! MAC-control PAUSE frames are parsed on the RX path (counter + quanta latched
//! into the flow-control register) and hold off TX: `eth_step` consumes one
//! quanta unit per step call while quanta > 0 (cadence choice: one unit per
//! Bus tick batch, not 512-bit-time slot units — see `eth_tx`), so TX stalls
//! for exactly `quanta` steps then resumes with descriptor own-bits intact.
//! Pause *generation*: FCBBA (gmacfc bit0, emac_mac_struct.h:104) written
//! with TFCE bit1 (:105) emits one PAUSE frame (dst 01:80:c2:00:00:01,
//! EtherType 8808, opcode 0001, quanta = pause_time[31:16] :112, SA =
//! address0 :217,223) into the TX queue and self-clears. The ESP32 MAC has
//! no hardware flow-control logic (esp_eth Kconfig:114, IDF v5.5.4); IDF's
//! software marks (pause when free RX descriptors < num/3, release above
//! 2*num/3: esp_eth_mac_esp.c:41-42,485-488) are translated to rx_in queue
//! occupancy with hysteresis, edge-triggered once per crossing in eth_step.
//! RX decode is gated on RFCE bit2 (:106): clear, pause frames are ignored
//! (no latch, count or holdoff). Zero-quanta de-assert (dzpq bit7 :110):
//! with dzpq clear, the watermark release edge (occ < RX_PAUSE_DEACTIVATE,
//! the free > 2*num/3 crossing) emits one quanta=0 PAUSE, TFCE-gated like
//! the FCBBA path; dzpq set suppresses it. PLT retransmit (plt[5:4] :108,
//! sourced thresholds PT-4/28/144/256 slot-times, slot = 512 bit times):
//! modelled as one automatic retransmit of the generated PAUSE after
//! (quanta - offset) eth_step ticks (1 step = 1 slot-time unit cadence,
//! like the holdoff – named simplification: hardware repeats per timer
//! reload, here one retransmit per watermark generation); quanta must
//! exceed the offset (:108 threshold < pause time) or none is scheduled.
//! Checksum
//! offload: TX honours TDES0 ChecksumInsertControl[23:22] (emac_hal.h:42-44,77)
//! in `eth_tx`; RX verifies under gmacconfig.rxipcoffload (emac_mac_struct.h:39)
//! and reports ExtendedStatus/RDES0 error bits in `eth_rx` (emac_hal.h:126,134,158-162).
//! Timestamp: counter +1 per executed `eth_step` (same cadence model as
//! the pause holdoff: 1 step = 1 tick unit, NOT a 512-bit-time slot
//! (emac_mac_struct.h:108) and not nanoseconds – no MII/wall clock).
//! RX snapshot trigger BLOCKED (exhaustive negative evidence, IDF v5.5.4):
//! emac_mac_struct.h (258 lines) TSIPPS/TSSIP/snap/en_ts/PTP/1588 = 0 hits
//! each (`timestamp` = 1, only the mtlrfrcs FSM comment :124);
//! emac_dma_struct.h `timestamp` = 1 (ts_tri_int, dmastatus bit29 :65) with
//! no dmain_en enable (:97-118, reserved17 :115; emac_ll.h enable defines
//! :115-129 list none) – status only, cf. EMAC_LL_DMA_TIMESTAMP_TRIGGER_INTR
//! 0x20000000 (emac_ll.h:112); emac_ext_struct.h = 0; ESP32 emac_ll.h (706
//! lines) `timestamp` = 1 (:112 only), PTP/snap/ts_enable/en_timestamp = 0;
//! esp32 soc_caps.h has no SOC_EMAC_IEEE1588V2_SUPPORTED (EMAC section
//! :465-466 only RMII loopback; the define exists only on ESP32P4,
//! soc_caps.h:820, whose emac_ptp_struct.h timestamp_ctrl carries
//! en_timestamp :17, en_ts4all, en_ts_snap_event_msg :30 – a struct with no
//! ESP32 counterpart, and esp32/emac_periph.c+.h `timestamp` = 0). The
//! generic emac_hal.h PTP API is gated on that macro (:199,207,219,325,448)
//! and every IDF caller with it: esp_eth_mac_esp.c (#ifdef :86,308,457,635,
//! 881; the ts_enable calls :323,326 sit inside the gated PTP_ENABLE case)
//! and esp_eth_mac_esp_dma.c (:207,274,293,440). In that gated code RX
//! validity is RDES0 bit7 TSAvail... (:126; emac_hal_get_rxdesc_timestamp
//! emac_hal.c:327-341 requires and clears it :329,339) – a status bit, not
//! an enable; RDES1 has no enable field at all (emac_hal.h:141-152: sizes,
//! chained, end-of-ring, disable-interrupt) and gmacconfig
//! (emac_mac_struct.h:31-56) none either. ESP32 TRM v5.9 (Ch.24, fetched
//! documentation.espressif.com): whole-text `timestamp`/`PTP` = 1 hit each,
//! the same Revision History line (2023.07 v5.0, p.782: "Removed contents
//! about timestamp/PTP, as the feature is not supported in hardware");
//! TTSE/TTSS/TSIPPS/TSSIP/snap/1588 = 0; §24.8 Table 24.8-1 TDES0[25]
//! Reserved, [15] ES; Fig. 24.8-1 TDES4-7 Reserved; Table 24.8-5 RDES0[7]
//! IP-checksum-error/giant; Table 24.8-6 RDES1 = ctrl/RER/RCH/size only;
//! Fig. 24.8-2 RDES5-7 Reserved; Regs. 24.1-24.48 contain no PTP register.
//! So no ESP32 RX trigger bit is sourced (BLOCKED, no bit invented): RX
//! capture stays the named unconditional latch into TimeStampLow/High
//! (+24/+28, emac_hal.h:180-181) on delivery, and the latch does not claim
//! RDES0 bit7 (keeps its checksum/giant meaning, emac_hal.h:126).
//! Re-audit 2026-12-15 (fresh eyes, IDF v5.5.4, md 449d9266): re-ran the
//! greps above per file (`grep -ci` for timestamp/TSIPPS/TSSIP/snap/en_ts/
//! PTP/1588): emac_dma_struct.h (154 lines) timestamp=1 (ts_tri_int :65
//! only), emac_mac_struct.h (258) timestamp=1 (mtlrfrcs comment :124),
//! emac_ext_struct.h (136) =0, emac_periph.c (226) =0, hal/esp32 emac_ll.h
//! (706) timestamp=1 (EMAC_LL_DMA_TIMESTAMP_TRIGGER_INTR 0x20000000 :112,
//! the dmastatus bit29 status define, no enable), soc_caps.h EMAC section
//! :465-466 has no SOC_EMAC_IEEE1588V2_SUPPORTED (P4 soc_caps.h:820 has it
//! =1, with register/hw_ver3/soc/emac_ptp_struct.h timestamp_ctrl
//! en_timestamp/en_ts4all/en_ts_snap_event_msg :17/:24/:30 — no ESP32
//! counterpart). `find` for *gmac* over the whole IDF tree: 0 files (no
//! DWC gmac_reg.h is vendored; the classic MAC register struct is the
//! Espressif emac_mac_struct.h above). Driver tree is
//! components/esp_eth (src/mac/esp_eth_mac_esp.c:86,308,457,635,881 and
//! esp_eth_mac_esp_dma.c:207,274,293,440 all #ifdef-gated on the macro;
//! emac_esp_dma_ts_enable esp_eth_mac_esp_dma.c:121-128 sets only the
//! TDES0 bit above). Verdict unchanged: BLOCKED, latch storage kept.
//! TX snapshot keeps the DWC-generic emac_hal.h trigger TDES0
//! TransmitTimestampEnable bit25 (:40,79; IDF esp_eth_mac_esp_dma.c
//! emac_esp_dma_ts_enable :121-128 sets/clears exactly that bit): first
//! segment enable latches the counter into the last descriptor's
//! TimeStampLow/High (+24/+28, :102-103) with TxTimestampStatus bit15
//! (:73) – named TRM discrepancy: TRM v5.9 §24.8-1 reserves bit25 and
//! makes bit15 the error summary, so this is hal-sourced, not TRM-silicon.
//! PMT: a magic frame (dst == addr0 + FFx6 + 16x addr0 pattern) under
//! mgkpkten latches mgkprcvd/pmtints/dmastatus.pmt_int (clear-on-read of the
//! PMT CSR drains the latter two). BLOCKED (pmt_int irq fold, re-checked):
//! dmain_en (emac_dma_struct.h:97-118) allocates bits0-16 plus reserved17
//! bits17-31 – there is no PMT enable bit to fold the bit28 status
//! (emac_dma_struct.h:64; emac_ll.h:110 status define, enable defines
//! :114-128 list none) into `irq_sources` with, so the DMA-status latch
//! stays guest-visible in DMA_STATUS only (no enable bit invented).
//! Remote wake-up: RWUFFR is the RWKPTR-windowed filter register (ESP32 TRM
//! Reg 24.21; emac_mac_struct.h:140-154): successive writes auto-increment
//! RWKPTR[28:24] (rwkfiltrst bit31 :154 resets it, self-clearing) loading
//! filter 0-3 byte masks (ptr0-3, bit j = byte at offset+j, bit31 zero),
//! packed enable/address-type lanes (ptr4), packed offsets (ptr5) and CRC16s
//! (ptr6/7, poly x16+x15+x2+1). A frame whose masked bytes CRC-match an
//! enabled filter (address-type lane honoured) under rwkpkten (:145), or
//! any addr0 unicast under glblucast (:150), latches rwkprcvd (:148) via the
//! same pmtints/pmt_int path. CRC bit ordering is a model choice (LSB-first
//! reflected form, init 0 — the TRM names the polynomial only; named gap).
//! PWPDOWN (pmt_csr.pwrdwn bit0, emac_mac_struct.h:143: receiver drops all
//! frames until a magic/remote-wake frame) is applied in `push_rx` after
//! the magic/wakeup notes: dropped frames never queue (a latched wake
//! frame is consumed and returns true); pause decode does not run on them.
//! DA filtering (gmacff 0x04): promiscuous pmode bit0 (:62) or receive_all
//! bit31 (:78) pass everything; otherwise unicast DA must perfect-match
//! addr0 (always enabled :219) or an enabled addr1-15 DA entry
//! (emacaddr[15] :224; address_enable bit31 :21, source_address bit30 :20
//! selects SA-role entries instead of DA, mask_byte_control bits29:24
//! :19 masks bytes), inverse when daif bit3 (:65) is set. Broadcast
//! passes unless dbf bit5 (:67). SA filtering: with safe bit9 (:70) set
//! the frame SA (bytes 6..12) must match an enabled SA-role entry (same
//! enable/mask fields), inverse when saif bit8 (:69) is set; safe clear
//! forwards regardless (:70 second sentence; IDF emac_ll.h:50-52,296-304
//! and emac_hal.c:128-129 init safe=0/saif=0). pmode passes irrespective
//! of SA (:62) and receive_all likewise (:78), as both return before the
//! SA stage. Multicast: pam bit4 (:66) passes all multicast;
//! otherwise the DA must perfect-match an enabled DA entry
//! (mask_byte_control :19 gives group-address filtering) or
//! hash-match when HMC is set — bit2 named reserved2 in the ESP32
//! header (:64), GMAC_FRAME_FILTER_HMC in dwmac1000.h:135 (Linux
//! 6.1.182 tree) — against the 64-bit hash table at HASH_HIGH 0x08 /
//! HASH_LOW 0x0c (dwmac1000.h:16-17; the ESP32 struct names those
//! words reserved_1008/100c :82-83), hash bit
//! bitrev32(~crc32_le(~0,DA))>>26 with the top bit selecting
//! high/low word (dwmac1000_core.c:173-180; HASH_TABLE_SIZE 64,
//! common.h:235). Named model choice: the ESP32 header reserves
//! bits1-2/10 and defines no hash fields, and IDF's ESP32 MAC driver
//! exposes only promiscuous/all-multicast (esp_eth_mac_esp.c:265-275),
//! so hash-table presence on ESP32 silicon is not claimed — the
//! DWC-generic positions/bits/algorithm above are modelled as sourced
//! from Linux. daif (:65) inverts the perfect/hash result for
//! multicast too; pam bypasses daif. Control frames (EtherType 8808)
//! bypass the DA stage (pcf :68 forwarding unmodelled; keeps the
//! PAUSE decode/queue behaviour intact).
//! LPI TX timing is modelled in eth_step ticks (same cadence simplification
//! as the pause holdoff: 1 step = 1 unit of the programmed LS[25:16] ms /
//! TW[15:0] us counts, emac_mac_struct.h:178-179, no wall clock): lpien
//! (:168) + link up + TX/RX idle for LS steps enters TX LPI (tlpist bit8
//! :165, tlpien bit0 :160, lpiis :196); activity, lpien clear or link loss
//! exits, tlpiex bit1 (:161) sets after TW further steps. pls bit17 (:169)
//! is PHY link status (composed from the link seam), not LPI state — entry
//! is gated on it via the LS rule (:179). LPITXA bit19 (:171): TX-activity
//! exit clears lpien (:168). RX-side LPI pattern detect (rlpi* :162,163,166):
//! with link up (pls :169) and no RX frame accepted, the receiver is taken
//! to be seeing the partner LPI pattern – after LS steps it enters RX LPI
//! (rlpist bit9 :166, rlpien bit2 :162, lpiis bit10 :196 set for receiver
//! entry/exit too); RX activity or link loss exits, rlpiex bit3 (:163)
//! after TW further steps. LS/TW are the only timer fields the header
//! defines (:178-179), so the RX cadence mirrors TX (named model choice:
//! real RX entry is pattern-timed by the PHY). No hardware timing
//! validation is claimed.

use crate::bus::{dma_range, SocBus};
use emu_core::ClockDomain;
use esp_periph::{Device, Dispatch, RegRam, WriteEffect};

// DMA block (EMAC_DMA, emac_dma_struct.h field order).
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
const BUS_SW_RST: u32 = 1 << 0; // dmabusmode.sw_rst (emac_dma_struct.h:18)
const OP_RX_START: u32 = 1 << 1; // dmaoperation_mode.start_stop_rx (:77)
const OP_TX_START: u32 = 1 << 13; // start_stop_transmission_command (:86)
const OP_FLUSH_TX: u32 = 1 << 20; // flush_tx_fifo (:89), self-clearing
// dmastatus interrupt bits (emac_dma_struct.h:44-60): TI,TS,TU,TJT,ROL,UFL,RI,RU,RSE,RWT,ETI, FBI,ERI.
const ST_TI: u32 = 1 << 0;
const ST_RI: u32 = 1 << 6;
const ST_RU: u32 = 1 << 7;
const ST_TU: u32 = 1 << 2;
const ST_NORM: u32 = (1 << 0) | (1 << 2) | (1 << 6) | (1 << 14);
const ST_EVENTS: u32 = 0x7fff & !((1 << 11) | (1 << 12)); // bits 0-14 except reserved 11,12
const ABN_MASK: u32 = (1 << 1) | (1 << 3) | (1 << 4) | (1 << 5) | (1 << 7) | (1 << 8) | (1 << 9) | (1 << 10) | (1 << 13);
// MAC block (EMAC_MAC, emac_mac_struct.h field order).
const MAC_CONFIG: u32 = 0x00;
const MAC_FF: u32 = 0x04; // gmacff frame filter (emac_mac_struct.h:62-78)
const FF_PMODE: u32 = 1 << 0; // pmode (:62): pass all frames
const FF_DAIF: u32 = 1 << 3; // daif (:65): inverse DA filtering
const FF_DBF: u32 = 1 << 5; // dbf (:67): block broadcast frames
const FF_RECEIVE_ALL: u32 = 1 << 31; // receive_all (:78): pass irrespective of filter
const FF_SAIF: u32 = 1 << 8; // saif (:69): inverse SA filtering
const FF_SAFE: u32 = 1 << 9; // safe (:70): set drops frames failing the SA compare
const FF_PAM: u32 = 1 << 4; // pam (:66): pass all multicast frames
// HMC bit2: GMAC_FRAME_FILTER_HMC (dwmac1000.h:135); the ESP32 header
// names bit2 reserved2 (emac_mac_struct.h:64) — see module doc.
const FF_HMC: u32 = 1 << 2;
// Multicast hash table words (dwmac1000.h:16-17); ESP32 struct names
// offsets 0x08/0x0c reserved_1008/reserved_100c (emac_mac_struct.h:82-83).
const MAC_HASH_HIGH: u32 = 0x08;
const MAC_HASH_LOW: u32 = 0x0c;
const MAC_GMIIADDR: u32 = 0x10;
const MAC_GMIIDATA: u32 = 0x14;
const MAC_FLOW: u32 = 0x18; // flow_control: pause_time [31:16], written by RX PAUSE frames
const MAC_DEBUG: u32 = 0x24; // emacdebug (:118-139); mtlrffls[9:8] composed on read (:126)
// gmacfc bits (emac_mac_struct.h:104-112): fcbba0 initiate pause TX (MAC resets
// it to 0 after TX), tfce1 TX flow-control enable (clear: no Pause frames TX),
// rfce2 RX pause decode enable, upfd3 unicast-pause detect, dzpq7 zero-quanta
// disable, plt[5:4], pause_time[31:16] (quanta of generated Pause frames).
const FC_FCBBA: u32 = 1 << 0;
const FC_TFCE: u32 = 1 << 1;
const FC_RFCE: u32 = 1 << 2;
const FC_UPFD: u32 = 1 << 3;
const FC_PLT_SHIFT: u32 = 4; // plt[5:4] (emac_mac_struct.h:108)
const FC_DZPQ: u32 = 1 << 7; // dzpq (:110): set disables zero-quanta de-assert
const PLT_OFFSETS: [u32; 4] = [4, 28, 144, 256]; // PT-4/28/144/256 slot-times (:108)
// RX-queue pause watermarks over QUEUE_CAP: no numeric HW threshold register
// exists (mtlrffls gives fill states only, :126; Kconfig:114: ESP32 MAC has no
// flow-control logic), so IDF's descriptor marks are translated to occupancy:
// pause when free (= QUEUE_CAP-occ) < QUEUE_CAP/3, re-arm when occ drops
// below QUEUE_CAP-2*(QUEUE_CAP/3) (esp_eth_mac_esp.c:41-42,485-488).
const RX_PAUSE_DEACTIVATE: usize = QUEUE_CAP - (QUEUE_CAP / 3) * 2; // occ < 22 re-arms
const RX_PAUSE_ACTIVATE: usize = QUEUE_CAP - QUEUE_CAP / 3 + 1; // occ >= 44 pauses
// GMII address (emac_mac_struct.h gmii_address:86-90): miibusy bit0 (software
// sets it to start a transfer, MAC clears it when done), miiwrite bit1 (set =
// write, clear = read, :87; emac_ll_write_enable esp32 emac_ll.h:194-196),
// miireg [10:6], miidev [15:11]. A transfer completes synchronously in this
// model (busy reads 0 afterwards); field-only writes (busy bit 0: the
// miicsrclk/miidev/miireg/miiwrite RMW steps of emac_hal_set_phy_cmd,
// emac_hal.c) only store, exactly as the hardware launches on busy=1 alone.
const GMII_WRITE: u32 = 1 << 1;
// Clause-22 PHY registers (IEEE 802.3) held in `phy_regs`.
const PHY_BMCR: usize = 0;
const PHY_BMSR: usize = 1;
const PHY_ID1: usize = 2;
const PHY_ID2: usize = 3;
const PHY_ANAR: usize = 4;
const PHY_ANLPAR: usize = 5;
const BMCR_RESET: u16 = 1 << 15; // self-clearing: writing it reseeds the PHY (below)
const BMCR_AUTONEG: u16 = 1 << 12;
const BMCR_RESTART: u16 = 1 << 9; // self-clearing once autoneg completes (synchronous here)
const BMSR_CAPS: u16 = (1 << 14) | (1 << 13) | (1 << 12) | (1 << 11) | (1 << 4) | (1 << 0); // 100/10 FD+HD, autoneg ability, extended caps
const BMSR_AN_COMPLETE: u16 = 1 << 5;
const BMSR_LINK: u16 = 1 << 2;
// Model-choice PHY identity: LAN8720A PHYIDENTIFIER1/2 (datasheet values, not
// sourced from any in-tree header -- none was present to source).
const PHY_ID1_VAL: u16 = 0x0007;
const PHY_ID2_VAL: u16 = 0xc0f1;
// ANAR selector IEEE 802.3 (1) + 10/100-half/full ability bits [8:5].
const PHY_ANAR_SEED: u16 = 0x01e1;
const PHY_ANLPAR_SEED: u16 = PHY_ANAR_SEED | (1 << 10); // partner also advertises symmetric pause
const PAUSE_DST: [u8; 6] = [0x01, 0x80, 0xc2, 0x00, 0x00, 0x01]; // MAC-control multicast
const MAC_ADDR0HI: u32 = 0x40;
const MAC_ADDR0LO: u32 = 0x44;
// PMT/LPI/INT regs (emac_mac_struct.h field order after emacdebug at 0x24):
// pmt_rwuffr 0x28, pmt_csr 0x2c (:140-157), gmaclpi_crs 0x30 (:158-175),
// gmaclpitimerscontrol 0x34 (:176-183), emacints 0x38 (:184-201), emacintmask 0x3c (:202-214).
const MAC_PMT_RWUFFR: u32 = 0x28; // RWKPTR-windowed wakeup filter regs (:140)
const MAC_PMT_CSR: u32 = 0x2c;
const MAC_LPI_CSR: u32 = 0x30;
const MAC_LPI_TIMERS: u32 = 0x34; // lpi_tw_timer[15:0] (:178), lpi_ls_timer[25:16] (:179); read by lpi_step
const MAC_INTS: u32 = 0x38;
const MAC_INTMASK: u32 = 0x3c;
// pmt_csr bits (:143-150): pwrdwn0, mgkpkten1, rwkpkten2, mgkprcvd5, rwkprcvd6, glblucast9.
const PMT_PWRDN: u32 = 1 << 0;
const PMT_MGKPKTEN: u32 = 1 << 1;
const PMT_RWKPKTEN: u32 = 1 << 2; // pmt_csr.rwkpkten (:145)
const PMT_MGKPRCVD: u32 = 1 << 5;
const PMT_RWKPRCVD: u32 = 1 << 6; // pmt_csr.rwkprcvd (:148), clear-on-read
const PMT_GLBLUCAST: u32 = 1 << 9; // pmt_csr.glblucast (:150)
const PMT_RWKPTR_SHIFT: u32 = 24; // rwkptr[28:24] (:152), RO window pointer
const PMT_RWKFILTRST: u32 = 1 << 31; // rwkfiltrst (:154), self-clearing
const PMT_RCVD_MASK: u32 = 0x60; // mgkprcvd|rwkprcvd, both clear-on-read (:147-148)
const INTS_PMTINTS: u32 = 1 << 3; // emacints.pmtints (:189)
const INTMASK_PMT: u32 = 1 << 3; // emacintmask.pmtintmask (:207)
const DMA_PMT_INT: u32 = 1 << 28; // dmastatus.pmt_int (emac_dma_struct.h:64)
const LPI_PLS: u32 = 1 << 17; // gmaclpi_crs.pls (:169), composed from phy_link
const LPI_TLPIEN: u32 = 1 << 0; // gmaclpi_crs.tlpien (:160), clear-on-read
const LPI_TLPIEX: u32 = 1 << 1; // tlpiex (:161), clear-on-read
const LPI_TLPIST: u32 = 1 << 8; // tlpist (:165): transmitting LPI pattern
const LPI_RLPIEN: u32 = 1 << 2; // rlpien (:162), clear-on-read
const LPI_RLPIEX: u32 = 1 << 3; // rlpiex (:163), clear-on-read
const LPI_RLPIST: u32 = 1 << 9; // rlpist (:166): receiving LPI pattern
const LPI_LPIEN: u32 = 1 << 16; // lpien (:168): TX LPI enable
const LPI_LPITXA: u32 = 1 << 19; // lpitxa (:171): autoclear lpien on TX-activity exit (:168)
const INTS_LPIIS: u32 = 1 << 10; // emacints.lpiis (:196)
const MAC_RX: u32 = 1 << 2; // gmacconfig.rx
const MAC_TX: u32 = 1 << 3; // gmacconfig.tx
const MAC_DUPLEX: u32 = 1 << 11; // gmacconfig.duplex, "read only with default 1'b1"
const EXT_BASE: u32 = 0x800;
const MAC_BASE: u32 = 0x1000;
// Descriptor bits (emac_hal.h:67-175).
const TDES_OWN: u32 = 1 << 31;
const TDES_CHAINED: u32 = 1 << 20;
#[cfg(test)]
const TDES_FIRST: u32 = 1 << 28;
const TDES_LAST: u32 = 1 << 29;
const TDES_IOC: u32 = 1 << 30;
const RDES_FIRST: u32 = 1 << 9;
const RDES_LAST: u32 = 1 << 8;
// TDES0 ChecksumInsertControl[23:22] (emac_hal.h:42-44,77): 0=disable,
// 1=IP header, 2=IP header+payload, 3=IP header+payload+pseudo-header.
const TDES_CIC_SHIFT: u32 = 22;
// Timestamp snapshot (emac_hal.h): TDES0 TX enable bit25 (:40,79), status
// bit15 (:73); descriptor TimeStampLow/High at +24/+28 in both TX (:102-103)
// and RX (:180-181) descriptors. No RX enable/update-source bit is sourced
// for classic ESP32 (header doc BLOCKED evidence); ts_tri_int (dmastatus
// bit29, emac_dma_struct.h:65; emac_ll.h:112) is a status event only.
const TDES_TX_TS_EN: u32 = 1 << 25;
const TDES_TS_STATUS: u32 = 1 << 15;
const DESC_TS_LO: u32 = 24;
const DESC_TS_HI: u32 = 28;
// gmacconfig.rxipcoffload bit10 (emac_mac_struct.h:39): RX checksum engine enable.
const MAC_RXIPCOFFLOAD: u32 = 1 << 10;
// RDES0 bits (emac_hal.h:119-137): ExtendStatusAvailable bit0,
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
const DESC_SIZE: u32 = 32; // EMAC_HAL_DMA_DESC_SIZE for ESP32 (emac_hal.h:42)
const MAX_DESCS: usize = 256; // per-step walk cap (guest rings are far smaller)
const MAX_FRAME: usize = 16_384;
const QUEUE_CAP: usize = 64; // matches the Wi-Fi relay queue depth (esp-soc RELAY_QUEUE)

#[derive(Default)]
pub struct ClassicEmac {
    dma: RegRam,
    mac: RegRam,
    ext: RegRam,
    status: u32, // dmastatus interrupt bits only; summaries/FSM composed on read
    tx_cur: u32,
    rx_cur: u32,
    tx_poll: bool,
    rx_poll: bool,
    tx_suspended: bool,
    rx_suspended: bool,
    pub clock_enabled: bool, // DPORT_WIFI_CLK_EMAC_EN; reset default 0xfffce030 has bit14 set
    pub relay: bool,
    phy_regs: [u16; 32], // Clause-22 register file behind GMII addr/data; BMSR composed on read
    phy_link: bool,      // host-seam link state (`set_phy_link`); seeded up
    pub pause_frames: u32, // RX MAC-control PAUSE frames parsed (RFCE-gated decode)
    pub pause_tx_frames: u32, // PAUSE frames generated into tx_out (TFCE-gated)
    pause_gen_asserted: bool, // FIFO watermark sent; re-arms below RX_PAUSE_DEACTIVATE
    plt_left: u32,            // PLT retransmit countdown in eth_steps (0 = none pending)
    act_rx: bool,            // RX frame accepted by push_rx since last eth_step (LPI exit)
    lpi_idle: u32,           // consecutive idle eth_steps toward the LS terminal count
    lpi_in: bool,            // TX LPI active (tlpist mirror in MAC_LPI_CSR storage)
    lpi_exiting: bool,       // TW countdown running toward tlpiex
    lpi_exit_left: u32,      // TW steps remaining (model cadence, see lpi_step)
    rlpi_idle: u32,          // consecutive RX-idle steps toward LS (RX pattern detect)
    rlpi_in: bool,           // RX LPI active (rlpist mirror in MAC_LPI_CSR storage)
    rlpi_exiting: bool,      // RX TW countdown running toward rlpiex
    rlpi_exit_left: u32,     // RX TW steps remaining
    pub pause_quanta: u16, // remaining holdoff quanta; latched into MAC_FLOW[31:16], decremented by eth_tx
    pub ts_counter: u64,     // timestamp ticks, +1 per executed eth_step (header doc: cadence model)
    pub ts_tx_snapshot: u64, // counter latched on last TX delivery with TDES_TX_TS_EN set
    pub ts_rx_snapshot: u64, // counter latched on last RX delivery (unconditional, see header doc)
    pub pmt_magic_frames: u32, // magic frames that latched the PMT wake status (mgkpkten gate)
    pub pmt_wakeup_frames: u32, // remote wake-up frames that latched rwkprcvd (rwkpkten gate)
    rwk_ptr: u32,            // RWKPTR window 0..7 (auto-increments on RWUFFR writes, :152)
    rwk_masks: [u32; 4],     // filter 0-3 byte masks (RWUFFR ptr0-3, :140)
    rwk_ctrl: u32,           // ptr4 lanes: bit8f enable, bit8f+3 multicast-only
    rwk_offsets: u32,        // ptr5 packed byte lanes: filter f offset at bits[8f+7:8f]
    rwk_crcs: [u16; 4],      // ptr6 (f0 lo, f1 hi) + ptr7 (f2 lo, f3 hi) CRC16s
    tx_out: Vec<Vec<u8>>, // host-bound frames (Soc take_ethernet_frames merges these)
    rx_in: Vec<Vec<u8>>,  // host-injected frames awaiting RX descriptors
    #[cfg(test)]
    pub(crate) step_calls: u64,
}

impl ClassicEmac {
    pub fn new() -> Self {
        let mut e = Self { clock_enabled: true, phy_link: true, ..Self::default() };
        e.phy_seed();
        e.mac.write(MAC_CONFIG, MAC_DUPLEX);
        e.mac.write(MAC_ADDR0HI, 1 << 31); // address_enable0 always set (emac_mac_struct.h)
        e
    }
    /// Host link seam, mirroring `set_touch_input`'s shape (bool = accepted):
    /// drives BMSR link/autoneg-complete. The seeded state survives both an
    /// EMAC reset and a PHY BMCR reset (which re-negotiates to it).
    pub fn set_phy_link(&mut self, link: bool) -> bool {
        self.phy_link = link;
        true
    }
    pub fn phy_link_up(&self) -> bool { self.phy_link }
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
                    if self.phy_regs[PHY_BMCR] & BMCR_AUTONEG != 0 { v |= BMSR_AN_COMPLETE; }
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
                    self.phy_seed(); // reset bit self-clears; re-negotiates to the seeded link state
                } else {
                    self.phy_regs[PHY_BMCR] = val & !BMCR_RESTART;
                }
            }
            PHY_BMSR | PHY_ID1 | PHY_ID2 | PHY_ANLPAR => {} // status / identity / partner ability: read-only
            _ => self.phy_regs[reg] = val, // ANAR and vendor registers (6..=31): storage
        }
    }
    /// One MDIO transfer through GMIIADDR, launched only by a write with the
    /// busy bit0 set (the IDF's final emac_ll_set_busy RMW step, emac_hal.c
    /// emac_hal_set_phy_cmd) and completing synchronously (busy reads 0).
    /// Field-only writes (busy 0: csr-clock division, phy-addr/reg/write-mode
    /// setup) are storage only, as on hardware. miiwrite bit1 set = write
    /// (emac_mac_struct.h:87). The single PHY answers at any Clause-22 address
    /// (phy-addr field ignored), so a guest fixed to LAN8720 strap 0 or 1 works.
    fn mdio_gmii_addr(&mut self, v: u32) {
        if v & 1 == 0 {
            self.mac.write(MAC_GMIIADDR, v);
            return;
        }
        let reg = ((v >> 6) & 0x1f) as usize;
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
        // rfce bit2 (:106): with decode disabled the Pause frame is ignored
        // entirely (no latch/count/holdoff — quanta below are decode effects).
        let flow = self.mac.read(MAC_FLOW);
        if flow & FC_RFCE == 0 { return; }
        if frame.len() < 18 || frame[12..14] != [0x88, 0x08] || frame[14..16] != [0, 1] { return; }
        // upfd bit3 (:107): a unicast Pause to address0 also decodes when set.
        if frame[..6] != PAUSE_DST && !(flow & FC_UPFD != 0 && frame[..6] == self.own_mac()) { return; }
        let quanta = u16::from_be_bytes([frame[16], frame[17]]);
        self.pause_frames = self.pause_frames.wrapping_add(1);
        self.pause_quanta = quanta;
        self.mac.write(MAC_FLOW, (flow & 0xffff) | ((quanta as u32) << 16));
    }
    /// Queue one generated PAUSE control frame (60B minimum frame, zero pad):
    /// dst multicast, SA = address0 (:217,223), quanta from pause_time (:112).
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
    /// PT minus the plt[5:4]-selected offset (:108); 0 when quanta does not
    /// exceed the offset (thresholds must stay below pause time, :108).
    fn plt_delay(flow: u32, quanta: u16) -> u32 {
        let off = PLT_OFFSETS[((flow >> FC_PLT_SHIFT) & 3) as usize];
        (quanta as u32).saturating_sub(off)
    }
    /// Pause generation, evaluated once per eth_step and gated on TFCE
    /// (:105: clear, the MAC transmits no Pause frames). FCBBA (:104) emits
    /// immediately and self-clears after the frame queues; the FIFO watermark
    /// path emits once on the upward crossing (edge, hysteresis re-arm) and,
    /// with dzpq clear (:110), once with quanta=0 on the release edge.
    /// While asserted, the PLT countdown (:108) may emit one retransmit.
    /// A full tx_out leaves FCBBA/the edges pending for the next step.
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
                    self.pause_gen_asserted = false; // de-asserted, generation disabled (:110)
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
    fn own_mac(&self) -> [u8; 6] {
        // IDF emac_ll_set_addr encoding (esp32 emac_ll.h:395-398):
        // hi=(a5<<8)|a4, lo=(a3<<24)|(a2<<16)|(a1<<8)|a0.
        let hi = self.mac.read(MAC_ADDR0HI) & 0xffff;
        let lo = self.mac.read(MAC_ADDR0LO);
        [lo as u8, (lo >> 8) as u8, (lo >> 16) as u8, (lo >> 24) as u8, hi as u8, (hi >> 8) as u8]
    }
    /// Programmed address entry `i` as (addr bytes, mask, source-role):
    /// addr0 always enabled (emac_mac_struct.h:219) and never SA-role
    /// (emacaddr0high :215-222 has no source_address field); addr1-15 live
    /// at 0x48+8*(i-1) (:224) and need address_enable bit31 (:21);
    /// source_address bit30 (:20) selects the SA role; mask_byte_control
    /// bits29:24 (:19) mask wire byte j at bit24+j (bit24 = LOW[7:0] =
    /// byte0 ... bit29 = HIGH[15:8] = byte5, under the emac_ll_set_addr
    /// encoding of the reconstruction below).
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
    /// (source_address bit30 :20) compare SA, not DA, and are skipped.
    fn mac_addr_match(&self, i: usize, dst: &[u8]) -> bool {
        self.addr_entry(i).is_some_and(|e| !e.2 && Self::entry_matches(&e, dst))
    }
    /// Perfect SA match against SA-role entry `i` (1..=15 only; addr0 has
    /// no SA role, emac_mac_struct.h:215-222).
    fn sa_addr_match(&self, i: usize, src: &[u8]) -> bool {
        i >= 1 && self.addr_entry(i).is_some_and(|e| e.2 && Self::entry_matches(&e, src))
    }
    /// Multicast hash-table match: bitrev32(~crc32_le(~0,DA))>>26
    /// (dwmac1000_core.c:173-180); the top hash bit selects HIGH/LOW word.
    fn hash_match(&self, dst: &[u8]) -> bool {
        let bit = multicast_hash_bit(dst);
        let word = if bit >= 32 { self.mac.read(MAC_HASH_HIGH) } else { self.mac.read(MAC_HASH_LOW) };
        word & (1 << (bit & 31)) != 0
    }
    /// RX address-filter decision for `push_rx` (see module doc):
    /// promiscuous / receive_all pass all (checked first, so they also
    /// bypass the SA stage: pmode :62, receive_all :78); broadcast passes
    /// unless dbf (:67); multicast passes under pam (:66), or on a
    /// perfect/hash match (inverse under daif :65, which covers multicast
    /// explicitly), with control frames exempt; unicast needs a perfect
    /// DA match (or its inverse under daif). Then the SA stage: safe
    /// clear (:70) forwards regardless; safe set requires an SA-role
    /// match, inverse when saif (:69) is set.
    fn rx_accept(&self, frame: &[u8]) -> bool {
        if frame.len() < 6 { return false; }
        let ff = self.mac.read(MAC_FF);
        if ff & (FF_PMODE | FF_RECEIVE_ALL) != 0 { return true; }
        let dst = &frame[..6];
        let da_ok = if dst == [0xff; 6] {
            ff & FF_DBF == 0
        } else if dst[0] & 1 != 0 {
            // Multicast: pam (:66) passes all; control frames (EtherType
            // 8808, pcf :68 forwarding not modelled) keep the pre-existing
            // pass. Otherwise perfect match, or hash match under HMC.
            if ff & FF_PAM != 0 || (frame.len() >= 14 && frame[12..14] == [0x88, 0x08]) {
                true
            } else {
                let matched = (0..16).any(|i| self.mac_addr_match(i, dst))
                    || (ff & FF_HMC != 0 && self.hash_match(dst));
                if ff & FF_DAIF != 0 { !matched } else { matched }
            }
        } else {
            let matched = (0..16).any(|i| self.mac_addr_match(i, dst));
            if ff & FF_DAIF != 0 { !matched } else { matched }
        };
        if !da_ok { return false; }
        if ff & FF_SAFE == 0 { return true; }
        if frame.len() < 12 { return false; }
        let matched = (1..16).any(|i| self.sa_addr_match(i, &frame[6..12]));
        if ff & FF_SAIF != 0 { !matched } else { matched }
    }
    /// PMT magic-frame wake latch: dst == addr0 and an FFx6 + 16x-addr0 pattern
    /// anywhere after the destination field, gated on pmt_csr.mgkpkten
    /// (emac_mac_struct.h:144). Sets mgkprcvd (:147), emacints.pmtints (:189),
    /// and dmastatus.pmt_int (emac_dma_struct.h:64) unless pmtintmask (:207).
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
    /// Shared PMT wake latch: rcvd bit in PMT CSR + emacints.pmtints (:189)
    /// + dmastatus.pmt_int (emac_dma_struct.h:64) unless pmtintmask (:207).
    fn latch_pmt(&mut self, rcvd_bit: u32) {
        let csr = self.mac.read(MAC_PMT_CSR);
        self.mac.write(MAC_PMT_CSR, csr | rcvd_bit);
        let ints = self.mac.read(MAC_INTS);
        self.mac.write(MAC_INTS, ints | INTS_PMTINTS);
        if self.mac.read(MAC_INTMASK) & INTMASK_PMT == 0 { self.status |= DMA_PMT_INT; }
    }
    /// Remote wake-up detect, gated on rwkpkten (:145): glblucast addr0
    /// unicast (:150), or an enabled RWUFFR filter whose masked-byte CRC16
    /// matches its programmed CRC (address-type lane honoured, :140).
    /// An empty mask CRCs to 0 and matches any frame of the lane's type.
    fn note_rx_wakeup(&mut self, frame: &[u8]) {
        if frame.len() < 6 { return; }
        let csr = self.mac.read(MAC_PMT_CSR);
        if csr & PMT_RWKPKTEN == 0 { return; }
        let multicast = frame[0] & 1 != 0;
        let filtered = (0..4u32).any(|f| {
            let lane = f * 8;
            if self.rwk_ctrl & (1 << lane) == 0 { return false; } // enable bit :140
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
    /// RWUFFR window read at the current RWKPTR (:140, TRM Reg 24.21).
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
    /// at 7, :152). Mask MSB must be zero (:140): bit31 is dropped on store.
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
    /// Once both rcvd bits are 0 (clear-on-read or guest write), pmtints and
    /// dmastatus.pmt_int drain (emac_mac_struct.h:189, emac_dma_struct.h:64).
    fn pmt_sync(&mut self) {
        if self.mac.read(MAC_PMT_CSR) & PMT_RCVD_MASK == 0 {
            let ints = self.mac.read(MAC_INTS);
            self.mac.write(MAC_INTS, ints & !INTS_PMTINTS);
            self.status &= !DMA_PMT_INT;
        }
    }
    fn lpi_set(&mut self, set: u32, clear: u32) {
        let v = self.mac.read(MAC_LPI_CSR);
        self.mac.write(MAC_LPI_CSR, (v | set) & !clear);
    }
    fn lpi_raise_int(&mut self) {
        let v = self.mac.read(MAC_INTS);
        self.mac.write(MAC_INTS, v | INTS_LPIIS);
    }
    /// LPI TX+RX state machines, once per eth_step after eth_tx/eth_rx.
    /// Cadence: 1 eth_step = 1 unit of LS (ms field, :179) / TW (us field,
    /// :178) counts — same simplification as the pause holdoff, no wall clock.
    /// Idle = no TX frame delivered this step (caller passes tx_out growth,
    /// which includes pause generation) and no RX accepted since last step.
    /// Entry requires lpien (:168) + link up (pls :169, LS rule :179) and no
    /// pending exit countdown; exit triggers on activity, lpien clear or
    /// link loss, with tlpiex after TW steps (:161; TW=0 completes at once).
    fn lpi_step(&mut self, tx_activity: bool) {
        let rx_activity = std::mem::take(&mut self.act_rx);
        let csr = self.mac.read(MAC_LPI_CSR);
        let lpien = csr & LPI_LPIEN != 0;
        let timers = self.mac.read(MAC_LPI_TIMERS);
        let tw = timers & 0xffff; // lpi_tw_timer (:178)
        let ls = (timers >> 16) & 0x3ff; // lpi_ls_timer (:179); 0 = first idle step
        // TX machine (lpien :168); semantics/timing unchanged.
        if self.lpi_in {
            if !self.phy_link || !lpien || tx_activity || rx_activity {
                self.lpi_in = false;
                self.lpi_set(0, LPI_TLPIST);
                if tx_activity && lpien && csr & LPI_LPITXA != 0 { self.lpi_set(0, LPI_LPIEN); } // :168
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
            if self.lpi_idle >= ls { // LS terminal count; ls=0 enters on first idle step
                self.lpi_in = true;
                self.lpi_idle = 0;
                self.lpi_set(LPI_TLPIEN | LPI_TLPIST, 0);
                self.lpi_raise_int();
            }
        }
        // RX machine (rlpi* :162,163,166): partner LPI pattern assumed while
        // the receiver accepts no frames and the link is up (pls :169); LS/TW
        // cadence mirrors TX (only timer fields defined, :178-179 — model
        // choice in the header doc). Guest storage writes clearing rlpist
        // resync the mirror without an exit event.
        if self.rlpi_in && csr & LPI_RLPIST == 0 { self.rlpi_in = false; self.rlpi_idle = 0; }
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
                self.lpi_raise_int(); // lpiis covers RX entry/exit too (:196)
            }
        }
    }
    /// Register reset (DPORT_EMAC_RST / DMABUSMODE.SW_RST). Host queues and the relay
    /// selection belong to the host side, as with the Wi-Fi link reset, so they stay.
    pub fn reset(&mut self) {
        let (tx, rx, relay, en, link) = (std::mem::take(&mut self.tx_out), std::mem::take(&mut self.rx_in), self.relay, self.clock_enabled, self.phy_link);
        #[cfg(test)]
        let calls = self.step_calls;
        *self = Self::new();
        self.tx_out = tx;
        self.rx_in = rx;
        self.relay = relay;
        self.clock_enabled = en; // periph sync recomputes after DPORT_EMAC_RST
        self.phy_link = link; // MAC reset does not reset the external PHY's link
        #[cfg(test)]
        { self.step_calls = calls; }
    }
    fn opmode(&self) -> u32 { self.dma.read(DMA_OPMODE) }
    pub fn active(&self) -> bool { self.opmode() & (OP_RX_START | OP_TX_START) != 0 }
    fn rx_armed(&self) -> bool {
        self.clock_enabled && self.opmode() & OP_RX_START != 0 && self.mac.read(MAC_CONFIG) & MAC_RX != 0
    }
    fn tx_armed(&self) -> bool {
        self.clock_enabled && self.opmode() & OP_TX_START != 0 && self.mac.read(MAC_CONFIG) & MAC_TX != 0
    }
    /// Soc::receive_ethernet_frame seam: queue for RX descriptors when EMAC RX runs.
    /// Order: PMT magic/wakeup notes first (they must see pwrdwn-dropped
    /// frames, :143), then pwrdwn drop, pause decode, address filter, queue.
    pub fn push_rx(&mut self, frame: &[u8]) -> bool {
        if !(14..=1518).contains(&frame.len()) || self.rx_in.len() >= QUEUE_CAP || !self.rx_armed() {
            return false;
        }
        let (mgk0, rwk0) = (self.pmt_magic_frames, self.pmt_wakeup_frames);
        self.note_rx_magic(frame);
        self.note_rx_wakeup(frame);
        if self.mac.read(MAC_PMT_CSR) & PMT_PWRDN != 0 {
            // pwrdwn (:143): receiver drops all frames; a latched wake
            // frame is consumed here (true) without queueing.
            return self.pmt_magic_frames != mgk0 || self.pmt_wakeup_frames != rwk0;
        }
        self.note_rx_pause(frame);
        if !self.rx_accept(frame) { return false; }
        self.act_rx = true; // LPI: RX activity since last eth_step
        self.rx_in.push(frame.to_vec());
        true
    }
    pub fn rx_armed_pub(&self) -> bool { self.rx_armed() }
    /// Soc::take_ethernet_frames seam: only in relay mode, like the Wi-Fi relay queue.
    pub fn take_tx(&mut self) -> Vec<Vec<u8>> {
        if self.relay { std::mem::take(&mut self.tx_out) } else { Vec::new() }
    }
    fn raise(&mut self, bits: u32) { self.status |= bits & ST_EVENTS; }
    fn status_read(&self) -> u32 {
        let en = self.dma.read(DMA_INTEN);
        let abn = self.status & en & ABN_MASK != 0;
        let norm = self.status & en & ST_NORM != 0;
        let rx_state: u32 = if self.opmode() & OP_RX_START == 0 { 0 } else if self.rx_suspended { 4 } else { 3 };
        let tx_state: u32 = if self.opmode() & OP_TX_START == 0 { 0 } else if self.tx_suspended { 4 } else { 3 };
        (self.status & !(0x1f << 17)) | (rx_state << 17) | (tx_state << 20) | ((abn as u32) << 15) | ((norm as u32) << 16)
    }
}

impl Device for ClassicEmac {
    fn read(&mut self, off: u32) -> u32 {
        match off {
            MAC_BASE..=0x1fff => {
                let o = off - MAC_BASE;
                let v = self.mac.read(o);
                // duplex is read-only 1; addr0 enable always 1.
                match o {
                    MAC_CONFIG => v | MAC_DUPLEX,
                    MAC_ADDR0HI => v | (1 << 31),
                    // mtlrffls[9:8] (:126): 0 empty, 1 below activate, 2 above
                    // activate watermark, 3 full — from rx_in occupancy/model queue.
                    MAC_DEBUG => {
                        let occ = self.rx_in.len();
                        let st: u32 = if occ == 0 { 0 } else if occ >= QUEUE_CAP { 3 } else if occ >= RX_PAUSE_ACTIVATE { 2 } else { 1 };
                        (v & !(0x3 << 8)) | (st << 8)
                    }
                    MAC_PMT_RWUFFR => self.rwk_read(),
                    // mgkprcvd/rwkprcvd clear on read (:147-148); draining them clears pmtints/pmt_int.
                    // RWKPTR[28:24] (:152) is RO and composed from the window pointer.
                    MAC_PMT_CSR => {
                        let stored = v & !PMT_RCVD_MASK & !(0x1f << PMT_RWKPTR_SHIFT) & !PMT_RWKFILTRST;
                        self.mac.write(o, stored);
                        self.pmt_sync();
                        (v & !(0x1f << PMT_RWKPTR_SHIFT) & !PMT_RWKFILTRST) | (self.rwk_ptr << PMT_RWKPTR_SHIFT)
                    }
                    // LPI CSR: pls composed from the link seam (:169); tlpien/tlpiex/
                    // rlpien/rlpiex clear on read (:160-163), and reading bit0 clears
                    // emacints.lpiis (:196). Entry/exit timing lives in lpi_step.
                    MAC_LPI_CSR => {
                        let v = if self.phy_link { v | LPI_PLS } else { v & !LPI_PLS };
                        if v & 1 != 0 { let ints = self.mac.read(MAC_INTS); self.mac.write(MAC_INTS, ints & !INTS_LPIIS); }
                        self.mac.write(o, v & !0xf);
                        v
                    }
                    _ => v,
                }
            }
            EXT_BASE..=0xfff => self.ext.read(off - EXT_BASE),
            _ => match off {
                DMA_TXPOLL | DMA_RXPOLL => 0, // write-only strobes
                DMA_STATUS => self.status_read(),
                DMA_OPMODE => self.opmode() & !OP_FLUSH_TX,
                DMA_MISSED => { let v = self.dma.read(DMA_MISSED); self.dma.write(DMA_MISSED, v & !0xffff); v } // counter clears on read
                DMA_TXCUR => if self.tx_cur != 0 { self.tx_cur } else { self.dma.read(DMA_TXBASE) },
                DMA_RXCUR => if self.rx_cur != 0 { self.rx_cur } else { self.dma.read(DMA_RXBASE) },
                _ => self.dma.read(off),
            },
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        match off {
            MAC_BASE..=0x1fff => {
                let o = off - MAC_BASE;
                match o {
                    MAC_CONFIG => self.mac.write(o, (v & !MAC_DUPLEX) | MAC_DUPLEX),
                    MAC_ADDR0HI => self.mac.write(o, (v & 0xffff) | (1 << 31)),
                    MAC_GMIIADDR => self.mdio_gmii_addr(v), // busy bit0 completes synchronously
                    MAC_PMT_RWUFFR => self.rwk_write(v),
                    MAC_PMT_CSR => {
                        // rwkfiltrst (:154) self-clears and resets RWKPTR to 0; RWKPTR writes ignored (RO).
                        if v & PMT_RWKFILTRST != 0 { self.rwk_ptr = 0; }
                        self.mac.write(o, v & !PMT_RWKFILTRST & !(0x1f << PMT_RWKPTR_SHIFT));
                        self.pmt_sync();
                    }
                    _ => self.mac.write(o, v),
                }
            }
            EXT_BASE..=0xfff => self.ext.write(off - EXT_BASE, v),
            _ => match off {
                DMA_BUSMODE => {
                    if v & BUS_SW_RST != 0 { self.reset(); } else { self.dma.write(off, v & !BUS_SW_RST); }
                }
                DMA_TXPOLL => self.tx_poll = true,
                DMA_RXPOLL => self.rx_poll = true,
                DMA_RXBASE => { let a = v & !3; self.dma.write(off, a); self.rx_cur = a; }
                DMA_TXBASE => { let a = v & !3; self.dma.write(off, a); self.tx_cur = a; }
                DMA_STATUS => self.status &= !v & ST_EVENTS, // W1C interrupt bits
                DMA_OPMODE => {
                    let old = self.opmode();
                    self.dma.write(off, v & !OP_FLUSH_TX);
                    if old & OP_TX_START == 0 && v & OP_TX_START != 0 { self.tx_cur = self.dma.read(DMA_TXBASE); self.tx_suspended = false; }
                    if old & OP_RX_START == 0 && v & OP_RX_START != 0 { self.rx_cur = self.dma.read(DMA_RXBASE); self.rx_suspended = false; }
                }
                DMA_MISSED | DMA_TXCUR | DMA_RXCUR => {} // counters / DMA-owned pointers
                _ => self.dma.write(off, v),
            },
        }
        WriteEffect::NONE
    }
    fn irq_sources(&self) -> u64 {
        // pmt_int (dmastatus bit28, emac_dma_struct.h:64) is deliberately not
        // folded here: dmain_en (:97-118) has no PMT enable bit (BLOCKED,
        // see module doc) – it remains a DMA_STATUS-only latch.
        (self.status & self.dma.read(DMA_INTEN) & ST_EVENTS != 0) as u64
    }
    fn clock(&self) -> Option<ClockDomain> {
        // Zero tick cost until the guest starts a DMA direction (ledc.rs pattern).
        (self.clock_enabled && (self.active() || self.tx_poll || self.rx_poll)).then_some(ClockDomain::Apb)
    }
    fn tick(&mut self, _ticks: u64) {} // DMA work runs in SocBus::eth_step (needs DRAM)
}

/// DWC GMAC multicast hash bit (0..64) for a 6-byte DA:
/// bitrev32(~crc32_le(~0, DA)) >> 26 (dwmac1000_core.c:173-180, 64-entry
/// table). crc32_le is the reflected CRC32 (poly 0xEDB88320) in Linux seed
/// semantics; its complement is the standard Ethernet CRC32.
fn multicast_hash_bit(dst: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in dst {
        crc ^= b as u32;
        for _ in 0..8 { crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 }; }
    }
    (!crc).reverse_bits() >> 26
}

/// One wakeup-filter CRC16 step: poly x16+x15+x2+1 (TRM Reg 24.21) in
/// LSB-first reflected form (0xA001, init 0 — CRC-16/ARC; bit ordering is a
/// documented model choice, the TRM names the polynomial only).
fn wakeup_crc16_step(crc: u16, b: u8) -> u16 {
    let mut c = crc ^ b as u16;
    for _ in 0..8 { c = if c & 1 != 0 { (c >> 1) ^ 0xA001 } else { c >> 1 }; }
    c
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
    let mut sum = cksum_sum(&frame[ip + 12..ip + 20], None);
    sum += info.proto as u32;
    sum += info.seg_len as u32;
    sum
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
/// RX verify (rxipcoffload): header sum + TCP/UDP pseudo-header payload sum must
/// each fold to 0xffff. UDP checksum 0 = bypass; non-IP/other protocols bypass.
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

impl SocBus {
    /// Host PHY link seam at the bus level, mirroring `set_touch_input`'s shape.
    pub fn set_phy_link(&mut self, up: bool) -> bool { self.periph.emac.set_phy_link(up) }

    /// TX/RX descriptor-ring DMA, bounded walks with dma_range bounds (bus.rs).
    /// Called from Bus::tick only while the DPORT EMAC clock is enabled.
    #[inline]
    pub(crate) fn eth_step(&mut self) {
        #[cfg(test)]
        { self.periph.emac.step_calls += 1; }
        if !self.periph.emac.clock_enabled || !self.periph.emac.active() { return; }
        self.periph.emac.ts_counter = self.periph.emac.ts_counter.wrapping_add(1);
        let before = self.periph.emac.irq_sources();
        let tx_before = self.periph.emac.tx_out.len();
        self.periph.emac.pause_gen_step();
        self.eth_tx();
        self.eth_rx();
        let tx_activity = self.periph.emac.tx_out.len() > tx_before;
        self.periph.emac.lpi_step(tx_activity);
        let changed = before != self.periph.emac.irq_sources();
        if changed {
            self.periph.refresh_optional(0x69);
            self.irq_dirty = true;
        }
    }

    fn eth_tx(&mut self) {
        if !self.periph.emac.tx_armed() { self.periph.emac.tx_poll = false; return; }
        // PAUSE holdoff (gmacfc.rfce semantics, emac_mac_struct.h:106): while
        // quanta remain, consume exactly one unit per eth_step call and return
        // without touching descriptors (own-bits preserved, tx_poll kept).
        // Cadence choice: 1 quanta = 1 eth_step (one Bus tick batch while the
        // EMAC clock runs), NOT the hardware 512-bit-time slot (mactp pause
        // timer, emac_mac_struct.h:108,130) — no MII-rate clock is modelled,
        // so guest-visible stall length is `quanta` eth_step calls. The
        // remaining quanta is mirrored into MAC_FLOW[31:16] each step.
        if self.periph.emac.pause_quanta > 0 {
            self.periph.emac.pause_quanta -= 1;
            let flow = self.periph.emac.mac.read(MAC_FLOW);
            let rem = self.periph.emac.pause_quanta as u32;
            self.periph.emac.mac.write(MAC_FLOW, (flow & 0xffff) | (rem << 16));
            return;
        }
        let polled = std::mem::take(&mut self.periph.emac.tx_poll);
        let mut cur = self.periph.emac.tx_cur;
        if cur == 0 { cur = self.periph.emac.dma_read(DMA_TXBASE); }
        let mut frame: Vec<u8> = Vec::new();
        let mut segs: Vec<(u32, u32)> = Vec::new(); // (desc, tdes0) awaiting own-clear on LS
        let mut steps = 0usize;
        while cur != 0 && steps < MAX_DESCS {
            steps += 1;
            let (Some(t0), Some(t1), Some(buf1), Some(next)) = (
                self.dma_read_word(cur), self.dma_read_word(cur + 4), self.dma_read_word(cur + 8), self.dma_read_word(cur + 12)) else { break };
            if t0 & TDES_OWN == 0 { break; }
            let chained = t0 & TDES_CHAINED != 0;
            // Buffer1 always; buffer2 only in unchained (second-buffer) mode,
            // where `next` holds buffer2's address, not a descriptor pointer.
            let mut ok = true;
            let size1 = (t1 & 0x1fff) as usize;
            match dma_range(buf1, size1) {
                Some(r) if frame.len() + size1 <= MAX_FRAME => frame.extend_from_slice(&self.dram[r]),
                _ => ok = false,
            }
            if ok && !chained {
                let size2 = ((t1 >> 16) & 0x1fff) as usize;
                if size2 != 0 {
                    match dma_range(next, size2) {
                        Some(r) if frame.len() + size2 <= MAX_FRAME => frame.extend_from_slice(&self.dram[r]),
                        _ => ok = false,
                    }
                }
            }
            if !ok { break; }
            segs.push((cur, t0));
            let last = t0 & TDES_LAST != 0;
            cur = if chained { next } else { cur + DESC_SIZE };
            if last {
                // Timestamp snapshot (emac_hal.h:40,73,79,102-103): gated on
                // TDES0 bit25 of the first segment; latches into the last
                // descriptor's TimeStampLow/High, status bit15 on return.
                // (TRM v5.9 reserves bit25/bit15-as-ES: hal-sourced model,
                // header doc.)
                let ts_on = segs.first().is_some_and(|&(_, t)| t & TDES_TX_TS_EN != 0);
                if ts_on { self.periph.emac.ts_tx_snapshot = self.periph.emac.ts_counter; }
                let nseg = segs.len();
                for (i, &(desc, tdes0)) in segs.iter().enumerate() {
                    let mut ret = tdes0 & !TDES_OWN;
                    if ts_on && i + 1 == nseg { ret |= TDES_TS_STATUS; }
                    self.dma_write_word(desc, ret);
                }
                if ts_on {
                    if let Some(&(ldesc, _)) = segs.last() {
                        let snap = self.periph.emac.ts_tx_snapshot;
                        self.dma_write_word(ldesc + DESC_TS_LO, snap as u32);
                        self.dma_write_word(ldesc + DESC_TS_HI, (snap >> 32) as u32);
                    }
                }
                if segs.last().is_some_and(|&(_, t)| t & TDES_IOC != 0) { self.periph.emac.raise(ST_TI); }
                if !frame.is_empty() && self.periph.emac.tx_out.len() < QUEUE_CAP {
                    // CIC from the first segment's TDES0 (guest sets it there).
                    let cic = (segs[0].1 >> TDES_CIC_SHIFT) & 3;
                    cksum_insert(&mut frame, cic);
                    self.periph.emac.tx_out.push(std::mem::take(&mut frame));
                } else { frame.clear(); }
                segs.clear();
                self.periph.emac.tx_suspended = false;
            }
            if !last && cur == 0 { break; }
        }
        // Incomplete frame at ring end: nothing delivered, segment ownership kept.
        self.periph.emac.tx_cur = if segs.is_empty() { cur } else { segs[0].0 };
        if segs.is_empty() && polled && cur != 0 {
            // Poll demand found the next descriptor host-owned: TU + suspended
            // (emac_dma_struct.h trans_buf_unavail). Only when nothing was sent
            // this step did we not already clear ownership above; approximate by
            // checking the current descriptor, cheap and bounded.
            if self.dma_read_word(self.periph.emac.tx_cur).is_some_and(|t| t & TDES_OWN == 0) {
                self.periph.emac.raise(ST_TU);
                self.periph.emac.tx_suspended = true;
            }
        }
        let c = self.periph.emac.tx_cur;
        self.periph.emac.dma.write(DMA_TXCUR, c);
    }

    fn eth_rx(&mut self) {
        if !self.periph.emac.rx_armed() { self.periph.emac.rx_poll = false; return; }
        let _polled = std::mem::take(&mut self.periph.emac.rx_poll);
        while let Some(frame) = self.periph.emac.rx_in.first().cloned() {
            let total = frame.len() + 4; // + FCS (driver subtracts 4: esp_eth_mac_esp_dma.c)
            // Pre-walk: collect (desc, rdes0, rdes1) until capacity covers the frame.
            let start = if self.periph.emac.rx_cur != 0 { self.periph.emac.rx_cur } else { self.periph.emac.dma_read(DMA_RXBASE) };
            let mut descs: Vec<(u32, u32, u32, u32, u32)> = Vec::new(); // desc,rdes1,buf,next,chained
            let mut cap = 0usize;
            let mut cur = start;
            while cur != 0 && descs.len() < MAX_DESCS {
                let (Some(r0), Some(r1), Some(buf), Some(next)) = (
                    self.dma_read_word(cur), self.dma_read_word(cur + 4), self.dma_read_word(cur + 8), self.dma_read_word(cur + 12)) else { break };
                if r0 & TDES_OWN == 0 { break; }
                let chained = r1 & (1 << 14) != 0;
                let mut dcap = (r1 & 0x1fff) as usize;
                if !chained { dcap += ((r1 >> 16) & 0x1fff) as usize; }
                descs.push((cur, r0, r1, buf, next));
                cap += dcap;
                if cap >= total { break; }
                cur = if chained { next } else { cur + DESC_SIZE };
            }
            if cap < total || descs.is_empty() {
                self.periph.emac.raise(ST_RU);
                self.periph.emac.rx_suspended = true;
                // missed-frame counter (DMA_MISSED low 16 bits), cleared on read.
                let missed = self.periph.emac.dma.read(DMA_MISSED);
                self.periph.emac.dma.write(DMA_MISSED, missed.wrapping_add(1));
                break;
            }
            // Fill frame+FCS across the collected buffers.
            let mut payload = frame.clone();
            payload.extend_from_slice(&esp_soc::wifi::fcs(&frame).to_le_bytes());
            let mut pos = 0usize;
            let mut fill_ok = true;
            for &(_, _, r1, buf, next) in &descs {
                let chained = r1 & (1 << 14) != 0;
                let take1 = (r1 & 0x1fff) as usize;
                let take = take1.min(total - pos);
                if !self.fill_range(buf, &payload[pos..pos + take]) { fill_ok = false; break; }
                pos += take;
                if pos < total && !chained {
                    let take2 = (((r1 >> 16) & 0x1fff) as usize).min(total - pos);
                    if !self.fill_range(next, &payload[pos..pos + take2]) { fill_ok = false; break; }
                    pos += take2;
                }
                if pos >= total { break; }
            }
            if !fill_ok || pos < total { self.periph.emac.raise(ST_RU); break; }
            let n = descs.len();
            // Descriptors actually used: those touched above (pos reached total).
            let mut used = 0usize;
            {
                let mut p = 0usize;
                for &(_, _, r1, _, _) in &descs {
                    let chained = r1 & (1 << 14) != 0;
                    p += (r1 & 0x1fff) as usize;
                    if !chained && p < total { p += ((r1 >> 16) & 0x1fff) as usize; }
                    used += 1;
                    if p >= total { break; }
                }
            }
            // RX checksum verify only under rxipcoffload (emac_mac_struct.h:39);
            // status lands in the last descriptor's ExtendedStatus (+16).
            let offload = self.periph.emac.mac.read(MAC_CONFIG) & MAC_RXIPCOFFLOAD != 0;
            let cks = if offload { cksum_verify(&frame) } else { RxCksum { ipv4: false, head_err: false, payload_err: false, bypass: true } };
            for (i, &(desc, _, r1, _, _)) in descs[..used].iter().enumerate() {
                let first = i == 0;
                let last = i == used - 1;
                let mut rdes0 = 0u32;
                if first { rdes0 |= RDES_FIRST; }
                if last {
                    rdes0 |= RDES_LAST | ((total as u32) << 16);
                    if offload { rdes0 |= RDES_EXT_AVAIL; }
                    if cks.head_err || cks.payload_err { rdes0 |= RDES_IPCKSUM_ERR | RDES_ERRSUM; }
                    if r1 & (1 << 31) == 0 { self.periph.emac.raise(ST_RI); } // !DisableInterruptOnComplete
                }
                self.dma_write_word(desc, rdes0); // Own=0 (CPU), status fresh
                if last && offload {
                    let mut ext = 0u32;
                    if cks.head_err { ext |= EXT_IP_HEAD_ERR; }
                    if cks.payload_err { ext |= EXT_IP_PAYLOAD_ERR; }
                    if cks.bypass { ext |= EXT_IP_CKSUM_BYPASS; }
                    if cks.ipv4 { ext |= EXT_IPV4; }
                    self.dma_write_word(desc + 16, ext); // ExtendedStatus (emac_hal.h:155-178)
                }
            }
            // RX timestamp capture (emac_hal.h:180-181): unconditional latch
            // into the last used descriptor. BLOCKED trigger: no sourced RX
            // enable exists on classic ESP32 (header doc evidence) – named
            // model choice, and no RDES0 bit7 TSAvail claim is made here.
            self.periph.emac.ts_rx_snapshot = self.periph.emac.ts_counter;
            {
                let snap = self.periph.emac.ts_rx_snapshot;
                let ld = descs[used - 1].0;
                self.dma_write_word(ld + DESC_TS_LO, snap as u32);
                self.dma_write_word(ld + DESC_TS_HI, (snap >> 32) as u32);
            }
            let last_desc = descs[used - 1];
            self.periph.emac.rx_cur = if last_desc.2 & (1 << 14) != 0 { last_desc.4 } else { last_desc.0 + DESC_SIZE };
            self.periph.emac.rx_suspended = false;
            self.periph.emac.dma.write(DMA_RXCUR, self.periph.emac.rx_cur);
            self.periph.emac.rx_in.remove(0);
            if used == 0 || n == 0 { break; }
        }
    }
    fn fill_range(&mut self, addr: u32, data: &[u8]) -> bool {
        match dma_range(addr, data.len()) {
            Some(r) => { self.dram[r].copy_from_slice(data); self.written(addr, data.len()); true }
            None => false,
        }
    }
}

impl ClassicEmac {
    fn dma_read(&self, off: u32) -> u32 { self.dma.read(off) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::SocBus;
    use xtensa_lx7::bus::Bus as _;

    const DMA: u32 = 0x3ff6_9000;
    const MAC: u32 = 0x3ff6_a000;
    const EXT: u32 = 0x3ff6_9800;

    fn eth_setup(b: &mut SocBus) {
        // DPORT_WIFI_CLK_EN bit14 (emac_ll_enable_bus_clock, emac_ll.h:145-152).
        b.periph.write32(0x3ff0_00cc, 1 << 14);
        b.periph.write32(MAC, MAC_DUPLEX | MAC_RX | MAC_TX);
        b.periph.write32(DMA + DMA_INTEN, 0x1_0041); // TI|RI|NIS (dmain_en bits 0,6,16)
        b.periph.write32(DMA + DMA_OPMODE, OP_RX_START | OP_TX_START);
    }

    #[test]
    fn reset_readbacks_and_clock_gate() {
        let mut p = crate::periph::Peripherals::new([0; 6]);
        assert_eq!(p.read32(DMA), 0, "DMABUSMODE resets 0 (no non-zero default in header)");
        assert_eq!(p.read32(DMA + 0x14), 0, "DMASTATUS");
        assert_eq!(p.read32(DMA + 0x10), 0, "TXBASE");
        assert_eq!(p.read32(MAC), MAC_DUPLEX, "GMACCONFIG duplex default 1 (emac_mac_struct.h:40)");
        assert_eq!(p.read32(MAC + 0x40), 1 << 31, "ADDR0HI enable always 1");
        assert_eq!(p.read32(EXT + 0x08), 0, "EXT clk_ctrl reset 0");
        assert_eq!(p.emac.clock(), None, "no tick cost until DMA started");
        // duplex bit is read-only: writing 0 keeps it.
        p.write32(MAC, 0);
        assert_eq!(p.read32(MAC), MAC_DUPLEX);
        p.write32(MAC, MAC_RX | MAC_TX);
        // Start RX: clock() becomes Some and the optional source registers it.
        p.write32(DMA + 0x18, OP_RX_START);
        assert_eq!(p.emac.clock(), Some(ClockDomain::Apb));
        // Reset via DPORT_CORE_RST_EN bit7 (dport_reg.h:1074) clears config + IRQ.
        p.write32(DMA + 0x18, OP_RX_START);
        p.write32(0x3ff0_00d0, 1 << 7);
        assert_eq!(p.read32(MAC), MAC_DUPLEX);
        assert_eq!(p.read32(DMA + 0x18), 0);
        assert_eq!(p.read32(DMA + 0x14), 0);
        assert_eq!(p.emac.clock(), None);
        let _ = &p.emac;
    }

    #[test]
    fn tx_descriptor_delivers_exact_frame_to_relay() {
        let mut b = SocBus::new(0, [0; 6]);
        // Gate off first: a TX ring must not move while the clock is gated.
        eth_setup(&mut b);
        let frame: Vec<u8> = (0..60u8).map(|i| i.wrapping_mul(7).wrapping_add(1)).collect();
        let desc = 0x3ffb_0000;
        let buf = 0x3ffb_1000;
        for (i, chunk) in frame.as_chunks::<4>().0.iter().enumerate() {
            b.dma_write_word(buf + 4 * i as u32, u32::from_le_bytes(*chunk));
        }
        if !frame.len().is_multiple_of(4) { let mut last = [0u8; 4]; last[..frame.len() % 4].copy_from_slice(&frame[frame.len() / 4 * 4..]); b.dma_write_word(buf + (frame.len() / 4 * 4) as u32, u32::from_le_bytes(last)); }
        b.dma_write_word(desc, TDES_OWN | TDES_CHAINED | TDES_FIRST | TDES_LAST | TDES_IOC);
        b.dma_write_word(desc + 4, frame.len() as u32);
        b.dma_write_word(desc + 8, buf);
        b.dma_write_word(desc + 12, desc + DESC_SIZE);
        b.dma_write_word(desc + DESC_SIZE, 0); // next desc host-owned
        b.periph.write32(DMA + DMA_TXBASE, desc);
        b.periph.write32(DMA + DMA_TXPOLL, 1);
        esp_soc::SocBus::set_ethernet_relay(&mut b, true).unwrap();
        b.periph.write32(0x3ff0_00cc, 0); // gate the DPORT EMAC clock
        b.tick(64);
        assert_eq!(b.periph.emac.step_calls, 0, "clock-gated: bus does not step EMAC");
        assert_ne!(b.dma_read_word(desc).unwrap() & TDES_OWN, 0);
        b.periph.write32(0x3ff0_00cc, 1 << 14);
        b.tick(64);
        assert_eq!(b.dma_read_word(desc).unwrap() & TDES_OWN, 0, "DMA hands descriptor back");
        assert_ne!(b.periph.read32(DMA + DMA_STATUS) & ST_TI, 0, "transmit interrupt bit0");
        assert_eq!(b.periph.emac.irq_sources(), 1);
        let src = esp_periph::Dispatch::source_status(&b.periph);
        assert_eq!((src[1] >> 6) & 1, 1, "source 38 in source_status word1 bit6");
        assert_eq!(esp_soc::SocBus::take_ethernet_frames(&mut b), vec![frame]);
        // W1C clears the interrupt.
        b.periph.write32(DMA + DMA_STATUS, ST_TI);
        assert_eq!(b.periph.emac.irq_sources(), 0);
    }

    /// Single-descriptor chained TX ring at fixed DRAM addrs; `extra` ORs into TDES0.
    fn tx_ring(b: &mut SocBus, frame: &[u8], extra: u32) -> u32 {
        let desc = 0x3ffb_0000;
        let buf = 0x3ffb_1000;
        for (i, chunk) in frame.as_chunks::<4>().0.iter().enumerate() {
            b.dma_write_word(buf + 4 * i as u32, u32::from_le_bytes(*chunk));
        }
        if !frame.len().is_multiple_of(4) {
            let mut last = [0u8; 4];
            last[..frame.len() % 4].copy_from_slice(&frame[frame.len() / 4 * 4..]);
            b.dma_write_word(buf + (frame.len() / 4 * 4) as u32, u32::from_le_bytes(last));
        }
        b.dma_write_word(desc, TDES_OWN | TDES_CHAINED | TDES_FIRST | TDES_LAST | TDES_IOC | extra);
        b.dma_write_word(desc + 4, frame.len() as u32);
        b.dma_write_word(desc + 8, buf);
        b.dma_write_word(desc + 12, desc + DESC_SIZE);
        b.dma_write_word(desc + DESC_SIZE, 0); // next desc host-owned
        b.periph.write32(DMA + DMA_TXBASE, desc);
        b.periph.write32(DMA + DMA_TXPOLL, 1);
        desc
    }

    #[test]
    fn pause_holdoff_stalls_tx_then_resumes_own_held() {
        let mut b = SocBus::new(0, [0; 6]);
        eth_setup(&mut b);
        esp_soc::SocBus::set_ethernet_relay(&mut b, true).unwrap();
        let frame: Vec<u8> = (0..60u8).map(|i| i.wrapping_mul(7).wrapping_add(1)).collect();
        let desc = tx_ring(&mut b, &frame, 0);
        // TFCE+RFCE: RX decode needs RFCE (:106); low half survives the latch.
        b.periph.write32(MAC + MAC_FLOW, FC_TFCE | FC_RFCE);
        let mut pause = vec![0u8; 60];
        pause[..6].copy_from_slice(&PAUSE_DST);
        pause[6..12].copy_from_slice(&[2, 0, 0, 0, 0, 1]);
        pause[12..14].copy_from_slice(&[0x88, 0x08]);
        pause[14..16].copy_from_slice(&[0, 1]);
        pause[16..18].copy_from_slice(&2u16.to_be_bytes());
        assert!(b.periph.emac.push_rx(&pause));
        assert_eq!(b.periph.emac.pause_quanta, 2);
        assert_eq!(b.periph.read32(MAC + MAC_FLOW) & 0xffff, FC_TFCE | FC_RFCE, "flow-control low half preserved");
        // One quanta per eth_step: two stalled steps, own-bit held, nothing relayed.
        b.tick(64);
        assert_eq!(b.periph.emac.pause_quanta, 1);
        assert_eq!(b.periph.read32(MAC + MAC_FLOW) >> 16, 1, "remaining quanta mirrored");
        assert_ne!(b.dma_read_word(desc).unwrap() & TDES_OWN, 0, "own-bit held during pause");
        assert_eq!(b.periph.read32(DMA + DMA_STATUS) & ST_TI, 0);
        b.tick(64);
        assert_eq!(b.periph.emac.pause_quanta, 0);
        assert_ne!(b.dma_read_word(desc).unwrap() & TDES_OWN, 0, "last quanta step still stalls");
        // Quanta exhausted: TX resumes on the next step.
        b.tick(64);
        assert_eq!(b.dma_read_word(desc).unwrap() & TDES_OWN, 0, "resumed after quanta");
        assert_eq!(esp_soc::SocBus::take_ethernet_frames(&mut b), vec![frame]);
    }

    #[test]
    fn rx_injected_frame_fills_descriptor_and_raises_source38() {
        let mut b = SocBus::new(0, [0; 6]);
        eth_setup(&mut b);
        let desc = 0x3ffb_2000;
        let buf = 0x3ffb_3000;
        let mut frame = vec![0xabu8; 42];
        frame[..6].copy_from_slice(&[0xff; 6]);
        frame[6..12].copy_from_slice(&[2, 0, 0, 0, 0, 1]);
        frame[12] = 0x08;
        frame[13] = 0x00;
        b.dma_write_word(desc, TDES_OWN); // RDES0 own=DMA
        b.dma_write_word(desc + 4, 2048 | (1 << 14)); // buf1 size | chained
        b.dma_write_word(desc + 8, buf);
        b.dma_write_word(desc + 12, desc); // ring of one
        b.periph.write32(DMA + DMA_RXBASE, desc);
        esp_soc::SocBus::set_ethernet_relay(&mut b, true).unwrap();
        esp_soc::SocBus::receive_ethernet_frame(&mut b, &frame).unwrap();
        b.tick(64);
        let rdes0 = b.dma_read_word(desc).unwrap();
        assert_eq!(rdes0 & TDES_OWN, 0, "descriptor back to CPU");
        assert_ne!(rdes0 & RDES_FIRST, 0);
        assert_ne!(rdes0 & RDES_LAST, 0);
        assert_eq!((rdes0 >> 16) & 0x3fff, (frame.len() + 4) as u32, "FrameLength incl FCS");
        assert_ne!(b.periph.read32(DMA + DMA_STATUS) & ST_RI, 0, "recv_int bit6");
        assert_eq!(b.periph.emac.irq_sources(), 1);
        let src = esp_periph::Dispatch::source_status(&b.periph);
        assert_eq!((src[1] >> 6) & 1, 1, "source 38");
        // Payload in DRAM: frame bytes then FCS.
        let mut got = Vec::new();
        for i in 0..frame.len().div_ceil(4) { got.extend_from_slice(&b.dma_read_word(buf + 4 * i as u32).unwrap().to_le_bytes()); }
        got.truncate(frame.len());
        assert_eq!(got, frame);
        let fcs_off = buf + frame.len() as u32;
        let fcs = b.dma_read_word(fcs_off & !3).unwrap();
        assert_eq!((fcs >> ((fcs_off & 3) * 8)) & 0xff, esp_soc::wifi::fcs(&frame) & 0xff, "FCS first byte at frame end");
        // DPORT reset clears the IRQ again.
        b.periph.write32(0x3ff0_00d0, 1 << 7);
        assert_eq!(b.periph.emac.irq_sources(), 0);
        assert_eq!(b.periph.read32(DMA + DMA_STATUS) & ST_RI, 0);
    }

    fn mdio_write(p: &mut crate::periph::Peripherals, reg: u32, data: u16) {
        // IDF emac_esp32_write_phy_reg: data first, then the busy-launched cmd
        // (miiwrite=1: write, emac_mac_struct.h:87; busy bit0 launches).
        p.write32(MAC + MAC_GMIIDATA, data as u32);
        p.write32(MAC + MAC_GMIIADDR, (reg << 6) | GMII_WRITE | 1);
    }
    fn mdio_read(p: &mut crate::periph::Peripherals, reg: u32) -> u32 {
        // emac_esp32_read_phy_reg: miiwrite=0 (read) + busy=1 launch, poll busy.
        p.write32(MAC + MAC_GMIIADDR, (reg << 6) | 1);
        assert_eq!(p.read32(MAC + MAC_GMIIADDR) & 1, 0, "busy completes synchronously");
        p.read32(MAC + MAC_GMIIDATA) & 0xffff
    }

    /// One GMIIADDR bitfield RMW step, exactly as the IDF emac_ll setters
    /// (emac_ll_set_phy_addr/reg/write_enable/set_busy/set_csr_clock_division,
    /// esp32 emac_ll.h:173-201) update the register field by field.
    fn gmii_rmw(p: &mut crate::periph::Peripherals, mask: u32, val: u32) {
        let v = p.read32(MAC + MAC_GMIIADDR);
        p.write32(MAC + MAC_GMIIADDR, (v & !mask) | val);
    }

    /// IDF emac_hal_set_phy_cmd (emac_hal.c) + read poll: field RMWs in driver
    /// order (phy addr, reg, write-mode), then the busy=1 launch store.
    fn idf_phy_read(p: &mut crate::periph::Peripherals, phy: u32, reg: u32) -> u32 {
        assert_eq!(p.read32(MAC + MAC_GMIIADDR) & 1, 0, "MII not busy before cmd");
        gmii_rmw(p, 0x1f << 11, phy << 11);
        gmii_rmw(p, 0x1f << 6, reg << 6);
        gmii_rmw(p, GMII_WRITE, 0);
        gmii_rmw(p, 1, 1);
        assert_eq!(p.read32(MAC + MAC_GMIIADDR) & 1, 0, "busy completes synchronously");
        p.read32(MAC + MAC_GMIIDATA) & 0xffff
    }

    /// IDF emac_esp32_write_phy_reg (esp_eth_mac_esp.c:117-132): set PHY data
    /// first, then emac_hal_set_phy_cmd with write mode and the busy launch.
    fn idf_phy_write(p: &mut crate::periph::Peripherals, phy: u32, reg: u32, data: u16) {
        p.write32(MAC + MAC_GMIIDATA, data as u32);
        gmii_rmw(p, 0x1f << 11, phy << 11);
        gmii_rmw(p, 0x1f << 6, reg << 6);
        gmii_rmw(p, GMII_WRITE, GMII_WRITE);
        gmii_rmw(p, 1, 1);
        assert_eq!(p.read32(MAC + MAC_GMIIADDR) & 1, 0, "busy completes synchronously");
    }

    #[test]
    fn mdio_phy_registers_link_seam_and_bmcr_reset() {
        let mut p = crate::periph::Peripherals::new([0; 6]);
        assert_eq!(mdio_read(&mut p, PHY_ID1 as u32), 0x0007, "PHYID1 model choice (LAN8720A)");
        assert_eq!(mdio_read(&mut p, PHY_ID2 as u32), 0xc0f1, "PHYID2 model choice (LAN8720A)");
        // A guest probing the LAN8720 strap address (phy addr field [15:11],
        // emac_mac_struct.h gmii_address) sees the same non-zero PHYID/OUI at
        // any Clause-22 address: the single modelled PHY answers them all.
        for phy in [0u32, 1, 31] {
            p.write32(MAC + MAC_GMIIADDR, (phy << 11) | ((PHY_ID1 as u32) << 6) | 1);
            assert_eq!(p.read32(MAC + MAC_GMIIDATA) & 0xffff, 0x0007, "PHYID1 at phy addr {phy}");
            p.write32(MAC + MAC_GMIIADDR, (phy << 11) | ((PHY_ID2 as u32) << 6) | 1);
            assert_eq!(p.read32(MAC + MAC_GMIIDATA) & 0xffff, 0xc0f1, "PHYID2 at phy addr {phy}");
        }
        // ANAR and a vendor register are storage; PHYID ignores writes.
        mdio_write(&mut p, PHY_ANAR as u32, 0x1234);
        assert_eq!(mdio_read(&mut p, PHY_ANAR as u32), 0x1234);
        mdio_write(&mut p, 0x10, 0xbeef);
        assert_eq!(mdio_read(&mut p, 0x10), 0xbeef, "vendor register storage");
        mdio_write(&mut p, PHY_ID1 as u32, 0xffff);
        assert_eq!(mdio_read(&mut p, PHY_ID1 as u32), 0x0007, "PHYID is read-only");
        assert_eq!(mdio_read(&mut p, PHY_ANLPAR as u32), PHY_ANLPAR_SEED as u32, "seeded partner ability");
        // BMSR link + autoneg-complete follow the host seam.
        let bmsr = mdio_read(&mut p, PHY_BMSR as u32);
        assert_ne!(bmsr & BMSR_LINK as u32, 0, "seeded link up");
        assert_ne!(bmsr & BMSR_AN_COMPLETE as u32, 0, "autoneg complete");
        assert!(p.emac.set_phy_link(false));
        let bmsr = mdio_read(&mut p, PHY_BMSR as u32);
        assert_eq!(bmsr & BMSR_LINK as u32, 0, "seam drops the link");
        assert_eq!(bmsr & BMSR_AN_COMPLETE as u32, 0);
        assert!(p.emac.set_phy_link(true));
        assert_ne!(mdio_read(&mut p, PHY_BMSR as u32) & BMSR_LINK as u32, 0);
        // BMCR reset: bit self-clears, registers reseed, link re-negotiates to the seam state.
        assert!(p.emac.set_phy_link(false));
        mdio_write(&mut p, PHY_BMCR as u32, BMCR_RESET | (1 << 14) | (1 << 8));
        let bmcr = mdio_read(&mut p, PHY_BMCR as u32);
        assert_eq!(bmcr & BMCR_RESET as u32, 0, "reset bit self-clears");
        assert_eq!(bmcr, BMCR_AUTONEG as u32, "BMCR reseeded to autoneg-on");
        assert_eq!(mdio_read(&mut p, PHY_ANAR as u32), PHY_ANAR_SEED as u32, "ANAR reseeded");
        assert_eq!(mdio_read(&mut p, 0x10), 0, "vendor storage reseeded");
        assert_eq!(mdio_read(&mut p, PHY_BMSR as u32) & BMSR_LINK as u32, 0, "still down per the seam");
        assert!(p.emac.set_phy_link(true));
        assert_ne!(mdio_read(&mut p, PHY_BMSR as u32) & BMSR_AN_COMPLETE as u32, 0, "re-negotiated complete");
        // Restart-autoneg bit is self-clearing in this synchronous model.
        mdio_write(&mut p, PHY_BMCR as u32, BMCR_AUTONEG | BMCR_RESTART);
        assert_eq!(mdio_read(&mut p, PHY_BMCR as u32), BMCR_AUTONEG as u32);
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
        // CIC=3: IP header + TCP payload with pseudo-header.
        let mut b = SocBus::new(0, [0; 6]);
        eth_setup(&mut b);
        esp_soc::SocBus::set_ethernet_relay(&mut b, true).unwrap();
        let desc = tx_ring(&mut b, &zeroed, 3 << TDES_CIC_SHIFT);
        b.tick(64);
        assert_eq!(b.dma_read_word(desc).unwrap() & TDES_OWN, 0);
        let got = esp_soc::SocBus::take_ethernet_frames(&mut b);
        let mut want = zeroed.clone();
        want[24..26].copy_from_slice(&exp_ip.to_be_bytes());
        want[50..52].copy_from_slice(&exp_tcp.to_be_bytes());
        assert_eq!(got, vec![want], "CIC=3 inserts independently computed IP+TCP checksums");
        // CIC=1: header only; TCP checksum field stays zero.
        let mut b = SocBus::new(0, [0; 6]);
        eth_setup(&mut b);
        esp_soc::SocBus::set_ethernet_relay(&mut b, true).unwrap();
        tx_ring(&mut b, &zeroed, 1 << TDES_CIC_SHIFT);
        b.tick(64);
        let got = esp_soc::SocBus::take_ethernet_frames(&mut b);
        let mut want = zeroed.clone();
        want[24..26].copy_from_slice(&exp_ip.to_be_bytes());
        assert_eq!(got, vec![want], "CIC=1 inserts header checksum only");
        // CIC=0: untouched.
        let mut b = SocBus::new(0, [0; 6]);
        eth_setup(&mut b);
        esp_soc::SocBus::set_ethernet_relay(&mut b, true).unwrap();
        tx_ring(&mut b, &zeroed, 0);
        b.tick(64);
        assert_eq!(esp_soc::SocBus::take_ethernet_frames(&mut b), vec![zeroed]);
    }
    fn rx_ipv4_run(frame: &[u8], offload: bool) -> (u32, u32) {
        let mut b = SocBus::new(0, [0; 6]);
        eth_setup(&mut b);
        if offload { b.periph.write32(MAC, MAC_DUPLEX | MAC_RX | MAC_TX | MAC_RXIPCOFFLOAD); }
        esp_soc::SocBus::set_ethernet_relay(&mut b, true).unwrap();
        let desc = 0x3ffb_2000;
        let buf = 0x3ffb_3000;
        b.dma_write_word(desc, TDES_OWN);
        b.dma_write_word(desc + 4, 2048 | (1 << 14));
        b.dma_write_word(desc + 8, buf);
        b.dma_write_word(desc + 12, desc);
        b.dma_write_word(desc + 16, 0);
        b.periph.write32(DMA + DMA_RXBASE, desc);
        esp_soc::SocBus::receive_ethernet_frame(&mut b, frame).unwrap();
        b.tick(64);
        (b.dma_read_word(desc).unwrap(), b.dma_read_word(desc + 16).unwrap())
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
    fn rx_pause_frame_latches_quanta_and_counts() {
        let mut p = crate::periph::Peripherals::new([0; 6]);
        p.write32(0x3ff0_00cc, 1 << 14);
        p.write32(MAC, MAC_DUPLEX | MAC_RX | MAC_TX);
        p.write32(DMA + DMA_OPMODE, OP_RX_START | OP_TX_START);
        p.write32(MAC + MAC_FLOW, FC_RFCE); // decode enable (:106)
        let mut pause = vec![0u8; 60];
        pause[..6].copy_from_slice(&PAUSE_DST);
        pause[6..12].copy_from_slice(&[2, 0, 0, 0, 0, 1]);
        pause[12..14].copy_from_slice(&[0x88, 0x08]);
        pause[14..16].copy_from_slice(&[0, 1]); // PAUSE opcode
        pause[16..18].copy_from_slice(&37u16.to_be_bytes());
        assert!(p.emac.push_rx(&pause));
        assert_eq!(p.emac.pause_frames, 1);
        assert_eq!(p.emac.pause_quanta, 37);
        assert_eq!(p.read32(MAC + MAC_FLOW) >> 16, 37, "quanta latched into flow-control pause_time");
        // A plain data frame and a non-PAUSE control frame do not count.
        let mut data = vec![0xabu8; 60];
        data[..6].copy_from_slice(&[0xff; 6]);
        assert!(p.emac.push_rx(&data));
        let mut other = pause.clone();
        other[14..16].copy_from_slice(&[0, 2]);
        assert!(p.emac.push_rx(&other));
        assert_eq!(p.emac.pause_frames, 1);
        assert_eq!(p.emac.pause_quanta, 37);
    }

    #[test]
    fn pause_generation_rx_fifo_watermark_edge_and_fcbba() {
        let mut b = SocBus::new(0, [0; 6]);
        eth_setup(&mut b);
        esp_soc::SocBus::set_ethernet_relay(&mut b, true).unwrap();
        b.periph.write32(MAC + MAC_ADDR0HI, 0x0100);
        b.periph.write32(MAC + MAC_ADDR0LO, 2); // addr0 02:00:00:00:00:01 (PAUSE SA)
        // TFCE set, pause_time quanta sourced from gmacfc[31:16] (:112).
        b.periph.write32(MAC + MAC_FLOW, (0x1234 << 16) | FC_TFCE);
        let mut dummy = vec![0xabu8; 60];
        dummy[..6].copy_from_slice(&[0xff; 6]);
        for _ in 0..RX_PAUSE_ACTIVATE - 1 { assert!(b.periph.emac.push_rx(&dummy)); }
        b.tick(64);
        assert_eq!(b.periph.emac.pause_tx_frames, 0, "below activate watermark: no PAUSE");
        assert!(b.periph.emac.push_rx(&dummy)); // occupancy crosses RX_PAUSE_ACTIVATE
        b.tick(64);
        assert_eq!(b.periph.emac.pause_tx_frames, 1, "crossing emits exactly one PAUSE");
        assert_eq!((b.periph.read32(MAC + MAC_DEBUG) >> 8) & 0x3, 2, "mtlrffls: above activate (:126)");
        let got = esp_soc::SocBus::take_ethernet_frames(&mut b);
        assert_eq!(got.len(), 1);
        let f = &got[0];
        assert_eq!(f.len(), 60);
        assert_eq!(f[..6], PAUSE_DST, "dst 01:80:c2:00:00:01");
        assert_eq!(f[6..12], [2, 0, 0, 0, 0, 1], "SA = address0 (:217,223)");
        assert_eq!(f[12..14], [0x88, 0x08]);
        assert_eq!(f[14..16], [0, 1], "PAUSE opcode");
        assert_eq!(f[16..18], 0x1234u16.to_be_bytes(), "quanta = pause_time");
        b.tick(64);
        assert_eq!(b.periph.emac.pause_tx_frames, 1, "edge-triggered: no repeat above watermark");
        assert!(esp_soc::SocBus::take_ethernet_frames(&mut b).is_empty());
        // FCBBA (:104) initiates one PAUSE and self-clears after TX.
        let flow = b.periph.read32(MAC + MAC_FLOW);
        b.periph.write32(MAC + MAC_FLOW, flow | FC_FCBBA);
        b.tick(64);
        assert_eq!(b.periph.emac.pause_tx_frames, 2);
        assert_eq!(b.periph.read32(MAC + MAC_FLOW) & FC_FCBBA, 0, "FCBBA self-clears (:104)");
        let got = esp_soc::SocBus::take_ethernet_frames(&mut b);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0][16..18], 0x1234u16.to_be_bytes());
        // TFCE clear (:105): FCBBA must not transmit any Pause frame.
        let flow = b.periph.read32(MAC + MAC_FLOW);
        b.periph.write32(MAC + MAC_FLOW, (flow & !FC_TFCE) | FC_FCBBA);
        b.tick(64);
        assert_eq!(b.periph.emac.pause_tx_frames, 2, "TFCE=0 blocks generation");
        assert!(esp_soc::SocBus::take_ethernet_frames(&mut b).is_empty());
    }

    #[test]
    fn pause_rx_ignored_when_rfce_clear_and_upfd_unicast() {
        let mut p = crate::periph::Peripherals::new([0; 6]);
        p.write32(0x3ff0_00cc, 1 << 14);
        p.write32(MAC, MAC_DUPLEX | MAC_RX | MAC_TX);
        p.write32(DMA + DMA_OPMODE, OP_RX_START | OP_TX_START);
        p.write32(MAC + MAC_ADDR0HI, 0x0100);
        p.write32(MAC + MAC_ADDR0LO, 2);
        p.write32(MAC + MAC_FLOW, FC_TFCE); // RFCE=0: decode disabled (:106)
        let mk = |dst: [u8; 6], q: u16| {
            let mut f = vec![0u8; 60];
            f[..6].copy_from_slice(&dst);
            f[6..12].copy_from_slice(&[2, 0, 0, 0, 0, 9]);
            f[12..14].copy_from_slice(&[0x88, 0x08]);
            f[14..16].copy_from_slice(&[0, 1]);
            f[16..18].copy_from_slice(&q.to_be_bytes());
            f
        };
        assert!(p.emac.push_rx(&mk(PAUSE_DST, 37)));
        assert_eq!(p.emac.pause_frames, 0, "RFCE=0: PAUSE ignored (no count)");
        assert_eq!(p.emac.pause_quanta, 0, "RFCE=0: no holdoff latched");
        assert_eq!(p.read32(MAC + MAC_FLOW) >> 16, 0);
        // RFCE set: multicast PAUSE decodes and latches.
        p.write32(MAC + MAC_FLOW, FC_TFCE | FC_RFCE);
        assert!(p.emac.push_rx(&mk(PAUSE_DST, 37)));
        assert_eq!(p.emac.pause_frames, 1);
        assert_eq!(p.emac.pause_quanta, 37);
        // Unicast-to-addr0 PAUSE only with UPFD (:107).
        assert!(p.emac.push_rx(&mk([2, 0, 0, 0, 0, 1], 9)));
        assert_eq!(p.emac.pause_frames, 1, "UPFD=0: unicast PAUSE ignored");
        assert_eq!(p.emac.pause_quanta, 37);
        p.write32(MAC + MAC_FLOW, FC_TFCE | FC_RFCE | FC_UPFD);
        assert!(p.emac.push_rx(&mk([2, 0, 0, 0, 0, 1], 9)));
        assert_eq!(p.emac.pause_frames, 2, "UPFD=1: unicast PAUSE decodes");
        assert_eq!(p.emac.pause_quanta, 9);
    }

    fn pmt_periph(enable: bool) -> crate::periph::Peripherals {
        let mut p = crate::periph::Peripherals::new([0; 6]);
        p.write32(0x3ff0_00cc, 1 << 14);
        p.write32(MAC, MAC_DUPLEX | MAC_RX | MAC_TX);
        p.write32(DMA + DMA_OPMODE, OP_RX_START | OP_TX_START);
        p.write32(MAC + MAC_ADDR0HI, 0x0100);
        p.write32(MAC + MAC_ADDR0LO, 2); // addr0 = 02:00:00:00:00:01
        if enable { p.write32(MAC + MAC_PMT_CSR, PMT_PWRDN | PMT_MGKPKTEN); }
        p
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
        let mut p = pmt_periph(true);
        assert!(p.emac.push_rx(&magic_frame(own, 16)));
        assert_eq!(p.emac.pmt_magic_frames, 1);
        assert_ne!(p.read32(MAC + MAC_INTS) & INTS_PMTINTS, 0, "emacints.pmtints");
        assert_ne!(p.read32(DMA + DMA_STATUS) & DMA_PMT_INT, 0, "dmastatus.pmt_int bit28");
        assert_ne!(p.read32(MAC + MAC_PMT_CSR) & PMT_MGKPRCVD, 0, "mgkprcvd wake latch");
        assert_eq!(p.read32(MAC + MAC_PMT_CSR) & PMT_MGKPRCVD, 0, "clear-on-read");
        assert_eq!(p.read32(MAC + MAC_INTS) & INTS_PMTINTS, 0, "pmtints drained");
        assert_eq!(p.read32(DMA + DMA_STATUS) & DMA_PMT_INT, 0, "pmt_int drained");
        // 15 repeats and a foreign dst do not trigger; nor does disabled mgkpkten.
        // pwrdwn consumes only a latched wake frame: non-wake pushes under
        // pwrdwn drop (false); with mgkpkten disabled (pwrdwn=0) the addr0
        // unicast passes the DA filter and queues (true).
        for (dst, reps, en) in [(own, 15usize, true), ([2, 0, 0, 0, 0, 2], 16, true), (own, 16, false)] {
            let mut p = pmt_periph(en);
            assert_eq!(p.emac.push_rx(&magic_frame(dst, reps)), dst == own && (!en || reps == 16));
            assert_eq!(p.emac.pmt_magic_frames, 0);
            assert_eq!(p.read32(MAC + MAC_PMT_CSR) & PMT_MGKPRCVD, 0);
            assert_eq!(p.read32(MAC + MAC_INTS) & INTS_PMTINTS, 0);
            assert_eq!(p.read32(DMA + DMA_STATUS) & DMA_PMT_INT, 0);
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
    fn wakeup_periph() -> crate::periph::Peripherals {
        let mut p = crate::periph::Peripherals::new([0; 6]);
        p.write32(0x3ff0_00cc, 1 << 14);
        p.write32(MAC, MAC_DUPLEX | MAC_RX | MAC_TX);
        p.write32(DMA + DMA_OPMODE, OP_RX_START | OP_TX_START);
        p.write32(MAC + MAC_ADDR0HI, 0x0100);
        p.write32(MAC + MAC_ADDR0LO, 2); // addr0 = 02:00:00:00:00:01
        p.write32(MAC + MAC_PMT_CSR, PMT_PWRDN | PMT_RWKPKTEN | PMT_RWKFILTRST); // RWKPTR:=0
        p
    }
    /// Program filter 0 via the RWKPTR window (ptr0..7 successive RWUFFR writes).
    fn program_filter0(p: &mut crate::periph::Peripherals, mask: u32, offset: u32, ctrl: u32, crc: u16) {
        for v in [mask, 0, 0, 0, ctrl, offset, crc as u32, 0] { p.write32(MAC + MAC_PMT_RWUFFR, v); }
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
        let mut p = wakeup_periph();
        assert_eq!((p.read32(MAC + MAC_PMT_CSR) >> PMT_RWKPTR_SHIFT) & 0x1f, 0, "rwkfiltrst reset the window (:154)");
        p.write32(MAC + MAC_PMT_RWUFFR, 0x8000_0007); // ptr0 mask, MSB must be zero (:140)
        assert_eq!(p.read32(MAC + MAC_PMT_RWUFFR), 0, "window advanced to ptr1 (zero)");
        assert_eq!((p.read32(MAC + MAC_PMT_CSR) >> PMT_RWKPTR_SHIFT) & 0x1f, 1, "ptr auto-increments per write (reads do not)");
        p.write32(MAC + MAC_PMT_CSR, PMT_PWRDN | PMT_RWKPKTEN | PMT_RWKFILTRST);
        assert_eq!(p.read32(MAC + MAC_PMT_RWUFFR), 7, "ptr0 readback: bit31 dropped on store");
        assert_eq!(p.read32(MAC + MAC_PMT_CSR) & PMT_RWKFILTRST, 0, "rwkfiltrst self-clears");
    }
    #[test]
    fn remote_wakeup_crc_filter_mask_addrtype_and_gates() {
        let pat = [0xde, 0xad, 0xbe, 0xef];
        let crc = t_wakeup_crc(&pat[..3]); // mask j0..2 over offset 14
        let uni = [2, 0, 0, 0, 0, 2];
        // Pattern match (unicast lane): latches rwkprcvd + pmtints + pmt_int.
        let mut p = wakeup_periph();
        program_filter0(&mut p, 0b111, 14, 1, crc); // lane0: enable=1, addr-type=unicast
        assert_eq!((p.read32(MAC + MAC_PMT_CSR) >> PMT_RWKPTR_SHIFT) & 0x1f, 7, "window saturates at ptr7");
        assert!(p.emac.push_rx(&wake_frame(uni, pat)));
        assert_eq!(p.emac.pmt_wakeup_frames, 1);
        assert_ne!(p.read32(MAC + MAC_INTS) & INTS_PMTINTS, 0, "pmtints via shared PMT path (:189)");
        assert_ne!(p.read32(DMA + DMA_STATUS) & DMA_PMT_INT, 0, "dmastatus.pmt_int");
        assert_ne!(p.read32(MAC + MAC_PMT_CSR) & PMT_RWKPRCVD, 0, "rwkprcvd latch (:148)");
        assert_eq!(p.read32(MAC + MAC_PMT_CSR) & PMT_RWKPRCVD, 0, "clear-on-read drains it");
        assert_eq!(p.read32(MAC + MAC_INTS) & INTS_PMTINTS, 0);
        // Mask honored: byte at offset+3 is unmasked (j3 clear) so changing it still matches.
        let mut p = wakeup_periph();
        program_filter0(&mut p, 0b111, 14, 1, crc);
        assert!(p.emac.push_rx(&wake_frame(uni, [0xde, 0xad, 0xbe, 0x00])));
        assert_eq!(p.emac.pmt_wakeup_frames, 1, "unmasked byte variation still matches");
        // Non-match: a masked byte differs -> CRC differs -> no latch.
        let mut p = wakeup_periph();
        program_filter0(&mut p, 0b111, 14, 1, crc);
        assert!(!p.emac.push_rx(&wake_frame(uni, [0xde, 0xae, 0xbe, 0xef])), "pwrdwn drops non-wake frames (:143)");
        assert_eq!(p.emac.pmt_wakeup_frames, 0);
        assert_eq!(p.read32(MAC + MAC_PMT_CSR) & PMT_RWKPRCVD, 0);
        // Address-type lane: multicast-only filter ignores unicast, accepts multicast.
        let mut p = wakeup_periph();
        program_filter0(&mut p, 0b111, 14, 1 | (1 << 3), crc);
        assert!(!p.emac.push_rx(&wake_frame(uni, pat)), "pwrdwn drop: lane ignores unicast");
        assert_eq!(p.emac.pmt_wakeup_frames, 0, "multicast-only lane ignores unicast (:140)");
        assert!(p.emac.push_rx(&wake_frame([1, 0, 0, 0, 0, 2], pat)));
        assert_eq!(p.emac.pmt_wakeup_frames, 1, "multicast lane accepts multicast dst");
        // rwkpkten gate (:145): filter match without the enable does not latch.
        let mut p = wakeup_periph();
        program_filter0(&mut p, 0b111, 14, 1, crc);
        p.write32(MAC + MAC_PMT_CSR, PMT_PWRDN); // rwkpkten=0
        assert!(!p.emac.push_rx(&wake_frame(uni, pat)), "pwrdwn drop: no wake latch");
        assert_eq!(p.emac.pmt_wakeup_frames, 0, "rwkpkten=0 blocks wakeup events");
        // glblucast (:150): any addr0 unicast is a wakeup frame, filters disabled.
        let mut p = wakeup_periph();
        p.write32(MAC + MAC_PMT_CSR, PMT_PWRDN | PMT_RWKPKTEN | PMT_GLBLUCAST);
        assert!(p.emac.push_rx(&wake_frame([2, 0, 0, 0, 0, 1], pat)));
        assert_eq!(p.emac.pmt_wakeup_frames, 1, "glblucast addr0 unicast wakes");
        assert_ne!(p.read32(MAC + MAC_PMT_CSR) & PMT_RWKPRCVD, 0);
        assert!(!p.emac.push_rx(&wake_frame(uni, pat)), "pwrdwn drop: foreign unicast does not wake");
        assert_eq!(p.emac.pmt_wakeup_frames, 1, "foreign unicast is not glblucast for addr0");
    }

    #[test]
    fn lpi_storage_pls_compose_and_timers_storage() {
        let mut p = crate::periph::Peripherals::new([0; 6]);
        // lpien bit16 + lpitxa bit19 storage; pls bit17 follows the link seam.
        p.write32(MAC + MAC_LPI_CSR, (1 << 16) | (1 << 19));
        let v = p.read32(MAC + MAC_LPI_CSR);
        assert_eq!(v & ((1 << 16) | (1 << 19)), (1 << 16) | (1 << 19));
        assert_ne!(v & LPI_PLS, 0, "link seeded up");
        assert!(p.emac.set_phy_link(false));
        assert_eq!(p.read32(MAC + MAC_LPI_CSR) & LPI_PLS, 0, "pls drops with link");
        assert!(p.emac.set_phy_link(true));
        assert_ne!(p.read32(MAC + MAC_LPI_CSR) & LPI_PLS, 0);
        // TW/LS timers register: storage (entry/exit timing in lpi_step tests below).
        p.write32(MAC + MAC_LPI_TIMERS, 0x03e8_1234);
        assert_eq!(p.read32(MAC + MAC_LPI_TIMERS), 0x03e8_1234);
    }

    #[test]
    fn lpi_entry_after_ls_idle_steps_and_exit_on_rx_activity() {
        let mut b = SocBus::new(0, [0; 6]);
        eth_setup(&mut b);
        // LS=3 (ms field :179), TW=2 (us field :178); 1 eth_step = 1 count unit.
        b.periph.write32(MAC + MAC_LPI_TIMERS, (3 << 16) | 2);
        b.periph.write32(MAC + MAC_LPI_CSR, LPI_LPIEN);
        b.tick(64);
        b.tick(64);
        let v = b.periph.read32(MAC + MAC_LPI_CSR);
        assert_eq!(v & LPI_TLPIST, 0, "no LPI before the LS terminal count");
        assert_ne!(v & LPI_PLS, 0, "pls: link up (PHY gate :169,179)");
        b.tick(64); // 3rd idle step reaches LS -> TX LPI entry
        assert_ne!(b.periph.read32(MAC + MAC_INTS) & INTS_LPIIS, 0, "emacints.lpiis (:196)");
        let v = b.periph.read32(MAC + MAC_LPI_CSR);
        assert_ne!(v & LPI_TLPIST, 0, "tlpist: transmitting LPI pattern (:165)");
        assert_ne!(v & LPI_TLPIEN, 0, "tlpien entry latch (:160)");
        // RX activity exits TX LPI; tlpiex only after TW=2 further steps (:161).
        let mut frame = vec![0xabu8; 60];
        frame[..6].copy_from_slice(&[0xff; 6]);
        assert!(b.periph.emac.push_rx(&frame));
        b.tick(64);
        let v = b.periph.read32(MAC + MAC_LPI_CSR);
        assert_eq!(v & LPI_TLPIST, 0, "exit on RX activity");
        assert_eq!(v & LPI_TLPIEX, 0, "TW countdown running");
        b.tick(64);
        assert_eq!(b.periph.read32(MAC + MAC_LPI_CSR) & LPI_TLPIEX, 0);
        b.tick(64);
        assert_ne!(b.periph.read32(MAC + MAC_LPI_CSR) & LPI_TLPIEX, 0, "tlpiex after TW expiry (:161)");
        assert_eq!(b.periph.read32(MAC + MAC_LPI_CSR) & LPI_TLPIEX, 0, "clear-on-read (:161)");
    }

    #[test]
    fn lpi_link_gate_and_exit_when_lpien_cleared() {
        let mut b = SocBus::new(0, [0; 6]);
        eth_setup(&mut b);
        b.periph.write32(MAC + MAC_LPI_TIMERS, (2 << 16) | 1); // LS=2, TW=1
        b.periph.write32(MAC + MAC_LPI_CSR, LPI_LPIEN);
        assert!(b.set_phy_link(false));
        b.tick(64);
        b.tick(64);
        b.tick(64);
        let v = b.periph.read32(MAC + MAC_LPI_CSR);
        assert_eq!(v & LPI_PLS, 0, "pls drops with link (:169)");
        assert_eq!(v & LPI_TLPIST, 0, "LS requires link up, no LPI pattern (:179)");
        assert!(b.set_phy_link(true));
        b.tick(64);
        b.tick(64); // LS terminal reached with link up
        assert_ne!(b.periph.read32(MAC + MAC_INTS) & INTS_LPIIS, 0);
        assert_ne!(b.periph.read32(MAC + MAC_LPI_CSR) & LPI_TLPIST, 0);
        // Clearing lpien exits; tlpiex after TW=1 step (:161).
        b.periph.write32(MAC + MAC_LPI_CSR, 0);
        b.tick(64);
        let v = b.periph.read32(MAC + MAC_LPI_CSR);
        assert_eq!(v & LPI_TLPIST, 0, "lpien clear exits TX LPI (:168)");
        assert_eq!(v & LPI_TLPIEX, 0, "TW=1 not yet expired");
        b.tick(64);
        assert_ne!(b.periph.read32(MAC + MAC_LPI_CSR) & LPI_TLPIEX, 0);
    }

    #[test]
    fn lpi_tx_activity_exit_clears_lpien_when_lpitxa() {
        let mut b = SocBus::new(0, [0; 6]);
        eth_setup(&mut b);
        esp_soc::SocBus::set_ethernet_relay(&mut b, true).unwrap();
        b.periph.write32(MAC + MAC_LPI_TIMERS, 1 << 16); // LS=1, TW=0
        b.periph.write32(MAC + MAC_LPI_CSR, LPI_LPIEN | LPI_LPITXA);
        b.tick(64); // first idle step reaches LS=1 -> entry
        assert_ne!(b.periph.read32(MAC + MAC_LPI_CSR) & LPI_TLPIST, 0);
        let frame: Vec<u8> = (0..60u8).map(|i| i.wrapping_mul(7).wrapping_add(1)).collect();
        tx_ring(&mut b, &frame, 0);
        b.tick(64); // TX delivers the frame, then LPI post-step exits
        let v = b.periph.read32(MAC + MAC_LPI_CSR);
        assert_eq!(v & LPI_TLPIST, 0, "exit on TX activity");
        assert_eq!(v & LPI_LPIEN, 0, "lpien cleared on TX-activity exit with LPITXA (:168)");
        assert_ne!(v & LPI_TLPIEX, 0, "TW=0 completes tlpiex on the exit step");
        assert_eq!(esp_soc::SocBus::take_ethernet_frames(&mut b), vec![frame]);
    }

    #[test]
    fn pause_release_edge_emits_one_zero_quanta_and_tfce_dzpq_suppress() {
        // Watermark bus: assert, drain rx_in below DEACTIVATE, release edge.
        let mut b = SocBus::new(0, [0; 6]);
        eth_setup(&mut b);
        esp_soc::SocBus::set_ethernet_relay(&mut b, true).unwrap();
        b.periph.write32(MAC + MAC_FLOW, (10 << 16) | FC_TFCE); // dzpq clear (:110)
        let mut dummy = vec![0xabu8; 60];
        dummy[..6].copy_from_slice(&[0xff; 6]);
        for _ in 0..RX_PAUSE_ACTIVATE { assert!(b.periph.emac.push_rx(&dummy)); }
        b.tick(64);
        assert_eq!(b.periph.emac.pause_tx_frames, 1, "activate edge emits PAUSE");
        assert_eq!(b.periph.emac.plt_left, 6, "PLT=0: PT(10)-4 scheduled (:108)");
        let got = esp_soc::SocBus::take_ethernet_frames(&mut b);
        assert_eq!(got[0][16..18], 10u16.to_be_bytes());
        // Release: occupancy dropped below DEACTIVATE (free > 2*num/3 side).
        b.periph.emac.rx_in.clear();
        b.tick(64);
        assert_eq!(b.periph.emac.pause_tx_frames, 2, "release edge emits de-assert");
        let got = esp_soc::SocBus::take_ethernet_frames(&mut b);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0][..6], PAUSE_DST);
        assert_eq!(got[0][16..18], 0u16.to_be_bytes(), "zero-quanta de-assert (:110)");
        b.tick(64);
        assert_eq!(b.periph.emac.pause_tx_frames, 2, "once per release crossing");
        // TFCE clear suppresses generation entirely (:105).
        let mut b = SocBus::new(0, [0; 6]);
        eth_setup(&mut b);
        esp_soc::SocBus::set_ethernet_relay(&mut b, true).unwrap();
        b.periph.write32(MAC + MAC_FLOW, (10 << 16) | FC_TFCE);
        for _ in 0..RX_PAUSE_ACTIVATE { assert!(b.periph.emac.push_rx(&dummy)); }
        b.tick(64);
        assert_eq!(b.periph.emac.pause_tx_frames, 1);
        let _ = esp_soc::SocBus::take_ethernet_frames(&mut b);
        b.periph.write32(MAC + MAC_FLOW, 10 << 16); // TFCE clear
        b.periph.emac.rx_in.clear();
        b.tick(64);
        assert_eq!(b.periph.emac.pause_tx_frames, 1, "TFCE=0 suppresses zero-quanta frame");
        assert!(esp_soc::SocBus::take_ethernet_frames(&mut b).is_empty());
        // dzpq set disables automatic zero-quanta generation (:110).
        let mut b = SocBus::new(0, [0; 6]);
        eth_setup(&mut b);
        esp_soc::SocBus::set_ethernet_relay(&mut b, true).unwrap();
        b.periph.write32(MAC + MAC_FLOW, (10 << 16) | FC_TFCE | FC_DZPQ);
        for _ in 0..RX_PAUSE_ACTIVATE { assert!(b.periph.emac.push_rx(&dummy)); }
        b.tick(64);
        assert_eq!(b.periph.emac.pause_tx_frames, 1, "dzpq does not block asserted PAUSE");
        let _ = esp_soc::SocBus::take_ethernet_frames(&mut b);
        b.periph.emac.rx_in.clear();
        b.tick(64);
        assert_eq!(b.periph.emac.pause_tx_frames, 1, "dzpq=1: no zero-quanta de-assert");
        assert!(esp_soc::SocBus::take_ethernet_frames(&mut b).is_empty());
    }

    #[test]
    fn pause_plt_retransmit_after_pt_minus_offset_steps() {
        let mut b = SocBus::new(0, [0; 6]);
        eth_setup(&mut b);
        esp_soc::SocBus::set_ethernet_relay(&mut b, true).unwrap();
        b.periph.write32(MAC + MAC_FLOW, (10 << 16) | FC_TFCE); // PLT=2'b00: PT-4 (:108)
        let mut dummy = vec![0xabu8; 60];
        dummy[..6].copy_from_slice(&[0xff; 6]);
        for _ in 0..RX_PAUSE_ACTIVATE { assert!(b.periph.emac.push_rx(&dummy)); }
        b.tick(64);
        assert_eq!(b.periph.emac.pause_tx_frames, 1);
        assert_eq!(b.periph.emac.plt_left, 6);
        for _ in 0..5 { b.tick(64); }
        assert_eq!(b.periph.emac.pause_tx_frames, 1, "no retransmit before PT-4 threshold");
        b.tick(64); // 6th countdown step reaches the threshold
        assert_eq!(b.periph.emac.pause_tx_frames, 2, "one automatic PLT retransmit (:108)");
        let got = esp_soc::SocBus::take_ethernet_frames(&mut b);
        assert_eq!(got.len(), 2);
        assert_eq!(got[1][16..18], 10u16.to_be_bytes(), "retransmit carries pause_time again");
        b.tick(64);
        b.tick(64);
        assert_eq!(b.periph.emac.pause_tx_frames, 2, "one retransmit per generation (named simplification)");
    }

    #[test]
    fn lpi_rx_pattern_entry_after_ls_idle_and_exit_on_activity() {
        let mut b = SocBus::new(0, [0; 6]);
        eth_setup(&mut b);
        // LS=3, TW=2 (fields :178-179); lpien stays clear: RX detect is not TX-gated.
        b.periph.write32(MAC + MAC_LPI_TIMERS, (3 << 16) | 2);
        b.tick(64);
        b.tick(64);
        assert_eq!(b.periph.read32(MAC + MAC_LPI_CSR) & LPI_RLPIST, 0, "no RX LPI before LS terminal count");
        b.tick(64); // 3rd RX-idle step: partner pattern assumed -> RX LPI entry
        assert_ne!(b.periph.read32(MAC + MAC_INTS) & INTS_LPIIS, 0, "lpiis covers RX entry (:196)");
        let v = b.periph.read32(MAC + MAC_LPI_CSR);
        assert_ne!(v & LPI_RLPIST, 0, "rlpist: receiving LPI pattern (:166)");
        assert_ne!(v & LPI_RLPIEN, 0, "rlpien entry latch (:162)");
        assert_eq!(v & LPI_TLPIST, 0, "lpien clear: no TX LPI pattern (:168)");
        // RX activity exits; rlpiex only after TW=2 further steps (:163).
        let mut frame = vec![0xabu8; 60];
        frame[..6].copy_from_slice(&[0xff; 6]);
        assert!(b.periph.emac.push_rx(&frame));
        b.tick(64);
        let v = b.periph.read32(MAC + MAC_LPI_CSR);
        assert_eq!(v & LPI_RLPIST, 0, "pattern stop on RX activity");
        assert_eq!(v & LPI_RLPIEX, 0, "TW countdown running");
        b.tick(64);
        assert_eq!(b.periph.read32(MAC + MAC_LPI_CSR) & LPI_RLPIEX, 0);
        b.tick(64);
        assert_ne!(b.periph.read32(MAC + MAC_LPI_CSR) & LPI_RLPIEX, 0, "rlpiex after TW expiry (:163)");
        assert_eq!(b.periph.read32(MAC + MAC_LPI_CSR) & LPI_RLPIEX, 0, "clear-on-read (:163)");
        // Re-enter, then link loss exits the RX pattern state.
        b.tick(64);
        b.tick(64);
        b.tick(64);
        assert_ne!(b.periph.read32(MAC + MAC_LPI_CSR) & LPI_RLPIST, 0, "re-entered RX LPI");
        assert!(b.set_phy_link(false));
        b.tick(64);
        assert_eq!(b.periph.read32(MAC + MAC_LPI_CSR) & LPI_RLPIST, 0, "link loss exits RX LPI (pls :169)");
    }

    #[test]
    fn pwrdwn_drops_normal_frames_but_magic_wake_consumed() {
        let own = [2, 0, 0, 0, 0, 1];
        let frame = |dst: [u8; 6]| { let mut f = vec![0xabu8; 60]; f[..6].copy_from_slice(&dst); f };
        let mut p = pmt_periph(true); // PWRDN|MGKPKTEN, addr0 = own
        assert!(!p.emac.push_rx(&frame(own)), "pwrdwn drops a normal addr0 unicast (:143)");
        assert!(!p.emac.push_rx(&frame([0xff; 6])), "pwrdwn drops broadcast too");
        assert!(p.emac.rx_in.is_empty(), "dropped frames never queue");
        assert_eq!(p.emac.pmt_magic_frames, 0);
        assert!(p.emac.push_rx(&magic_frame(own, 16)), "magic wake frame consumed under pwrdwn");
        assert_eq!(p.emac.pmt_magic_frames, 1, "PMT path still triggers");
        assert!(p.emac.rx_in.is_empty(), "wake frame consumed, not queued");
        // Clearing pwrdwn resumes normal reception (addr0 unicast queues).
        p.write32(MAC + MAC_PMT_CSR, PMT_MGKPKTEN);
        assert!(p.emac.push_rx(&frame(own)));
        assert_eq!(p.emac.rx_in.len(), 1);
    }

    #[test]
    fn da_filter_addr3_accepted_foreign_unicast_dropped_and_promiscuous() {
        let mut p = pmt_periph(false); // addr0 = 02:00:00:00:00:01, pwrdwn=0, gmacff=0
        let frame = |dst: [u8; 6]| { let mut f = vec![0xabu8; 60]; f[..6].copy_from_slice(&dst); f[12] = 0x08; f[13] = 0x00; f };
        let own = [2, 0, 0, 0, 0, 1];
        let a3 = [2, 0, 0, 0, 0, 3];
        let foreign = [2, 0, 0, 0, 0, 9];
        assert!(p.emac.push_rx(&frame(own)), "addr0 unicast accepted");
        assert!(!p.emac.push_rx(&frame(a3)), "addr3 not yet programmed: dropped");
        // Program addr3 (hi 0x58 = 0x48+2*8, lo 0x5c :224) with enable bit31 (:21).
        p.write32(MAC + 0x58, (1 << 31) | 0x0300);
        p.write32(MAC + 0x5c, 2);
        assert!(p.emac.push_rx(&frame(a3)), "addr3 unicast accepted");
        let queued = p.emac.rx_in.len();
        assert!(!p.emac.push_rx(&frame(foreign)), "foreign unicast dropped");
        assert_eq!(p.emac.rx_in.len(), queued);
        assert!(p.emac.push_rx(&frame([0xff; 6])), "broadcast passes (dbf clear :67)");
        // Mask byte control (:19): bit29 masks the last address byte (HIGH[15:8]).
        p.write32(MAC + 0x58, (1 << 31) | (1 << 29) | 0x0300);
        assert!(p.emac.push_rx(&frame([2, 0, 0, 0, 0, 0x77])), "masked last byte still matches addr3");
        // Clearing enable removes the entry (:21).
        p.write32(MAC + 0x58, 0x0300);
        assert!(!p.emac.push_rx(&frame(a3)), "disabled addr3 no longer matches");
        // Promiscuous pmode (:62) passes foreign unicast again.
        p.write32(MAC + MAC_FF, FF_PMODE);
        assert!(p.emac.push_rx(&frame(foreign)), "pmode passes all frames (:62)");
        // Receive-all bit31 (:78) likewise with pmode clear.
        p.write32(MAC + MAC_FF, FF_RECEIVE_ALL);
        assert!(p.emac.push_rx(&frame(foreign)), "receive_all passes all frames (:78)");
    }

    #[test]
    fn sa_filter_safe_match_foreign_drop_mask_saif_inverse_and_pmode() {
        let mut p = pmt_periph(false); // addr0 = 02:00:00:00:00:01, pwrdwn=0, gmacff=0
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
        // safe=0 (reset/IDF init, emac_hal.c:128): SA is not compared, all pass (:70).
        assert!(p.emac.push_rx(&frame(sa_foreign)), "safe=0 forwards foreign SA (:70)");
        // Program SA-role addr1 (hi 0x48 = 0x48+0*8, lo 0x4c :224): enable
        // bit31 (:21) + source_address bit30 (:20), SA = 02:00:00:00:00:07.
        p.write32(MAC + 0x48, (1 << 31) | (1 << 30) | 0x0700);
        p.write32(MAC + 0x4c, 2);
        assert!(p.emac.push_rx(&frame(sa_foreign)), "safe still 0: programmed SA not yet enforced");
        // safe=1 (:70): match passes, foreign drops.
        p.write32(MAC + MAC_FF, FF_SAFE);
        assert!(p.emac.push_rx(&frame(sa_ok)), "SA match passes with safe=1 (:70)");
        let queued = p.emac.rx_in.len();
        assert!(!p.emac.push_rx(&frame(sa_foreign)), "foreign SA dropped with safe=1 (:70)");
        assert_eq!(p.emac.rx_in.len(), queued);
        // Mask byte control (:19): bit29 masks the last SA byte (HIGH[15:8]).
        p.write32(MAC + 0x48, (1 << 31) | (1 << 30) | (1 << 29) | 0x0700);
        assert!(p.emac.push_rx(&frame([2, 0, 0, 0, 0, 0x77])), "masked last SA byte still matches (:19)");
        assert!(!p.emac.push_rx(&frame([3, 0, 0, 0, 0, 7])), "unmasked SA byte mismatch drops");
        // saif=1 (:69): inverse — matches are marked failing, foreign passes.
        // Clear the mask bit first so sa_foreign differs in a compared byte.
        p.write32(MAC + 0x48, (1 << 31) | (1 << 30) | 0x0700);
        p.write32(MAC + MAC_FF, FF_SAFE | FF_SAIF);
        assert!(!p.emac.push_rx(&frame(sa_ok)), "saif=1: SA match marked failing (:69)");
        assert!(p.emac.push_rx(&frame([2, 0, 0, 0, 0, 0x77])), "saif=1: byte that no longer matches passes (:69)");
        assert!(p.emac.push_rx(&frame(sa_foreign)), "saif=1: foreign SA passes (:69)");
        // saif alone (safe=0) forwards regardless (:70).
        p.write32(MAC + MAC_FF, FF_SAIF);
        assert!(p.emac.push_rx(&frame(sa_ok)), "safe=0 forwards even SA matches (:70)");
        // Clearing source_address makes addr1 a DA entry: no longer an SA
        // register, so with safe=1 nothing matches SA and frames drop.
        p.write32(MAC + 0x48, (1 << 31) | (1 << 24) | 0x0700);
        p.write32(MAC + MAC_FF, FF_SAFE);
        assert!(!p.emac.push_rx(&frame(sa_ok)), "DA-role entry is not an SA register (:20)");
        // pmode passes irrespective of SA (:62) even with safe=1.
        p.write32(MAC + MAC_FF, FF_SAFE | FF_PMODE);
        assert!(p.emac.push_rx(&frame(sa_foreign)), "pmode passes foreign SA (:62)");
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
        let mut p = pmt_periph(false); // addr0 = 02:00:00:00:00:01, gmacff=0, hash=0
        let frame = |dst: [u8; 6], ether: [u8; 2]| {
            let mut f = vec![0xabu8; 60];
            f[..6].copy_from_slice(&dst);
            f[6..12].copy_from_slice(&[2, 0, 0, 0, 0, 1]);
            f[12..14].copy_from_slice(&ether);
            f
        };
        let data = |dst: [u8; 6]| frame(dst, [0x08, 0x00]);
        // Default (pam/HMC clear, no perfect match): multicast dropped.
        assert!(!p.emac.push_rx(&data(mdns)), "foreign multicast dropped by default");
        // HMC set, table zero: still dropped; setting the sourced bit in
        // the sourced word accepts; clearing drops again.
        p.write32(MAC + MAC_FF, FF_HMC);
        assert!(!p.emac.push_rx(&data(mdns)), "HMC on, hash bit clear: dropped (dwmac1000.h:135)");
        p.write32(MAC + MAC_HASH_HIGH, 1 << 16);
        assert_eq!(p.read32(MAC + MAC_HASH_HIGH), 1 << 16, "HASH_HIGH 0x08 storage (dwmac1000.h:16)");
        assert!(p.emac.push_rx(&data(mdns)), "HMC on, HIGH bit16 set: mDNS accepted");
        p.write32(MAC + MAC_HASH_HIGH, 0);
        assert!(!p.emac.push_rx(&data(mdns)), "hash bit cleared: dropped again");
        // LOW word carries bits 0..32 (dwmac1000_core.c:180,122-123).
        p.write32(MAC + MAC_HASH_LOW, 1 << 1);
        assert_eq!(p.read32(MAC + MAC_HASH_LOW), 1 << 1, "HASH_LOW 0x0c storage (dwmac1000.h:17)");
        assert!(p.emac.push_rx(&data(v6all)), "HMC on, LOW bit1 set: IPv6 all-nodes accepted");
        assert!(!p.emac.push_rx(&data(mdns)), "LOW bit does not accept HIGH-bit address");
        // pam (:66) passes all multicast with the table cleared.
        p.write32(MAC + MAC_HASH_LOW, 0);
        p.write32(MAC + MAC_FF, FF_PAM);
        assert!(p.emac.push_rx(&data(mdns)), "pam passes all multicast (:66)");
        // Perfect match: program DA-role addr2 (hi 0x50, lo 0x54 :224) to
        // the mDNS address; accepted with pam/HMC clear.
        p.write32(MAC + MAC_FF, 0);
        // IDF emac_ll_add_addr_filter encoding (emac_ll.h:401-408):
        // hi=(a5<<8)|a4, lo=(a3<<24)|(a2<<16)|(a1<<8)|a0 (cf. da_filter test).
        p.write32(MAC + 0x50, (1 << 31) | 0xfb00);
        p.write32(MAC + 0x54, 0x005e_0001);
        assert!(p.emac.push_rx(&data(mdns)), "perfect multicast match accepted");
        // Masking byte0 (bit24, :19) accepts any odd first byte.
        p.write32(MAC + 0x50, (1 << 31) | (1 << 24) | 0xfb00);
        assert!(p.emac.push_rx(&data([0x03, 0x00, 0x5e, 0x00, 0x00, 0xfb])), "masked group multicast accepted (:19)");
        // Disabling addr2 removes the perfect match again.
        p.write32(MAC + 0x50, 0xfb00);
        assert!(!p.emac.push_rx(&data(mdns)), "disabled entry: multicast dropped again");
        // daif (:65) covers multicast: inverse of the hash result.
        p.write32(MAC + MAC_FF, FF_HMC | FF_DAIF);
        p.write32(MAC + MAC_HASH_HIGH, 1 << 16);
        assert!(!p.emac.push_rx(&data(mdns)), "daif=1: hash-matched multicast marked failing (:65)");
        p.write32(MAC + MAC_HASH_HIGH, 0);
        assert!(p.emac.push_rx(&data(mdns)), "daif=1: hash-unmatched multicast passes (:65)");
        // daif unicast pin (pre-existing behaviour): inverse perfect match.
        let own = data([2, 0, 0, 0, 0, 1]);
        let foreign_uni = data([2, 0, 0, 0, 0, 9]);
        assert!(!p.emac.push_rx(&own), "daif=1: addr0 unicast marked failing (:65)");
        assert!(p.emac.push_rx(&foreign_uni), "daif=1: foreign unicast passes (:65)");
        // Broadcast path unchanged: dbf decides even with pam/HMC/table on.
        p.write32(MAC + MAC_FF, FF_PAM | FF_HMC);
        p.write32(MAC + MAC_HASH_HIGH, 0xffff_ffff);
        p.write32(MAC + MAC_HASH_LOW, 0xffff_ffff);
        assert!(p.emac.push_rx(&data([0xff; 6])), "broadcast passes with dbf clear (:67)");
        p.write32(MAC + MAC_FF, FF_PAM | FF_HMC | FF_DBF);
        assert!(!p.emac.push_rx(&data([0xff; 6])), "dbf blocks broadcast regardless (:67)");
        // Control frames bypass the DA stage (PAUSE behaviour preserved);
        // the same DA as a data frame is filtered.
        p.write32(MAC + MAC_FF, 0);
        p.write32(MAC + MAC_HASH_HIGH, 0);
        p.write32(MAC + MAC_HASH_LOW, 0);
        assert!(p.emac.push_rx(&frame(PAUSE_DST, [0x88, 0x08])), "control frame (8808) bypasses DA stage");
        assert!(!p.emac.push_rx(&frame(PAUSE_DST, [0x08, 0x00])), "same DA as data frame is filtered");
    }

    #[test]
    fn pmt_int_stays_dma_status_only_no_dmain_enable_bit() {
        // BLOCKED fold (emac_dma_struct.h:97-118 dmain_en has no PMT enable):
        // even with every dmain_en bit written 1, pmt_int must not assert
        // the source line – it is a DMA_STATUS latch only (:64).
        let own = [2, 0, 0, 0, 0, 1];
        let mut p = pmt_periph(true);
        p.write32(DMA + DMA_INTEN, 0xffff_ffff);
        assert!(p.emac.push_rx(&magic_frame(own, 16)));
        assert_ne!(p.read32(DMA + DMA_STATUS) & DMA_PMT_INT, 0, "dmastatus.pmt_int latch (bit28 :64)");
        assert_eq!(p.emac.irq_sources(), 0, "no dmain_en PMT bit (:97-118): not folded");
    }

    #[test]
    fn timestamp_counter_advances_and_tx_snapshot_gated_by_tdes25() {
        let mut b = SocBus::new(0, [0; 6]);
        eth_setup(&mut b);
        esp_soc::SocBus::set_ethernet_relay(&mut b, true).unwrap();
        assert_eq!(b.periph.emac.ts_counter, 0);
        b.tick(64);
        b.tick(64);
        assert_eq!(b.periph.emac.ts_counter, 2, "+1 tick per executed eth_step (cadence model)");
        // No trigger bit: TX delivery captures nothing.
        let frame: Vec<u8> = (0..60u8).map(|i| i.wrapping_mul(7).wrapping_add(1)).collect();
        let desc = tx_ring(&mut b, &frame, 0);
        b.tick(64);
        assert_eq!(b.periph.emac.ts_counter, 3);
        assert_eq!(b.periph.emac.ts_tx_snapshot, 0, "TDES25 clear: no snapshot");
        assert_eq!(b.dma_read_word(desc + DESC_TS_LO).unwrap(), 0);
        assert_eq!(b.dma_read_word(desc).unwrap() & TDES_TS_STATUS, 0);
        let _ = esp_soc::SocBus::take_ethernet_frames(&mut b);
        // TDES0 TransmitTimestampEnable bit25 (emac_hal.h:40): snapshot latches
        // the counter of the delivery step into TimeStampLow/High (+24/+28).
        let desc = tx_ring(&mut b, &frame, TDES_TX_TS_EN);
        b.tick(64);
        assert_eq!(b.periph.emac.ts_counter, 4);
        assert_eq!(b.periph.emac.ts_tx_snapshot, 4);
        assert_eq!(b.dma_read_word(desc + DESC_TS_LO).unwrap(), 4);
        assert_eq!(b.dma_read_word(desc + DESC_TS_HI).unwrap(), 0);
        assert_ne!(b.dma_read_word(desc).unwrap() & TDES_TS_STATUS, 0, "TxTimestampStatus (:73)");
        assert_eq!(b.dma_read_word(desc).unwrap() & TDES_OWN, 0, "descriptor still handed back");
    }

    #[test]
    fn timestamp_rx_snapshot_latches_descriptor_fields() {
        let mut b = SocBus::new(0, [0; 6]);
        eth_setup(&mut b);
        esp_soc::SocBus::set_ethernet_relay(&mut b, true).unwrap();
        let desc = 0x3ffb_2000;
        let buf = 0x3ffb_3000;
        let mut frame = vec![0xabu8; 42];
        frame[..6].copy_from_slice(&[0xff; 6]); // broadcast: DA filter pass (item 4 scope)
        b.dma_write_word(desc, TDES_OWN);
        b.dma_write_word(desc + 4, 2048 | (1 << 14));
        b.dma_write_word(desc + 8, buf);
        b.dma_write_word(desc + 12, desc);
        b.periph.write32(DMA + DMA_RXBASE, desc);
        b.tick(64);
        b.tick(64);
        esp_soc::SocBus::receive_ethernet_frame(&mut b, &frame).unwrap();
        b.tick(64); // delivery step: counter 3
        assert_eq!(b.periph.emac.ts_counter, 3);
        assert_eq!(b.periph.emac.ts_rx_snapshot, 3, "RX capture on delivery (unconditional, header doc)");
        assert_eq!(b.dma_read_word(desc + DESC_TS_LO).unwrap(), 3, "TimeStampLow (emac_hal.h:180)");
        assert_eq!(b.dma_read_word(desc + DESC_TS_HI).unwrap(), 0, "TimeStampHigh (emac_hal.h:181)");
        assert_eq!(b.dma_read_word(desc).unwrap() & RDES_IPCKSUM_ERR, 0, "RX latch claims no RDES0 bit7 TSAvail (emac_hal.h:126)");
    }

    #[test]
    fn timestamp_rx_snapshot_unconditional_no_rdes1_gate_exists() {
        // BLOCKED trigger (header doc): RDES1 carries only size/chained/
        // end-of-ring/disable-IRQ (emac_hal.h:141-152; TRM Table 24.8-6), so
        // no RDES1 pattern can gate the latch – every reserved bit and the
        // disable-interrupt bit set still latches. Pins the named gap: if a
        // sourced RX enable ever lands, this test must invert for its bit.
        let mut b = SocBus::new(0, [0; 6]);
        eth_setup(&mut b);
        esp_soc::SocBus::set_ethernet_relay(&mut b, true).unwrap();
        let desc = 0x3ffb_2000;
        let buf = 0x3ffb_3000;
        let mut frame = vec![0xabu8; 42];
        frame[..6].copy_from_slice(&[0xff; 6]); // broadcast: DA filter pass
        let rdes1_reserved = (0x1fffu32 << 16) | (0x3 << 29) | (1 << 31) | (1 << 15) | (1 << 13);
        b.dma_write_word(desc, TDES_OWN);
        b.dma_write_word(desc + 4, 2048 | (1 << 14) | rdes1_reserved);
        b.dma_write_word(desc + 8, buf);
        b.dma_write_word(desc + 12, desc);
        b.periph.write32(DMA + DMA_RXBASE, desc);
        b.tick(64); // counter 1, nothing queued yet
        assert_eq!(b.periph.emac.ts_rx_snapshot, 0, "no latch before a frame arrives");
        esp_soc::SocBus::receive_ethernet_frame(&mut b, &frame).unwrap();
        b.tick(64); // delivery step: counter 2
        assert_eq!(b.periph.emac.ts_counter, 2);
        assert_eq!(b.periph.emac.ts_rx_snapshot, 2, "unconditional: no RDES1/gmacconfig gate sourced");
        assert_eq!(b.dma_read_word(desc + DESC_TS_LO).unwrap(), 2, "TimeStampLow (emac_hal.h:180)");
        assert_eq!(b.dma_read_word(desc + DESC_TS_HI).unwrap(), 0, "TimeStampHigh (emac_hal.h:181)");
        assert_eq!(b.dma_read_word(desc).unwrap() & RDES_IPCKSUM_ERR, 0, "bit7 stays checksum/giant (:126)");
        assert_eq!(b.dma_read_word(desc).unwrap() & RDES_EXT_AVAIL, 0, "bit0 stays offload-extended-status");
    }

    #[test]
    fn sw_reset_clears_config_but_keeps_host_queues() {
        let mut p = crate::periph::Peripherals::new([0; 6]);
        p.emac.tx_out.push(vec![1, 2, 3]);
        p.write32(MAC, MAC_RX | MAC_TX);
        p.write32(DMA, BUS_SW_RST);
        assert_eq!(p.read32(DMA), 0, "sw_rst self-clears");
        assert_eq!(p.read32(MAC), MAC_DUPLEX);
        p.emac.relay = true;
        assert_eq!(p.emac.take_tx(), vec![vec![1, 2, 3]]);
    }

    #[test]
    fn socbus_set_phy_link_drives_bmsr() {
        let mut b = SocBus::new(0, [0; 6]);
        assert!(b.set_phy_link(false));
        assert_eq!(mdio_read(&mut b.periph, PHY_BMSR as u32) & BMSR_LINK as u32, 0, "seam drops the link");
        assert!(b.set_phy_link(true));
        assert_ne!(mdio_read(&mut b.periph, PHY_BMSR as u32) & BMSR_LINK as u32, 0, "seam raises the link");
    }

    /// The `esp_soc::SocBus` trait seam the wasm host export drives: same
    /// BMSR reflection, through the erased bus the bridge actually holds.
    #[test]
    fn trait_set_phy_link_drives_bmsr() {
        let mut b = SocBus::new(0, [0; 6]);
        <SocBus as esp_soc::SocBus>::set_phy_link(&mut b, false).unwrap();
        assert_eq!(mdio_read(&mut b.periph, PHY_BMSR as u32) & BMSR_LINK as u32, 0, "host-driven link down reaches guest MDIO");
        <SocBus as esp_soc::SocBus>::set_phy_link(&mut b, true).unwrap();
        assert_ne!(mdio_read(&mut b.periph, PHY_BMSR as u32) & BMSR_LINK as u32, 0, "host-driven link up reaches guest MDIO");
    }

    /// Full IDF driver init sequence, field-RMW faithful (IDF v5.5.4):
    /// esp_eth_mac_new_esp32 clock+reset pulse (esp_eth_mac_esp.c:822-823,
    /// esp32 emac_ll.h:145-170), emac_esp32_init SW_RST poll + csr-clock +
    /// init_mac/dma_default + set_address (:541-567, emac_hal.c:68-228),
    /// emac_esp_dma_reset rings (:63-110), lan87xx PHY init over RMW MDIO
    /// (detect addr, pwrctl, BMCR reset, OUI/model check, ANAR write,
    /// autoneg restart, BMSR link poll), emac_hal_start on link up
    /// (emac_hal.c:549-568), then one TX and one RX frame. Regression for
    /// the busy-launch MDIO semantics and miiwrite polarity: under the old
    /// model every GMIIADDR write strobed a transfer (and classic read bit1
    /// as "read"), so the driver's intermediate RMW stores corrupted PHY
    /// registers and IDR reads returned stale GMIIDATA.
    #[test]
    fn driver_init_sequence_reset_mdio_link_tx_rx() {
        let mut b = SocBus::new(0, [0; 6]);
        // esp_eth_mac_new_esp32: bus clock on (RMW bit14), reset-register pulse.
        let cc = b.periph.read32(0x3ff0_00cc);
        b.periph.write32(0x3ff0_00cc, cc | (1 << 14));
        b.periph.write32(0x3ff0_00d0, 1 << 7);
        b.periph.write32(0x3ff0_00d0, 0);
        assert_eq!(b.periph.read32(MAC), MAC_DUPLEX, "MAC reset default");
        assert_eq!(b.periph.read32(DMA + DMA_OPMODE), 0);
        // emac_esp32_init: SW_RST, poll sees it clear on the first read.
        b.periph.write32(DMA + DMA_BUSMODE, BUS_SW_RST);
        assert_eq!(b.periph.read32(DMA + DMA_BUSMODE) & BUS_SW_RST, 0, "sw_rst poll done");
        // emac_hal_set_csr_clock_range: miicsrclk [5:2] field RMW, storage only.
        gmii_rmw(&mut b.periph, 0xf << 2, 1 << 2);
        assert_eq!((b.periph.read32(MAC + MAC_GMIIADDR) >> 2) & 0xf, 1, "csrclk div stored");
        assert_eq!(b.periph.read32(MAC + MAC_GMIIADDR) & 1, 0, "field write does not launch");
        // emac_hal_init_mac_default: 100M mii/fespeed (bits15/14), rxown13,
        // rxipcoffload10, retry9 (duplex RO on top); FF=0 (broadcast pass,
        // promiscuous/receive-all/SA filter off, daif off).
        let mac_cfg = (1 << 15) | (1 << 14) | (1 << 13) | (1 << 10) | (1 << 9);
        b.periph.write32(MAC + MAC_CONFIG, mac_cfg);
        assert_eq!(b.periph.read32(MAC), mac_cfg | MAC_DUPLEX);
        b.periph.write32(MAC + MAC_FF, 0);
        assert_eq!(b.periph.read32(MAC + MAC_FF), 0);
        // emac_hal_init_dma_default storage: OPMODE drop-tcp-err26 +
        // rx-store-forward25 + opt-second-frame2 (flush20 self-clears);
        // BUSMODE mixed-burst26 + addr-align25 + PBL 2<<8, sw_rst stays 0.
        b.periph.write32(DMA + DMA_OPMODE, (1 << 26) | (1 << 25) | (1 << 2) | OP_FLUSH_TX);
        assert_eq!(b.periph.read32(DMA + DMA_OPMODE), (1 << 26) | (1 << 25) | (1 << 2));
        b.periph.write32(DMA + DMA_BUSMODE, (1 << 26) | (1 << 25) | (2 << 8));
        assert_eq!(b.periph.read32(DMA), (1 << 26) | (1 << 25) | (2 << 8));
        // emac_hal_set_address: 02:00:00:00:00:01 (hi=(a5<<8)|a4, lo=a3..a0).
        b.periph.write32(MAC + MAC_ADDR0HI, 0x0100);
        b.periph.write32(MAC + MAC_ADDR0LO, 0x0000_0002);
        assert_eq!(b.periph.read32(MAC + MAC_ADDR0HI), (1 << 31) | 0x0100);
        // emac_esp_dma_reset rings: 2-entry chained circular TX/RX at 32B
        // stride (EMAC_HAL_DMA_DESC_SIZE esp32), TX own=CPU until transmit.
        let (tdesc, tbuf) = (0x3ffb_0000u32, 0x3ffb_1000u32);
        let (rdesc, rbuf) = (0x3ffb_3000u32, 0x3ffb_4000u32);
        let frame: Vec<u8> = (0..60u32).map(|i| (i * 5 + 3) as u8).collect();
        for (i, chunk) in frame.as_chunks::<4>().0.iter().enumerate() {
            b.dma_write_word(tbuf + 4 * i as u32, u32::from_le_bytes(*chunk));
        }
        b.dma_write_word(tdesc, TDES_CHAINED | TDES_FIRST | TDES_LAST | TDES_IOC);
        b.dma_write_word(tdesc + 4, frame.len() as u32);
        b.dma_write_word(tdesc + 8, tbuf);
        b.dma_write_word(tdesc + 12, tdesc + DESC_SIZE);
        b.dma_write_word(tdesc + DESC_SIZE, TDES_CHAINED);
        b.dma_write_word(tdesc + DESC_SIZE + 12, tdesc);
        b.dma_write_word(rdesc, TDES_OWN);
        b.dma_write_word(rdesc + 4, 2048 | TDES_CHAINED);
        b.dma_write_word(rdesc + 8, rbuf);
        b.dma_write_word(rdesc + 12, rdesc + DESC_SIZE);
        b.dma_write_word(rdesc + DESC_SIZE, TDES_OWN);
        b.dma_write_word(rdesc + DESC_SIZE + 4, 2048 | TDES_CHAINED);
        b.dma_write_word(rdesc + DESC_SIZE + 8, rbuf + 0x1000);
        b.dma_write_word(rdesc + DESC_SIZE + 12, rdesc);
        b.periph.write32(DMA + DMA_TXBASE, tdesc);
        b.periph.write32(DMA + DMA_RXBASE, rdesc);
        assert_eq!(b.periph.read32(DMA + DMA_TXBASE), tdesc);
        assert_eq!(b.periph.read32(DMA + DMA_RXBASE), rdesc);
        // PHY init with the link seam down, so link-up is a real transition.
        <SocBus as esp_soc::SocBus>::set_phy_link(&mut b, false).unwrap();
        // detect_phy_addr: IDR1 probe returns the LAN8720A ID, not 0/0xffff.
        assert_eq!(idf_phy_read(&mut b.periph, 0, PHY_ID1 as u32), 0x0007, "IDR1 detect");
        // pwrctl(true): BMCR read, power-down bit11 cleared, write back.
        let bmcr = idf_phy_read(&mut b.periph, 0, PHY_BMCR as u32);
        idf_phy_write(&mut b.periph, 0, PHY_BMCR as u32, (bmcr as u16) & !(1 << 11));
        // BMCR reset write (esp_eth_phy_802_3_reset): reset bit self-clears.
        idf_phy_write(&mut b.periph, 0, PHY_BMCR as u32, BMCR_RESET);
        assert_eq!(idf_phy_read(&mut b.periph, 0, PHY_BMCR as u32) & BMCR_RESET as u32, 0, "BMCR reset done");
        // lan87xx_init OUI/model check: oui==0x1F0, model==0x0F (LAN8720A).
        let id1 = idf_phy_read(&mut b.periph, 0, PHY_ID1 as u32);
        let id2 = idf_phy_read(&mut b.periph, 0, PHY_ID2 as u32);
        assert_eq!((id1 << 6) | ((id2 >> 10) & 0x3f), 0x1f0, "LAN87xx OUI check");
        assert_eq!((id2 >> 4) & 0x3f, 0x0f, "LAN8720A model number");
        // ANAR write lands exactly (RMW write following reads: the busy-launch
        // regression — intermediate field stores must not strobe over GMIIDATA).
        idf_phy_write(&mut b.periph, 0, PHY_ANAR as u32, 0x0fe1);
        assert_eq!(idf_phy_read(&mut b.periph, 0, PHY_ANAR as u32), 0x0fe1, "ANAR write landed");
        assert_eq!(idf_phy_read(&mut b.periph, 0, PHY_ID1 as u32), 0x0007, "read after write intact");
        // Autoneg restart: BMCR|restart9 write, restart self-clears, autoneg on.
        let bmcr = idf_phy_read(&mut b.periph, 0, PHY_BMCR as u32);
        idf_phy_write(&mut b.periph, 0, PHY_BMCR as u32, (bmcr as u16) | BMCR_RESTART);
        assert_eq!(idf_phy_read(&mut b.periph, 0, PHY_BMCR as u32), BMCR_AUTONEG as u32);
        // get_link trio (ANLPAR/BMSR/BMCR): link still down through the seam.
        assert_eq!(idf_phy_read(&mut b.periph, 0, PHY_ANLPAR as u32), PHY_ANLPAR_SEED as u32);
        assert_eq!(idf_phy_read(&mut b.periph, 0, PHY_BMSR as u32) & BMSR_LINK as u32, 0, "link down poll");
        // Link-up event: host seam up (esp32sim_ethernet_phy_link) -> BMSR poll.
        <SocBus as esp_soc::SocBus>::set_phy_link(&mut b, true).unwrap();
        let bmsr = idf_phy_read(&mut b.periph, 0, PHY_BMSR as u32);
        assert_ne!(bmsr & BMSR_LINK as u32, 0, "link up poll");
        assert_ne!(bmsr & BMSR_AN_COMPLETE as u32, 0, "autoneg complete poll");
        // emac_hal_start on link up, in HAL order (emac_hal.c:549-568):
        // inten, clear pending, MAC TX on, DMA TX start, DMA RX start, MAC RX on.
        b.periph.write32(DMA + DMA_INTEN, 0x1_0041);
        b.periph.write32(DMA + DMA_STATUS, 0x7fff);
        let mc = b.periph.read32(MAC);
        b.periph.write32(MAC, mc | MAC_TX);
        let om = b.periph.read32(DMA + DMA_OPMODE);
        b.periph.write32(DMA + DMA_OPMODE, om | OP_TX_START);
        let om = b.periph.read32(DMA + DMA_OPMODE);
        b.periph.write32(DMA + DMA_OPMODE, om | OP_RX_START);
        let mc = b.periph.read32(MAC);
        b.periph.write32(MAC, mc | MAC_RX);
        assert_ne!(b.periph.read32(MAC) & (MAC_RX | MAC_TX), 0);
        assert_ne!(b.periph.read32(DMA + DMA_OPMODE) & (OP_RX_START | OP_TX_START), 0);
        // TX: driver sets own+flags on desc0 and rings TXPOLL.
        esp_soc::SocBus::set_ethernet_relay(&mut b, true).unwrap();
        b.dma_write_word(tdesc, TDES_OWN | TDES_CHAINED | TDES_FIRST | TDES_LAST | TDES_IOC);
        b.periph.write32(DMA + DMA_TXPOLL, 1);
        b.tick(64);
        assert_eq!(b.dma_read_word(tdesc).unwrap() & TDES_OWN, 0, "TX descriptor returned to CPU");
        assert_ne!(b.periph.read32(DMA + DMA_STATUS) & ST_TI, 0, "TI bit0");
        let src = esp_periph::Dispatch::source_status(&b.periph);
        assert_eq!((src[1] >> 6) & 1, 1, "source 38 TI");
        assert_eq!(esp_soc::SocBus::take_ethernet_frames(&mut b), vec![frame], "exact TX frame to relay seam");
        b.periph.write32(DMA + DMA_STATUS, ST_TI);
        // RX: unicast to programmed addr0 through the trait receive seam.
        let mut rframe = vec![0x5au8; 42];
        rframe[..6].copy_from_slice(&[2, 0, 0, 0, 0, 1]);
        rframe[6..12].copy_from_slice(&[2, 0, 0, 0, 0, 9]);
        rframe[12] = 0x08;
        rframe[13] = 0x00;
        esp_soc::SocBus::receive_ethernet_frame(&mut b, &rframe).unwrap();
        b.tick(64);
        let rdes0 = b.dma_read_word(rdesc).unwrap();
        assert_eq!(rdes0 & TDES_OWN, 0, "RX descriptor back to CPU");
        assert_ne!(rdes0 & RDES_FIRST, 0);
        assert_ne!(rdes0 & RDES_LAST, 0);
        assert_eq!((rdes0 >> 16) & 0x3fff, (rframe.len() + 4) as u32, "FrameLength incl FCS");
        assert_ne!(b.periph.read32(DMA + DMA_STATUS) & ST_RI, 0, "RI bit6");
        let src = esp_periph::Dispatch::source_status(&b.periph);
        assert_eq!((src[1] >> 6) & 1, 1, "source 38 RI");
        let mut got = Vec::new();
        for i in 0..rframe.len().div_ceil(4) {
            got.extend_from_slice(&b.dma_read_word(rbuf + 4 * i as u32).unwrap().to_le_bytes());
        }
        got.truncate(rframe.len());
        assert_eq!(got, rframe, "exact RX payload in guest buffer");
    }
}
