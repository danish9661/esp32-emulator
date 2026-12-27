//! The virtual air interface: 802.11 frame helpers and a minimal access point the emulated MAC
//! "hears". The AP beacons, answers probe requests, and completes open-system authentication and
//! association; data frames are handed to the network backend (docs/networking-plan.md).

#[cfg(test)]
mod tests;
pub mod csi;
mod mac;
pub mod radius;
pub mod sae;
pub mod sta;
pub use mac::{WifiMac, TXQ_COUNT};

pub fn mac_str(m: &[u8]) -> String { m.iter().map(|b| format!("{:02x}", b)).collect::<Vec<_>>().join(":") }

fn ies(f: &[u8], body: usize) -> Vec<(u8, &[u8])> {
    let mut v = Vec::new(); let mut i = body;
    while i + 2 <= f.len() { let (id, l) = (f[i], f[i + 1] as usize); if i + 2 + l > f.len() { break; } v.push((id, &f[i + 2..i + 2 + l])); i += 2 + l; }
    v
}
fn mgmt_body_offset(subtype: u16) -> usize { match subtype { 8 | 5 => 24 + 12, 0 => 24 + 4, 1 => 24 + 6, 11 => 24 + 6, _ => 24 } }

/// One-line description of an 802.11 frame (frame control, addresses, SSID for management frames).
pub fn describe(f: &[u8]) -> String {
    if f.len() < 24 { return format!("{} bytes (short): {:02x?}", f.len(), f); }
    let fc = u16::from_le_bytes([f[0], f[1]]);
    let (ty, st) = ((fc >> 2) & 3, (fc >> 4) & 0xf);
    let kind = match (ty, st) {
        (0, 0) => "assoc-req", (0, 1) => "assoc-resp", (0, 4) => "probe-req", (0, 5) => "probe-resp", (0, 8) => "beacon",
        (0, 10) => "disassoc", (0, 11) => "auth", (0, 12) => "deauth", (0, 13) => "action",
        (1, 11) => "rts", (1, 12) => "cts", (1, 13) => "ack", (1, 10) => "ps-poll",
        (2, 0) => "data", (2, 4) => "null", (2, 8) => "qos-data", (2, 12) => "qos-null", _ => "?",
    };
    let mut s = format!("{} bytes {} ({}/{}) a1={} a2={} a3={}", f.len(), kind, ty, st, mac_str(&f[4..10]), mac_str(&f[10..16]), mac_str(&f[16..22]));
    if ty == 0 { for (id, d) in ies(f, mgmt_body_offset(st)) { if id == 0 { s += &format!(" ssid='{}'", String::from_utf8_lossy(d)); } } }
    if ty == 2 && f.len() >= 32 { let off = if st & 8 != 0 { 26 } else { 24 }; if f.len() >= off + 8 && f[off] == 0xaa { let et = u16::from_be_bytes([f[off + 6], f[off + 7]]); s += &format!(" ethertype={:#06x}", et); } }
    s
}

/// True for a beacon frame (management subtype 8).
pub fn is_beacon(f: &[u8]) -> bool { f.len() >= 2 && f[0] & 0x0c == 0 && (f[0] >> 4) & 0xf == 8 }

/// RSN information element advertised in beacons and echoed in handshake message 3: WPA2-PSK, CCMP.
pub const RSN_IE: &[u8] = &[48, 20, 1, 0, 0x00, 0x0f, 0xac, 4, 1, 0, 0x00, 0x0f, 0xac, 4, 1, 0, 0x00, 0x0f, 0xac, 2, 0, 0];

/// The AKMs this access point negotiates (IEEE 802.11-2020 Table 9-149, OUI 00-0F-AC), with the
/// key hierarchy each selects: WPA2-PSK and WPA2-Enterprise (AKM 1) use HMAC-SHA1 (descriptor
/// version 2); SAE (AKM 8) and 802.1X-SHA256 (AKM 5) use the SHA-256 PRF, with AES-CMAC MICs
/// (descriptor version 0 for SAE, 3 for 802.1X-SHA256; hostapd `wpa_pmk_to_ptk` and
/// `wpa_eapol_key_mic`, ESP-IDF 5.5.4 `components/wpa_supplicant/src/common/wpa_common.c`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Akm {
    #[default]
    Psk,
    Sae,
    Ent,
    EntSha256,
}

impl Akm {
    fn suite(self) -> [u8; 4] {
        [0x00, 0x0f, 0xac, match self { Akm::Psk => 2, Akm::Sae => 8, Akm::Ent => 1, Akm::EntSha256 => 5 }]
    }
    fn from_suite(s: &[u8]) -> Option<Self> {
        if s.len() != 4 || s[..3] != [0x00, 0x0f, 0xac] { return None; }
        match s[3] { 2 => Some(Akm::Psk), 8 => Some(Akm::Sae), 1 => Some(Akm::Ent), 5 => Some(Akm::EntSha256), _ => None }
    }
    fn sha256(self) -> bool { matches!(self, Akm::Sae | Akm::EntSha256) }
    /// EAPOL-Key descriptor version: 2 (HMAC-SHA1), 0 (AKM-defined, SAE), 3 (AES-128-CMAC).
    fn version(self) -> u16 { match self { Akm::Psk | Akm::Ent => 2, Akm::Sae => 0, Akm::EntSha256 => 3 } }
    pub fn label(self) -> &'static str {
        match self { Akm::Psk => "WPA2-PSK", Akm::Sae => "WPA3-SAE", Akm::Ent => "WPA2-Enterprise", Akm::EntSha256 => "WPA3-Enterprise" }
    }
}

/// One RSN element (IEEE 802.11-2020 9.4.2.25) for `akms`: version 1, CCMP group and pairwise,
/// the AKM suites, `caps`, and when `pmf` the PMKID count (0) and management group cipher
/// AES-128-CMAC (00-0F-AC:6) that a PMF-capable RSN element carries.
fn rsn_ie_build(akms: &[[u8; 4]], caps: u16, pmf: bool) -> Vec<u8> {
    let mut body = vec![1, 0, 0x00, 0x0f, 0xac, 4];
    body.extend_from_slice(&1u16.to_le_bytes());
    body.extend_from_slice(&[0x00, 0x0f, 0xac, 4]);
    body.extend_from_slice(&(akms.len() as u16).to_le_bytes());
    for a in akms { body.extend_from_slice(a); }
    body.extend_from_slice(&caps.to_le_bytes());
    if pmf {
        body.extend_from_slice(&0u16.to_le_bytes());          // PMKID count
        body.extend_from_slice(&[0x00, 0x0f, 0xac, 6]);        // management group cipher: BIP
    }
    let mut ie = vec![48, body.len() as u8];
    ie.extend_from_slice(&body);
    ie
}

/// How a station proves itself to this access point. The default (no `mode=`) is the pre-WPA3
/// behaviour: a passphrase (`psk=`) makes a WPA2-PSK network, none makes an open one.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ApSecurity {
    #[default]
    Open,
    Wpa2Psk,
    /// WPA3-Personal only: SAE (H2E preferred, hunting-and-pecking answered) for the PMK.
    Wpa3Psk,
    /// WPA2/WPA3 transition: SAE when the station completed it, else WPA2-PSK (same passphrase).
    Wpa2Wpa3Psk,
    /// WPA2-Enterprise: EAP pass-through to the host (see `StationLink`'s radius queues) for
    /// the PMK, AKM 00-0F-AC:1 and the SHA-1 key hierarchy.
    Wpa2Ent,
    /// WPA3-Enterprise: as WPA2-Enterprise with AKM 00-0F-AC:5 (802.1X-SHA256), protected
    /// management frames required, and the SHA-256 key hierarchy with AES-CMAC MICs.
    Wpa3Ent,
}

impl ApSecurity {
    /// The one-word label for logs and the CLI line (`WPA2-PSK`, `WPA3-SAE`, ...).
    pub fn label(&self) -> &'static str {
        match self {
            ApSecurity::Open => "open",
            ApSecurity::Wpa2Psk => "WPA2-PSK",
            ApSecurity::Wpa3Psk => "WPA3-SAE",
            ApSecurity::Wpa2Wpa3Psk => "WPA2/WPA3-PSK (mixed)",
            ApSecurity::Wpa2Ent => "WPA2-Enterprise",
            ApSecurity::Wpa3Ent => "WPA3-Enterprise",
        }
    }
    pub fn secured(&self) -> bool { *self != ApSecurity::Open }
    pub fn enterprise(&self) -> bool { matches!(self, ApSecurity::Wpa2Ent | ApSecurity::Wpa3Ent) }
    /// Whether this network answers SAE authentication frames at all.
    pub fn sae(&self) -> bool { matches!(self, ApSecurity::Wpa3Psk | ApSecurity::Wpa2Wpa3Psk) }
    fn from_mode(value: &str) -> Result<Self, String> {
        match value {
            "open" => Ok(ApSecurity::Open),
            "wpa2-psk" | "wpa2" => Ok(ApSecurity::Wpa2Psk),
            "wpa3-psk" | "wpa3" | "sae" => Ok(ApSecurity::Wpa3Psk),
            "wpa2-wpa3-psk" | "mixed" => Ok(ApSecurity::Wpa2Wpa3Psk),
            "wpa2-ent" | "wpa2-enterprise" | "enterprise" => Ok(ApSecurity::Wpa2Ent),
            "wpa3-ent" | "wpa3-enterprise" => Ok(ApSecurity::Wpa3Ent),
            _ => Err(format!("unknown WiFi mode '{value}': expected open, wpa2-psk, wpa3-psk, wpa2-wpa3-psk, wpa2-ent or wpa3-ent")),
        }
    }
}

/// The 802.11 band a channel number belongs to. Derived from the channel alone (the parse
/// API stores only `channel: u8`), so a 2.4 GHz and a 5 GHz network are told apart by range.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum WifiBand {
    #[default]
    Ghz24,
    Ghz5,
}

/// The band of an 802.11 channel number, standard channel numbering: 2.4 GHz channels 1..=14,
/// 5 GHz channels 32..=177; anything else (0, 15..=31, 178..) is not a WiFi channel.
pub fn channel_band(channel: u8) -> Option<WifiBand> {
    match channel {
        1..=14 => Some(WifiBand::Ghz24),
        32..=177 => Some(WifiBand::Ghz5),
        _ => None,
    }
}

/// Whether `channel` is a WiFi channel number in either band (see `channel_band`).
pub fn valid_wifi_channel(channel: u8) -> bool { channel_band(channel).is_some() }

/// The centre frequency in MHz of an 802.11 channel, standard channel numbering as spec
/// constants: 2.4 GHz channels 1..=13 sit at 2407 + 5*ch MHz and channel 14 at 2484 MHz;
/// 5 GHz channels (32..=177) sit at 5000 + 5*ch MHz (channel 36 is 5180 MHz). `None` where
/// `channel_band` is `None`. Plain `u8` arithmetic, widened before it can overflow.
pub fn channel_freq_mhz(channel: u8) -> Option<u16> {
    match channel {
        1..=13 => Some(2407u16.saturating_add(5 * u16::from(channel))),
        14 => Some(2484),
        32..=177 => Some(5000u16.saturating_add(5 * u16::from(channel))),
        _ => None,
    }
}

#[derive(Clone, Debug)]
pub struct ApConfig {
    pub ssid: String, pub bssid: [u8; 6], pub channel: u8, pub psk: Option<String>,
    /// the network's clock at power-on, seconds since 1970 (`epoch=`); without it the host's clock
    /// at the first SNTP answer
    pub epoch_s: Option<u64>,
    /// the station's address on the network, its gateway and DNS server beside it on the /24
    /// (`--net nat,station=`, `VirtualNet::set_station_ip`); without it 10.0.2.15.
    pub sta_ip: Option<[u8; 4]>,
    /// `mode=`: see `ApSecurity`. Derived from `psk` when the spec names none.
    pub security: ApSecurity,
    /// `sae_id=`: the SAE H2E password identifier this access point expects (none: any, or
    /// none). Only meaningful with a WPA3-Personal mode.
    pub sae_id: Option<String>,
}

impl ApConfig {
    /// The band `channel` falls in (see `channel_band`); an unparseable channel reads 2.4 GHz.
    pub fn band(&self) -> WifiBand { channel_band(self.channel).unwrap_or_default() }
    /// The centre frequency of `channel` in MHz (see `channel_freq_mhz`); 0 where none applies.
    pub fn freq_mhz(&self) -> u16 { channel_freq_mhz(self.channel).unwrap_or(0) }

    /// Parse the shared CLI/browser AP configuration. Unknown keys are errors so a
    /// misspelled passphrase option cannot silently configure an open network.
    pub fn parse(spec: &str) -> Result<Self, String> { Self::parse_spec(spec).map(|(cfg, _)| cfg) }

    /// `parse`, and whether the spec named a `bssid`.
    fn parse_spec(spec: &str) -> Result<(Self, bool), String> {
        let mut given = false;
        let mut mode: Option<ApSecurity> = None;
        let mut cfg = Self {
            ssid: "esp32sim".into(), bssid: [0x02, 0x53, 0x49, 0x4d, 0x00, 0x01], channel: 6, psk: None, epoch_s: None, sta_ip: None,
            security: ApSecurity::Open, sae_id: None,
        };
        if spec.is_empty() { return Ok((cfg, false)); }
        for entry in spec.split(',') {
            let (key, value) = entry.split_once('=')
                .ok_or_else(|| format!("invalid WiFi option '{entry}': expected key=value"))?;
            match key {
                "ssid" => cfg.ssid = value.to_string(),
                "chan" | "channel" | "ch" => {
                    cfg.channel = value.parse::<u8>().ok().filter(|n| valid_wifi_channel(*n))
                        .ok_or_else(|| format!("invalid WiFi channel '{value}': expected 1 through 14 or a 5 GHz channel 32 through 177"))?;
                }
                "psk" | "password" | "pass" => cfg.psk = Some(value.to_string()),
                "mode" => mode = Some(ApSecurity::from_mode(value)?),
                "sae_id" | "pw_id" => cfg.sae_id = Some(value.to_string()),
                "epoch" => cfg.epoch_s = Some(crate::net::parse_epoch(value)?),
                "bssid" => { cfg.bssid = parse_bssid(value)?; given = true; }
                _ => return Err(format!("unknown WiFi option '{key}'")),
            }
        }
        cfg.security = match mode {
            Some(m) => m,
            None if cfg.psk.is_some() => ApSecurity::Wpa2Psk,
            None => ApSecurity::Open,
        };
        match cfg.security {
            ApSecurity::Open if cfg.psk.is_some() => return Err("mode=open takes no psk= (drop mode= or the passphrase)".into()),
            ApSecurity::Wpa2Psk | ApSecurity::Wpa3Psk | ApSecurity::Wpa2Wpa3Psk if cfg.psk.is_none() => {
                return Err(format!("mode={} needs a passphrase (psk=)", cfg.security.label()));
            }
            ApSecurity::Wpa2Ent | ApSecurity::Wpa3Ent if cfg.psk.is_some() => {
                return Err(format!("{} takes no psk=: the PMK comes from the host's RADIUS server", cfg.security.label()));
            }
            _ => {}
        }
        if cfg.sae_id.is_some() && !cfg.security.sae() {
            return Err("sae_id= belongs with a WPA3-Personal mode (wpa3-psk or wpa2-wpa3-psk)".into());
        }
        Ok((cfg, given))
    }

