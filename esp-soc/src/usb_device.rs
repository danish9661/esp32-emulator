//! The `--usb-device KIND[,OPTS]` specification: a plug-in USB device function for a
//! chip's DWC2 **host** port (the guest firmware is the USB host), the guest-as-host
//! mirror of `usb_host` (which scripts a host on the cable's device port).
//!
//! Kinds:
//! - `cdc-acm` — a CDC-ACM serial port whose bulk OUT bytes echo back on bulk IN
//!   (`CdcGadgetPeer`);
//! - `cdc-acm:tcp:HOST:PORT` — the same CDC-ACM function bridged to a TCP server
//!   (the CLI's native builder supplies the socket backend);
//! - `msc:IMAGE[,ro]` — a USB mass-storage disk backed by a 512-byte-block image file
//!   (`MscPeer`; the CLI's native builder opens the file).
//!
//! Options (comma separated, `key=value` unless a bare flag): `port=N` (the root port
//! index, default 0; every modelled chip has one DWC2 host port), `vid=HEX`/`pid=HEX`,
//! `serial=STR`, `speed=full|high` and, for MSC, the bare `ro` (read-only). The parser
//! is pure so the CLI and tests share it; opening files and sockets stays in the front
//! end (`cli/src/usb_device.rs`). External hubs are not modelled, so one port takes one
//! device; the flag itself is repeatable for distinct `port=N` ports.

use esp_periph::usb_otg::Speed;
use std::path::PathBuf;

/// The device function a spec asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UsbDeviceKind {
    /// CDC-ACM with the built-in OUT→IN echo.
    CdcAcm,
    /// CDC-ACM whose byte stream is a TCP connection to `host:port`.
    CdcAcmTcp { host: String, port: u16 },
    /// BOT/SCSI mass storage backed by `image`.
    Msc { image: PathBuf, read_only: bool },
}

/// A parsed `--usb-device` value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsbDeviceSpec {
    pub kind: UsbDeviceKind,
    /// Root port index (`port=N`, default 0).
    pub port: u8,
    pub vid: u16,
    pub pid: u16,
    /// Optional USB serial string (else the peer's default).
    pub serial: Option<String>,
    /// Forced enumeration speed; `None` lets the front end pick the port default.
    pub speed: Option<Speed>,
}

impl UsbDeviceSpec {
    /// Parse one `--usb-device` value; the error names the bad field for the CLI's usage error.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.is_empty() { return Err("an empty --usb-device spec".into()); }
        // The head is everything before the first comma; the remaining comma fields are
        // options. Image paths containing commas are not supported (they would be options).
        let mut fields = text.split(',');
        let head = fields.next().unwrap().trim();
        let (mut kind, default_vid, default_pid) = parse_head(head)?;
        let (mut port, mut vid, mut pid, mut serial, mut speed) = (0u8, None, None, None, None);
        let mut read_only = false;
        for field in fields {
            let field = field.trim();
            if field.is_empty() { continue; }
            if field == "ro" {
                if !matches!(kind, UsbDeviceKind::Msc { .. }) {
                    return Err("'ro' is only valid for msc:IMAGE".into());
                }
                read_only = true;
                continue;
            }
            let (key, value) = field.split_once('=')
                .ok_or_else(|| format!("bad option {field:?}: expected key=value (or the bare 'ro')"))?;
            let (key, value) = (key.trim(), value.trim());
            match key {
                "port" => port = value.parse().map_err(|_| format!("port={value:?}: expected a port number 0..255"))?,
                "vid" => vid = Some(parse_hex16(value, "vid")?),
                "pid" => pid = Some(parse_hex16(value, "pid")?),
                "serial" => if value.is_empty() { return Err("serial= needs a non-empty string".into()); } else { serial = Some(value.to_string()) },
                "speed" => speed = Some(match value {
                    "full" | "fs" => Speed::Full,
                    "high" | "hs" => Speed::High,
                    _ => return Err(format!("speed={value:?}: expected full or high")),
                }),
                other => return Err(format!("unknown option {other:?} (port, vid, pid, serial, speed, ro)")),
            }
        }
        if let UsbDeviceKind::Msc { read_only: ro, .. } = &mut kind { *ro = read_only; }
        Ok(UsbDeviceSpec { kind, port, vid: vid.unwrap_or(default_vid), pid: pid.unwrap_or(default_pid), serial, speed })
    }

    /// The one-line label the attach log and errors use.
    pub fn describe(&self) -> String {
        let ids = format!("{:04x}:{:04x}", self.vid, self.pid);
        match &self.kind {
            UsbDeviceKind::CdcAcm => format!("CDC-ACM echo {ids}"),
            UsbDeviceKind::CdcAcmTcp { host, port } => format!("CDC-ACM TCP {host}:{port} {ids}"),
            UsbDeviceKind::Msc { image, read_only } =>
                format!("MSC {} ({}) {ids}", image.display(), if *read_only { "read-only" } else { "read-write" }),
        }
    }
}

