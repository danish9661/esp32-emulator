//! Native front end for `--usb-device`: turn a parsed
//! [`esp_soc::usb_device::UsbDeviceSpec`] into the `UsbHostPeer` the chip's DWC2 host
//! port installs. The pure syntax lives in esp-soc (and its tests); here are the host-OS
//! resources the CLI owns:
//! - [`FileDisk`]: the MSC image file as a 512-byte-block `DiskImage` (read-write or `ro`);
//! - [`TcpCdc`]: the `cdc-acm:tcp:HOST:PORT` byte stream, single-threaded and
//!   non-blocking like `esp_soc::uart_tcp` — the emulator thread's USB token calls poll
//!   the socket, so a stalled server only back-pressures the CDC channel.

use esp_periph::usb_otg::{CdcAcmData, CdcGadgetPeer, DiskImage, MscPeer, Speed, UsbHostPeer, MSC_BLOCK_SIZE};
use esp_soc::usb_device::{UsbDeviceKind, UsbDeviceSpec};
use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::time::Duration;

/// An MSC disk backed by a host image file. Writes are write-through (`write_all` +
/// `sync_all` on SYNCHRONIZE CACHE), so an emulator crash cannot leave a torn block
/// beyond the last write.
pub struct FileDisk {
    file: File,
    blocks: u64,
    writable: bool,
}

impl FileDisk {
    /// Open `path`; `read_only` opens without write permission and reports WP to SCSI.
    /// An image shorter than one block is refused rather than presented as a 0-block disk.
    pub fn open(path: &Path, read_only: bool) -> Result<Self, String> {
        let file = OpenOptions::new()
            .read(true)
            .write(!read_only)
            .open(path)
            .map_err(|e| format!("open disk image {}: {e}", path.display()))?;
        let len = file.metadata().map_err(|e| format!("stat {}: {e}", path.display()))?.len();
        let blocks = len / MSC_BLOCK_SIZE as u64;
        if blocks == 0 {
            return Err(format!("{} is {} bytes; an MSC image needs at least one {MSC_BLOCK_SIZE}-byte block", path.display(), len));
        }
        Ok(FileDisk { file, blocks, writable: !read_only })
    }

    fn check(&self, lba: u64, buf_len: usize) -> Result<u64, String> {
        if !buf_len.is_multiple_of(MSC_BLOCK_SIZE as usize) {
            return Err(format!("{} bytes is not whole {MSC_BLOCK_SIZE}-byte blocks", buf_len));
        }
        let count = (buf_len / MSC_BLOCK_SIZE as usize) as u64;
        let end = lba.checked_add(count).ok_or("LBA overflow")?;
        if end > self.blocks {
            return Err(format!("LBA {lba}+{count} past {} blocks", self.blocks));
        }
        lba.checked_mul(MSC_BLOCK_SIZE as u64).ok_or_else(|| "byte offset overflow".into())
    }
}

impl DiskImage for FileDisk {
    fn blocks(&self) -> u64 { self.blocks }
    fn read_blocks(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), String> {
        let off = self.check(lba, buf.len())?;
        self.file.seek(SeekFrom::Start(off)).map_err(|e| format!("seek {off}: {e}"))?;
        self.file.read_exact(buf).map_err(|e| format!("read at {off}: {e}"))
    }
    fn write_blocks(&mut self, lba: u64, buf: &[u8]) -> Result<(), String> {
        if !self.writable { return Err("the image was opened read-only".into()); }
        let off = self.check(lba, buf.len())?;
        self.file.seek(SeekFrom::Start(off)).map_err(|e| format!("seek {off}: {e}"))?;
        self.file.write_all(buf).map_err(|e| format!("write at {off}: {e}"))
    }
    fn writable(&self) -> bool { self.writable }
    fn flush(&mut self) -> Result<(), String> { self.file.sync_all().map_err(|e| format!("sync: {e}")) }
}

/// The TCP byte stream behind `cdc-acm:tcp:HOST:PORT`. The emulator connects at startup
/// (bounded connect timeout); afterward every read/write is non-blocking. A closed or
/// refused-after-startup socket is remembered (`closed`) and subsequent data is dropped
/// rather than panicking the run; there is no automatic reconnect in this revision.
pub struct TcpCdc {
    stream: TcpStream,
    /// Bytes the server sent, waiting for a bulk IN token.
    rx: VecDeque<u8>,
    /// Guest bytes the kernel socket buffer would not take yet.
    tx: Vec<u8>,
    closed: bool,
}