    /// Every `--wifi` spec, each one a joinable access point, at most `APS_MAX` of them. The first
    /// without a `bssid` keeps the default 02:53:49:4d:00:01; a later one without a `bssid` takes
    /// a locally administered address derived from its SSID, as a nearby network does. Two access
    /// points may share neither an SSID nor a BSSID.
    pub fn parse_all(specs: &[String]) -> Result<Vec<ApConfig>, String> {
        if specs.len() > APS_MAX { return Err(format!("more than {APS_MAX} access points")); }
        let mut list: Vec<ApConfig> = Vec::with_capacity(specs.len());
        for (i, spec) in specs.iter().enumerate() {
            let (mut cfg, given) = Self::parse_spec(spec)?;
            if i > 0 && !given { cfg.bssid = derived_bssid(&cfg.ssid); }
            if i > 0 && cfg.epoch_s.is_some() {
                return Err(format!("access point '{}': epoch= belongs in the first --wifi spec (or --net), which sets the network's clock", cfg.ssid));
            }
            check_new_ap(&list, &cfg)?;
            list.push(cfg);
        }
        Ok(list)
    }
}

/// The most joinable access points a link carries.
pub const APS_MAX: usize = 8;

/// An access point `cfg` may join `list` when it shares neither SSID nor BSSID with one there.
fn check_new_ap(list: &[ApConfig], cfg: &ApConfig) -> Result<(), String> {
    if let Some(o) = list.iter().find(|o| o.ssid == cfg.ssid) { return Err(format!("two access points with the SSID '{}'", o.ssid)); }
    if let Some(o) = list.iter().find(|o| o.bssid == cfg.bssid) {
        return Err(format!("access points '{}' and '{}' share the BSSID {}", o.ssid, cfg.ssid, mac_str(&cfg.bssid)));
    }
    Ok(())
}

/// FNV-1a over the SSID, in a locally administered unicast address (bit 1 of the first octet):
/// the same every run.
fn derived_bssid(ssid: &str) -> [u8; 6] {
    let h = ssid.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, c| (h ^ u64::from(c)).wrapping_mul(0x100_0000_01b3));
    let x = h.to_le_bytes();
    [0x02, x[0], x[1], x[2], x[3], x[4]]
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StaState { Idle, Authenticated, Associated }

/// A frame the AP puts on the air, with the emulated time (µs) it should reach the station.
pub struct AirFrame { pub at_us: u64, pub frame: Vec<u8> }

/// WPA2 four-way handshake state (AP side).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WpaState {
    #[default]
    Idle,
    AwaitingMessage2,
    AwaitingMessage4,
    Installed,
}

#[derive(Default)]
pub struct Wpa {
    pub pmk: [u8; 32],
    pub anonce: [u8; 32],
    pub gtk: [u8; 16],
    pub replay: u64,
    pub state: WpaState,
    /// messages 1 sent in this handshake
    pub attempts: u8,
    /// the negotiated AKM: selects the PTK PRF, the MIC and the descriptor version
    pub akm: Akm,
    /// the RSN element for handshake message 3 (the negotiated single-AKM form)
    pub rsn_ie: Vec<u8>,
    /// the association request's RSN capabilities named PMF capable: message 3 then
    /// carries an IGTK KDE (a PMF-required network always does, negotiated or not)
    pub pmf: bool,
    /// whether `pmk` holds a key (a passphrase's, an accepted SAE's, or one delivered
    /// from the host's RADIUS server); the nonces and GTK follow from it (`prime_pmk`)
    pub pmk_ready: bool,
    /// the integrity GTK sent in message 3 when PMF is negotiated (BIP key, 16 bytes)
    pub igtk: [u8; 16],
}

/// How long the access point waits for a message 2 that verifies before it sends message 1 again,
/// and how many messages 1 it sends before it deauthenticates the station with reason 15 (4-way
/// handshake timeout), as hostapd does: `eapol_key_timeout_subseq` in `src/ap/wpa_auth.c`, the
/// default `wpa_pairwise_update_count` in `src/ap/ap_config.c`, and the `WPA_PTK_PTKSTART` step
/// that disconnects once `TimeoutCtr` exceeds it (hostap 96e58ea, 2.13-devel). hostapd waits only
/// `eapol_key_timeout_first`, 100 ms, for a message 1 the driver reported unacknowledged
/// (`wpa_send_eapol`, `wpa_auth_eapol_key_tx_status`); the virtual air always delivers, so every
/// wait here is the 1 s hostapd starts once message 1 is acknowledged. hostapd drops a message 2
/// whose MIC does not verify (a station with another passphrase, "invalid MIC in msg 2/4"), so
/// for a station that keeps waiting a wrong passphrase ends this way, about 4 s after association,
/// instead of message 3 going out under a key the station does not have. An ESP-IDF station gives
/// up before that, when the fourth message 1 arrives, about 3 s after association (its
/// `MAX_EAPOL_RETRIES` in `rsn_supp/wpa.c`): it deauthenticates itself with reason 15.
const EAPOL_TIMEOUT_US: u64 = 1_000_000;
const EAPOL_ATTEMPTS: u8 = 4;
/// IEEE 802.11-2020 Table 9-49, reason code 15: 4-way handshake timeout.
const REASON_4WAY_HANDSHAKE_TIMEOUT: u16 = 15;

/// The PTK (KCK, KEK, TK: 48 bytes) of IEEE 802.11-2020 12.7.1.3 for the authenticator `aa` and
/// the supplicant `spa`: the PRF over the smaller then the larger address, then nonce.
pub(crate) fn pairwise_keys(pmk: &[u8; 32], aa: [u8; 6], spa: [u8; 6], anonce: [u8; 32], snonce: [u8; 32]) -> Vec<u8> {
    let (lo_mac, hi_mac) = if aa <= spa { (aa, spa) } else { (spa, aa) };
    let (lo_n, hi_n) = if anonce <= snonce { (anonce, snonce) } else { (snonce, anonce) };
    let mut data = Vec::with_capacity(76);
    data.extend_from_slice(&lo_mac); data.extend_from_slice(&hi_mac);
    data.extend_from_slice(&lo_n); data.extend_from_slice(&hi_n);
    esp_periph::crypto::prf(pmk, "Pairwise key expansion", &data, 384)
}

/// The SHA-256 form of `pairwise_keys` (SAE and 802.1X-SHA256 AKMs): the IEEE 802.11
/// SHA-256 PRF over the same min/max addresses and nonces, 384 bits (KCK, KEK, TK).
pub(crate) fn pairwise_keys_sha256(pmk: &[u8; 32], aa: [u8; 6], spa: [u8; 6], anonce: [u8; 32], snonce: [u8; 32]) -> Vec<u8> {
    let (lo_mac, hi_mac) = if aa <= spa { (aa, spa) } else { (spa, aa) };
    let (lo_n, hi_n) = if anonce <= snonce { (anonce, snonce) } else { (snonce, anonce) };
    let mut data = Vec::with_capacity(76);
    data.extend_from_slice(&lo_mac); data.extend_from_slice(&hi_mac);
    data.extend_from_slice(&lo_n); data.extend_from_slice(&hi_n);
    esp_periph::crypto::sha256_prf(pmk, "Pairwise key expansion", &data, 48)
}

/// The AKM suites and PMF-capable bit of an RSN element, read back from a station's
/// association request (IEEE 802.11-2020 9.4.2.25): capabilities bit 7 is MFPC.
fn rsn_akms_and_pmf(rsn: &[u8]) -> (Vec<Akm>, bool) {
    let Some(&np) = rsn.get(6) else { return (Vec::new(), false) };
    let np = np as usize;
    let at = 8 + 4 * np;
    let Some(&na) = rsn.get(at) else { return (Vec::new(), false) };
    let na = na as usize;
    let akms = rsn.get(at + 2..at + 2 + 4 * na).map(|list| {
        list.chunks(4).filter_map(Akm::from_suite).collect()
    }).unwrap_or_default();
    let caps = rsn.get(at + 2 + 4 * na..at + 4 + 4 * na).map_or(0, |c| u16::from_le_bytes([c[0], c[1]]));
    (akms, caps & 0x0080 != 0)
}

/// Six hexadecimal octets separated by colons.
fn parse_bssid(value: &str) -> Result<[u8; 6], String> {
    let invalid = || format!("invalid WiFi BSSID '{value}': expected six hexadecimal octets");
    let mut bssid = [0u8; 6];
    let mut octets = value.split(':');
    for byte in &mut bssid {
        let octet = octets.next().filter(|s| s.len() == 2 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(invalid)?;
        *byte = u8::from_str_radix(octet, 16).map_err(|_| invalid())?;
    }
    if octets.next().is_some() { return Err(invalid()); }
    Ok(bssid)
}

/// A network around the station, heard on the air but not joinable: it answers probe requests,
/// so a scan lists it with its channel, signal and security (the `bssid`, `ssid`, `primary`,
/// `rssi` and `authmode` of IDF's `wifi_ap_record_t`, v5.5.5
/// components/esp_wifi/include/esp_wifi_types_generic.h:320-349; v4.4.8
/// components/esp_wifi/include/esp_wifi_types.h:191-210), and nothing else, so connecting to it
/// fails as to a network out of reach.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BeaconAp { pub ssid: String, pub bssid: [u8; 6], pub channel: u8, pub rssi: i8, pub secure: bool }

/// The most beacon-only networks an access point carries.
pub const BEACONS_MAX: usize = 32;

impl BeaconAp {
    /// The band `channel` falls in (see `channel_band`); an unparseable channel reads 2.4 GHz.
    pub fn band(&self) -> WifiBand { channel_band(self.channel).unwrap_or_default() }
    /// The centre frequency of `channel` in MHz (see `channel_freq_mhz`); 0 where none applies.
    pub fn freq_mhz(&self) -> u16 { channel_freq_mhz(self.channel).unwrap_or(0) }

    /// `--wifi-nearby`'s `key=value,...`: `ssid` (1 to 32 bytes, required), `chan` 1 through 14
    /// or a 5 GHz channel 32 through 177 (default 1), `rssi` in dBm (default -60), `secure` 0 or 1 (default 1, WPA2-PSK in the scan),
    /// `bssid` (default: a locally administered address derived from the SSID, the same every run).
    pub fn parse(spec: &str) -> Result<BeaconAp, String> {
        let mut b = BeaconAp { ssid: String::new(), bssid: [0; 6], channel: 1, rssi: -60, secure: true };
        let mut bssid = None;
        for entry in spec.split(',') {
            let (key, value) = entry.split_once('=').ok_or_else(|| format!("invalid nearby-network option '{entry}': expected key=value"))?;
            match key {
                "ssid" => b.ssid = value.to_string(),
                "chan" | "channel" | "ch" => b.channel = value.parse::<u8>().ok().filter(|n| valid_wifi_channel(*n))
                    .ok_or_else(|| format!("invalid nearby-network channel '{value}': expected 1 through 14 or a 5 GHz channel 32 through 177"))?,
                "rssi" => b.rssi = value.parse::<i8>().map_err(|_| format!("invalid nearby-network rssi '{value}': expected -128 through 127 dBm"))?,
                "secure" => b.secure = match value { "1" | "true" | "yes" => true, "0" | "false" | "no" => false,
                    _ => return Err(format!("invalid nearby-network secure '{value}': expected 0 or 1")) },
                "bssid" => bssid = Some(parse_bssid(value)?),
                _ => return Err(format!("unknown nearby-network option '{key}'")),
            }
        }
        if !(1..=32).contains(&b.ssid.len()) { return Err("a nearby network needs an ssid of 1 to 32 bytes".into()); }
        b.bssid = bssid.unwrap_or_else(|| derived_bssid(&b.ssid));
        Ok(b)
    }

    /// Every `--wifi-nearby` spec, at most `BEACONS_MAX` of them, each on a BSSID of its own (two
    /// specs with one SSID and no `bssid` derive the same one).
    pub fn parse_all(specs: &[String]) -> Result<Vec<BeaconAp>, String> {
        if specs.len() > BEACONS_MAX { return Err(format!("more than {BEACONS_MAX} nearby networks")); }
        let list = specs.iter().map(|s| Self::parse(s)).collect::<Result<Vec<_>, _>>()?;
        for (i, b) in list.iter().enumerate() {
            if let Some(o) = list[..i].iter().find(|o| o.bssid == b.bssid) {
                return Err(format!("nearby networks '{}' and '{}' share the BSSID {}", o.ssid, b.ssid, mac_str(&b.bssid)));
            }
        }
        Ok(list)
    }
}

pub struct VirtualAp {
    pub cfg: ApConfig,
    pub wpa: Wpa,
    pub state: StaState,
    pub sta: [u8; 6],
    pub aid: u16,
    pub next_beacon_us: u64,
    /// while message 2 is awaited, when message 1 goes again or the station is given up on;
    /// `u64::MAX` otherwise
    pub eapol_timeout_us: u64,
    /// `idle_at`'s one timer: the earlier of `next_beacon_us` and `eapol_timeout_us`, or earlier
    /// still (a later `next_beacon_us` set from outside), which only makes `step` run once for
    /// nothing. `step` sets it again, so that `idle_at` compares one word, as it did with beacons alone.
    pub wake_us: u64,
    pub beacon_interval_us: u64,
    pub seq: u16,
    pub queue: Vec<AirFrame>,
    pub log: bool,
    pub stats: (u64, u64, u64),   // beacons, probe responses, data frames from the station
    pub pn: u64,                  // CCMP packet number for frames we send
    /// The networks around, beacon-only and not joinable (`set_beacons`).
    pub beacons: Vec<BeaconAp>,
    /// the SAE session with the station (WPA3-Personal modes): Idle until a commit comes in
    pub sae: sae::SaeAp,
    /// enterprise mode: where the EAP conversation is (identity asked, in progress, PMK in)
    pub eap_state: EapState,
    /// identity requests (or, with no answer, re-requests) sent in this EAP session
    pub eap_attempts: u8,
    /// an EAP-Success was handed to the station, so the host's PMK may be delivered next
    pub eap_success: bool,
    /// the identifier of the last EAP packet seen from the station (for a synthesized Success)
    pub eap_last_id: u8,
    /// EAP packets from the station awaiting the host's RADIUS endpoint (enterprise mode),
    /// drained into `StationLink`'s radius queue after each `on_station_tx`
    pub eap_out: Vec<Vec<u8>>,
}

/// Where the 802.1X EAP conversation of an enterprise access point stands.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum EapState {
    #[default]
    Idle,
    /// an EAP Request/Identity is on the air, awaiting the supplicant's answer
    AwaitingIdentity,
    /// EAP packets pass through to the host; the PMK has not been delivered yet
    InProgress,
    /// the PMK was delivered and the four-way handshake runs
    Done,
}

