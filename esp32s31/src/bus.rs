//! S31 memory/MMU, UART0, reset causes and CLIC/matrix windows; other MMIO faults explicitly.
use emu_core::{Bus, Fault};
use crate::interrupts::{Interrupts, MATRIX_BASE, CLIC_BASE, RESET_CAUSE0, RESET_CAUSE1};
use crate::trng::{Trng, TRNG_BASE, RNG_CTRL};
use crate::rtc_wdt::{RtcWdt, BASE as RTC_WDT_BASE};
use crate::cache::Cache;
use crate::pads::Pads;
use crate::periph::{Peripherals, EMAC_CLOCK, ETM_CLOCK, LCDCAM_CLOCK, LCDCAM_CAM_CLOCK, PARLIO_TX_CLOCK, SDMMC_CLOCK, SYSTIMER_CLOCK, TWAI0_CLOCK, TWAI1_CLOCK, USB_CLOCK, TIMG0_CLOCK, TIMG1_CLOCK};
use crate::clocks::Clocks;
use crate::startup_clocks::StartupClocks;
use crate::bus_monitor::BusMonitor;
use crate::mspi::Mspi;
use crate::mspi_pads::MspiPads;
use crate::psram_controller::PsramController;
use crate::sha::ShaEngine;
/// DR_REG_AES_BASE (IDF v6.1 soc/esp32s31/register/soc/reg_base.h)
const AES_BASE: u32 = 0x2050_8000;
use crate::analog::Analog;
use crate::power::Power;
use crate::pms::Permissions;
use crate::apm::Apm;
use crate::reset::ResetControl;
use crate::core_control::CoreControl;
use crate::rtc_timer::RtcTimer;

// ESP-IDF v6.1 (fff9895c82d744c7237be8847347bdd1b07c6643),
// components/soc/esp32s31/include/soc/soc.h and register/soc/reg_base.h.
/// Frames `radio154_take` may wait for a host (the C6 bus's depth).
const RADIO154_QUEUE: usize = 1024;
pub const SRAM_BASE: u32 = 0x2f00_0000;
pub const SRAM_SIZE: usize = 0x80000;
/// Emulator-only VHCI mailbox page immediately above HP SRAM (`0x2f080000..0x2f081000`):
/// guest-readable modeled RAM that no guest linker segment, heap region or stack can
/// reach (HP SRAM ends at `0x2f080000`, the mask ROM sits at `0x2f800000`; see
/// `ble.rs` `VHCI_BUFFER` for why every in-SRAM candidate is guest heap). Data accesses
/// reach it through `memory`/`memory_mut`; instruction fetch and ELF segment loads
/// refuse it, keeping silicon's SRAM-top fault semantics everywhere else.
pub const VHCI_SCRATCH_BASE: u32 = 0x2f08_0000;
pub const VHCI_SCRATCH_SIZE: usize = 0x1000;
pub const LP_BASE: u32 = 0x2e00_0000;
pub const LP_SIZE: usize = 0x8000;
pub const ROM_BASE: u32 = 0x2f80_0000;
pub const ROM_SIZE: usize = 0x50000;
pub const UART0_BASE: u32 = 0x2038_a000;
const UART_SIZE: usize = 0xa0;
// S31 v6.1 lp_system_reg.h: sixteen R/W LP_SCRATCH registers, POR reset0.
// rtc.h names STORE4 bit0 ROM_LOG_CTRL. No reset/sleep domain sequencing is
// implemented yet; these retain software writes for the lifetime of this bus.
const LP_STORE0: u32 = 0x2070_002c;
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessFault { pub hart: usize, pub pc: u32, pub address: u32, pub bytes: usize, pub write: bool, pub fetch: bool, pub reason: Fault }
/// reg_base.h DR_REG_USB_OTGHS_BASE.
pub const USB_OTG: u32 = 0x2030_0000;
/// reg_base.h DR_REG_GPSPI2_BASE. IDF master spi_reg.h for the S31 has the P4/S3 GP-SPI register
/// offsets (one extra field, CTRL.CLK_EDGE_SEL bit 30, kept as storage), so the shared `GpSpi` serves it.
pub const GPSPI2: u32 = 0x2038_f000;
/// reg_base.h DR_REG_I2C0_BASE / DR_REG_I2C1_BASE: the S3/P4 I2C master register layout.
/// reg_base.h DR_REG_GPSPI3_BASE: a second instance of the same GP-SPI block (IRQ source 5).
pub const GPSPI3: u32 = 0x2039_0000;
pub const I2C0: u32 = 0x2038_5000;
pub const I2C1: u32 = 0x2038_6000;
/// reg_base.h DR_REG_AXI_DMA_BASE: the P4's AXI-GDMA layout (three channel pairs, SPI2 trigger 1).
pub const AXI_DMA: u32 = 0x2034_8000;
/// reg_base.h DR_REG_PPA_BASE / DR_REG_DMA2D_BASE: the P4's PPA and 2D-DMA (esp_periph::ppa / dma2d).
pub const PPA: u32 = 0x2034_5000;
pub const DMA2D: u32 = 0x2034_6000;
/// reg_base.h DR_REG_AHB_DMA_BASE: the AHB-GDMA, `esp_periph::gdma::AhbDmaV2` (five channel pairs; I2S0 triggers 1-4, I2S1 5-8).
pub const AHB_DMA: u32 = 0x2034_3000;
/// reg_base.h:112 DR_REG_LP_AHB_PDMA_BASE: the LP-AHB-GDMA (two channel pairs;
/// esp_hal_dma esp32s31 gdma_ll.h:48-50 group 2, `GDMA_LL_LP_AHB_PAIRS_PER_GROUP` 2),
/// same v2 layout as the AHB-GDMA (`AhbDmaV2`), serving the LP peripherals: ADC0
/// trigger 0 and DAC0 trigger 1 (gdma_channel.h:34-35, both on the LP bus :65-66).
pub const LP_DMA: u32 = 0x2081_9000;
/// reg_base.h:10 DR_REG_SDMMC_BASE (alias DR_REG_SDHOST_BASE :141): the shared DesignWare
/// SD/MMC host, two slots (`sdmmc.rs`).
pub const SDMMC: u32 = 0x2034_2000;
/// reg_base.h:16 DR_REG_GMAC_BASE: MAC at +0x000, PTP at +0x700, DMA ch0 at +0x1000
/// (ld/esp32s31.peripherals.ld:15-19; `eth.rs`).
pub const GMAC: u32 = 0x2035_0000;
/// reg_base.h DR_REG_I2S0_BASE / DR_REG_I2S1_BASE: the P4's I2S layout (`esp_periph::I2s::new_v2`).
pub const I2S: [u32; 2] = [0x2038_7000, 0x2038_8000];
/// HP_SYS_CLKRST I2Sn_TX_CTRL0 (clock enable, source, integer divider) and I2Sn_TX_DIV_CTRL0
/// (fractional divider) of I2S0 and I2S1 (IDF master hp_sys_clkrst_reg.h 0xf0/0xf4, 0x104/0x108).
const I2S_TX_CLOCK: [(u32, u32); 2] = [(0x2058_70f0, 0x2058_70f4), (0x2058_7104, 0x2058_7108)];
/// HP_SYS_CLKRST I2Sn_RX_CTRL0 / I2Sn_RX_DIV_CTRL0 (IDF master hp_sys_clkrst_reg.h 0xe8/0xec,
/// 0xfc/0x100; the TX words' field layout).
const I2S_RX_CLOCK: [(u32, u32); 2] = [(0x2058_70e8, 0x2058_70ec), (0x2058_70fc, 0x2058_7100)];

struct UsbDma<'a> { sram: &'a mut [u8], lp: &'a mut [u8], ver: &'a mut [u32] }
impl UsbDma<'_> {
    fn span(&mut self, addr: u32, n: usize) -> Result<&mut [u8], Fault> {
        for (base, data) in [(SRAM_BASE, &mut *self.sram), (LP_BASE, &mut *self.lp)] {
            if let Some(o) = offset(addr, base, n, data.len()) { return Ok(&mut data[o..o + n]); }
        }
        Err(Fault::Unmapped)
    }
}
impl esp_periph::sdmmc::SdmmcMemory for UsbDma<'_> {
    fn read(&mut self, addr: u32, buf: &mut [u8]) -> Result<(), Fault> { let n = buf.len(); buf.copy_from_slice(self.span(addr, n)?); Ok(()) }
    fn write(&mut self, addr: u32, data: &[u8]) -> Result<(), Fault> { self.span(addr, data.len())?.copy_from_slice(data); bump_code(self.ver, addr, data.len()); Ok(()) }
}

/// 2D-DMA's AXI view: internal SRAM and LP RAM directly, flash and PSRAM through the MMU.
struct Dma2dMem<'a> { mem: UsbDma<'a>, cache: &'a mut Cache }
impl esp_periph::sdmmc::SdmmcMemory for Dma2dMem<'_> {
    fn read(&mut self, addr: u32, buf: &mut [u8]) -> Result<(), Fault> {
        if Cache::is_memory(addr) { return self.cache.dma_access(addr, None, buf); }
        esp_periph::sdmmc::SdmmcMemory::read(&mut self.mem, addr, buf)
    }
    fn write(&mut self, addr: u32, data: &[u8]) -> Result<(), Fault> {
        if Cache::is_memory(addr) {
            // A write that faults part-way has still changed the pages before the fault.
            let r = self.cache.dma_access(addr, Some(data), &mut []);
            bump_psram_range(self.mem.ver, self.cache, addr, data.len());
            return r;
        }
        esp_periph::sdmmc::SdmmcMemory::write(&mut self.mem, addr, data)
    }
}

/// The DMA memory view as a `Bus`, for the shared IN-descriptor scatter (`GdmaInCh::receive`).
struct DmaBus<'a>(Dma2dMem<'a>);
impl DmaBus<'_> {
    fn get<const N: usize>(&mut self, a: u32) -> Result<[u8; N], Fault> { let mut b = [0u8; N]; esp_periph::sdmmc::SdmmcMemory::read(&mut self.0, a, &mut b).map(|_| b) }
    fn put(&mut self, a: u32, b: &[u8]) -> Result<(), Fault> { esp_periph::sdmmc::SdmmcMemory::write(&mut self.0, a, b) }
}
impl Bus for DmaBus<'_> {
    fn read8(&mut self, a: u32) -> Result<u8, Fault> { self.get::<1>(a).map(|b| b[0]) }
    fn read16(&mut self, a: u32) -> Result<u16, Fault> { self.get(a).map(u16::from_le_bytes) }
    fn read32(&mut self, a: u32) -> Result<u32, Fault> { self.get(a).map(u32::from_le_bytes) }
    fn write8(&mut self, a: u32, v: u8) -> Result<(), Fault> { self.put(a, &[v]) }
    fn write16(&mut self, a: u32, v: u16) -> Result<(), Fault> { self.put(a, &v.to_le_bytes()) }
    fn write32(&mut self, a: u32, v: u32) -> Result<(), Fault> { self.put(a, &v.to_le_bytes()) }
    fn fetch(&mut self, _pc: u32) -> Result<[u8; 4], Fault> { Err(Fault::Unmapped) }
    fn note_code_page(&mut self, _vidx: u32) {}
}

struct AxiOut<'a> { mem: Dma2dMem<'a>, channel: &'a mut esp_periph::gdma::GdmaOutCh }
impl esp_periph::gdma::OutMemory for AxiOut<'_> {
    fn out_channel(&mut self) -> &mut esp_periph::gdma::GdmaOutCh { self.channel }
    fn word(&mut self, address: u32) -> Result<u32, Fault> {
        let mut b = [0u8; 4];
        esp_periph::sdmmc::SdmmcMemory::read(&mut self.mem, address, &mut b)?;
        Ok(u32::from_le_bytes(b))
    }
    fn append(&mut self, address: u32, count: usize, out: &mut Vec<u8>) -> Result<(), (u32, Fault)> {
        let start = out.len();
        out.resize(start + count, 0);
        esp_periph::sdmmc::SdmmcMemory::read(&mut self.mem, address, &mut out[start..]).map_err(|f| { out.truncate(start); (address, f) })
    }
    fn writeback(&mut self, address: u32, value: u32) -> Result<(), Fault> {
        esp_periph::sdmmc::SdmmcMemory::write(&mut self.mem, address, &value.to_le_bytes())
    }
}

pub struct S31Bus {
    sram: Vec<u8>, rom: Vec<u8>, pub(crate) lp_store: [u32; 16],
    /// The VHCI mailbox page above HP SRAM (`VHCI_SCRATCH_BASE`): modeled RAM for the
    /// emulator<->guest packet buffer only (see the const), never guest-allocated.
    pub(crate) vhci_scratch: Vec<u8>,
    /// LP (RTC) RAM at LP_BASE: survives a chip reboot with the LP domain
    /// (`soc.rs` reboot), so RTC_NOINIT_ATTR words persist across deep wake.
    pub(crate) lp: Vec<u8>,
    /// HP sleep state (`sleep.rs`): 0 awake, 1 light, 2 deep; set at PMU
    /// SLP_WAKEUP_CNTL0.SLEEP_REQ (+0x150), cleared by the wake that ends it.
    pub(crate) sleep_mode: u8,
    /// A deep-sleep wake happened: `SocBus` turns it into reset cause 5 + sw_reset.
    pub(crate) deep_wake: bool,
    /// The LP core hart, pumped from `SocBus::tick` at LP_HZ (`sleep.rs` `pump_lp`).
    /// `None` until the first PMU wake (HP trigger or LP-timer alarm enabled in
    /// LP_CPU_PWR2.wakeup_en); a fresh bus (chip reboot) holds it again.
    pub lp_cpu: Option<riscv_rv32::Cpu>,
    /// HP cycles accumulated toward LP instructions (20 HP cycles = 1 LP cycle).
    pub(crate) lp_acc: u64,
    /// The LP core asked PMU to sleep it (PWR1.sleep_req with slp_stall_en set):
    /// not pumped until a wakeup source enabled in PWR2.wakeup_en fires.
    pub(crate) lp_asleep: bool,
    /// slp_reset_en sampled when the sleep was taken: wake restarts at the reset
    /// vector (LP_CORE_BOOT_ADDR) instead of resuming after the sleep request.
    pub(crate) lp_sleep_reset: bool,
    /// LP instructions the pump has retired.
    pub lp_steps: u64,
    /// `Bus::page_versions`: see `CODE_PAGES`
    code_ver: Vec<u32>,
    /// whether the PSRAM window can be fetched from (`psram_fetch_ok`), as last checked
    psram_fetch: bool,
    pub periph: Peripherals,
    pub interrupts: Interrupts,
    pub clint: crate::clint::Clint,
    pub trng: Trng,
    pub rtc_wdt: RtcWdt,
    pub cache: Cache,
    pub pads: Pads,
    pub clocks: Clocks,
    pub startup_clocks: StartupClocks,
    pub bus_monitor: BusMonitor,
    pub mspi: Mspi,
    pub mspi_pads: MspiPads,
    pub psram_controller: PsramController,
    pub sha: ShaEngine,
    pub key_manager: crate::key_manager::KeyManager,
    pub analog: Analog,
    /// the modem baseband (`wifi.rs`)
    pub modem_bb: crate::wifi::ModemBb,
    /// the WiFi MAC and the virtual access point behind it (`wifi.rs`)
    pub wifi_mac: crate::wifi::WifiMac,
    /// the Bluetooth controller session (`ble.rs`): the shared virtual
    /// controller behind the named guest-transport seam documented there
    pub ble: esp_soc::ble::vhci::Ble,
    /// the IEEE 802.15.4 MAC (`radio.rs`) at `IEEE802154_REG_BASE`
    pub radio: crate::radio::Ieee802154,
    /// frames the radio started sending (guest TX and hardware ACKs), queued
    /// for a host relay (`radio154_take`), each with its channel
    radio154_tx: Vec<(u8, Vec<u8>)>,
    pub power: Power,
    pub permissions: Permissions,
    pub apm: Apm,
    pub reset: ResetControl,
    pub cores: CoreControl,
    hart: usize, reservations: [Option<u32>; 2],
    pub rtc_calibration: crate::rtc_calibration::Calibration,
    pub rtc_timer: RtcTimer,
    pc: u32, pub first_fault: Option<AccessFault>,
    /// Peripheral registers no model claims: plain storage, as silicon accepts them. Word-addressed.
    pub unmodelled: std::collections::BTreeMap<u32, u32>,
    /// Peripheral accesses a model refused (`Prohibited`) outside APM/PMS: word address -> count.
    pub refused: std::collections::BTreeMap<u32, (u64, u32)>,
    /// The high-speed USB-OTG core (DWC2) at DR_REG_USB_OTGHS_BASE, IRQ source 99.
    pub usb_otg: esp_periph::usb_otg::Dwc2,
    /// GP-SPI2 (FSPI) at DR_REG_GPSPI2_BASE, IRQ source 4; the chip bus hands its transfers to the board.
    pub spi2: esp_periph::GpSpi,
    /// GP-SPI3 at DR_REG_GPSPI3_BASE; its transfers go to the board as host 3.
    pub spi3: esp_periph::GpSpi,
    /// I2C0 and I2C1 (IRQ sources 23 and 24); the board attaches its bus devices.
    pub i2c: [esp_periph::i2c::I2c; 2],
    /// AXI-GDMA: GP-SPI2's DMA (IRQ sources 48-50 IN, 51-53 OUT).
    pub axi_dma: esp_periph::gdma::AxiDma,
    /// 2D-DMA (IRQ sources 105-107 IN, 108-111 OUT) and the PPA (source 102) it feeds.
    pub dma2d: esp_periph::dma2d::Dma2d,
    pub ppa: esp_periph::ppa::Ppa,
    /// AHB-GDMA (IRQ sources 36-40 IN, 41-45 OUT): the I2S controllers' DMA.
    pub ahb_dma: esp_periph::gdma::AhbDmaV2,
    /// LP-AHB-GDMA (IRQ sources 164-165 IN, 166-167 OUT): the SARADC DIGI FIFO's
    /// drain (IN trigger 0) and the DAC PDMA refill (OUT trigger 1).
    pub lp_dma: esp_periph::gdma::AhbDmaV2,
    /// I2S0 and I2S1 (IRQ sources 6 and 7).
    pub i2s: [esp_periph::I2s; 2],
    /// LEDC0 and LEDC1 (IRQ sources 31 and 32).
    pub ledc: crate::ledc::Ledc,
    /// DIGI SARADC at DR_REG_ADC_BASE (LP_ADC source 144); host pin voltages enter
    /// through `adc.analog` (the shared AnalogInputs seam).
    pub adc: crate::analog_sensors::SarAdcS31,
    /// LP DAC at DR_REG_LP_DAC_BASE (LP_DAC source 145), register-latch + PDMA streaming model.
    pub dac: crate::analog_sensors::DacS31,
    /// Touch sense: TOUCH_AON control + TOUCH_SENS results (LP_TOUCH source 149).
    pub touch: crate::analog_sensors::TouchS31,
    /// Temperature sensor at DR_REG_TSENS_BASE (LP_TSENS source 150).
    pub tsens: crate::analog_sensors::TsensS31,
    /// PCNT0 and PCNT1 (`counters.rs`, IRQ sources 114 and 115).
    pub pcnt: [crate::counters::PcntS31; 2],
    /// MCPWM0-3 (`counters.rs`, IRQ sources 14-17).
    pub mcpwm: [crate::counters::McpwmS31; 4],
    /// RMT (shared S3-map model, IRQ source 22).
    pub rmt: esp_periph::Rmt,
    /// A GPIO-matrix FUNC_IN_SEL_CFG write was seen: the SoC tick then samples
    /// pad inputs and replays their edges into the PCNT/RMT matrix inputs.
    pub matrix_in: bool,
    /// XTAL-domain remainder carried between ticks for the I2C controllers.
    pub i2c_frac: u64,
    /// SD/MMC host at DR_REG_SDMMC_BASE 0x20342000 (IRQ source 3), behind the
    /// HP_SYS_CLKRST SDIO_HOST_CTRL0 gate (`sdmmc.rs`).
    pub sdmmc: crate::sdmmc::SdmmcS31,
    /// Gigabit Ethernet MAC at DR_REG_GMAC_BASE 0x20350000 (IRQ source 98), behind the
    /// HP_SYS_CLKRST EMAC_CTRL0 gate (`eth.rs`).
    pub emac: crate::eth::S31Emac,
}
/// Decoded-code versions (`Bus::page_versions`): one counter per 256-byte page of HP SRAM and LP
/// RAM, one for the mask ROM, one for everything the flash window of the cache shows, then one
/// per 256-byte physical page of PSRAM (a page seen through any virtual alias has one version).
const CODE_PAGE_SHIFT: u32 = emu_core::bus::VPAGE_SHIFT;
const SRAM_PAGES: usize = SRAM_SIZE >> CODE_PAGE_SHIFT;
const LP_PAGES: usize = LP_SIZE >> CODE_PAGE_SHIFT;
const ROM_CODE: usize = SRAM_PAGES + LP_PAGES;
const FLASH_CODE: usize = ROM_CODE + 1;
const PSRAM_CODE: usize = FLASH_CODE + 1;
const CODE_PAGES: usize = PSRAM_CODE;
/// Every bus starts its versions where no earlier bus's (before a chip reset) can still be.
static CODE_EPOCH: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// A write of `n` bytes at `addr` may have changed code: move the versions of the SRAM or LP RAM
/// pages it touches, and of the page before when it reaches into the first three bytes (a
/// four-byte instruction there starts on that page).
#[inline]
fn bump_code(ver: &mut [u32], addr: u32, n: usize) {
    let (index, size) = if (SRAM_BASE..SRAM_BASE + SRAM_SIZE as u32).contains(&addr) { (addr - SRAM_BASE, 0) }
        else if (LP_BASE..LP_BASE + LP_SIZE as u32).contains(&addr) { (addr - LP_BASE, SRAM_PAGES) }
        else { return; };
    let pages = if size == 0 { SRAM_PAGES } else { LP_PAGES };
    let first = (index.saturating_sub(emu_core::bus::PREV_PAGE_BYTES) >> CODE_PAGE_SHIFT) as usize;
    let last = ((index as usize + n.max(1) - 1) >> CODE_PAGE_SHIFT).min(pages - 1);
    for v in &mut ver[size + first..=size + last] { *v = v.wrapping_add(1); }
}
/// A write at physical PSRAM offset `phys`: its page, and the page before when it reaches into
/// the first three bytes.
#[inline]
fn bump_psram(ver: &mut [u32], phys: usize) {
    for p in [phys.saturating_sub(emu_core::bus::PREV_PAGE_BYTES as usize) >> CODE_PAGE_SHIFT, phys >> CODE_PAGE_SHIFT] {
        if let Some(v) = ver.get_mut(PSRAM_CODE + p) { *v = v.wrapping_add(1); }
    }
}
/// A write of `n` bytes at PSRAM-window address `addr`, page by page through the MMU.
fn bump_psram_range(ver: &mut [u32], cache: &Cache, addr: u32, n: usize) {
    let page = 1usize << CODE_PAGE_SHIFT;
    let mut a = addr as usize;
    let end = addr as usize + n.max(1);
    while a < end {
        if let Some(phys) = cache.psram_phys(a as u32) { bump_psram(ver, phys); }
        a = (a & !(page - 1)) + page;
    }
    if let Some(phys) = cache.psram_phys((end - 1) as u32) { bump_psram(ver, phys); }
}
fn offset(address: u32, base: u32, bytes: usize, size: usize) -> Option<usize> {
    let off = address.checked_sub(base)? as usize;
    off.checked_add(bytes).filter(|&end| end <= size).map(|_| off)
}
impl Default for S31Bus { fn default() -> Self { Self::new() } }
impl S31Bus {
    /// S31 sec_ll.h: XTAL, RC_FAST, BBPLL/2; the root must actually be supplied
    /// and powered. SHA compression is functional/synchronous, not timed silicon.
    pub fn crypto_clock_hz(&self) -> Option<u64> {
        match self.sha.clock_source() {
            0 => Some(40_000_000),
            1 => { let hz = self.clocks.rc_fast_hz(); if hz != 0 { Some(hz) } else { None } }
            2 => self.clocks.ref_240m_hz(self.mspi.bbpll_root_hz()),
            _ => None,
        }
    }
    pub fn new() -> Self {
        // S31 v6.1 uart_reg.h: RX threshold/count 8 bits, RXFIFO_RST bit 22 at 0x20;
        // FIFO=0, STATUS=0x1c, REG_UPDATE=0x98. Same functional layout as C6, checked
        // against S31 headers. This reuses FIFO behavior, not C6's address map/clock tree.
        let epoch = CODE_EPOCH.fetch_add(1 << 20, std::sync::atomic::Ordering::Relaxed);
        Self { sram: vec![0; SRAM_SIZE], vhci_scratch: vec![0; VHCI_SCRATCH_SIZE], lp: vec![0; LP_SIZE], rom: vec![0; ROM_SIZE], lp_store: [0; 16], sleep_mode: 0, deep_wake: false, lp_cpu: None, lp_acc: 0, lp_asleep: false, lp_sleep_reset: false, lp_steps: 0, code_ver: vec![epoch; CODE_PAGES], psram_fetch: false,
            periph: Peripherals::new(), interrupts: Interrupts::default(), clint: crate::clint::Clint::default(), trng: Trng::default(), rtc_wdt: RtcWdt::default(), cache: Cache::default(), pads: Pads::default(), clocks: Clocks::default(), startup_clocks: StartupClocks::default(), bus_monitor: BusMonitor::default(), mspi: Mspi::default(), mspi_pads: MspiPads::default(), psram_controller: PsramController::default(), sha: ShaEngine::default(), key_manager: crate::key_manager::KeyManager::default(), analog: Analog::default(), modem_bb: Default::default(), wifi_mac: Default::default(), ble: Default::default(), radio: Default::default(), radio154_tx: Vec::new(), power: Power::default(), permissions: Permissions::default(), apm: Apm::default(), reset: ResetControl::default(), cores: CoreControl::default(), hart: 0, reservations: [None; 2], rtc_timer: RtcTimer::default(), rtc_calibration: crate::rtc_calibration::Calibration::default(), pc: 0, first_fault: None, unmodelled: Default::default(), refused: Default::default(),
            // Same HS UTMI DWC2 instance as the P4 (esp_hal_usb/esp32s31/usb_dwc_periph.c); its
            // GHWCFG words are assumed equal to the P4's until read from an S31.
            usb_otg: esp_periph::usb_otg::Dwc2::new(esp_periph::usb_otg::Dwc2Config::esp32p4_hs(crate::periph::CPU_HZ)),
            spi2: esp_periph::GpSpi::new().diverting_dma_rx(), spi3: esp_periph::GpSpi::with_host(3).diverting_dma_rx(), i2c: [esp_periph::i2c::I2c::new(), esp_periph::i2c::I2c::new()], i2c_frac: 0, axi_dma: esp_periph::gdma::AxiDma::new(), dma2d: esp_periph::dma2d::Dma2d::new(), ppa: esp_periph::ppa::Ppa::new(),
            ahb_dma: esp_periph::gdma::AhbDmaV2::new(), lp_dma: esp_periph::gdma::AhbDmaV2::new(), i2s: [esp_periph::I2s::new_v2(crate::periph::CPU_HZ), esp_periph::I2s::new_v2(crate::periph::CPU_HZ)], ledc: Default::default(), adc: Default::default(), dac: Default::default(), touch: Default::default(), tsens: Default::default(), pcnt: [Default::default(), Default::default()], mcpwm: Default::default(), rmt: esp_periph::Rmt::new(crate::periph::CPU_HZ), matrix_in: false,
            sdmmc: Default::default(), emac: Default::default() }
    }
    fn memory(&self, address: u32, bytes: usize) -> Option<&[u8]> {
        for (base, data) in [(SRAM_BASE, &self.sram), (VHCI_SCRATCH_BASE, &self.vhci_scratch), (LP_BASE, &self.lp), (ROM_BASE, &self.rom)] {
            if let Some(o) = offset(address, base, bytes, data.len()) { return Some(&data[o..o + bytes]); }
        }
        None
    }
    fn memory_mut(&mut self, address: u32, bytes: usize, loader: bool) -> Option<&mut [u8]> {
        for (base, data) in [(SRAM_BASE, &mut self.sram), (VHCI_SCRATCH_BASE, &mut self.vhci_scratch), (LP_BASE, &mut self.lp), (ROM_BASE, &mut self.rom)] {
            if base == ROM_BASE && !loader { continue; }
            if let Some(o) = offset(address, base, bytes, data.len()) { return Some(&mut data[o..o + bytes]); }
        }
        None
    }
    pub fn check_load(&self, address: u32, bytes: usize) -> Result<(), String> {
        // The mailbox page is emulator RAM, never a guest ELF segment home.
        if (VHCI_SCRATCH_BASE..VHCI_SCRATCH_BASE + VHCI_SCRATCH_SIZE as u32).contains(&address) {
            return Err(format!("S31 ELF segment into VHCI scratch page: {address:#010x}, {bytes} bytes"));
        }
        self.memory(address, bytes).map(|_| ()).ok_or_else(|| format!("S31 ELF segment outside SRAM/ROM: {address:#010x}, {bytes} bytes"))
    }
    /// HP SRAM, the VHCI scratch page, LP RAM or the mask ROM.
    #[inline(always)]
    pub fn is_ram_or_rom(address: u32) -> bool {
        (SRAM_BASE..SRAM_BASE + SRAM_SIZE as u32).contains(&address) || (VHCI_SCRATCH_BASE..VHCI_SCRATCH_BASE + VHCI_SCRATCH_SIZE as u32).contains(&address) || (LP_BASE..LP_BASE + LP_SIZE as u32).contains(&address) || (ROM_BASE..ROM_BASE + ROM_SIZE as u32).contains(&address)
    }
    /// Plain-memory snapshot for compiled code (`Bus::inline_mem` on the SocBus wrapper,
    /// whose `dev_dirty` condition on stores is applied there). Internal RAM/ROM publish
    /// only while the APM routes nothing (`read`/`write` take the `memory` fast path
    /// exactly then); stores publish only with no live LR reservation (a store must
    /// break both harts', which inline stores cannot). The PSRAM range is the longest
    /// contiguous MMU run and publishes only while every gate `cache_window_read`/
    /// `_write` applies holds now; any later device access clears the dispatch gate.
    /// Backing vectors are never resized after construction and `code_ver` only grows
    /// at host setup, so entry pointers stay valid for the dispatch.
    pub(crate) fn inline_snapshot(&mut self) -> emu_core::bus::InlineMem {
        use emu_core::bus::{InlineMem, InlineRange};
        let mut m = InlineMem::EMPTY;
        if !self.apm.unrouted() { return m; }
        let ver0 = self.code_ver.as_ptr().cast_mut();
        m.ranges[0] = InlineRange { lo: SRAM_BASE, span_r: SRAM_SIZE as u32, span_w: SRAM_SIZE as u32, ver_per_page: 1,
            base: self.sram.as_ptr().cast_mut(), ver: ver0 };
        // SAFETY: SRAM_PAGES < code_ver.len() by construction (CODE_PAGES > SRAM_PAGES).
        m.ranges[1] = InlineRange { lo: LP_BASE, span_r: LP_SIZE as u32, span_w: LP_SIZE as u32, ver_per_page: 1,
            base: self.lp.as_ptr().cast_mut(), ver: unsafe { ver0.add(SRAM_PAGES) } };
        m.ranges[2] = InlineRange { lo: ROM_BASE, span_r: ROM_SIZE as u32, span_w: 0, ver_per_page: 0,
            base: self.rom.as_ptr().cast_mut(), ver: std::ptr::null_mut() };
        if let Some((vlo, phys, len)) = self.cache.psram_inline_run() {
            let ready_r = self.clocks.psram_on() && self.power.policy.psram_enabled()
                && self.mspi_pads.check_transfer(self.psram_controller.mode().is_some()).is_ok() && self.psram_controller.memory_ready(false).is_ok();
            let ready_w = self.clocks.psram_on() && self.power.policy.psram_enabled()
                && self.mspi_pads.check_transfer(self.psram_controller.mode().is_some()).is_ok() && self.psram_controller.memory_ready(true).is_ok();
            if (ready_r || ready_w) && self.cache.data_path_open(self.hart) {
                // SAFETY: the run's physical pages have versions at PSRAM_CODE + phys/page.
                m.ranges[3] = InlineRange { lo: vlo, span_r: if ready_r { len as u32 } else { 0 }, span_w: if ready_w { len as u32 } else { 0 }, ver_per_page: 1,
                    base: unsafe { self.cache.psram_ptr().cast_mut().add(phys) }, ver: unsafe { ver0.add(PSRAM_CODE + (phys >> CODE_PAGE_SHIFT)) } };
            }
        }
        m.loads_ok = 1;
        m.stores_ok = if self.reservations == [None, None] { 1 } else { 0 };
        m
    }
    /// Decoded code may no longer match anything: after loading or changing memory or the
    /// configuration an instruction fetch depends on from outside the guest's own accesses.
    pub fn invalidate_code(&mut self) { for v in &mut self.code_ver { *v = v.wrapping_add(1); } }
    fn invalidate_psram_code(&mut self) { for v in &mut self.code_ver[PSRAM_CODE..] { *v = v.wrapping_add(1); } }
    /// In-package PSRAM of `bytes` (0 = none), with a code version per page.
    pub fn set_psram_size(&mut self, bytes: usize) -> Result<(), String> {
        self.cache.set_psram_size(bytes)?;
        let epoch = self.code_ver[0];
        self.code_ver.resize(PSRAM_CODE + bytes.div_ceil(1 << CODE_PAGE_SHIFT), epoch);
        self.invalidate_code();
        Ok(())
    }
    /// What `fetch` requires of the PSRAM side before it reads the window through the cache.
    fn psram_fetch_ok(&self) -> bool {
        self.clocks.psram_on() && self.power.policy.psram_enabled() && self.mspi_pads.check_transfer(self.psram_controller.mode().is_some()).is_ok() && self.psram_controller.memory_ready(false).is_ok()
    }
    /// Move every PSRAM code version when `psram_fetch_ok` changes. After every device write,
    /// and from `SocBus::tick`, because the PLL behind the PSRAM clock settles with time.
    pub fn check_psram_fetch(&mut self) {
        let ok = self.psram_fetch_ok();
        if ok != self.psram_fetch { self.psram_fetch = ok; self.invalidate_psram_code(); }
    }
    pub fn load(&mut self, address: u32, data: &[u8], memsz: usize) -> Result<(), String> {
        if data.len() > memsz { return Err("S31 ELF data exceeds segment size".into()); }
        self.invalidate_code();
        let dest = self.memory_mut(address, memsz, true).ok_or("S31 ELF segment outside SRAM/ROM")?;
        dest.fill(0); dest[..data.len()].copy_from_slice(data); Ok(())
    }
    fn fault<T>(&mut self, address: u32, bytes: usize, write: bool, fetch: bool, reason: Fault) -> Result<T, Fault> {
        if self.first_fault.is_none() { self.first_fault = Some(AccessFault { hart: self.hart, pc: self.pc, address, bytes, write, fetch, reason }); }
        Err(reason)
    }
    fn uart_irq(&self) -> bool { self.clocks.uart_bus_on() && self.clocks.uart_core_on() && self.periph.uart0.irq() }
    fn psram_address_error(&mut self, address: u32, bytes: usize, write: bool, reason: Fault) {
        if reason == Fault::Unmapped && self.cache.invalid_psram_mapping(address, bytes) { self.psram_controller.invalid_axi_mapping(write); }
    }
    pub fn uart_input(&mut self, bytes: &[u8]) -> Result<(), Fault> {
        if !self.clocks.uart_bus_on() || !self.clocks.uart_core_on() || self.periph.uart0.read(0x88) & (1 << 25 | 1 << 27) != 1 << 25 { return Err(Fault::Prohibited); }
        self.periph.uart0.host_input(bytes); Ok(())
    }
    pub fn uart_baud(&mut self) -> Option<u64> {
        let div = self.periph.uart0.read(0x14); let divisor = u64::from(div & 0xfff) * 16 + u64::from((div >> 20) & 15);
        (divisor != 0 && self.clocks.uart_sclk_hz() != 0).then(|| self.clocks.uart_sclk_hz() * 16 / divisor)
    }
    fn uart_core_reset(&mut self) {
        let conf = self.periph.uart0.read(0x20); self.periph.uart0.write(0x20, conf | 1 << 22); self.periph.uart0.write(0x20, conf);
        self.periph.uart0.int_raw = (1 << 14) | 2;
    }
    /// A GP-SPI's DMA data phase: the AXI-GDMA OUT channel on its trigger (SPI2 1, SPI3 2) gathers the bytes from
    /// internal SRAM / LP RAM, then the transfer goes on as on the P4 (esp32p4 bus.rs spi2_dma_tx).
    /// A channel not started yet is retried at the next tick.
    pub(crate) fn spi_dma_tx(&mut self, host: u8) -> bool {
        let trigger = u32::from(host - 1);
        let spi = if host == 2 { &mut self.spi2 } else { &mut self.spi3 };
        let Some(bits) = spi.dma_tx_pending else { return false };
        let Some(ch) = self.axi_dma.gdma.out_channel_for(trigger) else { return false };
        let mut data = Vec::with_capacity((bits as usize).div_ceil(8));
        let mut memory = AxiOut { mem: Dma2dMem { mem: UsbDma { sram: &mut self.sram, lp: &mut self.lp, ver: &mut self.code_ver }, cache: &mut self.cache }, channel: &mut self.axi_dma.gdma.out[ch] };
        let result = esp_periph::gdma::gather_out(&mut memory, (bits as usize).div_ceil(8), &mut data);
        let c = &mut self.axi_dma.gdma.out[ch];
        c.running = false; c.buf_pos = 0;
        match result { Ok(next) => { c.desc = next; c.int_raw |= 1 << 3; c.etm_fires[2] = c.etm_fires[2].saturating_add(1); } Err(_) => c.int_raw |= 1 << 2 }
        let spi = if host == 2 { &mut self.spi2 } else { &mut self.spi3 };
        spi.complete_dma_tx(&data);
        true
    }
    /// AES DMA mode (IDF v6.1 esp_crypto_shared_gdma.c): the AXI-GDMA OUT channel on trigger 4
    /// (esp_hal_dma esp32s31 gdma_channel.h SOC_GDMA_TRIG_PERIPH_AES0) gathers the input, the engine
    /// transforms it in its block mode, the IN channel on trigger 4 scatters the result (SUC_EOF at
    /// the end). Done in one step, as on the C3 (esp32c3 bus.rs aes_dma_step); while a channel is not
    /// started yet the operation waits for the next AES or AXI-GDMA write.
    fn aes_dma_step(&mut self) {
        const TRIGGER: u32 = 4;
        let (Some(out_ch), Some(in_ch)) = (self.axi_dma.gdma.out_channel_for(TRIGGER), self.axi_dma.gdma.in_channel_for(TRIGGER)) else { return };
        self.periph.aes.dma_pending = false;
        let mut input = Vec::new();
        let mut memory = AxiOut { mem: Dma2dMem { mem: UsbDma { sram: &mut self.sram, lp: &mut self.lp, ver: &mut self.code_ver }, cache: &mut self.cache }, channel: &mut self.axi_dma.gdma.out[out_ch] };
        let result = esp_periph::gdma::gather_out(&mut memory, usize::MAX, &mut input);
        let c = &mut self.axi_dma.gdma.out[out_ch];
        c.running = false; c.buf_pos = 0;
        match result { Ok(next) => { c.desc = next; c.int_raw |= 1 << 3; c.etm_fires[2] = c.etm_fires[2].saturating_add(1); } Err(_) => c.int_raw |= 1 << 2 }   // OUT_TOTAL_EOF / OUT_DSCR_ERR
        let output = self.periph.aes.transform_blocks(&input);
        let mut channel = self.axi_dma.gdma.inp[in_ch];
        let mut changed = false;
        let mut mem = DmaBus(Dma2dMem { mem: UsbDma { sram: &mut self.sram, lp: &mut self.lp, ver: &mut self.code_ver }, cache: &mut self.cache });
        if channel.receive(&mut mem, &output, Some(output.len() as u32), false, Self::peripheral, &mut changed) { channel.running = false; channel.desc = 0; }
        self.axi_dma.gdma.inp[in_ch] = channel;
        self.periph.aes.state = 2;                                       // DONE until DMA_EXIT
        self.periph.aes.int_raw |= 1;
    }

