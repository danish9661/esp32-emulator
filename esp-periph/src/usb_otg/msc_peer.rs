//! A USB mass-storage device function behind the DWC2 host port: SCSI over the
//! Bulk-Only Transport (BOT 1.0), the device-side mirror of the host-side
//! `esp_soc::usb_host::msc` (which drives the cable's device mode). Guest-as-host
//! firmware (ESP-IDF's USB Host MSC class driver, TinyUSB host) enumerates this peer
//! and reads/writes a disk image through CBW → data stage → CSW command streams.
//!
//! One LUN, 512-byte logical blocks (the disk contract; READ CAPACITY reports the
//! same). The SCSI subset the USB mass-storage class drivers use at enumeration and
//! file IO: INQUIRY, TEST UNIT READY, REQUEST SENSE, READ CAPACITY(10), MODE SENSE(6),
//! READ(10), WRITE(10), PREVENT/ALLOW MEDIUM REMOVAL, START STOP UNIT, SYNCHRONIZE
//! CACHE(10), VERIFY(10). An unsupported opcode completes CHECK CONDITION
//! (INVALID COMMAND OPERATION CODE); a failed IN data stage stalls the bulk IN pipe
//! until CLEAR_FEATURE, then presents its CSW, as BOT's error recovery expects; a
//! malformed CBW stalls both pipes until Bulk-Only Reset.
//!
//! The peer is packet-driven exactly as the DWC2 scheduler drives it: every `token`
//! gets one packet's buffer (`data.len()` is the packet capacity the guest programmed),
//! a multi-packet data stage is served across successive IN/OUT tokens, and the 13-byte
//! CSW is a separate IN transfer after the data stage. See `usb_otg.rs`'s
//! `host_sched_step` for the packet contract.

use super::{HostStatus, Pid, Speed, UsbHostPeer};

/// The disk's logical block size, fixed by this model's image contract (512 bytes).
pub const BLOCK_SIZE: u32 = 512;

/// A block-addressable disk the MSC peer serves. `read_blocks`/`write_blocks` receive
/// whole 512-byte blocks and must bounds-check; an `Err` fails the SCSI command with a
/// CHECK CONDITION instead of panicking the emulator on a guest-supplied LBA.
pub trait DiskImage {
    /// Number of 512-byte blocks (the last addressable LBA is `blocks - 1`).
    fn blocks(&self) -> u64;
    /// Fill `buf`, a whole number of blocks starting at `lba`.
    fn read_blocks(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), String>;
    /// Write `buf`, a whole number of blocks starting at `lba`.
    fn write_blocks(&mut self, lba: u64, buf: &[u8]) -> Result<(), String>;
    /// False makes every WRITE(10) complete with WRITE PROTECTED.
    fn writable(&self) -> bool;
    /// Persist cached writes (SYNCHRONIZE CACHE(10)); the default is a no-op.
    fn flush(&mut self) -> Result<(), String> { Ok(()) }
}

/// Bounds check for a `count`-block transfer at `lba`; the error names the range.
pub fn check_range(blocks: u64, lba: u64, count: u64) -> Result<(), String> {
    if count == 0 { return Ok(()); }
    let end = lba.checked_add(count).ok_or_else(|| format!("LBA {lba} + {count} overflows"))?;
    if end > blocks { return Err(format!("LBA range {lba}..{end} past {blocks} blocks")); }
    Ok(())
}

/// A `Vec<u8>` disk for tests and in-memory volumes: `data.len()` rounded down to blocks.
pub struct MemoryDisk {
    data: Vec<u8>,
    writable: bool,
}

impl MemoryDisk {
    /// Wrap an image; trailing bytes past the last whole block are ignored.
    pub fn new(data: Vec<u8>, writable: bool) -> Self { MemoryDisk { data, writable } }
    /// `blocks` blocks filled with `fill`.
    pub fn patterned(blocks: u64, fill: u8, writable: bool) -> Self {
        MemoryDisk { data: vec![fill; blocks as usize * BLOCK_SIZE as usize], writable }
    }
    /// The image bytes (whole blocks).
    pub fn as_bytes(&self) -> &[u8] { &self.data }
}

