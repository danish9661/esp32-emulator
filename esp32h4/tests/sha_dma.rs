use esp32h4::bus::{SocBus, SRAM_LOW as RAM};
const SHA: u32 = 0x600a_7000;
const SELECT: u32 = 0x6001_f100;
const LINK: u32 = 0x6001_f0e0;
const CONF1: u32 = 0x6001_f0d4;
fn channel(bus: &mut SocBus) -> &mut esp_periph::GdmaOutCh { &mut bus.periph.gdma.gdma.out[0] }
include!("../../tests/sha_dma.rs");