    /// SHA DMA mode (IDF v6.1 mbedtls port sha/core/esp_sha_gdma_impl.c:12,
    /// esp_crypto_shared_gdma_start_axi_ahb with CRYPTO_DMA_USER_SHA): the AXI-GDMA OUT channel on
    /// trigger 5 (esp_hal_dma esp32s31 gdma_channel.h:32 SOC_GDMA_TRIG_PERIPH_SHA0) gathers
    /// SHA_DMA_BLOCK_NUM blocks, hashed in one step; no IN channel. Waits for the next SHA or
    /// AXI-GDMA write until the channel runs; a DMA_START whose OUT link never starts leaves BUSY at
    /// 1 for good, as IDF would hang on silicon. The model never reports a fabricated transfer: a
    /// short or broken chain hashes nothing, raises OUT_DSCR_ERR on the channel and leaves BUSY set
    /// with the done interrupt low (`ShaEngine::dma_complete`). BLOCK_NUM 0 completes at once with
    /// nothing hashed and H_MEM unchanged, without touching the GDMA (no transfer, no OUT_TOTAL_EOF).
    fn sha_dma_step(&mut self) {
        const TRIGGER: u32 = 5;
        if self.sha.dma_bytes() == 0 { self.sha.dma_complete(Some(&[])); return; }
        let Some(out_ch) = self.axi_dma.gdma.out_channel_for(TRIGGER) else { return };
        let want = self.sha.dma_bytes();
        let mut input = Vec::with_capacity(want);
        let mut memory = AxiOut { mem: Dma2dMem { mem: UsbDma { sram: &mut self.sram, lp: &mut self.lp, ver: &mut self.code_ver }, cache: &mut self.cache }, channel: &mut self.axi_dma.gdma.out[out_ch] };
        let result = esp_periph::gdma::gather_out(&mut memory, want, &mut input);
        let c = &mut self.axi_dma.gdma.out[out_ch];
        c.running = false; c.buf_pos = 0;
        let ok = match result { Ok(next) if input.len() == want => { c.desc = next; c.int_raw |= 1 << 3; c.etm_fires[2] = c.etm_fires[2].saturating_add(1); true } _ => { c.int_raw |= 1 << 2; false } };
        self.sha.dma_complete(ok.then_some(&input[..]));
    }

    /// PARLIO TX DMA staging: the AXI-GDMA OUT channel bound to PARLIO
    /// (SOC_GDMA_TRIG_PERIPH_PARLIO0 = 3, AXI bus; IDF v6.1 esp_hal_dma
    /// esp32s31 gdma_channel.h:30,62) gathers its finite descriptor chain
    /// into the TX FIFO at the `gdma_start` write, mirroring the C6 bus's
    /// `stage_parlio_dma` (esp32c6 bus.rs:869-898): the gather is capped at
    /// 65535 staged FIFO bytes (one byte past the cap proves overflow), an
    /// over-cap or broken chain raises OUT_DSCR_ERR, stops the channel and
    /// clears the FIFO; a clean chain raises OUT_TOTAL_EOF. Runs with the TX
    /// core clock gated (the driver gates it around `gdma_start`,
    /// parlio_tx.c:501-557) — the FIFO simply stages, and `complete` finishes
    /// the frame at the TX_START write or the clock re-enable write.
    fn stage_parlio_dma(&mut self) {
        const TRIGGER: u32 = 3; // SOC_GDMA_TRIG_PERIPH_PARLIO0 (gdma_channel.h:30)
        let Some(ch) = self.axi_dma.gdma.out_channel_for(TRIGGER) else { return };
        let limit = 65535usize.saturating_sub(self.periph.parlio.tx().fifo.len());
        let mut data = Vec::new();
        let mut memory = AxiOut { mem: Dma2dMem { mem: UsbDma { sram: &mut self.sram, lp: &mut self.lp, ver: &mut self.code_ver }, cache: &mut self.cache }, channel: &mut self.axi_dma.gdma.out[ch] };
        let result = esp_periph::gdma::gather_out(&mut memory, limit + 1, &mut data);
        match result {
            Ok(next) if data.len() <= limit => {
                self.periph.parlio.tx().fifo.extend(data);
                let c = &mut self.axi_dma.gdma.out[ch];
                c.running = false; c.buf_pos = 0; c.desc = next; c.int_raw |= 1 << 3; c.etm_fires[2] = c.etm_fires[2].saturating_add(1);
            }
            _ => {
                let c = &mut self.axi_dma.gdma.out[ch];
                c.running = false; c.buf_pos = 0; c.int_raw = (c.int_raw & !8) | 4; // OUT_DSCR_ERR, no TOTAL_EOF
                self.periph.parlio.tx().fifo.clear();
            }
        }
        self.periph.parlio.tx().complete();
    }

    /// DIGI continuous words into the LP-AHB-GDMA IN channel of trigger 0
    /// (SOC_GDMA_TRIG_PERIPH_ADC0 = 0, esp_hal_dma esp32s31 gdma_channel.h:34, on the LP
    /// bus :65; not the C3/C6/S3 value 8, and not the AXI/AHB trigger 0s), mirroring the
    /// C6/C3/S3 `adc_dma_step`: one service opportunity drains the S31 ADC's fixed 16-word
    /// FIFO into a stack buffer (no allocation, no work when it is empty) and scatters it
    /// streaming -- a descriptor closes when full (IN_DONE), and IN_SUC_EOF follows when it
    /// carries SUC_EOF (the ADC driver's buffer-complete signal, cf. `adc_ll_digi_dma_*`
    /// EOF_NUM in adc_ll.h:400-426). Without a running trigger-0 LP channel the words stay
    /// queued for a later arm. Runs from the ADC/LP-DMA write paths and the SoC tick, next
    /// to the DIGI TIMER_EN pacing (`soc.rs`).
    pub(crate) fn adc_dma_step(&mut self) {
        const TRIGGER: u32 = 0; // SOC_GDMA_TRIG_PERIPH_ADC0 (gdma_channel.h:34)
        let Some(ch) = self.lp_dma.gdma.in_channel_for(TRIGGER) else { return };
        let mut bytes = [0u8; 64];
        let mut n = 0usize;
        while n < 16 {
            let Some(word) = self.adc.digi_next() else { break };
            bytes[n * 4..n * 4 + 4].copy_from_slice(&word.to_le_bytes());
            n += 1;
        }
        if n == 0 { return; }
        let mut channel = self.lp_dma.gdma.inp[ch];
        let mut irq_changed = false;
        let mut mem = DmaBus(Dma2dMem { mem: UsbDma { sram: &mut self.sram, lp: &mut self.lp, ver: &mut self.code_ver }, cache: &mut self.cache });
        let _ = channel.receive_adc_frame(&mut mem, &bytes[..n * 4], self.adc.digi_eof_num() * 4, Self::peripheral, &mut irq_changed);
        self.lp_dma.gdma.inp[ch] = channel;
    }

    /// Top the DAC PDMA FIFO up from the LP-AHB-GDMA OUT channel bound to
    /// DAC0 trigger 1 (SOC_GDMA_TRIG_PERIPH_DAC0 = 1, esp_hal_dma esp32s31
    /// gdma_channel.h:35, LP bus :66; generic/dac_dma.c:114 connects
    /// GDMA_TRIG_PERIPH_DAC,0): walk descriptors (bounded by the shared
    /// DescriptorWalk, as `lcd_dma_top`) taking at most the DAC FIFO's
    /// byte capacity, closing finished descriptors with OUT_DONE (bit 0),
    /// OUT_EOF (bit 1, SUC_EOF) and OUT_TOTAL_EOF (bit 3) at a null link,
    /// with AUTO_WRBACK owner hand-back (conf0 bit 2). Unconsumed bytes
    /// stay queued behind `buf_pos` for the next service; a cyclic chain
    /// wraps through its links. If the FIFO cannot take a staged byte
    /// the walk stops before it (capacity is precomputed, so staged
    /// bytes always fit). No channel on trigger 1 or a full FIFO: no-op.
    /// Runs from the LP-DMA/DAC write paths (the driver starts GDMA
    /// before enabling the DAC timer, dac_dma.c:180-188) and the SoC tick.
    pub(crate) fn dac_dma_step(&mut self) {
        const TRIGGER: u32 = 1; // SOC_GDMA_TRIG_PERIPH_DAC0 (gdma_channel.h:35)
        let mut need = self.dac.byte_capacity();
        if need == 0 { return; }
        let Some(ch) = self.lp_dma.gdma.out_channel_for(TRIGGER) else { return };
        let mut staged: Vec<u8> = Vec::new();
        {
            let mut mem = Dma2dMem { mem: UsbDma { sram: &mut self.sram, lp: &mut self.lp, ver: &mut self.code_ver }, cache: &mut self.cache };
            let mut walk = esp_periph::gdma::DescriptorWalk::new(esp_periph::gdma::GDMA_DESCRIPTOR_STEP_BUDGET);
            let gdma = &mut self.lp_dma.gdma;
            while need != 0 {
                let c = gdma.out[ch];
                if !c.running || c.desc == 0 { break; }
                let read = walk.read_with(c.desc, |a| { let mut b = [0u8; 4]; esp_periph::sdmmc::SdmmcMemory::read(&mut mem, a, &mut b).map(|_| u32::from_le_bytes(b)) });
                let (dw0, d) = match read {
                    Ok(read) => read,
                    Err(esp_periph::gdma::DmaDescriptorFault::StepBudgetExceeded { .. }) => break,
                    Err(_) => { let c = &mut gdma.out[ch]; c.running = false; c.int_raw |= 1 << 2; break; }   // OUT_DSCR_ERR
                };
                let remaining = d.length.saturating_sub(c.buf_pos) as usize;
                if remaining == 0 {
                    if c.conf0 & (1 << 2) != 0 { let _ = esp_periph::sdmmc::SdmmcMemory::write(&mut mem, c.desc, &(dw0 & !(1 << 31)).to_le_bytes()); }   // AUTO_WRBACK: owner -> CPU
                    let c = &mut gdma.out[ch];
                    c.int_raw |= 1 << 0;                                                    // OUT_DONE
                    if dw0 & (1 << 30) != 0 { c.int_raw |= 1 << 1; c.eof_desc = c.desc; }   // OUT_EOF (SUC_EOF)
                    if d.next == 0 { c.running = false; c.desc = 0; c.int_raw |= 1 << 3; break; }   // OUT_TOTAL_EOF
                    c.desc = d.next; c.buf_pos = 0;
                    continue;
                }
                let take = remaining.min(need);
                let start = staged.len();
                staged.resize(start + take, 0);
                if esp_periph::sdmmc::SdmmcMemory::read(&mut mem, d.buf.wrapping_add(c.buf_pos), &mut staged[start..]).is_err() {
                    staged.truncate(start);
                    let c = &mut gdma.out[ch]; c.running = false; c.int_raw |= 1 << 2; break;   // OUT_DSCR_ERR
                }
                gdma.out[ch].buf_pos += take as u32;
                need -= take;
            }
        }
        // Capacity was precomputed from the FIFO, so every staged byte is
        // consumed (pairing into u16 samples inside the DAC model).
        let _ = self.dac.push_bytes(&staged);
    }

    /// One DAC PDMA service round: refill the FIFO from GDMA, run the
    /// PDMA timer pops for `cycles`, refill the slots the pops freed,
    /// and sync the SARADC loopback feed. Called from the SoC tick while
    /// the PDMA timer runs; the write paths call `dac_dma_step` alone.
    pub(crate) fn dac_step(&mut self, cycles: u64) {
        self.dac_dma_step();
        self.dac.tick(cycles);
        self.dac_dma_step();
        let feed = self.dac.adc_feed_volts();
        self.adc.set_dac_feed(feed);
    }

    /// Top the LCD_CAM FIFO up from the AXI-GDMA OUT channel bound to the LCD
    /// trigger (SOC_GDMA_TRIG_PERIPH_LCD0 = 0, bus AXI; esp_hal_dma esp32s31
    /// gdma_channel.h:26,58, IDF v6.1 fff9895c), mirroring the S3 trigger-5
    /// topping (`dma_lcd_i80_step`/`dma_lcd_step` in esp32s3 bus/dma.rs): walk
    /// descriptors until `want` bytes are staged into `lcd_fifo` (direct pushes
    /// and DMA bytes share the one FIFO, in order), closing each finished
    /// descriptor with OUT_DONE (bit 0), OUT_EOF (bit 1, SUC_EOF) and
    /// OUT_TOTAL_EOF (bit 3) at the chain end, with AUTO_WRBACK owner hand-back
    /// (conf0 bit 2) as `i2s_tx` does. The S31 lcd_cam_reg.h has no LCD DMA
    /// enable or AHB/AXI select bit, so the caller gates on the LCD running
    /// state alone, as on S3. True when a channel interrupt may have changed.
    pub(crate) fn lcd_dma_top(&mut self, want: usize) -> bool {
        const TRIGGER: u32 = 0; // SOC_GDMA_TRIG_PERIPH_LCD0 (gdma_channel.h:26)
        if want == 0 { return false; }
        let Some(ch) = self.axi_dma.gdma.out_channel_for(TRIGGER) else { return false };
        let mut changed = false;
        let mut need = want;
        let mut staged: Vec<u8> = Vec::new();
        {
            let mut mem = Dma2dMem { mem: UsbDma { sram: &mut self.sram, lp: &mut self.lp, ver: &mut self.code_ver }, cache: &mut self.cache };
            let mut walk = esp_periph::gdma::DescriptorWalk::new(esp_periph::gdma::GDMA_DESCRIPTOR_STEP_BUDGET);
            let gdma = &mut self.axi_dma.gdma;
            while need != 0 {
                let c = gdma.out[ch];
                if !c.running || c.desc == 0 { break; }
                let read = walk.read_with(c.desc, |a| { let mut b = [0u8; 4]; esp_periph::sdmmc::SdmmcMemory::read(&mut mem, a, &mut b).map(|_| u32::from_le_bytes(b)) });
                let (dw0, d) = match read {
                    Ok(read) => read,
                    Err(esp_periph::gdma::DmaDescriptorFault::StepBudgetExceeded { .. }) => break,
                    Err(_) => { let c = &mut gdma.out[ch]; c.running = false; c.int_raw |= 1 << 2; changed = true; break; }   // OUT_DSCR_ERR
                };
                let remaining = d.length.saturating_sub(c.buf_pos) as usize;
                if remaining == 0 {
                    if c.conf0 & (1 << 2) != 0 { let _ = esp_periph::sdmmc::SdmmcMemory::write(&mut mem, c.desc, &(dw0 & !(1 << 31)).to_le_bytes()); }   // AUTO_WRBACK: owner -> CPU
                    let c = &mut gdma.out[ch];
                    c.int_raw |= 1 << 0;                                                    // OUT_DONE
                    changed = true;
                    if dw0 & (1 << 30) != 0 { c.int_raw |= 1 << 1; c.eof_desc = c.desc; }   // OUT_EOF (SUC_EOF)
                    if d.next == 0 { c.running = false; c.desc = 0; c.int_raw |= 1 << 3; break; }   // OUT_TOTAL_EOF
                    c.desc = d.next; c.buf_pos = 0;
                    continue;
                }
                let take = remaining.min(need);
                let start = staged.len();
                staged.resize(start + take, 0);
                if esp_periph::sdmmc::SdmmcMemory::read(&mut mem, d.buf.wrapping_add(c.buf_pos), &mut staged[start..]).is_err() {
                    staged.truncate(start);
                    let c = &mut gdma.out[ch]; c.running = false; c.int_raw |= 1 << 2; changed = true; break;   // OUT_DSCR_ERR
                }
                gdma.out[ch].buf_pos += take as u32;
                need -= take;
            }
        }
        // Data bytes end the i80 command phase (`lcd_push_data_byte`
        // semantics, clamped FIFO); the command bytes themselves were
        // already emitted DC=0 by the i80 step before topping.
        for b in staged { self.periph.lcdcam.lcd_push_data_byte(b); }
        changed
    }

    /// Scatter camera bytes into the AXI-GDMA IN channel bound to the CAM
    /// trigger (SOC_GDMA_TRIG_PERIPH_CAM0 = 0, bus AXI; gdma_channel.h:27,59),
    /// through the shared `GdmaInCh::receive` scatter, as the S3
    /// `camera_dma_in` does on its trigger 5. True when an interrupt may have
    /// changed (a descriptor closed, SUC_EOF, or a fault raised DSCR_ERR).
    /// Total byte capacity of the AXI-GDMA IN descriptor chain currently
    /// armed on channel `ch` (head descriptor's already-filled prefix
    /// excluded), walked with the shared budget-bounded reader. `None` when
    /// no channel runs or the chain is unreadable/empty — the synthetic
    /// source's frame length sources from here (the guest driver's
    /// `fb_size_in_bytes` is exactly this sum for its desc-configured chain,
    /// esp_cam_ctlr_dvp_gdma.c `esp_cam_ctlr_dvp_config_dma_desc`).
    pub(crate) fn camera_in_capacity(&mut self, ch: usize) -> Option<usize> {
        let channel = self.axi_dma.gdma.inp[ch];
        if !channel.running || channel.desc == 0 { return None; }
        let mut mem = DmaBus(Dma2dMem { mem: UsbDma { sram: &mut self.sram, lp: &mut self.lp, ver: &mut self.code_ver }, cache: &mut self.cache });
        let mut walk = esp_periph::gdma::DescriptorWalk::new(esp_periph::gdma::GDMA_DESCRIPTOR_STEP_BUDGET);
        let mut total = 0usize;
        let mut addr = channel.desc;
        let mut first = true;
        while addr != 0 {
            let (_, d) = walk.read(&mut mem, addr).ok()?;
            if d.size == 0 { return None; }
            total += (d.size - if first { channel.buf_pos.min(d.size) } else { 0 }) as usize;
            first = false;
            addr = d.next;
        }
        (total > 0).then_some(total)
    }

    pub(crate) fn camera_dma_in(&mut self, ch: usize, bytes: &[u8], eof: Option<u32>, finish: bool) -> bool {
        let mut channel = self.axi_dma.gdma.inp[ch];
        let mut changed = false;
        let mut mem = DmaBus(Dma2dMem { mem: UsbDma { sram: &mut self.sram, lp: &mut self.lp, ver: &mut self.code_ver }, cache: &mut self.cache });
        let _ = channel.receive(&mut mem, bytes, eof, finish, Self::peripheral, &mut changed);
        self.axi_dma.gdma.inp[ch] = channel;
        changed
    }

    /// I2Sn's transmit DMA through the AHB-GDMA, paced by the frame rate, as the P4 runs its
    /// I2S1 (esp32p4 bus.rs `i2s1_tx`): the frames due since the last call are taken from the OUT
    /// channel bound to one of the controller's four triggers (I2S0 1-4, I2S1 5-8; IDF's driver
    /// uses the first), a descriptor at a time, each written back to the CPU when AUTO_WRBACK is
    /// set, with OUT_DONE, OUT_EOF on a SUC_EOF one and OUT_TOTAL_EOF when it ends the chain. The
    /// buffers may be in PSRAM: the memory view is the 2D-DMA's. The first slot of each frame
    /// goes to the audio sink. True when a channel interrupt may have changed.
    pub(crate) fn i2s_tx(&mut self, n: usize, cycles: u64) -> bool {
        let (frames, bpf, sample_bytes) = { let i = &mut self.i2s[n]; (i.frames_due(cycles), i.bytes_per_frame as usize, i.sample_bytes()) };
        if frames == 0 || bpf == 0 { return false; }
        let first = 1 + 4 * n as u32;
        let Some(ch) = (first..first + 4).find_map(|t| self.ahb_dma.gdma.out_channel_for(t)) else { return false };
        let mut need = frames as usize * bpf;
        let mut stream: Vec<u8> = Vec::with_capacity(need);
        let mut mem = Dma2dMem { mem: UsbDma { sram: &mut self.sram, lp: &mut self.lp, ver: &mut self.code_ver }, cache: &mut self.cache };
        let mut walk = esp_periph::gdma::DescriptorWalk::new(esp_periph::gdma::GDMA_DESCRIPTOR_STEP_BUDGET);
        let gdma = &mut self.ahb_dma.gdma;
        while need != 0 {
            let c = gdma.out[ch];
            if !c.running || c.desc == 0 { break; }
            let read = walk.read_with(c.desc, |a| { let mut b = [0u8; 4]; esp_periph::sdmmc::SdmmcMemory::read(&mut mem, a, &mut b).map(|_| u32::from_le_bytes(b)) });
            let (dw0, d) = match read {
                Ok(read) => read,
                Err(esp_periph::gdma::DmaDescriptorFault::StepBudgetExceeded { .. }) => break,
                Err(_) => { let c = &mut gdma.out[ch]; c.running = false; c.int_raw |= 1 << 2; break; }   // OUT_DSCR_ERR
            };
            let remaining = d.length.saturating_sub(c.buf_pos) as usize;
            if remaining == 0 {
                if c.conf0 & (1 << 2) != 0 { let _ = esp_periph::sdmmc::SdmmcMemory::write(&mut mem, c.desc, &(dw0 & !(1 << 31)).to_le_bytes()); }   // AUTO_WRBACK: owner -> CPU
                let c = &mut gdma.out[ch];
                c.int_raw |= 1 << 0;                                                    // OUT_DONE
                c.etm_fires[0] = c.etm_fires[0].saturating_add(1);
                if dw0 & (1 << 30) != 0 { c.int_raw |= 1 << 1; c.eof_desc = c.desc; c.etm_fires[1] = c.etm_fires[1].saturating_add(1); }   // OUT_EOF
                if d.next == 0 { c.running = false; c.desc = 0; if d.eof { c.int_raw |= 1 << 3; c.etm_fires[2] = c.etm_fires[2].saturating_add(1); } break; }   // OUT_TOTAL_EOF
                c.desc = d.next; c.buf_pos = 0;
                continue;
            }
            let take = remaining.min(need);
            let start = stream.len();
            stream.resize(start + take, 0);
            if esp_periph::sdmmc::SdmmcMemory::read(&mut mem, d.buf.wrapping_add(c.buf_pos), &mut stream[start..]).is_err() {
                stream.truncate(start);
                let c = &mut gdma.out[ch]; c.running = false; c.int_raw |= 1 << 2; break;
            }
            gdma.out[ch].buf_pos += take as u32;
            need -= take;
        }
        let samples: Vec<i16> = stream.chunks_exact(bpf)
            .map(|f| if sample_bytes == 1 { (f[0] as i8 as i16) << 8 } else { i16::from_le_bytes([f[sample_bytes - 2], f[sample_bytes - 1]]) })
            .collect();
        self.i2s[n].capture(&samples);
        true
    }
    /// I2Sn's receive DMA through the AHB-GDMA: the frames due since the last call (the RX clock,
    /// or the TX clock for a full-duplex slave) from the controller's input (`rx_input`: silence,
    /// `--i2s-tone`, `--mic-wav`) into the IN channel bound to one of its triggers, through the
    /// shared scatter: IN_DONE per filled descriptor, IN_SUC_EOF every RX_EOF_NUM bytes. Input
    /// pauses while no IN channel runs. True when a channel interrupt may have changed.
    pub(crate) fn i2s_rx(&mut self, n: usize, cycles: u64) -> bool {
        let first = 1 + 4 * n as u32;
        let Some(ch) = (first..first + 4).find_map(|t| self.ahb_dma.gdma.in_channel_for(t)) else { return false };
        let bytes = self.i2s[n].receive_input(cycles, false);
        if bytes.is_empty() { self.i2s[n].recycle_rx_buffer(bytes); return false; }
        let eof = self.i2s[n].read(0x64) & 0xfff;
        let mut channel = self.ahb_dma.gdma.inp[ch];
        let mut changed = false;
        let mut mem = DmaBus(Dma2dMem { mem: UsbDma { sram: &mut self.sram, lp: &mut self.lp, ver: &mut self.code_ver }, cache: &mut self.cache });
        let _ = channel.receive(&mut mem, &bytes, Some(eof), false, Self::peripheral, &mut changed);
        self.ahb_dma.gdma.inp[ch] = channel;
        self.i2s[n].bytes_in += bytes.len() as u64;
        self.i2s[n].recycle_rx_buffer(bytes);
        changed
    }
    /// Run the 2D-DMA transfers (M2M, PPA) whose channels are all started; count refusals.
    fn run_dma2d(&mut self) {
        let mut mem = Dma2dMem { mem: UsbDma { sram: &mut self.sram, lp: &mut self.lp, ver: &mut self.code_ver }, cache: &mut self.cache };
        for r in self.dma2d.service(&mut self.ppa, &mut mem) {
            self.refused.entry(if r.ppa { PPA } else { DMA2D } + r.off).or_insert((0, 0)).0 += 1;
        }
    }
    /// What the WiFi MAC's DMA sees: internal SRAM and LP RAM, PSRAM and flash through the MMU.
    fn wifi_mem(&mut self) -> Dma2dMem<'_> { Dma2dMem { mem: UsbDma { sram: &mut self.sram, lp: &mut self.lp, ver: &mut self.code_ver }, cache: &mut self.cache } }
    fn wifi_word(&mut self, addr: u32) -> u32 {
        let mut b = [0u8; 4];
        let _ = esp_periph::sdmmc::SdmmcMemory::read(&mut self.wifi_mem(), addr, &mut b);
        u32::from_le_bytes(b)
    }
    /// WiFi transmit, as on the C6 (`esp32c6::bus`): the frames the library queued come out of
    /// their descriptors (word 0 bits 27:14 the packet's length, word 1 the packet: an 8-byte
    /// header, the frame's length in its first word's bits 13:0, then the frame), complete at
    /// once, and go to the access point.
    pub(crate) fn wifi_tx_step(&mut self, now_us: u64, frames_log: bool) {
        for (queue, low) in std::mem::take(&mut self.wifi_mac.tx_pending) {
            let desc = self.wifi_mac.addr(low);
            let (dw0, pkt) = (self.wifi_word(desc), self.wifi_word(desc.wrapping_add(4)));
            const TX_HEADER: usize = 8;
            let mut packet = vec![0u8; ((dw0 >> 14) & 0x3fff) as usize];
            if esp_periph::sdmmc::SdmmcMemory::read(&mut self.wifi_mem(), pkt, &mut packet).is_err() { packet.clear(); }
            let len = packet.get(..4).map_or(0, |w| (u32::from_le_bytes(w.try_into().unwrap()) & 0x3fff) as usize);
            let frame = packet.get(TX_HEADER..TX_HEADER + len).unwrap_or_default().to_vec();
            if frame.is_empty() && !packet.is_empty() { eprintln!("[wifi] TX queue {queue}: a {}-byte packet whose header says {len} bytes of frame; not sent", packet.len()); }
            if self.wifi_mac.log || frames_log { eprintln!("[wifi] {:.6}s TX queue {queue} desc {desc:#010x} {}", now_us as f64 / 1e6, esp_soc::wifi::describe(&frame)); }
            self.wifi_mac.tx_done(queue);
            self.wifi_mac.link.station_tx(&frame, now_us);
        }
    }
    /// The virtual air: what the access point has due and what the network sends the station, one
    /// frame at a time into the RX ring (`StationLink::next_rx`). True when a frame went in.
    pub(crate) fn wifi_air_step(&mut self, now_us: u64) -> bool {
        if self.wifi_mac.link.nothing_due(now_us) { return false; }
        let last_desc = self.wifi_mac.link.last_rx_desc();
        let busy = last_desc != 0 && self.wifi_word(last_desc) & esp_soc::wifi::RX_DESC_HAS_DATA != 0;
        match self.wifi_mac.link.next_rx(now_us, busy) { Some(frame) => { self.wifi_rx_deliver(&frame, now_us); true } None => false }
    }
    /// One received frame into the next RX descriptor behind the control header the S31's
    /// `wDev_ProcessRxSucData` reads (`rxctrl:64`): 56 fixed bytes (the C6's first 21 at the same
    /// places: byte 0 the RSSI, byte 3 bits 4 and 5 the address match, bytes 12..15 the
    /// timestamp; byte 43 bit 7 announces a channel-estimate dump), then 8 bytes
    /// (`get_sublen_offset`: 56 without a dump) with the frame's length, FCS included, in bits
    /// 13:0 and the receive state in byte 4 (0, good), then the frame and its FCS.
    ///
    /// CSI scope on the S31 (esp-emulator excludes it; this engine's RX path is the C5/C61
    /// 64-byte shape): when the guest's CSI enable bit reads set, the dump is encoded with
    /// the byte-43 path only — byte 43 bit 7 set, its low 7 bits the length, byte 42 bit 5
    /// the length's eighth bit (128) — capped at 128 bytes. That encoding is the one both
    /// readings of the family's `get_sublen_offset` agree on for locating the frame, so a
    /// guest library that instead wants the bytes 38..39 form still finds its frame; it
    /// simply never sees a callback. The enable bit is MAC +0x98 bit 23, the C6-family
    /// encoding this cloned MAC model keeps; the S31's IDF 6.x library is not on disk in
    /// this workspace, so the bit and the callback are unverified here (see
    /// docs/evidence/wifi-csi-fixture/README.md).
    fn wifi_rx_deliver(&mut self, frame: &[u8], now_us: u64) {
        const RX_CTRL: usize = 64;
        if self.wifi_mac.rx_next == 0 { self.wifi_mac.link.drop_rx_unarmed(); return; }
        let desc = self.wifi_mac.addr(self.wifi_mac.rx_next);
        let log = self.wifi_mac.link.rx_log();
        let (dw0, buf, next) = (self.wifi_word(desc), self.wifi_word(desc.wrapping_add(4)), self.wifi_word(desc.wrapping_add(8)));
        let size = (dw0 & 0x3fff) as usize;
        let bare = RX_CTRL + frame.len() + 4;
        if dw0 & (1 << 31) == 0 || dw0 & (1 << 30) != 0 || size < bare { self.wifi_mac.link.drop_rx(); return; }
        let csi = if self.wifi_mac.csi_enabled() {
            let room = (size - bare).min(128);
            self.wifi_mac.link.take_csi(room)
        } else { None };
        let dump_len = csi.as_ref().map_or(0, |d| d.buf.len());
        let aligned = (dump_len + 3) & !3;
        let total = bare + aligned;
        let mut words = [0u32; RX_CTRL / 4];
        let (rssi, noise) = csi.as_ref().map_or_else(|| (self.wifi_mac.link.rx_meta(frame).1, -90), |d| (d.rssi, d.noise));
        words[0] = (rssi as u8 as u32) | self.wifi_mac.link.rx_match(frame);   // the address match (`StationLink::rx_match`)
        words[3] = now_us as u32;
        words[5] = noise as u8 as u32;
        if dump_len > 0 {
            // byte 43: bit 7 set, bits 6:0 the length (127 when the length is 128, byte 42
            // bit 5 carrying the eighth bit)
            words[10] |= ((0x80 | (dump_len.min(127) as u32)) << 24) | (if dump_len == 128 { 1 << 21 } else { 0 });
        }
        words[14] = (frame.len() as u32 + 4) & 0x3fff;
        words[15] = 0;
        let mut b: Vec<u8> = words[..14].iter().flat_map(|w| w.to_le_bytes()).collect();
        if let Some(d) = &csi {
            b.extend_from_slice(&d.buf);
            b.resize(b.len() + aligned - dump_len, 0);
        }
        b.extend_from_slice(&words[14].to_le_bytes());
        b.extend_from_slice(&words[15].to_le_bytes());
        b.extend_from_slice(frame);
        b.extend_from_slice(&esp_soc::wifi::fcs(frame).to_le_bytes());
        if esp_periph::sdmmc::SdmmcMemory::write(&mut self.wifi_mem(), buf, &b).is_err() { self.wifi_mac.link.drop_rx(); return; }
        let filled = (dw0 & !(0x3fff << 14)) | (total as u32) << 14 | 1 << 30;
        let _ = esp_periph::sdmmc::SdmmcMemory::write(&mut self.wifi_mem(), desc, &filled.to_le_bytes());
        self.wifi_mac.rx_filled(desc, next);
        if log { eprintln!("[wifi] RX -> desc {desc:#010x} (was {dw0:#010x}, next {next:#010x}) buf {buf:#010x} {}", esp_soc::wifi::describe(frame)); }
    }
    /// The frame at a `DMA_TX_ADDR`: `buf[0]` is the PSDU length including
    /// the 2-byte FCS the hardware appends, `buf[1..]` the MAC frame. A
    /// buffer outside SRAM or a length under 2 carries no bytes (a driver
    /// bug on silicon too).
    fn radio_fetch_at(&self, addr: u32) -> Vec<u8> {
        let o = addr.wrapping_sub(SRAM_BASE) as usize;
        match self.sram.get(o) {
            Some(&len) => {
                let mac = (len & 0x7f).saturating_sub(2) as usize;
                if o.checked_add(1 + mac).is_some_and(|end| end <= self.sram.len()) { self.sram[o + 1..o + 1 + mac].to_vec() } else { Vec::new() }
            }
            None => Vec::new(),
        }
    }
    /// `TX_START`: fetch now, run the TX security engine over the copy
    /// (`tx_loaded`), and queue what goes on the air for the host.
    fn radio_tx_fetch(&mut self) {
        let Some(addr) = self.radio.tx_request.take() else { return };
        let psdu = self.radio_fetch_at(addr);
        if psdu.is_empty() { eprintln!("[802.15.4] TX_START with an empty or unmapped frame at {addr:#010x}"); }
        self.radio.tx_loaded(psdu);
        let _ = self.radio.take_tx_started();
        let on_air = self.radio.tx_frame.clone();
        self.radio154_push(on_air);
    }
    /// `ENHACK_GENERATE_DONE_NOTIFY` in `TxAck` for a version-2 AR frame:
    /// fetch the guest's generated enhanced ACK into the ACK slot. It goes
    /// out at the turnaround through `radio_tick`'s started-frame queue, so
    /// exactly one ACK starts and `tx_started` belongs to that start.
    fn radio_enhack_fetch(&mut self) {
        let Some(addr) = self.radio.enhack_request.take() else { return };
        let psdu = self.radio_fetch_at(addr);
        if psdu.is_empty() { eprintln!("[802.15.4] ENHACK_GENERATE_DONE_NOTIFY with an empty or unmapped frame at {addr:#010x}: synthesised ACK kept"); return; }
        self.radio.enhack_loaded(psdu);
    }
    /// The 802.15.4 RX DMA: the completed frame, RSSI and LQI go where
    /// `DMA_RX_ADDR` points.
    fn radio_rx_store(&mut self) {
        let Some((addr, buf)) = self.radio.rx_write.take() else { return };
        let o = addr.wrapping_sub(SRAM_BASE) as usize;
        if o.checked_add(buf.len()).is_some_and(|end| end <= self.sram.len()) {
            self.sram[o..o + buf.len()].copy_from_slice(&buf);
            bump_code(&mut self.code_ver, addr, buf.len());
        } else { eprintln!("[802.15.4] RX_DONE: DMA_RX_ADDR {addr:#010x} is not in SRAM, frame lost"); }
    }
    /// Queue one started 802.15.4 frame for `radio154_take`, with the
    /// channel it started on: at most `RADIO154_QUEUE` wait.
    fn radio154_push(&mut self, frame: Vec<u8>) {
        if !frame.is_empty() && self.radio154_tx.len() < RADIO154_QUEUE {
            let ch = self.radio.channel();
            self.radio154_tx.push((ch, frame));
        }
    }
    /// A frame from the medium (MAC header + payload, no FCS): started
    /// `Some(cycles)` ago or complete now (`None`). Returns whether the
    /// radio took it.
    pub fn radio_receive(&mut self, frame: &[u8], rssi: i8, lqi: u8, started_ago: Option<u64>) -> bool {
        let taken = self.radio.receive(frame, rssi, lqi, started_ago);
        if self.radio.rx_write.is_some() { self.radio_rx_store(); }
        taken
    }
    /// Inject one frame as if it started on the air now.
    pub fn radio154_receive(&mut self, frame: &[u8], rssi: i8, lqi: u8) -> bool {
        self.radio_receive(frame, rssi, lqi, Some(0))
    }
    /// `radio154_receive` on one channel: 0 takes any channel; another
    /// channel is not delivered at all, as on a medium tuned elsewhere.
    pub fn radio154_receive_ch(&mut self, frame: &[u8], rssi: i8, lqi: u8, channel: u8) -> bool {
        if channel != 0 && channel != self.radio.channel() { return false; }
        self.radio154_receive(frame, rssi, lqi)
    }
    /// Drain the 802.15.4 frames the radio started sending since the last
    /// call (guest TX and hardware ACKs, PSDU without FCS), with channels.
    pub fn radio154_take(&mut self) -> Vec<(u8, Vec<u8>)> { std::mem::take(&mut self.radio154_tx) }
    /// Advance the radio by `cycles` CPU cycles (the machine tick's call):
    /// an idle radio costs nothing (its scene alone would tick), RX DMA
    /// stores land between rounds, and an ACK starting inside the tick is
    /// queued for the host exactly once.
    pub(crate) fn radio_tick(&mut self, cycles: u64) {
        if !self.radio.is_live() { return; }
        esp_periph::Device::tick(&mut self.radio, cycles);
        if self.radio.rx_write.is_some() { self.radio_rx_store(); }
        if self.radio.take_tx_started() {
            let frame = self.radio.tx_frame.clone();
            self.radio154_push(frame);
        }
    }
    /// Plug a downstream device function on the DWC2 host port (`Dwc2::set_host_peer`),
    /// mirroring the S3 bus's inherent seam: the S31 wrapper's tick already ticks the
    /// DWC2 unconditionally and runs its pending work, so installing the peer is enough.
    pub fn set_usb_host_peer(&mut self, peer: Box<dyn esp_periph::usb_otg::UsbHostPeer>, speed: esp_periph::usb_otg::Speed) {
        self.usb_otg.set_host_peer(peer, speed);
    }
    /// Let the DWC2 move what its DMA owes, against internal SRAM and LP RAM.
    pub(crate) fn run_usb_otg(&mut self) {
        let mut dma = UsbDma { sram: &mut self.sram, lp: &mut self.lp, ver: &mut self.code_ver };
        self.usb_otg.run(&mut dma);
    }
    /// Let the SDMMC IDMAC move what its last command owes. The S31 IDMAC is
    /// PSRAM-capable (soc_caps.h:330), so it uses the 2D-DMA memory view.
    pub(crate) fn run_sdmmc(&mut self) {
        let mut mem = Dma2dMem { mem: UsbDma { sram: &mut self.sram, lp: &mut self.lp, ver: &mut self.code_ver }, cache: &mut self.cache };
        self.sdmmc.host.run(&mut mem);
    }
    /// The EMAC DMA memory view (SRAM/LP direct, PSRAM/flash through the MMU), as
    /// `run_sdmmc`'s; a faulting range stops the walk with nothing delivered.
    pub(crate) fn eth_dma_read(&mut self, address: u32, buf: &mut [u8]) -> Result<(), Fault> {
        let mut mem = Dma2dMem { mem: UsbDma { sram: &mut self.sram, lp: &mut self.lp, ver: &mut self.code_ver }, cache: &mut self.cache };
        esp_periph::sdmmc::SdmmcMemory::read(&mut mem, address, buf)
    }
    pub(crate) fn eth_dma_write(&mut self, address: u32, data: &[u8]) -> Result<(), Fault> {
        let mut mem = Dma2dMem { mem: UsbDma { sram: &mut self.sram, lp: &mut self.lp, ver: &mut self.code_ver }, cache: &mut self.cache };
        esp_periph::sdmmc::SdmmcMemory::write(&mut mem, address, data)
    }
    pub(crate) fn peripheral_irqs(&self) -> crate::interrupts::Irqs { crate::interrupts::Irqs { uart: self.uart_irq(), wdt: self.rtc_wdt.irq(), efuse: self.periph.efuse.irq(), usb: self.periph.usb.irq(), monitor: self.bus_monitor.irq(), cache: self.cache.irq(), mwdt: [self.periph.timg[0].irq_wdt(), self.periph.timg[1].irq_wdt()], timers: self.periph.timg[0].irq_timers() | self.periph.timg[1].irq_timers() << 2, systimer: self.periph.systimer.irqs(), psram: self.psram_controller.irq(), brownout: self.power.mode0.irq(), from_cpu: self.cores.from_cpu_irqs(), usb_otg: self.usb_otg.irq(), spi2: self.spi2.irq(), spi3: self.spi3.irq(), i2c: [self.i2c[0].irq(), self.i2c[1].irq()], gpio: self.pads.irq_lines(), axi_dma: esp_periph::Device::irq_sources(&self.axi_dma), aes: self.periph.aes.irq(), sha: self.sha.irq(), dma2d: self.dma2d.irq_bits() as u8, ppa: self.ppa.irq(), wifi_mac: self.wifi_mac.irq(), zb_mac: esp_periph::Device::irq_sources(&self.radio) != 0, ahb_dma: esp_periph::Device::irq_sources(&self.ahb_dma), lp_dma: esp_periph::Device::irq_sources(&self.lp_dma), i2s: [self.i2s[0].irq(), self.i2s[1].irq()], ledc: self.ledc.irqs(), adc: self.adc.irq(), dac: self.dac.irq(), touch: self.touch.irq(), tsens: self.tsens.irq(), pcnt: [self.pcnt[0].irq(), self.pcnt[1].irq()], mcpwm: std::array::from_fn(|n| self.mcpwm[n].irq()), rmt: self.rmt.irq(), twai: [self.periph.twai[0].irq(), self.periph.twai[1].irq()], parlio_tx: self.periph.parlio.irq(), sdmmc: self.sdmmc.irq(), emac: self.emac.irq(), lcdcam: self.periph.lcdcam.irq() } }
    /// One sampled pad-input edge into both pulse counters, through the
    /// FUNC_IN_SEL_CFG routing (`counters::route_level`); `sampled` is the
    /// pad input snapshot as of this edge. True when a counter's IRQ moved.
    pub(crate) fn pcnt_edge(&mut self, pin: u8, level: bool, at_cycles: u64, sampled: &[u32; 2]) -> bool {
        let mut changed = false;
        for inst in 0..2 {
            let before = self.pcnt[inst].irq();
            let pcnt = &mut self.pcnt[inst];
            let unmod = &self.unmodelled;
            let sig = |idx: u32| crate::counters::route_level(unmod, idx, sampled);
            pcnt.edge_at(inst, pin, level, at_cycles, &sig);
            changed |= before != self.pcnt[inst].irq();
        }
        changed
    }
    /// Drain every ETM source counter without firing (events predate the channel
    /// enable or the matrix reset), mirroring the C6 `etm_drain_counters`.
    fn etm_drain_counters(&mut self) {
        for g in &mut self.periph.timg {
            for t in &mut g.timers.t {
                t.alarm_fires = 0;
            }
        }
        self.periph.systimer.st.etm_fires = [0; 3];
        for m in &mut self.mcpwm {
            let _ = m.etm_fires_take();
            let _ = m.etm_extra_take();
        }
        for g in &mut self.ledc.groups {
            g.etm_fires = [0; 8];
            g.etm_ovf_fires = [0; 8];
            g.etm_time_ovf_fires = [0; 4];
            g.etm_timer_cmp_fires = [0; 4];
        }
        for ch in &mut self.axi_dma.gdma.inp {
            ch.etm_fires = [0; 2];
        }
        for ch in &mut self.axi_dma.gdma.out {
            ch.etm_fires = [0; 3];
        }
        for ch in &mut self.ahb_dma.gdma.inp {
            ch.etm_fires = [0; 2];
        }
        for ch in &mut self.ahb_dma.gdma.out {
            ch.etm_fires = [0; 3];
        }
        self.adc.etm_fires = [0; 2];
        self.adc.etm_start_fires = [0; 2];
        let _ = self.pads.take_etm_edges();
    }