impl DiskImage for MemoryDisk {
    fn blocks(&self) -> u64 { (self.data.len() / BLOCK_SIZE as usize) as u64 }
    fn read_blocks(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), String> {
        if !buf.len().is_multiple_of(BLOCK_SIZE as usize) { return Err("read buffer is not whole blocks".into()); }
        check_range(self.blocks(), lba, (buf.len() / BLOCK_SIZE as usize) as u64)?;
        let off = lba as usize * BLOCK_SIZE as usize;
        buf.copy_from_slice(&self.data[off..off + buf.len()]);
        Ok(())
    }
    fn write_blocks(&mut self, lba: u64, buf: &[u8]) -> Result<(), String> {
        if !buf.len().is_multiple_of(BLOCK_SIZE as usize) { return Err("write buffer is not whole blocks".into()); }
        if !self.writable { return Err("write protected".into()); }
        check_range(self.blocks(), lba, (buf.len() / BLOCK_SIZE as usize) as u64)?;
        let off = lba as usize * BLOCK_SIZE as usize;
        self.data[off..off + buf.len()].copy_from_slice(buf);
        Ok(())
    }
    fn writable(&self) -> bool { self.writable }
}

// BOT signatures and class requests, the same values the host-side `usb_host::msc` uses.
const CBW_SIGNATURE: u32 = 0x4342_5355;
const CSW_SIGNATURE: u32 = 0x5342_5355;
const BULK_ONLY_RESET: u8 = 0xff;
const GET_MAX_LUN: u8 = 0xfe;

// SCSI operation codes (SPC-4/SBC-3), matching `usb_host::msc::op`.
mod op {
    pub const TEST_UNIT_READY: u8 = 0x00;
    pub const REQUEST_SENSE: u8 = 0x03;
    pub const INQUIRY: u8 = 0x12;
    pub const MODE_SENSE6: u8 = 0x1a;
    pub const START_STOP_UNIT: u8 = 0x1b;
    pub const PREVENT_ALLOW: u8 = 0x1e;
    pub const READ_CAPACITY10: u8 = 0x25;
    pub const READ10: u8 = 0x28;
    pub const WRITE10: u8 = 0x2a;
    pub const VERIFY10: u8 = 0x2f;
    pub const SYNCHRONIZE_CACHE10: u8 = 0x35;
}

// Sense keys / additional codes for CHECK CONDITION CSWs.
mod sense {
    pub const ILLEGAL_REQUEST: u8 = 0x05;
    pub const DATA_PROTECT: u8 = 0x07;
    pub const INVALID_OPCODE: u8 = 0x20;
    pub const LBA_OUT_OF_RANGE: u8 = 0x21;
    pub const WRITE_PROTECTED: u8 = 0x27;
}

/// Where the BOT command stream is between CBW and CSW.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum BotPhase {
    /// Waiting for the 31-byte CBW on bulk OUT.
    Cbw,
    /// Receiving a WRITE(10) data stage into `out_buf`.
    DataOut,
    /// `in_buf` is the command's data stage; when it drains the staged CSW loads.
    DataIn,
    /// An IN data stage failed: bulk IN STALLs until CLEAR_FEATURE loads `stall_csw`.
    StallIn,
    /// `in_buf` is the 13-byte CSW; when it drains the next CBW is expected.
    Csw,
    /// A malformed CBW stalled both bulk pipes until Bulk-Only Reset.
    ResetRecovery,
}

