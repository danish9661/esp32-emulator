//! Bluetooth HFP mSBC (modified Subband Codec) frame framing & CRC-8.
//!
//! Reference: Hands-Free Profile (HFP) v1.8, §5.7.4 & Appendix C (mSBC Audio).
//! An air packet for transparent/mSBC eSCO (`air_mode = 0x03`) is 60 bytes:
//! - Bytes 0..2: H2 synchronization header (`0x01`, sequence byte `0x08`/`0x38`/`0xC8`/`0xF8`)
//! - Bytes 2..59: 57-byte mSBC frame (`0xAD` syncword, `0x00`, `0x00`, CRC-8, 53 payload bytes)
//! - Byte 59: 0x00 padding

/// H2 sequence bytes for frames 0..3 (HFP v1.8 Table 5.7).
pub const H2_SYNC_BYTES: [u8; 4] = [0x08, 0x38, 0xc8, 0xf8];
pub const MSBC_SYNCWORD: u8 = 0xad;
pub const MSBC_FRAME_LEN: usize = 57;
pub const MSBC_PACKET_LEN: usize = 60;
pub const MSBC_PAYLOAD_LEN: usize = 53;

/// SBC/mSBC CRC-8 (polynomial x^8 + x^4 + x^3 + x^2 + 1 = 0x1D, initial value 0x0F).
/// Computed over header bytes `[1, 2]` (both `0x00` in mSBC) plus the first byte of scale factors.
/// Here we compute over any slice so both header checks and full-frame integrity tests can use it.
pub fn crc8(data: &[u8]) -> u8 {
    let mut crc = 0x0fu8;
    for &b in data {
        crc ^= b;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 { (crc << 1) ^ 0x1d } else { crc << 1 };
        }
    }
    crc
}

/// Decoded mSBC air packet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MsbcPacket {
    /// Rolling 2-bit H2 sequence index (0..3).
    pub seq: u8,
    /// 53-byte encoded subband payload.
    pub payload: [u8; MSBC_PAYLOAD_LEN],
}

/// Frame a 53-byte mSBC payload into a 60-byte H2 eSCO air packet.
pub fn encode_packet(seq: u8, payload: &[u8; MSBC_PAYLOAD_LEN]) -> [u8; MSBC_PACKET_LEN] {
    let mut out = [0u8; MSBC_PACKET_LEN];
    out[0] = 0x01;
    out[1] = H2_SYNC_BYTES[(seq & 3) as usize];
    out[2] = MSBC_SYNCWORD;
    out[3] = 0x00;
    out[4] = 0x00;
    out[6..59].copy_from_slice(payload);
    // HFP v1.8 Appendix C: CRC-8 covers mSBC header bytes [1..3] (0x00, 0x00) and scale factors (first 4 bytes of payload).
    let mut crc_in = [0u8; 6];
    crc_in[0] = out[3];
    crc_in[1] = out[4];
    crc_in[2..6].copy_from_slice(&payload[..4]);
    out[5] = crc8(&crc_in);
    out[59] = 0x00;
    out
}

/// Parse and validate a 60-byte H2 mSBC air packet.
pub fn decode_packet(packet: &[u8]) -> Option<MsbcPacket> {
    if packet.len() != MSBC_PACKET_LEN { return None; }
    if packet[0] != 0x01 || packet[2] != MSBC_SYNCWORD || packet[3] != 0x00 || packet[4] != 0x00 {
        return None;
    }
    let seq = H2_SYNC_BYTES.iter().position(|&b| b == packet[1])? as u8;
    let mut crc_in = [0u8; 6];
    crc_in[0] = packet[3];
    crc_in[1] = packet[4];
    crc_in[2..6].copy_from_slice(&packet[6..10]);
    if crc8(&crc_in) != packet[5] {
        return None;
    }
    let mut payload = [0u8; MSBC_PAYLOAD_LEN];
    payload.copy_from_slice(&packet[6..59]);
    Some(MsbcPacket { seq, payload })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msbc_round_trips_all_four_h2_sequences_and_rejects_bad_crc() {
        let payload = core::array::from_fn(|i| (i as u8).wrapping_mul(7).wrapping_add(3));
        for seq in 0..4u8 {
            let pkt = encode_packet(seq, &payload);
            assert_eq!(pkt.len(), MSBC_PACKET_LEN);
            assert_eq!(pkt[0], 0x01);
            assert_eq!(pkt[1], H2_SYNC_BYTES[seq as usize]);
            assert_eq!(pkt[2], MSBC_SYNCWORD);
            let decoded = decode_packet(&pkt).expect("valid mSBC packet");
            assert_eq!(decoded.seq, seq);
            assert_eq!(decoded.payload, payload);
            // Flipping a scale-factor byte must fail CRC-8.
            let mut bad = pkt;
            bad[6] ^= 0x01;
            assert_eq!(decode_packet(&bad), None);
        }
        assert_eq!(decode_packet(&[0u8; 30]), None);
    }
}