impl VirtualAp {
    pub fn new(mut cfg: ApConfig, log: bool) -> Self {
        // a struct literal with a passphrase and the default (open) mode is a WPA2-PSK network,
        // as it was before `mode=` existed; `parse` says so in so many words instead
        if cfg.security == ApSecurity::Open && cfg.psk.is_some() { cfg.security = ApSecurity::Wpa2Psk; }
        let mut wpa = Wpa::default();
        if let Some(psk) = &cfg.psk {
            wpa.pmk.copy_from_slice(&esp_periph::crypto::pbkdf2_sha1(psk.as_bytes(), cfg.ssid.as_bytes(), 4096, 32));
            wpa.pmk_ready = true;
            // deterministic nonces/GTK: the emulator must replay identically run to run
            let seed = esp_periph::crypto::sha1(&[&wpa.pmk[..], &cfg.bssid[..]].concat());
            for i in 0..32 { wpa.anonce[i] = seed[i % 20] ^ (i as u8); }
            for i in 0..16 { wpa.gtk[i] = seed[(i + 3) % 20] ^ 0x5a; }
            for i in 0..16 { wpa.igtk[i] = seed[(i + 7) % 20] ^ 0xa5; }
        }
        VirtualAp { cfg, wpa, state: StaState::Idle, sta: [0; 6], aid: 1, next_beacon_us: 100_000, eapol_timeout_us: u64::MAX, wake_us: 100_000, beacon_interval_us: 102_400, seq: 0,
                    queue: Vec::new(), pn: 0, log, stats: (0, 0, 0), beacons: Vec::new(),
                    sae: sae::SaeAp::new(), eap_state: EapState::Idle, eap_attempts: 0, eap_success: false, eap_last_id: 0, eap_out: Vec::new() }
    }
    /// The RSN capabilities this network advertises and whether the element carries the
    /// PMF trailing fields: required for WPA3-only and WPA3-Enterprise, capable (not
    /// required) for the WPA2/WPA3 transition, absent for WPA2.
    fn pmf_caps(&self) -> (u16, bool) {
        match self.cfg.security {
            ApSecurity::Wpa3Psk | ApSecurity::Wpa3Ent => (0x00c0, true),
            ApSecurity::Wpa2Wpa3Psk => (0x0080, true),
            _ => (0, false),
        }
    }
    /// The beacon/probe-response RSN element: every AKM this network offers.
    fn rsn_ie(&self) -> Vec<u8> {
        match self.cfg.security {
            ApSecurity::Open => Vec::new(),
            ApSecurity::Wpa2Psk => RSN_IE.to_vec(),
            ApSecurity::Wpa3Psk => { let (caps, pmf) = self.pmf_caps(); rsn_ie_build(&[Akm::Sae.suite()], caps, pmf) }
            ApSecurity::Wpa2Wpa3Psk => { let (caps, pmf) = self.pmf_caps(); rsn_ie_build(&[Akm::Psk.suite(), Akm::Sae.suite()], caps, pmf) }
            ApSecurity::Wpa2Ent => rsn_ie_build(&[Akm::Ent.suite()], 0, false),
            ApSecurity::Wpa3Ent => { let (caps, pmf) = self.pmf_caps(); rsn_ie_build(&[Akm::EntSha256.suite()], caps, pmf) }
        }
    }
    /// The RSN element for one negotiated AKM (association response and handshake message 3).
    fn rsn_ie_for(&self, akm: Akm) -> Vec<u8> {
        if matches!(self.cfg.security, ApSecurity::Wpa2Psk) && akm == Akm::Psk { return RSN_IE.to_vec(); }
        let (caps, pmf) = self.pmf_caps();
        rsn_ie_build(&[akm.suite()], caps, pmf)
    }
    /// The extended RSN capabilities element: SAE H2E capable (bit 5), for SAE networks.
    fn rsnxe(&self) -> Vec<u8> {
        if self.cfg.security.sae() { vec![244, 1, 0x20] } else { Vec::new() }
    }
    /// Take a PMK (an accepted SAE's, or the host's RADIUS delivery): store it and derive
    /// the deterministic ANonce/GTK/IGTK from it, as a passphrase's PMK did at `new`.
    fn prime_pmk(&mut self, pmk: [u8; 32]) {
        self.wpa.pmk = pmk;
        self.wpa.pmk_ready = true;
        let seed = esp_periph::crypto::sha1(&[&self.wpa.pmk[..], &self.cfg.bssid[..]].concat());
        for i in 0..32 { self.wpa.anonce[i] = seed[i % 20] ^ (i as u8); }
        for i in 0..16 { self.wpa.gtk[i] = seed[(i + 3) % 20] ^ 0x5a; }
        for i in 0..16 { self.wpa.igtk[i] = seed[(i + 7) % 20] ^ 0xa5; }
    }
    fn hdr(&mut self, fc: u16, a1: &[u8; 6], a3: &[u8; 6]) -> Vec<u8> {
        let mut f = Vec::with_capacity(128);
        f.extend_from_slice(&fc.to_le_bytes()); f.extend_from_slice(&[0, 0]);   // fc, duration
        f.extend_from_slice(a1); f.extend_from_slice(&self.cfg.bssid); f.extend_from_slice(a3);
        f.extend_from_slice(&(self.seq << 4).to_le_bytes()); self.seq = self.seq.wrapping_add(1);
        f
    }
    fn capability(&self) -> u16 { 0x0001 | if self.cfg.security.secured() { 0x0010 } else { 0 } | 0x0400 }   // ESS, privacy, short slot
    fn common_ies(&self, f: &mut Vec<u8>) {
        f.push(0); f.push(self.cfg.ssid.len() as u8); f.extend_from_slice(self.cfg.ssid.as_bytes());
        f.extend_from_slice(&[1, 8, 0x82, 0x84, 0x8b, 0x96, 0x0c, 0x12, 0x18, 0x24]);      // supported rates 1 2 5.5 11 (basic) 6 9 12 18
        f.extend_from_slice(&[3, 1, self.cfg.channel]);                                     // DS parameter set
        f.extend_from_slice(&[5, 4, 0, 1, 0, 0]);                                           // TIM
        f.extend_from_slice(&[7, 6, b'S', b'E', b' ', 1, 13, 20]);                          // country
        f.extend_from_slice(&[50, 4, 0x30, 0x48, 0x60, 0x6c]);                              // extended rates 24 36 48 54
        if self.cfg.security.secured() { f.extend_from_slice(&self.rsn_ie()); }             // RSN (by mode)
        f.extend_from_slice(&self.rsnxe());                                                 // RSNXE: SAE H2E capable
    }
    fn beacon_like(&mut self, subtype: u16, dst: &[u8; 6], now_us: u64) -> Vec<u8> {
        let bssid = self.cfg.bssid;
        let mut f = self.hdr(subtype << 4, dst, &bssid);
        f.extend_from_slice(&now_us.to_le_bytes());                                         // timestamp
        f.extend_from_slice(&100u16.to_le_bytes());                                          // beacon interval (TU)
        f.extend_from_slice(&self.capability().to_le_bytes());
        self.common_ies(&mut f);
        f
    }
    /// A probe response from a network around, as its own BSSID: the fixed fields (timestamp,
    /// beacon interval, capability: ESS, Privacy when secured, Short Slot Time; IEEE 802.11-2020
    /// 9.3.3.10 and 9.4.1.4) and the SSID, Supported Rates, DSSS Parameter Set (its channel),
    /// Extended Supported Rates and, when secured, RSN elements (element ids 0, 1, 3, 50 and 48,
    /// IEEE 802.11-2020 Table 9-92); the rates are this access point's.
    fn beacon_ap_response(&mut self, b: &BeaconAp, dst: &[u8; 6], now_us: u64) -> Vec<u8> {
        let mut f = Vec::with_capacity(96);
        f.extend_from_slice(&(5u16 << 4).to_le_bytes()); f.extend_from_slice(&[0, 0]);
        f.extend_from_slice(dst); f.extend_from_slice(&b.bssid); f.extend_from_slice(&b.bssid);
        f.extend_from_slice(&(self.seq << 4).to_le_bytes()); self.seq = self.seq.wrapping_add(1);
        f.extend_from_slice(&now_us.to_le_bytes());
        f.extend_from_slice(&100u16.to_le_bytes());
        let cap: u16 = 0x0001 | if b.secure { 0x0010 } else { 0 } | 0x0400;
        f.extend_from_slice(&cap.to_le_bytes());
        f.push(0); f.push(b.ssid.len() as u8); f.extend_from_slice(b.ssid.as_bytes());
        f.extend_from_slice(&[1, 8, 0x82, 0x84, 0x8b, 0x96, 0x0c, 0x12, 0x18, 0x24]);
        f.extend_from_slice(&[3, 1, b.channel]);
        f.extend_from_slice(&[50, 4, 0x30, 0x48, 0x60, 0x6c]);
        if b.secure { f.extend_from_slice(RSN_IE); }
        f
    }
    /// The channel and signal (dBm) a frame from the air arrives with, for the chip's RX
    /// descriptor (`rssi` and `channel` of `wifi_pkt_rx_ctrl_t`, IDF v5.5.5
    /// components/esp_wifi/include/local/esp_wifi_types_native.h:36 and :59-60; v4.4.8
    /// components/esp_wifi/include/esp_wifi_types.h:387 and :408-409): a network around's own for
    /// a frame from its BSSID, this access point's channel and -40 dBm otherwise.
    pub fn rx_meta(&self, frame: &[u8]) -> (u8, i8) {
        if frame.len() >= 16 {
            if let Some(b) = self.beacons.iter().find(|b| frame[10..16] == b.bssid) { return (b.channel, b.rssi); }
        }
        (self.cfg.channel, -40)
    }
    fn send(&mut self, at_us: u64, frame: Vec<u8>) {
        if self.log { let d = describe(&frame); if d.contains("auth") || d.contains("assoc") || d.contains("888e") { eprintln!("[wifi] AP -> {}  hex={:02x?}", d, frame); } else { eprintln!("[wifi] AP -> {} (t+{} us)", d, at_us); } }
        self.queue.push(AirFrame { at_us, frame });
    }
    /// True when `step(now_us)` would return nothing and change nothing: no frame queued and
    /// neither the next beacon nor the handshake's timeout due (`wake_us`). Keep this next to
    /// `step`; it must follow every timer `step` has.
    #[inline]
    pub fn idle_at(&self, now_us: u64) -> bool { self.queue.is_empty() && now_us < self.wake_us }
    /// Time-driven behaviour (beacons, the handshake's timeout). Returns frames due at or before `now_us`.
    pub fn step(&mut self, now_us: u64) -> Vec<AirFrame> {
        if now_us >= self.eapol_timeout_us { self.handshake_timeout(now_us); }
        let mgmt_pending = self.queue.iter().any(|a| !is_beacon(&a.frame));
        if now_us >= self.next_beacon_us && !mgmt_pending {
            self.next_beacon_us += self.beacon_interval_us;
            if self.next_beacon_us <= now_us { self.next_beacon_us = now_us + self.beacon_interval_us; }
            let b = self.beacon_like(8, &[0xff; 6], now_us); self.stats.0 += 1;
            self.queue.push(AirFrame { at_us: now_us, frame: b });
        }
        self.wake_us = self.next_beacon_us.min(self.eapol_timeout_us);
        let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.queue).into_iter().partition(|a| a.at_us <= now_us);
        self.queue = later;
        due
    }
    /// No message 2 that verifies came in time: message 1 again, or after the last one a
    /// deauthentication with reason 15, as hostapd does (`EAPOL_ATTEMPTS`).
    fn handshake_timeout(&mut self, now_us: u64) {
        self.eapol_timeout_us = u64::MAX;
        if self.eap_state == EapState::AwaitingIdentity && self.state == StaState::Associated {
            // no identity answer: ask again, or give up on the station after `EAPOL_ATTEMPTS`
            if self.eap_attempts < EAPOL_ATTEMPTS {
                self.send_eap_identity_request(now_us);
                return;
            }
            if self.log { eprintln!("[wifi] EAP: no identity response after {} requests: station deauthenticated", self.eap_attempts); }
            let (sta, bssid) = (self.sta, self.cfg.bssid);
            let mut f = self.hdr(12 << 4, &sta, &bssid);
            f.extend_from_slice(&REASON_4WAY_HANDSHAKE_TIMEOUT.to_le_bytes());
            self.send(now_us, f);
            self.leave();
            return;
        }
        if self.wpa.state != WpaState::AwaitingMessage2 || self.state != StaState::Associated { return; }
        if self.wpa.attempts < EAPOL_ATTEMPTS { self.send_message1(now_us); return; }
        if self.log { eprintln!("[wifi] WPA2: no message 2 that verifies after {} messages 1: station deauthenticated", self.wpa.attempts); }
        let (sta, bssid) = (self.sta, self.cfg.bssid);
        let mut f = self.hdr(12 << 4, &sta, &bssid);
        f.extend_from_slice(&REASON_4WAY_HANDSHAKE_TIMEOUT.to_le_bytes());
        self.send(now_us, f);
        self.leave();
    }
    /// The station is gone: deauthenticated, disassociated, or associated elsewhere.
    pub(crate) fn leave(&mut self) {
        self.state = StaState::Idle;
        self.wpa.state = WpaState::Idle;
        self.eapol_timeout_us = u64::MAX;
        self.sae.reset();
        self.eap_state = EapState::Idle;
        self.eap_attempts = 0;
        self.eap_success = false;
        self.eap_out.clear();
        self.wpa.akm = Akm::Psk;
        self.wpa.rsn_ie.clear();
        self.wpa.pmf = false;
        match &self.cfg.psk {
            // a passphrase network's PMK is the station-independent one; an SAE or RADIUS
            // PMK belonged to the station that left
            Some(psk) => { let pmk = esp_periph::crypto::pbkdf2_sha1(psk.as_bytes(), self.cfg.ssid.as_bytes(), 4096, 32); let mut b = [0u8; 32]; b.copy_from_slice(&pmk); self.wpa.pmk = b; self.wpa.pmk_ready = true; }
            None => self.wpa.pmk_ready = false,
        }
    }
    /// Message 1 of the handshake at `at_us`, and the wait for message 2 (`EAPOL_TIMEOUT_US`).
    fn send_message1(&mut self, at_us: u64) {
        self.wpa.replay += 1;
        let m1 = self.eapol(0x0088 | self.wpa.akm.version(), self.wpa.anonce, &[], None);
        self.send(at_us, m1);
        self.wpa.state = WpaState::AwaitingMessage2;
        self.wpa.attempts += 1;
        self.eapol_timeout_us = at_us + EAPOL_TIMEOUT_US;
        self.wake_us = self.wake_us.min(self.eapol_timeout_us);
    }
    /// The station transmitted `f` at `now_us`. Returns data frames (as 802.11) for the network backend.
    pub fn on_station_tx(&mut self, f: &[u8], now_us: u64) -> Option<Vec<u8>> {
        if f.len() < 24 { return None; }
        let fc = u16::from_le_bytes([f[0], f[1]]);
        let (ty, st) = ((fc >> 2) & 3, (fc >> 4) & 0xf);
        let mut a2 = [0u8; 6]; a2.copy_from_slice(&f[10..16]);
        let to_us = |a1: &[u8]| a1 == [0xff; 6] || a1 == self.cfg.bssid;
        match (ty, st) {
            (0, 4) => {                                                                      // probe request: for us or wildcard?
                let ssid_ok = ies(f, 24).iter().any(|(id, d)| *id == 0 && (d.is_empty() || *d == self.cfg.ssid.as_bytes()));
                if ssid_ok && to_us(&f[4..10]) { let r = self.beacon_like(5, &a2, now_us); self.stats.1 += 1; self.send(now_us + 1500, r); }
                // the networks around answer a wildcard probe, or one for their SSID, sent to the
                // broadcast address or their own with a wildcard BSSID or their own (IEEE
                // 802.11-2020 11.1.4.3.4)
                let asked: Vec<Vec<u8>> = ies(f, 24).into_iter().filter(|(id, _)| *id == 0).map(|(_, d)| d.to_vec()).collect();
                let addressed = |b: &BeaconAp| [&f[4..10], &f[16..22]].iter().all(|a| *a == [0xff; 6] || *a == b.bssid);
                let around: Vec<BeaconAp> = self.beacons.iter()
                    .filter(|b| addressed(b) && asked.iter().any(|s| s.is_empty() || *s == b.ssid.as_bytes())).cloned().collect();
                for (i, b) in around.iter().enumerate() {
                    let r = self.beacon_ap_response(b, &a2, now_us);
                    self.send(now_us + 1900 + 400 * i as u64, r);
                }
            }
            (0, 11) if f.len() >= 30 && to_us(&f[4..10]) => {                                // authentication
                let (alg, seq) = (u16::from_le_bytes([f[24], f[25]]), u16::from_le_bytes([f[26], f[27]]));
                if self.log { eprintln!("[wifi] station AUTH req alg={} seq={} status={} hex={:02x?}", alg, seq, u16::from_le_bytes([f[28],f[29]]), f); }
                if alg == 0 && seq == 1 {
                    // open system: every network but WPA3-only (which answers SAE alg 3)
                    if self.cfg.security != ApSecurity::Wpa3Psk {
                        self.sta = a2; self.state = StaState::Authenticated;
                        let mut r = self.hdr(11 << 4, &a2, &self.cfg.bssid.clone());
                        r.extend_from_slice(&[0, 0, 2, 0, 0, 0]);                                // open, seq 2, status success
                        self.send(now_us + 300, r);
                    }
                } else if alg == 3 && self.cfg.security.sae() {
                    self.on_sae_auth(f, &a2, seq, now_us);
                }
            }
            (0, 0) | (0, 2) if to_us(&f[4..10]) && self.state != StaState::Idle => {         // (re)association request
                self.state = StaState::Associated;
                self.sta = a2;
                // the station's RSN element (element 48) chooses the AKM in a transition
                // network; a missing one leaves the choice to this network's mode
                let assoc_rsn = ies(f, if st == 0 { 28 } else { 30 }).into_iter().find(|(id, _)| *id == 48).map(|(_, d)| d.to_vec());
                let (offered, sta_pmf) = assoc_rsn.as_deref().map_or((Vec::new(), false), rsn_akms_and_pmf);
                let akm: Option<Akm> = match self.cfg.security {
                    ApSecurity::Open => None,
                    ApSecurity::Wpa2Psk => Some(Akm::Psk),
                    ApSecurity::Wpa3Psk => self.sae.pmk().map(|_| Akm::Sae),
                    ApSecurity::Wpa2Wpa3Psk => {
                        if self.sae.pmk().is_some() && (offered.contains(&Akm::Sae) || offered.is_empty()) { Some(Akm::Sae) }
                        else if offered.contains(&Akm::Psk) || offered.is_empty() { Some(Akm::Psk) }
                        else { self.sae.pmk().map(|_| Akm::Sae) }
                    }
                    ApSecurity::Wpa2Ent => Some(Akm::Ent),
                    ApSecurity::Wpa3Ent => Some(Akm::EntSha256),
                };
                if let Some(akm) = akm {
                    self.wpa.akm = akm;
                    self.wpa.rsn_ie = self.rsn_ie_for(akm);
                    self.wpa.pmf = sta_pmf || matches!(self.cfg.security, ApSecurity::Wpa3Psk | ApSecurity::Wpa3Ent);
                }
                let mut r = self.hdr(1 << 4, &a2, &self.cfg.bssid.clone());
                r.extend_from_slice(&self.capability().to_le_bytes()); r.extend_from_slice(&[0, 0]); r.extend_from_slice(&(0xc000 | self.aid).to_le_bytes());
                r.extend_from_slice(&[1, 8, 0x82, 0x84, 0x8b, 0x96, 0x0c, 0x12, 0x18, 0x24]); r.extend_from_slice(&[50, 4, 0x30, 0x48, 0x60, 0x6c]);
                if self.cfg.security.secured() && !matches!(self.cfg.security, ApSecurity::Wpa2Psk) {
                    if let Some(akm) = akm { r.extend_from_slice(&self.rsn_ie_for(akm)); }
                    r.extend_from_slice(&self.rsnxe());
                }
                self.send(now_us + 300, r);
                match akm {
                    Some(Akm::Ent) | Some(Akm::EntSha256) => {           // 802.1X: ask who it is
                        self.eap_state = EapState::AwaitingIdentity;
                        self.eap_attempts = 0;
                        self.eap_success = false;
                        self.send_eap_identity_request(now_us + 30_000);
                    }
                    Some(Akm::Psk) => {                                   // WPA2 (or transition fallback)
                        self.wpa.attempts = 0;
                        self.send_message1(now_us + 30_000);
                    }
                    Some(Akm::Sae) => {                                   // SAE completed before association
                        if let Some(pmk) = self.sae.pmk() { self.prime_pmk(pmk); }
                        self.wpa.attempts = 0;
                        self.send_message1(now_us + 30_000);
                    }
                    None => {
                        if self.cfg.security.secured() && self.log {
                            eprintln!("[wifi] {}: associated without its authentication (SAE not accepted): no four-way handshake", self.cfg.security.label());
                        }
                    }
                }
            }
            (0, 12) | (0, 10) if to_us(&f[4..10]) => { self.leave(); }
            (2, _) if self.state == StaState::Associated && f[4..10] == self.cfg.bssid => {  // data to the DS
                if st == 4 || st == 12 { return None; }                                       // null frames (power save)
                let hdr = if st & 8 != 0 { 26 } else { 24 };
                // Protected frame: the MAC would have encrypted in place, so the descriptor holds
                // plaintext framed by an 8-byte CCMP header and 8 bytes of MIC space. Take those off.
                let plain;
                let f: &[u8] = if fc & 0x4000 != 0 && f.len() > hdr + 16 {
                    let mut v = Vec::with_capacity(f.len() - 16);
                    v.extend_from_slice(&f[..hdr]);
                    v.extend_from_slice(&f[hdr + 8..f.len() - 8]);
                    v[1] &= !0x40;                                                             // clear the protected bit
                    plain = v; &plain
                } else { f };
                if f.len() > hdr + 8 && f[hdr] == 0xaa && f[hdr + 6] == 0x88 && f[hdr + 7] == 0x8e {
                    self.on_eapol(&f[hdr + 8..], now_us);
                    return None;
                }
                // the controlled port is closed until the keys are installed (the WPA3 and
                // enterprise modes; a WPA2 station's early frames keep their old path)
                if self.cfg.security.secured() && !matches!(self.cfg.security, ApSecurity::Wpa2Psk)
                    && self.wpa.state != WpaState::Installed { return None; }
                self.stats.2 += 1; return Some(f.to_vec());
            }
            _ => {}
        }
        None
    }
    /// An SAE authentication frame (algorithm 3): transaction 1 is the commit, 2 the confirm,
    /// both directions (IEEE 802.11-2020 12.3 / hostapd `handle_auth_sae`). The reply carries
    /// the same transaction number; a commit also echoes the mode in its status (126 = H2E).
    fn on_sae_auth(&mut self, f: &[u8], sta: &[u8; 6], seq: u16, now_us: u64) {
        let status_in = u16::from_le_bytes([f[28], f[29]]);
        let body = &f[30..];
        fn reply(ap: &mut VirtualAp, sta: &[u8; 6], transaction: u16, status: u16, payload: &[u8], now_us: u64) {
            let mut r = ap.hdr(11 << 4, sta, &ap.cfg.bssid.clone());
            r.extend_from_slice(&3u16.to_le_bytes());
            r.extend_from_slice(&transaction.to_le_bytes());
            r.extend_from_slice(&status.to_le_bytes());
            r.extend_from_slice(payload);
            ap.send(now_us + 500, r);
        }
        let password = self.cfg.psk.clone().unwrap_or_default();
        let expected_id = self.cfg.sae_id.as_ref().map(|s| s.as_bytes());
        match seq {
            1 => {
                match self.sae.process_commit(body, status_in, sta, &self.cfg.bssid.clone(), self.cfg.ssid.as_bytes(), password.as_bytes(), expected_id) {
                    Ok((status, payload)) => {
                        self.sta = *sta;
                        if self.state == StaState::Idle { self.state = StaState::Authenticated; }
                        if self.log { eprintln!("[wifi] SAE commit (group {}, {}): answered status {}", self.sae.group(), if self.sae.uses_h2e() { "H2E" } else { "hunting-and-pecking" }, status); }
                        reply(self, sta, 1, status, &payload, now_us);
                    }
                    Err(sae::STATUS_SILENT_DISCARD) => { if self.log { eprintln!("[wifi] SAE commit: reflection, silently discarded"); } }
                    Err(status) => {
                        let payload: &[u8] = if status == sae::STATUS_GROUP_UNSUPPORTED { &body[..2.min(body.len())] } else { &[] };
                        reply(self, sta, 1, status, payload, now_us);
                    }
                }
            }
            2 => {
                match self.sae.process_confirm(body) {
                    Ok(payload) => {
                        if self.log { eprintln!("[wifi] SAE confirm verified: PMK derived, station accepted"); }
                        reply(self, sta, 2, 0, &payload, now_us);
                    }
                    Err(status) => reply(self, sta, 2, status, &[], now_us),
                }
            }
            _ => reply(self, sta, seq, sae::STATUS_UNSPECIFIED, &[], now_us),
        }
    }

    /// One EAP packet (802.1X type 0) from the host to the station, as an EAPOL-EAP data
    /// frame from the DS. Used for the authenticator's identity request and, in enterprise
    /// mode, for every packet the host's RADIUS endpoint answers with.
    pub fn send_eap_packet(&mut self, packet: &[u8], at_us: u64) {
        if packet.first() == Some(&3) { self.eap_success = true; }   // EAP Success: the host's PMK may follow
        let sta = self.sta;
        let bssid = self.cfg.bssid;
        let mut f = self.hdr(0x0208, &sta, &bssid);
        f[16..22].copy_from_slice(&bssid);
        f.extend_from_slice(&[0xaa, 0xaa, 0x03, 0, 0, 0, 0x88, 0x8e]);
        f.push(2);                                                  // 802.1X-2004
        f.push(0);                                                  // EAP
        f.extend_from_slice(&(packet.len() as u16).to_be_bytes());
        f.extend_from_slice(packet);
        self.send(at_us, f);
    }

    /// EAP Request/Identity (identifier 0), and the wait for the answer or the host's packets.
    fn send_eap_identity_request(&mut self, at_us: u64) {
        self.eap_state = EapState::AwaitingIdentity;
        self.eap_attempts = self.eap_attempts.saturating_add(1);
        self.send_eap_packet(&[1, 0, 0, 5, 1], at_us);
        self.eapol_timeout_us = at_us + EAPOL_TIMEOUT_US;
        self.wake_us = self.wake_us.min(self.eapol_timeout_us);
    }

    /// An EAP packet from the station (802.1X type 0) in enterprise mode: queue it for the
    /// host. Once the identity answer is in, the conversation is the host's to drive.
    fn on_eap_packet(&mut self, packet: &[u8]) {
        if !self.cfg.security.enterprise() { return; }
        if packet.len() < 4 { return; }
        let n = u16::from_be_bytes([packet[2], packet[3]]) as usize;
        let Some(packet) = packet.get(..n).filter(|p| p.len() >= 4) else { return };
        self.eap_last_id = packet[1];
        if self.eap_state == EapState::AwaitingIdentity { self.eap_state = EapState::InProgress; self.eapol_timeout_us = u64::MAX; }
        if self.eap_out.len() < 64 {
            self.eap_out.push(packet.to_vec());
        } else if self.log {
            eprintln!("[wifi] EAP: packet dropped, the host queue is full");
        }
    }

    /// The host's RADIUS endpoint delivered the PMK (the first 32 bytes of the MSK from its
    /// MPPE-Send-Key): start the four-way handshake. If the host delivered the PMK without
    /// first handing the station an EAP-Success (some endpoints put the TLS acknowledgement
    /// and the keys in one Access-Accept), the authenticator sends the Success itself, with
    /// the next identifier after the station's last EAP packet, as hostapd does.
    pub fn deliver_radius_pmk(&mut self, pmk: &[u8; 32], now_us: u64) -> Result<(), String> {
        if !self.cfg.security.enterprise() { return Err("this access point is not an enterprise network".into()); }
        if self.state != StaState::Associated { return Err("no station is associated".into()); }
        if self.eap_state == EapState::Done { return Err("a PMK was already delivered for this station".into()); }
        if !self.eap_success {
            let id = self.eap_last_id.wrapping_add(1);
            self.send_eap_packet(&[3, id, 0, 4], now_us + 2_000);
        }
        self.prime_pmk(*pmk);
        self.eap_state = EapState::Done;
        self.wpa.attempts = 0;
        if self.log { eprintln!("[wifi] {}: PMK delivered by the authenticator, four-way handshake starts", self.cfg.security.label()); }
        self.send_message1(now_us + 32_000);
        Ok(())
    }

    /// Build an EAPOL-Key frame (802.1X over LLC/SNAP in an 802.11 data frame from the DS).
    fn eapol(&mut self, key_info: u16, nonce: [u8; 32], key_data: &[u8], mic_key: Option<&[u8]>) -> Vec<u8> {
        let mut body = Vec::with_capacity(99 + key_data.len());
        body.push(2);                                                    // 802.1X-2004
        body.push(3);                                                    // EAPOL-Key
        body.extend_from_slice(&((95 + key_data.len()) as u16).to_be_bytes());
        body.push(2);                                                    // RSN key descriptor
        body.extend_from_slice(&key_info.to_be_bytes());
        body.extend_from_slice(&16u16.to_be_bytes());                    // key length (CCMP)
        body.extend_from_slice(&self.wpa.replay.to_be_bytes());
        body.extend_from_slice(&nonce);
        body.extend_from_slice(&[0u8; 16]);                              // key IV
        body.extend_from_slice(&[0u8; 8]);                               // key RSC
        body.extend_from_slice(&[0u8; 8]);                               // key ID
        let mic_at = body.len();
        body.extend_from_slice(&[0u8; 16]);
        body.extend_from_slice(&(key_data.len() as u16).to_be_bytes());
        body.extend_from_slice(key_data);
        if let Some(kck) = mic_key {
            if self.wpa.akm.sha256() {
                let mut key = [0u8; 16];
                key.copy_from_slice(&kck[..16]);
                let m = esp_periph::crypto::aes_cmac(&key, &body);
                body[mic_at..mic_at + 16].copy_from_slice(&m[..16]);
            } else {
                let m = esp_periph::crypto::hmac_sha1(kck, &body);
                body[mic_at..mic_at + 16].copy_from_slice(&m[..16]);
            }
        }
        let sta = self.sta; let bssid = self.cfg.bssid;
        let mut f = self.hdr(0x0208, &sta, &bssid);                      // data, from-DS
        f[16..22].copy_from_slice(&bssid);
        f.extend_from_slice(&[0xaa, 0xaa, 0x03, 0, 0, 0, 0x88, 0x8e]);
        f.extend_from_slice(&body);
        f
    }

    /// Handle an 802.1X frame from the station: an EAP packet (type 0, enterprise mode:
    /// queued for the host), an EAPOL-Start (type 1: ask for the identity if none is in
    /// flight), or an EAPOL-Key (type 3: messages 2 and 4 of the handshake).
    fn on_eapol(&mut self, body: &[u8], now_us: u64) {
        if body.len() < 4 { return; }
        match body[1] {
            0 => { self.on_eap_packet(&body[4..]); return; }
            1 => {
                if self.cfg.security.enterprise() && self.state == StaState::Associated
                    && matches!(self.eap_state, EapState::Idle) {
                    self.send_eap_identity_request(now_us + 2_000);
                }
                return;
            }
            3 => {}
            _ => return,
        }
        if body.len() < 99 { return; }
        // the MIC covers exactly the 802.1X frame; the 802.11 payload can carry trailing bytes
        let n = 4 + u16::from_be_bytes([body[2], body[3]]) as usize;
        let Some(body) = body.get(..n).filter(|b| b.len() >= 99) else { return; };
        let key_data_len = u16::from_be_bytes([body[97], body[98]]) as usize;
        if 99 + key_data_len != body.len() { return; }
        let key_info = u16::from_be_bytes([body[5], body[6]]);
        let has_mic = key_info & 0x0100 != 0;
        let secure = key_info & 0x0200 != 0;
        if !has_mic { return; }
        if !secure && self.wpa.state == WpaState::AwaitingMessage2 {
            if !self.wpa.pmk_ready { return; }
            // message 2: take the SNonce and derive the pairwise key (the PMK is the
            // passphrase's, an Accepted SAE's, or the RADIUS-delivered one, by AKM)
            let mut snonce = [0u8; 32]; snonce.copy_from_slice(&body[17..49]);
            let ptk = if self.wpa.akm.sha256() {
                pairwise_keys_sha256(&self.wpa.pmk, self.cfg.bssid, self.sta, self.wpa.anonce, snonce)
            } else {
                pairwise_keys(&self.wpa.pmk, self.cfg.bssid, self.sta, self.wpa.anonce, snonce)
            };
            // the station's MIC, under the KCK its own passphrase gave it: another passphrase
            // leaves it unverified, and hostapd drops such a message 2 (`EAPOL_TIMEOUT_US`)
            let mut probe = body.to_vec();
            let mic_at = 81;
            let mut recv = [0u8; 16]; recv.copy_from_slice(&probe[mic_at..mic_at + 16]);
            for b in probe[mic_at..mic_at + 16].iter_mut() { *b = 0; }
            let verified = if self.wpa.akm.sha256() {
                let mut key = [0u8; 16];
                key.copy_from_slice(&ptk[..16]);
                esp_periph::crypto::aes_cmac(&key, &probe) == recv
            } else {
                esp_periph::crypto::hmac_sha1(&ptk[0..16], &probe)[..16] == recv
            };
            if self.log {
                eprintln!("[wifi] {} msg2: PTK derived, station MIC {}", self.wpa.akm.label(),
                          if verified { "VERIFIED" } else { "MISMATCH: dropped" });
            }
            if !verified { return; }
            self.eapol_timeout_us = u64::MAX;

            // message 3: RSN IE + the group key, wrapped with the KEK (and the IGTK where
            // protected management frames were negotiated)
            let mut kd = Vec::new();
            if self.wpa.rsn_ie.is_empty() { kd.extend_from_slice(RSN_IE); } else { kd.extend_from_slice(&self.wpa.rsn_ie); }
            // the RSNXE must accompany it: the supplicant refuses a message 3 whose RSNXE
            // differs from the beacon's (`wpa_supplicant_validate_ie`, IDF 5.5.4 wpa.c)
            kd.extend_from_slice(&self.rsnxe());
            kd.extend_from_slice(&[0xdd, 22, 0x00, 0x0f, 0xac, 0x01, 0x01, 0x00]);   // GTK KDE, key id 1
            kd.extend_from_slice(&self.wpa.gtk);
            if self.wpa.pmf {
                // IGTK KDE (00-0F-AC:9): key id 4 (2 LE), packet number (6, zero), the IGTK
                kd.extend_from_slice(&[0xdd, 28, 0x00, 0x0f, 0xac, 0x09, 0x04, 0x00, 0, 0, 0, 0, 0, 0]);
                kd.extend_from_slice(&self.wpa.igtk);
            }
            if kd.len() % 8 != 0 { kd.push(0xdd); while kd.len() % 8 != 0 { kd.push(0); } }   // pad: one 0xDD then zeros
            let mut kek = [0u8; 16]; kek.copy_from_slice(&ptk[16..32]);
            let wrapped = esp_periph::crypto::aes_key_wrap(&kek, &kd);
            self.wpa.replay += 1;
            let anonce = self.wpa.anonce;
            let m3 = self.eapol(0x13c8 | self.wpa.akm.version(), anonce, &wrapped, Some(&ptk[..16]));
            self.send(now_us + 2_000, m3);
            self.wpa.state = WpaState::AwaitingMessage4;
        } else if secure && self.wpa.state == WpaState::AwaitingMessage4 {
            self.wpa.state = WpaState::Installed;
            if self.log { eprintln!("[wifi] {} four-way handshake complete", self.wpa.akm.label()); }
        }
    }

    /// Wrap an Ethernet frame from the network backend into an 802.11 data frame from the DS.
    pub fn data_from_ds(&mut self, eth: &[u8]) -> Option<Vec<u8>> {
        if self.state != StaState::Associated || eth.len() < 14 { return None; }
        let mut dst = [0u8; 6]; dst.copy_from_slice(&eth[0..6]); let mut src = [0u8; 6]; src.copy_from_slice(&eth[6..12]);
        let bssid = self.cfg.bssid;
        // Once the keys are installed the frame must look encrypted: protected bit, CCMP header and
        // room for the MIC. The payload stays in the clear — as far as firmware is concerned the MAC
        // decrypted it in place.
        let protected = if self.wpa.state == WpaState::Installed { 0x4000 } else { 0 };
        let ccmp_hdr = protected != 0;
        let mut f = self.hdr((2 << 2) | 0x0200 | protected, &dst, &src);                        // data, from-DS
        f[16..22].copy_from_slice(&src); f[10..16].copy_from_slice(&bssid);
        if ccmp_hdr {
            // CCMP header, as the hardware would leave it after decrypting in place
            self.pn += 1;
            let pn = self.pn;
            let keyid = if dst[0] & 1 != 0 { 1 } else { 0 };                                    // group frames use the GTK
            f.extend_from_slice(&[pn as u8, (pn >> 8) as u8, 0, 0x20 | (keyid << 6),
                                  (pn >> 16) as u8, (pn >> 24) as u8, (pn >> 32) as u8, (pn >> 40) as u8]);
        }
        f.extend_from_slice(&[0xaa, 0xaa, 0x03, 0, 0, 0]); f.extend_from_slice(&eth[12..14]);  // LLC/SNAP
        f.extend_from_slice(&eth[14..]);
        if ccmp_hdr { f.extend_from_slice(&[0u8; 8]); }                                         // MIC space
        Some(f)
    }
}