/// The virtual USB mass-storage device. `D` is the backing disk (file or memory).
pub struct MscPeer<D: DiskImage> {
    disk: D,
    vid: u16,
    pid: u16,
    serial: String,
    /// EP0 max packet (64 at both speeds); the bulk size follows `speed` (64/512).
    mps0: u8,
    bulk_mps: u16,
    // address / control pipe (the same SET_ADDRESS latch semantics `CdcGadgetPeer` has)
    addr_now: u8,
    pending_addr: Option<u8>,
    configured: bool,
    config_value: u8,
    ctrl_in: Vec<u8>,
    ctrl_in_pos: usize,
    ctrl_stall: bool,
    last_setup: [u8; 8],
    // BOT state
    phase: BotPhase,
    cbw: Vec<u8>,
    cbw_tag: u32,
    cbw_data_len: u32,
    cbw_flags: u8,
    cbw_cdb: [u8; 16],
    out_buf: Vec<u8>,
    in_buf: Vec<u8>,
    in_pos: usize,
    /// CSW status/residue staged to load when a successful data-IN stage drains.
    data_csw: (u8, u32),
    /// CSW held behind a stalled IN data stage until CLEAR_FEATURE (status, residue).
    stall_csw: Option<(u8, u32)>,
    sense: [u8; 18],
    /// Last backing-disk error text, for tests/diagnostics (the protocol answer is the CSW).
    pub last_disk_error: Option<String>,
    // stats
    pub commands: u64,
    pub read_bytes: u64,
    pub written_bytes: u64,
    pub check_conditions: u64,
    pub resets: u64,
}

fn be16(b: &[u8]) -> u16 { u16::from_be_bytes([b[0], b[1]]) }
fn be32(b: &[u8]) -> u32 { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) }

impl<D: DiskImage> MscPeer<D> {
    /// A drive with the given disk, VID/PID and attach speed. EP0's packet size is 64 at
    /// both speeds (USB 2.0 §9.6.6); the bulk size follows `speed`.
    pub fn new(disk: D, vid: u16, pid: u16, speed: Speed) -> Self {
        MscPeer {
            disk, vid, pid, serial: "MSCDISK0001".into(), mps0: 64,
            bulk_mps: if speed == Speed::High { 512 } else { 64 },
            addr_now: 0, pending_addr: None, configured: false, config_value: 0,
            ctrl_in: Vec::new(), ctrl_in_pos: 0, ctrl_stall: false, last_setup: [0; 8],
            phase: BotPhase::Cbw, cbw: Vec::with_capacity(31),
            cbw_tag: 0, cbw_data_len: 0, cbw_flags: 0, cbw_cdb: [0; 16],
            out_buf: Vec::new(), in_buf: Vec::new(), in_pos: 0,
            data_csw: (0, 0), stall_csw: None, sense: Self::no_sense(), last_disk_error: None,
            commands: 0, read_bytes: 0, written_bytes: 0, check_conditions: 0, resets: 0,
        }
    }

    /// Replace the serial string descriptor (truncated to 32 chars, as the CDC gadget).
    pub fn with_serial(mut self, serial: &str) -> Self { self.serial = serial.chars().take(32).collect(); self }

    /// The backing disk (inspect bytes after a WRITE(10) in tests).
    pub fn disk(&self) -> &D { &self.disk }
    /// The backing disk, mutable (test setup).
    pub fn disk_mut(&mut self) -> &mut D { &mut self.disk }
    /// Current BOT phase (tests).
    pub fn bot_phase(&self) -> &str {
        match self.phase {
            BotPhase::Cbw => "cbw", BotPhase::DataOut => "data-out", BotPhase::DataIn => "data-in",
            BotPhase::StallIn => "stall-in", BotPhase::Csw => "csw", BotPhase::ResetRecovery => "reset",
        }
    }

    fn no_sense() -> [u8; 18] {
        let mut s = [0u8; 18];
        s[0] = 0x70; // fixed format, current
        s[7] = 10;  // additional sense length
        s
    }

    fn utf16_string_descriptor(s: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(2 + s.chars().count() * 2);
        out.push(0); out.push(3);
        for c in s.chars() { out.extend_from_slice(&(c as u16).to_le_bytes()); }
        out[0] = out.len() as u8;
        out
    }

    /// The 18-byte device descriptor: USB 2.00, per-interface classes, EP0 64, one config.
    pub fn device_descriptor(&self) -> [u8; 18] {
        let mut d = [0u8; 18];
        d[0] = 18; d[1] = 1; d[3] = 0x02; d[7] = self.mps0;
        d[8..10].copy_from_slice(&self.vid.to_le_bytes());
        d[10..12].copy_from_slice(&self.pid.to_le_bytes());
        d[13] = 0x01; d[14] = 1; d[15] = 2; d[16] = 3; d[17] = 1;
        d
    }