    fn etm_fire(&mut self, event: u16) -> bool {
        let (tasks, n) = self.periph.etm.etm.take_tasks(event);
        let mut changed = false;
        for &tid in &tasks[..n] {
            if let Some(task) = self.periph.etm.etm.decode_task(tid) {
                changed |= self.run_etm_task(task);
            }
        }
        changed
    }

    /// The mounted S31 ETM tasks: GPIO set/clear/toggle (pads channels 0..7), the
    /// GPTimer start/stop/alarm-enable/reload/capture tasks, the MCPWM
    /// compare-update/sync/period-update and TZ_OST/CLR_OST/CAP/TIMER_A/B_UP
    /// register-bit tasks, and the LEDC timer RST/PAUSE/RESUME/RES_UPDATE,
    /// TIMER_CAP, SIG_OUT_DIS, OVF_CNT_RST and GAMMA_RESTART/PAUSE/RESUME
    /// register-bit tasks, the PDMA AXI/AHB channel LINK start tasks, and the
    /// systimer CNT_UPD counter reload, and the SARADC sample (START pulse) / stop
    /// (CONTINUE_MODE_EN clear) tasks. Still unmounted (decode to `None` and warn
    /// once per channel): LP_PDMA_AHB/DMA2D start tasks. The MCPWM GEN_STOP
    /// task (187 + 28g) is dispatch-side state in the shared model: timers
    /// stop counting, outputs unchanged (S31 TRM Table 31.3-8).
    fn run_etm_task(&mut self, task: esp_periph::EtmTask) -> bool {
        use esp_periph::EtmTask;
        match task {
            EtmTask::GpioSet(ch) => self.pads.etm_gpio_task(ch, 0),
            EtmTask::GpioClear(ch) => self.pads.etm_gpio_task(ch, 1),
            EtmTask::GpioToggle(ch) => self.pads.etm_gpio_task(ch, 2),
            EtmTask::GptimerStart { group, timer } => { self.periph.timg[group as usize].timers.t[timer as usize].config |= 1 << 31; false }
            EtmTask::GptimerStop { group, timer } => { self.periph.timg[group as usize].timers.t[timer as usize].config &= !(1 << 31); false }
            EtmTask::GptimerEnAlarm { group, timer } => { self.periph.timg[group as usize].timers.t[timer as usize].config |= 1 << 10; false }
            EtmTask::GptimerReload { group, timer } => { let t = &mut self.periph.timg[group as usize].timers.t[timer as usize]; t.count = t.load; false }
            EtmTask::GptimerCapture { group, timer } => { let t = &mut self.periph.timg[group as usize].timers.t[timer as usize]; t.latch = t.count; false }
            EtmTask::McpwmGenStop { group } => { self.mcpwm[group as usize].etm_gen_stop(); false }
            EtmTask::McpwmSync { group, timer } => { self.mcpwm[group as usize].etm_sync(timer as usize); false }
            EtmTask::McpwmPeriodUp { group, timer } => { self.mcpwm[group as usize].etm_period_up(timer as usize); false }
            EtmTask::McpwmCmprUp { group, oper, cmp } => { self.mcpwm[group as usize].etm_cmpr_up(oper as usize, cmp as usize); false }
            EtmTask::McpwmTzOst { group, oper } => { self.mcpwm[group as usize].etm_tz_ost(oper as usize); false }
            EtmTask::McpwmClrOst { group, oper } => { self.mcpwm[group as usize].etm_clr_ost(oper as usize); false }
            EtmTask::McpwmCap { group, channel } => { self.mcpwm[group as usize].etm_cap(channel as usize); false }
            EtmTask::McpwmTimerUp { group, timer, cmp } => { self.mcpwm[group as usize].etm_timer_up(timer as usize, cmp as usize); false }
            // LEDC timer tasks are TIMERn_CONF bit writes (PAUSE bit 23, RST bit 24,
            // ledc_reg.h:1020-1037); RESUME clears PAUSE.
            EtmTask::LedcTimerRst { group, timer } => { let off = 0xa0 + 8 * u32::from(timer); let g = &mut self.ledc.groups[group as usize]; let v = g.read(off); g.write(off, v | (1 << 24)); false }
            EtmTask::LedcTimerPause { group, timer } => { let off = 0xa0 + 8 * u32::from(timer); let g = &mut self.ledc.groups[group as usize]; let v = g.read(off); g.write(off, v | (1 << 23)); false }
            EtmTask::LedcTimerResume { group, timer } => { let off = 0xa0 + 8 * u32::from(timer); let g = &mut self.ledc.groups[group as usize]; let v = g.read(off); g.write(off, v & !(1 << 23)); false }
            // Wave-2 LEDC tasks: RES_UPDATE sets PARA_UP (bit 26, self-clearing in the
            // model write, params already in effect); TIMER_CAP latches the counter;
            // SIG_OUT_DIS clears SIG_OUT_EN (CONF0 bit 2); OVF_CNT_RST sets the WT
            // reset bit 16 (the model write clears the ovf counter); GAMMA_PAUSE/
            // RESUME write the WT bits 5/6 of CHn_GAMMA_CONF (the model holds/releases
            // the fade); GAMMA_RESTART rewinds a running fade in the model.
            EtmTask::LedcTimerResUpdate { group, timer } => { let off = 0xa0 + 8 * u32::from(timer); let g = &mut self.ledc.groups[group as usize]; let v = g.read(off); g.write(off, v | (1 << 26)); false }
            EtmTask::LedcTimerCap { group, timer } => { self.ledc.groups[group as usize].etm_timer_cap(timer as usize); false }
            EtmTask::LedcSigOutDis { group, channel } => { let off = 0x14 * u32::from(channel); let g = &mut self.ledc.groups[group as usize]; let v = g.read(off); g.write(off, v & !(1 << 2)); false }
            EtmTask::LedcOvfCntRst { group, channel } => { let off = 0x14 * u32::from(channel); let g = &mut self.ledc.groups[group as usize]; let v = g.read(off); g.write(off, v | (1 << 16)); false }
            EtmTask::LedcGammaRestart { group, channel } => { self.ledc.groups[group as usize].etm_gamma_restart(channel as usize); false }
            // DUTY_SCALE_UPDATE restarts fade generation with the live GAMMA_RAM scale (§30.5).
            EtmTask::LedcDutyScaleUp { group, channel } => { self.ledc.groups[group as usize].etm_duty_scale_update(channel as usize); false }
            EtmTask::LedcGammaPause { group, channel } => { let off = 0x100 + 4 * u32::from(channel); let g = &mut self.ledc.groups[group as usize]; let v = g.read(off); g.write(off, v | (1 << 5)); false }
            EtmTask::LedcGammaResume { group, channel } => { let off = 0x100 + 4 * u32::from(channel); let g = &mut self.ledc.groups[group as usize]; let v = g.read(off); g.write(off, v | (1 << 6)); false }
            // PDMA LINK starts are the same LINK1 writes the guest uses (IN START bit 2,
            // OUT START bit 1; the LINK_ADDR/LINK2 word is already programmed).
            EtmTask::AxiInStart(ch) => { esp_periph::Device::write(&mut self.axi_dma, 0x20 + 0x68 * u32::from(ch), 1 << 2); false }
            EtmTask::AxiOutStart(ch) => { esp_periph::Device::write(&mut self.axi_dma, 0x138 + 0x20 + 0x68 * u32::from(ch), 1 << 1); false }
            EtmTask::AhbInStart(ch) => { esp_periph::Device::write(&mut self.ahb_dma, 0x100 + 0x100 * u32::from(ch) + 0x10, 1 << 2); false }
            EtmTask::AhbOutStart(ch) => { esp_periph::Device::write(&mut self.ahb_dma, 0x100 + 0x100 * u32::from(ch) + 0x80 + 0x10, 1 << 1); false }
            // SYSTIMER_TASK_CNT_UPD reloads the unit counter from LOAD (UNITn_LOAD write).
            EtmTask::SystimerCntUpd(unit) => { self.periph.systimer.st.write(if unit == 0 { 0x5c } else { 0x60 }, 1); false }
            // SARADC tasks: SAMPLE pulses TRIGGER_START (bit 1, runs one pattern pass
            // in the model); STOP clears CONTINUE_MODE_EN (bit 25).
            EtmTask::AdcSample(unit) => { let off = if unit == 0 { 0x00 } else { 0x04 }; let ctrl = self.adc.read(off); self.adc.write(off, ctrl | (1 << 1)); false }
            EtmTask::AdcStop(unit) => { let off = if unit == 0 { 0x00 } else { 0x04 }; let ctrl = self.adc.read(off); self.adc.write(off, ctrl & !(1 << 25)); false }
            _ => false,
        }
    }

    /// Fire every event the mounted sources raised since the last dispatch, in source
    /// order: timer-group alarms (every autoreload match, counted in
    /// `Timer::alarm_fires`, ids 73..76), systimer compares (77..79), MCPWM timer
    /// STOP/TEZ/TEP/TEA/TEB and operator compare matches on all four groups (80..226, soc_etm_source.h
    /// 42-id blocks from 80), LEDC duty-change ends, overflow-count pulses, timer
    /// overflows and timer compares (25..72), PDMA AXI/AHB
    /// DONE/SUC_EOF/EOF/TOTAL_EOF completions (280..314/343..363; the FIFO
    /// EMPTY/FULL edge events stay unmounted — BLOCKED, no FIFO occupancy
    /// state in the shared GDMA model, see the PDMA note in
    /// `esp_periph::etm`), SARADC starts
    /// (252/253) then conversion dones (254/255), then GPIO edges recorded by the pads (1..24). The SoC
    /// tick calls this in the same round that delivered the events (`soc.rs` tick,
    /// after the timer/systimer/MCPWM advances and the board edges), so a toggle lands
    /// at its alarm tick and a capture reads the count of that round. Returns whether
    /// any GPIO output changed.
    pub(crate) fn etm_dispatch(&mut self) -> bool {
        let mut changed = false;
        let on = self.periph.etm.any_enabled();
        for g in 0..2 {
            for t in 0..2 {
                let fires = std::mem::take(&mut self.periph.timg[g].timers.t[t].alarm_fires);
                if on {
                    for _ in 0..fires {
                        changed |= self.etm_fire((73 + 2 * g + t) as u16);
                    }
                }
            }
        }
        let sys = std::mem::take(&mut self.periph.systimer.st.etm_fires);
        if on {
            for (c, &fires) in sys.iter().enumerate() {
                for _ in 0..fires {
                    changed |= self.etm_fire((77 + c) as u16);
                }
            }
        }
        for g in 0..4 {
            let mp = self.mcpwm[g].etm_fires_take();
            let ex = self.mcpwm[g].etm_extra_take();
            if on {
                for t in 0..3 {
                    for _ in 0..ex[t] {
                        changed |= self.etm_fire((80 + 42 * g + t) as u16);
                    }
                    for _ in 0..mp[t] {
                        changed |= self.etm_fire((83 + 42 * g + t) as u16);
                    }
                    for _ in 0..mp[3 + t] {
                        changed |= self.etm_fire((86 + 42 * g + t) as u16);
                    }
                    for _ in 0..ex[3 + t] {
                        changed |= self.etm_fire((89 + 42 * g + t) as u16);
                    }
                    for _ in 0..ex[6 + t] {
                        changed |= self.etm_fire((92 + 42 * g + t) as u16);
                    }
                }
                for oper in 0..3 {
                    for cmp in 0..2 {
                        for _ in 0..mp[6 + oper * 2 + cmp] {
                            changed |= self.etm_fire((95 + 42 * g + oper + 3 * cmp) as u16);
                        }
                    }
                }
            }
        }
        for g in 0..2 {
            let fires = std::mem::take(&mut self.ledc.groups[g].etm_fires);
            let ovf = std::mem::take(&mut self.ledc.groups[g].etm_ovf_fires);
            let time_ovf = std::mem::take(&mut self.ledc.groups[g].etm_time_ovf_fires);
            let timer_cmp = std::mem::take(&mut self.ledc.groups[g].etm_timer_cmp_fires);
            if on {
                for (ch, &f) in fires.iter().enumerate() {
                    for _ in 0..f {
                        changed |= self.etm_fire((25 + 24 * g + ch) as u16);
                    }
                }
                for (ch, &f) in ovf.iter().enumerate() {
                    for _ in 0..f {
                        changed |= self.etm_fire((33 + 24 * g + ch) as u16);
                    }
                }
                for (t, &f) in time_ovf.iter().enumerate() {
                    for _ in 0..f {
                        changed |= self.etm_fire((41 + 24 * g + t) as u16);
                    }
                }
                for (t, &f) in timer_cmp.iter().enumerate() {
                    for _ in 0..f {
                        changed |= self.etm_fire((45 + 24 * g + t) as u16);
                    }
                }
            }
        }
        for ch in 0..3 {
            let f = std::mem::take(&mut self.axi_dma.gdma.inp[ch].etm_fires);
            let o = std::mem::take(&mut self.axi_dma.gdma.out[ch].etm_fires);
            if on {
                for _ in 0..f[0] {
                    changed |= self.etm_fire((343 + ch) as u16);
                }
                for _ in 0..f[1] {
                    changed |= self.etm_fire((346 + ch) as u16);
                }
                for _ in 0..o[0] {
                    changed |= self.etm_fire((355 + ch) as u16);
                }
                for _ in 0..o[1] {
                    changed |= self.etm_fire((358 + ch) as u16);
                }
                for _ in 0..o[2] {
                    changed |= self.etm_fire((361 + ch) as u16);
                }
            }
        }
        for ch in 0..5 {
            let f = std::mem::take(&mut self.ahb_dma.gdma.inp[ch].etm_fires);
            let o = std::mem::take(&mut self.ahb_dma.gdma.out[ch].etm_fires);
            if on {
                for _ in 0..f[0] {
                    changed |= self.etm_fire((280 + ch) as u16);
                }
                for _ in 0..f[1] {
                    changed |= self.etm_fire((285 + ch) as u16);
                }
                for _ in 0..o[0] {
                    changed |= self.etm_fire((300 + ch) as u16);
                }
                for _ in 0..o[1] {
                    changed |= self.etm_fire((305 + ch) as u16);
                }
                for _ in 0..o[2] {
                    changed |= self.etm_fire((310 + ch) as u16);
                }
            }
        }
        let adc_fires = std::mem::take(&mut self.adc.etm_fires);
        let adc_starts = std::mem::take(&mut self.adc.etm_start_fires);
        if on {
            for (unit, &f) in adc_starts.iter().enumerate() {
                for _ in 0..f {
                    changed |= self.etm_fire((252 + unit) as u16);
                }
            }
            for (unit, &f) in adc_fires.iter().enumerate() {
                for _ in 0..f {
                    changed |= self.etm_fire((254 + unit) as u16);
                }
            }
        }
        let edges = self.pads.take_etm_edges();
        if on {
            for id in edges {
                changed |= self.etm_fire(u16::from(id));
            }
        }
        changed
    }

