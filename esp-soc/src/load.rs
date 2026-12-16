//! Input contracts shared by native and browser front ends.
use crate::{Machine, Soc, SocBus};

/// Parse the return value shared by CLI, browser and network stubs.
pub fn stub_spec(spec: &str) -> Result<(&str, u32), String> {
    let (name, value) = spec.split_once('=').unwrap_or((spec, "0"));
    if name.is_empty() { return Err("stub name must not be empty".into()); }
    let value = match value {
        "true" => 1,
        "false" => 0,
        value => match value.strip_prefix("0x") {
            Some(hex) => u32::from_str_radix(hex, 16),
            None => value.parse(),
        }.map_err(|_| format!("invalid return value in {spec:?}: expected u32, true or false"))?,
    };
    Ok((name, value))
}

/// Stable load-kind numbers used by both browser ABIs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum LoadKind {
    Rom = 0,
    Bootloader = 1,
    Partitions = 2,
    App = 3,
    Symbols = 4,
    Flash = 5,
    Script = 6,
    /// BMP/PPM, or baseline JPEG for boards whose camera accepts encoded input
    CameraPicture = 7,
    /// a card image for the SD socket, held in memory
    SdCard = 8,
}

impl TryFrom<u32> for LoadKind {
    type Error = String;
    fn try_from(kind: u32) -> Result<Self, Self::Error> {
        match kind {
            0 => Ok(Self::Rom),
            1 => Ok(Self::Bootloader),
            2 => Ok(Self::Partitions),
            3 => Ok(Self::App),
            4 => Ok(Self::Symbols),
            5 => Ok(Self::Flash),
            6 => Ok(Self::Script),
            7 => Ok(Self::CameraPicture),
            8 => Ok(Self::SdCard),
            _ => Err(format!("unknown load kind {kind}")),
        }
    }
}

/// The largest flash image the loader materialises in memory: 128 MiB, the
/// largest flash size esptool defines (upstream esp-emu honours 1–128 MB).
const MAX_FLASH_IMAGE: usize = 128 << 20;

/// Bytes for a whole flash image: raw passthrough, or Intel HEX as produced
/// by `esptool merge-bin --format hex`, detected from the contents (the first
/// non-blank byte is `:`). HEX records are checksummed and placed at their
/// linear/segment addresses over an 0xFF-filled image; data records past the
/// 128 MiB ceiling are refused before any such allocation happens.
pub fn flash_bytes(data: &[u8]) -> Result<Vec<u8>, String> {
    let Some(first) = data.iter().find(|b| !b.is_ascii_whitespace()) else { return Ok(data.to_vec()) };
    if *first != b':' { return Ok(data.to_vec()) }
    let text = std::str::from_utf8(data).map_err(|_| "Intel HEX firmware is not UTF-8".to_string())?;
    let mut image: Vec<u8> = Vec::new();
    let mut base: u32 = 0;
    for (n, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() { continue }
        let err = |what: &str| format!("Intel HEX line {}: {what}", n + 1);
        let body = line.strip_prefix(':').ok_or_else(|| err("record does not start with ':'"))?;
        if body.len() < 10 || body.len() % 2 != 0 { return Err(err("bad record length")) }
        let mut bytes = Vec::with_capacity(body.len() / 2);
        for pair in body.as_bytes().chunks(2) {
            let pair = std::str::from_utf8(pair).map_err(|_| err("non-ASCII in record"))?;
            bytes.push(u8::from_str_radix(pair, 16).map_err(|_| err("bad hex"))?);
        }
        if bytes.iter().fold(0u8, |a, b| a.wrapping_add(*b)) != 0 { return Err(err("checksum mismatch")) }
        let count = bytes[0] as usize;
        if bytes.len() != 4 + count + 1 { return Err(err("record length does not match its byte count")) }
        let addr = u16::from_be_bytes([bytes[1], bytes[2]]) as u32;
        let payload = &bytes[4..4 + count];
        match bytes[3] {
            0 => {
                let start = base.checked_add(addr).ok_or_else(|| err("record address overflow"))?;
                let end = start.checked_add(count as u32).ok_or_else(|| err("record address overflow"))?;
                if end as usize > MAX_FLASH_IMAGE { return Err(err("record lands past the 128 MiB flash ceiling")) }
                if image.len() < end as usize { image.resize(end as usize, 0xff) }
                image[start as usize..end as usize].copy_from_slice(payload);
            }
            1 => break,
            2 if count == 2 => base = (u16::from_be_bytes([payload[0], payload[1]]) as u32) << 4,
            4 if count == 2 => base = u32::from_be_bytes([payload[0], payload[1], 0, 0]),
            ty => return Err(err(&format!("unsupported record type {ty:#04x}"))),
        }
    }
    Ok(image)
}

/// `Soc::check_image` for a whole flash image: its bootloader and the app at 0x10000, where the
/// loaders put one. The partition table is not read, so an app at another offset is not checked;
/// its bootloader still is.
pub fn check_flash_image<S: Soc>(flash: &[u8]) -> Result<(), String> {
    for (what, off) in [("bootloader", S::BOOTLOADER_OFFSET), ("app", 0x10000)] {
        if let Some(image) = flash.get(off..) { S::check_image(image).map_err(|e| format!("({what} at {off:#x}) {e}"))?; }
    }
    Ok(())
}

