//! ESP32-P4 Ethernet MAC (EMAC/GMAC): the DWC GMAC core subset — DMA channel 0
//! descriptor walks (TX to the relay seam, RX fill from it), MAC/DMA configuration and
//! status registers, and a Clause-22 PHY behind the MDIO registers — mounted at the P4
//! block placement behind its sourced clock gate and LP_AON reset pulse. This is the
//! ESP32-S31 GMAC model ported to the P4 register map (see the offset table below);
//! the only functional deltas are the P4's bases/clock/reset/interrupt source and its
//! 64-byte descriptors.
//!
//! Sourcing (IDF v5.5.4, /home/danish1075/esp-idf-v5.5.4):
//! - Base: `DR_REG_EMAC_BASE (DR_REG_HPPERIPH0_BASE + 0x98000)` = 0x50098000
//!   (soc/esp32p4/register/hw_ver3/soc/reg_base.h:57; DR_REG_HPPERIPH0_BASE 0x50000000
//!   :9), split for the HAL as EMAC_MAC 0x50098000, EMAC_PTP 0x50098700,
//!   EMAC_DMA 0x50099000 (ld/esp32p4.peripherals.ld:121-123). hw_ver1 and hw_ver3
//!   carry byte-identical emac_mac/dma/ptp structs (only the SPDX year differs), so
//!   one map serves both revisions.
//! - MAC offsets (soc/esp32p4/register/hw_ver3/soc/emac_reg.h): MACCONFIGURATION
//!   +0x000 (:17), MACFRAMEFILTER +0x004 (:338), HASHTABLEHIGH +0x008 (:507),
//!   HASHTABLELOW +0x00c (:520), GMIIADDRESS +0x010 (:534), GMIIDATA +0x014 (:610),
//!   FLOWCONTROL +0x018 (:624), VLANTAG +0x01c (:723), VERSION +0x020 (:782), DEBUG
//!   +0x024 (:801), REMOTEWAKEUPFRAMEFILTER +0x028 (:916),
//!   PMTCONTROLANDSTATUS +0x02c (:936), LPICONTROLANDSTATUS +0x030 (:1025),
//!   LPITIMERSCONTROL +0x034 (:1136), INTERRUPTSTATUS +0x038 (:1162),
//!   INTERRUPTMASK +0x03c (:1288), MACADDRESS0HIGH +0x040 (:1350),
//!   MACADDRESS0LOW +0x044 (:1371), addr1-7 at +0x48..+0x7c (:1386-1733),
//!   SGMII/RGMII/SMIICONTROLANDSTATUS +0xd8 (:2012), PTP TIMESTAMPCONTROL +0x700
//!   (:2487). Field order/bits are the P4 `emac_mac_struct.h` (gmacconfig rx bit2 /
//!   tx bit3 / duplex bit11 read-only 1; gmiiaddress: miibusy bit0, miiwrite bit1,
//!   miicsrclk [5:2], miireg [10:6], emac_mac_struct.h:86-90 in hw_ver3), which the
//!   P4 `emac_ll.h` drives identically to S31's (emac_ll_set_port_speed sets
//!   gmacconfig.mii/fespeed; hal/esp32p4/include/hal/emac_ll.h:206-214).
//! - DMA channel 0 offsets (emac_reg.h): BUSMODE +0x1000 (:3352), TXPOLL +0x1004
//!   (:3559), RXPOLL +0x1008 (:3575), RXDESCADDR +0x100c (:3592), TXDESCADDR
//!   +0x1010 (:3607), STATUS +0x1014 (:3623), OPERATIONMODE +0x1018 (:3887),
//!   INTENABLE +0x101c (:4153), MISSED +0x1020 (:4304), RIWT +0x1024 (:4349),
//!   AXIBUSMODE +0x1028 (:4368), TXCURDESC +0x1048 (:4536), RXCURDESC +0x104c
//!   (:4548), HWFEATURE +0x1058 (:4584) — the P4 `emac_dma_struct.h` field order
//!   (sw_rst bit0; start_stop_rx bit1, start_stop_transmission bit13,
//!   flush_tx_fifo bit20). Channels 1/2 blocks at +0x1100/+0x1200 (:4782,6029)
//!   are storage in the same RegRam; the IDF HAL binds only channel 0 (EMAC_DMA).
//! - Descriptors: the shared generic HAL structs (hal/include/hal/emac_hal.h):
//!   **64-byte descriptors on the P4** (`EMAC_HAL_DMA_DESC_SIZE (64)` at :29-30
//!   under `CONFIG_IDF_TARGET_ESP32P4`, "due to cache arrangement"; 32 elsewhere),
//!   TDES0 Own bit31 (:85 in the 32-byte body), TDES1 TransmitBuffer1Size [12:0],
//!   RDES0 FrameLength [29:16] with Own bit31. The first 32 bytes are the same
//!   layout S31/classic walk; only the unchained stride differs (DESC_SIZE 64).
//!   The IDF driver chains descriptors (SecondAddressChained set,
//!   esp_eth/src/mac/esp_eth_mac_esp_dma.c:73,93), so chained walks follow the
//!   guest's next pointers either way.
//! - Clock: `emac_ll_enable_bus_clock` sets `HP_SYS_CLKRST.soc_clk_ctrl1.
//!   reg_emac_sys_clk_en` (hal/esp32p4/include/hal/emac_ll.h:831-837):
//!   HP_SYS_CLKRST_SOC_CLK_CTRL1_REG at DR_REG_HP_SYS_CLKRST_BASE+0x18
//!   (hp_sys_clkrst_reg.h:376), REG_EMAC_SYS_CLK_EN bit13 (:468-474). The model
//!   syncs that bit into the device on its accesses and on each bus tick; the
//!   descriptor walk and the interrupt gate on it. Unlike the S31 bus, the P4
//!   device_set dispatch cannot fault a read while gated, so register storage
//!   stays readable with the clock off — only the walk/IRQ gate (documented
//!   divergence). doc: `clk_force_on_ctrl0.reg_gmac_tx_clk_force_on`
//!   (emac_ll.h:843-848) is storage in HP_SYS_CLKRST, no effect here.
//! - Reset: `emac_ll_reset_register` pulses LP_AON_CLKRST
//!   hp_sdmmc_emac_rst_ctrl.rst_en_emac (emac_ll.h:855-861): LP_CLKRST
//!   HP_SDMMC_EMAC_RST_CTRL at BASE+0x4c (lp_clkrst_reg.h:992), RST_EN_EMAC bit30
//!   (:1007-1011) — Peripherals::write32 resets the model on that bit. The IDF
//!   init then also SW_RSTs via DMABUSMODE (`emac_ll_reset`, emac_ll.h:446-449;
//!   driver polls sw_rst clear, esp_eth_mac_esp.c:541-550) and the model
//!   self-clears it synchronously, as on S31.
//! - Interrupt: ETS_ETH_MAC_INTR_SOURCE = 92 (soc/esp32p4/include/soc/
//!   interrupts.h:114, counted from ETS_LP_RTC_INTR_SOURCE = 0 at :18; neighbours
//!   ETS_GMII_PHY 89, ETS_LPI 90, ETS_PMT 91, ETS_USB_OTG 93 — the last agrees
//!   with periph::src::USB_OTG). The IDF driver allocates exactly this source
//!   (esp_eth_mac_esp.c:834) and its ISR reads DMA STATUS (esp_eth_mac_esp.c:640ff).
//!   MAC-level INTSTATUS/INTMASK fold into DMA STATUS mirrors and the source,
//!   as on S31 (same gmac texts: emac_reg.h:1162-1344, emac_dma_struct.h
//!   dmastatus pmt/ts bits).
//! - PHY interface select: `emac_ll_get_phy_intf` reads HP_SYSTEM
//!   sys_gmac_ctrl0.sys_phy_intf_sel (emac_ll.h:866-873; HP_SYSTEM_SYS_GMAC_CTRL0
//!   at DR_REG_HP_SYS_BASE+0x14c, hp_system_reg.h:1140) — storage in the P4
//!   HpSys model, default 0 = MII; RMII clock dividers (esp_eth_mac_esp.c:234-247)
//!   are HP_SYS_CLKRST storage. Neither changes the register file here.
//! - 1000 Mbps/IEEE1588v2: SOC_EMAC_IEEE1588V2_SUPPORTED (soc_caps.h:820).
//!
//! Offset table P4 vs S31 (`DR_REG_GMAC_BASE 0x20350000`, gmac_reg.h) vs classic
//! ESP32 (DMA at EMAC base, MAC at +0x1000, EXT at +0x800): **P4 and S31 share the
//! identical offset map** (MAC +0x000, PTP +0x700 inside the MAC block, DMA
//! channel 0 +0x1000, channels 1/2 +0x1100/+0x1200, no EXT block) — same
//! Synopsys-derived core placement; they differ only in base address
//! (0x50098000 vs 0x20350000), descriptor size (64 vs 32), clock word
//! (HP_SYS_CLKRST SOC_CLK_CTRL1 bit13 vs EMAC_CTRL0 bit0), reset word
//! (LP_CLKRST rst_en_emac bit30 + DMABUSMODE SW_RST vs SW_RST only) and interrupt
//! source (92 vs SBD 98). Classic differs more (swapped MAC/DMA placement, EXT
//! block, DPORT clock/reset; its miiwrite polarity was corrected to
//! set=write in the eth-native-proofs lane, matching this model).
//!
//! Everything below the sourcing block is the S31 model's logic carried over
//! with those deltas; its named gaps (PTP cadence, LPI storage-only, VLAN/L3-L4
//! filters unmodelled, hash-bit model choice, LAN8720A PHY identity choice,
//! CNNT/RGMII pad routing absent) apply unchanged and are documented there.
use crate::bus::SocBus;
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
const PTP_EN_TS: u32 = 1 << 0;
const PTP_EN_TS4ALL: u32 = 1 << 8;
// PMT/INT regs (gmac_reg.h field order after DEBUG at 0x24): REMOTEWAKEUP
// (RWUFFR) 0x28 (:915), PMTCSR 0x2c (:935), LPI CSR 0x30 (:1024), LPI TIMERS
// 0x34 (:1135), INTSTATUS 0x38 (:1161), INTMASK 0x3c (:1287).
const MAC_PMT_RWUFFR: u32 = 0x28;
const MAC_PMT_CSR: u32 = 0x2c;
const MAC_INTS: u32 = 0x38;
const MAC_INTMASK: u32 = 0x3c;
const MAC_RGMII_STS: u32 = 0xd8; // SGMII/RGMII/SMII Control and Status (gmac_reg.h:2011)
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
// Bits folded into source 92: RGSMIIIS, PCSLCHGIS, PCSANCIS, PMTIS, TSIS,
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
const DESC_SIZE: u32 = 64; // EMAC_HAL_DMA_DESC_SIZE for ESP32-P4 (emac_hal.h:29-30: 64 under CONFIG_IDF_TARGET_ESP32P4)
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

pub struct P4Emac {
    dma: RegRam,
    mac: RegRam,
    status: u32, // dmastatus interrupt bits only; summaries/FSM composed on read
    tx_cur: u32,
    rx_cur: u32,
    tx_poll: bool,
    rx_poll: bool,
    tx_suspended: bool,
    rx_suspended: bool,
    /// HP_SYS_CLKRST SOC_CLK_CTRL1.REG_EMAC_SYS_CLK_EN bit13, synced from the
    /// clock register on this device's accesses and on the bus tick (periph.rs).
    pub clock: bool,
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
    tx_out: Vec<Vec<u8>>, // host-bound frames (Soc take_ethernet_frames merges these)
    rx_in: Vec<Vec<u8>>,  // host-injected frames awaiting RX descriptors
}

impl Default for P4Emac {
    fn default() -> Self {
        Self::new()
    }
}