/// 802.11 data frame (to the DS) -> Ethernet frame.
pub fn data_to_eth(f: &[u8]) -> Option<Vec<u8>> {
    if f.len() < 2 { return None; }
    let fc = u16::from_le_bytes([f[0], f[1]]); let st = (fc >> 4) & 0xf;
    let hdr = if st & 8 != 0 { 26 } else { 24 };
    if f.len() < hdr + 8 || f[hdr] != 0xaa { return None; }
    let mut e = Vec::with_capacity(f.len());
    e.extend_from_slice(&f[16..22]);   // dst = addr3
    e.extend_from_slice(&f[10..16]);   // src = addr2
    e.extend_from_slice(&f[hdr + 6..hdr + 8]);
    e.extend_from_slice(&f[hdr + 8..]);
    Some(e)
}

/// FCS (CRC-32) as the MAC appends it.
pub fn fcs(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in data { crc ^= b as u32; for _ in 0..8 { crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 }; } }
    !crc
}

/// The station's side of the air, the same behind every chip's MAC: the access point it hears, the
/// network behind that access point (or the host's Ethernet relay instead), the pacing of received
/// frames and the counts for the end-of-run report. Each chip's bus moves frames between this and
/// its own descriptors; the descriptor and receive-header layouts are the chip's. The state is
/// private: the bus attaches the access point and network through `SocBus::attach_wifi`, which
/// also refreshes the chip's own scheduling of WiFi work.
#[derive(Default)]
pub struct StationLink {
    /// the joinable access points; the first carries the networks around (`set_beacons`), and the
    /// station is associated with at most one of them at a time
    aps: Vec<VirtualAp>,
    net: Option<crate::net::VirtualNet>,
    /// the host relays raw Ethernet (`set_ethernet_relay`) instead of the virtual network answering
    relay: bool,
    /// Ethernet frames the station sent, for the network or the relay
    eth_tx: Vec<Vec<u8>>,
    /// Ethernet frames for the station, from the network or the relay
    eth_rx: Vec<Vec<u8>>,
    /// Raw 802.11 ESP-NOW Action frames sent by the guest
    espnow_tx: Vec<Vec<u8>>,
    /// Raw 802.11 ESP-NOW Action frames queued for the guest
    espnow_rx: Vec<Vec<u8>>,
    /// when the last frame went into the receive ring
    last_rx_us: u64,
    /// the descriptor that frame went into, 0 before the first one
    last_rx_desc: u32,
    /// when the network last read the host's sockets
    net_polled_us: u64,
    /// frames the station sent and received
    tx_frames: u64,
    rx_frames: u64,
    /// received frames with no usable descriptor
    rx_dropped: u64,
    /// frames on the air before the station's receive ring was set up
    rx_unarmed: u64,
    /// relayed frames that were too long or found the relay queue full
    tx_dropped: u64,
    /// frames from the relay that the virtual station could not carry: taken while it was joined,
    /// they came up after it had left the access point
    relay_lost: u64,
    /// frames from the network that found the air queue full (`AIR_QUEUE_MAX`), as a real access
    /// point drops what it cannot buffer
    air_dropped: u64,
    /// the network monitor (`--pcap`, the board page's Network panel): every Ethernet frame the
    /// station sends and receives; it survives `attach` and a guest reboot
    tap: Option<crate::netcap::NetTap>,
    /// the virtual station that joins the guest's own access point (`attach_station`): alone, the
    /// guest is the access point and the station its client; beside the access points, the guest
    /// is both (AP+STA), its station joined to them and its access point to this
    sta: Option<sta::VirtualSta>,
    /// the NAT behind the virtual station (`set_nat` with a station attached): `--hostfwd` to the
    /// guest's own access point, from the station's lease
    sta_nat: Option<crate::nat::Nat>,
    /// the lease `sta_nat` was last given (`VirtualSta::peer`): a change aborts its flows
    sta_peer: Option<sta::Peer>,
    /// when `sta_nat` last read the host's sockets: its own clock, as with AP+STA the access
    /// point's network reads them in the same step
    sta_polled_us: u64,
    /// EAP packets from the station awaiting the host's RADIUS endpoint (enterprise APs),
    /// in order; taken by `take_radius_packets` (the browser ABI) or the native client
    radius_tx: Vec<Vec<u8>>,
    /// the packet-level RADIUS relay is on (the browser's `esp32sim_wifi_radius`): EAP
    /// packets queue in `radius_tx` instead of being dropped; a native client implies it
    radius_enabled: bool,
    /// the native RADIUS authenticator client (`--wifi-radius`), polled in `net_step`
    radius_client: Option<radius::RadiusClient>,
    /// the last emulated time any link entry point saw: host injections (a RADIUS packet
    /// or PMK arriving between run slices) are stamped from it
    clock_us: u64,
    /// where a received frame's channel-estimate dump comes from when the guest enabled CSI
    /// (`take_csi`): the synthetic flat channel until `--csi-replay` loads a recording. It
    /// survives a guest reboot beside the tap and the RADIUS client (`surviving_reboot`), so
    /// a recording keeps its place across a restart; `attach` (a new access point) resets it
    /// to the synthetic channel, and the CLI loads the recording after attaching.
    csi: csi::CsiSource,
    /// an access point or a virtual station is attached (`on_air`): kept as one flag because
    /// the chips test it every scheduling round, WiFi in use or not
    air: bool,
    /// a network or the virtual station's NAT is attached (`has_net`), for the same reason: kept
    /// equal to `net.is_some() || sta_nat.is_some()` wherever either is set (`attach`, `set_nat`,
    /// `surviving_reboot`)
    netted: bool,
}