    /// The configuration descriptor: one MSC interface (08/06/50) with bulk OUT EP1 and
    /// bulk IN EP0x81 at the speed's max packet size; total 32 bytes.
    pub fn config_descriptor(&self) -> Vec<u8> {
        let mps = self.bulk_mps;
        let mut body: Vec<u8> = vec![
            // interface 0, alt 0, 2 endpoints, class MSC / SCSI / BOT
            9, 4, 0, 0, 2, 0x08, 0x06, 0x50, 0,
            // EP1 OUT bulk
            7, 5, 0x01, 2, (mps & 0xff) as u8, (mps >> 8) as u8, 0,
            // EP1 IN bulk
            7, 5, 0x81, 2, (mps & 0xff) as u8, (mps >> 8) as u8, 0,
        ];
        let total = 9 + body.len() as u16;
        let mut out = vec![9, 2, (total & 0xff) as u8, (total >> 8) as u8, 1, 1, 0, 0x80, 50];
        out.append(&mut body);
        out
    }

    /// String descriptors: 0 = en-US, 1/2/3 = manufacturer/product/serial.
    pub fn string_descriptor(&self, index: u8) -> Option<Vec<u8>> {
        match index {
            0 => Some(vec![4, 3, 0x09, 0x04]),
            1 => Some(Self::utf16_string_descriptor("OpenHW")),
            2 => Some(Self::utf16_string_descriptor("USB MSC Drive")),
            3 => Some(Self::utf16_string_descriptor(&self.serial)),
            _ => None,
        }
    }

    /// Reset to power-up addressing/configuration (the disk content is untouched): the
    /// parity hook a future reset notification would drive; BOT_RESET uses it too.
    pub fn reset_device(&mut self) {
        self.addr_now = 0; self.pending_addr = None;
        self.configured = false; self.config_value = 0;
        self.ctrl_in.clear(); self.ctrl_in_pos = 0; self.ctrl_stall = false;
        self.reset_bot();
        self.resets += 1;
    }

    fn reset_bot(&mut self) {
        self.phase = BotPhase::Cbw;
        self.cbw.clear();
        self.out_buf.clear();
        self.in_buf.clear(); self.in_pos = 0;
        self.data_csw = (0, 0);
        self.stall_csw = None;
    }

    // ---- EP0 control pipe -------------------------------------------------------

    fn serve_in(&mut self, payload: &[u8], wlength: u16) -> (HostStatus, usize) {
        let end = if wlength > 0 { (wlength as usize).min(payload.len()) } else { payload.len() };
        self.ctrl_in = payload[..end].to_vec();
        self.ctrl_in_pos = 0;
        (HostStatus::Ack, 8)
    }

    fn stall_setup(&mut self) -> (HostStatus, usize) {
        // The SETUP packet itself ACKs; the data/status stage STALLs.
        self.ctrl_stall = true;
        (HostStatus::Ack, 8)
    }

