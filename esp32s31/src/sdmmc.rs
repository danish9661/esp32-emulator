//! ESP32-S31 SD/MMC host: the shared DesignWare core (`esp_periph::sdmmc`) mounted at its
//! sourced base behind the sourced HP_SYS_CLKRST clock gate.
//!
//! Sourcing (IDF v6.1 rev fff9895c82d744c7237be8847347bdd1b07c6643):
//! - Base `DR_REG_SDMMC_BASE 0x20342000` (soc/esp32s31/register/soc/reg_base.h:10; alias
//!   `DR_REG_SDHOST_BASE` at :141; linker PROVIDE at ld/esp32s31.peripherals.ld:9).
//! - Register offsets `components/soc/esp32s31/register/soc/sdmmc_reg.h`: CTRL +0x00 (:16),
//!   CLKDIV +0x08 (:123), CLKSRC +0x0c (:164), CLKENA +0x10 (:183), TMOUT +0x14 (:207),
//!   CTYPE +0x18 (:232), BLKSIZ +0x1c (:257), BYTCNT +0x20 (:269), INTMASK +0x24 (:284),
//!   CMDARG +0x28 (:322), CMD +0x2c (:334), RESP0-3 +0x30..0x3c (:509-545), MINTSTS +0x40
//!   (:557), RINTSTS +0x44 (:595), STATUS +0x48 (:635), FIFOTH +0x4c (:730), CDETECT +0x50
//!   (:783), WRTPRT +0x54 (:796), TCBCNT +0x5c (:809), TBBCNT +0x60 (:821), VERID +0x6c
//!   (:860), HCON +0x70 (:872), UHS +0x74 (:940), RST_N +0x78 (:954), BMOD +0x80 (:971),
//!   PLDMND +0x84 (:1023), DBADDR +0x88 (:1037), IDSTS +0x8c (:1051), IDINTEN +0x90 (:1155),
//!   DSCADDR +0x94 (:1221), BUFADDR +0x98 (:1235), CARDTHRCTL +0x100 (:1249), FIFO
//!   +0x200 (:1329), and Espressif's wrapper CLK_EDGE_SEL +0x800 (:1342), RAW_INTS +0x804
//!   (:1420), DLL_CLK_CONF +0x808 (:1432), DLL_CONF +0x80c (:1479). These are exactly the
//!   shared model's `reg` offsets, so no new `SdmmcLayout` is needed: the S31 wrapper block
//!   matches the P4 layout (no PWREN at +0x04, wrapper at +0x800), VERID defaults to
//!   1412572938 (:861; the shared `VERID_P4`), HCON's fields are card type 1 (default 1,
//!   :874), CARD_NUM 1 (:880), BUS_TYPE 1, DATA_WIDTH 1, ADDR_WIDTH 19, DMA_WIDTH 1,
//!   HOLD 1, NUM_CLK_DIV 3 (the shared `HCON` constant), and CLK_EDGE_SEL defaults are
//!   EDGE_H 1 at [12:9] (:1367), EDGE_N 1 at [20:17] (:1381), CCLK_EN bit 23 default 1
//!   (:1402) — the shared P4 reset value `1<<9 | 1<<17 | 1<<23`.
//! - Two slots, IOMUX pads, PSRAM-capable IDMAC: soc_caps.h:91,324-330
//!   (`SOC_SDMMC_NUM_SLOTS 2`, `SOC_SDMMC_USE_IOMUX 1`, `SOC_SDMMC_PSRAM_DMA_CAPABLE 1`).
//!   The IDMAC therefore runs against the bus's full Dma2dMem view (SRAM/LP/PSRAM/flash),
//!   not SRAM only.
//! - Interrupt: `ETS_SDIO_HOST_INTR_SOURCE` is enum index 3 (soc/interrupts.h:22).
//! - Clock gate: `HP_SYS_CLKRST_SDIO_HOST_CTRL0_REG` at DR_REG_HP_SYS_CLKRST_BASE+0xc0
//!   (hp_sys_clkrst_reg.h:2079), `SDMMC_SYS_CLK_EN` bit 0 (:2080-2086); this is the word
//!   `sdmmc_ll_enable_bus_clock` drives (esp_hal_sd esp32s31 sdmmc_ll.h:164-167). The
//!   LS-clock fields in the same word (HS_MODE, LS_CLK_SRC_SEL, LS_CLK_EN, divider) are
//!   stored; the timed-bus clock rate is not decoded (the shared model runs untimed, as
//!   on classic).
//!
//! Named gaps: the CNNT_SYS pad-domain reset (`CNNT_SYS_HP_SDMMC_CTRL` at
//! DR_REG_CNNT_SYS_REG_BASE+0x38 bit 30, cnnt_sys_reg.h:312,320-326, driven by
//! `sdmmc_ll_reset_register`, sdmmc_ll.h:182-185) is not wired — register resets still
//! work through CTRL's own reset bits; card-detect/write-protect are the shared model's
//! input fields (the S31 routes them through IOMUX pads, `SOC_SDMMC_USE_IOMUX`, not the
//! GPIO matrix, so no signal routing is modelled); UHS/DDR-specific timing (DLL phase
//! programming is storage, CAL_END reads done as on the P4) is not modelled.