    pub(crate) fn set_hart(&mut self, hart: usize) { self.hart = hart; }
    pub(crate) fn reset_hart(&mut self, hart: usize) { self.reservations[hart] = None; self.interrupts.clic[hart] = esp_periph::clic::ClicCore { smode: true, ..Default::default() }; }
    pub fn refresh_irq(&mut self, threshold: u32) -> Option<u32> {
        if !self.cores.clic_on(self.hart) { return None; }
        self.interrupts.refresh_core(self.hart, self.peripheral_irqs(), threshold)
    }
    pub fn interrupt_taken(&mut self, line: u32) { if line < 32 { self.interrupts.clic[self.hart].taken(line as usize + 16); } }
    fn clic_offset(&self, address: u32, bytes: usize) -> Option<(usize, u32)> {
        // Fixed S31 clic_reg.h names only 0x10800000. The actual ROM uses this
        // same address on both harts. No public evidence for a +64KiB remote alias.
        // The supervisor apertures Linux's DT names (esp32s31.dts, integration/v6.18-esp32s31):
        // 0x10a00000 this hart's bank, 0x10a10000 the other hart's — the same register bank
        // through a second window, mode bits included.
        let (hart, off) = match address {
            0x10a0_0000..=0x10a0_1fff => (self.hart, address - 0x10a0_0000),
            0x10a1_0000..=0x10a1_1fff => (self.hart ^ 1, address - 0x10a1_0000),
            _ => (self.hart, address.checked_sub(CLIC_BASE)?),
        };
        off.checked_add(bytes as u32).filter(|&end| end <= 0x2000).map(|_| (hart, off))
    }
    fn clic_register(off: u32) -> bool { matches!(off & !3, 0 | 4 | 0x1000..=0x10bc) }
    /// HP and LP peripheral space (soc/reg_base.h: DR_REG_*_BASE between 0x2000_0000 and 0x20ff_ffff).
    fn peripheral(address: u32) -> bool { (0x2000_0000..0x2100_0000).contains(&address) }
    /// An access no model claims in peripheral space reads what was last written there (0 at
    /// first) instead of faulting: silicon answers every decoded register, and IDF touches many
    /// we do not model. `unmodelled` lists them for `--debug` reports.
    /// A model's `Prohibited` in peripheral space that the APM and PMS would let through: a value
    /// or clock state the model does not cover, which silicon accepts. Real permission faults stay.
    fn refusal_only(&mut self, address: u32, bytes: usize, write: bool) -> bool {
        Self::peripheral(address) && self.apm.check(address, bytes, if write { 1 } else { 2 }).is_ok() && self.permissions.check(address, write).is_ok()
    }
    fn read(&mut self, address: u32, bytes: usize) -> Result<u32, Fault> {
        // SRAM, LP RAM and ROM first: with no APM route, `read_modelled` passes the APM, the PMS
        // has no target there and no device before `memory` claims these addresses, so it would
        // return the same bytes after a dozen range tests.
        // The cache windows likewise: no device before `Cache::is_memory` in the chain claims
        // them either, and a fault there is not a peripheral's, so `read` returns it unchanged.
        if self.apm.unrouted() {
            if let Some(data) = self.memory(address, bytes) {
                let mut value = [0; 4]; value[..bytes].copy_from_slice(data); return Ok(u32::from_le_bytes(value));
            }
            if Cache::is_memory(address) { return self.cache_window_read(address, bytes); }
        }
        let had = self.first_fault.is_some();
        match self.read_modelled(address, bytes) {
            Err(Fault::Prohibited) if self.refusal_only(address, bytes, false) => {
                if !had { self.first_fault = None; }
                self.refused.entry(address & !3).or_insert((0, 0)).0 += 1;
                Ok(0)
            }
            Err(Fault::Unmapped) if Self::peripheral(address) => {
                if !had { self.first_fault = None; }
                let word = *self.unmodelled.entry(address & !3).or_insert(0);
                let shift = (address & 3) * 8;
                Ok(if bytes == 4 { word } else { (word >> shift) & ((1u32 << (bytes * 8)) - 1) })
            }
            r => r,
        }
    }
    fn write(&mut self, address: u32, value: u32, bytes: usize) -> Result<(), Fault> {
        // SRAM, LP RAM and the cache windows first, as in `read`; no I2S clock word lives there.
        if self.apm.unrouted() {
            if let Some(dest) = self.memory_mut(address, bytes, false) {
                dest.copy_from_slice(&value.to_le_bytes()[..bytes]);
                bump_code(&mut self.code_ver, address, bytes);
                return Ok(());
            }
            if Cache::is_memory(address) {
                self.cache_window_write(address, value, bytes)?;
                for a in [address, address + bytes as u32 - 1] { if let Some(phys) = self.cache.psram_phys(a) { bump_psram(&mut self.code_ver, phys); } }
                return Ok(());
            }
        }
        let flash = (self.mspi.flash_accessible(), self.mspi.flash_generation);
        let r = self.write_unhooked(address, value, bytes);
        if r.is_ok() {
            // FUNC_IN_SEL_CFG words (gpio_reg.h, GPIO+0x2f4+4*idx) are unmodelled
            // storage; from the first one the SoC tick replays pad-input edges
            // into the matrix inputs (PCNT, RMT RX).
            if (crate::pads::GPIO_BASE + 0x2f4..crate::pads::GPIO_BASE + 0x2f4 + 4 * 256).contains(&(address & !3)) { self.matrix_in = true; }
            self.note_code_write(address, bytes, flash);
            // PMU sleep/LP triggers (sleep.rs): COMM pulses latch the peer's SW
            // raw bit; CNTL0.SLEEP_REQ enters HP sleep synchronously at the store.
            if self.power.policy.hp_trigger { self.power.policy.hp_trigger = false; self.power.policy.latch_lp_hp_trigger(); }
            if self.power.policy.lp_trigger { self.power.policy.lp_trigger = false; self.power.policy.latch_hp_sw(); }
            if self.power.policy.sleep_req { self.power.policy.sleep_req = false; self.enter_sleep(); }
        }
        if let Some(n) = I2S_TX_CLOCK.iter().position(|&(c, d)| address & !3 == c || address & !3 == d) {
            let (c, d) = I2S_TX_CLOCK[n];
            let (ctrl0, div) = (self.read(c, 4).unwrap_or(0), self.read(d, 4).unwrap_or(0));
            self.i2s[n].set_v2_clock(ctrl0, div);
        }
        if let Some(n) = I2S_RX_CLOCK.iter().position(|&(c, d)| address & !3 == c || address & !3 == d) {
            let (c, d) = I2S_RX_CLOCK[n];
            let (ctrl0, div) = (self.read(c, 4).unwrap_or(0), self.read(d, 4).unwrap_or(0));
            self.i2s[n].set_v2_rx_clock(ctrl0, div);
        }
        r
    }
    /// After a successful guest write: move the versions of what it may have changed of the
    /// code `fetch` would read. Memory: its pages. The cache windows: the MMU, L1-enable and
    /// cache clock registers (`Cache::affects_fetch`). The flash window also: an SPI1 command that may have changed the array
    /// (`Mspi::flash_generation`), and any write that changes whether the flash is readable. Everything: the APM and PMS, which gate fetches
    /// everywhere. PSRAM is versioned per physical page through the MMU (`bump_psram_range`).
    #[inline]
    fn note_code_write(&mut self, address: u32, bytes: usize, (flash_fetch, flash_generation): (bool, u64)) {
        if (SRAM_BASE..ROM_BASE).contains(&address) || (LP_BASE..LP_BASE + LP_SIZE as u32).contains(&address) { bump_code(&mut self.code_ver, address, bytes); return; }
        if (crate::cache::PSRAM_VADDR..0x5400_0000).contains(&address) {
            for a in [address, address + bytes as u32 - 1] { if let Some(phys) = self.cache.psram_phys(a) { bump_psram(&mut self.code_ver, phys); } }
            return;
        }
        if !Self::peripheral(address) && !Cache::is_mmio(address) { return; }
        if Apm::is_mmio(address) || Permissions::is_mmio(address) { self.invalidate_code(); return; }
        if Cache::affects_fetch(address) || address & !3 == crate::cache::CLOCK_CTRL {
            self.code_ver[FLASH_CODE] = self.code_ver[FLASH_CODE].wrapping_add(1);
            self.invalidate_psram_code();
        } else if flash_generation != self.mspi.flash_generation || flash_fetch != self.mspi.flash_accessible() {
            self.code_ver[FLASH_CODE] = self.code_ver[FLASH_CODE].wrapping_add(1);
        }
        // An MSPI2 command may move PSRAM contents.
        if address & !3 == crate::psram_controller::BASE || address & !3 == crate::psram_controller::BASE + 0x1000 { self.invalidate_psram_code(); }
        self.check_psram_fetch();
    }
    fn write_unhooked(&mut self, address: u32, value: u32, bytes: usize) -> Result<(), Fault> {
        let had = self.first_fault.is_some();
        match self.write_modelled(address, value, bytes) {
            Err(Fault::Prohibited) if self.refusal_only(address, bytes, true) => {
                if !had { self.first_fault = None; }
                let e = self.refused.entry(address & !3).or_insert((0, 0)); e.0 += 1; e.1 = value;
                Ok(())
            }
            Err(Fault::Unmapped) if Self::peripheral(address) => {
                if !had { self.first_fault = None; }
                let word = self.unmodelled.entry(address & !3).or_insert(0);
                if bytes == 4 { *word = value; } else {
                    let shift = (address & 3) * 8; let mask = ((1u32 << (bytes * 8)) - 1) << shift;
                    *word = (*word & !mask) | ((value << shift) & mask);
                }
                Ok(())
            }
            r => r,
        }
    }
    /// A CPU load from the flash or PSRAM window of the cache.
    fn cache_window_read(&mut self, address: u32, bytes: usize) -> Result<u32, Fault> {
        if address >= crate::cache::PSRAM_VADDR && (!self.clocks.psram_on() || !self.power.policy.psram_enabled() || self.mspi_pads.check_transfer(self.psram_controller.mode().is_some()).is_err() || self.psram_controller.memory_ready(false).is_err()) { return self.fault(address, bytes, false, false, Fault::Prohibited); }
        if address < crate::cache::PSRAM_VADDR && !self.mspi.flash_accessible() { return self.fault(address, bytes, false, false, Fault::Prohibited); }
        let mut value = [0; 4];
        for (i, byte) in value.iter_mut().take(bytes).enumerate() {
            match address.checked_add(i as u32).ok_or(Fault::Unmapped).and_then(|a| self.cache.read_byte_core(a, false, self.hart)) {
                Ok(v) => *byte = v, Err(e) => { self.psram_address_error(address, bytes, false, e); return self.fault(address, bytes, false, false, e); },
            }
        }
        Ok(u32::from_le_bytes(value))
    }
    /// A CPU store to the cache windows (the flash window refuses it).
    fn cache_window_write(&mut self, address: u32, value: u32, bytes: usize) -> Result<(), Fault> {
        if address >= crate::cache::PSRAM_VADDR && (!self.clocks.psram_on() || !self.power.policy.psram_enabled() || self.mspi_pads.check_transfer(self.psram_controller.mode().is_some()).is_err() || self.psram_controller.memory_ready(true).is_err()) { return self.fault(address, bytes, true, false, Fault::Prohibited); }
        match self.cache.write(address, value, bytes) { Ok(()) => Ok(()), Err(e) => { self.psram_address_error(address, bytes, true, e); self.fault(address, bytes, true, false, e) } }
    }
    fn read_modelled(&mut self, address: u32, bytes: usize) -> Result<u32, Fault> {
        if let Err(e) = self.apm.check(address, bytes, 2) { return self.fault(address, bytes, false, false, e); }
        if let Err(e) = self.permissions.check(address, false) { return self.fault(address, bytes, false, false, e); }
        if let Some(g) = crate::ledc::group(address) {
            let word = self.ledc.groups[g].read(address & 0xffc);
            return Ok(if bytes == 4 { word } else { (word >> ((address & 3) * 8)) & ((1u32 << (bytes * 8)) - 1) });
        }
        if let Some(off) = offset(address, crate::analog_sensors::ADC_BASE, bytes, 0x400) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(self.adc.read(off as u32));
        }
        if let Some(off) = offset(address, crate::analog_sensors::DAC_BASE, bytes, 0x400) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(self.dac.read(off as u32));
        }
        if let Some(off) = offset(address, crate::analog_sensors::TOUCH_AON_BASE, bytes, 0x100) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(self.touch.read_aon(off as u32));
        }
        if let Some(off) = offset(address, crate::analog_sensors::TOUCH_SENS_BASE, bytes, 0x200) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(self.touch.read_sens(off as u32));
        }
        if let Some(off) = offset(address, crate::analog_sensors::TSENS_BASE, bytes, 0x100) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(self.tsens.read(off as u32));
        }
        if let Some(n) = crate::counters::PCNT.iter().position(|&b| (b..b + 0x100).contains(&address)) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(self.pcnt[n].read(address - crate::counters::PCNT[n]));
        }
        if let Some(n) = crate::counters::MCPWM.iter().position(|&b| (b..b + 0x1000).contains(&address)) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(self.mcpwm[n].read(address - crate::counters::MCPWM[n]));
        }
        if let Some(off) = offset(address, crate::counters::RMT, bytes, 0x1000) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(if off == 0xcc { crate::counters::RMT_DATE } else { self.rmt.read(off as u32) });
        }
        if (USB_OTG..USB_OTG + 0x4_0000).contains(&address) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(esp_periph::Device::read(&mut self.usb_otg, address - USB_OTG));
        }
        if let Some(off) = offset(address, GPSPI2, bytes, 0x100) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(self.spi2.read(off as u32));
        }
        if let Some(off) = offset(address, GPSPI3, bytes, 0x100) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(self.spi3.read(off as u32));
        }
        if let Some(off) = offset(address, AXI_DMA, bytes, 0x1000) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(esp_periph::Device::read(&mut self.axi_dma, off as u32));
        }
        if let Some(off) = offset(address, DMA2D, bytes, 0x1000) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(esp_periph::Device::read(&mut self.dma2d, off as u32));
        }
        if let Some(off) = offset(address, AHB_DMA, bytes, 0x1000) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(esp_periph::Device::read(&mut self.ahb_dma, off as u32));
        }
        if let Some(off) = offset(address, LP_DMA, bytes, 0x1000) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(esp_periph::Device::read(&mut self.lp_dma, off as u32));
        }
        if address & !3 == SDMMC_CLOCK {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(self.sdmmc.clock_read());
        }
        if let Some(off) = offset(address, SDMMC, bytes, 0x1000) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            if !self.sdmmc.clock_on() { return self.fault(address, bytes, false, false, Fault::Prohibited); }
            return Ok(esp_periph::Device::read(&mut self.sdmmc, off as u32));
        }
        if address & !3 == EMAC_CLOCK {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(self.emac.clock_read());
        }
        if let Some(off) = offset(address, GMAC, bytes, 0x2000) {
            // Naturally-aligned sub-word loads are lane extracts of the containing
            // word, not misaligned traps: IDF v6.1 `emac_ll_get_addr`
            // (esp_hal_emac/esp32s31 emac_ll.h:399-407) reads the plain
            // `emacaddr0low` word (emac_mac_struct.h:223) four times and GCC
            // narrows the byte extracts to LHU at GMAC+0x46 / LBU at +0x47 (S31
            // Ethernet fixture, MEPC 0x4000f652). RISC-V guarantees naturally
            // aligned loads never raise address-misaligned; the P4/C6 buses do
            // the same lane extraction (`periph_read`). Truly misaligned
            // accesses (address not a multiple of the access size) still trap.
            if !off.is_multiple_of(bytes) { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            if !self.emac.clock_on() { return self.fault(address, bytes, false, false, Fault::Prohibited); }
            return Ok(crate::wifi::read_sized(&mut self.emac, off as u32, bytes));
        }
        for (n, base) in I2S.into_iter().enumerate() {
            if let Some(off) = offset(address, base, bytes, 0x100) {
                if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
                return Ok(self.i2s[n].read(off as u32));
            }
        }
        if let Some(off) = offset(address, PPA, bytes, 0x1000) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(esp_periph::Device::read(&mut self.ppa, off as u32));
        }
        for (n, base) in [I2C0, I2C1].into_iter().enumerate() {
            if let Some(off) = offset(address, base, bytes, 0x100) {
                if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
                return Ok(self.i2c[n].read(off as u32));
            }
        }
        if address & !3 == crate::rtc_timer::RESET || address & !0xfff == crate::rtc_timer::BASE {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            if address == crate::rtc_timer::RESET { return Ok(self.rtc_timer.reset_read()); }
            return match self.rtc_timer.read(address & 0xfff) { Ok(v) => Ok(v), Err(e) => self.fault(address, bytes, false, false, e) };
        }
        if address & !3 == SYSTIMER_CLOCK {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(self.periph.systimer.clock_read());
        }
        if let Some(id) = [TWAI0_CLOCK, TWAI1_CLOCK].iter().position(|&c| address & !3 == c) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(self.periph.twai[id].clock_read());
        }
        if matches!(address >> 12, 0x20394 | 0x20395) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            let id = if address >> 12 == 0x20394 { 0 } else { 1 };
            if !self.periph.twai[id].clock_on() { return self.fault(address, bytes, false, false, Fault::Prohibited); }
            return Ok(self.periph.read32(address));
        }
        if address & !3 == PARLIO_TX_CLOCK {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(self.periph.parlio.clock_read());
        }
        if address >> 12 == 0x2038e {
            // Served with the TX clock gated (see the write side): ST.TX_READY
            // is polled clock-off by the driver (parlio_tx.c:539).
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(self.periph.read32(address));
        }
        if address & !3 == ETM_CLOCK {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(self.periph.etm.clock_read());
        }
        if address >> 12 == 0x20393 {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            if !self.periph.etm.clock_on() { return self.fault(address, bytes, false, false, Fault::Prohibited); }
            return Ok(self.periph.read32(address));
        }
        if address & !3 == LCDCAM_CLOCK {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(self.periph.lcdcam.clock_read());
        }
        if address & !3 == LCDCAM_CAM_CLOCK {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(self.periph.lcdcam.cam_clock_read());
        }
        if address >> 12 == 0x20396 {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            if !self.periph.lcdcam.clock_on() { return self.fault(address, bytes, false, false, Fault::Prohibited); }
            return Ok(self.periph.read32(address));
        }
        if address >> 12 == 0x20399 {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            if !self.periph.systimer.clock_on() { return self.fault(address, bytes, false, false, Fault::Prohibited); }
            return Ok(self.periph.read32(address));
        }
        if crate::rtc_calibration::Calibration::is_mmio(address) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return match self.rtc_calibration.read(address, self.periph.timg[0].wdt.clock_read()) { Ok(v) => Ok(v), Err(e) => self.fault(address, bytes, false, false, e) };
        }
        if let Some(id) = [TIMG0_CLOCK, TIMG1_CLOCK].iter().position(|&c| address & !3 == c) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(self.periph.timg[id].wdt.clock_read());
        }
        if matches!(address >> 12, 0x20580 | 0x20581) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            let id = if address >> 12 == 0x20580 { 0 } else { 1 };
            // Preserve MWDT gate Faults for the WDT half (with the shared INT_*_TIMERS); timer regs go through DeviceSet.
            if (address & 0xfff) >= 0x48 {
                return match self.periph.timg[id].read_wdt_half(address & 0xfff) { Ok(v) => Ok(v), Err(e) => self.fault(address, bytes, false, false, e) };
            }
            return Ok(self.periph.read32(address));
        }
        if CoreControl::is_mmio(address) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return match self.cores.read(address) { Ok(v) => Ok(v), Err(e) => self.fault(address, bytes, false, false, e) };
        }
        if ResetControl::is_mmio(address) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return match self.reset.read(address) { Ok(v) => Ok(v), Err(e) => self.fault(address, bytes, false, false, e) };
        }
        if Apm::is_mmio(address) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return match self.apm.read(address) { Ok(v) => Ok(v), Err(e) => self.fault(address, bytes, false, false, e) };
        }
        if Permissions::is_mmio(address) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return match self.permissions.read(address) { Ok(v) => Ok(v), Err(e) => self.fault(address, bytes, false, false, e) };
        }
        if let Some(data) = self.memory(address, bytes) {
            let mut value = [0; 4]; value[..bytes].copy_from_slice(data); return Ok(u32::from_le_bytes(value));
        }
        if address & !3 == crate::mspi::CLOCK {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(self.mspi.clock_read());
        }
        if address & !3 == crate::key_manager::CLOCK {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(self.key_manager.clock_read());
        }
        if let Some(off) = offset(address, crate::key_manager::BASE, bytes, 0x1000) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            let init = self.periph.efuse.km_init_key();
            self.key_manager.set_efuse_init_key(init);
            return match self.key_manager.read(off as u32) { Ok(v) => Ok(v), Err(e) => self.fault(address, bytes, false, false, e) };
        }
        if address & !3 == crate::sha::CLOCK {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(self.sha.clock_read());
        }
        if let Some(off) = offset(address, crate::sha::BASE, bytes, 0x300) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            if self.crypto_clock_hz().is_none() { return self.fault(address, bytes, false, false, Fault::Prohibited); }
            return match self.sha.read(off as u32) { Ok(v) => Ok(v), Err(e) => self.fault(address, bytes, false, false, e) };
        }
        // AES shares the crypto clock with SHA (block mode, and DMA mode through the AXI-GDMA).
        // Its per-engine aes_clk_en / aes_rst_en (HP_SYS_CLKRST) are not modelled, as for SHA.
        if let Some(off) = offset(address, AES_BASE, bytes, 0x100) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            if self.crypto_clock_hz().is_none() { return self.fault(address, bytes, false, false, Fault::Prohibited); }
            return Ok(self.periph.aes.read(off as u32));
        }
        if address & !3 == crate::cache::CLOCK_CTRL {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(self.cache.clock_read());
        }
        if address & !3 == crate::bus_monitor::CLOCK {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(self.bus_monitor.clock_read());
        }
        if let Some(off) = offset(address, crate::bus_monitor::BASE, bytes, 0x400) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return match self.bus_monitor.read(off as u32) { Ok(v) => Ok(v), Err(e) => self.fault(address, bytes, false, false, e) };
        }
        if let Some(off) = offset(address, LP_STORE0, bytes, 64) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(self.lp_store[off / 4]);
        }
        if address & !3 == USB_CLOCK {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(self.periph.usb.clock_read());
        }
        if address >> 12 == 0x20391 {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            if !self.periph.usb.clock_on() { return self.fault(address, bytes, false, false, Fault::Prohibited); }
            return Ok(self.periph.read32(address));
        }
        if address >> 12 == 0x20715 {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return match self.periph.efuse.read(address & 0xfff) { Ok(v) => Ok(v), Err(e) => self.fault(address, bytes, false, false, e) };
        }
        if matches!(address & !3, crate::clocks::UART0_CTRL | crate::clocks::UART0_MEM) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(self.clocks.uart_read(address));
        }
        if Power::is_mmio(address) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return match self.power.read(address) { Ok(v) => Ok(v), Err(e) => self.fault(address, bytes, false, false, e) };
        }
        if (crate::wifi::BB_BASE..crate::wifi::BB_END).contains(&address) {
            return Ok(crate::wifi::read_sized(&mut self.modem_bb, address - crate::wifi::BB_BASE, bytes));
        }
        if (crate::wifi::MAC_BASE..crate::wifi::MAC_END).contains(&address) {
            return Ok(crate::wifi::read_sized(&mut self.wifi_mac, address - crate::wifi::MAC_BASE, bytes));
        }
        if (crate::radio::RADIO_BASE..crate::radio::RADIO_END).contains(&address) {
            return Ok(crate::wifi::read_sized(&mut self.radio, address - crate::radio::RADIO_BASE, bytes));
        }
        if Analog::is_mmio(address) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return match self.analog.read(address, self.clocks.modem_on()) { Ok(v) => Ok(v), Err(e) => self.fault(address, bytes, false, false, e) };
        }
        if Clocks::is_lp_mmio(address) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return match self.clocks.lp_read(address) { Ok(v) => Ok(v), Err(e) => self.fault(address, bytes, false, false, e) };
        }
        if Clocks::is_mmio(address) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return match self.clocks.read(address - crate::clocks::BASE) { Ok(v) => Ok(v), Err(e) => self.fault(address, bytes, false, false, e) };
        }
        if StartupClocks::is_mmio(address) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return match self.startup_clocks.read(address) { Ok(v)=>Ok(v),Err(e)=>self.fault(address,bytes,false,false,e) };
        }
        if MspiPads::is_mmio(address) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return match self.mspi_pads.read(address) { Ok(v) => Ok(v), Err(e) => self.fault(address, bytes, false, false, e) };
        }
        if Pads::is_mmio(address) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return match self.pads.read(address) { Ok(v) => Ok(v), Err(e) => self.fault(address, bytes, false, false, e) };
        }
        if Cache::is_memory(address) { return self.cache_window_read(address, bytes); }
        if Cache::is_mmio(address) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return match self.cache.read_register(address) { Ok(v) => Ok(v), Err(e) => self.fault(address, bytes, false, false, e) };
        }
        if let Some(off) = offset(address, crate::mspi::BASE, bytes, 0x1400) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            // XTS-AES manual encryption carved out of FLASH_SPI0 (port 0) at
            // +0x300..0x35f (`spi_mem_c_reg.h:6194,6207`), ahead of the MSPI
            // model, behind the same FLASH_CTRL0 clock gate (`Mspi::bus_on`:
            // clock & 5 == 1) and synced from eFuse on each access.
            if off < 0x1000 && (0x300..=0x35f).contains(&(off as u32)) {
                if self.mspi.clock_read() & 5 != 1 { return self.fault(address, bytes, false, false, Fault::Prohibited); }
                let (km_key, km_owns) = (self.key_manager.flash_key_km(), self.key_manager.km_owns_flash_key());
                self.periph.sync_flash_enc_km(km_key, km_owns);
                return Ok(esp_periph::Device::read(&mut self.periph.flash_enc, off as u32));
            }
            return match self.mspi.read(off / 0x1000, (off & 0xfff) as u32) { Ok(v) => Ok(v), Err(e) => self.fault(address, bytes, false, false, e) };
        }
        if let Some(off) = offset(address, crate::psram_controller::BASE, bytes, 0x1400) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            if !self.clocks.psram_bus_on() { return self.fault(address, bytes, false, false, Fault::Prohibited); }
            return match self.psram_controller.read(off / 0x1000, (off & 0xfff) as u32) { Ok(v) => Ok(v), Err(e) => self.fault(address, bytes, false, false, e) };
        }
        if let Some(off) = offset(address, RTC_WDT_BASE, bytes, 0x400) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            if let Some(value) = self.rtc_wdt.read(off as u32) { return Ok(value); }
            return self.fault(address, bytes, false, false, Fault::Unmapped);
        }
        if address & !3 == RNG_CTRL {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(self.trng.ctrl_read());
        }
        if let Some(off) = offset(address, TRNG_BASE, bytes, 0x100) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            if let Some(value) = self.trng.read(off as u32) { return Ok(value); }
            return self.fault(address, bytes, false, false, Fault::Unmapped);
        }
        if matches!(address & !3, RESET_CAUSE0 | RESET_CAUSE1) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            return Ok(self.interrupts.reset_read(((address - RESET_CAUSE0) / 4) as usize));
        }
        if let Some(off) = offset(address, MATRIX_BASE, bytes, 0x1000) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            if let Some(value) = self.interrupts.matrix_read(off >> 11, (off & 0x7ff) as u32, self.peripheral_irqs()) { return Ok(value); }
            return self.fault(address, bytes, false, false, Fault::Unmapped);
        }
        if let Some((core, off)) = crate::clint::Clint::decode(address, bytes, self.hart) {
            if !address.is_multiple_of(bytes as u32) { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            let Some(word) = self.clint.read(core, off & !3) else { return self.fault(address, bytes, false, false, Fault::Unmapped); };
            return Ok((word >> ((off & 3) * 8)) & ((1u64 << (bytes * 8)) - 1) as u32);
        }
        if let Some((core, off)) = self.clic_offset(address, bytes) {
            if !self.cores.clic_on(core) { return self.fault(address, bytes, false, false, Fault::Prohibited); }
            if !address.is_multiple_of(bytes as u32) { return self.fault(address, bytes, false, false, Fault::Misaligned); }
            if !Self::clic_register(off) { return self.fault(address, bytes, false, false, Fault::Unmapped); }
            let word = self.interrupts.clic[core].read(off & !3);
            return Ok((word >> ((off & 3) * 8)) & ((1u64 << (bytes * 8)) - 1) as u32);
        }
        if let Some(o) = offset(address, UART0_BASE, bytes, UART_SIZE) {
            if bytes == 4 && o.is_multiple_of(4) {
                if !self.clocks.uart_bus_on() || o == 0 && !self.clocks.uart_core_on() { return self.fault(address, bytes, false, false, Fault::Prohibited); }
                return Ok(self.periph.uart0.read(o as u32));
            }
            return self.fault(address, bytes, false, false, Fault::Misaligned);
        }
        self.fault(address, bytes, false, false, Fault::Unmapped)
    }
    fn write_modelled(&mut self, address: u32, value: u32, bytes: usize) -> Result<(), Fault> {
        if let Err(e) = self.apm.check(address, bytes, 1) { return self.fault(address, bytes, true, false, e); }
        if let Err(e) = self.permissions.check(address, true) { return self.fault(address, bytes, true, false, e); }
        if let Some(g) = crate::ledc::group(address) {
            // A narrower store merges into the register's stored word (`Group::write` sees the word).
            let value = if bytes == 4 { value } else {
                let (shift, mask) = ((address & 3) * 8, (1u32 << (bytes * 8)) - 1);
                (self.ledc.groups[g].read(address & 0xffc) & !(mask << shift)) | ((value & mask) << shift)
            };
            self.ledc.groups[g].write(address & 0xffc, value);
            return Ok(());
        }
        if let Some(off) = offset(address, crate::analog_sensors::ADC_BASE, bytes, 0x400) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            self.adc.write(off as u32, value);
            // A START pass queues its conversions synchronously (TIMER_EN steps queue on
            // the tick): drain into a running LP-GDMA trigger-0 channel in the same write.
            if self.adc.digi_fifo_len() != 0 { self.adc_dma_step(); }
            return Ok(());
        }
        if let Some(off) = offset(address, crate::analog_sensors::DAC_BASE, bytes, 0x400) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            self.dac.write(off as u32, value);
            // The SARADC samples the DAC loopback wire from the same latch
            // state (`DacS31::adc_feed_volts`); sync it on every DAC write so
            // oneshot (ADC write), ETM-sample and paced conversions agree.
            let feed = self.dac.adc_feed_volts();
            self.adc.set_dac_feed(feed);
            // A PDMA_CFG/TIMER write can be the driver's timer-enable step
            // after gdma_start (dac_dma.c:180-188): fill the FIFO now.
            self.dac_dma_step();
            return Ok(());
        }
        if let Some(off) = offset(address, crate::analog_sensors::TOUCH_AON_BASE, bytes, 0x100) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            self.touch.write_aon(off as u32, value);
            return Ok(());
        }
        if let Some(off) = offset(address, crate::analog_sensors::TOUCH_SENS_BASE, bytes, 0x200) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            self.touch.write_sens(off as u32, value);
            return Ok(());
        }
        if let Some(off) = offset(address, crate::analog_sensors::TSENS_BASE, bytes, 0x100) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            self.tsens.write(off as u32, value);
            return Ok(());
        }
        if let Some(n) = crate::counters::PCNT.iter().position(|&b| (b..b + 0x100).contains(&address)) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            self.pcnt[n].write(address - crate::counters::PCNT[n], value);
            return Ok(());
        }
        if let Some(n) = crate::counters::MCPWM.iter().position(|&b| (b..b + 0x1000).contains(&address)) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            self.mcpwm[n].write(address - crate::counters::MCPWM[n], value);
            return Ok(());
        }
        if let Some(off) = offset(address, crate::counters::RMT, bytes, 0x1000) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            self.rmt.write(off as u32, value);
            return Ok(());
        }
        if (USB_OTG..USB_OTG + 0x4_0000).contains(&address) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            esp_periph::Device::write(&mut self.usb_otg, address - USB_OTG, value);
            if self.usb_otg.pending() { self.run_usb_otg(); }
            return Ok(());
        }
        if let Some(off) = offset(address, GPSPI2, bytes, 0x100) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            self.spi2.write(off as u32, value);
            return Ok(());
        }
        if let Some(off) = offset(address, GPSPI3, bytes, 0x100) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            self.spi3.write(off as u32, value);
            return Ok(());
        }
        if let Some(off) = offset(address, AXI_DMA, bytes, 0x1000) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            esp_periph::Device::write(&mut self.axi_dma, off as u32, value);
            if self.periph.aes.dma_pending { self.aes_dma_step(); }
            if self.sha.dma_pending() { self.sha_dma_step(); }
            self.stage_parlio_dma();
            return Ok(());
        }
        if let Some(off) = offset(address, DMA2D, bytes, 0x1000) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            esp_periph::Device::write(&mut self.dma2d, off as u32, value);
            self.run_dma2d();
            return Ok(());
        }
        if let Some(off) = offset(address, AHB_DMA, bytes, 0x1000) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            esp_periph::Device::write(&mut self.ahb_dma, off as u32, value);
            return Ok(());
        }
        if let Some(off) = offset(address, LP_DMA, bytes, 0x1000) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            esp_periph::Device::write(&mut self.lp_dma, off as u32, value);
            // Arming the ADC's IN channel can be the last step before queued DIGI words move.
            if self.adc.digi_fifo_len() != 0 { self.adc_dma_step(); }
            // Arming the DAC's OUT channel (gdma_start) fills its FIFO first.
            self.dac_dma_step();
            return Ok(());
        }
        if address & !3 == SDMMC_CLOCK {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            return match self.sdmmc.clock_write(value) { Ok(()) => Ok(()), Err(e) => self.fault(address, bytes, true, false, e) };
        }
        if let Some(off) = offset(address, SDMMC, bytes, 0x1000) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            if !self.sdmmc.clock_on() { return self.fault(address, bytes, true, false, Fault::Prohibited); }
            esp_periph::Device::write(&mut self.sdmmc, off as u32, value);
            if self.sdmmc.host.pending() { self.run_sdmmc(); }
            return Ok(());
        }
        if address & !3 == EMAC_CLOCK {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            return match self.emac.clock_write(value) { Ok(()) => Ok(()), Err(e) => self.fault(address, bytes, true, false, e) };
        }
        if let Some(off) = offset(address, GMAC, bytes, 0x2000) {
            // Sub-word stores merge into the containing word (the read branch's
            // lane rule, as `wifi::write_sized`); misaligned stores still trap.
            if !off.is_multiple_of(bytes) { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            if !self.emac.clock_on() { return self.fault(address, bytes, true, false, Fault::Prohibited); }
            crate::wifi::write_sized(&mut self.emac, off as u32, value, bytes);
            return Ok(());
        }
        for (n, base) in I2S.into_iter().enumerate() {
            if let Some(off) = offset(address, base, bytes, 0x100) {
                if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
                self.i2s[n].write(off as u32, value);
                return Ok(());
            }
        }
        if let Some(off) = offset(address, PPA, bytes, 0x1000) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            esp_periph::Device::write(&mut self.ppa, off as u32, value);
            self.run_dma2d();
            return Ok(());
        }
        for (n, base) in [I2C0, I2C1].into_iter().enumerate() {
            if let Some(off) = offset(address, base, bytes, 0x100) {
                if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
                self.i2c[n].write(off as u32, value);
                return Ok(());
            }
        }
        if address & !3 == crate::rtc_timer::RESET || address & !0xfff == crate::rtc_timer::BASE {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            if address == crate::rtc_timer::RESET { self.rtc_timer.reset_write(value); return Ok(()); }
            return match self.rtc_timer.write(address & 0xfff, value) { Ok(()) => Ok(()), Err(e) => self.fault(address, bytes, true, false, e) };
        }
        if address & !3 == SYSTIMER_CLOCK {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            return match self.periph.systimer.clock_write(value) { Ok(()) => Ok(()), Err(e) => self.fault(address, bytes, true, false, e) };
        }
        if let Some(id) = [TWAI0_CLOCK, TWAI1_CLOCK].iter().position(|&c| address & !3 == c) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            self.periph.twai[id].clock_write(value); return Ok(());
        }
        if matches!(address >> 12, 0x20394 | 0x20395) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            let id = if address >> 12 == 0x20394 { 0 } else { 1 };
            if !self.periph.twai[id].clock_on() { return self.fault(address, bytes, true, false, Fault::Prohibited); }
            self.periph.write32(address, value); return Ok(());
        }
        if address & !3 == PARLIO_TX_CLOCK {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            let rc_fast = self.clocks.rc_fast_hz() as u32;
            self.periph.parlio.set_clock_word(value, rc_fast);
            // The driver's clock re-enable after TX_START is the completion
            // boundary for a DMA-staged frame (C6 PCR-boundary `complete`).
            self.periph.parlio.tx().complete();
            return Ok(());
        }
        if address >> 12 == 0x2038e {
            // Config/status accesses are served with the TX clock gated: the
            // driver resets the FIFO, sets EOF conditions and polls ST with
            // CLK_EN clear (parlio_tx.c:504-557).
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            self.periph.write32(address, value); return Ok(());
        }
        if address & !3 == ETM_CLOCK {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            if self.periph.etm.clock_write(value) { self.etm_drain_counters(); }
            return Ok(());
        }
        if address >> 12 == 0x20393 {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            if !self.periph.etm.clock_on() { return self.fault(address, bytes, true, false, Fault::Prohibited); }
            self.periph.write32(address, value);
            // Channel-enable writes must not fire events that predate the enable (C6 drains the same way).
            if (address & 0xfff) < 0x18 { self.etm_drain_counters(); }
            return Ok(());
        }
        if address & !3 == LCDCAM_CLOCK {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            self.periph.lcdcam.clock_write(value); return Ok(());
        }
        if address & !3 == LCDCAM_CAM_CLOCK {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            self.periph.lcdcam.cam_clock_write(value); return Ok(());
        }
        if address >> 12 == 0x20396 {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            if !self.periph.lcdcam.clock_on() { return self.fault(address, bytes, true, false, Fault::Prohibited); }
            self.periph.write32(address, value); return Ok(());
        }
        if address >> 12 == 0x20399 {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            if !self.periph.systimer.clock_on() { return self.fault(address, bytes, true, false, Fault::Prohibited); }
            self.periph.write32(address, value); return Ok(());
        }
        if crate::rtc_calibration::Calibration::is_mmio(address) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            return match self.rtc_calibration.write(address, value, self.periph.timg[0].wdt.clock_read()) { Ok(()) => Ok(()), Err(e) => self.fault(address, bytes, true, false, e) };
        }
        if let Some(id) = [TIMG0_CLOCK, TIMG1_CLOCK].iter().position(|&c| address & !3 == c) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            return match self.periph.timg[id].clock_write(value) { Ok(()) => { if id == 0 && value & 2 != 0 { self.rtc_calibration.reset(); } Ok(()) }, Err(e) => self.fault(address, bytes, true, false, e) };
        }
        if matches!(address >> 12, 0x20580 | 0x20581) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            let id = if address >> 12 == 0x20580 { 0 } else { 1 };
            if (address & 0xfff) >= 0x48 {
                return match self.periph.timg[id].write_wdt_half(address & 0xfff, value) { Ok(()) => Ok(()), Err(e) => self.fault(address, bytes, true, false, e) };
            }
            self.periph.write32(address, value); return Ok(());
        }
        if CoreControl::is_mmio(address) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            return match self.cores.write(address, value) { Ok(v) => Ok(v), Err(e) => self.fault(address, bytes, true, false, e) };
        }
        if ResetControl::is_mmio(address) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            return match self.reset.write(address, value) { Ok(()) => Ok(()), Err(e) => self.fault(address, bytes, true, false, e) };
        }
        if Apm::is_mmio(address) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            return match self.apm.write(address, value) { Ok(()) => Ok(()), Err(e) => self.fault(address, bytes, true, false, e) };
        }
        if Permissions::is_mmio(address) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            return match self.permissions.write(address, value) { Ok(()) => Ok(()), Err(e) => self.fault(address, bytes, true, false, e) };
        }
        if let Some(dest) = self.memory_mut(address, bytes, false) { dest.copy_from_slice(&value.to_le_bytes()[..bytes]); return Ok(()); }
        if address & !3 == crate::mspi::CLOCK {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            self.mspi.set_cpll_input(self.clocks.cpll_rate());
            return match self.mspi.clock_write(value) { Ok(()) => Ok(()), Err(e) => self.fault(address, bytes, true, false, e) };
        }
        if address & !3 == crate::key_manager::CLOCK {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            self.key_manager.clock_write(value); return Ok(());
        }
        if let Some(off) = offset(address, crate::key_manager::BASE, bytes, 0x1000) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            let init = self.periph.efuse.km_init_key();
            self.key_manager.set_efuse_init_key(init);
            return match self.key_manager.write(off as u32, value) { Ok(()) => Ok(()), Err(e) => self.fault(address, bytes, true, false, e) };
        }
        if address & !3 == crate::sha::CLOCK {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            return match self.sha.clock_write(value) { Ok(()) => Ok(()), Err(e) => self.fault(address, bytes, true, false, e) };
        }
        if let Some(off) = offset(address, crate::sha::BASE, bytes, 0x300) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            if self.crypto_clock_hz().is_none() { return self.fault(address, bytes, true, false, Fault::Prohibited); }
            let result = self.sha.write(off as u32, value);
            if self.sha.dma_pending() { self.sha_dma_step(); }
            return match result { Ok(()) => Ok(()), Err(e) => self.fault(address, bytes, true, false, e) };
        }
        if let Some(off) = offset(address, AES_BASE, bytes, 0x100) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            if self.crypto_clock_hz().is_none() { return self.fault(address, bytes, true, false, Fault::Prohibited); }
            self.periph.aes.write(off as u32, value);
            if self.periph.aes.dma_pending { self.aes_dma_step(); }
            return Ok(());
        }
        if address & !3 == crate::cache::CLOCK_CTRL {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            self.cache.clock_write(value); return Ok(());
        }
        if address & !3 == crate::bus_monitor::CLOCK {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            return match self.bus_monitor.clock_write(value) { Ok(()) => Ok(()), Err(e) => self.fault(address, bytes, true, false, e) };
        }
        if let Some(off) = offset(address, crate::bus_monitor::BASE, bytes, 0x400) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            return match self.bus_monitor.write(off as u32, value) { Ok(()) => Ok(()), Err(e) => self.fault(address, bytes, true, false, e) };
        }
        if let Some(off) = offset(address, LP_STORE0, bytes, 64) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            self.lp_store[off / 4] = value; return Ok(());
        }
        if address & !3 == USB_CLOCK {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            self.periph.usb.clock_write(value); return Ok(());
        }
        if address >> 12 == 0x20391 {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            if !self.periph.usb.clock_on() { return self.fault(address, bytes, true, false, Fault::Prohibited); }
            self.periph.write32(address, value); return Ok(());
        }
        if address >> 12 == 0x20715 {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            return match self.periph.efuse.write(address & 0xfff, value) {
                Ok(()) => { self.rtc_wdt.delay_sel = self.periph.efuse.wdt_delay_selector(); Ok(()) }
                Err(e) => self.fault(address, bytes, true, false, e),
            };
        }
        if matches!(address & !3, crate::clocks::UART0_CTRL | crate::clocks::UART0_MEM) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            if let Err(e) = self.clocks.uart_write(address, value) { return self.fault(address, bytes, true, false, e); }
            if address == crate::clocks::UART0_CTRL {
                if value & 8 != 0 {
                    // uart_ll_reset_register pulses APB_RST to reset the module. Captured
                    // bytes already transmitted belong to host evidence, not UART memory.
                    let output = std::mem::take(&mut self.periph.uart0.tx_out); self.periph.uart0 = Peripherals::new().uart0; self.periph.uart0.tx_out = output;
                } else if value & 4 != 0 { self.uart_core_reset(); }
            }
            return Ok(());
        }
        if Power::is_mmio(address) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            // IDF sequences PLL power around the CPU clock switch itself; a write that would stop
            // the running CPU clock is not refused here (silicon would stall; IDF never does it).
            return match self.power.write(address, value) {
                Ok(()) => { self.clocks.set_cpll_power(self.power.cpll_enabled()); self.clocks.mpll.set_power(self.power.mpll_enabled()); self.clocks.set_fosc_power(self.power.fosc_enabled()); self.mspi.set_bbpll_gate(self.power.bbpll_output_enabled()); Ok(()) }
                Err(e) => self.fault(address, bytes, true, false, e),
            };
        }
        if (crate::wifi::BB_BASE..crate::wifi::BB_END).contains(&address) {
            crate::wifi::write_sized(&mut self.modem_bb, address - crate::wifi::BB_BASE, value, bytes); return Ok(());
        }
        if (crate::wifi::MAC_BASE..crate::wifi::MAC_END).contains(&address) {
            crate::wifi::write_sized(&mut self.wifi_mac, address - crate::wifi::MAC_BASE, value, bytes); return Ok(());
        }
        if (crate::radio::RADIO_BASE..crate::radio::RADIO_END).contains(&address) {
            crate::wifi::write_sized(&mut self.radio, address - crate::radio::RADIO_BASE, value, bytes);
            // TX_START / ENHACK_GENERATE_DONE_NOTIFY: the radio's DMA reads the
            // frame now, at the instruction that asked for it (the C6 bus's
            // placement), and a started transmission is queued for the host.
            if self.radio.tx_request.is_some() { self.radio_tx_fetch(); }
            if self.radio.enhack_request.is_some() { self.radio_enhack_fetch(); }
            return Ok(());
        }
        if Analog::is_mmio(address) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            return match self.analog.write(address, value, self.clocks.modem_on()) { Ok(()) => Ok(()), Err(e) => self.fault(address, bytes, true, false, e) };
        }
        if Clocks::is_lp_mmio(address) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            return match self.clocks.lp_write(address, value) { Ok(()) => Ok(()), Err(e) => self.fault(address, bytes, true, false, e) };
        }
        if Clocks::is_mmio(address) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            return match self.clocks.write(address - crate::clocks::BASE, value) { Ok(()) => { if address == crate::clocks::BASE + 0x68 && value & 4 != 0 { self.psram_controller.reset(); } Ok(()) }, Err(e) => self.fault(address, bytes, true, false, e) };
        }
        if StartupClocks::is_mmio(address) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            if address == StartupClocks::GPSPI2_CTRL0 && value & 1 << 2 != 0 { let log = self.spi2.log; self.spi2 = esp_periph::GpSpi::new().diverting_dma_rx(); self.spi2.log = log; }   // RST_EN held: registers to reset
            return match self.startup_clocks.write(address,value) { Ok(())=>Ok(()),Err(e)=>self.fault(address,bytes,true,false,e) };
        }
        if MspiPads::is_mmio(address) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            return match self.mspi_pads.write(address, value) { Ok(()) => Ok(()), Err(e) => self.fault(address, bytes, true, false, e) };
        }
        if Pads::is_mmio(address) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            return match self.pads.write(address, value) { Ok(()) => Ok(()), Err(e) => self.fault(address, bytes, true, false, e) };
        }
        if Cache::is_memory(address) { return self.cache_window_write(address, value, bytes); }
        if Cache::is_mmio(address) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            return match self.cache.write_register(address, value) { Ok(()) => Ok(()), Err(e) => self.fault(address, bytes, true, false, e) };
        }
        if let Some(off) = offset(address, crate::mspi::BASE, bytes, 0x1400) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            // XTS-AES carve-out, as in `read_modelled` above.
            if off < 0x1000 && (0x300..=0x35f).contains(&(off as u32)) {
                if self.mspi.clock_read() & 5 != 1 { return self.fault(address, bytes, true, false, Fault::Prohibited); }
                let (km_key, km_owns) = (self.key_manager.flash_key_km(), self.key_manager.km_owns_flash_key());
                self.periph.sync_flash_enc_km(km_key, km_owns);
                esp_periph::Device::write(&mut self.periph.flash_enc, off as u32, value);
                return Ok(());
            }
            return match self.mspi.write(off / 0x1000, (off & 0xfff) as u32, value, self.cache.flash_bytes_mut()) { Ok(()) => Ok(()), Err(e) => self.fault(address, bytes, true, false, e) };
        }
        if let Some(off) = offset(address, crate::psram_controller::BASE, bytes, 0x1400) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            if !self.clocks.psram_bus_on() { return self.fault(address, bytes, true, false, Fault::Prohibited); }
            if off & 0xfff == 0 && value != 0 && (!self.clocks.psram_on() || !self.power.policy.psram_enabled() || self.mspi_pads.check_transfer(true).is_err()) { return self.fault(address, bytes, true, false, Fault::Prohibited); }
            return match self.psram_controller.write(off / 0x1000, (off & 0xfff) as u32, value, self.cache.psram_bytes_mut()) { Ok(v) => Ok(v), Err(e) => self.fault(address, bytes, true, false, e) };
        }
        if let Some(off) = offset(address, RTC_WDT_BASE, bytes, 0x400) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            if self.rtc_wdt.write(off as u32, value) { return Ok(()); }
            return self.fault(address, bytes, true, false, Fault::Unmapped);
        }
        if address & !3 == RNG_CTRL {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            self.trng.ctrl_write(value); return Ok(());
        }
        if let Some(off) = offset(address, TRNG_BASE, bytes, 0x100) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            if self.trng.write(off as u32, value) { return Ok(()); }
            return self.fault(address, bytes, true, false, Fault::Unmapped);
        }
        if matches!(address & !3, RESET_CAUSE0 | RESET_CAUSE1) {
            if bytes != 4 || address & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            self.interrupts.reset_write(((address - RESET_CAUSE0) / 4) as usize, value); return Ok(());
        }
        if let Some(off) = offset(address, MATRIX_BASE, bytes, 0x1000) {
            if bytes != 4 || off & 3 != 0 { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            if self.interrupts.matrix_write(off >> 11, (off & 0x7ff) as u32, value) { return Ok(()); }
            return self.fault(address, bytes, true, false, Fault::Unmapped);
        }
        if let Some((core, off)) = crate::clint::Clint::decode(address, bytes, self.hart) {
            if !address.is_multiple_of(bytes as u32) { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            let lane = off & 3;
            let mask = ((1u64 << (bytes * 8)) - 1) as u32;
            if !self.clint.write(core, off & !3, value << (lane * 8), mask << (lane * 8)) {
                return self.fault(address, bytes, true, false, Fault::Unmapped);
            }
            self.interrupts.msip = self.clint.msip();
            return Ok(());
        }
        if let Some((core, off)) = self.clic_offset(address, bytes) {
            if !self.cores.clic_on(core) { return self.fault(address, bytes, true, false, Fault::Prohibited); }
            if !address.is_multiple_of(bytes as u32) { return self.fault(address, bytes, true, false, Fault::Misaligned); }
            if !Self::clic_register(off) { return self.fault(address, bytes, true, false, Fault::Unmapped); }
            let lane = off & 3;
            self.interrupts.clic[core].write(off & !3, value << (lane * 8), ((1u32 << bytes) - 1) << lane); return Ok(());
        }
        if let Some(o) = offset(address, UART0_BASE, bytes, UART_SIZE) {
            if bytes == 4 && o.is_multiple_of(4) {
                if !self.clocks.uart_bus_on() || o == 0 && (!self.clocks.uart_core_on() || self.periph.uart0.read(0x88) & (1 << 24 | 1 << 26) != 1 << 24) { return self.fault(address, bytes, true, false, Fault::Prohibited); }
                if o == 0x88 && value & (1 << 27) != 0 { self.uart_core_reset(); }
                self.periph.uart0.write(o as u32, value); return Ok(());
            }
            return self.fault(address, bytes, true, false, Fault::Misaligned);
        }
        let reason = if offset(address, ROM_BASE, bytes, ROM_SIZE).is_some() { Fault::Prohibited } else { Fault::Unmapped };
        self.fault(address, bytes, true, false, reason)
    }
}
impl Bus for S31Bus {
    // A whole-address-space reservation set conservatively permits SC failure on
    // unrelated stores, but never misses an intervening write through a virtual alias.
    fn reserve(&mut self, address: u32) { self.reservations[self.hart] = Some(address); }
    fn reservation_held(&mut self, address: u32) -> bool { self.reservations[self.hart].take() == Some(address) }
    fn note_pc(&mut self, pc: u32) { self.pc = pc; }
    fn note_code_page(&mut self, _vidx: u32) {} // Every write that can change code moves its version (`note_code_write`).
    #[inline(always)]
    fn page_versions(&self) -> &[u32] { &self.code_ver }
    /// `CODE_PAGES`; `u32::MAX` (no version) outside SRAM, LP RAM, ROM, the flash window and
    /// mapped PSRAM. A PSRAM pc has its physical page's version under the current mapping; any
    /// change to the PSRAM MMU moves them all.
    #[inline(always)]
    fn code_page(&mut self, pc: u32) -> u32 {
        if (SRAM_BASE..SRAM_BASE + SRAM_SIZE as u32).contains(&pc) { (pc - SRAM_BASE) >> CODE_PAGE_SHIFT }
        else if (LP_BASE..LP_BASE + LP_SIZE as u32).contains(&pc) { SRAM_PAGES as u32 + ((pc - LP_BASE) >> CODE_PAGE_SHIFT) }
        else if (ROM_BASE..ROM_BASE + ROM_SIZE as u32).contains(&pc) { ROM_CODE as u32 }
        else if (crate::cache::FLASH_VADDR..crate::cache::PSRAM_VADDR).contains(&pc) { FLASH_CODE as u32 }
        else if let Some(phys) = self.cache.psram_phys(pc) { let i = PSRAM_CODE + (phys >> CODE_PAGE_SHIFT); if i < self.code_ver.len() { i as u32 } else { u32::MAX } }
        else { u32::MAX }
    }
    /// `fetch` without its fault records: the same APM gate, memories and cache paths.
    fn fetch_ahead(&mut self, pc: u32) -> Option<[u8; 4]> {
        let mut data = [0; 4];
        for i in 0..4 {
            if i == 2 && data[0] & 3 != 3 { break; }
            let address = pc.checked_add(i as u32)?;
            if !self.apm.allows(address, 0) { return None; }
            if (VHCI_SCRATCH_BASE..VHCI_SCRATCH_BASE + VHCI_SCRATCH_SIZE as u32).contains(&address) { return None; }
            if let Some(src) = self.memory(address, 1) { data[i] = src[0]; }
            else if Cache::is_memory(address) {
                if address >= crate::cache::PSRAM_VADDR { if !self.psram_fetch_ok() { return None; } }
                else if !self.mspi.flash_accessible() { return None; }
                data[i] = self.cache.fetch_byte_quietly(address, self.hart)?;
            } else { return None; }
        }
        Some(data)
    }
    fn read8(&mut self, a: u32) -> Result<u8, Fault> { self.read(a, 1).map(|v| v as u8) }
    fn read16(&mut self, a: u32) -> Result<u16, Fault> { self.read(a, 2).map(|v| v as u16) }
    fn read32(&mut self, a: u32) -> Result<u32, Fault> { self.read(a, 4) }
    fn write8(&mut self, a: u32, v: u8) -> Result<(), Fault> { self.write(a, v as u32, 1)?; self.reservations = [None; 2]; Ok(()) }
    fn write16(&mut self, a: u32, v: u16) -> Result<(), Fault> { self.write(a, v as u32, 2)?; self.reservations = [None; 2]; Ok(()) }
    fn write32(&mut self, a: u32, v: u32) -> Result<(), Fault> { self.write(a, v, 4)?; self.reservations = [None; 2]; Ok(()) }
    fn fetch(&mut self, pc: u32) -> Result<[u8; 4], Fault> {
        let mut data = [0; 4];
        for i in 0..4 {
            if i == 2 && data[0] & 3 != 3 { break; } // A compressed instruction needs only two bytes.
            let Some(address) = pc.checked_add(i as u32) else { return self.fault(pc, 4, false, true, Fault::Unmapped); };
            if let Err(e) = self.apm.check(address, 1, 0) { return self.fault(pc, 4, false, true, e); }
            if (VHCI_SCRATCH_BASE..VHCI_SCRATCH_BASE + VHCI_SCRATCH_SIZE as u32).contains(&address) { return self.fault(pc, 4, false, true, Fault::Unmapped); }
            if let Some(src) = self.memory(address, 1) { data[i] = src[0]; }
            else if Cache::is_memory(address) {
                if address >= crate::cache::PSRAM_VADDR && (!self.clocks.psram_on() || !self.power.policy.psram_enabled() || self.mspi_pads.check_transfer(self.psram_controller.mode().is_some()).is_err() || self.psram_controller.memory_ready(false).is_err()) { return self.fault(pc, 4, false, true, Fault::Prohibited); }
                if address < crate::cache::PSRAM_VADDR && !self.mspi.flash_accessible() { return self.fault(pc, 4, false, true, Fault::Prohibited); }
                match self.cache.read_byte_core(address, true, self.hart) {
                    Ok(v) => data[i] = v, Err(e) => { self.psram_address_error(address, 1, false, e); return self.fault(pc, 4, false, true, e); },
                }
            } else { return self.fault(pc, 4, false, true, Fault::Unmapped); }
        }
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    /// I2S0 TX through the AHB-GDMA (OUT ch1 on trigger 1) from a descriptor in SRAM: the frames
    /// due go to the audio sink, the channel ends with OUT_EOF/OUT_TOTAL_EOF on source 42, and the
    /// rate comes from the HP_SYS_CLKRST divider words.
    #[test]
    fn i2s0_transmits_through_the_ahb_gdma() {
        let mut b = S31Bus::new();
        let (desc, buf) = (SRAM_BASE + 0x1000, SRAM_BASE + 0x2000);
        for (k, s) in [0x1111u16, 0x2222, 0x3333, 0x4444].iter().enumerate() { b.write(buf + 2 * k as u32, u32::from(*s), 2).unwrap(); }
        b.write32(desc, (1 << 31) | (1 << 30) | (8 << 12) | 8).unwrap();   // owner DMA, SUC_EOF, 8 bytes
        b.write32(desc + 4, buf).unwrap(); b.write32(desc + 8, 0).unwrap();
        let out1 = AHB_DMA + 0x200 + 0x80;
        b.write32(AHB_DMA + 0x68, 0xf).unwrap();                            // OUT_INT_ENA_CH1
        b.write32(out1 + 0x38, 1).unwrap();                                 // OUT_PERI_SEL_CH1: I2S0CH0
        b.write32(out1 + 0x14, desc).unwrap(); b.write32(out1 + 0x10, 1 << 1).unwrap();   // OUT_LINK_ADDR, START
        b.write32(I2S_TX_CLOCK[0].0, 1 | (9 << 3)).unwrap();                // XTAL, DIV_N 9
        b.write32(I2S_TX_CLOCK[0].1, 3 | (4 << 9) | (15 << 18) | (1 << 27)).unwrap();
        b.write32(I2S[0] + 0x2c, (15 << 14) | (15 << 19)).unwrap();         // 16-bit, 32-bit frames
        b.write32(I2S[0] + 0x54, (1 << 16) | 3).unwrap();                   // two slots
        b.write32(I2S[0] + 0x24, (7 << 21) | (1 << 2)).unwrap();            // BCK /8, TX_START
        assert_eq!(b.i2s[0].sample_rate, 16000);
        assert!(b.i2s_tx(0, crate::periph::CPU_HZ));
        assert_eq!(b.i2s[0].pcm, [0x1111, 0x3333]);
        assert_eq!(b.read32(AHB_DMA + 0x60).unwrap() & 0b1010, 0b1010, "OUT_EOF, OUT_TOTAL_EOF");
        assert_eq!(b.read32(desc).unwrap() >> 31, 1, "no AUTO_WRBACK: the owner stays");
        let irq = b.peripheral_irqs();
        assert!(irq.ahb_dma & (1 << 1) != 0);
        assert!(irq.sources().contains(&(crate::interrupts::AHB_DMA_IN_SOURCE + 6, true)));
    }
    /// I2S0 RX into the AHB-GDMA (IN ch2 on trigger 1) as the Mosaico's duplex capture runs it:
    /// the RX a full-duplex slave on the TX clock, 16-bit mono at 16 kHz. Host input fills two
    /// 4-byte descriptors in SRAM (IN_DONE each, owner and length written back) and RX_EOF_NUM
    /// = 8 bytes ends the second with IN_SUC_EOF on IN source 36 + 2; with no IN channel the
    /// input waits.
    #[test]
    fn i2s0_receives_through_the_ahb_gdma() {
        let mut b = S31Bus::new();
        let (d0, d1, buf) = (SRAM_BASE + 0x1000, SRAM_BASE + 0x1010, SRAM_BASE + 0x2000);
        for (d, next, off) in [(d0, d1, 0), (d1, 0, 4)] {
            b.write32(d, (1 << 31) | 4).unwrap();                           // owner DMA, size 4
            b.write32(d + 4, buf + off).unwrap(); b.write32(d + 8, next).unwrap();
        }
        b.write32(I2S_TX_CLOCK[0].0, 1 | (9 << 3)).unwrap();
        b.write32(I2S_TX_CLOCK[0].1, 3 | (4 << 9) | (15 << 18) | (1 << 27)).unwrap();
        b.write32(I2S[0] + 0x2c, (15 << 14) | (15 << 19)).unwrap();
        b.write32(I2S[0] + 0x24, (1 << 30) | (7 << 21)).unwrap();           // TX: SIG_LOOPBACK, BCK /8 (not started)
        b.write32(I2S[0] + 0x28, (15 << 14) | (15 << 19)).unwrap();         // RX_CONF1: 16-bit, 32-bit frames
        b.write32(I2S[0] + 0x50, (1 << 16) | 1).unwrap();                   // RX_TDM_CTRL: left slot
        b.write32(I2S[0] + 0x64, 8).unwrap();                               // RX_EOF_NUM: 8 bytes
        b.write32(I2S[0] + 0x20, (7 << 21) | (1 << 6) | (1 << 3) | (1 << 2)).unwrap();   // slave, MONO, RX_START
        b.i2s[0].rx_input().push(&[[0x1111, 0], [0x2222, 0], [0x3333, 0], [0x4444, 0], [0x5555, 0]]);
        let frame = crate::periph::CPU_HZ / 16000;
        assert!(!b.i2s_rx(0, 4 * frame), "no IN channel: nothing taken");
        let in2 = AHB_DMA + 0x100 + 0x100 * 2;
        b.write32(AHB_DMA + 0x28, 0xf).unwrap();                            // IN_INT_ENA_CH2
        b.write32(in2 + 0x38, 1).unwrap();                                  // IN_PERI_SEL_CH2: I2S0CH0
        b.write32(in2 + 0x14, d0).unwrap(); b.write32(in2 + 0x10, 1 << 2).unwrap();   // IN_LINK_ADDR, START
        assert!(b.i2s_rx(0, 4 * frame));
        assert_eq!([b.read32(buf).unwrap(), b.read32(buf + 4).unwrap()], [0x2222_1111, 0x4444_3333]);
        assert_eq!(b.read32(d0).unwrap() >> 12 & 0xfff, 4, "length written back");
        assert_eq!(b.read32(d1).unwrap() >> 30, 1, "SUC_EOF, owner back to the CPU");
        assert_eq!(b.read32(AHB_DMA + 0x20).unwrap() & 3, 3, "IN_DONE, IN_SUC_EOF");
        assert_eq!(b.i2s[0].bytes_in, 8);
        let irq = b.peripheral_irqs();
        assert!(irq.sources().contains(&(crate::interrupts::AHB_DMA_IN_SOURCE + 2, true)));
    }
    #[test]
    fn aes_block_mode_on_the_crypto_clock() {
        // FIPS-197 appendix C.1: AES-128 key 000102..0f, plaintext 00112233..ff.
        use emu_core::Bus;
        let mut b = super::S31Bus::new();
        b.write32(crate::sha::CLOCK, 0x45).unwrap(); assert_eq!(b.crypto_clock_hz(), Some(40_000_000));
        let words = |bytes: [u8; 16]| -> [u32; 4] { core::array::from_fn(|i| u32::from_le_bytes(bytes[4 * i..4 * i + 4].try_into().unwrap())) };
        let key = words(core::array::from_fn(|i| i as u8));
        let plain = words(core::array::from_fn(|i| (i as u8) * 0x11));
        let cipher = words([0x69, 0xc4, 0xe0, 0xd8, 0x6a, 0x7b, 0x04, 0x30, 0xd8, 0xcd, 0xb7, 0x80, 0x70, 0xb4, 0xc5, 0x5a]);
        for (i, w) in key.iter().enumerate() { b.write32(super::AES_BASE + 4 * i as u32, *w).unwrap(); }
        for (mode, input, expect) in [(0, plain, cipher), (4, cipher, plain)] {
            b.write32(super::AES_BASE + 0x40, mode).unwrap();
            for (i, w) in input.iter().enumerate() { b.write32(super::AES_BASE + 0x20 + 4 * i as u32, *w).unwrap(); }
            b.write32(super::AES_BASE + 0x48, 1).unwrap();
            assert_eq!(b.read32(super::AES_BASE + 0x4c), Ok(0));
            for (i, w) in expect.iter().enumerate() { assert_eq!(b.read32(super::AES_BASE + 0x30 + 4 * i as u32), Ok(*w)); }
        }
        assert_eq!(b.periph.aes.blocks, 2);
    }

    #[test]
    fn aes_dma_mode_through_the_axi_gdma() {
        // NIST SP 800-38A F.2.1/F.2.2 AES-128-CBC, four blocks, in two OUT and two IN descriptors in SRAM;
        // ten rounds of encrypt (320 bytes) with the chained IV keep the last result and the IV update honest.
        use emu_core::Bus;
        use super::{AES_BASE, AXI_DMA, SRAM_BASE};
        let hex = |s: &str| -> Vec<u8> { (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect() };
        let key = hex("2b7e151628aed2a6abf7158809cf4f3c");
        let iv = hex("000102030405060708090a0b0c0d0e0f");
        let plain = hex("6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e5130c81c46a35ce411e5fbc1191a0a52eff69f2445df4f9b17ad2b417be66c3710");
        let cipher = hex("7649abac8119b246cee98e9b12e9197d5086cb9b507219ee95db113a917678b273bed6b8e3c1743b7116e69e222295163ff1caa1681fac09120eca307586e1a7");
        let mut b = super::S31Bus::new();
        b.write32(crate::sha::CLOCK, 0x45).unwrap();
        let word = |v: &[u8], i: usize| u32::from_le_bytes(v[4 * i..4 * i + 4].try_into().unwrap());
        let (src, dst, desc) = (SRAM_BASE + 0x1000, SRAM_BASE + 0x2000, SRAM_BASE + 0x3000);
        let run = |b: &mut super::S31Bus, decrypt: bool, input: &[u8], iv: &[u8]| -> Vec<u8> {
            let n = input.len();
            for (i, x) in input.iter().enumerate() { b.write8(src + i as u32, *x).unwrap(); }
            for i in 0..n as u32 { b.write8(dst + i, 0).unwrap(); }
            let half = (n / 2) as u32;
            // OUT: owner + length + size, SUC_EOF on the last; IN: owner + size.
            for (k, (buf, eof)) in [(src, false), (src + half, true)].into_iter().enumerate() {
                let d = desc + 12 * k as u32;
                b.write32(d, 1 << 31 | (eof as u32) << 30 | half << 12 | half).unwrap();
                b.write32(d + 4, buf).unwrap(); b.write32(d + 8, if eof { 0 } else { d + 12 }).unwrap();
            }
            for (k, buf) in [dst, dst + half].into_iter().enumerate() {
                let d = desc + 0x40 + 12 * k as u32;
                b.write32(d, 1 << 31 | half).unwrap();
                b.write32(d + 4, buf).unwrap(); b.write32(d + 8, if k == 0 { d + 12 } else { 0 }).unwrap();
            }
            for (i, w) in (0..4).map(|i| word(&key, i)).enumerate() { b.write32(AES_BASE + 4 * i as u32, w).unwrap(); }
            for (i, w) in (0..4).map(|i| word(iv, i)).enumerate() { b.write32(AES_BASE + 0x50 + 4 * i as u32, w).unwrap(); }
            b.write32(AES_BASE + 0x40, if decrypt { 4 } else { 0 }).unwrap();
            b.write32(AES_BASE + 0x90, 1).unwrap(); b.write32(AES_BASE + 0x94, 1).unwrap();       // DMA, CBC
            b.write32(AES_BASE + 0x98, (n / 16) as u32).unwrap(); b.write32(AES_BASE + 0xb0, 1).unwrap();
            // As esp_crypto_shared_gdma_start_axi_ahb: OUT ch0 and IN ch0 on PERI_SEL 4, links started, then TRIGGER.
            let (inb, outb) = (AXI_DMA, AXI_DMA + 0x138);
            b.write32(outb + 0x44, 4).unwrap(); b.write32(inb + 0x44, 4).unwrap();
            b.write32(outb + 0x24, desc).unwrap(); b.write32(outb + 0x20, 1 << 1).unwrap();
            b.write32(inb + 0x24, desc + 0x40).unwrap(); b.write32(inb + 0x20, 1 << 2).unwrap();
            b.write32(AES_BASE + 0x48, 1).unwrap();
            assert_eq!(b.read32(AES_BASE + 0x4c), Ok(2), "STATE done");
            assert!(b.peripheral_irqs().sources().contains(&(crate::interrupts::AES_SOURCE, true)));
            assert_ne!(b.read32(inb).unwrap() & 2, 0, "IN_SUC_EOF");
            b.write32(AES_BASE + 0xac, 1).unwrap(); b.write32(AES_BASE + 0xb8, 1).unwrap();     // INT_CLEAR, DMA_EXIT
            assert_eq!(b.read32(AES_BASE + 0x4c), Ok(0), "idle after DMA_EXIT");
            assert!(!b.peripheral_irqs().sources().contains(&(crate::interrupts::AES_SOURCE, true)));
            (0..n as u32).map(|i| b.read8(dst + i).unwrap()).collect()
        };
        assert_eq!(run(&mut b, false, &plain, &iv), cipher);
        assert_eq!(run(&mut b, true, &cipher, &iv), plain);
        // > 128 bytes (the IDF DMA threshold): 20 blocks; blocks 0-3 are F.2.1's, the rest are checked by decrypting back.
        let long: Vec<u8> = plain.iter().cycle().take(320).copied().collect();
        let enc = run(&mut b, false, &long, &iv);
        assert_eq!(enc[..64], cipher[..]);
        assert_eq!(run(&mut b, true, &enc, &iv), long);
        assert_eq!(b.periph.aes.blocks, 48);
    }

    /// FIPS 180-4 padding: 0x80, zeros, and the bit length (64-bit, or 128-bit for 128-byte blocks).
    fn sha_pad(msg: &[u8], block: usize) -> Vec<u8> {
        let len = if block == 128 { 16 } else { 8 };
        let mut v = msg.to_vec(); v.push(0x80);
        while !(v.len() + len).is_multiple_of(block) { v.push(0); }
        v.extend_from_slice(&((msg.len() as u128 * 8).to_be_bytes()[16 - len..]));
        v
    }
    fn sha_hex(s: &str) -> Vec<u8> { (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect() }
    fn sha_digest(b: &mut super::S31Bus, bytes: usize) -> Vec<u8> {
        use emu_core::Bus;
        (0..bytes as u32 / 4).flat_map(|i| b.read32(crate::sha::BASE + 0x40 + 4 * i).unwrap().to_le_bytes()).collect()
    }

    #[test]
    fn sha_block_mode_fips_180_vectors() {
        // FIPS 180-4 examples: "abc" in all five S31 modes (SHA_MODE 0-4), and the 448-bit two-block
        // SHA-256 message through START then CONTINUE, with the digest read in between.
        use emu_core::Bus;
        let sha = crate::sha::BASE;
        let mut b = super::S31Bus::new();
        b.write32(crate::sha::CLOCK, 0x45).unwrap();
        let run = |b: &mut super::S31Bus, mode: u32, msg: &[u8], block: usize, digest: usize| -> Vec<u8> {
            b.write32(sha, mode).unwrap();
            for (k, chunk) in sha_pad(msg, block).chunks(block).enumerate() {
                for (i, w) in chunk.chunks(4).enumerate() { b.write32(sha + 0x80 + 4 * i as u32, u32::from_le_bytes(w.try_into().unwrap())).unwrap(); }
                b.write32(sha + if k == 0 { 0x10 } else { 0x14 }, 1).unwrap();
                assert_eq!(b.read32(sha + 0x18), Ok(0));
                assert!(sha_digest(b, digest).iter().any(|x| *x != 0), "sha_hal_read_digest's all-zero check");
            }
            sha_digest(b, digest)
        };
        for (mode, block, len, hex) in [
            (0, 64, 20, "a9993e364706816aba3e25717850c26c9cd0d89d"),
            (1, 64, 28, "23097d223405d8228642a477bda255b32aadbce4bda0b3f7e36c9da7"),
            (2, 64, 32, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"),
            (3, 128, 48, "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7"),
            (4, 128, 64, "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"),
        ] { assert_eq!(run(&mut b, mode, b"abc", block, len), sha_hex(hex), "mode {mode}"); }
        let two = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
        assert_eq!(run(&mut b, 2, two, 64, 32), sha_hex("248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"));
    }

    #[test]
    fn sha_dma_mode_through_the_axi_gdma() {
        // A 1670-byte message (byte i = 7i+3), padded to 27 SHA-256 blocks, gathered from three OUT
        // descriptors on PERI_SEL 5; digest from Python hashlib. Then the same message split in two
        // requests as IDF resumes one: DMA_START, digest read, H_MEM written back, DMA_CONTINUE.
        use emu_core::Bus;
        use super::{AXI_DMA, SRAM_BASE};
        let sha = crate::sha::BASE;
        let msg: Vec<u8> = (0..1670u32).map(|i| (i * 7 + 3) as u8).collect();
        let padded = sha_pad(&msg, 64);
        assert_eq!(padded.len(), 27 * 64);
        let expect = sha_hex("7877c0db11578baaf55047853b08b5e903a575446f1d65db77896369b1bad513");
        let mut b = super::S31Bus::new();
        b.write32(crate::sha::CLOCK, 0x45).unwrap();
        let (src, desc) = (SRAM_BASE + 0x1000, SRAM_BASE + 0x3000);
        for (i, x) in padded.iter().enumerate() { b.write8(src + i as u32, *x).unwrap(); }
        let outb = AXI_DMA + 0x138;
        b.write32(outb + 0x44, 5).unwrap();
        // Hash `blocks` blocks from `first_block` on, in up-to-three descriptors (IDF links two).
        let run = |b: &mut super::S31Bus, first_block: u32, blocks: u32, start: bool| {
            let (base, n) = (src + 64 * first_block, 64 * blocks);
            let parts = [(base, 100), (base + 100, 900.min(n - 100)), (base + 1000, n.saturating_sub(1000))];
            let parts: Vec<_> = parts.into_iter().filter(|p| p.1 != 0).collect();
            for (k, (buf, len)) in parts.iter().enumerate() {
                let d = desc + 12 * k as u32; let last = k + 1 == parts.len();
                b.write32(d, 1 << 31 | (last as u32) << 30 | len << 12 | len).unwrap();
                b.write32(d + 4, *buf).unwrap(); b.write32(d + 8, if last { 0 } else { d + 12 }).unwrap();
            }
            b.write32(sha, 2).unwrap(); b.write32(sha + 0xc, blocks).unwrap(); b.write32(sha + 0x28, 1).unwrap();
            // As IDF: the OUT link starts first, then DMA_START / DMA_CONTINUE.
            b.write32(outb + 0x24, desc).unwrap(); b.write32(outb + 0x20, 1 << 1).unwrap();
            b.write32(sha + if start { 0x1c } else { 0x20 }, 1).unwrap();
            assert_eq!(b.read32(sha + 0x18), Ok(0), "idle");
            assert_ne!(b.read32(outb).unwrap() & 8, 0, "OUT_TOTAL_EOF");
            assert!(b.peripheral_irqs().sources().contains(&(crate::interrupts::SHA_SOURCE, true)));
            b.write32(sha + 0x24, 1).unwrap();
            assert!(!b.peripheral_irqs().sources().contains(&(crate::interrupts::SHA_SOURCE, true)));
            b.write32(outb + 0x0c, u32::MAX).unwrap();   // OUT INT_CLR
        };
        run(&mut b, 0, 27, true);
        assert_eq!(sha_digest(&mut b, 32), expect);
        run(&mut b, 0, 11, true);
        let mid: Vec<u32> = (0..8).map(|i| b.read32(sha + 0x40 + 4 * i).unwrap()).collect();
        b.write32(sha, 2).unwrap(); b.write32(sha + 0x10, 1).unwrap();     // clobber H with another block
        for (i, w) in mid.iter().enumerate() { b.write32(sha + 0x40 + 4 * i as u32, *w).unwrap(); }
        run(&mut b, 11, 16, false);
        assert_eq!(sha_digest(&mut b, 32), expect);
        // DMA started before the OUT link: the request waits (BUSY) until the channel runs.
        for (k, (buf, len)) in [(src, 64 * 27u32)].into_iter().enumerate() {
            let d = desc + 12 * k as u32;
            b.write32(d, 1 << 31 | 1 << 30 | len << 12 | len).unwrap(); b.write32(d + 4, buf).unwrap(); b.write32(d + 8, 0).unwrap();
        }
        b.write32(sha + 0xc, 27).unwrap(); b.write32(sha + 0x1c, 1).unwrap();
        assert_eq!(b.read32(sha + 0x18), Ok(1), "busy, waiting for the GDMA");
        b.write32(outb + 0x24, desc).unwrap(); b.write32(outb + 0x20, 1 << 1).unwrap();
        assert_eq!(b.read32(sha + 0x18), Ok(0));
        assert_eq!(sha_digest(&mut b, 32), expect);
    }

    #[test]
    fn sha_dma_back_to_back_hashes_write_only_what_idf_expects() {
        // A firmware user's report (IDF 6.1, mosaico): two psa_hash_compute(SHA-256) jobs over
        // malloc'd 1670- and 1760-byte buffers, then a TLSF assert in the next malloc. Replays
        // the driver's sequence for both jobs (psa_crypto_driver_esp_sha256.c esp_sha256_update /
        // _finish, sha.c esp_sha_dma_process, esp_crypto_shared_gdma.c): the static DRAM
        // descriptor zeroed and rebuilt each time (length = size = whole blocks, owner, suc_eof,
        // next 0), the TX channel reset and connected to SHA (5), the RX channel on AES (4)
        // started with a NULL link, OUT_CONF0 0x420 as IDF 6.1 leaves it (no AUTO_WRBACK; read
        // from the channel in an IDF 6.1 build on this model), OUT link start, BLOCK_NUM,
        // DMA_START, BUSY poll, digest read; the tail block by block mode after H_MEM written
        // back. All of SRAM and LP RAM is compared before and after each job: the engine and
        // the GDMA may not write a byte. With AUTO_WRBACK set, only the descriptor's owner bit
        // may clear. Digests from Python hashlib.
        use emu_core::Bus;
        use super::{AXI_DMA, SRAM_BASE};
        let sha = crate::sha::BASE;
        let (outb, inb) = (AXI_DMA + 0x138, AXI_DMA);   // OUT / IN channel 0 blocks
        let desc = SRAM_BASE + 0x1_5228;                  // s_dma_descr_input in the reporter's image
        let mut b = super::S31Bus::new();
        b.write32(crate::sha::CLOCK, 0x45).unwrap();
        let job = |b: &mut super::S31Bus, buf: u32, n: usize, seed: u32, conf0: u32| -> Vec<u8> {
            let msg: Vec<u8> = (0..n as u32).map(|i| (i * 7 + seed) as u8).collect();
            for (i, x) in msg.iter().enumerate() { b.write8(buf + i as u32, *x).unwrap(); }
            let len = (n & !63) as u32;
            // esp_sha_dma_process: memset, then the input descriptor.
            for k in 0..3 { b.write32(desc + 4 * k, 0).unwrap(); }
            b.write32(desc, 1 << 31 | 1 << 30 | len << 12 | len).unwrap(); b.write32(desc + 4, buf).unwrap();
            let (sram, lp) = (b.sram.clone(), b.lp.clone());
            b.write32(sha, 2).unwrap();                                        // esp_sha_set_mode
            // gdma_disconnect / gdma_connect (resets TX) / RX reset / both links started.
            b.write32(outb + 0x44, 0x3f).unwrap(); b.write32(outb + 0x10, 1).unwrap(); b.write32(outb + 0x10, conf0).unwrap();
            b.write32(outb + 0x44, 5).unwrap();
            b.write32(inb + 0x44, 4).unwrap(); b.write32(inb + 0x10, 1).unwrap(); b.write32(inb + 0x10, 0).unwrap();
            b.write32(outb + 0x24, desc).unwrap(); b.write32(outb + 0x20, 1 << 1).unwrap();
            b.write32(inb + 0x24, 0).unwrap(); b.write32(inb + 0x20, 1 << 2).unwrap();
            b.write32(sha + 0xc, len / 64).unwrap(); b.write32(sha + 0x1c, 1).unwrap();
            assert_eq!(b.read32(sha + 0x18), Ok(0), "sha_hal_wait_idle");
            let state: Vec<u32> = (0..8).map(|i| b.read32(sha + 0x40 + 4 * i).unwrap()).collect();
            // esp_sha256_finish: the buffered tail plus padding is one block in both jobs.
            let tail = sha_pad(&msg, 64)[len as usize..].to_vec();
            assert_eq!(tail.len(), 64);
            b.write32(sha, 2).unwrap();
            for (i, w) in state.iter().enumerate() { b.write32(sha + 0x40 + 4 * i as u32, *w).unwrap(); }
            for (i, w) in tail.chunks(4).enumerate() { b.write32(sha + 0x80 + 4 * i as u32, u32::from_le_bytes(w.try_into().unwrap())).unwrap(); }
            b.write32(sha + 0x14, 1).unwrap();
            let mut expect_sram = sram;
            if conf0 & 4 != 0 {
                let o = (desc - SRAM_BASE) as usize;
                expect_sram[o + 3] &= 0x7f;                                     // owner -> CPU
            }
            let changed: Vec<usize> = (0..expect_sram.len()).filter(|&i| expect_sram[i] != b.sram[i]).collect();
            assert!(changed.is_empty(), "SRAM bytes changed at offsets {:x?}", &changed[..changed.len().min(16)]);
            assert!(lp == b.lp, "LP RAM changed");
            sha_digest(b, 32)
        };
        for conf0 in [0x420, 0x424] {
            assert_eq!(job(&mut b, SRAM_BASE + 0x3_029c, 1670, 3, conf0), sha_hex("7877c0db11578baaf55047853b08b5e903a575446f1d65db77896369b1bad513"));
            assert_eq!(job(&mut b, SRAM_BASE + 0x3_0b20, 1760, 5, conf0), sha_hex("0e20995d937f92b231756c707a3491cadc307afb188cc63cfb76f0f583d21975"));
        }
    }

    #[test]
    fn sha_dma_failed_chain_reports_no_completion() {
        // A short chain (one 64-byte descriptor, BLOCK_NUM 2) and a descriptor fault (link at an
        // unmapped address): nothing is hashed, BUSY stays 1 so sha_hal_wait_idle spins visibly,
        // the done interrupt stays low, and the channel shows OUT_DSCR_ERR without OUT_TOTAL_EOF.
        use emu_core::Bus;
        use super::{AXI_DMA, SRAM_BASE};
        let sha = crate::sha::BASE;
        let outb = AXI_DMA + 0x138;
        let (src, desc) = (SRAM_BASE + 0x1000, SRAM_BASE + 0x3000);
        for link in [desc, 0x1000] {
            let mut b = super::S31Bus::new();
            b.write32(crate::sha::CLOCK, 0x45).unwrap();
            b.write32(sha, 2).unwrap(); b.write32(sha + 0x10, 1).unwrap();   // a known H_MEM
            let before = sha_digest(&mut b, 32);
            b.write32(desc, 1 << 31 | 1 << 30 | 64 << 12 | 64).unwrap(); b.write32(desc + 4, src).unwrap(); b.write32(desc + 8, 0).unwrap();
            b.write32(sha + 0xc, 2).unwrap(); b.write32(sha + 0x28, 1).unwrap();
            b.write32(outb + 0x44, 5).unwrap(); b.write32(outb + 0x24, link).unwrap(); b.write32(outb + 0x20, 1 << 1).unwrap();
            b.write32(sha + 0x20, 1).unwrap();                                  // DMA_CONTINUE
            assert_eq!(b.read32(sha + 0x18), Ok(1), "BUSY stays set ({link:#x})");
            assert!(!b.peripheral_irqs().sources().contains(&(crate::interrupts::SHA_SOURCE, true)));
            let raw = b.read32(outb).unwrap();
            assert_ne!(raw & 4, 0, "OUT_DSCR_ERR"); assert_eq!(raw & 8, 0, "no OUT_TOTAL_EOF");
            assert_eq!(sha_digest(&mut b, 32), before, "nothing hashed");
            assert_eq!(b.sha.blocks(), 1);
            // Further GDMA writes do not complete it either.
            b.write32(outb + 0x44, 5).unwrap();
            assert_eq!(b.read32(sha + 0x18), Ok(1));
            assert_ne!(b.read32(outb).unwrap() & 4, 0, "OUT_DSCR_ERR kept");
        }
    }

    #[test]
    fn sha_dma_block_num_zero_completes_without_a_transfer() {
        // BLOCK_NUM 0 (IDF never issues it): DMA_START completes at once with nothing hashed and
        // H_MEM unchanged; a running OUT channel on trigger 5 is neither consumed nor flagged.
        use emu_core::Bus;
        use super::{AXI_DMA, SRAM_BASE};
        let sha = crate::sha::BASE;
        let outb = AXI_DMA + 0x138;
        let (src, desc) = (SRAM_BASE + 0x1000, SRAM_BASE + 0x3000);
        let mut b = super::S31Bus::new();
        b.write32(crate::sha::CLOCK, 0x45).unwrap();
        b.write32(sha, 2).unwrap(); b.write32(sha + 0x10, 1).unwrap();
        let before = sha_digest(&mut b, 32);
        b.write32(desc, 1 << 31 | 1 << 30 | 64 << 12 | 64).unwrap(); b.write32(desc + 4, src).unwrap(); b.write32(desc + 8, 0).unwrap();
        b.write32(outb + 0x44, 5).unwrap(); b.write32(outb + 0x24, desc).unwrap(); b.write32(outb + 0x20, 1 << 1).unwrap();
        b.write32(sha + 0xc, 0).unwrap(); b.write32(sha + 0x28, 1).unwrap(); b.write32(sha + 0x1c, 1).unwrap();
        assert_eq!(b.read32(sha + 0x18), Ok(0));
        assert!(b.peripheral_irqs().sources().contains(&(crate::interrupts::SHA_SOURCE, true)));
        assert_eq!(sha_digest(&mut b, 32), before);
        assert_eq!(b.sha.blocks(), 1);
        assert_eq!(b.read32(outb).unwrap() & 0xf, 0, "no channel interrupt");
        assert_eq!(b.axi_dma.gdma.out_channel_for(5), Some(0), "channel still running");
    }

    #[test]
    fn sha512_dma_mode_128_byte_blocks() {
        // 300 bytes (byte i = 11i+1) padded to three 128-byte SHA-512 blocks in two descriptors;
        // digest from Python hashlib.
        use emu_core::Bus;
        use super::{AXI_DMA, SRAM_BASE};
        let sha = crate::sha::BASE;
        let outb = AXI_DMA + 0x138;
        let msg: Vec<u8> = (0..300u32).map(|i| (i * 11 + 1) as u8).collect();
        let padded = sha_pad(&msg, 128);
        assert_eq!(padded.len(), 3 * 128);
        let mut b = super::S31Bus::new();
        b.write32(crate::sha::CLOCK, 0x45).unwrap();
        let (src, desc) = (SRAM_BASE + 0x1000, SRAM_BASE + 0x3000);
        for (i, x) in padded.iter().enumerate() { b.write8(src + i as u32, *x).unwrap(); }
        b.write32(desc, 1 << 31 | 200 << 12 | 200).unwrap(); b.write32(desc + 4, src).unwrap(); b.write32(desc + 8, desc + 12).unwrap();
        b.write32(desc + 12, 1 << 31 | 1 << 30 | 184 << 12 | 184).unwrap(); b.write32(desc + 16, src + 200).unwrap(); b.write32(desc + 20, 0).unwrap();
        b.write32(sha, 4).unwrap(); b.write32(sha + 0xc, 3).unwrap();
        b.write32(outb + 0x44, 5).unwrap(); b.write32(outb + 0x24, desc).unwrap(); b.write32(outb + 0x20, 1 << 1).unwrap();
        b.write32(sha + 0x1c, 1).unwrap();
        assert_eq!(b.read32(sha + 0x18), Ok(0));
        assert_ne!(b.read32(outb).unwrap() & 8, 0, "OUT_TOTAL_EOF");
        assert_eq!(sha_digest(&mut b, 64), sha_hex("cc0e506cc4fefc9a070b5127c4b23a946bfca0801572c0257e239e91070666fc245add4d322e11c728fbd9dd83fecc8049439170ac4685ab0789a7bb50ab5d51"));
    }

    #[test]
    fn aes_and_sha_dma_share_the_axi_gdma() {
        // AES-128-CBC (NIST SP 800-38A F.2.1) on trigger 4 (OUT ch0 running, IN ch0 not yet) and
        // SHA-256 on trigger 5 (OUT ch1) are both pending at once; SHA's link starting completes
        // only SHA, AES's IN link starting completes only AES. Both results checked.
        use emu_core::Bus;
        use super::{AES_BASE, AXI_DMA, SRAM_BASE};
        let sha = crate::sha::BASE;
        let key = sha_hex("2b7e151628aed2a6abf7158809cf4f3c");
        let iv = sha_hex("000102030405060708090a0b0c0d0e0f");
        let plain = sha_hex("6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e5130c81c46a35ce411e5fbc1191a0a52eff69f2445df4f9b17ad2b417be66c3710");
        let cipher = sha_hex("7649abac8119b246cee98e9b12e9197d5086cb9b507219ee95db113a917678b273bed6b8e3c1743b7116e69e222295163ff1caa1681fac09120eca307586e1a7");
        let msg: Vec<u8> = (0..1670u32).map(|i| (i * 7 + 3) as u8).collect();
        let padded = sha_pad(&msg, 64);
        let word = |v: &[u8], i: usize| u32::from_le_bytes(v[4 * i..4 * i + 4].try_into().unwrap());
        let mut b = super::S31Bus::new();
        b.write32(crate::sha::CLOCK, 0x45).unwrap();
        let (aes_src, aes_dst, sha_src, desc) = (SRAM_BASE + 0x1000, SRAM_BASE + 0x2000, SRAM_BASE + 0x4000, SRAM_BASE + 0x3000);
        for (i, x) in plain.iter().enumerate() { b.write8(aes_src + i as u32, *x).unwrap(); }
        for (i, x) in padded.iter().enumerate() { b.write8(sha_src + i as u32, *x).unwrap(); }
        let (aes_out, aes_in, sha_out) = (desc, desc + 0x10, desc + 0x20);
        b.write32(aes_out, 1 << 31 | 1 << 30 | 64 << 12 | 64).unwrap(); b.write32(aes_out + 4, aes_src).unwrap(); b.write32(aes_out + 8, 0).unwrap();
        b.write32(aes_in, 1 << 31 | 64).unwrap(); b.write32(aes_in + 4, aes_dst).unwrap(); b.write32(aes_in + 8, 0).unwrap();
        let n = padded.len() as u32;
        b.write32(sha_out, 1 << 31 | 1 << 30 | n << 12 | n).unwrap(); b.write32(sha_out + 4, sha_src).unwrap(); b.write32(sha_out + 8, 0).unwrap();
        let (inb0, outb0, outb1) = (AXI_DMA, AXI_DMA + 0x138, AXI_DMA + 0x138 + 0x68);
        // AES: OUT ch0 running on trigger 4, then TRIGGER; it waits for its IN channel.
        for i in 0..4 { b.write32(AES_BASE + 4 * i as u32, word(&key, i)).unwrap(); b.write32(AES_BASE + 0x50 + 4 * i as u32, word(&iv, i)).unwrap(); }
        b.write32(AES_BASE + 0x40, 0).unwrap();
        b.write32(AES_BASE + 0x90, 1).unwrap(); b.write32(AES_BASE + 0x94, 1).unwrap();
        b.write32(AES_BASE + 0x98, 4).unwrap(); b.write32(AES_BASE + 0xb0, 1).unwrap();
        b.write32(outb0 + 0x44, 4).unwrap(); b.write32(inb0 + 0x44, 4).unwrap();
        b.write32(outb0 + 0x24, aes_out).unwrap(); b.write32(outb0 + 0x20, 1 << 1).unwrap();
        b.write32(AES_BASE + 0x48, 1).unwrap();
        assert_ne!(b.read32(AES_BASE + 0x4c), Ok(2), "AES waits for its IN channel");
        // SHA: DMA_START before its link; pending alongside AES.
        b.write32(sha, 2).unwrap(); b.write32(sha + 0xc, n / 64).unwrap(); b.write32(sha + 0x1c, 1).unwrap();
        assert_eq!(b.read32(sha + 0x18), Ok(1));
        b.write32(outb1 + 0x44, 5).unwrap(); b.write32(outb1 + 0x24, sha_out).unwrap(); b.write32(outb1 + 0x20, 1 << 1).unwrap();
        assert_eq!(b.read32(sha + 0x18), Ok(0), "SHA done");
        assert_eq!(sha_digest(&mut b, 32), sha_hex("7877c0db11578baaf55047853b08b5e903a575446f1d65db77896369b1bad513"));
        assert_ne!(b.read32(AES_BASE + 0x4c), Ok(2), "AES still waiting");
        assert_eq!(b.read32(outb0).unwrap() & 0xc, 0, "AES OUT channel untouched by SHA");
        b.write32(inb0 + 0x24, aes_in).unwrap(); b.write32(inb0 + 0x20, 1 << 2).unwrap();
        assert_eq!(b.read32(AES_BASE + 0x4c), Ok(2), "AES done");
        assert_ne!(b.read32(inb0).unwrap() & 2, 0, "IN_SUC_EOF");
        let out: Vec<u8> = (0..64).map(|i| b.read8(aes_dst + i).unwrap()).collect();
        assert_eq!(out, cipher);
        assert_eq!(b.periph.aes.blocks, 4);
    }

    #[test]
    fn crypto_roots_preserve_real_sha_data_and_obey_source_gates() {
        use emu_core::Bus;
        let mut b = super::S31Bus::new(); let ctrl = crate::sha::CLOCK; let sha = crate::sha::BASE;
        assert_eq!(b.read32(0x2058717c), Ok(0x101));
        b.write32(ctrl, 0x200045).unwrap(); assert_eq!(b.crypto_clock_hz(), None);
        // A write to the gated SHA is dropped (silicon: no clock, no effect) and counted, not a bus fault.
        assert_eq!(b.write32(sha + 0x10, 1), Ok(())); assert_eq!(b.sha.blocks(), 0); assert_eq!(b.refused.get(&(sha + 0x10)), Some(&(1, 1)));
        b.mspi.set_bbpll_input(Some(480_000_000)).unwrap(); assert_eq!(b.crypto_clock_hz(), Some(240_000_000));
        for (source, hz) in [(0, 40_000_000), (1, 17_500_000), (2, 240_000_000)] {
            b.write32(ctrl, source << 20 | 0x45 | 0x80).unwrap(); b.write32(ctrl, source << 20 | 0x45).unwrap();
            assert_eq!(b.crypto_clock_hz(), Some(hz));
            b.write32(sha + 0x80, 0x80636261).unwrap(); b.write32(sha + 0xbc, 0x18000000).unwrap();
            b.write32(sha + 0x10, 1).unwrap(); assert_eq!(b.read32(sha + 0x40), Ok(0xbf1678ba)); assert_eq!(b.sha.blocks(), 1);
        }
        b.write32(0x2058717c, 7).unwrap(); assert_eq!(b.crypto_clock_hz(), None);
        assert_eq!(b.read32(sha + 0x40), Ok(0)); // gated: reads 0, counted
        b.write32(0x2058717c, 0x107).unwrap(); assert_eq!(b.crypto_clock_hz(), Some(60_000_000));
        assert_eq!(b.read32(sha + 0x40), Ok(0xbf1678ba)); // Gating never invents a reset or a digest.
        b.mspi.set_bbpll_gate(false); assert_eq!(b.crypto_clock_hz(), None);
        assert_eq!(b.write32(sha + 0x10, 1), Ok(())); assert_eq!(b.sha.blocks(), 1); assert_eq!(b.refused.get(&(sha + 0x10)).map(|r| r.0), Some(2));
        b.write32(ctrl, 0x100045).unwrap(); b.clocks.set_fosc_power(false);
        assert_eq!(b.crypto_clock_hz(), None); assert_eq!(b.read32(sha), Ok(0));
        let before = b.read32(ctrl).unwrap(); assert_eq!(b.write32(ctrl, 0x300045), Ok(())); // invalid source: dropped
        assert_eq!(b.read32(ctrl), Ok(before));
        b.write32(0x2058705c, 7).unwrap(); assert_eq!(b.read32(0x2058705c), Ok(7));
        b.write32(0x2058705c, 5).unwrap(); assert_eq!(b.read32(0x2058705c), Ok(5));
        assert_eq!(b.write32(0x20506024, 1), Ok(())); assert_eq!(b.read32(0x20506028), Ok(1), "KM START enters LOAD (engine modelled)");
    }
    #[test]
    fn unmodelled_peripheral_registers_are_storage_and_listed() {
        let mut b = S31Bus::new(); let reg = 0x20ff_0010;
        assert_eq!(b.read32(reg), Ok(0)); b.write32(reg, 0x1234_5678).unwrap(); assert_eq!(b.read32(reg), Ok(0x1234_5678));
        b.write8(reg + 2, 0xab).unwrap(); assert_eq!(b.read32(reg), Ok(0x12ab_5678)); assert_eq!(b.read8(reg + 1), Ok(0x56));
        b.write16(reg + 2, 0xbeef).unwrap(); assert_eq!(b.read16(reg + 2), Ok(0xbeef)); assert_eq!(b.read32(reg + 4), Ok(0));
        assert_eq!(b.unmodelled.get(&reg), Some(&0xbeef_5678)); assert!(b.unmodelled.contains_key(&(reg + 4)));
        assert!(b.first_fault.is_none()); assert!(b.refused.is_empty());
        // Outside peripheral space an unclaimed address still faults.
        assert_eq!(b.read32(0x1000_0000), Ok(0));
        assert_eq!(b.read32(0x1000_0004), Err(Fault::Unmapped));
    }
    #[test]
    fn refused_peripheral_writes_are_dropped_and_counted_but_permission_faults_stay() {
        use crate::clocks::UART0_CTRL;
        let mut b = S31Bus::new(); b.write32(UART0_CTRL, 0x80).unwrap(); // UART0 clock off
        b.write32(UART0_BASE, 1).unwrap(); b.write32(UART0_BASE, 2).unwrap(); assert!(b.periph.uart0.tx_out.is_empty());
        assert_eq!(b.refused.get(&UART0_BASE), Some(&(2, 2))); assert!(b.first_fault.is_none());
        b.permissions.write(crate::pms::HP0 + 0xff0, 1).unwrap(); b.permissions.write(crate::pms::HP0 + 0x6c, 1).unwrap();
        assert_eq!(b.write32(0x20506018, 31), Err(Fault::Prohibited)); assert!(!b.refused.contains_key(&0x20506018));
    }
    #[test]
    fn usb_otg_core_identifies_itself() {
        let mut b = S31Bus::new(); assert_eq!(b.read32(USB_OTG + 0x40), Ok(0x4f54_430a));
        assert_eq!(b.read8(USB_OTG + 0x40), Err(Fault::Misaligned));
    }
    #[test]
    fn key_manager_permission_denial_cannot_change_the_locked_policy() {
        use emu_core::Bus;
        let mut b = super::S31Bus::new();
        b.write32(0x20506018, 0x1e2).unwrap(); b.write32(0x2050601c, 2).unwrap();
        b.permissions.write(crate::pms::HP0 + 0xff0, 1).unwrap();
        b.permissions.write(crate::pms::HP0 + 0x6c, 1).unwrap(); // Read permitted, write denied.
        assert_eq!(b.write32(0x20506018, 31), Err(emu_core::Fault::Prohibited));
        assert_eq!(b.read32(0x20506018), Ok(0x1e2));
        b.permissions.write(crate::pms::HP0 + 0x6c, 0x10).unwrap();
        assert_eq!(b.read32(0x20506028), Err(emu_core::Fault::Prohibited));
        assert_eq!(b.key_manager.read(0x18), Ok(0x1e2)); assert_eq!(b.key_manager.read(0x1c), Ok(2));
    }
    use super::*;
    #[test]
    fn peripheral_denial_does_not_mutate_real_fifo_scratch_or_sha_control() {
        use crate::pms::{LP, HP0, HP1};
        let mut b = S31Bus::new(); b.write32(UART0_BASE, 65).unwrap();
        b.write32(HP1 + 0xff0, 1).unwrap(); b.write32(HP1 + 0x28, 1).unwrap();
        assert_eq!(b.write32(UART0_BASE, 66), Err(Fault::Prohibited)); assert_eq!(b.periph.uart0.tx_out, b"A");
        b.write32(LP + 0x7f0, 1).unwrap(); b.write32(LP_STORE0, 0x1234).unwrap(); b.write32(LP, 1).unwrap();
        assert_eq!(b.write32(LP_STORE0, 0), Err(Fault::Prohibited)); assert_eq!(b.read32(LP_STORE0), Ok(0x1234));
        b.write32(LP, 0x10).unwrap(); assert_eq!(b.read32(LP_STORE0), Err(Fault::Prohibited));
        b.write32(LP, 0x11).unwrap(); assert_eq!(b.read32(LP_STORE0), Ok(0x1234));
        b.write32(HP0 + 0xff0, 1).unwrap(); b.write32(HP0 + 0x70, 1).unwrap();
        assert_eq!(b.write32(crate::sha::BASE, 2), Err(Fault::Prohibited)); assert_eq!(b.sha.blocks(), 0);
        // Self-protection applies to PMS words too: no privileged bypass via the bus.
        b.write32(HP1 + 0x98, 1).unwrap(); assert_eq!(b.write32(HP1 + 0x28, 0x11), Err(Fault::Prohibited));
    }
    #[test]
    fn peripheral_permissions_gate_apm_configuration_without_changing_filters() {
        let mut b = S31Bus::new();
        b.write32(0x207067f0, 1).unwrap(); b.write32(0x20706020, 1).unwrap();
        assert_eq!(b.write32(0x20706cbc, 0), Err(Fault::Prohibited));
        assert_eq!(b.apm.function_controls()[0], 15);
        b.write32(0x20505ff0, 1).unwrap();
        for (pms, apm, index, reset) in [(0x2050505c, 0x205044c4, 1, 127), (0x20505060, 0x205048c4, 2, 63), (0x20505064, 0x20504cc4, 3, 15)] {
            b.write32(pms, 1).unwrap(); assert_eq!(b.write32(apm, 0), Err(Fault::Prohibited));
            assert_eq!(b.apm.function_controls()[index], reset);
            b.write32(pms, 0x11).unwrap(); b.write32(apm, 0).unwrap(); assert_eq!(b.apm.function_controls()[index], 0);
        }
    }
    #[test]
    fn psram_phy_power_and_clock_gate_real_access_without_losing_backing_storage() {
        use crate::cache::{PSRAM_MMU, PSRAM_VADDR};
        let mut b = S31Bus::new(); b.cache.set_psram_size(65536).unwrap();
        b.write32(PSRAM_MMU + 0x37c, 0xc00).unwrap();
        assert_eq!(b.read32(PSRAM_VADDR), Err(Fault::Prohibited));
        assert_eq!(b.write32(PSRAM_VADDR, 0), Err(Fault::Prohibited)); assert_eq!(b.fetch(PSRAM_VADDR), Err(Fault::Prohibited));
        b.write32(0x207041e8, 1 << 31).unwrap(); b.write32(PSRAM_VADDR, 0x00500013).unwrap();
        assert_eq!(b.fetch(PSRAM_VADDR), Ok([0x13, 0, 0x50, 0]));
        for clock in [0x180, 0x81, 0x183, 0x185] {
            b.write32(crate::clocks::BASE + 0x68, clock).unwrap();
            assert_eq!(b.read32(PSRAM_VADDR), Err(Fault::Prohibited));
            assert_eq!(b.write32(PSRAM_VADDR, 0), Err(Fault::Prohibited));
            assert_eq!(b.fetch(PSRAM_VADDR), Err(Fault::Prohibited));
        }
        b.write32(crate::clocks::BASE + 0x68, 0x181).unwrap(); assert_eq!(b.read32(PSRAM_VADDR), Ok(0x00500013));
        b.write32(crate::clocks::BASE + 0x68, 0x1a1).unwrap(); // No powered/calibrated MPLL input.
        assert_eq!(b.read32(PSRAM_VADDR), Err(Fault::Prohibited)); assert_eq!(b.fetch(PSRAM_VADDR), Err(Fault::Prohibited));
        assert_eq!(b.write32(PSRAM_VADDR, 0), Err(Fault::Prohibited));
        b.write32(crate::clocks::BASE + 0x68, 0x181).unwrap();
        b.write32(0x207041e8, 0).unwrap();
        assert_eq!(b.read32(PSRAM_VADDR), Err(Fault::Prohibited)); assert_eq!(b.fetch(PSRAM_VADDR), Err(Fault::Prohibited));
        assert_eq!(b.write32(PSRAM_VADDR, 0), Err(Fault::Prohibited));
        b.write32(0x207041e8, 1 << 31).unwrap(); assert_eq!(b.read32(PSRAM_VADDR), Ok(0x00500013));
    }
    #[test]
    fn dma2d_m2m_reads_psram_through_the_mmu_and_raises_its_sources() {
        use crate::cache::{PSRAM_MMU, PSRAM_VADDR};
        let mut b = S31Bus::new(); b.cache.set_psram_size(2 * 65536).unwrap();
        b.cache.write_register(PSRAM_MMU + 0x380, 0).unwrap(); b.cache.write_register(PSRAM_MMU + 0x37c, 0xc01).unwrap(); // vpage 0 -> ppage 1
        b.cache.psram_bytes_mut()[65536 + 16..65536 + 24].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        let (tx, rx, dst) = (SRAM_BASE + 0x100, SRAM_BASE + 0x200, SRAM_BASE + 0x300);
        for (i, w) in [8 << 14 | 3 << 30, 0, 0, PSRAM_VADDR + 16, 0].into_iter().enumerate() { b.write32(tx + 4 * i as u32, w).unwrap(); }
        for (i, w) in [16 | 1 << 31, 0, 0, dst, 0].into_iter().enumerate() { b.write32(rx + 4 * i as u32, w).unwrap(); }
        b.write32(DMA2D + 0x608, 2).unwrap(); b.write32(DMA2D + 0x600, 1).unwrap(); b.write32(DMA2D + 0x63c, 3).unwrap();
        b.write32(DMA2D + 0x620, rx).unwrap(); b.write32(DMA2D + 0x61c, 1 << 22).unwrap();
        b.write32(DMA2D + 0x138, 4).unwrap(); b.write32(DMA2D + 0x120, tx).unwrap(); b.write32(DMA2D + 0x11c, 1 << 21).unwrap();
        assert_eq!((b.read32(dst), b.read32(dst + 4), b.read32(dst + 8)), (Ok(0x04030201), Ok(0x08070605), Ok(0)));
        assert!(b.peripheral_irqs().dma2d == 1 << 1 && b.refused.is_empty());
        assert_eq!(b.read32(DMA2D + 0x124).map(|v| v >> 24 & 1), Ok(1), "RESET_AVAIL while idle");
    }
    #[test]
    fn actual_invalid_psram_translation_routes_error_but_gating_and_missing_input_do_not() {
        use crate::cache::{PSRAM_MMU, PSRAM_VADDR};
        let mut b = S31Bus::new(); b.cache.set_psram_size(65536).unwrap(); b.write32(0x207041e8, 1 << 31).unwrap();
        assert_eq!(b.read32(PSRAM_VADDR), Err(Fault::Unmapped)); assert_eq!(b.read32(PSRAM_MMU + 0xc8), Ok(0x80)); assert!(!b.psram_controller.irq());
        b.write32(PSRAM_MMU + 0xc0, 0x280).unwrap(); assert!(b.psram_controller.irq());
        b.interrupts.matrix_write(0, 112 * 4, 0x211); b.interrupts.clic[0].write(0x1044, 1 << 29 | 1 << 8, 15); assert!(b.refresh_irq(0).is_some());
        b.write32(PSRAM_MMU + 0xc4, 0x80).unwrap(); assert_eq!(b.refresh_irq(0), None);
        assert_eq!(b.write32(PSRAM_VADDR, 1), Err(Fault::Unmapped)); assert_eq!(b.read32(PSRAM_MMU + 0xcc), Ok(0x200));
        b.write32(PSRAM_MMU + 0xc4, 0x200).unwrap();
        b.write32(0x207041e8, 0).unwrap(); assert_eq!(b.read32(PSRAM_VADDR), Err(Fault::Prohibited)); assert_eq!(b.read32(PSRAM_MMU + 0xc8), Ok(0)); b.write32(0x207041e8, 1 << 31).unwrap();
        for entry in [0x1c00, 0x800] { b.write32(PSRAM_MMU + 0x37c, entry).unwrap(); assert_eq!(b.read32(PSRAM_VADDR), Err(Fault::Prohibited)); assert_eq!(b.read32(PSRAM_MMU + 0xc8), Ok(0)); }
        b.write32(PSRAM_MMU + 0x37c, 0xc01).unwrap(); // valid mapping beyond explicitly supplied array is not an invalid MMU entry
        assert_eq!(b.read32(PSRAM_VADDR), Err(Fault::Unmapped)); assert_eq!(b.read32(PSRAM_MMU + 0xc8), Ok(0));
        b.write32(PSRAM_MMU + 0x37c, 0xc00).unwrap(); b.write32(PSRAM_VADDR, 0x12345678).unwrap(); assert_eq!(b.read32(PSRAM_VADDR), Ok(0x12345678)); assert_eq!(b.read32(PSRAM_MMU + 0xc8), Ok(0));
    }
    #[test]
    fn cross_page_rejected_write_is_atomic_and_fetch_invalid_mapping_is_read_error() {
        use crate::cache::{PSRAM_MMU, PSRAM_VADDR};
        let mut b = S31Bus::new(); b.cache.set_psram_size(65536).unwrap(); b.write32(0x207041e8, 1 << 31).unwrap(); b.write32(PSRAM_MMU + 0x37c, 0xc00).unwrap();
        b.write16(PSRAM_VADDR + 65534, 0x1234).unwrap(); assert_eq!(b.write32(PSRAM_VADDR + 65534, 0xdeadbeef), Err(Fault::Unmapped)); assert_eq!(b.read16(PSRAM_VADDR + 65534), Ok(0x1234));
        assert_eq!(b.read32(PSRAM_MMU + 0xc8), Ok(0x200)); b.write32(PSRAM_MMU + 0xc4, 0x200).unwrap();
        assert_eq!(b.fetch(PSRAM_VADDR + 65536), Err(Fault::Unmapped)); assert_eq!(b.read32(PSRAM_MMU + 0xc8), Ok(0x80));
        b.write32(crate::clocks::BASE + 0x68, 0x185).unwrap(); assert!(!b.psram_controller.irq()); b.write32(crate::clocks::BASE + 0x68, 0x181).unwrap();
        assert_eq!(b.read32(PSRAM_MMU + 0xc8), Ok(0)); assert_eq!(b.read16(PSRAM_VADDR + 65534), Ok(0x1234));
        b.cache.set_psram_size(0).unwrap(); // first byte lacks supplied backing, before the later invalid page
        assert_eq!(b.read32(PSRAM_VADDR + 65534), Err(Fault::Unmapped)); assert_eq!(b.write32(PSRAM_VADDR + 65534, 1), Err(Fault::Unmapped));
        assert_eq!(b.read32(PSRAM_MMU + 0xc8), Ok(0));
    }
    #[test]
    fn lp_scratch_words_preserve_full_values_without_aliasing_other_registers() {
        let mut b = S31Bus::new();
        for n in 0..16 { assert_eq!(b.read32(LP_STORE0 + n * 4), Ok(0)); b.write32(LP_STORE0 + n * 4, 0x8123_4567 ^ n).unwrap(); }
        for n in 0..16 { assert_eq!(b.read32(LP_STORE0 + n * 4), Ok(0x8123_4567 ^ n)); }
        assert_eq!(b.read8(LP_STORE0), Err(Fault::Misaligned));
        // Neighbours are not scratch words: they are separate (unmodelled) storage, no aliasing.
        b.write32(LP_STORE0 - 4, 0xdead_beef).unwrap(); assert_eq!(b.read32(LP_STORE0 + 64), Ok(0));
        assert_eq!(b.read32(LP_STORE0 - 4), Ok(0xdead_beef)); assert_eq!(b.read32(LP_STORE0), Ok(0x8123_4567));
        assert!(b.unmodelled.contains_key(&(LP_STORE0 - 4)) && b.unmodelled.contains_key(&(LP_STORE0 + 64)));
    }
    #[test]
    fn uart_clocks_and_reset_control_real_fifo_output_and_irq() {
        use crate::clocks::{UART0_CTRL, UART0_MEM};
        let mut b = S31Bus::new(); b.write32(UART0_BASE + 0x24, 1).unwrap(); b.write32(UART0_BASE + 0xc, 1).unwrap();
        b.uart_input(b"A").unwrap(); assert!(b.uart_irq());
        b.write32(UART0_CTRL, 0x80).unwrap(); assert!(!b.uart_irq());
        assert_eq!(b.uart_input(b"B"), Err(Fault::Prohibited)); assert_eq!(b.write32(UART0_BASE, 88), Ok(())); assert!(b.periph.uart0.tx_out.is_empty()); assert_eq!(b.refused.get(&UART0_BASE), Some(&(1, 88)));
        b.write32(UART0_CTRL, 0x83).unwrap(); assert!(b.uart_irq()); assert_eq!(b.read32(UART0_BASE), Ok(65));
        b.write32(UART0_CTRL, 0x87).unwrap(); assert!(!b.uart_irq()); b.write32(UART0_CTRL, 0x83).unwrap(); assert_eq!(b.periph.uart0.rx_pending(), 0);
        b.write32(UART0_BASE, 67).unwrap(); b.write32(UART0_CTRL, 0x8b).unwrap(); b.write32(UART0_CTRL, 0x83).unwrap();
        assert_eq!(b.periph.uart0.tx_out, b"C"); assert_eq!(b.read32(UART0_BASE + 0xc), Ok(0)); assert_eq!(b.uart_baud(), Some(57636));
        b.write32(UART0_CTRL, 0x183).unwrap(); assert_eq!(b.uart_baud(), Some(28818));
        b.write32(UART0_BASE + 0x88, 1 << 25).unwrap(); assert_eq!(b.write32(UART0_BASE, 68), Ok(())); assert_eq!(b.periph.uart0.tx_out, b"C");
        assert_eq!(b.write32(UART0_CTRL, 0xa3), Ok(())); assert_eq!(b.uart_baud(), Some(28818)); // unsupported value dropped
        assert_eq!(b.write32(UART0_MEM, 12), Ok(())); assert!(b.refused.contains_key(&UART0_CTRL) && b.refused.contains_key(&UART0_MEM));
    }
    #[test]
    fn instruction_fetch_requires_the_real_length_across_mmu_boundaries() {
        use crate::cache::{FLASH_MMU, FLASH_VADDR};
        let mut b = S31Bus::new(); b.write32(FLASH_MMU + 0x3c, 0x40000001).unwrap(); let page = 32768;
        let mut flash = vec![0; page]; flash[page - 2..].copy_from_slice(&[1, 0]);
        b.cache.set_flash(&flash).unwrap(); b.write32(FLASH_MMU + 0x384, 3 << 3).unwrap();
        b.write32(FLASH_MMU + 0x37c, 0x1000).unwrap();
        assert_eq!(b.fetch(FLASH_VADDR + page as u32 - 2), Ok([1, 0, 0, 0]));
        flash[page - 2] = 0x13; b.cache.set_flash(&flash).unwrap();
        assert_eq!(b.fetch(FLASH_VADDR + page as u32 - 2), Err(Fault::Unmapped));
        assert!(b.first_fault.as_ref().unwrap().fetch);
        flash.resize(page * 3, 0); flash[page * 2] = 0x50;
        b.cache.set_flash(&flash).unwrap(); b.write32(FLASH_MMU + 0x380, 1).unwrap(); b.write32(FLASH_MMU + 0x37c, 0x1002).unwrap();
        assert_eq!(b.fetch(FLASH_VADDR + page as u32 - 2), Ok([0x13, 0, 0x50, 0]));
        // Poke the vec directly: a store crossing into the VHCI scratch page faults
        // like any cross-window store, but fetch must still refuse the boundary.
        b.sram[SRAM_SIZE - 2..].copy_from_slice(&[0x13, 0]);
        assert_eq!(b.fetch(SRAM_BASE + SRAM_SIZE as u32 - 2), Err(Fault::Unmapped));
        b.sram[SRAM_SIZE - 2..].copy_from_slice(&[1, 0]);
        assert_eq!(b.fetch(SRAM_BASE + SRAM_SIZE as u32 - 2), Ok([1, 0, 0, 0]));
    }
    #[test]
    fn s31_windows_have_exact_bounds_and_rom_is_read_only() {
        let mut b = S31Bus::new();
        // The SRAM entry runs to the VHCI scratch page top: modeled RAM above silicon
        // SRAM, still one exact-bounds window (crossing either edge faults).
        for (base, size) in [(SRAM_BASE, SRAM_SIZE + VHCI_SCRATCH_SIZE), (LP_BASE, LP_SIZE)] {
            let end = base + size as u32;
            assert_eq!(b.write8(end - 1, 0xa5), Ok(()));
            assert_eq!(b.write32(end - 2, 0), Err(Fault::Unmapped));
            assert_eq!(b.read8(end - 1), Ok(0xa5)); assert_eq!(b.read8(end), Err(Fault::Unmapped));
        }
        b.load(ROM_BASE, &[1, 2], 2).unwrap();
        assert_eq!(b.read16(ROM_BASE), Ok(0x0201)); assert_eq!(b.write8(ROM_BASE, 0), Err(Fault::Prohibited));
        for address in [0, u32::MAX] { assert_eq!(b.read32(address), Err(Fault::Unmapped)); }
        for address in [0x4000_0000, 0x4ff0_0000, 0x4fc0_0000] { assert_eq!(b.read32(address), Err(Fault::Prohibited)); } // POR MSPI AXI interface is closed.
        assert_eq!(b.read32(0x500c_a000), Err(Fault::Prohibited)); // POR PSRAM PHY is powered off.
        b.write32(0x207041e8, 1 << 31).unwrap();
        assert_eq!(b.read32(0x500c_a000), Err(Fault::Unmapped)); // Power alone does not create a backing chip or map.
        assert!(b.check_load(SRAM_BASE, usize::MAX).is_err());
    }
    /// EX265: `fetch_ahead` returns exactly what `fetch` returns where it succeeds, `None` where
    /// it faults, and records no fault itself.
    #[test]
    fn fetch_ahead_is_fetch_without_its_fault_records() {
        use crate::cache::{FLASH_MMU, FLASH_VADDR, PSRAM_VADDR};
        let mut b = S31Bus::new(); b.write32(FLASH_MMU + 0x3c, 0x40000001).unwrap(); let page = 32768;
        let mut flash = vec![0x13; page]; flash[page - 2..].copy_from_slice(&[0x13, 0]);
        b.cache.set_flash(&flash).unwrap(); b.write32(FLASH_MMU + 0x384, 3 << 3).unwrap(); b.write32(FLASH_MMU + 0x37c, 0x1000).unwrap();
        b.sram[SRAM_SIZE - 2..].copy_from_slice(&[0x13, 0]);
        b.write32(LP_BASE + 8, 0x0050_0513).unwrap();
        for pc in [SRAM_BASE, SRAM_BASE + 6, SRAM_BASE + SRAM_SIZE as u32 - 2, LP_BASE + 8, LP_BASE + LP_SIZE as u32 - 2, ROM_BASE + 0x40,
                   FLASH_VADDR, FLASH_VADDR + page as u32 - 2, FLASH_VADDR + page as u32, PSRAM_VADDR, 0x1000_0000, 0x2038_a000, u32::MAX - 1] {
            b.first_fault = None;
            let ahead = b.fetch_ahead(pc);
            assert!(b.first_fault.is_none(), "{pc:#x}: fetch_ahead recorded a fault");
            assert_eq!(ahead, b.fetch(pc).ok(), "{pc:#x}");
        }
    }
    /// EX265: what moves the code versions (`Bus::page_versions`) and what leaves them alone.
    #[test]
    fn code_versions_move_with_every_write_that_can_change_fetched_code() {
        use crate::cache::{CACHE_BASE, FLASH_MMU, FLASH_VADDR};
        let mut b = S31Bus::new();
        let ver = |b: &mut S31Bus, pc: u32| { let i = b.code_page(pc); b.page_versions()[i as usize] };
        let pc = SRAM_BASE + 0x1000;
        let moves = |b: &mut S31Bus, pc: u32, f: &mut dyn FnMut(&mut S31Bus)| { let v = ver(b, pc); f(b); ver(b, pc) != v };
        assert!(moves(&mut b, pc, &mut |b| b.write32(pc + 8, 1).unwrap()), "a store on the page");
        assert!(moves(&mut b, pc, &mut |b| b.write8(pc + 0x100, 1).unwrap()), "a store in the first bytes of the next page");
        assert!(!moves(&mut b, pc, &mut |b| b.write32(pc + 0x400, 1).unwrap()), "a store elsewhere");
        assert!(moves(&mut b, pc, &mut |b| { let mut d = UsbDma { sram: &mut b.sram, lp: &mut b.lp, ver: &mut b.code_ver }; esp_periph::sdmmc::SdmmcMemory::write(&mut d, pc + 4, &[1, 2]).unwrap(); }), "a DMA write");
        assert!(moves(&mut b, pc, &mut |b| b.invalidate_code()), "loading");
        assert!(moves(&mut b, pc, &mut |b| b.write32(0x20706020, 1).unwrap()), "an APM write");
        assert!(moves(&mut b, FLASH_VADDR, &mut |b| b.write32(FLASH_MMU + 0x380, 1).unwrap()), "a flash MMU write");
        assert!(!moves(&mut b, FLASH_VADDR, &mut |b| b.write32(CACHE_BASE + 0xa0, 1).unwrap()), "cache maintenance");
        assert!(!moves(&mut b, FLASH_VADDR, &mut |b| b.write32(pc, 1).unwrap()), "an SRAM store");
        assert_eq!(b.code_page(0x1000_0000), u32::MAX, "no version outside code memory");
    }
    #[test]
    fn uart_uses_s31_fifo_and_reset_fields() {
        let mut b = S31Bus::new(); b.periph.uart0.host_input(b"RX");
        assert_eq!(b.read32(UART0_BASE + 0x1c).unwrap() & 0xff, 2);
        assert_eq!(b.read32(UART0_BASE), Ok(b'R' as u32));
        b.write32(UART0_BASE + 0x20, 1 << 17).unwrap();
        assert_eq!(b.read32(UART0_BASE + 0x1c).unwrap() & 0xff, 1);
        b.write32(UART0_BASE + 0x20, 1 << 22).unwrap();
        assert_eq!(b.read32(UART0_BASE + 0x1c).unwrap() & 0xff, 0);
        assert_eq!(b.fetch(UART0_BASE), Err(Fault::Unmapped));
    }
    #[test]
    fn clic_byte_lanes_are_hart_local_and_undocumented_remote_alias_faults() {
        let mut b = S31Bus::new(); let ctrl = CLIC_BASE + 0x1044;
        b.write8(ctrl + 1, 1).unwrap(); b.write8(ctrl + 2, 1).unwrap(); b.write8(ctrl + 3, 0x3f).unwrap();
        assert_eq!(b.read32(ctrl), Ok(0x3fc1_0100));
        assert_eq!(b.read8(ctrl + 1), Ok(1)); assert_eq!(b.read16(ctrl + 2), Ok(0x3fc1));
        assert_eq!(b.read32(ctrl + 0x1_0000), Err(Fault::Unmapped));
        b.cores.write(crate::core_control::CTRL1, 3).unwrap(); b.set_hart(1);
        assert_eq!(b.read32(ctrl), Ok(0x1fc0_0000)); b.write8(ctrl + 3, 0x7f).unwrap();
        assert_eq!(b.read8(ctrl + 3), Ok(0x7f)); b.set_hart(0); assert_eq!(b.read8(ctrl + 3), Ok(0x3f));
        assert_eq!(b.write16(ctrl + 1, 0), Err(Fault::Misaligned));
        assert_eq!(b.read32(CLIC_BASE + 8), Err(Fault::Unmapped)); // S31 threshold lives in CSR 0x347.
        assert_eq!(b.read32(CLIC_BASE + 0x10c0), Err(Fault::Unmapped));
        assert_eq!(b.read32(CLIC_BASE + 0x2_0000), Err(Fault::Unmapped));
    }
    #[test]
    fn matrix_source_status_and_reset_cause_use_documented_addresses() {
        let mut b = S31Bus::new();
        b.write32(UART0_BASE + 0x24, 1).unwrap(); b.write32(UART0_BASE + 0xc, 1).unwrap(); b.periph.uart0.host_input(b"A");
        assert_eq!(b.read32(MATRIX_BASE + 0x2a8), Ok(1 << 9));
        b.write32(MATRIX_BASE + 0x24, 0x211).unwrap();
        assert_eq!(b.read32(MATRIX_BASE + 0x24), Ok(0x211)); assert_eq!(b.read32(MATRIX_BASE + 0x824), Ok(0));
        assert_eq!(b.read8(MATRIX_BASE), Err(Fault::Misaligned)); assert_eq!(b.read32(MATRIX_BASE + 0x2a4), Ok(0)); assert!(b.unmodelled.contains_key(&(MATRIX_BASE + 0x2a4)));
        assert_eq!(b.read32(RESET_CAUSE0), Ok(2)); b.write32(RESET_CAUSE0, 1 << 30).unwrap();
        assert_eq!(b.read32(RESET_CAUSE0), Ok(0)); assert_eq!(b.read32(RESET_CAUSE1), Ok(2));
    }
    #[test]
    fn successful_cross_hart_stores_break_the_conservative_reservation_set() {
        let mut b = S31Bus::new(); let addr = SRAM_BASE + 64;
        b.write32(addr, 0x12345678).unwrap(); b.reserve(addr);
        b.set_hart(1); b.write8(addr + 1, 0x56).unwrap(); b.set_hart(0);
        assert!(!b.reservation_held(addr)); assert_eq!(b.read32(addr), Ok(0x12345678)); // Same-value write still breaks it.
        b.reserve(addr); b.set_hart(1); b.reserve(addr); b.set_hart(0);
        assert!(b.reservation_held(addr)); assert!(!b.reservation_held(addr));
        b.set_hart(1); assert!(b.reservation_held(addr));
        b.reserve(addr); b.set_hart(0); b.write32(addr + 16, 0).unwrap(); b.set_hart(1);
        assert!(!b.reservation_held(addr)); // Legal larger set: aliases cannot spuriously succeed.
        b.reserve(addr); assert_eq!(b.write32(0, 0), Err(Fault::Unmapped)); assert!(b.reservation_held(addr));
    }

    #[test]
    fn a_partial_dma_write_to_psram_still_moves_code_versions() {
        use crate::cache::{PSRAM_MMU, PSRAM_VADDR};
        let mut b = S31Bus::new(); b.set_psram_size(2 * 65536).unwrap();
        b.cache.write_register(PSRAM_MMU + 0x380, 0).unwrap(); b.cache.write_register(PSRAM_MMU + 0x37c, 0xc00).unwrap(); // vpage 0 -> ppage 0; vpage 1 unmapped
        let a = PSRAM_VADDR + 65536 - 4;
        let phys = b.cache.psram_phys(a).unwrap();
        let before = b.code_ver[PSRAM_CODE + (phys >> CODE_PAGE_SHIFT)];
        let r = { let mut m = Dma2dMem { mem: UsbDma { sram: &mut b.sram, lp: &mut b.lp, ver: &mut b.code_ver }, cache: &mut b.cache };
            esp_periph::sdmmc::SdmmcMemory::write(&mut m, a, &[0x13; 8]) };
        assert!(r.is_err());
        assert_eq!(b.cache.psram_bytes_mut()[phys], 0x13, "the first page was written");
        assert_ne!(b.code_ver[PSRAM_CODE + (phys >> CODE_PAGE_SHIFT)], before, "a written page must move its version");
    }

    /// TWAI FD0/FD1 at their sourced bases (IDF v6.1 reg_base.h DR_REG_TWAIFD0_BASE
    /// 0x2039_4000 / DR_REG_TWAIFD1_BASE 0x2039_5000): PCR-gated MMIO, the HAL
    /// init/start sequence, an ILBP loopback FD frame read back through RX_DATA, a
    /// normal-mode TX drained through the model's `take_tx` seam, and a peer frame
    /// injected into FD1 through `receive` (the host-ABI seam shape), with the
    /// controller interrupt sources 18/20 published through `peripheral_irqs`.
    #[test]
    fn twai_fd_both_controllers_mmio_loopback_tx_and_peer_rx() {
        use emu_core::Bus as _;
        use esp_periph::twai::{dlc2len_fd, CanFrame};
        const T0: u32 = 0x2039_4000;
        const T1: u32 = 0x2039_5000;
        let mut b = S31Bus::new();
        // Unclocked: the block refuses (read back as 0 and counted), as the systimer
        // block does when its APB gate is clear.
        assert_eq!(b.read32(T0), Ok(0));
        assert_eq!(b.refused.get(&T0), Some(&(1, 0)));
        b.write32(TWAI0_CLOCK, 0b1001).unwrap();
        b.write32(TWAI1_CLOCK, 0b1001).unwrap();
        assert_eq!(b.read32(T0), Ok(0x0204_cafd), "TWAIFD0 DEVICE_ID, ver 2.4");
        assert_eq!(b.read32(T1), Ok(0x0204_cafd), "TWAIFD1 DEVICE_ID, ver 2.4");
        // HAL init+start on FD0 in loopback (ILBP): RST pulse, mode, enables, timing, ENA.
        let mode_ilbp = (1 << 3) | (1 << 4) | (1 << 9) | (1 << 21); // AFM|FDE|RXBAM|ILBP
        b.write32(T0 + 0x04, 1).unwrap(); // RST
        b.write32(T0 + 0x04, mode_ilbp).unwrap();
        b.write32(T0 + 0x14, 0xfff).unwrap(); // INT_ENA_SET: every INT_STAT bit
        b.write32(T0 + 0x24, 3 | 8 << 7 | 4 << 13 | 5 << 19 | 2 << 27).unwrap(); // BTR
        b.write32(T0 + 0x28, 1 | 1 << 7 | 1 << 13 | 5 << 19 | 1 << 27).unwrap(); // BTR_FD
        b.write32(T0 + 0x04, mode_ilbp | (1 << 22)).unwrap(); // ENA
        assert_ne!(b.read32(T0 + 0x10).unwrap() & (1 << 4), 0, "FCSI latched on enable");
        assert_eq!(b.periph.twai[0].fd.bitrate_hz(80_000_000), 1_000_000);
        // Stage a 20-byte FD frame (DLC 11) in TXT buffer 0 and issue READY.
        let mut data = [0u8; 64];
        for (i, x) in data.iter_mut().take(20).enumerate() { *x = (i * 3 + 5) as u8; }
        b.write32(T0 + 0x100, 11 | (1 << 7) | (1 << 9)).unwrap(); // format: DLC|FDF|BRS
        b.write32(T0 + 0x104, 0x123 << 18).unwrap(); // identifier word, std <<18
        for i in 0..5 {
            let k = i as usize;
            b.write32(T0 + 0x110 + 4 * i, u32::from_le_bytes(data[4 * k..4 * k + 4].try_into().unwrap())).unwrap();
        }
        b.write32(T0 + 0x74, 2 | (1 << 8)).unwrap(); // TX_COMMAND: TXCR | TXT buffer 0 READY
        assert!(b.periph.twai[0].fd.take_tx().is_empty(), "loopback never reaches the wire");
        let stat = b.read32(T0 + 0x10).unwrap();
        assert_ne!(stat & 1, 0, "RXI latched");
        assert_ne!(stat & (1 << 1), 0, "TXI latched");
        assert_ne!(stat & (1 << 10), 0, "RBNEI latched");
        assert_eq!((b.read32(T0 + 0x68).unwrap() >> 4) & 0x7ff, 1, "RXFRC counts the looped frame");
        assert!(b.peripheral_irqs().sources().contains(&(crate::interrupts::TWAI0_SOURCE, true)));
        // Read the frame back word-by-word from RX_DATA (auto-advance under RXBAM).
        let w0 = b.read32(T0 + 0x6c).unwrap();
        assert_eq!(w0 & 0xf, 11, "FD DLC on the format word");
        assert_eq!(usize::from(dlc2len_fd((w0 & 0xf) as u8)), 20);
        let mut words = vec![w0];
        for _ in 0..((w0 >> 11) & 0x1f) { words.push(b.read32(T0 + 0x6c).unwrap()); }
        assert_eq!((words[1] >> 18) & 0x7ff, 0x123, "identifier round-trips");
        let mut got = [0u8; 20];
        for i in 0..5 { got[4 * i..4 * i + 4].copy_from_slice(&words[4 + i].to_le_bytes()); }
        assert_eq!(&got, &data[..20], "payload round-trips through the RX FIFO");
        b.write32(T0 + 0x10, stat).unwrap(); // W1C the latched bits
        // FD1 started normally: a classic frame TX leaves through take_tx, and a peer
        // frame injected through receive() is read back by the guest.
        let mode = (1 << 3) | (1 << 4) | (1 << 9);
        b.write32(T1 + 0x04, 1).unwrap();
        b.write32(T1 + 0x04, mode).unwrap();
        b.write32(T1 + 0x14, 0xfff).unwrap();
        b.write32(T1 + 0x04, mode | (1 << 22)).unwrap();
        let peer = CanFrame::new(0x7df, false, &[0x02, 0x01, 0x0c]);
        assert!(b.periph.twai[1].fd.receive(&peer), "peer seam delivers to the started FD1");
        assert!(b.peripheral_irqs().sources().contains(&(crate::interrupts::TWAI1_SOURCE, true)));
        let p0 = b.read32(T1 + 0x6c).unwrap();
        assert_eq!((p0 >> 11) & 0x1f, 4, "classic 3-byte frame: 4 header words + 1 data word - 1");
        b.write32(T1 + 0x0c, 1 << 2).unwrap(); // COMMAND.RRB flushes the rest
        assert_eq!((b.read32(T1 + 0x68).unwrap() >> 4) & 0x7ff, 0);
        // Normal-mode TX on FD1 goes onto the bus.
        b.write32(T1 + 0x100, 3).unwrap(); // format: DLC 3, classic std
        b.write32(T1 + 0x104, 0x100 << 18).unwrap();
        b.write32(T1 + 0x110, u32::from_le_bytes([1, 2, 3, 0])).unwrap();
        b.write32(T1 + 0x74, 2 | (1 << 8)).unwrap();
        assert_eq!(b.periph.twai[1].fd.take_tx(), vec![CanFrame::new(0x100, false, &[1, 2, 3])]);
    }

    /// PARLIO TX at DR_REG_PARL_IO_BASE 0x2038_e000 (IDF v6.1 parl_io_reg.h): a
    /// staged 2-byte payload on an 8-bit bus completes at the TX_START write,
    /// latches TX_EOF, and raises source 118. Config/status reads are served
    /// with the TX clock gated (the driver polls ST clock-off), so this test
    /// needs no clock word for the VERSION read; DMA staging is covered by
    /// `parlio_tx_dma_stages_fifo_and_eofs_in_dma_eof_mode` below.
    #[test]
    fn parlio_tx_mmio_start_completes_and_raises_eof() {
        use emu_core::Bus as _;
        const P: u32 = 0x2038_e000;
        let mut b = S31Bus::new();
        assert_eq!(b.read32(P + 0x3fc), Ok(37_786_160), "VERSION reads with the TX clock gated");
        // PARLIO_TX_CTRL0: CLK_EN bit 4, XTAL source, DIV_NUM 9 -> 40 MHz / 10.
        b.write32(PARLIO_TX_CLOCK, (1 << 4) | (9 << 5)).unwrap();
        assert_eq!(b.periph.parlio.clock_read(), (1 << 4) | (9 << 5));
        assert_eq!(b.read32(P + 0x3fc), Ok(37_786_160), "VERSION.DATE default");
        b.write32(P + 0x10, (16 << 9) | (3 << 29)).unwrap(); // BITLEN 16, 8-bit bus
        b.write32(P + 0x28, 1 << 2).unwrap(); // INT_ENA.TX_EOF
        b.periph.parlio.tx().fifo.extend([0x12, 0x87]);
        assert_eq!(b.read32(P + 0x24), Ok(1 << 31), "ST.TX_READY with staged bytes");
        b.write32(P + 0x14, 1 << 31).unwrap(); // TX_START_CFG.TX_START
        assert_eq!(b.periph.parlio.tx().done.take(), Some(vec![0x12, 0x87]));
        assert_eq!(b.read32(P + 0x2c), Ok(1 << 2), "INT_RAW.TX_EOF latched");
        assert_eq!(b.read32(P + 0x30), Ok(1 << 2), "INT_ST = raw & ena");
        assert!(b.peripheral_irqs().sources().contains(&(crate::interrupts::PARLIO_TX_SOURCE, true)));
        b.write32(P + 0x34, 1 << 2).unwrap(); // INT_CLR.TX_EOF
        assert_eq!(b.read32(P + 0x2c), Ok(0));
        assert!(!b.peripheral_irqs().parlio_tx);
        // RST_EN in the clock word resets the unit (staged bytes dropped).
        b.periph.parlio.tx().fifo.push_back(7);
        b.write32(PARLIO_TX_CLOCK, (1 << 4) | 1).unwrap();
        assert_eq!(b.read32(P + 0x24), Ok(0));
    }

    /// PARLIO TX DMA staging through the AXI-GDMA OUT channel on trigger 3
    /// (SOC_GDMA_TRIG_PERIPH_PARLIO0, IDF v6.1 esp_hal_dma esp32s31
    /// gdma_channel.h:30, AXI bus :62), mirroring the C6
    /// `parlio_start_write_completes_staged_payload` bus test and the IDF
    /// `parlio_tx_do_transaction` order (parlio_tx.c:504-557): clock reset
    /// pulse, mount, clock gated off, FIFO reset, DMA-EOF condition,
    /// `gdma_start`, TX_READY spin, TX_START, clock back on. The fixture
    /// payload is {0xA5,0x3C,0xFF,0x00} on an 8-bit bus.
    #[test]
    fn parlio_tx_dma_stages_fifo_and_eofs_in_dma_eof_mode() {
        use emu_core::Bus as _;
        const P: u32 = 0x2038_e000;
        let mut b = S31Bus::new();
        // Unit creation: clock on (XTAL, DIV_NUM 9 -> 4 MHz), 8-bit bus, TX_EOF irq.
        b.write32(PARLIO_TX_CLOCK, (1 << 4) | (9 << 5)).unwrap();
        b.write32(P + 0x10, 3 << 29).unwrap(); // TX_BUS_WID_SEL 3 = 8-bit bus
        b.write32(P + 0x28, 1 << 2).unwrap(); // INT_ENA.TX_EOF
        // Descriptor (owner, suc_eof, len=size=4) and payload in SRAM.
        let (desc, buf) = (SRAM_BASE + 0x1000, SRAM_BASE + 0x2000);
        b.write32(desc, (1 << 31) | (1 << 30) | (4 << 12) | 4).unwrap();
        b.write32(desc + 4, buf).unwrap();
        b.write32(desc + 8, 0).unwrap();
        b.write32(buf, 0x00ff_3ca5).unwrap(); // bytes A5 3C FF 00
        // parlio_ll_tx_reset_clock: RST_EN pulse, CLK_EN kept.
        b.write32(PARLIO_TX_CLOCK, (1 << 4) | (9 << 5) | 1).unwrap();
        b.write32(PARLIO_TX_CLOCK, (1 << 4) | (9 << 5)).unwrap();
        // EOF condition DMA_EOF (TX_GENRL_CFG bit 13), then the core clock is gated.
        b.write32(P + 0x18, 1 << 13).unwrap();
        b.write32(PARLIO_TX_CLOCK, 9 << 5).unwrap();
        // parlio_ll_tx_reset_fifo SRST pulse with the clock gated off.
        b.write32(P + 0x1c, 1 << 30).unwrap();
        b.write32(P + 0x1c, 0).unwrap();
        // gdma_start on the AXI-GDMA OUT channel bound to PARLIO (trigger 3):
        // PERI_SEL, LINK2 head address, LINK1 START (axi.rs layout, OUT ch0).
        let outb = AXI_DMA + 0x138;
        b.write32(outb + 0x44, 3).unwrap();
        b.write32(outb + 0x24, desc).unwrap();
        b.write32(outb + 0x20, 1 << 1).unwrap();
        assert_eq!(b.periph.parlio.tx().fifo.iter().copied().collect::<Vec<_>>(), vec![0xA5, 0x3C, 0xFF, 0x00],
            "AXI-GDMA OUT trigger-3 gather stages the PARLIO TX FIFO");
        // The driver's TX_READY spin (parlio_tx.c:539) sees the staged FIFO
        // even while the TX core clock is gated.
        assert_eq!(b.read32(P + 0x24), Ok(1 << 31), "ST.TX_READY with DMA-staged bytes, clock gated");
        // parlio_ll_tx_start, then the core clock back on (parlio_tx.c:541-544).
        b.write32(P + 0x14, 1 << 31).unwrap();
        assert!(b.periph.parlio.tx().done.is_none(), "no completion while the TX clock is gated");
        b.write32(PARLIO_TX_CLOCK, (1 << 4) | (9 << 5)).unwrap();
        assert_eq!(b.periph.parlio.tx().done.take(), Some(vec![0xA5, 0x3C, 0xFF, 0x00]),
            "DMA-EOF completion unpacks the staged payload");
        assert_eq!(b.read32(P + 0x2c), Ok(1 << 2), "INT_RAW.TX_EOF latched");
        assert!(b.peripheral_irqs().sources().contains(&(crate::interrupts::PARLIO_TX_SOURCE, true)));
        let c = &b.axi_dma.gdma.out[0];
        assert!(!c.running, "the OUT chain ended at the SUC_EOF descriptor");
        assert_eq!(c.int_raw & 0b1011, 0b1011, "OUT_DONE|OUT_EOF|OUT_TOTAL_EOF");
    }

    /// An AXI-GDMA OUT channel bound to another trigger (here SHA, trigger 5)
    /// must not stage the PARLIO FIFO (mirrors the C6 unrelated-channel test).
    #[test]
    fn unrelated_axi_channel_does_not_stage_parlio() {
        use emu_core::Bus as _;
        const P: u32 = 0x2038_e000;
        let mut b = S31Bus::new();
        b.write32(PARLIO_TX_CLOCK, (1 << 4) | (9 << 5)).unwrap();
        b.write32(P + 0x10, 3 << 29).unwrap();
        let (desc, buf) = (SRAM_BASE + 0x1000, SRAM_BASE + 0x2000);
        b.write32(desc, (1 << 31) | (1 << 30) | (4 << 12) | 4).unwrap();
        b.write32(desc + 4, buf).unwrap();
        b.write32(desc + 8, 0).unwrap();
        b.write32(buf, 0x00ff_3ca5).unwrap();
        let outb = AXI_DMA + 0x138;
        b.write32(outb + 0x44, 5).unwrap(); // SHA trigger, not PARLIO
        b.write32(outb + 0x24, desc).unwrap();
        b.write32(outb + 0x20, 1 << 1).unwrap();
        assert!(b.periph.parlio.tx().fifo.is_empty(), "no PARLIO staging from the SHA channel");
        assert!(b.periph.parlio.tx().done.is_none());
        assert!(b.axi_dma.gdma.out[0].running, "the unrelated channel is left running");
        assert_eq!(b.read32(P + 0x24), Ok(0), "ST.TX_READY stays clear");
    }

    /// ETM at DR_REG_SOC_ETM_BASE 0x2039_3000, mirroring the C6 `etm_tests`: a TG0
    /// alarm toggles GPIO0 an exact number of times, a systimer compare sets it, a
    /// GPIO rising edge captures the timer count, a disabled channel never fires,
    /// and an unmodelled (LEDC) channel is flagged once in `warned`.
    #[test]
    fn etm_alarm_toggles_gpio_systimer_sets_and_edge_captures() {
        use emu_core::Bus as _;
        const ETM: u32 = 0x2039_3000;
        const GPIO: u32 = crate::pads::GPIO_BASE;
        fn wire(b: &mut S31Bus, ch: u32, evt: u32, task: u32, enable: bool) {
            b.write32(ETM + 0x18 + 8 * ch, evt).unwrap();
            b.write32(ETM + 0x18 + 8 * ch + 4, task).unwrap();
            if enable {
                b.write32(ETM + 0x04, 1 << ch).unwrap();
            }
        }
        fn alarm_timer(b: &mut S31Bus) {
            // T0 from XTAL: Tn_CLK_EN both, APB gate on (periph.rs TimgS31 clock word).
            b.periph.timg[0].clock_write(0x121).unwrap();
            let t0 = 0x2058_0000u32;
            b.write32(t0 + 0x18, 0).unwrap();
            b.write32(t0 + 0x20, 1).unwrap(); // prescale 1 (divider 2)
            b.write32(t0 + 0x10, 2).unwrap(); // alarm at 2 ticks
            b.write32(t0 + 0x14, 0).unwrap();
            // EN|INCREASE|AUTORELOAD|DIVIDER=1 (divides by 2)|ALARM_EN (timg.rs Timer::step).
            b.write32(t0, (1 << 31) | (1 << 30) | (1 << 29) | (1 << 13) | (1 << 10)).unwrap();
        }
        // TG0 T0 alarm (evt 73) -> GPIO0 toggle (task 17): one toggle per alarm.
        let mut b = S31Bus::new();
        b.write32(ETM_CLOCK, (1 << 1) | (1 << 6)).unwrap();
        alarm_timer(&mut b);
        wire(&mut b, 0, 73, 17, true);
        // 2 ticks/alarm * divider 2 at XTAL 40 MHz = 32 cycles at 320 MHz per alarm.
        b.periph.timg[0].advance_cpu(32, 320_000_000, 0);
        assert!(b.etm_dispatch());
        assert_eq!(b.read32(GPIO + 4).unwrap() & 1, 1, "first alarm toggled GPIO0 high");
        b.periph.timg[0].advance_cpu(32, 320_000_000, 0);
        b.etm_dispatch();
        assert_eq!(b.read32(GPIO + 4).unwrap() & 1, 0, "second alarm toggled it back");
        // Disabled channels: ch1 wired but never enabled, and ch0 now disabled too.
        wire(&mut b, 1, 73, 17, false);
        b.write32(ETM + 0x08, 1).unwrap(); // CH_ENA_AD0_CLR bit 0
        b.periph.timg[0].advance_cpu(32, 320_000_000, 0);
        assert!(!b.etm_dispatch(), "disabled channel does not fire");
        assert_eq!(b.read32(GPIO + 4).unwrap() & 1, 0);
        // Systimer compare 0 (evt 77) -> GPIO0 set (task 1).
        wire(&mut b, 2, 77, 1, true);
        b.write32(SYSTIMER_CLOCK, 0x11).unwrap();
        b.write32(0x2039_9000, 0x4100_0000).unwrap();
        b.write32(0x2039_9000 + 0x20, 4).unwrap();
        b.write32(0x2039_9000 + 0x50, 1).unwrap(); // COMP0_LOAD
        b.periph.systimer.advance_cpu(80, 320_000_000, 0, [false; 2]);
        b.etm_dispatch();
        assert_eq!(b.read32(GPIO + 4).unwrap() & 1, 1, "systimer compare set GPIO0");
        // GPIO0 rising edge (evt 1) -> TG0 capture T0 (task 165).
        wire(&mut b, 3, 1, 165, true);
        b.periph.timg[0].advance_cpu(16, 320_000_000, 0); // two XTAL ticks = one count step
        let count = b.periph.timg[0].timers.t[0].count;
        assert_ne!(count, 0);
        b.write32(crate::pads::IO_MUX_BASE, 1 << 9).unwrap(); // pin 0: GPIO input enabled
        b.pads.set_input(0, Some(true)).unwrap();
        b.etm_dispatch();
        assert_eq!(b.periph.timg[0].timers.t[0].latch, count, "capture read the count of that round");
        // Unmodelled PDMA FIFO-empty event (290) is flagged once; a modelled pair stays quiet.
        wire(&mut b, 5, 290, 17, true);
        assert_eq!(b.periph.etm.etm.warned >> 5 & 1, 1);
        assert_eq!(b.periph.etm.etm.warned & 1, 0);
    }

    /// MCPWM0 events (soc_etm_source.h:91 TEZ 83, :103 OP0_TEA 95) into GPIO tasks, and
    /// the OP-TEA -> TIMER0_SYN task (188): timer0 up-counts at pin1... period 100,
    /// prescale 10 from XTAL 40 MHz (wrap = 1000 phase units = 8000 cycles at 320 MHz);
    /// operator-0 compare A = 50 crosses at phase 500.
    #[test]
    fn etm_mcpwm_cmp_sets_and_syncs_tez_toggles() {
        use emu_core::Bus as _;
        const ETM: u32 = 0x2039_3000;
        const GPIO: u32 = crate::pads::GPIO_BASE;
        const PWM0: u32 = crate::counters::MCPWM[0];
        fn wire(b: &mut S31Bus, ch: u32, evt: u32, task: u32) {
            b.write32(ETM + 0x18 + 8 * ch, evt).unwrap();
            b.write32(ETM + 0x18 + 8 * ch + 4, task).unwrap();
            b.write32(ETM + 0x04, 1 << ch).unwrap();
        }
        let mut b = S31Bus::new();
        b.write32(ETM_CLOCK, (1 << 1) | (1 << 6)).unwrap();
        // Clock the group from XTAL (PCR word shape: APB_CLK_EN | CLK_EN, src sel 0).
        b.mcpwm[0].sync_clock((1 << 5) | 1, 40_000_000);
        // Guest offsets map to model +4 (counters.rs): CFG0 period/prescale, CFG1 start.
        b.write32(PWM0 + 0x108, 1 | (1 << 2)).unwrap(); // UPDATE_CFG: en + oper0 en
        b.write32(PWM0 + 0x3c, 50).unwrap(); // CMPR0_A (latches: method 0 = immediate)
        b.write32(PWM0, (99 << 8) | 9).unwrap(); // TIMER0_CFG0: period 100, prescale 10
        b.write32(PWM0 + 4, 2 | (1 << 3)).unwrap(); // TIMER0_CFG1: up-count, start
        wire(&mut b, 0, 95, 2); // MCPWM0 OP0 TEA -> GPIO1 set
        wire(&mut b, 1, 83, 17); // MCPWM0 TIMER0 TEZ -> GPIO0 toggle
        wire(&mut b, 2, 95, 188); // MCPWM0 OP0 TEA -> TIMER0 sync
        // Half a period: compare crosses once (phase 500), sync restarts the phase.
        b.mcpwm[0].advance(4_000, 320_000_000);
        assert!(b.etm_dispatch());
        assert_eq!(b.read32(GPIO + 4).unwrap() & 2, 2, "compare set GPIO1");
        assert_eq!(b.read32(GPIO + 4).unwrap() & 1, 0, "no wrap yet");
        // Another half period from the synced zero: compare again, still no TEZ — the
        // sync task, not luck, kept the timer from wrapping.
        b.mcpwm[0].advance(4_000, 320_000_000);
        b.etm_dispatch();
        assert_eq!(b.read32(GPIO + 4).unwrap() & 1, 0, "sync restarted the phase: no TEZ");
        // A full period from sync: exactly one TEZ toggle, one compare, one more sync.
        b.mcpwm[0].advance(8_000, 320_000_000);
        b.etm_dispatch();
        assert_eq!(b.read32(GPIO + 4).unwrap() & 1, 1, "one TEZ toggled GPIO0 high");
        b.mcpwm[0].advance(8_000, 320_000_000);
        b.etm_dispatch();
        assert_eq!(b.read32(GPIO + 4).unwrap() & 1, 0, "second TEZ toggled it back");
        assert_eq!(b.read32(GPIO + 4).unwrap() & 2, 2, "GPIO1 stayed set");
    }

    /// MCPWM GEN_STOP (task 187, soc_etm_source.h:593): a TEZ event wired to it
    /// freezes TIMER0 counting (S31 TRM Table 31.3-8: all timers stop, outputs
    /// unchanged) — no further TEZ fires until a guest CFG1 start write.
    #[test]
    fn etm_mcpwm_gen_stop_freezes_timer_until_restart() {
        use emu_core::Bus as _;
        const ETM: u32 = 0x2039_3000;
        const GPIO: u32 = crate::pads::GPIO_BASE;
        const PWM0: u32 = crate::counters::MCPWM[0];
        fn wire(b: &mut S31Bus, ch: u32, evt: u32, task: u32) {
            b.write32(ETM + 0x18 + 8 * ch, evt).unwrap();
            b.write32(ETM + 0x18 + 8 * ch + 4, task).unwrap();
            b.write32(ETM + 0x04, 1 << ch).unwrap();
        }
        let mut b = S31Bus::new();
        b.write32(ETM_CLOCK, (1 << 1) | (1 << 6)).unwrap();
        b.mcpwm[0].sync_clock((1 << 5) | 1, 40_000_000);
        b.write32(PWM0 + 0x108, 1 | (1 << 2)).unwrap();
        b.write32(PWM0, (99 << 8) | 9).unwrap(); // period 100, prescale 10
        b.write32(PWM0 + 4, 2 | (1 << 3)).unwrap(); // CFG1: up-count, run-on start
        wire(&mut b, 0, 83, 17); // TIMER0 TEZ -> GPIO0 toggle
        wire(&mut b, 1, 83, 187); // TIMER0 TEZ -> GEN_STOP
        b.mcpwm[0].advance(8_000, 320_000_000); // one wrap: TEZ toggles, then freezes
        assert!(b.etm_dispatch());
        assert_eq!(b.read32(GPIO + 4).unwrap() & 1, 1, "first TEZ toggled GPIO0");
        let frozen = b.read32(PWM0 + 0x0c).unwrap(); // TIMER0 counter (guest +0xc, counters.rs)
        b.mcpwm[0].advance(16_000, 320_000_000);
        assert!(!b.etm_dispatch(), "GEN_STOP froze the timer: no more TEZ");
        assert_eq!(b.read32(GPIO + 4).unwrap() & 1, 1);
        assert_eq!(b.read32(PWM0 + 0x0c).unwrap(), frozen, "counter value held");
        // Guest restart through the CFG1 start edge resumes counting.
        b.write32(PWM0 + 4, 1 << 3).unwrap();
        b.write32(PWM0 + 4, 2 | (1 << 3)).unwrap();
        b.mcpwm[0].advance(8_000, 320_000_000);
        b.etm_dispatch();
        assert_eq!(b.read32(GPIO + 4).unwrap() & 1, 0, "restarted timer wraps and toggles again");
    }

    /// MCPWM0 timer timestamps (wave 2): TEA (evt 89, soc_etm_source.h:97) / TEB (92,
    /// :100) toggle per crossing of TIMER0_CFG2/3 actives (25/75 of period 100), the
    /// one-shot mode-3 timer stops at the wrap (STOP evt 80, :88), TIMER0_A_UP (203,
    /// :609) latches a TEZ-method shadow, and TZ0_OST (194)/CLR0_OST (197)/CAP0 (200)
    /// tasks set their FH/CAP register bits. Wrap = 8000 cycles (prescale 10, XTAL).
    #[test]
    fn etm_mcpwm_timer_stop_tea_teb_and_up_tz_tasks() {
        use emu_core::Bus as _;
        const ETM: u32 = 0x2039_3000;
        const GPIO: u32 = crate::pads::GPIO_BASE;
        const PWM0: u32 = crate::counters::MCPWM[0];
        fn wire(b: &mut S31Bus, ch: u32, evt: u32, task: u32) {
            b.write32(ETM + 0x18 + 8 * ch, evt).unwrap();
            b.write32(ETM + 0x18 + 8 * ch + 4, task).unwrap();
            b.write32(ETM + 0x04, 1 << ch).unwrap();
        }
        fn fire_systimer(b: &mut S31Bus) {
            b.write32(0x2039_9000 + 0x50, 1).unwrap(); // COMP0_LOAD re-arm
            b.periph.systimer.advance_cpu(80, 320_000_000, 0, [false; 2]);
        }
        let mut b = S31Bus::new();
        b.write32(ETM_CLOCK, (1 << 1) | (1 << 6)).unwrap();
        b.mcpwm[0].sync_clock((1 << 5) | 1, 40_000_000);
        b.write32(PWM0 + 0x108, 1 | (1 << 2)).unwrap();
        b.write32(PWM0, (99 << 8) | 9).unwrap(); // period 100, prescale 10
        b.write32(PWM0 + 0x14c, 25).unwrap(); // TIMER0_CFG2 shadow A=25, immediate
        b.write32(PWM0 + 0x150, 75).unwrap(); // TIMER0_CFG3 shadow B=75, immediate
        b.write32(PWM0 + 4, 3 | (1 << 3)).unwrap(); // CFG1: mode 3 (stop at next TEZ), up-count
        wire(&mut b, 0, 89, 17); // TIMER0 TEA -> GPIO0 toggle
        wire(&mut b, 1, 92, 18); // TIMER0 TEB -> GPIO1 toggle
        wire(&mut b, 2, 80, 19); // TIMER0 STOP -> GPIO2 toggle
        b.mcpwm[0].advance(4_000, 320_000_000); // counter 50
        assert!(b.etm_dispatch());
        assert_eq!(b.read32(GPIO + 4).unwrap() & 7, 1, "TEA crossed 25 once; TEB/STOP not yet");
        b.mcpwm[0].advance(4_000, 320_000_000); // counter wraps and stops
        b.etm_dispatch();
        assert_eq!(b.read32(GPIO + 4).unwrap() & 7, 7, "TEB crossed 75, STOP at the wrap");
        assert_eq!(b.read32(PWM0 + 4).unwrap() & 7, 0, "one-shot mode cleared by the stop");
        b.mcpwm[0].advance(8_000, 320_000_000);
        assert!(!b.etm_dispatch(), "stopped timer counters nothing");
        assert_eq!(b.read32(GPIO + 4).unwrap() & 7, 7);
        // TIMER0_A_UP: shadow A=10 with TEZ method does not latch until the task.
        b.write32(SYSTIMER_CLOCK, 0x11).unwrap();
        b.write32(0x2039_9000, 0x4100_0000).unwrap();
        b.write32(0x2039_9000 + 0x20, 4).unwrap();
        b.write32(PWM0 + 0x14c, 10 | (1 << 16)).unwrap(); // A=10, upmethod TEZ
        wire(&mut b, 3, 77, 203); // systimer cmp0 -> TIMER0_A_UP
        fire_systimer(&mut b);
        b.etm_dispatch();
        b.write32(PWM0 + 4, 2 | (1 << 3)).unwrap(); // restart, mode 2 run-on
        b.mcpwm[0].advance(800, 320_000_000); // counter 10
        b.etm_dispatch();
        assert_eq!(b.read32(GPIO + 4).unwrap() & 1, 0, "A_UP latched 10: TEA toggles GPIO0 back off");
        // TZ0_OST / CLR0_OST / CAP0 tasks set their register bits on the next compare.
        wire(&mut b, 4, 77, 194);
        wire(&mut b, 5, 77, 197);
        wire(&mut b, 6, 77, 200);
        fire_systimer(&mut b);
        b.etm_dispatch();
        assert_ne!(b.read32(PWM0 + 0x68).unwrap() & (1 << 4), 0, "TZ_FORCE_OST toggled on");
        assert_ne!(b.read32(PWM0 + 0x68).unwrap() & 1, 0, "TZ_CLR_OST set");
        assert_ne!(b.read32(PWM0 + 0xec).unwrap() & (1 << 12), 0, "CAP0_SW set");
    }

    /// LEDC0 duty-change end (evt 26, soc_etm_source.h:34) toggles GPIO0 exactly once
    /// per ended fade, and systimer-compare-driven LEDC timer PAUSE (task 66) / RESUME
    /// (62) set/clear TIMER1_CONF.PAUSE (bit 23, ledc_reg.h:1020-1028).
    #[test]
    fn etm_ledc_duty_end_toggles_and_timer_pause_resume() {
        use emu_core::Bus as _;
        const ETM: u32 = 0x2039_3000;
        const GPIO: u32 = crate::pads::GPIO_BASE;
        const LEDC0: u32 = crate::ledc::BASE[0];
        fn wire(b: &mut S31Bus, ch: u32, evt: u32, task: u32) {
            b.write32(ETM + 0x18 + 8 * ch, evt).unwrap();
            b.write32(ETM + 0x18 + 8 * ch + 4, task).unwrap();
            b.write32(ETM + 0x04, 1 << ch).unwrap();
        }
        let mut b = S31Bus::new();
        b.write32(ETM_CLOCK, (1 << 1) | (1 << 6)).unwrap();
        // Timer 1: 8-bit, divider 800, channel 1 on it; one-step gamma fade (ledc.rs shape).
        b.write32(LEDC0 + 0xa8, 8 | (800 << 5)).unwrap();
        b.write32(LEDC0 + 0x14, 1 | (1 << 2)).unwrap();
        b.write32(LEDC0 + 0x14 + 8, 0).unwrap();
        b.write32(LEDC0 + 0x100 + 4, 1).unwrap(); // GAMMA_CONF ch1: 1 range
        b.write32(LEDC0 + 0x400 + 0x40, 1 | (19 << 1) | (1 << 11) | (1 << 21)).unwrap();
        b.write32(LEDC0 + 0x14 + 0xc, 1 << 31).unwrap(); // CONF1 DUTY_START
        wire(&mut b, 0, 26, 17); // LEDC0 duty-end ch1 -> GPIO0 toggle
        // Period at an 80 MHz source is 3200 CPU cycles; 19 periods end the one-step fade.
        assert!(b.ledc.groups[0].advance(19 * 3200, 80_000_000, 320_000_000));
        assert!(b.etm_dispatch());
        assert_eq!(b.read32(GPIO + 4).unwrap() & 1, 1, "duty end toggled GPIO0");
        b.etm_dispatch();
        assert_eq!(b.read32(GPIO + 4).unwrap() & 1, 1, "counter drained: no second toggle");
        // Systimer compare 0 -> LEDC0 TIMER1_PAUSE (task 66), then -> TIMER1_RESUME (62).
        wire(&mut b, 1, 77, 66);
        b.write32(SYSTIMER_CLOCK, 0x11).unwrap();
        b.write32(0x2039_9000, 0x4100_0000).unwrap();
        b.write32(0x2039_9000 + 0x20, 4).unwrap();
        b.write32(0x2039_9000 + 0x50, 1).unwrap(); // COMP0_LOAD
        b.periph.systimer.advance_cpu(80, 320_000_000, 0, [false; 2]);
        b.etm_dispatch();
        assert_ne!(b.read32(LEDC0 + 0xa8).unwrap() & (1 << 23), 0, "PAUSE set by the ETM task");
        b.write32(ETM + 0x08, 1 << 1).unwrap(); // disable the pause channel
        wire(&mut b, 2, 77, 62);
        b.write32(0x2039_9000 + 0x50, 1).unwrap(); // re-arm COMP0
        b.periph.systimer.advance_cpu(80, 320_000_000, 0, [false; 2]);
        b.etm_dispatch();
        assert_eq!(b.read32(LEDC0 + 0xa8).unwrap() & (1 << 23), 0, "RESUME cleared PAUSE");
    }

    /// LEDC0 timer 1 (wave 2): TIME_OVF (evt 42, soc_etm_source.h:50), TIMER1_CMP (46,
    /// :54) and OVF_CNT_PLS ch1 (34, :42) each toggle their pin exactly per count —
    /// one wrap per 3200 cycles, CMP=128 crossed once per wrap, OVF_NUM 2 pulsing on
    /// every third wrap.
    #[test]
    fn etm_ledc_timeovf_cmp_ovfpls_toggle() {
        use emu_core::Bus as _;
        const ETM: u32 = 0x2039_3000;
        const GPIO: u32 = crate::pads::GPIO_BASE;
        const LEDC0: u32 = crate::ledc::BASE[0];
        fn wire(b: &mut S31Bus, ch: u32, evt: u32, task: u32) {
            b.write32(ETM + 0x18 + 8 * ch, evt).unwrap();
            b.write32(ETM + 0x18 + 8 * ch + 4, task).unwrap();
            b.write32(ETM + 0x04, 1 << ch).unwrap();
        }
        let mut b = S31Bus::new();
        b.write32(ETM_CLOCK, (1 << 1) | (1 << 6)).unwrap();
        b.write32(LEDC0 + 0xa8, 8 | (800 << 5)).unwrap(); // timer 1: 8-bit, divider 800
        b.write32(LEDC0 + 0x14, 1 | (1 << 2) | (2 << 5) | (1 << 15)).unwrap(); // ch1: OVF_NUM 2, OVF_CNT_EN
        b.write32(LEDC0 + 0x144, 128).unwrap(); // TIMER1_CMP
        wire(&mut b, 0, 34, 17); // OVF_CNT_PLS ch1 -> GPIO0 toggle
        wire(&mut b, 1, 42, 18); // TIME_OVF timer1 -> GPIO1 toggle
        wire(&mut b, 2, 46, 19); // TIMER1_CMP -> GPIO2 toggle
        // One period: CMP and TIME_OVF fire once each; OVF_CNT_PLS not yet (1 of 3 wraps).
        b.ledc.groups[0].advance(3200, 80_000_000, 320_000_000);
        assert!(b.etm_dispatch());
        let out = b.read32(GPIO + 4).unwrap();
        assert_eq!(out & 1, 0, "no ovf pulse yet");
        assert_eq!(out & 2, 2, "one TIME_OVF toggled GPIO1");
        assert_eq!(out & 4, 4, "one CMP toggled GPIO2");
        // Two more periods: OVF_CNT_PLS fires on the third wrap; TIME_OVF/CMP toggle twice more.
        b.ledc.groups[0].advance(2 * 3200, 80_000_000, 320_000_000);
        b.etm_dispatch();
        let out = b.read32(GPIO + 4).unwrap();
        assert_eq!(out & 1, 1, "one OVF_CNT_PLS toggled GPIO0");
        assert_eq!(out & 2, 2, "three TIME_OVF toggles: GPIO1 high");
        assert_eq!(out & 4, 4, "three CMP toggles: GPIO2 high");
        b.etm_dispatch();
        assert_eq!(b.read32(GPIO + 4).unwrap() & 7, 7, "counters drained: no further toggles");
    }

    /// LEDC wave-2 tasks, systimer-driven: TIMER1_CAP (38, soc_etm_source.h:444)
    /// latches 128 at half period, SIG_OUT_DIS ch1 (42, :448) clears SIG_OUT_EN,
    /// OVF_CNT_RST ch1 (50, :456) restarts the overflow count (pulse on the third
    /// wrap after it, not the first), TIMER1_RES_UPDATE (26, :432) self-clears
    /// PARA_UP. A second bus runs GAMMA_PAUSE (78)/RESUME (86)/RESTART (70) over
    /// a three-step fade: pause holds the duty, resume steps it, restart rewinds.
    #[test]
    fn etm_ledc_tasks_cap_sigdis_ovfrst_gamma() {
        use emu_core::Bus as _;
        const ETM: u32 = 0x2039_3000;
        const LEDC0: u32 = crate::ledc::BASE[0];
        fn wire(b: &mut S31Bus, ch: u32, evt: u32, task: u32) {
            b.write32(ETM + 0x18 + 8 * ch, evt).unwrap();
            b.write32(ETM + 0x18 + 8 * ch + 4, task).unwrap();
            b.write32(ETM + 0x04, 1 << ch).unwrap();
        }
        fn systimer_setup(b: &mut S31Bus) {
            b.write32(SYSTIMER_CLOCK, 0x11).unwrap();
            b.write32(0x2039_9000, 0x4100_0000).unwrap();
            b.write32(0x2039_9000 + 0x20, 4).unwrap();
        }
        fn fire(b: &mut S31Bus) {
            b.write32(0x2039_9000 + 0x50, 1).unwrap();
            b.periph.systimer.advance_cpu(80, 320_000_000, 0, [false; 2]);
            b.etm_dispatch();
        }
        // CAP / SIG_OUT_DIS / OVF_CNT_RST / RES_UPDATE on timer 1, channel 1.
        let mut b = S31Bus::new();
        b.write32(ETM_CLOCK, (1 << 1) | (1 << 6)).unwrap();
        systimer_setup(&mut b);
        b.write32(LEDC0 + 0xa8, 8 | (800 << 5)).unwrap();
        b.write32(LEDC0 + 0x14, 1 | (1 << 2) | (2 << 5) | (1 << 15)).unwrap();
        b.ledc.groups[0].advance(4800, 80_000_000, 320_000_000); // counter 128, ovf_cnt 1
        wire(&mut b, 0, 77, 38);
        fire(&mut b);
        assert_eq!(b.read32(LEDC0 + 0x154).unwrap(), 128, "TIMER_CAP latched the counter");
        wire(&mut b, 1, 77, 42);
        fire(&mut b);
        assert_eq!(b.read32(LEDC0 + 0x14).unwrap() & (1 << 2), 0, "SIG_OUT_DIS cleared SIG_OUT_EN");
        b.ledc.groups[0].advance(3200, 80_000_000, 320_000_000); // ovf_cnt 2
        assert_eq!(b.ledc.groups[0].etm_ovf_fires[1], 0);
        wire(&mut b, 2, 77, 50);
        fire(&mut b);
        b.ledc.groups[0].advance(2 * 3200, 80_000_000, 320_000_000);
        assert_eq!(b.ledc.groups[0].etm_ovf_fires[1], 0, "ovf count restarted by the task");
        b.ledc.groups[0].advance(3200, 80_000_000, 320_000_000);
        assert_eq!(b.ledc.groups[0].etm_ovf_fires[1], 1, "third wrap after reset pulses");
        wire(&mut b, 3, 77, 26);
        fire(&mut b);
        let conf = b.read32(LEDC0 + 0xa8).unwrap();
        assert_eq!(conf & (1 << 26), 0, "RES_UPDATE PARA_UP self-cleared");
        assert_eq!(conf & 0x1f | (conf >> 5 & 0x3_ffff) << 5, 8 | (800 << 5), "timer params unchanged");

        // GAMMA pause/resume/restart over a 3-step fade on a fresh bus.
        let mut b = S31Bus::new();
        b.write32(ETM_CLOCK, (1 << 1) | (1 << 6)).unwrap();
        systimer_setup(&mut b);
        b.write32(LEDC0 + 0xa8, 8 | (800 << 5)).unwrap();
        b.write32(LEDC0 + 0x14, 1 | (1 << 2)).unwrap();
        b.write32(LEDC0 + 0x100 + 4, 1).unwrap();
        b.write32(LEDC0 + 0x400 + 0x40, 1 | (1 << 1) | (1 << 11) | (3 << 21)).unwrap();
        b.write32(LEDC0 + 0x14 + 0xc, 1 << 31).unwrap();
        b.ledc.groups[0].advance(3200, 80_000_000, 320_000_000);
        assert_eq!(b.read32(LEDC0 + 0x14 + 0x10).unwrap(), 1 << 4, "first fade step");
        wire(&mut b, 0, 77, 78); // GAMMA_PAUSE ch1
        fire(&mut b);
        b.ledc.groups[0].advance(4 * 3200, 80_000_000, 320_000_000);
        assert_eq!(b.read32(LEDC0 + 0x14 + 0x10).unwrap(), 1 << 4, "gamma pause holds the duty");
        wire(&mut b, 1, 77, 86); // GAMMA_RESUME ch1
        fire(&mut b);
        b.ledc.groups[0].advance(3200, 80_000_000, 320_000_000);
        assert_eq!(b.read32(LEDC0 + 0x14 + 0x10).unwrap(), 2 << 4, "resume steps again");
        wire(&mut b, 2, 77, 70); // GAMMA_RESTART ch1
        fire(&mut b);
        assert_eq!(b.read32(LEDC0 + 0x14 + 0x10).unwrap(), 0, "restart rewinds to DUTY");
        b.ledc.groups[0].advance(3 * 3200, 80_000_000, 320_000_000);
        assert_eq!(b.read32(LEDC0 + 0x14 + 0x10).unwrap(), 3 << 4, "restarted fade completes");
        assert_ne!(b.read32(LEDC0 + 0xc0).unwrap() & (1 << 5), 0, "duty-end raw bit raised");
    }

    /// LEDC DUTY_SCALE_UPDATE (task 30 for ch1, soc_etm_source.h:436; TRM §30.5):
    /// a systimer event restarts fade generation with the guest's newly
    /// programmed GAMMA_RAM scale after the first fade has ended.
    #[test]
    fn etm_ledc_duty_scale_update_restarts_with_new_scale() {
        use emu_core::Bus as _;
        const ETM: u32 = 0x2039_3000;
        const LEDC0: u32 = crate::ledc::BASE[0];
        fn wire(b: &mut S31Bus, ch: u32, evt: u32, task: u32) {
            b.write32(ETM + 0x18 + 8 * ch, evt).unwrap();
            b.write32(ETM + 0x18 + 8 * ch + 4, task).unwrap();
            b.write32(ETM + 0x04, 1 << ch).unwrap();
        }
        let mut b = S31Bus::new();
        b.write32(ETM_CLOCK, (1 << 1) | (1 << 6)).unwrap();
        b.write32(SYSTIMER_CLOCK, 0x11).unwrap();
        b.write32(0x2039_9000, 0x4100_0000).unwrap();
        b.write32(0x2039_9000 + 0x20, 4).unwrap();
        b.write32(LEDC0 + 0xa8, 8 | (800 << 5)).unwrap(); // timer1: 8-bit, 100 kHz
        b.write32(LEDC0 + 0x14, 1 | (1 << 2)).unwrap(); // ch1 on timer1, sig out
        b.write32(LEDC0 + 0x14 + 8, 0).unwrap(); // DUTY = 0
        b.write32(LEDC0 + 0x100 + 4, 1).unwrap();
        b.write32(LEDC0 + 0x400 + 0x40, 1 | (1 << 1) | (1 << 11) | (2 << 21)).unwrap();
        b.write32(LEDC0 + 0x14 + 0xc, 1 << 31).unwrap(); // DUTY_START
        b.ledc.groups[0].advance(2 * 3200, 80_000_000, 320_000_000);
        assert_eq!(b.read32(LEDC0 + 0x14 + 0x10).unwrap(), 2 << 4, "first fade (scale 1) ended");
        assert!(!b.ledc.groups[0].running());
        // New scale 10 x2 steps, then the ETM task (systimer cmp0 -> task 30).
        b.write32(LEDC0 + 0x400 + 0x40, 1 | (1 << 1) | (10 << 11) | (2 << 21)).unwrap();
        wire(&mut b, 0, 77, 30);
        b.write32(0x2039_9000 + 0x50, 1).unwrap();
        b.periph.systimer.advance_cpu(80, 320_000_000, 0, [false; 2]);
        b.etm_dispatch();
        assert!(b.ledc.groups[0].running(), "scale-update task restarted generation");
        assert_eq!(b.read32(LEDC0 + 0x14 + 0x10).unwrap(), 0, "restarted from DUTY");
        b.ledc.groups[0].advance(3200, 80_000_000, 320_000_000);
        assert_eq!(b.read32(LEDC0 + 0x14 + 0x10).unwrap(), 10 << 4, "new scale applies live");
    }

    /// PDMA-AXI: a systimer compare runs the OUT_START task (333, soc_etm_source.h:739)
    /// on channel 0; the SHA gather it enables then raises OUT_DONE (355) and
    /// OUT_TOTAL_EOF (361, :369) events that set/toggle GPIO exactly once.
    #[test]
    fn etm_axi_start_task_and_done_events() {
        use emu_core::Bus as _;
        use super::{AXI_DMA, SRAM_BASE};
        const ETM: u32 = 0x2039_3000;
        const GPIO: u32 = crate::pads::GPIO_BASE;
        const SHA: u32 = crate::sha::BASE;
        fn wire(b: &mut S31Bus, ch: u32, evt: u32, task: u32) {
            b.write32(ETM + 0x18 + 8 * ch, evt).unwrap();
            b.write32(ETM + 0x18 + 8 * ch + 4, task).unwrap();
            b.write32(ETM + 0x04, 1 << ch).unwrap();
        }
        let mut b = S31Bus::new();
        b.write32(ETM_CLOCK, (1 << 1) | (1 << 6)).unwrap();
        let outb = AXI_DMA + 0x138;
        let (src, desc) = (SRAM_BASE + 0x1000, SRAM_BASE + 0x3000);
        b.write32(desc, 1 << 31 | 1 << 30 | 128 << 12 | 128).unwrap();
        b.write32(desc + 4, src).unwrap();
        b.write32(desc + 8, 0).unwrap();
        b.write32(crate::sha::CLOCK, 0x45).unwrap();
        b.write32(SHA, 4).unwrap();
        b.write32(SHA + 0xc, 1).unwrap(); // BLOCK_NUM 1 (one 128-byte block)
        b.write32(outb + 0x44, 5).unwrap(); // PERI_SEL: SHA trigger
        b.write32(outb + 0x24, desc).unwrap(); // LINK2 only: not started yet
        assert_eq!(b.axi_dma.gdma.out_channel_for(5), None);
        wire(&mut b, 0, 361, 17); // AXI OUT_TOTAL_EOF ch0 -> GPIO0 toggle
        wire(&mut b, 1, 355, 2); // AXI OUT_DONE ch0 -> GPIO1 set
        wire(&mut b, 2, 77, 333); // systimer cmp0 -> AXI OUT_START ch0
        b.write32(SYSTIMER_CLOCK, 0x11).unwrap();
        b.write32(0x2039_9000, 0x4100_0000).unwrap();
        b.write32(0x2039_9000 + 0x20, 4).unwrap();
        b.write32(0x2039_9000 + 0x50, 1).unwrap(); // COMP0_LOAD
        b.periph.systimer.advance_cpu(80, 320_000_000, 0, [false; 2]);
        b.etm_dispatch();
        assert_eq!(b.axi_dma.gdma.out_channel_for(5), Some(0), "start task ran the LINK");
        b.write32(SHA + 0x1c, 1).unwrap(); // DMA_START: the gather completes
        assert_ne!(b.read32(outb).unwrap() & 8, 0, "OUT_TOTAL_EOF latched");
        assert_eq!(b.read32(GPIO + 4).unwrap() & 1, 0, "ETM has not dispatched yet");
        assert!(b.etm_dispatch());
        assert_eq!(b.read32(GPIO + 4).unwrap() & 1, 1, "TOTAL_EOF toggled GPIO0 once");
        assert_eq!(b.read32(GPIO + 4).unwrap() & 2, 2, "OUT_DONE set GPIO1");
        b.etm_dispatch();
        assert_eq!(b.read32(GPIO + 4).unwrap() & 1, 1, "counters drained: no second toggle");
    }

    /// PDMA-AHB IN_DONE (280, soc_etm_source.h:288) toggles GPIO0 once per filled
    /// descriptor, and SYSTIMER_TASK_CNT_UPD0 (356, :762) reloads unit 0 from LOAD.
    #[test]
    fn etm_ahb_in_done_and_systimer_cnt_upd() {
        use emu_core::Bus as _;
        use super::{Dma2dMem, SRAM_BASE};
        const ETM: u32 = 0x2039_3000;
        const GPIO: u32 = crate::pads::GPIO_BASE;
        fn wire(b: &mut S31Bus, ch: u32, evt: u32, task: u32) {
            b.write32(ETM + 0x18 + 8 * ch, evt).unwrap();
            b.write32(ETM + 0x18 + 8 * ch + 4, task).unwrap();
            b.write32(ETM + 0x04, 1 << ch).unwrap();
        }
        let mut b = S31Bus::new();
        b.write32(ETM_CLOCK, (1 << 1) | (1 << 6)).unwrap();
        wire(&mut b, 0, 280, 17); // AHB IN_DONE ch0 -> GPIO0 toggle
        let (desc, dst) = (SRAM_BASE + 0x3000, SRAM_BASE + 0x4000);
        b.write32(desc, (1 << 31) | 4).unwrap();
        b.write32(desc + 4, dst).unwrap();
        b.write32(desc + 8, 0).unwrap();
        b.ahb_dma.gdma.inp[0].desc = desc;
        b.ahb_dma.gdma.inp[0].running = true;
        let mut channel = b.ahb_dma.gdma.inp[0];
        let mut changed = false;
        {
            let mut mem = super::DmaBus(Dma2dMem { mem: super::UsbDma { sram: &mut b.sram, lp: &mut b.lp, ver: &mut b.code_ver }, cache: &mut b.cache });
            assert!(channel.receive(&mut mem, &[9, 8, 7, 6], Some(4), false, S31Bus::peripheral, &mut changed));
        }
        b.ahb_dma.gdma.inp[0] = channel;
        assert_eq!([b.read8(dst).unwrap(), b.read8(dst + 1).unwrap(), b.read8(dst + 2).unwrap(), b.read8(dst + 3).unwrap()], [9, 8, 7, 6]);
        assert!(b.etm_dispatch());
        assert_eq!(b.read32(GPIO + 4).unwrap() & 1, 1, "IN_DONE toggled GPIO0");
        b.etm_dispatch();
        assert_eq!(b.read32(GPIO + 4).unwrap() & 1, 1, "no second toggle");
        // Systimer compare 0 -> CNT_UPD0: unit 0 becomes its LOAD value (0x1234).
        wire(&mut b, 1, 77, 356);
        b.write32(SYSTIMER_CLOCK, 0x11).unwrap();
        b.write32(0x2039_9000, 0x4100_0000).unwrap();
        b.write32(0x2039_9000 + 0x10, 0x1234).unwrap(); // UNIT0_LOAD_LO
        b.write32(0x2039_9000 + 0x20, 4).unwrap();
        b.write32(0x2039_9000 + 0x50, 1).unwrap(); // COMP0_LOAD
        b.periph.systimer.advance_cpu(80, 320_000_000, 0, [false; 2]);
        b.etm_dispatch();
        assert_eq!(b.periph.systimer.st.unit[0], 0x1234, "CNT_UPD reloaded unit 0 from LOAD");
    }

    /// SARADC: each one-shot conversion step raises ADC1_DONE (254, soc_etm_source.h:262)
    /// exactly once; ADC2_DONE (255) sets a pin; the systimer-driven SAMPLE1 task (293)
    /// runs a conversion whose done event fires in the same dispatch, and STOP1 (295)
    /// clears CONTINUE_MODE_EN.
    #[test]
    fn etm_adc_done_toggles_and_sample_stop_tasks() {
        use emu_core::Bus as _;
        const ETM: u32 = 0x2039_3000;
        const GPIO: u32 = crate::pads::GPIO_BASE;
        const ADC: u32 = crate::analog_sensors::ADC_BASE;
        fn wire(b: &mut S31Bus, ch: u32, evt: u32, task: u32) {
            b.write32(ETM + 0x18 + 8 * ch, evt).unwrap();
            b.write32(ETM + 0x18 + 8 * ch + 4, task).unwrap();
            b.write32(ETM + 0x04, 1 << ch).unwrap();
        }
        let mut b = S31Bus::new();
        b.write32(ETM_CLOCK, (1 << 1) | (1 << 6)).unwrap();
        wire(&mut b, 0, 254, 17); // ADC1_DONE -> GPIO0 toggle
        wire(&mut b, 1, 255, 2); // ADC2_DONE -> GPIO1 set
        // One-shot ADC1 ch0 (analog_sensors.rs bus shape): pattern + SW trigger START.
        b.write32(ADC + 0x1c, 0).unwrap();
        b.write32(ADC, (1 << 23) | (2 << 2) | (1 << 1)).unwrap();
        assert_eq!(b.read32(GPIO + 4).unwrap() & 1, 0, "not dispatched yet");
        assert!(b.etm_dispatch());
        assert_eq!(b.read32(GPIO + 4).unwrap() & 1, 1, "one conversion, one toggle");
        b.write32(ADC, (1 << 23) | (2 << 2) | (1 << 1)).unwrap();
        b.etm_dispatch();
        assert_eq!(b.read32(GPIO + 4).unwrap() & 1, 0, "second conversion toggles back");
        // One-shot ADC2 ch0 sets GPIO1.
        b.write32(ADC + 0x2c, 0).unwrap();
        b.write32(ADC + 0x04, (1 << 23) | (2 << 2) | (1 << 1)).unwrap();
        b.etm_dispatch();
        assert_eq!(b.read32(GPIO + 4).unwrap() & 2, 2, "ADC2 done set GPIO1");
        // Systimer compare 0 -> SAMPLE1 task: a conversion runs and its done event
        // toggles GPIO0 in the same dispatch.
        wire(&mut b, 2, 77, 293);
        b.write32(ADC + 0x70, 1 << 31).unwrap(); // INT_CLR SAR1_DONE
        assert_eq!(b.read32(ADC + 0x68).unwrap() & (1 << 31), 0);
        b.write32(SYSTIMER_CLOCK, 0x11).unwrap();
        b.write32(0x2039_9000, 0x4100_0000).unwrap();
        b.write32(0x2039_9000 + 0x20, 4).unwrap();
        b.write32(0x2039_9000 + 0x50, 1).unwrap(); // COMP0_LOAD
        b.periph.systimer.advance_cpu(80, 320_000_000, 0, [false; 2]);
        b.etm_dispatch();
        assert_ne!(b.read32(ADC + 0x68).unwrap() & (1 << 31), 0, "SAMPLE task ran a conversion");
        assert_eq!(b.read32(GPIO + 4).unwrap() & 1, 1, "its done event toggled GPIO0");
        // Systimer compare 0 -> STOP1 task clears CONTINUE_MODE_EN (bit 25).
        b.write32(ADC, (1 << 25) | (2 << 2)).unwrap();
        assert_ne!(b.read32(ADC).unwrap() & (1 << 25), 0);
        b.write32(ETM + 0x08, 1 << 2).unwrap(); // disable the sample channel
        wire(&mut b, 3, 77, 295);
        b.write32(0x2039_9000 + 0x50, 1).unwrap(); // re-arm COMP0
        b.periph.systimer.advance_cpu(80, 320_000_000, 0, [false; 2]);
        b.etm_dispatch();
        assert_eq!(b.read32(ADC).unwrap() & (1 << 25), 0, "STOP cleared CONTINUE_MODE_EN");
    }

    /// SARADC starts (wave 2): ADC1_START (252, soc_etm_source.h:260) fires once per
    /// TRIGGER_START write while ADC1_DONE (254, :262) fires per pattern step;
    /// ADC2_START (253) sets a pin. A two-item pattern therefore toggles the START
    /// pin once and the DONE pin twice (back off).
    #[test]
    fn etm_adc_start_toggles_per_write_not_per_step() {
        use emu_core::Bus as _;
        const ETM: u32 = 0x2039_3000;
        const GPIO: u32 = crate::pads::GPIO_BASE;
        const ADC: u32 = crate::analog_sensors::ADC_BASE;
        fn wire(b: &mut S31Bus, ch: u32, evt: u32, task: u32) {
            b.write32(ETM + 0x18 + 8 * ch, evt).unwrap();
            b.write32(ETM + 0x18 + 8 * ch + 4, task).unwrap();
            b.write32(ETM + 0x04, 1 << ch).unwrap();
        }
        let mut b = S31Bus::new();
        b.write32(ETM_CLOCK, (1 << 1) | (1 << 6)).unwrap();
        wire(&mut b, 0, 252, 17); // ADC1_START -> GPIO0 toggle
        wire(&mut b, 1, 253, 2); // ADC2_START -> GPIO1 set
        wire(&mut b, 2, 254, 19); // ADC1_DONE -> GPIO2 toggle
        // Two-item pattern on ADC1: one START write, two conversion steps.
        b.write32(ADC + 0x1c, 1u32 << 14).unwrap();
        b.write32(ADC, (1 << 14) | (2 << 2) | (1 << 1)).unwrap();
        assert!(b.etm_dispatch());
        assert_eq!(b.read32(GPIO + 4).unwrap() & 7, 1, "one START toggle; two DONEs toggle GPIO2 back off");
        // A one-item START toggles both pins once.
        b.write32(ADC + 0x1c, 0).unwrap();
        b.write32(ADC, (2 << 2) | (1 << 1)).unwrap();
        b.etm_dispatch();
        assert_eq!(b.read32(GPIO + 4).unwrap() & 7, 4, "START toggles off, DONE toggles on");
        // ADC2 START sets GPIO1.
        b.write32(ADC + 0x04, (2 << 2) | (1 << 1)).unwrap();
        b.etm_dispatch();
        assert_eq!(b.read32(GPIO + 4).unwrap() & 2, 2, "ADC2_START set GPIO1");
        b.etm_dispatch();
        assert_eq!(b.read32(GPIO + 4).unwrap() & 7, 6, "counters drained");
    }

    /// The 802.15.4 MMIO round-trip at the S31 base (`IEEE802154_REG_BASE`
    /// 0x2010_3000): CMD_RX_START arms RX, a complete frame lands in the RX
    /// DMA buffer with SFD+RX_DONE and the ZB_MAC source raised; CMD_TX_START
    /// fetches the frame at DMA_TX_ADDR, queues it for the host, and TX_DONE
    /// returns the radio to Idle. Mirrors the C6 bus MMIO test shape.
    #[test]
    fn ieee802154_mmio_tx_rx_at_the_s31_base() {
        use crate::radio::*;
        const BASE: u32 = RADIO_BASE;
        assert_eq!(BASE, 0x2010_3000);
        assert_eq!(crate::wifi::MAC_BASE, BASE + 0x1000, "the Wi-Fi MAC bounds the block");
        let mut b = S31Bus::new();
        b.write32(BASE + 0x04, CONF_AUTO_ACK_TX | CONF_AUTO_ACK_RX | 1 << 28).unwrap();
        b.write32(BASE + 0x08, 0x0002).unwrap(); b.write32(BASE + 0x0c, 0xabcd).unwrap();
        b.write32(BASE + 0x10, u32::from_le_bytes([0x02, 0x00, 0x00, 0xfe])).unwrap();
        b.write32(BASE + 0x14, u32::from_le_bytes([0xff, 0x00, 0x00, 0x02])).unwrap();
        b.write32(BASE + 0x60, 0x1fff).unwrap(); b.write32(BASE + 0x68, 0x7fff_ffff).unwrap(); b.write32(BASE + 0x78, 0x7fff_ffff).unwrap();
        let rx_buf = SRAM_BASE + 0x1_0000;
        b.write32(BASE + 0xe0, rx_buf).unwrap();
        b.write32(BASE, CMD_RX_START).unwrap();
        assert_eq!(b.radio.state, RadioState::Rx, "CMD_RX_START armed RX");
        const BROADCAST: [u8; 19] = [0x41, 0xd8, 0x01, 0xcd, 0xab, 0xff, 0xff, 0x01, 0x01, 0x01, 0x00, 0x01, 0x74, 0x12, 0x00, 0x07, 0, 0, 0];
        assert!(b.radio_receive(&BROADCAST, -60, 200, None), "complete frame taken");
        assert_eq!(b.radio.state, RadioState::Idle, "RX_DONE returns to idle (no AR)");
        let events = b.read32(BASE + 0x64).unwrap();
        assert_eq!(events & (EVENT_RX_SFD_DONE | EVENT_RX_DONE), EVENT_RX_SFD_DONE | EVENT_RX_DONE, "EVENT_STATUS 0x64");
        assert!(b.peripheral_irqs().zb_mac, "ZB_MAC source raised");
        let o = (rx_buf - SRAM_BASE) as usize;
        assert_eq!((b.sram[o], &b.sram[o + 1..o + 20], b.sram[o + 20], b.sram[o + 21]), (21, &BROADCAST[..], (-60i8) as u8, 200), "RX DMA buffer layout");
        b.write32(BASE + 0x64, EVENT_RX_SFD_DONE | EVENT_RX_DONE).unwrap(); // W1C
        assert!(!b.peripheral_irqs().zb_mac, "W1C drops the source");
        // TX: [length incl. FCS][MAC frame] in SRAM, fetched at TX_START.
        let tx_buf = SRAM_BASE + 0x2000;
        b.write8(tx_buf, (BROADCAST.len() + 2) as u8).unwrap();
        for (i, by) in BROADCAST.iter().enumerate() { b.write8(tx_buf + 1 + i as u32, *by).unwrap(); }
        b.write32(BASE + 0xd0, tx_buf).unwrap();
        b.write32(BASE, CMD_TX_START).unwrap();
        assert_eq!(b.radio.state, RadioState::Tx);
        assert_eq!(b.radio154_take(), vec![(11, BROADCAST.to_vec())], "fetch queued the frame");
        for _ in 0..20_000 {
            if b.radio.state == RadioState::Idle { break; }
            b.radio_tick(64);
        }
        assert_eq!(b.radio.state, RadioState::Idle, "TX_DONE (no AR) returns to idle");
        assert_ne!(b.read32(BASE + 0x64).unwrap() & EVENT_TX_DONE, 0);
        // The version word sits at the S31 offset, not the C6's.
        assert_eq!(b.read32(BASE + 0x1a0).unwrap(), MAC_DATE);
        assert_eq!(b.read32(BASE + 0x1a0).unwrap(), 0x0250_8180);
    }

    /// A version-2 AR frame received over MMIO: the guest's generated
    /// enhanced ACK, fetched at the notify write, goes out at the turnaround
    /// on the configured channel — the C6 bus enhack test at S31 bases.
    #[test]
    fn ieee802154_mmio_guest_enhack_fetched_and_sent() {
        use crate::radio::*;
        const BASE: u32 = RADIO_BASE;
        let mut b = S31Bus::new();
        b.write32(BASE + 0x04, CONF_AUTO_ACK_TX | CONF_AUTO_ACK_RX | CONF_AUTO_ENHACK | 1 << 28).unwrap();
        b.write32(BASE + 0x08, 0x0002).unwrap(); b.write32(BASE + 0x0c, 0xabcd).unwrap();
        b.write32(BASE + 0xe0, SRAM_BASE + 0x1_0000).unwrap();
        b.write32(BASE + 0x48, 3 + 5 * (15 - 11)).unwrap(); // channel 15
        let guest = vec![0x22u8, 0x42, 0xcd, 0xab, 0x07, 0x00, 0x80, 0x3f];
        let ack_buf = SRAM_BASE + 0x2000;
        b.write8(ack_buf, (guest.len() + 2) as u8).unwrap();
        for (i, by) in guest.iter().enumerate() { b.write8(ack_buf + 1 + i as u32, *by).unwrap(); }
        b.write32(BASE, CMD_RX_START).unwrap();
        // version-2 AR data frame to short 0x0002 on PAN 0xabcd from short 0x0007
        let frame = [0x61u8, 0xa8, 0x42, 0xcd, 0xab, 0x02, 0x00, 0x07, 0x00, 0xaa];
        assert!(b.radio_receive(&frame, -60, 200, None));
        assert_eq!(b.radio.state, RadioState::TxAck);
        assert!(b.radio154_take().is_empty(), "the ACK is not on the air yet");
        b.write32(BASE + 0xd0, ack_buf).unwrap();
        b.write32(BASE + ENHACK_GENERATE_DONE_NOTIFY, 1).unwrap();
        assert_eq!(b.radio.enhack_request, None, "fetched at the notify write");
        for _ in 0..20_000 {
            if b.radio.events & EVENT_ACK_TX_DONE != 0 { break; }
            b.radio_tick(64);
        }
        assert_ne!(b.radio.events & EVENT_ACK_TX_DONE, 0);
        assert_eq!(b.radio154_take(), vec![(15, guest)], "the guest frame on channel 15, once");
        assert_eq!(b.radio.ack_tx_count, 1);
    }

    /// Mounted-path proof, adapted from the S3 test to the S31 models: the
    /// S31 eFuse has no guest burn path (programming is Prohibited), so
    /// KEY0/CNT/SB_EN/SHA384 are seeded as a ReadImage — the same words
    /// `BoardInputs::efuse` loads — then the XTS block carved out of
    /// FLASH_SPI0 at 0x2050_0000+0x300 (`spi_mem_c_reg.h:6194,6207`) is driven
    /// in LL order. Ciphertext is the espsecure AES-XTS vector for keyfile
    /// 0x00..0x1f at 0x1000 (pinned in `esp-periph/src/flash_encrypt.rs`).
    #[test]
    fn xts_flash_encryption_mounts_at_flash_spi0_and_secure_boot_reads_back() {
        const XTS: u32 = 0x2050_0000; // DR_REG_FLASH_SPI0_BASE (reg_base.h:50)
        let mut b = S31Bus::new();
        // Behind the MSPI clock gate: FLASH_CTRL0 APB reset (clock 0x785,
        // bit2 set) refuses the block, counted as a refusal, state untouched.
        b.mspi.clock_write(0x785).unwrap();
        b.write32(XTS + 0x300, 0xdead_beef).unwrap();
        assert!(b.refused.contains_key(&(XTS + 0x300)), "unclocked XTS write refused");
        assert_eq!(b.read32(XTS + 0x340), Ok(0), "unclocked XTS read is refused-zero");
        b.mspi.clock_write(0x781).unwrap();
        assert!(!b.periph.flash_encryption_enabled() && !b.periph.secure_boot_v2_enabled());
        assert_eq!(b.periph.xts_flash_key(), None);
        let mut image = crate::efuse::ReadImage::blank_development();
        image.words[2] = 1 << 21; // SPI_BOOT_CRYPT_CNT=001 at [23:21] of RD_REPEAT_DATA1
        image.words[3] = 4; // KEY_PURPOSE_0=XTS_AES_128_KEY at [4:0] of RD_REPEAT_DATA2
        image.words[4] = 1 << 2; // SECURE_BOOT_EN, RD_REPEAT_DATA3 bit2
        image.words[6] = 1 << 11; // SECURE_BOOT_SHA384_EN, RD_REPEAT_DATA5 bit11
        let storage: Vec<u8> = (0..32u8).collect::<Vec<_>>().into_iter().rev().collect();
        for (i, w) in storage.as_chunks::<4>().0.iter().enumerate() {
            image.words[31 + i] = u32::from_le_bytes(*w); // KEY0 at +0xa8
        }
        b.periph.efuse.set_read_image(image.clone()).unwrap();
        assert!(b.periph.flash_encryption_enabled() && b.periph.secure_boot_v2_enabled() && b.periph.secure_boot_sha384_enabled() && !b.periph.secure_boot_v1_enabled());
        assert_eq!(b.read32(0x2071_5000 + 0x3c).unwrap() & (1 << 2), 1 << 2, "SECURE_BOOT_EN guest readback");
        assert_eq!(b.periph.xts_flash_key().unwrap(), (0..32u8).collect::<Vec<_>>());
        b.write32(XTS + 0x340, 1).unwrap(); // LINESIZE: 32 bytes
        b.write32(XTS + 0x344, 0).unwrap(); // DESTINATION: flash
        b.write32(XTS + 0x348, 0x1000).unwrap(); // PHYSICAL_ADDRESS
        let plain: Vec<u8> = (0..32).collect();
        for (i, w) in plain.as_chunks::<4>().0.iter().enumerate() {
            b.write32(XTS + 0x300 + 4 * i as u32, u32::from_le_bytes(*w)).unwrap();
        }
        assert_eq!(b.read32(XTS + 0x300), Ok(u32::from_le_bytes([0, 1, 2, 3])), "plaintext pre-trigger");
        b.write32(XTS + 0x34c, 1).unwrap(); // TRIGGER
        assert_eq!(b.read32(XTS + 0x358), Ok(2), "STATE RELEASE");
        b.write32(XTS + 0x350, 1).unwrap(); // RELEASE
        assert_eq!(b.read32(XTS + 0x358), Ok(3), "STATE USE");
        let mut cipher = [0u8; 32];
        for (i, slot) in cipher.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            slot.copy_from_slice(&b.read32(XTS + 0x300 + 4 * i as u32).unwrap().to_le_bytes());
        }
        assert_eq!(cipher.iter().map(|x| format!("{x:02x}")).collect::<String>(),
            "2755cc2435194803de92960f67cda56154da1a9b073f34201ae66a6aba34a2f3", "espsecure AES-XTS vector via the mount");
        let key = b.periph.xts_flash_key().unwrap();
        esp_periph::xts_aes_crypt(&key, 0x1000, &mut cipher, false);
        assert_eq!(cipher.to_vec(), plain, "decrypt(encrypt(x)) == x");
        // The rest of FLASH_SPI0 is still the MSPI model.
        assert_eq!(b.read32(XTS + 0x178), Ok(0xfc00_0000));
        // Even CNT parity (001 -> 011) refuses TRIGGER on the next access sync.
        image.words[2] = 0b11 << 21;
        b.periph.efuse.set_read_image(image).unwrap();
        assert!(!b.periph.flash_encryption_enabled(), "even SPI_BOOT_CRYPT_CNT parity");
        b.write32(XTS + 0x354, 1).unwrap(); // DESTROY
        for (i, w) in plain.as_chunks::<4>().0.iter().enumerate() {
            b.write32(XTS + 0x300 + 4 * i as u32, u32::from_le_bytes(*w)).unwrap();
        }
        b.write32(XTS + 0x34c, 1).unwrap();
        assert_eq!(b.read32(XTS + 0x358), Ok(0), "STATE stays IDLE on even parity");
        assert_eq!(b.read32(XTS + 0x300), Ok(u32::from_le_bytes([0, 1, 2, 3])), "plaintext window unchanged");
        // The carve-out is FLASH_SPI0 only: FLASH_SPI1 +0x300 is plain storage.
        b.write32(0x2050_1000 + 0x300, 0xdead_beef).unwrap();
        assert_eq!(b.read32(0x2050_1000 + 0x300), Ok(0xdead_beef));
        assert_eq!(b.read32(XTS + 0x300), Ok(u32::from_le_bytes([0, 1, 2, 3])), "SPI1 write did not reach the XTS window");
    }

    /// KM-derived FE key through the mounts: KEY0 carries a KM_INIT_KEY
    /// (purpose 12) block and KEY1 a direct XTS_AES_128 key, CNT odd and
    /// FORCE_USE_KEY_MANAGER_KEY flash burned — the direct key must NOT be
    /// selected until the KM deploys (AES mode, eFuse init key). The KM
    /// register sequence runs at 0x2050_6000 (esp_key_mgr.c order minus its
    /// HUK step); the deployed key and ciphertext are the IDF v6.1 HAL test
    /// vectors (test_data_xts_aes_128, first entry at 0x160000).
    #[test]
    fn xts_flash_encryption_uses_km_deployed_key_when_forced() {
        fn hx(s: &str) -> Vec<u8> { (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect() }
        const XTS: u32 = 0x2050_0000;
        const KM: u32 = 0x2050_6000;
        let mut b = S31Bus::new();
        b.mspi.clock_write(0x781).unwrap();
        let mut image = crate::efuse::ReadImage::blank_development();
        image.words[2] = (1 << 21) | (1 << 13); // CNT=001, FORCE_USE_KM flash
        image.words[3] = 12 | (4 << 5); // KEY0=KM_INIT_KEY, KEY1=XTS_AES_128_KEY
        let init = hx("ee8995da3c8a4383a94b255b047ef157b8e806458776ee1b4e2e55a71f25e194");
        for (i, w) in init.as_chunks::<4>().0.iter().enumerate() { image.words[31 + i] = u32::from_le_bytes(*w); }
        let storage: Vec<u8> = (0..32u8).collect::<Vec<_>>().into_iter().rev().collect();
        for (i, w) in storage.as_chunks::<4>().0.iter().enumerate() { image.words[39 + i] = u32::from_le_bytes(*w); }
        b.periph.efuse.set_read_image(image).unwrap();
        assert!(b.periph.flash_encryption_enabled() && b.periph.efuse.force_use_km_flash_key());
        assert_eq!(b.periph.xts_flash_key().unwrap(), (0..32u8).collect::<Vec<_>>(), "direct key exists at the eFuse layer");
        assert_eq!(b.periph.efuse.km_init_key().unwrap().to_vec(), init);
        let plain: Vec<u8> = (1..=32).collect();
        let drive_xts = |b: &mut S31Bus| -> Vec<u8> {
            b.write32(XTS + 0x340, 1).unwrap(); b.write32(XTS + 0x344, 0).unwrap(); b.write32(XTS + 0x348, 0x160000).unwrap();
            for (i, w) in plain.as_chunks::<4>().0.iter().enumerate() { b.write32(XTS + 0x300 + 4 * i as u32, u32::from_le_bytes(*w)).unwrap(); }
            b.write32(XTS + 0x34c, 1).unwrap();
            assert_eq!(b.read32(XTS + 0x358), Ok(2), "TRIGGER accepted");
            b.write32(XTS + 0x350, 1).unwrap();
            (0..32).map(|i| (b.read32(XTS + 0x300 + 4 * (i as u32 / 4)).unwrap() >> (8 * (i as u32 % 4))) as u8).collect()
        };
        // Forced KM key not yet deployed: no direct fallback, TRIGGER refused.
        b.write32(XTS + 0x340, 1).unwrap(); b.write32(XTS + 0x348, 0x160000).unwrap();
        for (i, w) in plain.as_chunks::<4>().0.iter().enumerate() { b.write32(XTS + 0x300 + 4 * i as u32, u32::from_le_bytes(*w)).unwrap(); }
        b.write32(XTS + 0x34c, 1).unwrap();
        assert_eq!(b.read32(XTS + 0x358), Ok(0), "forced KM path: direct key is not used pre-deploy");
        // KM AES deploy (eFuse init key, STATIC bit10 resets 0).
        b.write32(KM + 0x20, 1 | 5 << 3).unwrap();
        b.write32(KM + 0x24, 1).unwrap();
        assert_eq!(b.read32(KM + 0x28), Ok(1), "KM LOAD");
        for (i, w) in hx("8f963347e1a557e92a51a9be4884254e6f501c45dbb6faeb35d227913f6757d9cb55e42b1816e7ce6cf2587117762a8605e737457134caaf6007dff4d2ee3d4b").as_chunks::<4>().0.iter().enumerate() {
            b.write32(KM + 0x100 + 4 * i as u32, u32::from_le_bytes(*w)).unwrap();
        }
        for (i, w) in hx("37cf5b9e08263631d7513c330d5d03ad486ebe82cea9c8d5981124cc83f8f953").as_chunks::<4>().0.iter().enumerate() {
            b.write32(KM + 0x140 + 4 * i as u32, u32::from_le_bytes(*w)).unwrap();
        }
        b.write32(KM + 0x24, 2).unwrap();
        assert_eq!(b.read32(KM + 0x28), Ok(2), "KM GAIN");
        assert_eq!(b.read32(KM + 0x2c), Ok(1), "RESULT success");
        assert_eq!(b.read32(KM + 0x30).unwrap() & 4, 4, "KEY_VLD flash");
        b.write32(KM + 0x24, 2).unwrap();
        assert_eq!(b.read32(KM + 0x28), Ok(0), "KM IDLE");
        assert_eq!(b.key_manager.flash_key_km().unwrap(), hx("35e46d5e695a2333f83091b9eb9617255987f7afcb9ad8c9ba7d9c2227478003"), "deployed key is the KAT k1");
        assert_eq!(drive_xts(&mut b), hx("baa3a48f77acb596c29c76c30f0ec5f1a8444e05790ea41f720aa5a9d87ce8f5"), "IDF v6.1 XTS-AES-128 KAT ciphertext via the KM key (not the direct key)");
    }
}