    fn on_setup(&mut self, data: &[u8]) -> (HostStatus, usize) {
        if data.len() < 8 { return (HostStatus::Stall, 0); }
        let s: [u8; 8] = data[..8].try_into().unwrap();
        self.last_setup = s;
        let (rt, req) = (s[0], s[1]);
        let wvalue = u16::from_le_bytes([s[2], s[3]]);
        let windex = u16::from_le_bytes([s[4], s[5]]);
        let wlength = u16::from_le_bytes([s[6], s[7]]);
        self.ctrl_in.clear(); self.ctrl_in_pos = 0; self.ctrl_stall = false;
        let recipient = rt & 0x1f;
        let kind = (rt >> 5) & 3;
        // Standard requests (USB 2.0 chapter 9).
        if kind == 0 {
            return match req {
                6 => { // GET_DESCRIPTOR
                    let dtype = (wvalue >> 8) as u8;
                    let didx = (wvalue & 0xff) as u8;
                    match dtype {
                        1 => self.serve_in(&self.device_descriptor(), wlength),
                        2 => { let d = self.config_descriptor(); self.serve_in(&d, wlength) }
                        3 => match self.string_descriptor(didx) {
                            Some(d) => self.serve_in(&d, wlength),
                            None => self.stall_setup(),
                        },
                        4 => self.serve_in(&[9, 4, didx, 0, 2, 0x08, 0x06, 0x50, 0], wlength),
                        _ => self.stall_setup(),
                    }
                }
                5 => { self.pending_addr = Some((wvalue & 0x7f) as u8); (HostStatus::Ack, 8) }
                0 => self.serve_in(&[0, 0], wlength), // GET_STATUS
                1 => { // CLEAR_FEATURE(ENDPOINT_HALT)
                    if recipient == 2 && wvalue == 0 {
                        let ep = (windex & 0xff) as u8;
                        if ep == 0x81 {
                            // Release a stalled IN data stage into its pending CSW.
                            if let Some((status, residue)) = self.stall_csw.take() {
                                self.load_csw(status, residue);
                            } else if self.phase == BotPhase::StallIn {
                                self.phase = BotPhase::Cbw;
                            }
                        } else if ep == 0x01 && self.phase == BotPhase::ResetRecovery {
                            self.phase = BotPhase::Cbw;
                        }
                    }
                    (HostStatus::Ack, 8)
                }
                9 => { // SET_CONFIGURATION
                    self.configured = (wvalue & 0xff) != 0;
                    self.config_value = (wvalue & 0xff) as u8;
                    if self.configured { self.reset_bot(); }
                    (HostStatus::Ack, 8)
                }
                11 => (HostStatus::Ack, 8), // SET_INTERFACE alt 0
                10 => self.serve_in(&[0], wlength), // GET_INTERFACE
                _ => self.stall_setup(),
            };
        }
        // Class requests to the MSC interface (BOT §3).
        if kind == 1 && recipient == 1 {
            return match req {
                GET_MAX_LUN => self.serve_in(&[0], wlength),
                BULK_ONLY_RESET => { self.reset_bot(); (HostStatus::Ack, 8) }
                _ => self.stall_setup(),
            };
        }
        self.stall_setup()
    }

    fn end_control(&mut self) {
        if let Some(a) = self.pending_addr.take() { self.addr_now = a; }
    }

    fn on_ctrl_in(&mut self, data: &mut [u8]) -> (HostStatus, usize) {
        if self.ctrl_stall { return (HostStatus::Stall, 0); }
        let rem = self.ctrl_in.len().saturating_sub(self.ctrl_in_pos);
        if rem == 0 {
            // Status stage of a control write: a latched SET_ADDRESS takes effect here.
            self.end_control();
            return (HostStatus::Ack, 0);
        }
        let n = rem.min(data.len());
        data[..n].copy_from_slice(&self.ctrl_in[self.ctrl_in_pos..self.ctrl_in_pos + n]);
        self.ctrl_in_pos += n;
        (HostStatus::Ack, n)
    }

    fn on_ctrl_out(&mut self, data: &[u8]) -> (HostStatus, usize) {
        if self.ctrl_stall { return (HostStatus::Stall, 0); }
        // MSC uses no control-OUT data stage; a zero-length OUT is the status stage of a
        // control read (and ends SET_ADDRESS latching).
        self.end_control();
        (HostStatus::Ack, data.len())
    }

    // ---- BOT / SCSI --------------------------------------------------------------

    /// Build the 13-byte CSW into `in_buf` and switch to the CSW phase.
    fn load_csw(&mut self, status: u8, residue: u32) {
        let mut csw = [0u8; 13];
        csw[0..4].copy_from_slice(&CSW_SIGNATURE.to_le_bytes());
        csw[4..8].copy_from_slice(&self.cbw_tag.to_le_bytes());
        csw[8..12].copy_from_slice(&residue.to_le_bytes());
        csw[12] = status;
        self.in_buf = csw.to_vec();
        self.in_pos = 0;
        self.phase = BotPhase::Csw;
    }

