//! C61 ECDSA peripheral (0x6008_E000): the HAL verify/sign FSM.
//! Register map from IDF v5.5.4 `soc/esp32c61/register/soc/ecdsa_reg.h`:
//! CONF +0x04 (WORK_MODE[1:0] :18-25, ECC_CURVE[2] :26-32,
//! SOFTWARE_SET_K[3] :33-40, SOFTWARE_SET_Z[4] :41-48), INT block
//! +0x0c..0x18, START +0x1c (START[0]/LOAD_DONE[1]/GET_DONE[2] :209-236),
//! STATE +0x20 (BUSY[1:0]: 0 IDLE, 1 LOAD, 2 GET, 3 BUSY :238-249),
//! RESULT +0x24 (OPERATION_RESULT[0] :251-262), SHA_MODE +0x200,
//! MESSAGE_MEM +0x280, R_MEM +0x340, S_MEM +0x360, Z_MEM +0x380,
//! QAX_MEM +0x3a0, QAY_MEM +0x3c0 (:336-370).
//! Sequence per `ecdsa_hal_verify_signature` (`components/hal/ecdsa_hal.c`):
//! assert IDLE, START, poll LOAD, write Z/R/S/QAX/QAY parameters,
//! LOAD_DONE, poll IDLE, read RESULT. Sign path (`ecdsa_hal_gen_signature`)
//! polls LOAD, writes Z, LOAD_DONE, polls GET, reads R/S, GET_DONE, IDLE.
//! The block was previously RegRam storage only (STATE read the stored
//! zero, START writes never moved the FSM), so the HAL polls hung (E2).
use emu_core::Bus;

const ECDSA: u32 = 0x6008_e000;
const PCR_ECDSA_CONF: u32 = 0x6009_60bc; // pcr_reg.h:1380, RST_EN bit 1

fn h32(s: &str) -> [u8; 32] {
    (0..32)
        .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
        .collect::<Vec<u8>>()
        .try_into()
        .unwrap()
}

/// Big-endian 32-byte integer -> the 8 little-endian words the LL writes
/// (`ecdsa_ll_write_param` memcpy's the LE byte buffer into the MEM block).
fn le_words(be: &[u8; 32]) -> [u32; 8] {
    let mut le = *be;
    le.reverse();
    core::array::from_fn(|i| u32::from_le_bytes(le[4 * i..4 * i + 4].try_into().unwrap()))
}

fn write_words(bus: &mut esp32c61::bus::SocBus, addr: u32, words: &[u32]) {
    for (i, w) in words.iter().enumerate() {
        bus.write32(addr + i as u32 * 4, *w).unwrap();
    }
}

// NIST/FIPS 186-4 P-256 example (same published vector esp-periph's
// crypto tests pin): digest of "Example of ECDSA with P-256".
const QX: &str = "b7e08afdfe94bad3f1dc8c734798ba1c62b3a0ad1e9ea2a38201cd0889bc7a19";
const QY: &str = "3603f747959dbf7a4bb226e41928729063adc7ae43529e61b563bbc606cc5e09";
const R: &str = "2b42f576d07f4165ff65d1f3b1500f81e44c316f1f0b3ef57325b69aca46104f";
const S: &str = "dc42c2122d6392cd3e3a993a89502a8198c1886fe69d262c4b329bdb6b63faf1";
const DIGEST: &str = "a41a41a12a799548211c410c65d8133afde34d28bdd542e4b680cf2899c8a8c4";

fn load_verify_params(bus: &mut esp32c61::bus::SocBus, tamper_s: bool) {
    let mut s = le_words(&h32(S));
    if tamper_s {
        s[0] ^= 1;
    }
    write_words(bus, ECDSA + 0x380, &le_words(&h32(DIGEST))); // Z
    write_words(bus, ECDSA + 0x340, &le_words(&h32(R)));
    write_words(bus, ECDSA + 0x360, &s);
    write_words(bus, ECDSA + 0x3a0, &le_words(&h32(QX)));
    write_words(bus, ECDSA + 0x3c0, &le_words(&h32(QY)));
}