use emu_core::Fault;
use esp_periph::sdmmc::{Sdmmc, SdmmcLayout};
use esp_periph::{Device, WriteEffect};

/// The SD/MMC host: shared core behind the HP_SYS_CLKRST SDIO_HOST_CTRL0 gate.
pub struct SdmmcS31 {
    pub host: Sdmmc,
    /// HP_SYS_CLKRST SDIO_HOST_CTRL0 word (stored fields: SYS_CLK_EN bit 0, HS_MODE bit 1,
    /// LS_CLK_SRC_SEL bit 2, LS_CLK_EN bit 3, LS_CLK_DIV_NUM bits 11:4).
    pub clock: u32,
}

impl Default for SdmmcS31 {
    fn default() -> Self {
        Self { host: Sdmmc::new(SdmmcLayout::Esp32p4), clock: 0 }
    }
}

impl SdmmcS31 {
    pub fn clock_on(&self) -> bool {
        self.clock & 1 != 0
    }

    pub fn clock_read(&self) -> u32 {
        self.clock
    }

    pub fn clock_write(&mut self, value: u32) -> Result<(), Fault> {
        self.clock = value & 0xfff;
        Ok(())
    }

    pub fn irq(&self) -> bool {
        self.clock_on() && Device::irq_sources(&self.host) != 0
    }

    /// Attach a device (card or SDIO function) and route it to `slot` (0 or 1).
    pub fn attach(&mut self, slot: usize, dev: Box<dyn esp_periph::sdmmc::SdDevice>) {
        let idx = self.host.attach(dev);
        if slot < esp_periph::sdmmc::SLOTS {
            self.host.route[slot] = Some(idx);
        }
    }
}