    fn check_condition(&mut self, key: u8, asc: u8, ascq: u8) {
        self.sense = Self::no_sense();
        self.sense[2] = key & 0x0f;
        self.sense[12] = asc;
        self.sense[13] = ascq;
        self.check_conditions += 1;
    }

    /// Stage a successful IN data stage; the CSW follows with `residue` once it drains.
    fn stage_in_data(&mut self, mut payload: Vec<u8>) {
        let allowed = self.cbw_data_len as usize;
        if payload.len() > allowed { payload.truncate(allowed); }
        let residue = self.cbw_data_len.saturating_sub(payload.len() as u32);
        self.data_csw = (0, residue);
        self.in_buf = payload;
        self.in_pos = 0;
        self.phase = BotPhase::DataIn;
    }

    /// Fail an IN data stage: STALL the pipe, holding the failed CSW for CLEAR_FEATURE.
    fn fail_in_data(&mut self, key: u8, asc: u8, ascq: u8) {
        self.check_condition(key, asc, ascq);
        self.stall_csw = Some((1, self.cbw_data_len));
        self.phase = BotPhase::StallIn;
    }

    /// Complete a no-data command with a pass CSW.
    fn pass(&mut self) { self.load_csw(0, 0); }
    /// Complete a no-data or already-consumed OUT command with a failed CSW.
    fn fail_now(&mut self, key: u8, asc: u8, ascq: u8, residue: u32) {
        self.check_condition(key, asc, ascq);
        self.load_csw(1, residue);
    }