/// A receive descriptor's `has_data` bit (word 0 bit 30), the same on the S3, C3 and C6 MACs: the
/// hardware filled it and software has not recycled it yet.
pub const RX_DESC_HAS_DATA: u32 = 1 << 30;
/// The longest Ethernet frame the relay takes or gives, without FCS, and the relay queues' depth.
const RELAY_FRAME_MAX: usize = 1518;
const RELAY_QUEUE: usize = 64;
/// Two received frames are never closer than a frame's airtime.
const RX_GAP_US: u64 = 400;
/// How long the air waits for software to recycle the last descriptor before it delivers anyway.
const RX_STALL_US: u64 = 50_000;
/// Frames from the station are handled the moment they are sent, but reading the host sockets
/// means syscalls: doing that every scheduling round costs more than emulating the CPU. This is
/// well under any timeout the guest's TCP stack cares about.
const NET_POLL_US: u64 = 500;
/// Frames waiting for the station past which the network does not read the host's sockets: a
/// host sending faster than the guest takes frames fills its own socket buffer (which drops UDP
/// and closes the TCP window) instead of the emulator's memory.
const AIR_BACKLOG: usize = 256;
/// Frames the air holds for the guest at most; one read of the sockets can bring a batch past
/// `AIR_BACKLOG`, and what is past this is dropped (`air_dropped`, `VirtualSta::air_dropped`).
const AIR_QUEUE_MAX: usize = 1024;