/// Most unsent guest bytes retained when the server stops reading; older bytes drop.
const TX_PENDING_MAX: usize = 1 << 20;

impl TcpCdc {
    /// Resolve `host:port`, connect to the first reachable address within 5 s, then make
    /// the socket non-blocking and disable Nagle (CDC serial is interactive).
    pub fn connect(host: &str, port: u16) -> Result<Self, String> {
        let addr = (host, port);
        let addrs: Vec<_> = addr.to_socket_addrs().map_err(|e| format!("resolve {host}:{port}: {e}"))?.collect();
        if addrs.is_empty() { return Err(format!("{host}:{port}: no socket addresses")); }
        let mut last = None;
        let mut stream = None;
        for a in &addrs {
            match TcpStream::connect_timeout(a, Duration::from_secs(5)) {
                Ok(s) => { stream = Some(s); break; }
                Err(e) => last = Some(e),
            }
        }
        let stream = stream.ok_or_else(|| format!("connect CDC TCP {host}:{port}: {}", last.map(|e| e.to_string()).unwrap_or_else(|| "no address".into())))?;
        stream.set_nonblocking(true).map_err(|e| format!("non-blocking socket: {e}"))?;
        let _ = stream.set_nodelay(true);
        eprintln!("[usb-device] CDC serial connected to {host}:{port}");
        Ok(TcpCdc { stream, rx: VecDeque::new(), tx: Vec::new(), closed: false })
    }

    fn pump_read(&mut self) {
        if self.closed { return; }
        let mut tmp = [0u8; 4096];
        loop {
            match self.stream.read(&mut tmp) {
                Ok(0) => { self.closed = true; break; }
                Ok(n) => self.rx.extend(tmp[..n].iter().copied()),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => { self.closed = true; break; }
            }
        }
    }

    fn flush_tx(&mut self) {
        while !self.tx.is_empty() {
            match self.stream.write(&self.tx) {
                Ok(0) => { self.closed = true; break; }
                Ok(n) => { self.tx.drain(..n); }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => { self.closed = true; break; }
            }
        }
        if self.tx.len() > TX_PENDING_MAX {
            let cut = self.tx.len() - TX_PENDING_MAX;
            self.tx.drain(..cut);
        }
    }
}

impl CdcAcmData for TcpCdc {
    fn cdc_out(&mut self, data: &[u8]) {
        if self.closed || data.is_empty() { return; }
        self.tx.extend_from_slice(data);
        self.flush_tx();
    }
    fn cdc_in(&mut self, max: usize) -> Vec<u8> {
        self.pump_read();
        self.flush_tx();
        let n = max.min(self.rx.len());
        self.rx.drain(..n).collect()
    }
}

/// Build the peer one `--usb-device` spec describes, already configured for `speed`.
/// File and socket errors are returned as the CLI's usage-error text; nothing is attached
/// on failure (the caller only installs an `Ok` peer).
pub fn build(spec: &UsbDeviceSpec, speed: Speed) -> Result<Box<dyn UsbHostPeer>, String> {
    match &spec.kind {
        UsbDeviceKind::CdcAcm => Ok(Box::new(cdc_gadget(spec, speed, None))),
        UsbDeviceKind::CdcAcmTcp { host, port } => {
            let tcp = TcpCdc::connect(host, *port)?;
            Ok(Box::new(cdc_gadget(spec, speed, Some(Box::new(tcp)))))
        }
        UsbDeviceKind::Msc { image, read_only } => {
            let disk = FileDisk::open(image, *read_only)?;
            let mut peer = MscPeer::new(disk, spec.vid, spec.pid, speed);
            if let Some(serial) = &spec.serial { peer = peer.with_serial(serial); }
            Ok(Box::new(peer))
        }
    }
}