impl<S: Soc> Machine<S> {
    pub fn load_input(&mut self, kind: LoadKind, data: &[u8]) -> Result<(), String> {
        match kind {
            LoadKind::Rom => self.load_rom(data),
            LoadKind::Bootloader => { S::check_image(data).map_err(|e| format!("the bootloader {e}"))?; self.write_flash(S::BOOTLOADER_OFFSET, data) }
            LoadKind::Flash => { let image = flash_bytes(data)?; check_flash_image::<S>(&image).map_err(|e| format!("the flash image {e}"))?; self.write_flash(0, &image) }
            LoadKind::Partitions => self.write_flash(0x8000, data),
            LoadKind::App => { S::check_image(data).map_err(|e| format!("the app {e}"))?; self.write_flash(0x10000, data) }
            LoadKind::Symbols => self.add_symbols(data),
            LoadKind::Script => {
                let text = std::str::from_utf8(data).map_err(|_| "script is not UTF-8")?;
                self.load_script(text)
            }
            LoadKind::CameraPicture if data.starts_with(&[0xff, 0xd8]) => {
                let jpeg = crate::picture::Jpeg::parse(data.to_vec()).map_err(|e| e.to_string())?;
                self.bus.board().set_camera_jpeg(jpeg).map_err(|e| e.to_string())
            }
            LoadKind::CameraPicture => {
                let picture = crate::picture::parse(data)?;
                self.bus.board().set_camera_picture(picture).map_err(str::to_owned)?;
                Ok(())
            }
            LoadKind::SdCard => self.bus.attach_sd_card(Box::new(esp_periph::sdmmc::MemStore(data.to_vec())), Default::default()).map(|_| ()),
        }
    }

    /// Resolve a symbol first, then a hexadecimal address with a required `0x` prefix.
    pub fn resolve_stub(&self, name: &str) -> Option<u32> {
        self.sym_addr(name).or_else(|| {
            u32::from_str_radix(name.strip_prefix("0x")?, 16).ok()
        })
    }

    /// Trace every symbol with this prefix, or one exact name when suffixed with `$`.
    pub fn trace_fns(&mut self, pattern: &str) -> usize {
        let exact = pattern.strip_suffix('$');
        let mut matched = 0;
        for (&addr, name) in &self.symbols {
            if exact.map_or_else(|| name.starts_with(pattern), |exact| name == exact) {
                self.fn_probes.insert(addr, name.clone());
                matched += 1;
            }
        }
        matched
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(addr: u16, ty: u8, data: &[u8]) -> String {
        let mut bytes = vec![data.len() as u8, (addr >> 8) as u8, addr as u8, ty];
        bytes.extend_from_slice(data);
        let sum: u8 = bytes.iter().fold(0u8, |a, b| a.wrapping_add(*b));
        let cc = 0u8.wrapping_sub(sum);
        format!(":{}{cc:02X}", bytes.iter().map(|b| format!("{b:02X}")).collect::<String>())
    }
    const EOF: &str = ":00000001FF";

    #[test]
    fn raw_image_passes_through_unchanged() {
        assert_eq!(flash_bytes(&[0xea, 0x03, 1, 2, 3]).unwrap(), vec![0xea, 0x03, 1, 2, 3]);
        assert_eq!(flash_bytes(b"").unwrap(), Vec::<u8>::new());
    }

    #[test]
    fn hex_records_fill_gaps_with_ff_and_stop_at_eof() {
        let text = format!("{}\n{}\n{}\n{}", rec(0, 0, b"AB"), rec(4, 0, b"C"), EOF, rec(0, 0, b"ZZ"));
        assert_eq!(flash_bytes(text.as_bytes()).unwrap(), vec![b'A', b'B', 0xff, 0xff, b'C']);
    }

    #[test]
    fn hex_segment_and_linear_bases_place_records() {
        // Type 02: segment 0x0001 -> base 0x10; record at 0 lands at 0x10.
        let text = format!("{}\n{}\n{}", rec(0, 2, &[0, 1]), rec(0, 0, b"X"), EOF);
        let img = flash_bytes(text.as_bytes()).unwrap();
        assert_eq!(img.len(), 0x11);
        assert_eq!(img[0x10], b'X');
        assert!(img[..0x10].iter().all(|&b| b == 0xff));
        // Type 04: upper 0x0001 -> base 0x10000.
        let text = format!("{}\n{}\n{}", rec(0, 4, &[0, 1]), rec(2, 0, b"Y"), EOF);
        let img = flash_bytes(text.as_bytes()).unwrap();
        assert_eq!(img.len(), 0x10003);
        assert_eq!(img[0x10002], b'Y');
    }

    #[test]
    fn hex_bad_checksum_unknown_type_and_oversize_are_refused() {
        let mut bad = rec(0, 0, b"AB");
        bad.replace_range(..1, ":");
        let last = bad.pop().unwrap();
        bad.push(if last == '0' { '1' } else { '0' });
        assert!(flash_bytes(format!("{bad}\n{EOF}").as_bytes()).is_err(), "checksum must be verified");
        assert!(flash_bytes(format!("{}\n{EOF}", rec(0, 6, &[1, 2])).as_bytes()).is_err(), "record type 06 is not flash data");
        // A record past the 128 MiB flash ceiling (upstream's largest honoured size) is refused
        // before any such allocation happens: linear base 0x0800 is exactly 128 MiB.
        let text = format!("{}\n{}\n{}", rec(0, 4, &[8, 0]), rec(0, 0, b"Q"), EOF);
        assert!(flash_bytes(text.as_bytes()).is_err());
        let text = format!("{}\n{}", rec(0, 0, b"AB"), "not a record");
        assert!(flash_bytes(text.as_bytes()).is_err(), "a non-record line mid-file is an error");
    }
}
