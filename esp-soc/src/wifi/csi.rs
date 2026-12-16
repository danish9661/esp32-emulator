//! Wi-Fi Channel State Information (CSI) records for the virtual air: the synthetic flat
//! channel a guest that enabled CSI hears by default, and recordings replayed into it
//! (`--csi-replay`, esp-emulator's flag of the same name and file format).
//!
//! The guest's own closed Wi-Fi library decides whether a received frame carries CSI and
//! calls the registered `wifi_csi_cb_t`: it reads the channel-estimate dump this engine
//! places in the receive buffer behind the RX control header, whose length field each
//! chip's MAC model sets here (`StationLink::take_csi` hands the dump to the chip's RX
//! delivery). What the guest sees in `wifi_csi_info_t` besides `buf`/`len` (RSSI, noise
//! floor, `sig_len`, channel, timestamp, the source/destination MACs, the frame header
//! and payload) the stock driver fills from that same receive buffer, so a record only
//! supplies the dump bytes and the two signal figures the hardware would have measured.
//!
//! Semantics mirror esp-emulator 1.2.0+ (`docs/guides/NETWORKING.md` §Wi-Fi CSI, checked
//! 2026-12-16): synthetic flat channel by default (HT20's 64 subcarriers, 128 bytes of
//! int8 (imaginary, real) pairs of (0, 32), RSSI -30 dBm, noise floor -95 dBm); a replay
//! file holds one record per line as `RSSI NOISE_FLOOR HEX` (`#` starts a comment, blank
//! lines are skipped); each received frame takes the next record, and when the file runs
//! out later frames carry no CSI unless `--csi-replay-loop` restarts it. A record longer
//! than the receive buffer beside the frame is not consumed: it goes to the next frame it
//! fits beside, and a frame is never cut short to carry CSI.

/// One recorded CSI measurement: the signal figures and the dump bytes (`wifi_csi_info_t`'s
/// `buf`), hex-decoded from a replay file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CsiRecord {
    pub rssi: i8,
    pub noise: i8,
    pub buf: Vec<u8>,
}

/// A dump ready to place in a receive buffer: the bytes and the signal figures they were
/// measured at, which the chip's RX control header then reports for the frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CsiDump {
    pub buf: Vec<u8>,
    pub rssi: i8,
    pub noise: i8,
}

/// Where a frame's CSI comes from until a replay recording replaces it.
#[derive(Clone, Debug, Default)]
pub enum CsiSource {
    /// No recording: every frame gets the synthetic flat channel.
    #[default]
    Synthetic,
    /// Recordings in order; `next` is the record the next frame takes, wrapped back to the
    /// first when `loop_` restarts the file.
    Replay { records: Vec<CsiRecord>, next: usize, loop_: bool },
}

/// The synthetic flat channel's length: HT20's 64 subcarriers as (imaginary, real) int8
/// pairs (IDF v5.5.4 `docs/en/api-guides/wifi.rst`, Wi-Fi CSI table: non-HT/HT 20 MHz
/// LLTF+HT-LTF is 128 bytes on the classic family).
pub const SYNTHETIC_LEN: usize = 128;
/// The synthetic channel's signal figures (esp-emulator §Wi-Fi CSI).
pub const SYNTHETIC_RSSI: i8 = -30;
pub const SYNTHETIC_NOISE: i8 = -95;
/// The synthetic amplitude: every subcarrier is the pair (0, 32), a flat channel.
pub const SYNTHETIC_IQ: (i8, i8) = (0, 32);

/// The synthetic flat channel: `SYNTHETIC_LEN` bytes of (imaginary, real) pairs, the same
/// every frame, so a run is deterministic.
pub fn synthetic_buf() -> Vec<u8> {
    let (im, re) = SYNTHETIC_IQ;
    let mut buf = Vec::with_capacity(SYNTHETIC_LEN);
    while buf.len() < SYNTHETIC_LEN {
        buf.push(im as u8);
        buf.push(re as u8);
    }
    buf.truncate(SYNTHETIC_LEN);
    buf
}

/// Parse a `--csi-replay` file: one `RSSI NOISE_FLOOR HEX` record per line, `#` starting a
/// comment, blank lines skipped. A malformed line is an error naming it, so a misrecorded
/// file fails at startup instead of silently replaying nothing.
pub fn parse_replay(text: &str) -> Result<Vec<CsiRecord>, String> {
    let mut records = Vec::new();
    for (n, raw) in text.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("");
        let mut fields = line.split_whitespace();
        let (Some(rssi), Some(noise), Some(hex), None) = (fields.next(), fields.next(), fields.next(), fields.next()) else {
            if line.trim().is_empty() { continue; }
            return Err(format!("line {}: expected 'RSSI NOISE_FLOOR HEX'", n + 1));
        };
        let parse_dbm = |s: &str, what: &str| s.parse::<i8>().map_err(|_| format!("line {}: invalid {what} '{s}' (expected dBm, -128 through 127)", n + 1));
        let rssi = parse_dbm(rssi, "RSSI")?;
        let noise = parse_dbm(noise, "noise floor")?;
        let buf = decode_hex(hex).ok_or_else(|| format!("line {}: the CSI bytes are not even-length hex", n + 1))?;
        if buf.is_empty() { return Err(format!("line {}: the CSI bytes are empty", n + 1)); }
        records.push(CsiRecord { rssi, noise, buf });
    }
    if records.is_empty() { return Err("the CSI recording holds no records".into()); }
    Ok(records)
}