    /// Execute the CBW's SCSI command. WRITE(10) only validates here; its payload is the
    /// following bulk-OUT data stage and `finish_data_out` completes it.
    fn handle_cbw(&mut self, cbw: &[u8; 31]) {
        let sig = u32::from_le_bytes(cbw[0..4].try_into().unwrap());
        if sig != CBW_SIGNATURE {
            // BOT §6.6.1: a non-valid CBW stalls both bulk pipes until reset recovery.
            self.phase = BotPhase::ResetRecovery;
            self.cbw.clear();
            return;
        }
        self.cbw_tag = u32::from_le_bytes(cbw[4..8].try_into().unwrap());
        self.cbw_data_len = u32::from_le_bytes(cbw[8..12].try_into().unwrap());
        self.cbw_flags = cbw[12];
        self.cbw_cdb = [0; 16];
        self.cbw_cdb.copy_from_slice(&cbw[15..31]);
        let cdb = self.cbw_cdb;
        let op = cdb[0];
        self.commands += 1;
        match op {
            op::INQUIRY => {
                let alloc = cdb[4] as usize;
                if cdb[1] & 0x01 != 0 { // EVPD pages beyond the standard inquiry are not modelled
                    self.fail_in_data(sense::ILLEGAL_REQUEST, sense::INVALID_OPCODE, 0);
                    return;
                }
                let mut d = [0x20u8; 36]; // identification fields are space-padded
                d[0] = 0x00; // peripheral qualifier 0 / type 0 (SBC direct-access)
                d[1] = 0x80; // removable (RMB)
                d[2] = 0x06; // SPC-4
                d[3] = 0x02; // response data format 2
                d[4] = 31;   // additional length
                d[7] = 0x02; // CmdQue
                d[8..16].copy_from_slice(b"OpenHW  ");
                d[16..32].copy_from_slice(b"USB MSC Disk    "); // exactly 16 bytes
                d[32..36].copy_from_slice(b"1.00");
                let n = alloc.min(d.len()).min(self.cbw_data_len as usize);
                self.stage_in_data(d[..n].to_vec());
            }
            op::REQUEST_SENSE => {
                let alloc = cdb[4] as usize;
                let n = alloc.min(18).min(self.cbw_data_len as usize);
                self.stage_in_data(self.sense[..n].to_vec());
            }
            op::TEST_UNIT_READY | op::PREVENT_ALLOW | op::START_STOP_UNIT => self.pass(),
            op::SYNCHRONIZE_CACHE10 => match self.disk.flush() {
                Ok(()) => self.pass(),
                Err(e) => { self.last_disk_error = Some(e); self.fail_now(sense::ILLEGAL_REQUEST, 0, 0, 0); }
            },
            op::READ_CAPACITY10 => {
                let mut d = [0u8; 8];
                let last = self.disk.blocks().saturating_sub(1) as u32;
                d[0..4].copy_from_slice(&last.to_be_bytes());
                d[4..8].copy_from_slice(&BLOCK_SIZE.to_be_bytes());
                self.stage_in_data(d.to_vec());
            }
            op::MODE_SENSE6 => {
                let alloc = cdb[4] as usize;
                // Four-byte mode parameter header, no block descriptor, no mode pages;
                // byte 2 bit 7 is the write-protect bit the host-side reader checks.
                let d = [3u8, 0, if self.disk.writable() { 0 } else { 0x80 }, 0];
                let n = alloc.min(4).min(self.cbw_data_len as usize);
                self.stage_in_data(d[..n].to_vec());
            }
            op::READ10 => {
                let lba = be32(&cdb[2..6]) as u64;
                let count = be16(&cdb[7..9]) as u64;
                if let Err(e) = check_range(self.disk.blocks(), lba, count) {
                    self.last_disk_error = Some(e);
                    self.fail_in_data(sense::ILLEGAL_REQUEST, sense::LBA_OUT_OF_RANGE, 0);
                    return;
                }
                let mut buf = vec![0u8; count as usize * BLOCK_SIZE as usize];
                if let Err(e) = self.disk.read_blocks(lba, &mut buf) {
                    self.last_disk_error = Some(e);
                    self.fail_in_data(sense::ILLEGAL_REQUEST, sense::LBA_OUT_OF_RANGE, 0);
                    return;
                }
                self.read_bytes += buf.len() as u64;
                self.stage_in_data(buf);
            }
            op::VERIFY10 => {
                let lba = be32(&cdb[2..6]) as u64;
                let count = be16(&cdb[7..9]) as u64;
                if let Err(e) = check_range(self.disk.blocks(), lba, count) {
                    self.last_disk_error = Some(e);
                    self.fail_now(sense::ILLEGAL_REQUEST, sense::LBA_OUT_OF_RANGE, 0, 0);
                    return;
                }
                self.pass();
            }
            op::WRITE10 => {
                // The payload follows as bulk OUT; finish_data_out validates the range and
                // write protection once it is all in.
                self.out_buf.clear();
                self.phase = BotPhase::DataOut;
            }
            _ => {
                // Unsupported opcode. A data stage the CBW promised is not generated:
                // the class drivers' known opcode set never reaches this arm with data.
                self.fail_now(sense::ILLEGAL_REQUEST, sense::INVALID_OPCODE, 0, self.cbw_data_len);
            }
        }
    }

    /// A bulk OUT packet on EP1: the CBW in `Cbw`, write payload in `DataOut`.
    fn on_bulk_out(&mut self, ep: u8, data: &[u8]) -> (HostStatus, usize) {
        if ep != 1 || !self.configured { return (HostStatus::Stall, 0); }
        match self.phase {
            BotPhase::ResetRecovery | BotPhase::StallIn => (HostStatus::Stall, 0),
            BotPhase::Cbw => {
                if data.is_empty() { return (HostStatus::Ack, 0); }
                // The CBW is exactly 31 bytes; a longer accumulation means the host and
                // device disagree, so enter reset recovery rather than slice blindly.
                if self.cbw.len() + data.len() > 31 {
                    self.phase = BotPhase::ResetRecovery;
                    return (HostStatus::Stall, 0);
                }
                self.cbw.extend_from_slice(data);
                if self.cbw.len() == 31 {
                    let mut cbw = [0u8; 31];
                    cbw.copy_from_slice(&self.cbw);
                    self.cbw.clear();
                    self.handle_cbw(&cbw);
                }
                (HostStatus::Ack, data.len())
            }
            BotPhase::DataOut => {
                self.out_buf.extend_from_slice(data);
                // The CBW's transfer length bounds the stage; a host sends exactly that.
                if self.out_buf.len() >= self.cbw_data_len as usize {
                    let payload = std::mem::take(&mut self.out_buf);
                    self.finish_data_out(payload);
                }
                (HostStatus::Ack, data.len())
            }
            // An OUT packet while the device owns the IN data/CSW phases is a phase error.
            BotPhase::DataIn | BotPhase::Csw => (HostStatus::Stall, 0),
        }
    }