fn cdc_gadget(spec: &UsbDeviceSpec, speed: Speed, data: Option<Box<dyn CdcAcmData>>) -> CdcGadgetPeer {
    let mut gadget = match &spec.serial {
        Some(serial) => CdcGadgetPeer::with_serial(spec.vid, spec.pid, 64, speed, serial),
        None => CdcGadgetPeer::new(spec.vid, spec.pid, 64, speed),
    };
    if let Some(io) = data { gadget = gadget.with_data(io); }
    gadget
}

#[cfg(test)]
mod tests {
    use super::*;
    use esp_periph::usb_otg::{HostStatus, Pid};
    use std::io::{Read, Write};

    fn temp_image(tag: &str, blocks: u64) -> std::path::PathBuf {
        let n = std::sync::atomic::AtomicU64::new(0);
        let mut p = std::env::temp_dir();
        p.push(format!("esp32sim-usbdev-{}-{}-{}.img", std::process::id(), tag, n.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        let data = vec![0u8; blocks as usize * MSC_BLOCK_SIZE as usize];
        std::fs::write(&p, data).unwrap();
        p
    }

    #[test]
    fn file_disk_round_trips_blocks_and_rejects_bad_ranges() {
        let p = temp_image("rw", 4);
        let mut d = FileDisk::open(&p, false).unwrap();
        assert_eq!(d.blocks(), 4);
        let mut b = vec![0u8; MSC_BLOCK_SIZE as usize];
        for (i, x) in b.iter_mut().enumerate() { *x = (i & 0xff) as u8; }
        d.write_blocks(2, &b).unwrap();
        let mut got = vec![0u8; MSC_BLOCK_SIZE as usize];
        d.read_blocks(2, &mut got).unwrap();
        assert_eq!(got, b);
        assert!(d.write_blocks(4, &b).is_err(), "past the end");
        assert!(d.read_blocks(3, &mut vec![0u8; 513]).is_err(), "partial buffer");
        drop(d);
        let mut ro = FileDisk::open(&p, true).unwrap();
        assert!(!ro.writable());
        assert!(ro.write_blocks(0, &b).is_err());
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn tcp_cdc_carries_bytes_both_ways() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut cdc = TcpCdc::connect("127.0.0.1", port).unwrap();
        let (mut srv, _) = listener.accept().unwrap();
        srv.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        // guest → server
        cdc.cdc_out(b"guest-says");
        let mut buf = [0u8; 32];
        let n = srv.read(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"guest-says");
        // server → guest
        srv.write_all(b"server-says").unwrap();
        let mut got = Vec::new();
        for _ in 0..200 {
            got.extend(cdc.cdc_in(64));
            if got.len() >= 11 { break; }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(got, b"server-says");
    }

    #[test]
    fn build_msc_and_cdc_peers_from_specs() {
        let p = temp_image("build", 2);
        let spec = UsbDeviceSpec::parse(&format!("msc:{},ro", p.display())).unwrap();
        let mut peer = build(&spec, Speed::Full).unwrap();
        // Unconfigured: bulk EP stalls; EP0 still answers a descriptor.
        let mut d = [0u8; 18];
        let setup = [0x80, 6, 0x00, 0x01, 0, 0, 18, 0];
        peer.token(Pid::Setup, 0, 0, &mut setup.clone());
        let (st, n) = peer.token(Pid::In(true), 0, 0, &mut d);
        assert_eq!(st, HostStatus::Ack);
        assert_eq!(n, 18);
        assert_eq!(&d[8..12], &[0x3a, 0x30, 0x02, 0x40]); // 303a:4002
        std::fs::remove_file(&p).unwrap();

        let spec = UsbDeviceSpec::parse("cdc-acm").unwrap();
        let mut peer = build(&spec, Speed::Full).unwrap();
        // A fresh CDC gadget answers EP0 descriptors at address 0.
        let mut dd = [0u8; 18];
        let setup = [0x80, 6, 0x00, 0x01, 0, 0, 18, 0];
        peer.token(Pid::Setup, 0, 0, &mut setup.clone());
        let (st, n) = peer.token(Pid::In(true), 0, 0, &mut dd);
        assert_eq!((st, n), (HostStatus::Ack, 18));
        assert_eq!(&dd[8..12], &[0x3a, 0x30, 0x01, 0x40]); // 303a:4001
    }
}