fn decode_hex(hex: &str) -> Option<Vec<u8>> {
    if !hex.len().is_multiple_of(2) { return None; }
    let nibble = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    let (pairs, _) = hex.as_bytes().as_chunks::<2>();
    let mut out = Vec::with_capacity(pairs.len());
    for pair in pairs { out.push((nibble(pair[0])? << 4) | nibble(pair[1])?); }
    Some(out)
}

impl CsiSource {
    /// The dump for the next received frame, if one fits beside it: `max_len` is the most
    /// dump bytes the receive buffer beside this frame can hold (already capped by the
    /// chip's length field). A replay record longer than that is not consumed, so it goes
    /// to the next frame it fits beside; an exhausted recording (without `loop_`) yields
    /// nothing, as esp-emulator's does.
    pub fn take(&mut self, max_len: usize) -> Option<CsiDump> {
        match self {
            CsiSource::Synthetic => {
                if SYNTHETIC_LEN > max_len { return None; }
                Some(CsiDump { buf: synthetic_buf(), rssi: SYNTHETIC_RSSI, noise: SYNTHETIC_NOISE })
            }
            CsiSource::Replay { records, next, loop_ } => {
                let record = records.get(*next)?;
                // no frame is cut short to carry CSI, and the record is not consumed: it
                // goes to the next frame it fits beside
                if record.buf.len() > max_len { return None; }
                let dump = CsiDump { buf: record.buf.clone(), rssi: record.rssi, noise: record.noise };
                *next += 1;
                if *next >= records.len() {
                    // restart now so the next frame takes the first record again; without
                    // `loop_` the source is exhausted from here on
                    *next = if *loop_ { 0 } else { records.len() };
                }
                Some(dump)
            }
        }
    }

    /// Whether a recording is loaded (the synthetic channel is the default, not a recording).
    pub fn is_replay(&self) -> bool { matches!(self, CsiSource::Replay { .. }) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_is_the_flat_ht20_channel() {
        let buf = synthetic_buf();
        assert_eq!(buf.len(), 128);
        assert!(buf.as_chunks::<2>().0.iter().all(|p| p == &[0, 32]), "every (imaginary, real) pair is (0, 32)");
        let mut src = CsiSource::Synthetic;
        let a = src.take(1023).unwrap();
        let b = src.take(1023).unwrap();
        assert_eq!(a, b, "the synthetic channel is deterministic");
        assert_eq!((a.rssi, a.noise), (-30, -95));
        assert!(src.take(64).is_none(), "a frame with room for under 128 dump bytes carries no CSI");
    }

    #[test]
    fn replay_parses_records_comments_and_blank_lines() {
        let text = "# recording\n-42 -95 0a1f0b1e\n\n  -40\t-90\tAABB # trailing comment\n";
        let records = parse_replay(text).unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0], CsiRecord { rssi: -42, noise: -95, buf: vec![0x0a, 0x1f, 0x0b, 0x1e] });
        assert_eq!(records[1].buf, vec![0xaa, 0xbb]);
    }

    #[test]
    fn replay_rejects_malformed_lines() {
        for (text, why) in [
            ("-42 -95\n", "two fields"),
            ("-42 -95 0a extra\n", "four fields"),
            ("loud -95 0a\n", "a non-numeric RSSI"),
            ("-42 -95 0a1\n", "odd-length hex"),
            ("-42 -95 zz\n", "non-hex bytes"),
            ("# only a comment\n", "no records"),
            ("", "an empty file"),
        ] {
            assert!(parse_replay(text).is_err(), "{why} must be refused");
        }
    }

    #[test]
    fn replay_walks_records_then_stops_or_loops() {
        let records = parse_replay("-1 -2 aa\n-3 -4 bbcc\n").unwrap();
        let mut stop = CsiSource::Replay { records: records.clone(), next: 0, loop_: false };
        assert_eq!(stop.take(16).unwrap().buf, vec![0xaa]);
        assert_eq!(stop.take(16).unwrap(), CsiDump { buf: vec![0xbb, 0xcc], rssi: -3, noise: -4 });
        assert!(stop.take(16).is_none(), "an exhausted recording carries no CSI");
        assert!(stop.take(16).is_none());
        let mut again = CsiSource::Replay { records, next: 0, loop_: true };
        assert_eq!(again.take(16).unwrap().buf, vec![0xaa]);
        assert_eq!(again.take(16).unwrap().buf, vec![0xbb, 0xcc]);
        assert_eq!(again.take(16).unwrap().buf, vec![0xaa], "--csi-replay-loop restarts the recording");
    }

    #[test]
    fn an_oversized_record_is_not_consumed_by_a_small_frame() {
        let records = parse_replay("-1 -2 aabbccdd\n-3 -4 ee\n").unwrap();
        let mut src = CsiSource::Replay { records, next: 0, loop_: false };
        assert!(src.take(2).is_none(), "the 4-byte record does not fit beside this frame");
        assert_eq!(src.take(8).unwrap().buf, vec![0xaa, 0xbb, 0xcc, 0xdd], "it goes to the next frame it fits beside");
        assert_eq!(src.take(8).unwrap().buf, vec![0xee]);
    }
}