impl StationLink {
    /// Put an access point and the network behind it on the air, replacing any there were, and
    /// any station. The queues, pacing and counts start again; the relay mode stays.
    pub fn attach(&mut self, ap: Option<VirtualAp>, net: Option<crate::net::VirtualNet>) {
        *self = StationLink { air: ap.is_some(), netted: net.is_some(), aps: ap.into_iter().collect(), net, relay: self.relay, tap: self.tap.take(), radius_enabled: self.radius_enabled, ..Default::default() };
    }
    /// One more joinable access point for `cfg`, beside the ones attached, behind the same network.
    /// It needs an access point attached first and shares no SSID or BSSID with one there. Its
    /// beacons go out a little after the others', not at the same instant.
    pub fn add_ap(&mut self, cfg: ApConfig, debug: &crate::DebugFlags) -> Result<(), String> {
        if self.aps.is_empty() { return Err("a further access point needs the first one attached".into()); }
        if self.aps.len() >= APS_MAX { return Err(format!("more than {APS_MAX} access points")); }
        check_new_ap(&self.aps.iter().map(|a| a.cfg.clone()).collect::<Vec<_>>(), &cfg)?;
        let mut ap = VirtualAp::new(cfg, debug.has("wifi-frames"));
        ap.next_beacon_us += 7_000 * self.aps.len() as u64;
        ap.wake_us = ap.next_beacon_us;
        self.aps.push(ap);
        Ok(())
    }
    /// `attach` with a fresh access point for `cfg` and network, logging as `debug` says.
    pub fn attach_new(&mut self, cfg: ApConfig, nat: Option<crate::nat::Nat>, debug: &crate::DebugFlags) {
        let mut net = crate::net::VirtualNet::new(debug.has("net"));
        if let Some(ip) = cfg.sta_ip { net.set_station_ip(ip); }
        net.set_nat(nat);
        net.epoch_us = cfg.epoch_s.map(|s| s.saturating_mul(1_000_000));
        self.attach(Some(VirtualAp::new(cfg, debug.has("wifi-frames"))), Some(net));
    }
    /// Give the network behind the access point `nat` (None: none, connections past the gateway
    /// refused), with SNTP answered here even with a NAT when `local_ntp`. The old NAT's flows are
    /// aborted first, so its transport hears of each (`Nat::abort_all`); the access point and the
    /// guest's lease stay. With a virtual station attached, `nat` goes behind the station instead,
    /// beside access points too (AP+STA), and carries its `--hostfwd` forwards to the guest's
    /// access point (`Nat::set_peer`); `local_ntp` does not apply. So with AP+STA the access
    /// points' NAT is the one `attach_new` gave them and cannot be replaced here (the browser's
    /// `QueueTransport` comes this way; the board page attaches no station). An error without
    /// either.
    pub fn set_nat(&mut self, nat: Option<crate::nat::Nat>, local_ntp: bool) -> Result<(), String> {
        if self.sta.is_some() {
            if let Some(old) = self.sta_nat.as_mut() { old.abort_all(); }
            (self.sta_nat, self.sta_peer) = (nat, None);
            self.netted = self.net.is_some() || self.sta_nat.is_some();
            return Ok(());
        }
        let net = self.net.as_mut().ok_or("no virtual network: attach the access point or a station first")?;
        if let Some(old) = net.nat.as_mut() { old.abort_all(); }
        net.set_nat(nat);
        net.local_ntp = local_ntp;
        Ok(())
    }
    /// What a guest reboot keeps: the host's access point, network and relay mode. The queues, the
    /// pacing and the counts start again. The NAT's flows belonged to the old
    /// guest's sockets, so they are aborted.
    pub fn surviving_reboot(self) -> Self {
        let mut net = self.net;
        if let Some(nat) = net.as_mut().and_then(|net| net.nat.as_mut()) { nat.abort_all(); }
        let sta = self.sta.map(|mut s| { s.restart(); s });
        // the station's lease is gone with the guest's DHCP server: forwards wait for the next
        let mut sta_nat = self.sta_nat;
        if let Some(nat) = sta_nat.as_mut() { nat.abort_all(); nat.clear_peer(); }
        StationLink { aps: self.aps, net, relay: self.relay, tap: self.tap, sta, sta_nat, air: self.air, netted: self.netted,
                      radius_enabled: self.radius_enabled, radius_client: self.radius_client, csi: self.csi, ..Default::default() }
    }

    /// Record every Ethernet frame the station sends and receives into `tap`.
    pub fn set_tap(&mut self, tap: crate::netcap::NetTap) { self.tap = Some(tap); }
    /// A frame the station sends still ends in the 4 bytes of the 802.11 FCS slot; the capture
    /// leaves them out, so it holds the Ethernet frame as it went on the wire.
    fn capture(&self, dir: crate::netcap::Dir, now_us: u64, eth: &[u8]) {
        let eth = if dir == crate::netcap::Dir::FromStation && eth.len() >= 18 { &eth[..eth.len() - 4] } else { eth };
        self.capture_whole(dir, now_us, eth);
    }
    /// `capture` for an Ethernet frame without the FCS slot: what the virtual station takes from
    /// the guest's access point, which `VirtualSta::on_ap_tx` has already cut it from.
    fn capture_whole(&self, dir: crate::netcap::Dir, now_us: u64, eth: &[u8]) {
        let Some(t) = &self.tap else { return };
        t.lock().unwrap().record(dir, now_us, eth);
    }

    /// Put a virtual station on the air (`--wifi-sta`) that joins the guest's own access point.
    /// Alone, the queues, pacing and counts start again; the relay mode stays, and with it on the
    /// station's frames go to the host instead of its own DHCP. Beside access points (AP+STA: the
    /// guest's station joins them while its access point takes this station), they and their
    /// network stay, the relay is theirs, and the station is the host on the guest's network. A
    /// NAT for the station's forwards comes after it, through `set_nat`. Attach the access points
    /// first: `attach` replaces the station too.
    pub fn attach_station(&mut self, mut station: sta::VirtualSta) -> Result<(), String> {
        if !self.aps.is_empty() {
            station.host = true;
            (self.sta, self.sta_nat, self.sta_peer) = (Some(station), None, None);
            self.netted = self.net.is_some();
            return Ok(());
        }
        station.host = !self.relay;
        *self = StationLink { relay: self.relay, tap: self.tap.take(), sta: Some(station), air: true, ..Default::default() };
        Ok(())
    }
    /// Whether the virtual station has the frame `f` the guest sent: alone, every frame; beside
    /// access points, what the guest's own access point sends, which the access points must not
    /// take for their station's (a broadcast deauthentication, say). An access point sends its
    /// management frames from its BSSID (A2 = A3) and its data from the DS alone; the guest's
    /// station sends management frames to a BSSID not its own, and data to the DS.
    fn for_station(&self, f: &[u8]) -> bool {
        if self.sta.is_none() { return false; }
        if self.aps.is_empty() { return true; }
        if f.len() < 24 { return false; }
        match (f[0] >> 2) & 3 { 0 => f[10..16] == f[16..22], 2 => f[1] & 3 == 2, _ => false }
    }
    /// The relay is the virtual station's: it is alone, and relay mode is on.
    fn sta_relayed(&self) -> bool { self.relay && self.aps.is_empty() }
    /// The virtual station of `attach_station`, if there is one.
    pub fn station(&self) -> Option<&sta::VirtualSta> { self.sta.as_ref() }
    /// Something on the air for the chip's MAC to hear: an access point, a virtual station,
    /// or a queued ESP-NOW peer frame (peer-only receive attaches neither, so the queue
    /// itself must open the tick gate the buses check before `wifi_air_step`).
    #[inline]
    pub fn on_air(&self) -> bool { self.air || !self.espnow_rx.is_empty() }
    /// A network to step (`net_step`): the access point's, or the NAT behind the virtual station.
    #[inline]
    pub fn has_net(&self) -> bool {
        debug_assert_eq!(self.netted, self.net.is_some() || self.sta_nat.is_some());
        self.netted
    }
    /// The address-match bits of a received frame's `rx_ctrl` word 0 (bits 28 to 30), as the S3,
    /// C3, C6 and S31 MACs set them; the classic ESP32 has its own (`esp32/src/wifi.rs`). Each is
    /// one interface's match: bit 28 the station's (MAC address slot 0), bit 29 the access
    /// point's (slot 1). The C6's `esp_wifi_rxctrl_t` names them `rxmatch0` to `rxmatch3` (ESP-IDF
    /// v5.5.4, `components/esp_wifi/include/esp_wifi_he_types.h`), the S3's and C3's
    /// `wifi_pkt_rx_ctrl_t` leaves them reserved. A frame from the virtual station to the guest's
    /// own access point, addressed to the BSSID of its beacons, carries bit 29 alone; every other
    /// frame is the station's, bit 28 alone, unicast or not. Silicon flags the frames for each
    /// interface so in AP+STA, with a phone joined to each side, on the classic ESP32, S3, C3 and
    /// C6 (docs/evidence/wifi-softap-rx-match); the S31 was not measured. One bit, not both:
    /// libpp's `ppRxProtoProc` turns bit 28 alone into interface 0 and bit 29 alone into 1, and 28
    /// and 29 together into an interface that is neither (2 in ESP-IDF v5.5.4's S3, C3 and C6
    /// libpp, 3 in the S31's ROM). That one gets no rate control (`rc_get_trc`, `rcUpdateRxDone`) and is
    /// the interface power save is given (`pm_on_data_rx`). The model had 28 and 29 on unicast to
    /// the station, so the guest's rate control and power save never saw its station's data, and
    /// with both on a frame for the access point the S3's (ESP-IDF v5.5.4) never answered the
    /// virtual station's authentication.
    pub fn rx_match(&self, frame: &[u8]) -> u32 {
        let to_ap = self.sta.as_ref().is_some_and(|s| s.bssid() != [0; 6] && frame.get(4..10) == Some(&s.bssid()[..]));
        if to_ap { 1 << 29 } else { 1 << 28 }
    }
    /// Whether received frames are logged (`--debug wifi-frames`): the first access point's or the
    /// virtual station's flag.
    pub fn rx_log(&self) -> bool { self.aps.first().map_or_else(|| self.sta.as_ref().is_some_and(|s| s.log), |ap| ap.log) }