    /// The WRITE(10) payload is complete: write it (or reject it) and load the CSW.
    fn finish_data_out(&mut self, payload: Vec<u8>) {
        let cdb = self.cbw_cdb;
        let residue = self.cbw_data_len.saturating_sub(payload.len() as u32);
        if cdb[0] != op::WRITE10 {
            self.fail_now(sense::ILLEGAL_REQUEST, sense::INVALID_OPCODE, 0, residue);
            return;
        }
        let lba = be32(&cdb[2..6]) as u64;
        let count = be16(&cdb[7..9]) as u64;
        if !self.disk.writable() {
            self.fail_now(sense::DATA_PROTECT, sense::WRITE_PROTECTED, 0, residue);
            return;
        }
        let want = count as usize * BLOCK_SIZE as usize;
        let range = check_range(self.disk.blocks(), lba, count);
        if payload.len() < want || range.is_err() {
            if let Err(e) = range { self.last_disk_error = Some(e); }
            self.fail_now(sense::ILLEGAL_REQUEST, sense::LBA_OUT_OF_RANGE, 0, residue);
            return;
        }
        if let Err(e) = self.disk.write_blocks(lba, &payload[..want]) {
            self.last_disk_error = Some(e);
            self.fail_now(sense::ILLEGAL_REQUEST, sense::LBA_OUT_OF_RANGE, 0, residue);
            return;
        }
        self.written_bytes += want as u64;
        self.load_csw(0, residue);
    }

    /// A bulk IN packet on EP1: data-stage bytes, then the CSW.
    fn on_bulk_in(&mut self, ep: u8, data: &mut [u8]) -> (HostStatus, usize) {
        if ep != 1 || !self.configured { return (HostStatus::Stall, 0); }
        match self.phase {
            BotPhase::ResetRecovery | BotPhase::StallIn => (HostStatus::Stall, 0),
            BotPhase::DataIn | BotPhase::Csw => {
                if self.in_pos >= self.in_buf.len() { return (HostStatus::Nak, 0); }
                let n = (self.in_buf.len() - self.in_pos).min(data.len());
                data[..n].copy_from_slice(&self.in_buf[self.in_pos..self.in_pos + n]);
                self.in_pos += n;
                if self.in_pos >= self.in_buf.len() {
                    match self.phase {
                        BotPhase::DataIn => {
                            let (status, residue) = self.data_csw;
                            self.load_csw(status, residue);
                        }
                        BotPhase::Csw => {
                            self.phase = BotPhase::Cbw;
                            self.in_buf.clear(); self.in_pos = 0;
                        }
                        _ => {}
                    }
                }
                (HostStatus::Ack, n)
            }
            BotPhase::Cbw | BotPhase::DataOut => (HostStatus::Nak, 0),
        }
    }
}

impl<D: DiskImage> UsbHostPeer for MscPeer<D> {
    fn token(&mut self, pid: Pid, addr: u8, ep: u8, data: &mut [u8]) -> (HostStatus, usize) {
        // PING/split tokens are link-layer and answered before the address check, as the
        // CDC gadget answers them.
        match pid {
            Pid::Ping | Pid::SplitStart { .. } | Pid::SplitComplete { .. } => return (HostStatus::Ack, 0),
            _ => {}
        }
        if addr & 0x7f != self.addr_now { return (HostStatus::None, 0); }
        match pid {
            Pid::Setup if ep == 0 => self.on_setup(data),
            Pid::In(_) if ep == 0 => self.on_ctrl_in(data),
            Pid::Out(_) if ep == 0 => self.on_ctrl_out(data),
            Pid::Out(_) => self.on_bulk_out(ep, data),
            Pid::In(_) => self.on_bulk_in(ep, data),
            _ => (HostStatus::Stall, 0),
        }
    }
}