impl P4Emac {
    pub fn new() -> Self {
        let mut e = Self { dma: RegRam::new(), mac: RegRam::new(), status: 0, tx_cur: 0, rx_cur: 0, tx_poll: false, rx_poll: false, tx_suspended: false, rx_suspended: false, clock: false, relay: false, phy_regs: [0; 32], phy_link: true, pause_frames: 0, pause_tx_frames: 0, pause_gen_asserted: false, plt_left: 0, pause_quanta: 0, ts_counter: 0, ts_tx_snapshot: 0, ts_rx_snapshot: 0, pmt_magic_frames: 0, pmt_wakeup_frames: 0, rwk_ptr: 0, rwk_masks: [0; 4], rwk_ctrl: 0, rwk_offsets: 0, rwk_crcs: [0; 4], tx_out: Vec::new(), rx_in: Vec::new() };
        e.phy_seed();
        e.mac.write(MAC_CONFIG, MAC_DUPLEX);
        e.mac.write(MAC_ADDR0HI, 1 << 31); // address_enable0 always set
        e
    }

    pub fn clock_on(&self) -> bool {
        self.clock
    }

    /// Sync the clock gate from HP_SYS_CLKRST SOC_CLK_CTRL1 (REG_EMAC_SYS_CLK_EN
    /// bit13, hp_sys_clkrst_reg.h:468-474; emac_ll_enable_bus_clock,
    /// emac_ll.h:831-837). Called from Peripherals::pre_access on EMAC accesses,
    /// from Peripherals::write32 on the clock-register write, and from the bus
    /// tick before the walk gate.
    pub fn sync_clock(&mut self, soc_clk_ctrl1: u32) {
        self.clock = soc_clk_ctrl1 & (1 << 13) != 0;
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

impl Device for P4Emac {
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
                // Reg54 read clears RGSMIIIS (gmac_reg.h:1165-1166); LNKSTS
                // bit3 (:2033) is composed from the PHY link seam.
                MAC_RGMII_STS => {
                    let ints = self.mac.read(MAC_INTS);
                    self.mac.write(MAC_INTS, ints & !INTS_RGSMIIIS);
                    if self.phy_link { v | RGMII_LNKSTS } else { v & !RGMII_LNKSTS }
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
        if !self.clock_on() { return 0; }
        // Classic DMA summary path, plus the MAC-level path: unmasked
        // INTSTATUS bits raise source 92 directly (no DMA inten bit exists
        // for them, emac_dma_struct.h:115; mirrors state sbd_intr_o high,
        // gmac_reg.h:3824-3825). The IDF ISR reads the DMA GLI/TTI bits with
        // no inten gating (esp_eth_mac_esp.c:767,790).
        (self.status & self.dma.read(DMA_INTEN) & ST_EVENTS != 0 || self.mac_irq_active()) as u64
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

impl SocBus {
    /// GMAC DMA descriptor walks, bounded, against the bus memory view. Called from
    /// `SocBus::tick` only while the EMAC clock gate is on and a DMA direction runs;
    /// a faulting descriptor or buffer stops the walk with nothing delivered for the
    /// incomplete frame (own bits kept), as on classic.
    pub(crate) fn eth_step(&mut self) {
        // The clock gate may have moved since the last EMAC access (the writes
        // above sync it too); re-sync here so the walk gate is exact.
        self.periph.sync_emac_clock();
        if !self.periph.emac.clock_on() || !self.periph.emac.active() {
            return;
        }
        let before = self.periph.emac.irq();
        self.periph.emac.ts_counter = self.periph.emac.ts_counter.wrapping_add(1);
        self.periph.emac.pause_gen_step();
        self.eth_tx();
        self.eth_rx();
        if before != self.periph.emac.irq() { self.irq_dirty = true; }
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
        if !self.periph.emac.tx_armed() {
            self.periph.emac.tx_poll = false;
            return;
        }
        // PAUSE holdoff (RFE semantics, gmac_reg.h:656-658): while quanta
        // remain, consume exactly one unit per eth_step call and return
        // without touching descriptors (own-bits preserved, tx_poll kept).
        // Cadence choice: 1 quanta = 1 eth_step, NOT the hardware 512-bit-time
        // slot (:689) — no MII-rate clock is modelled, so the guest-visible
        // stall length is `quanta` eth_step calls. The remaining quanta is
        // mirrored into FLOWCONTROL[31:16] each step.
        if self.periph.emac.pause_quanta > 0 {
            self.periph.emac.pause_quanta -= 1;
            let flow = self.periph.emac.mac.read(MAC_FLOW);
            let rem = self.periph.emac.pause_quanta as u32;
            self.periph.emac.mac.write(MAC_FLOW, (flow & 0xffff) | (rem << 16));
            return;
        }
        let polled = std::mem::take(&mut self.periph.emac.tx_poll);
        let mut cur = self.periph.emac.tx_cur;
        if cur == 0 {
            cur = self.periph.emac.dma.read(DMA_TXBASE);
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
                let ptp_ctrl = self.periph.emac.mac.read(PTP_TS_CTRL);
                let ts_on = segs.first().is_some_and(|&(_, t)| t & TDES_TX_TS_EN != 0) && ptp_ctrl & PTP_EN_TS != 0;
                if ts_on { self.periph.emac.ts_tx_snapshot = self.periph.emac.ts_counter; }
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
                        let snap = self.periph.emac.ts_tx_snapshot;
                        self.eth_put_word(ldesc + DESC_TS_LO, snap as u32);
                        self.eth_put_word(ldesc + DESC_TS_HI, (snap >> 32) as u32);
                    }
                }
                if segs.last().is_some_and(|&(_, t)| t & TDES_IOC != 0) {
                    self.periph.emac.raise(ST_TI);
                }
                if !frame.is_empty() && self.periph.emac.tx_out.len() < QUEUE_CAP {
                    // CIC from the first segment's TDES0 (guest sets it there).
                    let cic = (segs[0].1 >> TDES_CIC_SHIFT) & 3;
                    cksum_insert(&mut frame, cic);
                    self.periph.emac.tx_out.push(std::mem::take(&mut frame));
                } else {
                    frame.clear();
                }
                segs.clear();
                self.periph.emac.tx_suspended = false;
                if !ok {
                    break;
                }
            }
            if !last && cur == 0 {
                break;
            }
        }
        // Incomplete frame at ring end: nothing delivered, segment ownership kept.
        self.periph.emac.tx_cur = if segs.is_empty() { cur } else { segs[0].0 };
        if segs.is_empty() && polled && cur != 0 {
            // Poll demand found the next descriptor host-owned: TU + suspended.
            if self.eth_word(self.periph.emac.tx_cur).is_some_and(|t| t & TDES_OWN == 0) {
                self.periph.emac.raise(ST_TU);
                self.periph.emac.tx_suspended = true;
            }
        }
        let c = self.periph.emac.tx_cur;
        self.periph.emac.dma.write(DMA_TXCUR, c);
    }

    fn eth_rx(&mut self) {
        if !self.periph.emac.rx_armed() {
            self.periph.emac.rx_poll = false;
            return;
        }
        let _polled = std::mem::take(&mut self.periph.emac.rx_poll);
        while let Some(frame) = self.periph.emac.rx_in.first().cloned() {
            let total = frame.len() + 4; // + FCS (the driver subtracts 4)
            // Pre-walk: collect (desc, rdes1, buf, next) until capacity covers the frame.
            let start = if self.periph.emac.rx_cur != 0 { self.periph.emac.rx_cur } else { self.periph.emac.dma.read(DMA_RXBASE) };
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
                self.periph.emac.raise(ST_RU);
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
            let offload = self.periph.emac.mac.read(MAC_CONFIG) & MAC_RXIPCOFFLOAD != 0;
            let cks = if offload { cksum_verify(&frame) } else { RxCksum { ipv4: false, head_err: false, payload_err: false, bypass: true } };
            // RX timestamp capture (emac_hal.h:180-181): gated on PTP
            // en_timestamp + en_ts4all (gmac_reg.h:2550-2551 "snapshot enabled
            // for all frames"). RDES0 bit7 is the shared TSAvail/IPChecksumErr
            // bit (:126), so a latch sets it alongside any checksum error.
            let ptp_ctrl = self.periph.emac.mac.read(PTP_TS_CTRL);
            let ts_rx_on = ptp_ctrl & PTP_EN_TS != 0 && ptp_ctrl & PTP_EN_TS4ALL != 0;
            if ts_rx_on { self.periph.emac.ts_rx_snapshot = self.periph.emac.ts_counter; }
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
                        self.periph.emac.raise(ST_RI);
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
                let snap = self.periph.emac.ts_rx_snapshot;
                let ld = descs[used - 1].0;
                self.eth_put_word(ld + DESC_TS_LO, snap as u32);
                self.eth_put_word(ld + DESC_TS_HI, (snap >> 32) as u32);
            }
            let last_desc = descs[used - 1];
            self.periph.emac.rx_cur = if last_desc.1 & TDES_CHAINED != 0 { last_desc.3 } else { last_desc.0 + DESC_SIZE };
            self.periph.emac.rx_suspended = false;
            self.periph.emac.dma.write(DMA_RXCUR, self.periph.emac.rx_cur);
            self.periph.emac.rx_in.remove(0);
            if used == 0 {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::L2MEM_LOW;
    use emu_core::Bus as _;

    /// DR_REG_EMAC_BASE (reg_base.h:57): EMAC_MAC 0x50098000 (peripherals.ld:121).
    const MAC: u32 = 0x5009_8000;
    /// EMAC_DMA (peripherals.ld:123) = EMAC base + 0x1000 (emac_reg.h:3352).
    const DMA: u32 = 0x5009_9000;
    /// HP_SYS_CLKRST SOC_CLK_CTRL1 (block 0x500E6000 + 0x18, hp_sys_clkrst_reg.h:376);
    /// REG_EMAC_SYS_CLK_EN is bit13 (:468-474).
    const EMAC_CLOCK: u32 = 0x500e_6018;

    fn p4_bus() -> SocBus {
        SocBus::new(16 << 20, [0; 6], (0, 3))
    }

    fn eth_clock(b: &mut SocBus, on: bool) {
        b.write32(EMAC_CLOCK, if on { 1 << 13 } else { 0 }).unwrap();
    }

    /// ETS_ETH_MAC_INTR_SOURCE 92 (interrupts.h:114) in the device_set source scan:
    /// word 92/32 = 2, bit 92%32 = 28.
    fn eth_irq(b: &SocBus) -> bool {
        b.periph.source_status()[2] & (1 << 28) != 0
    }

    fn eth_setup(b: &mut SocBus) {
        eth_clock(b, true);
        b.write32(MAC + MAC_CONFIG, MAC_DUPLEX | MAC_RX | MAC_TX).unwrap();
        b.write32(DMA + DMA_INTEN, 0x1_0041).unwrap(); // TI|RI|NIS (dmain_en bits 0,6,16)
        b.write32(DMA + DMA_OPMODE, OP_RX_START | OP_TX_START).unwrap();
    }

    fn put_bytes(b: &mut SocBus, addr: u32, data: &[u8]) {
        b.load_bytes(addr, data).unwrap();
    }

    fn get_bytes(b: &mut SocBus, addr: u32, len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        for i in 0..len.div_ceil(4) {
            out.extend_from_slice(&b.read32(addr + 4 * i as u32).unwrap().to_le_bytes());
        }
        out.truncate(len);
        out
    }

    #[test]
    fn reset_readbacks_and_clock_gate() {
        let mut b = p4_bus();
        // Unclocked (SOC_CLK_CTRL1.REG_EMAC_SYS_CLK_EN clear at power-on): the
        // register file is storage-readable on this dispatch (documented
        // divergence from the S31 bus fault), but no interrupt is presented.
        assert_eq!(Device::irq_sources(&b.periph.emac), 0);
        assert!(!eth_irq(&b));
        eth_clock(&mut b, true);
        assert_eq!(b.read32(DMA).unwrap(), 0, "DMABUSMODE resets 0");
        assert_eq!(b.read32(DMA + DMA_STATUS).unwrap(), 0, "DMASTATUS");
        assert_eq!(b.read32(DMA + DMA_TXBASE).unwrap(), 0, "TXBASE");
        assert_eq!(b.read32(MAC).unwrap(), MAC_DUPLEX, "GMACCONFIG duplex default 1");
        assert_eq!(b.read32(MAC + MAC_ADDR0HI).unwrap(), 1 << 31, "ADDR0HI enable always 1");
        // duplex bit is read-only: writing 0 keeps it.
        b.write32(MAC + MAC_CONFIG, 0).unwrap();
        assert_eq!(b.read32(MAC).unwrap(), MAC_DUPLEX);
        // SW_RST (emac_ll_reset) clears config and status, and reads back clear
        // at once (the driver polls it, esp_eth_mac_esp.c:541-550).
        b.write32(MAC + MAC_CONFIG, MAC_RX | MAC_TX).unwrap();
        b.write32(DMA + DMA_OPMODE, OP_RX_START).unwrap();
        b.write32(DMA + DMA_BUSMODE, BUS_SW_RST).unwrap();
        assert_eq!(b.read32(MAC).unwrap(), MAC_DUPLEX);
        assert_eq!(b.read32(DMA + DMA_OPMODE).unwrap(), 0);
        assert_eq!(b.read32(DMA + DMA_STATUS).unwrap(), 0);
        assert_eq!(b.read32(DMA).unwrap() & BUS_SW_RST, 0, "sw_rst self-clears");
        // LP_AON reset pulse (emac_ll_reset_register: LP_CLKRST
        // HP_SDMMC_EMAC_RST_CTRL at 0x5011104c, RST_EN_EMAC bit30) resets too.
        b.write32(MAC + MAC_CONFIG, MAC_RX | MAC_TX).unwrap();
        b.write32(0x5011_104c, 1 << 30).unwrap();
        b.write32(0x5011_104c, 0).unwrap();
        assert_eq!(b.read32(MAC).unwrap(), MAC_DUPLEX, "LP_AON rst_en_emac pulse resets the MAC");
        // The clock word itself is HP_SYS_CLKRST storage: bit13 gates, the rest reads back.
        b.write32(EMAC_CLOCK, 0xffff_ffff).unwrap();
        assert_eq!(b.read32(EMAC_CLOCK).unwrap(), 0xffff_ffff);
        assert!(b.periph.emac.clock_on());
        b.write32(EMAC_CLOCK, 0).unwrap();
        assert!(!b.periph.emac.clock_on());
        assert_eq!(Device::irq_sources(&b.periph.emac), 0, "gated: no source");
    }

    #[test]
    fn tx_descriptor_delivers_exact_frame_and_raises_ti() {
        let mut b = p4_bus();
        eth_setup(&mut b);
        let frame: Vec<u8> = (0..60u8).map(|i| i.wrapping_mul(7).wrapping_add(1)).collect();
        let desc = L2MEM_LOW + 0x8000;
        let buf = L2MEM_LOW + 0x9000;
        put_bytes(&mut b, buf, &frame);
        b.write32(desc, TDES_OWN | TDES_CHAINED | TDES_FIRST | TDES_LAST | TDES_IOC).unwrap();
        b.write32(desc + 4, frame.len() as u32).unwrap();
        b.write32(desc + 8, buf).unwrap();
        b.write32(desc + 12, desc + DESC_SIZE).unwrap();
        b.write32(desc + DESC_SIZE, 0).unwrap(); // next desc host-owned
        b.write32(DMA + DMA_TXBASE, desc).unwrap();
        b.write32(DMA + DMA_TXPOLL, 1).unwrap();
        b.periph.emac.relay = true;
        // Clock gated off: the walk must not move while gated (eth_step no-ops).
        eth_clock(&mut b, false);
        b.eth_step();
        assert_ne!(b.read32(desc).unwrap() & TDES_OWN, 0, "own-bit held while gated");
        eth_clock(&mut b, true);
        b.eth_step();
        assert_eq!(b.read32(desc).unwrap() & TDES_OWN, 0, "DMA hands descriptor back");
        assert_ne!(b.read32(DMA + DMA_STATUS).unwrap() & ST_TI, 0, "transmit interrupt bit0");
        assert_eq!(Device::irq_sources(&b.periph.emac), 1);
        assert!(eth_irq(&b));
        assert_eq!(b.periph.emac.take_tx(), vec![frame]);
        // W1C clears the interrupt.
        b.write32(DMA + DMA_STATUS, ST_TI).unwrap();
        assert_eq!(Device::irq_sources(&b.periph.emac), 0);
    }

    #[test]
    fn rx_injected_frame_fills_descriptor_and_raises_ri() {
        let mut b = p4_bus();
        eth_setup(&mut b);
        let desc = L2MEM_LOW + 0xa000;
        let buf = L2MEM_LOW + 0xb000;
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
        assert!(b.periph.emac.push_rx(&frame));
        b.eth_step();
        let rdes0 = b.read32(desc).unwrap();
        assert_eq!(rdes0 & TDES_OWN, 0, "descriptor back to CPU");
        assert_ne!(rdes0 & RDES_FIRST, 0);
        assert_ne!(rdes0 & RDES_LAST, 0);
        assert_eq!((rdes0 >> 16) & 0x3fff, (frame.len() + 4) as u32, "FrameLength incl FCS");
        assert_ne!(b.read32(DMA + DMA_STATUS).unwrap() & ST_RI, 0, "recv_int bit6");
        assert_eq!(Device::irq_sources(&b.periph.emac), 1);
        assert_eq!(get_bytes(&mut b, buf, frame.len()), frame);
        let fcs_off = buf + frame.len() as u32;
        let fcs = b.read32(fcs_off & !3).unwrap();
        assert_eq!((fcs >> ((fcs_off & 3) * 8)) & 0xff, esp_soc::wifi::fcs(&frame) & 0xff, "FCS first byte at frame end");
        // SW_RST clears the IRQ again.
        b.write32(DMA + DMA_BUSMODE, BUS_SW_RST).unwrap();
        assert_eq!(Device::irq_sources(&b.periph.emac), 0);
        assert_eq!(b.read32(DMA + DMA_STATUS).unwrap() & ST_RI, 0);
    }

    /// Single-descriptor chained TX ring at fixed SRAM addrs; `extra` ORs into TDES0.
    fn tx_ring(b: &mut SocBus, frame: &[u8], extra: u32) -> u32 {
        let desc = L2MEM_LOW + 0x8000;
        let buf = L2MEM_LOW + 0x9000;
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
        let mut b = p4_bus();
        eth_setup(&mut b);
        b.periph.emac.relay = true;
        let frame: Vec<u8> = (0..60u8).map(|i| i.wrapping_mul(7).wrapping_add(1)).collect();
        let desc = tx_ring(&mut b, &frame, 0);
        // TFE+RFE: RX decode needs RFE (gmac_reg.h:660); low half survives the latch.
        b.write32(MAC + MAC_FLOW, FC_TFCE | FC_RFCE).unwrap();
        assert!(b.periph.emac.push_rx(&pause_frame(PAUSE_DST, 2)));
        assert_eq!(b.periph.emac.pause_quanta, 2);
        assert_eq!(b.read32(MAC + MAC_FLOW).unwrap() & 0xffff, FC_TFCE | FC_RFCE, "flow-control low half preserved");
        // One quanta per eth_step: two stalled steps, own-bit held, nothing relayed.
        b.eth_step();
        assert_eq!(b.periph.emac.pause_quanta, 1);
        assert_eq!(b.read32(MAC + MAC_FLOW).unwrap() >> 16, 1, "remaining quanta mirrored");
        assert_ne!(b.read32(desc).unwrap() & TDES_OWN, 0, "own-bit held during pause");
        assert_eq!(b.read32(DMA + DMA_STATUS).unwrap() & ST_TI, 0);
        b.eth_step();
        assert_eq!(b.periph.emac.pause_quanta, 0);
        assert_ne!(b.read32(desc).unwrap() & TDES_OWN, 0, "last quanta step still stalls");
        // Quanta exhausted: TX resumes on the next step.
        b.eth_step();
        assert_eq!(b.read32(desc).unwrap() & TDES_OWN, 0, "resumed after quanta");
        assert_eq!(b.periph.emac.take_tx(), vec![frame]);
    }

    #[test]
    fn rx_pause_frame_latches_quanta_and_counts() {
        let mut b = p4_bus();
        eth_setup(&mut b);
        b.write32(MAC + MAC_FLOW, FC_RFCE).unwrap(); // decode enable (gmac_reg.h:660)
        assert!(b.periph.emac.push_rx(&pause_frame(PAUSE_DST, 37)));
        assert_eq!(b.periph.emac.pause_frames, 1);
        assert_eq!(b.periph.emac.pause_quanta, 37);
        assert_eq!(b.read32(MAC + MAC_FLOW).unwrap() >> 16, 37, "quanta latched into PT");
        // A plain data frame and a non-PAUSE control frame do not count.
        let mut data = vec![0xabu8; 60];
        data[..6].copy_from_slice(&[0xff; 6]);
        assert!(b.periph.emac.push_rx(&data));
        let mut other = pause_frame(PAUSE_DST, 37);
        other[14..16].copy_from_slice(&[0, 2]);
        assert!(b.periph.emac.push_rx(&other));
        assert_eq!(b.periph.emac.pause_frames, 1);
        assert_eq!(b.periph.emac.pause_quanta, 37);
    }

    #[test]
    fn pause_rx_ignored_when_rfce_clear_and_upfd_unicast() {
        let mut b = p4_bus();
        eth_setup(&mut b);
        b.write32(MAC + MAC_ADDR0HI, 0x0100).unwrap();
        b.write32(MAC + MAC_ADDR0LO, 2).unwrap();
        b.write32(MAC + MAC_FLOW, FC_TFCE).unwrap(); // RFE=0: decode disabled (gmac_reg.h:660)
        assert!(b.periph.emac.push_rx(&pause_frame(PAUSE_DST, 37)));
        assert_eq!(b.periph.emac.pause_frames, 0, "RFE=0: PAUSE ignored (no count)");
        assert_eq!(b.periph.emac.pause_quanta, 0, "RFE=0: no holdoff latched");
        assert_eq!(b.read32(MAC + MAC_FLOW).unwrap() >> 16, 0);
        // RFE set: multicast PAUSE decodes and latches.
        b.write32(MAC + MAC_FLOW, FC_TFCE | FC_RFCE).unwrap();
        assert!(b.periph.emac.push_rx(&pause_frame(PAUSE_DST, 37)));
        assert_eq!(b.periph.emac.pause_frames, 1);
        assert_eq!(b.periph.emac.pause_quanta, 37);
        // Unicast-to-addr0 PAUSE only with UP (gmac_reg.h:673).
        assert!(b.periph.emac.push_rx(&pause_frame([2, 0, 0, 0, 0, 1], 9)));
        assert_eq!(b.periph.emac.pause_frames, 1, "UP=0: unicast PAUSE ignored");
        assert_eq!(b.periph.emac.pause_quanta, 37);
        b.write32(MAC + MAC_FLOW, FC_TFCE | FC_RFCE | FC_UPFD).unwrap();
        assert!(b.periph.emac.push_rx(&pause_frame([2, 0, 0, 0, 0, 1], 9)));
        assert_eq!(b.periph.emac.pause_frames, 2, "UP=1: unicast PAUSE decodes");
        assert_eq!(b.periph.emac.pause_quanta, 9);
    }

    #[test]
    fn pause_generation_rx_fifo_watermark_edge_and_fcbba() {
        let mut b = p4_bus();
        eth_setup(&mut b);
        b.periph.emac.relay = true;
        b.write32(MAC + MAC_ADDR0HI, 0x0100).unwrap();
        b.write32(MAC + MAC_ADDR0LO, 2).unwrap(); // addr0 02:00:00:00:00:01 (PAUSE SA)
        // TFE set, pause_time quanta sourced from PT[31:16] (gmac_reg.h:714).
        b.write32(MAC + MAC_FLOW, (0x1234 << 16) | FC_TFCE).unwrap();
        let mut dummy = vec![0xabu8; 60];
        dummy[..6].copy_from_slice(&[0xff; 6]);
        for _ in 0..RX_PAUSE_ACTIVATE - 1 { assert!(b.periph.emac.push_rx(&dummy)); }
        b.eth_step();
        assert_eq!(b.periph.emac.pause_tx_frames, 0, "below activate watermark: no PAUSE");
        assert!(b.periph.emac.push_rx(&dummy)); // occupancy crosses RX_PAUSE_ACTIVATE
        b.eth_step();
        assert_eq!(b.periph.emac.pause_tx_frames, 1, "crossing emits exactly one PAUSE");
        let got = b.periph.emac.take_tx();
        assert_eq!(got.len(), 1);
        let f = &got[0];
        assert_eq!(f.len(), 60);
        assert_eq!(f[..6], PAUSE_DST, "dst 01:80:c2:00:00:01");
        assert_eq!(f[6..12], [2, 0, 0, 0, 0, 1], "SA = address0");
        assert_eq!(f[12..14], [0x88, 0x08]);
        assert_eq!(f[14..16], [0, 1], "PAUSE opcode");
        assert_eq!(f[16..18], 0x1234u16.to_be_bytes(), "quanta = PT");
        b.eth_step();
        assert_eq!(b.periph.emac.pause_tx_frames, 1, "edge-triggered: no repeat above watermark");
        assert!(b.periph.emac.take_tx().is_empty());
        // FCB_BPA (gmac_reg.h:640) initiates one PAUSE and self-clears after TX.
        let flow = b.read32(MAC + MAC_FLOW).unwrap();
        b.write32(MAC + MAC_FLOW, flow | FC_FCBBA).unwrap();
        b.eth_step();
        assert_eq!(b.periph.emac.pause_tx_frames, 2);
        assert_eq!(b.read32(MAC + MAC_FLOW).unwrap() & FC_FCBBA, 0, "FCB_BPA self-clears (gmac_reg.h:631)");
        let got = b.periph.emac.take_tx();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0][16..18], 0x1234u16.to_be_bytes());
        // TFE clear (gmac_reg.h:651): FCB_BPA must not transmit any Pause frame.
        let flow = b.read32(MAC + MAC_FLOW).unwrap();
        b.write32(MAC + MAC_FLOW, (flow & !FC_TFCE) | FC_FCBBA).unwrap();
        b.eth_step();
        assert_eq!(b.periph.emac.pause_tx_frames, 2, "TFE=0 blocks generation");
        assert!(b.periph.emac.take_tx().is_empty());
    }

    #[test]
    fn pause_release_edge_emits_one_zero_quanta_and_tfce_dzpq_suppress() {
        let mut dummy = vec![0xabu8; 60];
        dummy[..6].copy_from_slice(&[0xff; 6]);
        // Watermark bus: assert, drain rx_in below DEACTIVATE, release edge.
        let mut b = p4_bus();
        eth_setup(&mut b);
        b.periph.emac.relay = true;
        b.write32(MAC + MAC_FLOW, (10 << 16) | FC_TFCE).unwrap(); // DZPQ clear (gmac_reg.h:703)
        for _ in 0..RX_PAUSE_ACTIVATE { assert!(b.periph.emac.push_rx(&dummy)); }
        b.eth_step();
        assert_eq!(b.periph.emac.pause_tx_frames, 1, "activate edge emits PAUSE");
        assert_eq!(b.periph.emac.plt_left, 6, "PLT=0: PT(10)-4 scheduled (gmac_reg.h:685)");
        let got = b.periph.emac.take_tx();
        assert_eq!(got[0][16..18], 10u16.to_be_bytes());
        // Release: occupancy dropped below DEACTIVATE (free > 2*num/3 side).
        b.periph.emac.rx_in.clear();
        b.eth_step();
        assert_eq!(b.periph.emac.pause_tx_frames, 2, "release edge emits de-assert");
        let got = b.periph.emac.take_tx();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0][..6], PAUSE_DST);
        assert_eq!(got[0][16..18], 0u16.to_be_bytes(), "zero-quanta de-assert (gmac_reg.h:697)");
        b.eth_step();
        assert_eq!(b.periph.emac.pause_tx_frames, 2, "once per release crossing");
        // TFE clear suppresses generation entirely (gmac_reg.h:651).
        let mut b = p4_bus();
        eth_setup(&mut b);
        b.periph.emac.relay = true;
        b.write32(MAC + MAC_FLOW, (10 << 16) | FC_TFCE).unwrap();
        for _ in 0..RX_PAUSE_ACTIVATE { assert!(b.periph.emac.push_rx(&dummy)); }
        b.eth_step();
        assert_eq!(b.periph.emac.pause_tx_frames, 1);
        let _ = b.periph.emac.take_tx();
        b.write32(MAC + MAC_FLOW, 10 << 16).unwrap(); // TFE clear
        b.periph.emac.rx_in.clear();
        b.eth_step();
        assert_eq!(b.periph.emac.pause_tx_frames, 1, "TFE=0 suppresses zero-quanta frame");
        assert!(b.periph.emac.take_tx().is_empty());
        // DZPQ set disables automatic zero-quanta generation (gmac_reg.h:703).
        let mut b = p4_bus();
        eth_setup(&mut b);
        b.periph.emac.relay = true;
        b.write32(MAC + MAC_FLOW, (10 << 16) | FC_TFCE | FC_DZPQ).unwrap();
        for _ in 0..RX_PAUSE_ACTIVATE { assert!(b.periph.emac.push_rx(&dummy)); }
        b.eth_step();
        assert_eq!(b.periph.emac.pause_tx_frames, 1, "DZPQ does not block asserted PAUSE");
        let _ = b.periph.emac.take_tx();
        b.periph.emac.rx_in.clear();
        b.eth_step();
        assert_eq!(b.periph.emac.pause_tx_frames, 1, "DZPQ=1: no zero-quanta de-assert");
        assert!(b.periph.emac.take_tx().is_empty());
    }

    #[test]
    fn pause_plt_retransmit_after_pt_minus_offset_steps() {
        let mut b = p4_bus();
        eth_setup(&mut b);
        b.periph.emac.relay = true;
        b.write32(MAC + MAC_FLOW, (10 << 16) | FC_TFCE).unwrap(); // PLT=2'b00: PT-4 (gmac_reg.h:685)
        let mut dummy = vec![0xabu8; 60];
        dummy[..6].copy_from_slice(&[0xff; 6]);
        for _ in 0..RX_PAUSE_ACTIVATE { assert!(b.periph.emac.push_rx(&dummy)); }
        b.eth_step();
        assert_eq!(b.periph.emac.pause_tx_frames, 1);
        assert_eq!(b.periph.emac.plt_left, 6);
        for _ in 0..5 { b.eth_step(); }
        assert_eq!(b.periph.emac.pause_tx_frames, 1, "no retransmit before PT-4 threshold");
        b.eth_step(); // 6th countdown step reaches the threshold
        assert_eq!(b.periph.emac.pause_tx_frames, 2, "one automatic PLT retransmit (gmac_reg.h:677)");
        let got = b.periph.emac.take_tx();
        assert_eq!(got.len(), 2);
        assert_eq!(got[1][16..18], 10u16.to_be_bytes());
        b.eth_step();
        assert_eq!(b.periph.emac.pause_tx_frames, 2, "one retransmit only (model choice, classic cadence)");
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
        let mut b = p4_bus();
        eth_setup(&mut b);
        b.periph.emac.relay = true;
        let desc = tx_ring(&mut b, &zeroed, 3 << TDES_CIC_SHIFT);
        b.eth_step();
        assert_eq!(b.read32(desc).unwrap() & TDES_OWN, 0);
        let got = b.periph.emac.take_tx();
        let mut want = zeroed.clone();
        want[24..26].copy_from_slice(&exp_ip.to_be_bytes());
        want[50..52].copy_from_slice(&exp_tcp.to_be_bytes());
        assert_eq!(got, vec![want], "CIC=3 inserts independently computed IP+TCP checksums");
        // CIC=1 (emac_hal.h:42): header only; TCP checksum field stays zero.
        let mut b = p4_bus();
        eth_setup(&mut b);
        b.periph.emac.relay = true;
        tx_ring(&mut b, &zeroed, 1 << TDES_CIC_SHIFT);
        b.eth_step();
        let got = b.periph.emac.take_tx();
        let mut want = zeroed.clone();
        want[24..26].copy_from_slice(&exp_ip.to_be_bytes());
        assert_eq!(got, vec![want], "CIC=1 inserts header checksum only");
        // CIC=0: untouched.
        let mut b = p4_bus();
        eth_setup(&mut b);
        b.periph.emac.relay = true;
        tx_ring(&mut b, &zeroed, 0);
        b.eth_step();
        assert_eq!(b.periph.emac.take_tx(), vec![zeroed]);
    }
    fn rx_ipv4_run(frame: &[u8], offload: bool) -> (u32, u32) {
        let mut b = p4_bus();
        eth_setup(&mut b);
        if offload { b.write32(MAC + MAC_CONFIG, MAC_DUPLEX | MAC_RX | MAC_TX | MAC_RXIPCOFFLOAD).unwrap(); }
        let desc = L2MEM_LOW + 0xa000;
        let buf = L2MEM_LOW + 0xb000;
        b.write32(desc, TDES_OWN).unwrap();
        b.write32(desc + 4, 2048 | TDES_CHAINED).unwrap();
        b.write32(desc + 8, buf).unwrap();
        b.write32(desc + 12, desc).unwrap();
        b.write32(desc + DESC_EXT_OFF, 0).unwrap();
        b.write32(DMA + DMA_RXBASE, desc).unwrap();
        assert!(b.periph.emac.push_rx(frame));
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
        let mut b = p4_bus();
        eth_setup(&mut b);
        b.periph.emac.relay = true;
        b.write32(MAC + PTP_TS_CTRL, PTP_EN_TS).unwrap();
        let desc = tx_ring(&mut b, &frame, TDES_TX_TS_EN);
        b.eth_step(); // first executed step: counter 0 -> 1
        assert_eq!(b.periph.emac.ts_tx_snapshot, 1);
        assert_ne!(b.read32(desc).unwrap() & TDES_TS_STATUS, 0, "TxTimestampStatus (:73)");
        assert_eq!(b.read32(desc + DESC_TS_LO).unwrap(), 1, "TimeStampLow (:102)");
        assert_eq!(b.read32(desc + DESC_TS_HI).unwrap(), 0, "TimeStampHigh (:103)");
        // TDES25 set, PTP en_timestamp clear: generator suspended (gmac_reg.h:2488).
        let mut b = p4_bus();
        eth_setup(&mut b);
        b.periph.emac.relay = true;
        let desc = tx_ring(&mut b, &frame, TDES_TX_TS_EN);
        b.eth_step();
        assert_eq!(b.read32(desc).unwrap() & TDES_TS_STATUS, 0, "en_timestamp=0: no latch");
        assert_eq!(b.read32(desc + DESC_TS_LO).unwrap(), 0);
        // PTP on, TDES25 clear: no latch.
        let mut b = p4_bus();
        eth_setup(&mut b);
        b.periph.emac.relay = true;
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
            let mut b = p4_bus();
            eth_setup(&mut b);
            if ptp_ctrl != 0 { b.write32(MAC + PTP_TS_CTRL, ptp_ctrl).unwrap(); }
            let desc = L2MEM_LOW + 0xa000;
            let buf = L2MEM_LOW + 0xb000;
            b.write32(desc, TDES_OWN).unwrap();
            b.write32(desc + 4, 2048 | TDES_CHAINED).unwrap();
            b.write32(desc + 8, buf).unwrap();
            b.write32(desc + 12, desc).unwrap();
            b.write32(DMA + DMA_RXBASE, desc).unwrap();
            assert!(b.periph.emac.push_rx(&frame));
            b.eth_step();
            (b, desc)
        };
        // en_timestamp + en_ts4all (gmac_reg.h:2550): latch + shared bit7 (emac_hal.h:126).
        let (mut b, desc) = rx_run(PTP_EN_TS | PTP_EN_TS4ALL);
        assert_eq!(b.periph.emac.ts_rx_snapshot, 1);
        assert_eq!(b.read32(desc + DESC_TS_LO).unwrap(), 1, "TimeStampLow (:180)");
        assert_eq!(b.read32(desc + DESC_TS_HI).unwrap(), 0, "TimeStampHigh (:181)");
        assert_ne!(b.read32(desc).unwrap() & RDES_IPCKSUM_ERR, 0, "TSAvail share of shared bit7 (:126)");
        // Either gate clear: no latch, bit7 clear (checksum offload is off here).
        for ctrl in [PTP_EN_TS, PTP_EN_TS4ALL, 0] {
            let (mut b, desc) = rx_run(ctrl);
            assert_eq!(b.periph.emac.ts_rx_snapshot, 0, "ctrl {ctrl:#x}: no latch");
            assert_eq!(b.read32(desc + DESC_TS_LO).unwrap(), 0);
            assert_eq!(b.read32(desc).unwrap() & RDES_IPCKSUM_ERR, 0);
        }
    }

    fn pmt_setup(enable: bool) -> SocBus {
        let mut b = p4_bus();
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
        assert!(b.periph.emac.push_rx(&magic_frame(own, 16)));
        assert_eq!(b.periph.emac.pmt_magic_frames, 1);
        assert_ne!(b.read32(MAC + MAC_INTS).unwrap() & INTS_PMTIS, 0, "INTSTATUS.PMTIS (gmac_reg.h:1203)");
        assert_ne!(b.read32(DMA + DMA_STATUS).unwrap() & DMA_GPI, 0, "DMA GPI mirror bit28 (gmac_reg.h:3852)");
        assert_eq!(Device::irq_sources(&b.periph.emac), 1, "MAC-level PMT folds into source 92");
        assert!(eth_irq(&b));
        // First PMT_CSR read: mgkprcvd set, PWRDWN already self-cleared by the latch (:939).
        let csr = b.read32(MAC + MAC_PMT_CSR).unwrap();
        assert_ne!(csr & PMT_MGKPRCVD, 0, "mgkprcvd wake latch (:973)");
        assert_eq!(csr & PMT_PWRDN, 0, "PWRDWN self-clears on wake (:939)");
        assert_eq!(b.read32(MAC + MAC_PMT_CSR).unwrap() & PMT_MGKPRCVD, 0, "clear-on-read (:971)");
        assert_eq!(b.read32(MAC + MAC_INTS).unwrap() & INTS_PMTIS, 0, "PMTIS drained (:1199)");
        assert_eq!(b.read32(DMA + DMA_STATUS).unwrap() & DMA_GPI, 0, "GPI mirror drained");
        assert_eq!(Device::irq_sources(&b.periph.emac), 0);
        // 15 repeats and a foreign dst do not trigger; nor does disabled mgkpkten.
        // pwrdwn consumes only a latched wake frame: non-wake pushes under
        // pwrdwn drop (false); with mgkpkten disabled (pwrdwn=0) the addr0
        // unicast passes the DA filter and queues (true).
        for (dst, reps, en) in [(own, 15usize, true), ([2, 0, 0, 0, 0, 2], 16, true), (own, 16, false)] {
            let mut b = pmt_setup(en);
            assert_eq!(b.periph.emac.push_rx(&magic_frame(dst, reps)), dst == own && (!en || reps == 16));
            assert_eq!(b.periph.emac.pmt_magic_frames, 0);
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
    fn wakeup_setup() -> SocBus {
        let mut b = p4_bus();
        eth_setup(&mut b);
        b.write32(MAC + MAC_ADDR0HI, 0x0100).unwrap();
        b.write32(MAC + MAC_ADDR0LO, 2).unwrap(); // addr0 = 02:00:00:00:00:01
        b.write32(MAC + MAC_PMT_CSR, PMT_PWRDN | PMT_RWKPKTEN | PMT_RWKFILTRST).unwrap(); // RWKPTR:=0
        b
    }
    /// Program filter 0 via the RWKPTR window (ptr0..7 successive RWUFFR writes).
    fn program_filter0(b: &mut SocBus, mask: u32, offset: u32, ctrl: u32, crc: u16) {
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
        assert!(b.periph.emac.push_rx(&wake_frame(uni, pat)));
        assert_eq!(b.periph.emac.pmt_wakeup_frames, 1);
        assert_ne!(b.read32(MAC + MAC_INTS).unwrap() & INTS_PMTIS, 0, "PMTIS via shared PMT path (gmac_reg.h:1203)");
        assert_ne!(b.read32(DMA + DMA_STATUS).unwrap() & DMA_GPI, 0, "DMA GPI mirror");
        assert_ne!(b.read32(MAC + MAC_PMT_CSR).unwrap() & PMT_RWKPRCVD, 0, "rwkprcvd latch (gmac_reg.h:983)");
        assert_eq!(b.read32(MAC + MAC_PMT_CSR).unwrap() & PMT_RWKPRCVD, 0, "clear-on-read drains it");
        assert_eq!(b.read32(MAC + MAC_INTS).unwrap() & INTS_PMTIS, 0);
        // Mask honored: byte at offset+3 is unmasked (j3 clear) so changing it still matches.
        let mut b = wakeup_setup();
        program_filter0(&mut b, 0b111, 14, 1, crc);
        assert!(b.periph.emac.push_rx(&wake_frame(uni, [0xde, 0xad, 0xbe, 0x00])));
        assert_eq!(b.periph.emac.pmt_wakeup_frames, 1, "unmasked byte variation still matches");
        // Non-match: a masked byte differs -> CRC differs -> no latch.
        let mut b = wakeup_setup();
        program_filter0(&mut b, 0b111, 14, 1, crc);
        assert!(!b.periph.emac.push_rx(&wake_frame(uni, [0xde, 0xae, 0xbe, 0xef])), "pwrdwn drops non-wake frames (gmac_reg.h:938)");
        assert_eq!(b.periph.emac.pmt_wakeup_frames, 0);
        assert_eq!(b.read32(MAC + MAC_PMT_CSR).unwrap() & PMT_RWKPRCVD, 0);
        // Address-type lane: multicast-only filter ignores unicast, accepts multicast.
        let mut b = wakeup_setup();
        program_filter0(&mut b, 0b111, 14, 1 | (1 << 3), crc);
        assert!(!b.periph.emac.push_rx(&wake_frame(uni, pat)), "pwrdwn drop: lane ignores unicast");
        assert_eq!(b.periph.emac.pmt_wakeup_frames, 0, "multicast-only lane ignores unicast (emac_mac_struct.h:140)");
        assert!(b.periph.emac.push_rx(&wake_frame([1, 0, 0, 0, 0, 2], pat)));
        assert_eq!(b.periph.emac.pmt_wakeup_frames, 1, "multicast lane accepts multicast dst");
        // rwkpkten gate (gmac_reg.h:964): filter match without the enable does not latch.
        let mut b = wakeup_setup();
        program_filter0(&mut b, 0b111, 14, 1, crc);
        b.write32(MAC + MAC_PMT_CSR, PMT_PWRDN).unwrap(); // rwkpkten=0
        assert!(!b.periph.emac.push_rx(&wake_frame(uni, pat)), "pwrdwn drop: no wake latch");
        assert_eq!(b.periph.emac.pmt_wakeup_frames, 0, "rwkpkten=0 blocks wakeup events");
        // glblucast (gmac_reg.h:992): any addr0 unicast is a wakeup frame, filters disabled.
        let mut b = wakeup_setup();
        b.write32(MAC + MAC_PMT_CSR, PMT_PWRDN | PMT_RWKPKTEN | PMT_GLBLUCAST).unwrap();
        assert!(b.periph.emac.push_rx(&wake_frame([2, 0, 0, 0, 0, 1], pat)));
        assert_eq!(b.periph.emac.pmt_wakeup_frames, 1, "glblucast addr0 unicast wakes");
        assert_ne!(b.read32(MAC + MAC_PMT_CSR).unwrap() & PMT_RWKPRCVD, 0);
        // After the wake PWRDWN has self-cleared (:939); the foreign unicast is
        // now rejected by the DA filter instead (dst != addr0).
        assert!(!b.periph.emac.push_rx(&wake_frame(uni, pat)), "foreign unicast: no wake, DA-filtered out");
        assert_eq!(b.periph.emac.pmt_wakeup_frames, 1, "foreign unicast is not glblucast for addr0");
    }
    #[test]
    fn mac_level_interrupts_rgmii_link_change_masks_and_ro_status() {
        let mut b = p4_bus();
        eth_setup(&mut b);
        assert_eq!(Device::irq_sources(&b.periph.emac), 0);
        // Link seam change latches RGSMIIIS (gmac_reg.h:1163) -> GLI mirror + source 92.
        assert!(b.periph.emac.set_phy_link(false));
        assert_ne!(b.read32(MAC + MAC_INTS).unwrap() & INTS_RGSMIIIS, 0, "RGSMIIIS (:1170)");
        assert_ne!(b.read32(DMA + DMA_STATUS).unwrap() & DMA_GLI, 0, "GLI mirror bit26 (:3827)");
        assert_eq!(Device::irq_sources(&b.periph.emac), 1);
        assert!(eth_irq(&b));
        // Reg54 (+0xd8) read clears RGSMIIIS (:1166) and composes LNKSTS=0 (link down).
        let v = b.read32(MAC + MAC_RGMII_STS).unwrap();
        assert_eq!(v & RGMII_LNKSTS, 0, "LNKSTS follows the seam (down)");
        assert_eq!(b.read32(MAC + MAC_INTS).unwrap() & INTS_RGSMIIIS, 0, "Reg54 read clears (:1166)");
        assert_eq!(Device::irq_sources(&b.periph.emac), 0);
        assert!(b.periph.emac.set_phy_link(true));
        assert_eq!(Device::irq_sources(&b.periph.emac), 1, "link-up change latches again");
        let v = b.read32(MAC + MAC_RGMII_STS).unwrap();
        assert_ne!(v & RGMII_LNKSTS, 0, "LNKSTS up");
        assert_eq!(Device::irq_sources(&b.periph.emac), 0);
        // INTMASK.RGSMIIIM (gmac_reg.h:1293) gates GLI + source 92, not the latch.
        assert!(b.periph.emac.set_phy_link(false));
        b.write32(MAC + MAC_INTMASK, INTS_RGSMIIIS).unwrap();
        assert_ne!(b.read32(MAC + MAC_INTS).unwrap() & INTS_RGSMIIIS, 0, "status still latched");
        assert_eq!(b.read32(DMA + DMA_STATUS).unwrap() & DMA_GLI, 0, "masked GLI mirror");
        assert_eq!(Device::irq_sources(&b.periph.emac), 0, "masked: no source 92");
        b.write32(MAC + MAC_INTMASK, 0).unwrap();
        assert_eq!(Device::irq_sources(&b.periph.emac), 1, "unmasked again");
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
        assert!(b.periph.emac.push_rx(&magic_frame(own, 16)));
        assert_ne!(b.read32(MAC + MAC_INTS).unwrap() & INTS_PMTIS, 0, "PMTIS latched");
        assert_eq!(b.read32(DMA + DMA_STATUS).unwrap() & DMA_GPI, 0, "PMTIM masks GPI mirror");
        assert_eq!(Device::irq_sources(&b.periph.emac), 0, "PMTIM masks source 92");
        b.write32(MAC + MAC_INTMASK, 0).unwrap();
        assert_eq!(Device::irq_sources(&b.periph.emac), 1, "unmasked PMT raises source 92");
    }

    fn da_setup() -> SocBus {
        let mut b = p4_bus();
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
        assert!(b.periph.emac.push_rx(&da_frame(own)), "addr0 unicast accepted");
        assert!(!b.periph.emac.push_rx(&da_frame(a3)), "addr3 not yet programmed: dropped");
        // Program addr3 (hi 0x58, lo 0x5c; gmac_reg.h:1493,1530) with AE bit31 (:1518).
        b.write32(MAC + 0x58, (1 << 31) | 0x0300).unwrap();
        b.write32(MAC + 0x5c, 2).unwrap();
        assert!(b.periph.emac.push_rx(&da_frame(a3)), "addr3 unicast accepted");
        let queued = b.periph.emac.rx_in.len();
        assert!(!b.periph.emac.push_rx(&da_frame(foreign)), "foreign unicast dropped");
        assert_eq!(b.periph.emac.rx_in.len(), queued);
        assert!(b.periph.emac.push_rx(&da_frame([0xff; 6])), "broadcast passes (DBF clear, gmac_reg.h:393)");
        // Mask byte control (MBC_3 bit29, gmac_reg.h:1506): masks the last byte.
        b.write32(MAC + 0x58, (1 << 31) | (1 << 29) | 0x0300).unwrap();
        assert!(b.periph.emac.push_rx(&da_frame([2, 0, 0, 0, 0, 0x77])), "masked last byte still matches addr3");
        // Clearing AE removes the entry (gmac_reg.h:1518).
        b.write32(MAC + 0x58, 0x0300).unwrap();
        assert!(!b.periph.emac.push_rx(&da_frame(a3)), "disabled addr3 no longer matches");
        // SA-role entry (bit30, gmac_reg.h:1514) is not a DA entry.
        b.write32(MAC + 0x58, (1 << 31) | (1 << 30) | 0x0300).unwrap();
        assert!(!b.periph.emac.push_rx(&da_frame(a3)), "SA-role addr3 does not match DA");
        // Promiscuous pmode (gmac_reg.h:344) passes foreign unicast again.
        b.write32(MAC + MAC_FF, FF_PMODE).unwrap();
        assert!(b.periph.emac.push_rx(&da_frame(foreign)), "pmode passes all frames (:344)");
        // Receive-all bit31 (:497) likewise with pmode clear.
        b.write32(MAC + MAC_FF, FF_RECEIVE_ALL).unwrap();
        assert!(b.periph.emac.push_rx(&da_frame(foreign)), "receive_all passes all frames (:497)");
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
        assert!(b.periph.emac.push_rx(&frame(sa_foreign)), "SAF=0 forwards foreign SA (:442)");
        // Program SA-role addr1 (hi 0x48, lo 0x4c; gmac_reg.h:1385,1428):
        // AE bit31 (:1419) + SA bit30 (:1412), SA = 02:00:00:00:00:07.
        b.write32(MAC + 0x48, (1 << 31) | (1 << 30) | 0x0700).unwrap();
        b.write32(MAC + 0x4c, 2).unwrap();
        assert!(b.periph.emac.push_rx(&frame(sa_foreign)), "SAF still 0: programmed SA not yet enforced");
        // SAF=1 (:442): match passes, foreign drops.
        b.write32(MAC + MAC_FF, FF_SAFE).unwrap();
        assert!(b.periph.emac.push_rx(&frame(sa_ok)), "SA match passes with SAF=1 (:442)");
        let queued = b.periph.emac.rx_in.len();
        assert!(!b.periph.emac.push_rx(&frame(sa_foreign)), "foreign SA dropped with SAF=1 (:442)");
        assert_eq!(b.periph.emac.rx_in.len(), queued);
        // Mask byte control (MBC_1 bit29, gmac_reg.h:1403): masks the last SA byte.
        b.write32(MAC + 0x48, (1 << 31) | (1 << 30) | (1 << 29) | 0x0700).unwrap();
        assert!(b.periph.emac.push_rx(&frame([2, 0, 0, 0, 0, 0x77])), "masked last SA byte still matches (:1403)");
        assert!(!b.periph.emac.push_rx(&frame([3, 0, 0, 0, 0, 7])), "unmasked SA byte mismatch drops");
        // SAIF=1 (gmac_reg.h:428): inverse — matches marked failing, foreign passes.
        b.write32(MAC + 0x48, (1 << 31) | (1 << 30) | 0x0700).unwrap();
        b.write32(MAC + MAC_FF, FF_SAFE | FF_SAIF).unwrap();
        assert!(!b.periph.emac.push_rx(&frame(sa_ok)), "SAIF=1: SA match marked failing (:428)");
        assert!(b.periph.emac.push_rx(&frame(sa_foreign)), "SAIF=1: foreign SA passes (:428)");
        // SAIF alone (SAF=0) forwards regardless (gmac_reg.h:442).
        b.write32(MAC + MAC_FF, FF_SAIF).unwrap();
        assert!(b.periph.emac.push_rx(&frame(sa_ok)), "SAF=0 forwards even SA matches (:442)");
        // Clearing SA bit makes addr1 a DA entry: no longer an SA register,
        // so with SAF=1 nothing matches SA and frames drop.
        b.write32(MAC + 0x48, (1 << 31) | (1 << 24) | 0x0700).unwrap();
        b.write32(MAC + MAC_FF, FF_SAFE).unwrap();
        assert!(!b.periph.emac.push_rx(&frame(sa_ok)), "DA-role entry is not an SA register (:1412)");
        // pmode passes irrespective of SA (gmac_reg.h:344) even with SAF=1.
        b.write32(MAC + MAC_FF, FF_SAFE | FF_PMODE).unwrap();
        assert!(b.periph.emac.push_rx(&frame(sa_foreign)), "pmode passes foreign SA (:344)");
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
        assert!(!b.periph.emac.push_rx(&data(mdns)), "foreign multicast dropped by default");
        // HMC set (gmac_reg.h:366), table zero: still dropped; setting the
        // sourced bit in the sourced word accepts; clearing drops again.
        b.write32(MAC + MAC_FF, FF_HMC).unwrap();
        assert!(!b.periph.emac.push_rx(&data(mdns)), "HMC on, hash bit clear: dropped (:366)");
        b.write32(MAC + MAC_HASH_HIGH, 1 << 16).unwrap();
        assert_eq!(b.read32(MAC + MAC_HASH_HIGH).unwrap(), 1 << 16, "HASH_HIGH +0x08 storage (gmac_reg.h:506)");
        assert!(b.periph.emac.push_rx(&data(mdns)), "HMC on, HIGH bit16 set: mDNS accepted");
        b.write32(MAC + MAC_HASH_HIGH, 0).unwrap();
        assert!(!b.periph.emac.push_rx(&data(mdns)), "hash bit cleared: dropped again");
        // LOW word carries bits 0..32.
        b.write32(MAC + MAC_HASH_LOW, 1 << 1).unwrap();
        assert_eq!(b.read32(MAC + MAC_HASH_LOW).unwrap(), 1 << 1, "HASH_LOW +0x0c storage (gmac_reg.h:519)");
        assert!(b.periph.emac.push_rx(&data(v6all)), "HMC on, LOW bit1 set: IPv6 all-nodes accepted");
        assert!(!b.periph.emac.push_rx(&data(mdns)), "LOW bit does not accept HIGH-bit address");
        // HPF clear with HMC set = hash only (gmac_reg.h:447-451): a perfect
        // entry alone does not accept while its hash bit is clear.
        b.write32(MAC + 0x50, (1 << 31) | 0xfb00).unwrap(); // addr2 hi (gmac_reg.h:1442)
        b.write32(MAC + 0x54, 0x005e_0001).unwrap(); // addr2 lo (:1479)
        assert!(!b.periph.emac.push_rx(&data(mdns)), "HPF=0,HMC=1: perfect alone does not pass (:453)");
        // HPF set = perfect OR hash (gmac_reg.h:447): perfect now accepts.
        b.write32(MAC + MAC_FF, FF_HMC | FF_HPF).unwrap();
        assert!(b.periph.emac.push_rx(&data(mdns)), "HPF=1: perfect match accepted (:453)");
        // PM (pam, gmac_reg.h:384) passes all multicast with the table cleared.
        b.write32(MAC + MAC_HASH_LOW, 0).unwrap();
        b.write32(MAC + MAC_FF, FF_PAM).unwrap();
        assert!(b.periph.emac.push_rx(&data(mdns)), "PM passes all multicast (:384)");
        // Perfect match with pam/HMC clear (addr2 already programmed above).
        b.write32(MAC + MAC_FF, 0).unwrap();
        assert!(b.periph.emac.push_rx(&data(mdns)), "perfect multicast match accepted");
        // Masking byte0 (MBC_2 bit24, gmac_reg.h:1451) accepts any odd first byte.
        b.write32(MAC + 0x50, (1 << 31) | (1 << 24) | 0xfb00).unwrap();
        assert!(b.periph.emac.push_rx(&data([0x03, 0x00, 0x5e, 0x00, 0x00, 0xfb])), "masked group multicast accepted (:1451)");
        // Disabling addr2 removes the perfect match again.
        b.write32(MAC + 0x50, 0xfb00).unwrap();
        assert!(!b.periph.emac.push_rx(&data(mdns)), "disabled entry: multicast dropped again");
        // DAIF (gmac_reg.h:375) covers multicast: inverse of the hash result.
        b.write32(MAC + MAC_FF, FF_HMC | FF_DAIF).unwrap();
        b.write32(MAC + MAC_HASH_HIGH, 1 << 16).unwrap();
        assert!(!b.periph.emac.push_rx(&data(mdns)), "DAIF=1: hash-matched multicast marked failing (:375)");
        b.write32(MAC + MAC_HASH_HIGH, 0).unwrap();
        assert!(b.periph.emac.push_rx(&data(mdns)), "DAIF=1: hash-unmatched multicast passes (:375)");
        // DAIF unicast pin: inverse perfect match.
        let own = data([2, 0, 0, 0, 0, 1]);
        let foreign_uni = data([2, 0, 0, 0, 0, 9]);
        assert!(!b.periph.emac.push_rx(&own), "DAIF=1: addr0 unicast marked failing (:375)");
        assert!(b.periph.emac.push_rx(&foreign_uni), "DAIF=1: foreign unicast passes (:375)");
        // Broadcast path unchanged: DBF decides even with PM/HMC/table on.
        b.write32(MAC + MAC_FF, FF_PAM | FF_HMC).unwrap();
        b.write32(MAC + MAC_HASH_HIGH, 0xffff_ffff).unwrap();
        b.write32(MAC + MAC_HASH_LOW, 0xffff_ffff).unwrap();
        assert!(b.periph.emac.push_rx(&data([0xff; 6])), "broadcast passes with DBF clear (:393)");
        b.write32(MAC + MAC_FF, FF_PAM | FF_HMC | FF_DBF).unwrap();
        assert!(!b.periph.emac.push_rx(&data([0xff; 6])), "DBF blocks broadcast regardless (:393)");
        // Control frames bypass the DA stage (PAUSE behaviour preserved);
        // the same DA as a data frame is filtered.
        b.write32(MAC + MAC_FF, 0).unwrap();
        b.write32(MAC + MAC_HASH_HIGH, 0).unwrap();
        b.write32(MAC + MAC_HASH_LOW, 0).unwrap();
        let mut ctrl = da_frame(PAUSE_DST);
        ctrl[12..14].copy_from_slice(&[0x88, 0x08]);
        assert!(b.periph.emac.push_rx(&ctrl), "control frame (8808) bypasses DA stage");
        assert!(!b.periph.emac.push_rx(&da_frame(PAUSE_DST)), "same DA as data frame is filtered");
    }

    fn mdio_write(b: &mut SocBus, reg: u32, data: u16) {
        // IDF emac_esp32_write_phy_reg: data first, then the busy-launched cmd.
        b.write32(MAC + MAC_GMIIDATA, data as u32).unwrap();
        b.write32(MAC + MAC_GMIIADDR, (reg << 6) | GMII_WRITE | 1).unwrap(); // miiwrite=1 + busy
    }

    fn mdio_read(b: &mut SocBus, reg: u32) -> u32 {
        // emac_esp32_read_phy_reg: miiwrite=0 (read) + busy=1 launch, poll busy.
        b.write32(MAC + MAC_GMIIADDR, (reg << 6) | 1).unwrap();
        assert_eq!(b.read32(MAC + MAC_GMIIADDR).unwrap() & 1, 0, "busy completes synchronously");
        b.read32(MAC + MAC_GMIIDATA).unwrap() & 0xffff
    }

    /// One GMIIADDR bitfield RMW step, exactly as the IDF emac_ll setters
    /// (esp32p4 emac_ll.h:160-183) update the register field by field.
    fn gmii_rmw(b: &mut SocBus, mask: u32, val: u32) {
        let v = b.read32(MAC + MAC_GMIIADDR).unwrap();
        b.write32(MAC + MAC_GMIIADDR, (v & !mask) | val).unwrap();
    }

    /// IDF emac_hal_set_phy_cmd field RMWs in driver order (phy addr, reg,
    /// write-mode), then the busy=1 launch store; poll busy clear.
    fn idf_phy_read(b: &mut SocBus, phy: u32, reg: u32) -> u32 {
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
    fn idf_phy_write(b: &mut SocBus, phy: u32, reg: u32, data: u16) {
        b.write32(MAC + MAC_GMIIDATA, data as u32).unwrap();
        gmii_rmw(b, 0x1f << 11, phy << 11);
        gmii_rmw(b, 0x1f << 6, reg << 6);
        gmii_rmw(b, GMII_WRITE, GMII_WRITE);
        gmii_rmw(b, 1, 1);
        assert_eq!(b.read32(MAC + MAC_GMIIADDR).unwrap() & 1, 0, "busy completes synchronously");
    }

    #[test]
    fn mdio_phy_registers_link_seam_and_bmcr_reset() {
        let mut b = p4_bus();
        eth_clock(&mut b, true);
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
        assert!(b.periph.emac.set_phy_link(false));
        let bmsr = mdio_read(&mut b, PHY_BMSR as u32) as u16;
        assert_eq!(bmsr & BMSR_LINK, 0, "link down through the seam");
        assert!(b.periph.emac.set_phy_link(true));
        // BMCR reset reseeds the PHY (reset bit self-clears).
        mdio_write(&mut b, PHY_BMCR as u32, BMCR_RESET);
        assert_eq!(mdio_read(&mut b, PHY_BMCR as u32) & BMCR_RESET as u32, 0);
        assert_eq!(mdio_read(&mut b, PHY_ANAR as u32), PHY_ANAR_SEED as u32);
    }

    #[test]
    fn socbus_relay_seam_tx_rx_and_phy_link() {
        let mut b = p4_bus();
        eth_clock(&mut b, true);
        b.write32(MAC + MAC_CONFIG, MAC_DUPLEX | MAC_RX | MAC_TX).unwrap();
        b.write32(DMA + DMA_INTEN, 0x1_0041).unwrap();
        b.write32(DMA + DMA_OPMODE, OP_RX_START | OP_TX_START).unwrap();
        esp_soc::SocBus::set_phy_link(&mut b, true).unwrap();
        assert!(b.periph.emac.phy_link_up());
        // TX: one chained descriptor delivers through the trait seam on tick.
        let frame: Vec<u8> = (0..60u8).map(|i| i.wrapping_mul(3).wrapping_add(2)).collect();
        let desc = L2MEM_LOW + 0xc000;
        let buf = L2MEM_LOW + 0xd000;
        put_bytes(&mut b, buf, &frame);
        b.write32(desc, TDES_OWN | TDES_CHAINED | TDES_FIRST | TDES_LAST | TDES_IOC).unwrap();
        b.write32(desc + 4, frame.len() as u32).unwrap();
        b.write32(desc + 8, buf).unwrap();
        b.write32(desc + 12, desc + DESC_SIZE).unwrap();
        b.write32(desc + DESC_SIZE, 0).unwrap();
        b.write32(DMA + DMA_TXBASE, desc).unwrap();
        b.write32(DMA + DMA_TXPOLL, 1).unwrap();
        // Without relay the frames stay queued in the model.
        emu_core::Bus::tick(&mut b, 64);
        assert!(esp_soc::SocBus::take_ethernet_frames(&mut b).is_empty());
        esp_soc::SocBus::set_ethernet_relay(&mut b, true).unwrap();
        assert_eq!(esp_soc::SocBus::take_ethernet_frames(&mut b), vec![frame.clone()]);
        // RX: the trait seam queues into the armed RX ring.
        let rdesc = L2MEM_LOW + 0xe000;
        let rbuf = L2MEM_LOW + 0xe100;
        let mut rframe = vec![0x5au8; 42];
        rframe[..6].copy_from_slice(&[0xff; 6]);
        rframe[12] = 0x08;
        b.write32(rdesc, TDES_OWN).unwrap();
        b.write32(rdesc + 4, 2048 | TDES_CHAINED).unwrap();
        b.write32(rdesc + 8, rbuf).unwrap();
        b.write32(rdesc + 12, rdesc).unwrap();
        b.write32(DMA + DMA_RXBASE, rdesc).unwrap();
        esp_soc::SocBus::receive_ethernet_frame(&mut b, &rframe).unwrap();
        emu_core::Bus::tick(&mut b, 64);
        let rdes0 = b.read32(rdesc).unwrap();
        assert_eq!((rdes0 >> 16) & 0x3fff, (rframe.len() + 4) as u32);
        assert_eq!(get_bytes(&mut b, rbuf, rframe.len()), rframe);
    }

    /// The IDF P4 driver init guest sequence (esp_eth_mac_esp.c:822-823 clock +
    /// LP_AON reset, :541-550 SW_RST poll, emac_hal_init_mac_default /
    /// init_dma_default register writes, :834 source allocation): clock on,
    /// reset pulses, MAC/DMA programming, MDIO PHY identification, link seam,
    /// then one TX descriptor walk and one RX fill with exact bytes.
    #[test]
    fn driver_init_sequence_mdio_link_tx_and_rx() {
        let mut b = p4_bus();
        // emac_ll_enable_bus_clock(0, true) + emac_ll_reset_register(0)
        // (esp_eth_mac_esp.c:822-823; emac_ll.h:831-837, 855-861).
        eth_clock(&mut b, true);
        b.write32(0x5011_104c, 1 << 30).unwrap();
        b.write32(0x5011_104c, 0).unwrap();
        // emac_hal_reset (SW_RST) and the poll loop sees it clear at once.
        b.write32(DMA + DMA_BUSMODE, BUS_SW_RST).unwrap();
        assert_eq!(b.read32(DMA).unwrap() & BUS_SW_RST, 0, "reset done on first poll");
        // emac_hal_set_csr_clock_range writes miicsrclk [5:2] of GMIIADDRESS;
        // the field is storage until a transfer strobes it (mdio tests cover).
        b.write32(MAC + MAC_GMIIADDR, 3 << 2).unwrap();
        // emac_hal_init_mac_default: duplex reads 1, RX+TX on after start config.
        b.write32(MAC + MAC_CONFIG, MAC_RX | MAC_TX).unwrap();
        assert_eq!(b.read32(MAC).unwrap(), MAC_DUPLEX | MAC_RX | MAC_TX);
        // emac_hal_set_address: addr0 hi (enable bit31 forced) + lo.
        b.write32(MAC + MAC_ADDR0HI, 0x0100).unwrap();
        b.write32(MAC + MAC_ADDR0LO, 0x0000_0002).unwrap();
        assert_eq!(b.read32(MAC + MAC_ADDR0HI).unwrap(), (1 << 31) | 0x0100);
        // emac_hal_init_dma_default: busmode burst bits are storage; poll done above.
        b.write32(DMA + DMA_BUSMODE, (1 << 16) | (2 << 8)).unwrap();
        assert_ne!(b.read32(DMA).unwrap() & ((1 << 16) | (2 << 8)), 0);
        // Descriptor rings in L2MEM at the P4 64-byte stride, chained (the
        // esp_eth_mac_esp_dma.c:73,93 layout the P4 driver builds).
        let tdesc = L2MEM_LOW + 0x1_0000;
        let tbuf = L2MEM_LOW + 0x1_1000;
        let rdesc = L2MEM_LOW + 0x1_2000;
        let rbuf = L2MEM_LOW + 0x1_3000;
        let frame: Vec<u8> = (0..60u32).map(|i| (i * 5 + 3) as u8).collect();
        put_bytes(&mut b, tbuf, &frame);
        b.write32(tdesc, TDES_OWN | TDES_CHAINED | TDES_FIRST | TDES_LAST | TDES_IOC).unwrap();
        b.write32(tdesc + 4, frame.len() as u32).unwrap();
        b.write32(tdesc + 8, tbuf).unwrap();
        b.write32(tdesc + 12, tdesc).unwrap(); // ring of one, chained
        b.write32(rdesc, TDES_OWN).unwrap();
        b.write32(rdesc + 4, 2048 | TDES_CHAINED).unwrap();
        b.write32(rdesc + 8, rbuf).unwrap();
        b.write32(rdesc + 12, rdesc).unwrap();
        // emac_hal_start: base addresses, interrupt enable, both engines run.
        b.write32(DMA + DMA_TXBASE, tdesc).unwrap();
        b.write32(DMA + DMA_RXBASE, rdesc).unwrap();
        b.write32(DMA + DMA_INTEN, 0x1_0041).unwrap();
        b.write32(DMA + DMA_OPMODE, OP_RX_START | OP_TX_START).unwrap();
        // PHY identification over MDIO, then link up through the host seam:
        // BMSR link bit (the driver polls this to bring the interface up).
        assert_eq!(mdio_read(&mut b, PHY_ID1 as u32), 0x0007);
        assert_eq!(mdio_read(&mut b, PHY_ID2 as u32), 0xc0f1);
        esp_soc::SocBus::set_phy_link(&mut b, false).unwrap();
        assert_eq!(mdio_read(&mut b, PHY_BMSR as u32) & BMSR_LINK as u32, 0);
        esp_soc::SocBus::set_phy_link(&mut b, true).unwrap();
        assert_ne!(mdio_read(&mut b, PHY_BMSR as u32) & BMSR_LINK as u32, 0);
        // One frame out through the relay seam, exact bytes.
        esp_soc::SocBus::set_ethernet_relay(&mut b, true).unwrap();
        b.write32(DMA + DMA_TXPOLL, 1).unwrap();
        emu_core::Bus::tick(&mut b, 64);
        assert_eq!(b.read32(tdesc).unwrap() & TDES_OWN, 0, "TX descriptor returned");
        assert!(eth_irq(&b), "TI on source 92 after TX");
        assert_eq!(esp_soc::SocBus::take_ethernet_frames(&mut b), vec![frame]);
        b.write32(DMA + DMA_STATUS, ST_TI).unwrap();
        // One frame in, exact bytes plus FCS at the frame end.
        let mut rframe = vec![0x33u8; 42];
        rframe[..6].copy_from_slice(&[0xff; 6]);
        rframe[12] = 0x08;
        rframe[13] = 0x46;
        esp_soc::SocBus::receive_ethernet_frame(&mut b, &rframe).unwrap();
        emu_core::Bus::tick(&mut b, 64);
        assert_eq!(get_bytes(&mut b, rbuf, rframe.len()), rframe);
        let rdes0 = b.read32(rdesc).unwrap();
        assert_eq!(rdes0 & TDES_OWN, 0);
        assert_eq!((rdes0 >> 16) & 0x3fff, (rframe.len() + 4) as u32, "FrameLength incl FCS");
        assert!(eth_irq(&b), "RI on source 92 after RX");
    }

    /// Unchained ring mode (SecondAddressChained clear): the next descriptor is
    /// at DESC_SIZE stride — 64 on the P4 (emac_hal.h:29-30), not S31's 32.
    #[test]
    fn unchained_tx_ring_uses_64_byte_stride() {
        let mut b = p4_bus();
        eth_setup(&mut b);
        b.periph.emac.relay = true;
        let frame: Vec<u8> = (0..60u8).map(|i| i.wrapping_mul(11).wrapping_add(7)).collect();
        let desc = L2MEM_LOW + 0x2_0000;
        let buf = L2MEM_LOW + 0x2_1000;
        put_bytes(&mut b, buf, &frame);
        // TDES0 without CHAINED: word3 is buffer2 (size 0 in TDES1[28:16]).
        b.write32(desc, TDES_OWN | TDES_FIRST | TDES_LAST | TDES_IOC).unwrap();
        b.write32(desc + 4, frame.len() as u32).unwrap();
        b.write32(desc + 8, buf).unwrap();
        b.write32(desc + 12, 0).unwrap();
        b.write32(DMA + DMA_TXBASE, desc).unwrap();
        b.write32(DMA + DMA_TXPOLL, 1).unwrap();
        b.eth_step();
        assert_eq!(b.periph.emac.take_tx(), vec![frame]);
        // Current-descriptor pointer advanced by the 64-byte P4 stride.
        assert_eq!(b.read32(DMA + DMA_TXCUR).unwrap(), desc + 64);
    }

    /// RMW-faithful complement to driver_init_sequence_mdio_link_tx_and_rx:
    /// the IDF PHY/MAC init done the way the driver actually issues it —
    /// field-by-field GMIIADDR RMWs (emac_hal_set_phy_cmd) with data-first
    /// PHY writes (emac_esp32_write_phy_reg), LP_AON + SW_RST reset polls,
    /// lan87xx detect/pwrctl/BMCR-reset/OUI/ANAR/autoneg-restart over MDIO,
    /// RGSMIIIS link-up event on source 92, then emac_hal_start-order TX/RX.
    /// Regression: under the old strobe-on-any-GMIIADDR-write model the
    /// intermediate RMW stores overwrote GMIIDATA, so PHY writes after
    /// reads landed corrupted values.
    #[test]
    fn driver_sequence_idf_rmw_phy_writes_and_link_tx_rx() {
        let mut b = p4_bus();
        // esp_eth_mac_new_esp32: bus clock RMW (bit13) + LP_AON reset pulse.
        let cc = b.read32(EMAC_CLOCK).unwrap();
        b.write32(EMAC_CLOCK, cc | (1 << 13)).unwrap();
        b.write32(0x5011_104c, 1 << 30).unwrap();
        b.write32(0x5011_104c, 0).unwrap();
        // emac_esp32_init: SW_RST poll clear on first read.
        b.write32(DMA + DMA_BUSMODE, BUS_SW_RST).unwrap();
        assert_eq!(b.read32(DMA + DMA_BUSMODE).unwrap() & BUS_SW_RST, 0, "sw_rst poll done");
        assert_eq!(b.read32(MAC).unwrap(), MAC_DUPLEX, "MAC reset default");
        // CSR clock division field RMW [5:2]=1: storage only, no launch.
        gmii_rmw(&mut b, 0xf << 2, 1 << 2);
        assert_eq!((b.read32(MAC + MAC_GMIIADDR).unwrap() >> 2) & 0xf, 1, "csrclk div stored");
        assert_eq!(b.read32(MAC + MAC_GMIIADDR).unwrap() & 1, 0);
        // init_mac_default fields + FRAMEFILTER=0, set_address 02:..:01.
        let mac_cfg = (1 << 15) | (1 << 14) | (1 << 13) | (1 << 10) | (1 << 9);
        b.write32(MAC + MAC_CONFIG, mac_cfg).unwrap();
        assert_eq!(b.read32(MAC).unwrap(), mac_cfg | MAC_DUPLEX);
        b.write32(MAC + MAC_FF, 0).unwrap();
        b.write32(MAC + MAC_ADDR0HI, 0x0100).unwrap();
        b.write32(MAC + MAC_ADDR0LO, 0x0000_0002).unwrap();
        assert_eq!(b.read32(MAC + MAC_ADDR0HI).unwrap(), (1 << 31) | 0x0100);
        // init_dma_default storage (OPMODE flush20 self-clears; BUSMODE PBL).
        b.write32(DMA + DMA_OPMODE, (1 << 26) | (1 << 25) | (1 << 2) | OP_FLUSH_TX).unwrap();
        assert_eq!(b.read32(DMA + DMA_OPMODE).unwrap(), (1 << 26) | (1 << 25) | (1 << 2));
        b.write32(DMA + DMA_BUSMODE, (1 << 26) | (1 << 25) | (2 << 8)).unwrap();
        assert_eq!(b.read32(DMA + DMA_BUSMODE).unwrap(), (1 << 26) | (1 << 25) | (2 << 8));
        // Descriptor rings at the P4 64-byte stride, 2-entry chained circular.
        let (tdesc, tbuf) = (L2MEM_LOW + 0x1_0000, L2MEM_LOW + 0x1_1000);
        let (rdesc, rbuf) = (L2MEM_LOW + 0x1_2000, L2MEM_LOW + 0x1_3000);
        let frame: Vec<u8> = (0..60u32).map(|i| (i * 5 + 3) as u8).collect();
        put_bytes(&mut b, tbuf, &frame);
        b.write32(tdesc, TDES_CHAINED | TDES_FIRST | TDES_LAST | TDES_IOC).unwrap();
        b.write32(tdesc + 4, frame.len() as u32).unwrap();
        b.write32(tdesc + 8, tbuf).unwrap();
        b.write32(tdesc + 12, tdesc + DESC_SIZE).unwrap();
        b.write32(tdesc + DESC_SIZE, TDES_CHAINED).unwrap();
        b.write32(tdesc + DESC_SIZE + 12, tdesc).unwrap();
        b.write32(rdesc, TDES_OWN).unwrap();
        b.write32(rdesc + 4, 2048 | TDES_CHAINED).unwrap();
        b.write32(rdesc + 8, rbuf).unwrap();
        b.write32(rdesc + 12, rdesc + DESC_SIZE).unwrap();
        b.write32(rdesc + DESC_SIZE, TDES_OWN).unwrap();
        b.write32(rdesc + DESC_SIZE + 4, 2048 | TDES_CHAINED).unwrap();
        b.write32(rdesc + DESC_SIZE + 8, rbuf + 0x1000).unwrap();
        b.write32(rdesc + DESC_SIZE + 12, rdesc).unwrap();
        b.write32(DMA + DMA_TXBASE, tdesc).unwrap();
        b.write32(DMA + DMA_RXBASE, rdesc).unwrap();
        // PHY init, link seam down; drain the down-transition RGSMIIIS.
        esp_soc::SocBus::set_phy_link(&mut b, false).unwrap();
        let _ = b.read32(MAC + MAC_RGMII_STS).unwrap();
        assert_eq!(b.read32(MAC + MAC_INTS).unwrap() & INTS_RGSMIIIS, 0, "link-event drained");
        assert_eq!(idf_phy_read(&mut b, 0, PHY_ID1 as u32), 0x0007, "IDR1 detect");
        let bmcr = idf_phy_read(&mut b, 0, PHY_BMCR as u32);
        idf_phy_write(&mut b, 0, PHY_BMCR as u32, (bmcr as u16) & !(1 << 11));
        idf_phy_write(&mut b, 0, PHY_BMCR as u32, BMCR_RESET);
        assert_eq!(idf_phy_read(&mut b, 0, PHY_BMCR as u32) & BMCR_RESET as u32, 0, "BMCR reset done");
        let id1 = idf_phy_read(&mut b, 0, PHY_ID1 as u32);
        let id2 = idf_phy_read(&mut b, 0, PHY_ID2 as u32);
        assert_eq!((id1 << 6) | ((id2 >> 10) & 0x3f), 0x1f0, "LAN87xx OUI check");
        assert_eq!((id2 >> 4) & 0x3f, 0x0f, "LAN8720A model number");
        idf_phy_write(&mut b, 0, PHY_ANAR as u32, 0x0fe1);
        assert_eq!(idf_phy_read(&mut b, 0, PHY_ANAR as u32), 0x0fe1, "ANAR write landed");
        assert_eq!(idf_phy_read(&mut b, 0, PHY_ID1 as u32), 0x0007, "read after write intact");
        let bmcr = idf_phy_read(&mut b, 0, PHY_BMCR as u32);
        idf_phy_write(&mut b, 0, PHY_BMCR as u32, (bmcr as u16) | BMCR_RESTART);
        assert_eq!(idf_phy_read(&mut b, 0, PHY_BMCR as u32), BMCR_AUTONEG as u32);
        assert_eq!(idf_phy_read(&mut b, 0, PHY_ANLPAR as u32), PHY_ANLPAR_SEED as u32);
        assert_eq!(idf_phy_read(&mut b, 0, PHY_BMSR as u32) & BMSR_LINK as u32, 0, "link down poll");
        // Link-up event: seam up latches RGSMIIIS on source 92 + BMSR link.
        esp_soc::SocBus::set_phy_link(&mut b, true).unwrap();
        assert_ne!(b.read32(MAC + MAC_INTS).unwrap() & INTS_RGSMIIIS, 0, "RGSMIIIS on link up");
        assert!(eth_irq(&b), "link event on source 92");
        let bmsr = idf_phy_read(&mut b, 0, PHY_BMSR as u32);
        assert_ne!(bmsr & BMSR_LINK as u32, 0, "link up poll");
        assert_ne!(bmsr & BMSR_AN_COMPLETE as u32, 0, "autoneg complete poll");
        let _ = b.read32(MAC + MAC_RGMII_STS).unwrap();
        assert_eq!(b.read32(MAC + MAC_INTS).unwrap() & INTS_RGSMIIIS, 0, "Reg54 read clears RGSMIIIS");
        // emac_hal_start in HAL order.
        b.write32(DMA + DMA_INTEN, 0x1_0041).unwrap();
        b.write32(DMA + DMA_STATUS, 0x7fff).unwrap();
        let mc = b.read32(MAC).unwrap();
        b.write32(MAC, mc | MAC_TX).unwrap();
        let om = b.read32(DMA + DMA_OPMODE).unwrap();
        b.write32(DMA + DMA_OPMODE, om | OP_TX_START).unwrap();
        let om = b.read32(DMA + DMA_OPMODE).unwrap();
        b.write32(DMA + DMA_OPMODE, om | OP_RX_START).unwrap();
        let mc = b.read32(MAC).unwrap();
        b.write32(MAC, mc | MAC_RX).unwrap();
        assert_ne!(b.read32(MAC + MAC_CONFIG).unwrap() & (MAC_RX | MAC_TX), 0);
        assert_ne!(b.read32(DMA + DMA_OPMODE).unwrap() & (OP_RX_START | OP_TX_START), 0);
        // TX exact frame through the relay seam + TI on source 92.
        esp_soc::SocBus::set_ethernet_relay(&mut b, true).unwrap();
        b.write32(tdesc, TDES_OWN | TDES_CHAINED | TDES_FIRST | TDES_LAST | TDES_IOC).unwrap();
        b.write32(DMA + DMA_TXPOLL, 1).unwrap();
        emu_core::Bus::tick(&mut b, 64);
        assert_eq!(b.read32(tdesc).unwrap() & TDES_OWN, 0, "TX descriptor returned to CPU");
        assert!(eth_irq(&b), "TI on source 92 after TX");
        assert_eq!(esp_soc::SocBus::take_ethernet_frames(&mut b), vec![frame], "exact TX frame to relay seam");
        b.write32(DMA + DMA_STATUS, ST_TI).unwrap();
        // RX unicast to addr0, exact bytes + RI on source 92.
        let mut rframe = vec![0x5au8; 42];
        rframe[..6].copy_from_slice(&[2, 0, 0, 0, 0, 1]);
        rframe[6..12].copy_from_slice(&[2, 0, 0, 0, 0, 9]);
        rframe[12] = 0x08;
        rframe[13] = 0x00;
        esp_soc::SocBus::receive_ethernet_frame(&mut b, &rframe).unwrap();
        emu_core::Bus::tick(&mut b, 64);
        assert_eq!(get_bytes(&mut b, rbuf, rframe.len()), rframe, "exact RX payload in guest buffer");
        let rdes0 = b.read32(rdesc).unwrap();
        assert_eq!(rdes0 & TDES_OWN, 0, "RX descriptor back to CPU");
        assert_eq!((rdes0 >> 16) & 0x3fff, (rframe.len() + 4) as u32, "FrameLength incl FCS");
        assert!(eth_irq(&b), "RI on source 92 after RX");
    }
}