    /// The first access point, the one `--wifi` named first.
    pub fn ap(&self) -> Option<&VirtualAp> { self.aps.first() }
    pub fn ap_mut(&mut self) -> Option<&mut VirtualAp> { self.aps.first_mut() }
    /// Every joinable access point, the first one first.
    pub fn aps(&self) -> &[VirtualAp] { &self.aps }
    /// The access point the station is associated with, if any.
    fn current(&self) -> Option<usize> { self.aps.iter().position(|a| a.state == StaState::Associated) }
    /// The channel and signal a frame from the air arrives with (`VirtualAp::rx_meta`): a further
    /// access point's channel for a frame from its BSSID, otherwise as the first one says.
    pub fn rx_meta(&self, frame: &[u8]) -> (u8, i8) {
        // the virtual station's frames come from its own address (A2)
        if let Some(s) = &self.sta { if self.aps.is_empty() || frame.get(10..16) == Some(&s.cfg.mac[..]) { return (s.channel(), -40); } }
        if frame.len() >= 16 {
            if let Some(a) = self.aps.iter().skip(1).find(|a| frame[10..16] == a.cfg.bssid) { return (a.cfg.channel, -40); }
        }
        self.aps.first().map_or((1, -40), |a| a.rx_meta(frame))
    }
    /// Load a CSI recording (`--csi-replay`): frames the guest takes with CSI on receive its
    /// records in order, restarting at the end when `loop_` (`--csi-replay-loop`).
    pub fn set_csi_replay(&mut self, records: Vec<csi::CsiRecord>, loop_: bool) {
        self.csi = csi::CsiSource::Replay { records, next: 0, loop_ };
    }
    /// Whether a CSI recording is loaded, beside the synthetic flat channel.
    pub fn csi_is_replay(&self) -> bool { self.csi.is_replay() }
    /// The channel-estimate dump for a frame the guest enabled CSI on, when one fits beside
    /// it in `max_len` dump bytes (the chip's RX delivery passes the room its descriptor
    /// leaves). `None` asks for no dump: the frame goes in exactly as it would with CSI off.
    pub fn take_csi(&mut self, max_len: usize) -> Option<csi::CsiDump> { self.csi.take(max_len) }
    pub fn net(&self) -> Option<&crate::net::VirtualNet> { self.net.as_ref() }
    pub fn net_mut(&mut self) -> Option<&mut crate::net::VirtualNet> { self.net.as_mut() }
    pub fn relay(&self) -> bool { self.relay }
    /// The descriptor the last received frame went into, 0 before the first one.
    pub fn last_rx_desc(&self) -> u32 { self.last_rx_desc }
    /// Ethernet frames the station sent that the network or the relay has not taken yet.
    pub fn eth_tx_pending(&self) -> usize { self.eth_tx.len() }
    pub fn tx_frames(&self) -> u64 { self.tx_frames }
    pub fn rx_frames(&self) -> u64 { self.rx_frames }
    pub fn rx_dropped(&self) -> u64 { self.rx_dropped }
    pub fn rx_unarmed(&self) -> u64 { self.rx_unarmed }
    pub fn tx_dropped(&self) -> u64 { self.tx_dropped }
    /// Frames from the relay the virtual station could not carry, as it had left the access point.
    pub fn relay_lost(&self) -> u64 { self.relay_lost }
    /// Frames from the network dropped because the air queue for the station was full.
    pub fn air_dropped(&self) -> u64 { self.air_dropped }
    /// The networks around (beacon-only, not joinable), replacing the ones there were; `None`
    /// without an access point. A network with the access point's own SSID or BSSID would be that
    /// access point, so it is left out: the ones left out come back with the reason.
    pub fn set_beacons(&mut self, beacons: Vec<BeaconAp>) -> Option<Vec<(BeaconAp, &'static str)>> {
        if self.aps.is_empty() { return None; }
        let (ssids, bssids): (Vec<String>, Vec<[u8; 6]>) = self.aps.iter().map(|a| (a.cfg.ssid.clone(), a.cfg.bssid)).unzip();
        let mut left_out = Vec::new();
        self.aps[0].beacons = beacons.into_iter().filter_map(|b| {
            let why = if ssids.contains(&b.ssid) { "the access point's SSID" } else if bssids.contains(&b.bssid) { "the access point's BSSID" } else { return Some(b) };
            left_out.push((b, why));
            None
        }).collect();
        Some(left_out)
    }

    /// The station sent `frame` at `now_us`: the access point hears it, and what it passes on as
    /// data goes to the network or the relay. A frame from the guest's own access point goes to
    /// the virtual station instead (`for_station`).
    pub fn station_tx(&mut self, frame: &[u8], now_us: u64) {
        self.clock_us = now_us;
        self.tx_frames += 1;
        if is_espnow_action(frame) {
            let trimmed = if frame.len() >= 34 && frame[32] == 0xdd {
                let exact = 34 + frame[33] as usize;
                if frame.len() == exact + 4 { &frame[..exact] } else { frame }
            } else {
                frame
            };
            if trimmed.len() <= RELAY_FRAME_MAX && self.espnow_tx.len() < RELAY_QUEUE {
                self.espnow_tx.push(trimmed.to_vec());
            } else {
                self.tx_dropped += 1;
            }
            return;
        }
        if self.for_station(frame) {
            let Some(eth) = self.sta.as_mut().and_then(|s| s.on_ap_tx(frame, now_us)) else { return };
            if !self.sta_relayed() {
                self.capture_whole(crate::netcap::Dir::FromStation, now_us, &eth);
                let sent = self.sta.as_mut().map_or(Vec::new(), |s| {
                    s.host_rx(&eth, now_us);
                    // a forwarded flow's segment or datagram, and what the NAT answers at once
                    if let Some(nat) = self.sta_nat.as_mut() { for e in nat.from_guest(&eth, now_us) { s.data_to_ds(&e, now_us); } }
                    s.take_sent()
                });
                for (at, e) in sent { self.capture(crate::netcap::Dir::ToStation, at, &e); }
            } else if eth.len() <= RELAY_FRAME_MAX && self.eth_tx.len() < RELAY_QUEUE {
                self.capture_whole(crate::netcap::Dir::FromStation, now_us, &eth);
                self.eth_tx.push(eth);
            } else { self.tx_dropped += 1; }
            return;
        }
        let Some(eth) = self.route_station_tx(frame, now_us).and_then(|data| data_to_eth(&data)) else { return };
        if !self.relay || (eth.len() <= RELAY_FRAME_MAX && self.eth_tx.len() < RELAY_QUEUE) {
            self.capture(crate::netcap::Dir::FromStation, now_us, &eth);
            self.eth_tx.push(eth);
        } else { self.tx_dropped += 1; }
    }

    /// Move an enterprise access point's EAP packets from the station into the link's
    /// radius queue (dropped when neither the relay nor a native client is on).
    fn drain_ap_eap(&mut self, i: usize) {
        if self.aps[i].eap_out.is_empty() { return; }
        let packets = std::mem::take(&mut self.aps[i].eap_out);
        if self.radius_enabled || self.radius_client.is_some() {
            self.radius_tx.extend(packets);
        }
    }

    /// Hand a frame from the station to the access points it is for: a probe request to every one
    /// (each answers for itself), anything else to the one whose BSSID it is addressed to, or to
    /// the first for the broadcast address. An association with one access point ends the
    /// station's state at every other, as a real station leaves its old network.
    fn route_station_tx(&mut self, frame: &[u8], now_us: u64) -> Option<Vec<u8>> {
        if frame.len() < 24 || self.aps.is_empty() { return None; }
        let fc = u16::from_le_bytes([frame[0], frame[1]]);
        let (ty, st) = ((fc >> 2) & 3, (fc >> 4) & 0xf);
        if (ty, st) == (0, 4) {
            for ap in &mut self.aps { ap.on_station_tx(frame, now_us); }
            return None;
        }
        let i = match self.aps.iter().position(|a| frame[4..10] == a.cfg.bssid) {
            Some(i) => i,
            None if frame[4..10] == [0xff; 6] => 0,
            None => return None,
        };
        let data = self.aps[i].on_station_tx(frame, now_us);
        self.drain_ap_eap(i);
        if ty == 0 && (st == 0 || st == 2) && self.aps[i].state == StaState::Associated {
            let (sta, joined) = (self.aps[i].sta, self.aps[i].cfg.ssid.clone());
            for (j, other) in self.aps.iter_mut().enumerate() {
                if j != i && other.sta == sta && other.state != StaState::Idle {
                    if other.log { eprintln!("[wifi] station left '{}' for '{}'", other.cfg.ssid, joined); }
                    other.leave();
                    // what it still had queued for the station (EAPOL message 1, say) goes too
                    other.queue.retain(|a| is_beacon(&a.frame));
                }
            }
        }
        data
    }

    /// True while the last received frame's airtime lasts: no frame is due, whatever the ring holds.
    pub fn in_rx_gap(&self, now_us: u64) -> bool { now_us.wrapping_sub(self.last_rx_us) < RX_GAP_US }

    /// True when `next_rx` has nothing to deliver at `now_us`, whatever the ring holds: within the
    /// airtime gap, or with the access point idle (`VirtualAp::idle_at`) and nothing from the
    /// network. `next_rx` would change nothing then, so skipping it is exact. The bus asks this
    /// every scheduling round while WiFi is on, before it reads the ring.
    #[inline]
    pub fn nothing_due(&self, now_us: u64) -> bool {
        // a native RADIUS client polls on the emulated clock (timeouts, retransmits) and
        // its answers land in the AP queue from `net_step`; keep the air stepping for it
        if self.radius_client.is_some() { return false; }
        if !self.in_rx_gap(now_us) && !self.espnow_rx.is_empty() { return false; }
        if let Some(s) = &self.sta {
            if self.aps.is_empty() { return self.in_rx_gap(now_us) || (s.idle_at(now_us) && self.eth_rx.is_empty()); }
            if !s.idle_at(now_us) { return self.in_rx_gap(now_us); }
        }
        self.in_rx_gap(now_us) || self.aps.is_empty() || (self.aps.iter().all(|ap| ap.idle_at(now_us)) && self.eth_rx.is_empty())
    }

    /// A NAT that is stepped has a flow or a listener (`Nat::engaged`): the host may answer at any
    /// moment. A bus asks this first, as it is asked in every idle round for as long as that lasts.
    #[inline]
    pub fn host_may_answer(&self) -> bool {
        !self.relay && self.net.as_ref().and_then(|net| net.nat.as_ref()).is_some_and(|nat| nat.engaged())
    }

    /// The first time (us) the link may have something to do by itself, if the guest sends nothing
    /// before: a beacon or timer of the access points or the virtual station, or the NAT's next look
    /// at the host. 0 while a frame waits for the ring, or the host for the guest: a NAT with a flow
    /// or a `--hostfwd` listener runs on the host's clock, so idle time must not race ahead of it.
    /// `u64::MAX` when only the guest can start something. It must follow every timer `next_rx` and
    /// `net_step` have; what is due is still done by the first round that reaches it.
    pub fn quiet_until(&self) -> u64 {
        if !self.air { return u64::MAX; }
        // without a NAT the virtual network only answers what the station sends (`VirtualNet::poll`)
        let nat = self.net.as_ref().and_then(|net| net.nat.as_ref()).filter(|_| !self.relay);
        if self.host_may_answer() { return 0; }
        if !self.eth_rx.is_empty() || !self.eth_tx.is_empty() || self.sta_nat.is_some() || self.aps.iter().any(|ap| !ap.queue.is_empty()) { return 0; }
        let nat = nat.map(|_| self.net_polled_us + NET_POLL_US);
        self.aps.iter().map(|ap| ap.wake_us).chain(self.sta.as_ref().map(|s| s.idle_until())).chain(nat).min().unwrap_or(u64::MAX)
    }

    /// The next frame for the station's receive ring, if one is due: the access point's beacons
    /// and responses, then what the network sends. `ring_busy` says the last delivered descriptor
    /// still has data. The S3's library was seen to indicate a frame up the 802.11 stack only
    /// while the descriptor ring is shallow: with several filled descriptors pending it switches
    /// to batch block-recycle and drops them. So the air waits until software has recycled the
    /// last one, which is what a real radio sees at low traffic, but not for ever: after
    /// `RX_STALL_US` the frame goes anyway, as a real ring would overflow. The C3 and C6 are
    /// paced the same way; their station goldens pass with it, but it was not measured on their
    /// silicon. Management responses (auth, assoc, probe) go before beacons, so a connect
    /// exchange is not crowded out by beacon traffic; the rest waits in the access point's queue.
    /// The caller delivers the frame and then reports `rx_delivered` or `drop_rx`.
    pub fn next_rx(&mut self, now_us: u64, ring_busy: bool) -> Option<Vec<u8>> {
        self.clock_us = now_us;
        if self.in_rx_gap(now_us) { return None; }
        if ring_busy && now_us.wrapping_sub(self.last_rx_us) < RX_STALL_US { return None; }
        if !self.espnow_rx.is_empty() {
            self.last_rx_us = now_us;
            return Some(self.espnow_rx.remove(0));
        }
        if self.sta.is_some() && self.aps.is_empty() {
            let mut due = self.sta.as_mut().map_or(Vec::new(), |s| s.step(now_us));
            let sent = self.sta.as_mut().map_or(Vec::new(), |s| s.take_sent());
            for (at, e) in sent { self.capture(crate::netcap::Dir::ToStation, at, &e); }
            if due.is_empty() && !self.eth_rx.is_empty() {
                let e = self.eth_rx.remove(0);
                if self.sta.as_mut().is_some_and(|s| s.data_to_ds(&e, now_us)) {
                    self.capture(crate::netcap::Dir::ToStation, now_us, &e);
                    due = self.sta.as_mut().map_or(Vec::new(), |s| s.step(now_us));
                } else {
                    // taken while the station was joined, which it has left since
                    self.relay_lost += 1;
                }
            }
            let s = self.sta.as_mut()?;
            if due.is_empty() { return None; }
            due.sort_by_key(|a| a.at_us);
            let first = due.remove(0);
            s.queue.extend(due);
            self.last_rx_us = now_us;
            return Some(first.frame);
        }
        if self.aps.is_empty() { return None; }
        // each frame with the access point it came from, so what is not delivered goes back there;
        // with AP+STA the virtual station's too (`STA`)
        const STA: usize = usize::MAX;
        let mut due: Vec<(usize, AirFrame)> = Vec::new();
        for (i, ap) in self.aps.iter_mut().enumerate() { due.extend(ap.step(now_us).into_iter().map(|a| (i, a))); }
        if let Some(s) = self.sta.as_mut() {
            due.extend(s.step(now_us).into_iter().map(|a| (STA, a)));
            let sent = s.take_sent();
            for (at, e) in sent { self.capture(crate::netcap::Dir::ToStation, at, &e); }
        }
        let eth_in = if self.relay {
            if due.is_empty() && !self.eth_rx.is_empty() { vec![self.eth_rx.remove(0)] } else { Vec::new() }
        } else { std::mem::take(&mut self.eth_rx) };
        // the network is behind whichever access point the station is associated with
        let cur = self.current().unwrap_or(0);
        for e in eth_in {
            if self.aps[cur].queue.len() + due.len() >= AIR_QUEUE_MAX { self.air_dropped += 1; continue; }
            let Some(f) = self.aps[cur].data_from_ds(&e) else { continue };
            self.capture(crate::netcap::Dir::ToStation, now_us, &e);
            due.push((cur, AirFrame { at_us: now_us, frame: f }));
        }
        if due.is_empty() { return None; }
        due.sort_by_key(|(_, a)| (is_beacon(&a.frame), a.at_us));
        let (_, first) = due.remove(0);
        for (i, a) in due { if i == STA { if let Some(s) = self.sta.as_mut() { s.queue.push(a); } } else { self.aps[i].queue.push(a); } }
        self.last_rx_us = now_us;
        Some(first.frame)
    }