impl Device for SdmmcS31 {
    fn read(&mut self, off: u32) -> u32 {
        if !self.clock_on() {
            return 0;
        }
        self.host.read(off)
    }

    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        if !self.clock_on() {
            return WriteEffect::NONE;
        }
        self.host.write(off, v)
    }

    fn irq_sources(&self) -> u64 {
        if self.clock_on() {
            Device::irq_sources(&self.host)
        } else {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::bus::{S31Bus, SRAM_BASE};
    use crate::periph::SDMMC_CLOCK;
    use emu_core::Bus;

    const SDMMC: u32 = 0x2034_2000;

    fn clocked(b: &mut S31Bus) {
        b.write32(SDMMC_CLOCK, 1).unwrap();
    }

    fn card() -> Box<esp_periph::sdmmc::SdCard> {
        Box::new(esp_periph::sdmmc::SdCard::new(Box::new(esp_periph::sdmmc::MemStore(vec![0; 1 << 20]))).unwrap())
    }

    #[test]
    fn clock_gate_and_reset_readbacks() {
        let mut b = S31Bus::new();
        // Unclocked: the HP_SYS_CLKRST gate refuses the register file, as for TWAI —
        // the S31 bus reads 0 and drops writes, counting the refusal (bus.rs
        // `refusal_only`).
        assert_eq!(b.read32(SDMMC), Ok(0));
        assert!(b.refused.contains_key(&SDMMC));
        b.write32(SDMMC + 0x08, 7).unwrap(); // dropped while gated
        clocked(&mut b);
        assert_eq!(b.read32(SDMMC + 0x08).unwrap(), 0, "gated write never landed");
        assert_eq!(b.read32(SDMMC_CLOCK).unwrap(), 1);
        // Reset state of the shared core at the S31 offsets.
        assert_eq!(b.read32(SDMMC + 0x1c).unwrap(), 0x200, "BLKSIZ 512");
        assert_eq!(b.read32(SDMMC + 0x20).unwrap(), 0x200, "BYTCNT 512");
        assert_eq!(b.read32(SDMMC + 0x2c).unwrap() >> 29 & 1, 1, "CMD.USE_HOLE_REG");
        assert_eq!(b.read32(SDMMC + 0x6c).unwrap(), esp_periph::sdmmc::VERID_P4, "VERID default 1412572938");
        assert_eq!(b.read32(SDMMC + 0x70).unwrap(), esp_periph::sdmmc::HCON, "HCON fields");
        assert_eq!(b.read32(SDMMC + 0x800).unwrap(), 1 << 9 | 1 << 17 | 1 << 23, "CLK_EDGE_SEL defaults");
        // Clock config round-trips; CTRL reset strobes self-clear.
        b.write32(SDMMC + 0x08, 7).unwrap();
        b.write32(SDMMC + 0x10, 1).unwrap();
        assert_eq!(b.read32(SDMMC + 0x08).unwrap() & 0xff, 7);
        assert_eq!(b.read32(SDMMC + 0x10).unwrap() & 1, 1);
        b.write32(SDMMC, (1 << 4) | 1 | (1 << 2)).unwrap();
        assert_eq!(b.read32(SDMMC).unwrap() & 0b111, 0, "reset strobes cleared");
        assert_ne!(b.read32(SDMMC).unwrap() & (1 << 4), 0, "INT_ENABLE kept");
        // Gating the clock off again reads 0 and drops the IRQ line.
        b.write32(SDMMC_CLOCK, 0).unwrap();
        assert_eq!(b.read32(SDMMC), Ok(0));
        assert!(!b.sdmmc.irq());
    }

    #[test]
    fn cmd0_and_cmd8_on_both_slots() {
        let mut b = S31Bus::new();
        clocked(&mut b);
        b.sdmmc.attach(0, card());
        b.sdmmc.attach(1, card());
        // CMD0 GO_IDLE on slot 0: START|index 0, no response -> CMD_DONE.
        b.write32(SDMMC + 0x28, 0).unwrap();
        b.write32(SDMMC + 0x2c, 1 << 31).unwrap();
        assert_eq!(b.read32(SDMMC + 0x44).unwrap() & (1 << 2), 1 << 2, "CMD_DONE after CMD0");
        assert_eq!(b.read32(SDMMC + 0x2c).unwrap() >> 31, 0, "START cleared by run");
        // CMD8 SEND_IF_COND on slot 1 (card_num field bits 20:16 = 1): R7 echoes 0x1aa.
        b.write32(SDMMC + 0x44, 0xffff_ffff).unwrap();
        b.write32(SDMMC + 0x28, 0x1aa).unwrap();
        b.write32(SDMMC + 0x2c, 1 << 31 | 1 << 16 | 1 << 6 | 8).unwrap();
        assert_eq!(b.read32(SDMMC + 0x44).unwrap(), 1 << 2, "CMD_DONE, no RTO/error on slot 1");
        assert_eq!(b.read32(SDMMC + 0x30).unwrap(), 0x1aa, "RESP0 = R7 echo");
        assert_eq!(b.sdmmc.host.stats.commands, 2);
        // Interrupt path: INTMASK CMD_DONE + CTRL.INT_ENABLE reaches source 3.
        b.write32(SDMMC + 0x24, 1 << 2).unwrap();
        b.write32(SDMMC, 1 << 4).unwrap();
        assert!(b.sdmmc.irq());
        assert!(b.peripheral_irqs().sources().contains(&(crate::interrupts::SDMMC_SOURCE, true)));
        b.write32(SDMMC + 0x44, 1 << 2).unwrap();
        assert!(!b.sdmmc.irq(), "W1C cleared CMD_DONE");
    }

    #[test]
    fn card_detect_bits_follow_the_input_field() {
        let mut b = S31Bus::new();
        clocked(&mut b);
        // CDETECT is active-low per slot: bit clears when a card is present.
        assert_eq!(b.read32(SDMMC + 0x50).unwrap() & 3, 0, "both slots report a card");
        b.sdmmc.host.card_detect_n = 1; // slot 0 absent
        assert_eq!(b.read32(SDMMC + 0x50).unwrap() & 3, 1);
        b.sdmmc.host.card_detect_n = 0b10; // slot 1 absent
        assert_eq!(b.read32(SDMMC + 0x50).unwrap() & 3, 2);
        b.sdmmc.host.write_protect = 1;
        assert_eq!(b.read32(SDMMC + 0x54).unwrap() & 3, 1, "WRTPRT slot 0 write-protected");
    }

    #[test]
    fn cmd17_reads_one_block_through_idmac_into_sram() {
        let mut b = S31Bus::new();
        clocked(&mut b);
        // Card image with a recognisable first sector.
        let mut img = vec![0u8; 1 << 20];
        for (i, x) in img[..512].iter_mut().enumerate() {
            *x = (i % 251) as u8;
        }
        use esp_periph::sdmmc::SdDevice as _;
        let mut card = esp_periph::sdmmc::SdCard::new(Box::new(esp_periph::sdmmc::MemStore(img))).unwrap();
        // Bring the card to tran state the way the driver would (CMD0/8, ACMD41
        // polled until OCR ready, CMD2/3, CMD7 selecting the card's fixed RCA
        // 0xe624 — esp-periph sdmmc/card.rs `RCA`): CMD17 answers only from tran.
        let _ = card.command(0, 0, 0);
        let _ = card.command(0, 8, 0x1aa);
        for _ in 0..8 {
            let _ = card.command(0, 55, 0);
            match card.command(0, 41, 0x4030_0000) {
                Ok(esp_periph::sdmmc::SdResponse::Short(ocr)) if ocr & (1 << 31) != 0 => break,
                Ok(_) => {} // busy: poll again (CMD55 re-arms the app command)
                other => panic!("ACMD41 failed: {other:?}"),
            }
        }
        let _ = card.command(0, 2, 0);
        let _ = card.command(0, 3, 0);
        let _ = card.command(0, 7, 0xe624 << 16);
        b.sdmmc.attach(0, Box::new(card));
        let desc = SRAM_BASE + 0x4000;
        let buf = SRAM_BASE + 0x5000;
        // One chained descriptor: OWN|FS|LD, buffer1 512 bytes at buf, next = itself.
        b.write32(desc, (1u32 << 31) | (1 << 3) | (1 << 2)).unwrap();
        b.write32(desc + 4, 512).unwrap();
        b.write32(desc + 8, buf).unwrap();
        b.write32(desc + 12, desc).unwrap();
        b.write32(SDMMC + 0x1c, 512).unwrap(); // BLKSIZ
        b.write32(SDMMC + 0x20, 512).unwrap(); // BYTCNT
        b.write32(SDMMC + 0x80, 1 << 7).unwrap(); // BMOD DE (IDMAC enable)
        b.write32(SDMMC + 0x88, desc).unwrap(); // DBADDR
        b.write32(SDMMC, (1 << 25) | (1 << 4)).unwrap(); // CTRL: USE_INTERNAL_DMA | INT_ENABLE
        b.write32(SDMMC + 0x28, 0).unwrap(); // CMDARG sector 0
        b.write32(SDMMC + 0x2c, (1u32 << 31) | (1 << 9) | (1 << 6) | 17).unwrap(); // START|DATA|RESP|CMD17
        assert_eq!(b.read32(SDMMC + 0x44).unwrap() & (1 << 3), 1 << 3, "DATA_OVER");
        assert_eq!(b.sdmmc.host.stats.bytes_read, 512);
        let mut got = [0u8; 512];
        for (i, w) in got.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            w.copy_from_slice(&b.read32(buf + 4 * i as u32).unwrap().to_le_bytes());
        }
        assert!(got.iter().enumerate().all(|(i, &x)| x == (i % 251) as u8), "sector 0 pattern landed in SRAM");
        assert_eq!(b.read32(desc).unwrap() >> 31 & 1, 0, "descriptor handed back to CPU");
    }
}