/// Parse the kind-and-positionals head (everything before the option commas).
fn parse_head(head: &str) -> Result<(UsbDeviceKind, u16, u16), String> {
    if head == "cdc-acm" {
        return Ok((UsbDeviceKind::CdcAcm, 0x303a, 0x4001)); // the CDC gadget's default IDs
    }
    if let Some(addr) = head.strip_prefix("cdc-acm:tcp:") {
        let (host, port) = addr.rsplit_once(':')
            .ok_or_else(|| "cdc-acm:tcp:HOST:PORT needs both host and port".to_string())?;
        let host = host.trim_start_matches('[').trim_end_matches(']'); // [::1] → ::1
        if host.is_empty() { return Err("cdc-acm:tcp:HOST:PORT needs a host".into()); }
        let port: u16 = port.parse().map_err(|_| format!("cdc-acm:tcp: bad port {port:?}"))?;
        if port == 0 { return Err("cdc-acm:tcp: port 0 is not a server port".into()); }
        return Ok((UsbDeviceKind::CdcAcmTcp { host: host.to_string(), port }, 0x303a, 0x4001));
    }
    if let Some(image) = head.strip_prefix("msc:") {
        if image.is_empty() { return Err("msc:IMAGE needs a disk image path".into()); }
        // The MSC example device in this repo's goldens enumerates as 303a:4002.
        return Ok((UsbDeviceKind::Msc { image: PathBuf::from(image), read_only: false }, 0x303a, 0x4002));
    }
    Err(format!("unknown USB device {head:?}: expected 'cdc-acm', 'cdc-acm:tcp:HOST:PORT' or 'msc:IMAGE[,ro]'"))
}

/// A 16-bit hex id with an optional `0x` prefix, as the CLI's other hex options parse.
fn parse_hex16(value: &str, name: &str) -> Result<u16, String> {
    let hex = value.strip_prefix("0x").or_else(|| value.strip_prefix("0X")).unwrap_or(value);
    u16::from_str_radix(hex, 16).map_err(|_| format!("{name}={value:?}: expected a 16-bit hex id such as 0x303a"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_every_kind_with_defaults_and_options() {
        let cdc = UsbDeviceSpec::parse("cdc-acm").unwrap();
        assert_eq!(cdc.kind, UsbDeviceKind::CdcAcm);
        assert_eq!(cdc.port, 0);
        assert_eq!((cdc.vid, cdc.pid), (0x303a, 0x4001));
        assert_eq!(cdc.speed, None);

        let tcp = UsbDeviceSpec::parse("cdc-acm:tcp:127.0.0.1:4231").unwrap();
        assert_eq!(tcp.kind, UsbDeviceKind::CdcAcmTcp { host: "127.0.0.1".into(), port: 4231 });
        assert_eq!((tcp.vid, tcp.pid), (0x303a, 0x4001));

        let tcp6 = UsbDeviceSpec::parse("cdc-acm:tcp:[::1]:9").unwrap();
        assert_eq!(tcp6.kind, UsbDeviceKind::CdcAcmTcp { host: "::1".into(), port: 9 });

        let msc = UsbDeviceSpec::parse("msc:disk.img").unwrap();
        assert_eq!(msc.kind, UsbDeviceKind::Msc { image: "disk.img".into(), read_only: false });
        assert_eq!((msc.vid, msc.pid), (0x303a, 0x4002));

        let ro = UsbDeviceSpec::parse("msc:/var/disk.img,ro,port=1,vid=0x1234,pid=5678,speed=high,serial=ABC").unwrap();
        assert_eq!(ro.kind, UsbDeviceKind::Msc { image: "/var/disk.img".into(), read_only: true });
        assert_eq!(ro.port, 1);
        assert_eq!((ro.vid, ro.pid), (0x1234, 0x5678));
        assert_eq!(ro.serial.as_deref(), Some("ABC"));
        assert_eq!(ro.speed, Some(Speed::High));

        let fs = UsbDeviceSpec::parse("cdc-acm,speed=full").unwrap();
        assert_eq!(fs.speed, Some(Speed::Full));
    }

    #[test]
    fn rejects_bad_specs_with_named_errors() {
        for bad in ["", "keyboard", "msc:", "cdc-acm:tcp:no-port", "cdc-acm:tcp:h:0",
                    "msc:d.img,ro=1", "cdc-acm,ro", "msc:d.img,port=999",
                    "cdc-acm,vid=zz", "msc:d.img,speed=1200", "msc:d.img,bogus=1"] {
            assert!(UsbDeviceSpec::parse(bad).is_err(), "should reject {bad:?}");
        }
    }

    #[test]
    fn describe_names_the_device() {
        assert!(UsbDeviceSpec::parse("cdc-acm").unwrap().describe().contains("CDC-ACM echo 303a:4001"));
        assert!(UsbDeviceSpec::parse("msc:d.img,ro").unwrap().describe().contains("read-only"));
        assert!(UsbDeviceSpec::parse("cdc-acm:tcp:h:5").unwrap().describe().contains("h:5"));
    }
}