#[test]
fn c61_ecdsa_verify_sequence_completes() {
    let mut bus = esp32c61::bus::SocBus::new(4 << 20, [0; 6]);
    // CONF: WORK_MODE=0 (verify), ECC_CURVE=1 (P-256), SOFTWARE_SET_Z=1.
    bus.write32(ECDSA + 0x04, 0b1_0100).unwrap();
    assert_eq!(bus.read32(ECDSA + 0x20).unwrap() & 3, 0, "IDLE before START");
    bus.write32(ECDSA + 0x1c, 1).unwrap(); // START
    assert_eq!(bus.read32(ECDSA + 0x20).unwrap() & 3, 1, "LOAD after START");
    load_verify_params(&mut bus, false);
    bus.write32(ECDSA + 0x1c, 2).unwrap(); // LOAD_DONE
    assert_eq!(bus.read32(ECDSA + 0x20).unwrap() & 3, 0, "IDLE after verify completes");
    assert_eq!(bus.read32(ECDSA + 0x24).unwrap() & 1, 1, "OPERATION_RESULT");
}

#[test]
fn c61_ecdsa_verify_rejects_tampered_signature() {
    let mut bus = esp32c61::bus::SocBus::new(4 << 20, [0; 6]);
    bus.write32(ECDSA + 0x04, 0b1_0100).unwrap();
    bus.write32(ECDSA + 0x1c, 1).unwrap();
    load_verify_params(&mut bus, true);
    bus.write32(ECDSA + 0x1c, 2).unwrap();
    assert_eq!(bus.read32(ECDSA + 0x20).unwrap() & 3, 0);
    assert_eq!(bus.read32(ECDSA + 0x24).unwrap() & 1, 0, "s tampered: must fail");
}

#[test]
fn c61_ecdsa_sign_fsm_reaches_get_and_idle() {
    let mut bus = esp32c61::bus::SocBus::new(4 << 20, [0; 6]);
    // CONF: WORK_MODE=1 (sign generate), ECC_CURVE=1 (P-256).
    bus.write32(ECDSA + 0x04, 0b0101).unwrap();
    bus.write32(ECDSA + 0x1c, 1).unwrap(); // START
    assert_eq!(bus.read32(ECDSA + 0x20).unwrap() & 3, 1, "LOAD");
    write_words(&mut bus, ECDSA + 0x380, &le_words(&h32(DIGEST))); // Z
    bus.write32(ECDSA + 0x1c, 2).unwrap(); // LOAD_DONE
    assert_eq!(bus.read32(ECDSA + 0x20).unwrap() & 3, 2, "GET after LOAD_DONE");
    let _r0 = bus.read32(ECDSA + 0x340).unwrap(); // R_MEM readable in GET
    bus.write32(ECDSA + 0x1c, 4).unwrap(); // GET_DONE
    assert_eq!(bus.read32(ECDSA + 0x20).unwrap() & 3, 0, "IDLE after GET_DONE");
}

#[test]
fn c61_ecdsa_pcr_reset_pulse_returns_to_idle() {
    // ecdsa_ll_reset_register (hal/esp32c61/include/hal/ecdsa_ll.h:96-104)
    // pulses PCR_ECDSA_CONF.rst_en then polls STATE == IDLE.
    let mut bus = esp32c61::bus::SocBus::new(4 << 20, [0; 6]);
    bus.write32(ECDSA + 0x04, 0b1_0100).unwrap();
    bus.write32(ECDSA + 0x1c, 1).unwrap();
    assert_eq!(bus.read32(ECDSA + 0x20).unwrap() & 3, 1, "LOAD before reset");
    bus.write32(PCR_ECDSA_CONF, 1 | 2).unwrap(); // clk_en | rst_en
    bus.write32(PCR_ECDSA_CONF, 1).unwrap(); // rst_en dropped
    assert_eq!(bus.read32(ECDSA + 0x20).unwrap() & 3, 0, "IDLE after reset pulse");
    assert_eq!(bus.read32(ECDSA + 0x24).unwrap() & 1, 0, "RESULT cleared");
    assert_eq!(bus.read32(ECDSA + 0xfc).unwrap(), 36725040, "DATE reset default");
}