    /// A frame went into the descriptor at `desc`.
    pub fn rx_delivered(&mut self, desc: u32) { self.last_rx_desc = desc; self.rx_frames += 1; }
    /// A frame found no usable descriptor.
    pub fn drop_rx(&mut self) { self.rx_dropped += 1; }
    /// A frame went by before the driver gave the MAC its receive ring.
    pub fn drop_rx_unarmed(&mut self) { self.rx_unarmed += 1; }
    /// The MAC was reset: the receive ring it filled is gone.
    pub fn rx_reset(&mut self) { self.last_rx_desc = 0; }

    /// The network behind the access point answers what the station sent at once and reads the
    /// host's sockets every `NET_POLL_US`. Nothing to do in relay mode: the host has the frames.
    /// The virtual station's NAT steps too (`sta_net_step`), beside the access points as well;
    /// their relay mode is not its.
    pub fn net_step(&mut self, now_us: u64) {
        self.clock_us = now_us;
        self.radius_step(now_us);
        if self.sta_nat.is_some() && !self.sta_relayed() { self.sta_net_step(now_us); }
        if self.relay { return; }
        let sta = self.current().map(|i| self.aps[i].sta)
            .or_else(|| self.aps.iter().map(|ap| ap.sta).find(|m| *m != [0; 6]));
        let Some(net) = self.net.as_mut() else { return };
        if let Some(mac) = sta { if mac != [0; 6] { net.sta_mac = mac; } }
        let out = std::mem::take(&mut self.eth_tx);
        let due = now_us.wrapping_sub(self.net_polled_us) >= NET_POLL_US;
        if out.is_empty() && !due { return; }
        if due { self.net_polled_us = now_us; }
        for e in out { self.eth_rx.extend(net.handle(&e, now_us)); }
        // the frames `next_rx` puts on the air, behind the access point it uses (`current`)
        let cur = self.aps.iter().position(|a| a.state == StaState::Associated).unwrap_or(0);
        let waiting = self.eth_rx.len() + self.aps.get(cur).map_or(0, |ap| ap.queue.len());
        if waiting <= AIR_BACKLOG { self.eth_rx.extend(net.poll(now_us)); }
    }

    /// The NAT behind the virtual station: it follows the station's lease (`VirtualSta::peer`),
    /// dropping its flows when the lease goes or changes (the host's connections are closed; the
    /// guest hears nothing, as from a station that has gone), and reads the host's sockets every
    /// `NET_POLL_US`. What it sends goes to the guest through the station, and into the capture
    /// at once, as `station_tx` does, so a frame from the guest that comes up before the next
    /// one is received does not land before it.
    fn sta_net_step(&mut self, now_us: u64) {
        let (Some(nat), Some(s)) = (self.sta_nat.as_mut(), self.sta.as_mut()) else { return };
        let peer = s.peer();
        if peer != self.sta_peer {
            // the flows' addresses were the old lease's
            if self.sta_peer.is_some() { nat.abort_all(); }
            match peer { Some(p) => nat.set_peer(p.ip, s.cfg.mac, p.server_mac, p.server), None => nat.clear_peer() }
            self.sta_peer = peer;
        }
        if now_us.wrapping_sub(self.sta_polled_us) < NET_POLL_US { return; }
        self.sta_polled_us = now_us;
        // with a lease the station is joined (leaving ends the lease), so it carries every frame,
        // as far as its air queue has room (`VirtualSta::air_dropped`); past `AIR_BACKLOG` waiting
        // frames the host's sockets wait, as for the access points
        if s.queue.len() > AIR_BACKLOG { return; }
        for e in nat.poll(now_us) { s.data_to_ds(&e, now_us); }
        for (at, e) in s.take_sent() { self.capture(crate::netcap::Dir::ToStation, at, &e); }
    }

    /// Switch the host's Ethernet relay on or off; a change empties both queues.
    pub fn set_relay(&mut self, enabled: bool) {
        if self.relay != enabled { self.eth_tx.clear(); self.eth_rx.clear(); self.relay = enabled; }
        let alone = self.aps.is_empty();
        if let Some(s) = &mut self.sta { s.set_host(!enabled || !alone); }
    }

    /// The frames the station sent since the last call, in relay mode.
    pub fn take_relay_frames(&mut self) -> Vec<Vec<u8>> {
        if self.relay { std::mem::take(&mut self.eth_tx) } else { Vec::new() }
    }

    /// A frame from the host for the station, in relay mode.
    pub fn receive_relay_frame(&mut self, frame: &[u8]) -> Result<(), String> {
        if !self.relay || (self.aps.is_empty() && self.sta.is_none()) { return Err("Ethernet relay requires relay mode and a virtual AP or station".into()); }
        if self.sta_relayed() && self.sta.as_ref().is_some_and(|s| s.state != sta::StaLink::Joined) { return Err("the virtual station has not joined the guest's access point yet".into()); }
        if !(14..=RELAY_FRAME_MAX).contains(&frame.len()) { return Err(format!("Ethernet frame must be 14..={RELAY_FRAME_MAX} bytes without FCS")); }
        if self.eth_rx.len() >= RELAY_QUEUE { return Err("Ethernet receive queue full".into()); }
        self.eth_rx.push(frame.to_vec());
        Ok(())
    }

    /// Switch the packet-level RADIUS relay on or off (the browser ABI's
    /// `esp32sim_wifi_radius`); a change empties the queued EAP packets. Needs an
    /// enterprise access point. A native client (`set_radius_client`) implies it.
    pub fn set_radius_enabled(&mut self, enabled: bool) -> Result<(), String> {
        if !self.aps.iter().any(|ap| ap.cfg.security.enterprise()) {
            return Err("the RADIUS relay needs an enterprise access point (mode=wpa2-ent or wpa3-ent)".into());
        }
        if self.radius_enabled != enabled {
            self.radius_tx.clear();
            for ap in &mut self.aps { ap.eap_out.clear(); }
            self.radius_enabled = enabled;
        }
        Ok(())
    }
    pub fn radius_enabled(&self) -> bool { self.radius_enabled || self.radius_client.is_some() }
    /// Attach (or replace) the native RADIUS authenticator client (`--wifi-radius`).
    pub fn set_radius_client(&mut self, client: Option<radius::RadiusClient>) -> Result<(), String> {
        if client.is_some() && !self.aps.iter().any(|ap| ap.cfg.security.enterprise()) {
            return Err("a RADIUS client needs an enterprise access point (mode=wpa2-ent or wpa3-ent)".into());
        }
        self.radius_client = client;
        Ok(())
    }
    /// The EAP packets from the station since the last call, oldest first (the packet-level
    /// contract: each is one complete EAP packet, code/identifier/length/type included).
    pub fn take_radius_packets(&mut self) -> Vec<Vec<u8>> { std::mem::take(&mut self.radius_tx) }
    /// The enterprise access point a host RADIUS packet or PMK belongs to: the first
    /// enterprise one with a station associated (or the first enterprise one at all).
    fn radius_ap(&self) -> Option<usize> {
        self.aps.iter().position(|ap| ap.cfg.security.enterprise() && ap.state == StaState::Associated)
            .or_else(|| self.aps.iter().position(|ap| ap.cfg.security.enterprise()))
    }
    /// One EAP packet from the host's RADIUS endpoint for the station.
    pub fn receive_radius_packet(&mut self, packet: &[u8]) -> Result<(), String> {
        if !self.radius_enabled() { return Err("the RADIUS relay is off (esp32sim_wifi_radius)".into()); }
        if !(4..=radius::EAP_PACKET_MAX).contains(&packet.len()) {
            return Err(format!("EAP packet must be 4..={} bytes", radius::EAP_PACKET_MAX));
        }
        let Some(i) = self.radius_ap() else { return Err("no enterprise access point".into()) };
        if self.aps[i].state != StaState::Associated { return Err("no station is associated with the enterprise access point".into()); }
        let at = self.clock_us + 2_000;
        self.aps[i].send_eap_packet(packet, at);
        Ok(())
    }
    /// The PMK from the host's RADIUS endpoint (an Access-Accept's MPPE-Send-Key, first
    /// 32 bytes of the MSK): the access point starts its four-way handshake.
    pub fn deliver_radius_pmk(&mut self, pmk: &[u8; 32]) -> Result<(), String> {
        let Some(i) = self.radius_ap() else { return Err("no enterprise access point".into()) };
        self.aps[i].deliver_radius_pmk(pmk, self.clock_us)
    }
    /// Step the native RADIUS client: queued EAP packets from the station go to it, its
    /// answers go back to the station, and an accepted PMK is delivered to the access point.
    fn radius_step(&mut self, now_us: u64) {
        for i in 0..self.aps.len() { self.drain_ap_eap(i); }
        let Some(client) = self.radius_client.as_mut() else { return };
        for packet in std::mem::take(&mut self.radius_tx) { client.enqueue(packet); }
        let (sta, bssid) = match self.aps.iter().find(|ap| ap.cfg.security.enterprise()) {
            Some(ap) => (ap.sta, ap.cfg.bssid),
            None => return,
        };
        let poll = client.poll(now_us, &sta, &bssid);
        for packet in &poll.to_sta {
            // the client implies the relay is on; a refusal here (station left) drops it
            let _ = self.receive_radius_packet(packet);
        }
        if let Some(pmk) = &poll.pmk {
            if let Err(e) = self.deliver_radius_pmk(pmk) {
                eprintln!("[radius] PMK delivery refused: {e}");
            }
        }
    }

    /// Raw 802.11 ESP-NOW Action frames sent by the guest since the last call.
    pub fn take_espnow_frames(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.espnow_tx)
    }

    /// Queue a raw 802.11 ESP-NOW Action frame from a peer for the guest's receive ring.
    pub fn receive_espnow_frame(&mut self, frame: &[u8]) -> Result<(), String> {
        if !(24..=RELAY_FRAME_MAX).contains(&frame.len()) {
            return Err(format!("ESP-NOW frame must be 24..={RELAY_FRAME_MAX} bytes without FCS"));
        }
        if self.espnow_rx.len() >= RELAY_QUEUE {
            return Err("ESP-NOW receive queue full".into());
        }
        self.espnow_rx.push(frame.to_vec());
        Ok(())
    }

    /// The end-of-run lines, one per line without a final newline: what the station sent and
    /// received, what the access point saw, and what the network behind it answered. Empty when
    /// the station never used the radio and there is no network.
    pub fn report(&self) -> String {
        let mut lines = Vec::new();
        if self.tx_frames + self.rx_frames + self.rx_dropped + self.rx_unarmed > 0 {
            let unarmed = if self.rx_unarmed > 0 { format!(", {} before the receive ring was set up", self.rx_unarmed) } else { String::new() };
            let guest = match (&self.sta, self.aps.is_empty()) { (Some(_), true) => "the guest's access point", (Some(_), false) => "the guest's station and access point", _ => "the station" };
            let full = if self.air_dropped > 0 { format!(", {} from the network dropped: air queue full", self.air_dropped) } else { String::new() };
            lines.push(format!("[emu] wifi: {} frames sent by {guest}, {} received ({} dropped: no descriptor{unarmed}{full}){}", self.tx_frames, self.rx_frames, self.rx_dropped, self.aps.iter().map(|ap| {
                let name = if self.aps.len() > 1 { format!(" '{}'", ap.cfg.ssid) } else { String::new() };
                format!("; AP{name}: {} beacons, {} probe responses, {} data frames from the station, state {:?}", ap.stats.0, ap.stats.1, ap.stats.2, ap.state)
            }).collect::<String>()));
        }
        if let Some(s) = &self.sta {
            let mut relay = String::new();
            if self.tx_dropped > 0 { relay += &format!(", {} frames from the access point the relay could not take", self.tx_dropped); }
            if self.relay_lost > 0 { relay += &format!(", {} relayed frames lost as the station had left", self.relay_lost); }
            lines.push(format!("{}{relay}", s.report()));
        }
        // Beside access points (AP+STA) the access points' network can have a NAT of its own too:
        // the virtual station's line says whose it is.
        if let Some(t) = &self.sta_nat { lines.push(nat_line(if self.aps.is_empty() { "nat" } else { "nat (wifi-sta)" }, t)); }
        if let Some(n) = &self.net { lines.push(format!("[emu] net: {} DHCP leases, {} ARP replies, {} DNS answers, {} NTP answers, {} TCP refused, {} pings, {} frames ignored{}", n.dhcp_acks, n.arp_replies, n.dns_answers, n.ntp_answers, n.tcp_rejects, n.pings, n.unhandled,
            if n.ra_answers + n.na_answers + n.pings6 + n.udp6_echoes > 0 { format!(", {} IPv6 router advertisements, {} neighbor advertisements, {} IPv6 pings, {} IPv6 UDP echoes", n.ra_answers, n.na_answers, n.pings6, n.udp6_echoes) } else { String::new() }));
            if let Some(t) = &n.nat { lines.push(nat_line("nat", t)); } }
        lines.join("\n")
    }
}

/// True for IEEE 802.11 Vendor-Specific Action frames carrying the Espressif ESP-NOW OUI (18:fe:34).
fn is_espnow_action(frame: &[u8]) -> bool {
    frame.len() >= 28
        && (frame[0] & 0xfc) == 0xd0
        && frame[24] == 0x7f
        && frame[25..28] == [0x18, 0xfe, 0x34]
}

/// The end-of-run line of a NAT, behind the access point's network or the virtual station,
/// labelled `[emu] {label}:`.
fn nat_line(label: &str, t: &crate::nat::Nat) -> String {
    let inbound = if t.hostfwd == 0 { String::new() } else { format!(", {} inbound, {} hostfwd", t.tcp_accepted, t.hostfwd) };
    let mut udp_inbound = if t.udp_inbound == 0 { String::new() } else { format!(", {} inbound", t.udp_inbound) };
    if t.udp_refused > 0 { udp_inbound += &format!(", {} inbound turned away", t.udp_refused); }
    if t.udp_oversize > 0 { udp_inbound += &format!(", {} datagrams over the MTU dropped", t.udp_oversize); }
    format!("[emu] {label}: {} TCP connections ({} failed{}), {} UDP flows ({} evicted, {} send errors{}), {} bytes out, {} bytes in", t.tcp_opened, t.tcp_refused, inbound, t.udp_flows, t.udp_evicted, t.udp_send_errors, udp_inbound, t.bytes_to_host, t.bytes_to_guest)
}
