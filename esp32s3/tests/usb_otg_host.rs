//! The DWC2 host port (GUSBCFG.FHMOD) mounted on the S3 peripheral set at USB0
//! (DR_REG_USB_BASE 0x6008_0000: PERIPH_BASE 0x6000_0000 + block 0x80 in the `device_set!` table,
//! esp32s3/src/periph.rs:408): force host mode, hand the internal PHY to the OTG core, power the
//! port, and run the reset pulse to enable-done through the bus decode. The register-level state
//! machine itself lives in esp-periph's usb_otg tests; this proves the S3 mount reaches it.
use esp_periph::usb_otg::{gint, gusbcfg, hcchar, hcint, hprt, reg, Speed};
use esp32s3::periph::{Peripherals, SRC_USB_OTG};

const USB0: u32 = 0x6008_0000;
const RTC_USB_CONF: u32 = 0x6000_8120;

#[test]
fn dwc2_host_port_bringup_through_the_s3_decode() {
    let mut p = Peripherals::new([0; 6]);
    // the internal PHY starts with USB-Serial-JTAG; RTC_CNTL_USB_CONF.SW_HW_USB_PHY_SEL +
    // SW_USB_PHY_SEL hand it to the OTG core (periph.rs route_usb_phy), then plug a device in
    p.write32(RTC_USB_CONF, 1 << 20 | 1 << 19);
    p.route_usb_phy();
    p.usb_otg.set_host_device(Some(Speed::Full));
    p.write32(USB0 + reg::GUSBCFG, gusbcfg::FHMOD | gusbcfg::PHYSEL | 5 << 10);
    p.write32(USB0 + reg::GAHBCFG, 1); // GINT
    p.write32(USB0 + reg::GINTMSK, gint::PRTINT | gint::HCHINT);
    assert_eq!(p.read32(USB0 + reg::GSNPSID), 0x4f54_400a, "the S3 FS core answers at USB0");
    // VBUS on: connect detected, PRTINT in GINTSTS and on the USB-OTG interrupt source (38)
    p.write32(USB0 + reg::HPRT, hprt::PWR);
    p.tick(240);
    let h = p.read32(USB0 + reg::HPRT);
    assert_ne!(h & hprt::CONNSTS, 0, "PrtConnSts under power with a device");
    assert_ne!(h & hprt::CONNDET, 0);
    assert_ne!(p.read32(USB0 + reg::GINTSTS) & gint::PRTINT, 0);
    assert_ne!(p.read32(USB0 + reg::GINTSTS) & gint::CURMOD, 0, "host mode is the current mode");
    assert_eq!(p.source_status()[SRC_USB_OTG / 32] >> (SRC_USB_OTG % 32) & 1, 1, "SRC_USB_OTG asserted");
    // reset held short of the 50 ms width at 240 MHz, deasserted early, completed by the tick
    p.write32(USB0 + reg::HPRT, hprt::PWR | hprt::RST);
    p.tick(240 * 49_999);
    assert_eq!(p.read32(USB0 + reg::HPRT) & hprt::ENA, 0, "not enabled before the reset width");
    p.write32(USB0 + reg::HPRT, hprt::PWR);
    assert_ne!(p.read32(USB0 + reg::HPRT) & hprt::RST, 0, "early deassert held to the width");
    p.tick(240);
    let h = p.read32(USB0 + reg::HPRT);
    assert_eq!(h & hprt::RST, 0);
    assert_ne!(h & hprt::ENA, 0, "enable done at the width");
    assert_ne!(h & hprt::ENCHNG, 0);
    assert_eq!(h >> hprt::SPD_SHIFT & 3, 1, "PrtSpd full speed on the FS instance");
    // channel 0 registers pack/unpack through the mount, and a halt clears ChEna
    let chr = 64 | 1 << hcchar::EPNUM_SHIFT | 7 << hcchar::DEVADDR_SHIFT | hcchar::CHENA;
    p.write32(USB0 + reg::HCCHAR0, chr);
    assert_eq!(p.read32(USB0 + reg::HCCHAR0), chr);
    p.write32(USB0 + reg::HCTSIZ0, 8 | 1 << 19);
    assert_eq!(p.read32(USB0 + reg::HCTSIZ0), 8 | 1 << 19);
    p.write32(USB0 + reg::HCINTMSK0, hcint::CHHLTD);
    p.write32(USB0 + reg::HAINTMSK, 1);
    p.write32(USB0 + reg::HCCHAR0, chr | hcchar::CHDIS);
    assert_eq!(p.read32(USB0 + reg::HCCHAR0) & hcchar::CHENA, 0, "halt clears enable");
    assert_ne!(p.read32(USB0 + reg::HCINT0) & hcint::CHHLTD, 0);
    assert_ne!(p.read32(USB0 + reg::GINTSTS) & gint::HCHINT, 0);
}
