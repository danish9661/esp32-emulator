//! The emulator as a WebAssembly module. A C ABI, hand-driven from `web/wasm/worker.js` — no
//! bindgen, no dependencies. The machine produces exactly the messages the WebSocket UI speaks
//! (`docs/web-ui.md`); here they are queued in a `WebServer::queued()` sink and handed to JS.
//!
//! Lifecycle: `esp32sim_new` → `esp32sim_load` (ROM, bootloader, partition table, app, ELF
//! symbols, script) → optional `esp32sim_wifi` → `esp32sim_boot` → repeated `esp32sim_run(cycles,
//! unix_ms)` with `esp32sim_out_*` draining the outbox after each slice and `esp32sim_in_*`
//! feeding the page's inputs.
use esp_soc::web::{json_escape, WebServer};
use esp_soc::{Machine, Soc, SocBus};

mod host_bridge;
pub use host_bridge::*;
mod machine;
#[cfg(any(test, feature = "psram-tests"))]
pub mod psram_tests;
mod network;
mod ethernet;
mod espnow;
mod radio154;
mod can;
mod nat;
mod ble;
mod usb;
pub use usb::*;
pub use ble::*;
pub use espnow::*;
pub use ethernet::*;
pub use radio154::*;
pub use can::*;
pub use nat::*;
mod s3;
#[cfg(target_arch = "wasm32")]
mod browser_jit;
use machine::MachineKind;
pub use network::*;
pub use s3::*;
#[cfg(target_arch = "wasm32")]
pub use browser_jit::*;
#[cfg(target_arch = "wasm32")]
use browser_jit::BrowserJit;

#[cfg(target_arch = "wasm32")]
#[link(wasm_import_module = "env")]
extern "C" { fn host_log(ptr: *const u8, len: usize); }
#[cfg(not(target_arch = "wasm32"))]
unsafe fn host_log(ptr: *const u8, len: usize) {
    // SAFETY: The caller provides a readable string pointer for exactly `len` bytes.
    let message = unsafe { std::slice::from_raw_parts(ptr, len) };
    eprintln!("{}", String::from_utf8_lossy(message));
}

fn log(s: &str) {
    // SAFETY: `s` is readable for its length and the host does not retain the pointer.
    unsafe { host_log(s.as_ptr(), s.len()); }
}

pub struct Emu {
    m: MachineKind,
    /// Optional host-controlled devices, installed by `esp32sim_new_bridge` only.
    pub(crate) bridge: Option<host_bridge::Shared>,
    /// the last drained outbox: (1 text | 2 binary, payload), addressed by index from JS
    out: Vec<(u8, Vec<u8>)>,
    ethernet_out: Vec<Vec<u8>>,
    /// EAP packets from the station last taken by `esp32sim_wifi_radius_take` (enterprise APs)
    radius_out: Vec<Vec<u8>>,
    espnow_out: Vec<Vec<u8>>,
    /// 802.15.4 PSDUs the C6 guest started sending (with the channel each started on),
    /// last taken by `esp32sim_radio154_take`.
    radio154_out: Vec<(u8, Vec<u8>)>,
    /// TWAI frames the guest's controllers started sending (with the controller index),
    /// last taken by `esp32sim_can_take`.
    can_out: Vec<(u32, esp_periph::CanFrame)>,
    ble_out: String,
    /// H4 packets the guest sent while BLE HCI forwarding was on, last taken by
    /// `esp32sim_ble_hci_take`. Each is kept as a separate index for the ptr/len pair.
    hci_tx: Vec<Vec<u8>>,
    /// Forwarding mode requested before `esp32sim_ble_virtual` (ELF installs the hooks):
    /// 0 off, 1 external-only, 2 Bluedroid compatibility (built-in command answers).
    ble_forward: u32,
    /// the host side of the station's NAT queue (`esp32sim_nat_relay`), and the records last taken
    nat: Option<esp_soc::nat::QueueHandle>,
    nat_out: Vec<u8>,
    /// records of a relay `esp32sim_nat_relay` replaced, not taken yet: the next take hands them over first
    nat_left: Vec<u8>,
    /// the station's frames go to the page (`esp32sim_netmon`)
    netmon: bool,
    /// the USB host completion last taken by `esp32sim_usb_take` (see `usb.rs`)
    usb_taken: Option<usb::UsbTaken>,
    booted: bool,
    /// a mask ROM ELF was loaded: a ROM boot without one would run from empty memory and print nothing
    rom_loaded: bool,
    #[cfg(target_arch = "wasm32")]
    jit: BrowserJit,
}

/// Match the browser form's 32 MiB per-memory limit before any allocation.
fn mib_bytes(mib: u32) -> Option<usize> {
    mib.checked_mul(1 << 20).filter(|&bytes| bytes <= 32 << 20).map(|bytes| bytes as usize)
}

/// Borrow an ABI buffer.
///
/// # Safety
/// For nonzero `len`, `ptr` must be non-null and readable for `len` bytes. The memory must remain
/// unchanged and valid for the returned lifetime. A null pointer is accepted only when `len` is 0.
unsafe fn bytes<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    if len == 0 { &[] } else {
        // SAFETY: The caller supplies the validity, immutability, and lifetime guarantees above.
        unsafe { std::slice::from_raw_parts(ptr, len) }
    }
}

/// Borrow a UTF-8 ABI buffer, treating invalid UTF-8 as an empty string.
///
/// # Safety
/// The pointer and length must satisfy `bytes`'s contract.
unsafe fn text<'a>(ptr: *const u8, len: usize) -> &'a str {
    // SAFETY: The caller satisfies `bytes`'s pointer and lifetime contract.
    std::str::from_utf8(unsafe { bytes(ptr, len) }).unwrap_or("")
}

/// Buffers the page fills before handing them to `esp32sim_load` / `esp32sim_in_*`.
#[no_mangle] pub extern "C" fn esp32sim_alloc(len: usize) -> *mut u8 { let mut v = vec![0u8; len.max(1)]; let p = v.as_mut_ptr(); std::mem::forget(v); p }
/// Release a buffer returned by `esp32sim_alloc`.
///
/// # Safety
/// `ptr` must be the live pointer returned by `esp32sim_alloc(len)`. It must not be used again.
#[no_mangle] pub unsafe extern "C" fn esp32sim_free(ptr: *mut u8, len: usize) {
    // SAFETY: The caller returns the allocation with the same length and unique ownership.
    drop(unsafe { Vec::from_raw_parts(ptr, len.max(1), len.max(1)) });
}

/// `board` is a CLI board name (atech14, waveshare-cam, waveshare-lcd4b,
/// waveshare-amoled18-v2, none) for the ESP32-S3, `esp32` (the bare esp32dev module) or a classic
/// board such as `ttgo-tdisplay` for the classic ESP32, `esp32c6`, `waveshare-c6-lcd147` or
/// `xiao-esp32c6` for the C6, `esp32c61` for the C61, `esp32h2` for the H2, `esp32h21` for the H21, `esp32c3` for the C3, or `esp32p4` (rev < 3) or `esp32p4-rev3` for the
/// P4, with `+c6` for its C6 co-processor, which are console-only and take no board, or
/// `waveshare-p4-lcd35` for that P4 rev >= 3 board (its panel, touch and codec), or `esp32s31`
/// (a bare module), `mosaico` (the ESP-Mosaico: its flash, PSRAM and eFuse as the CLI's
/// `--board mosaico` sets them, its panel, touch, keys, motor and sensors) or `coreboard1`
/// (ESP32-S31-Function-CoreBoard-1: the CLI's `--board coreboard1` preset, 16 MiB NOR and
/// 16 MiB MR2-mode-density-5 PSRAM) for the ESP32-S31.
/// Null on failure.
/// Flash and PSRAM are each limited to 32 MiB, matching the browser configuration form.
/// Classic ESP32 enables PSRAM only at 4 MiB; other sizes within the cap start without
/// PSRAM (0 is the default), preserving existing callers' configurations.
///
/// # Safety
/// For nonzero `board_len`, `board` must be non-null and readable for `board_len` bytes throughout
/// this call. A null pointer is accepted only when `board_len` is 0.
/// On WASM, destroy the previous emulator before creating another: timing emitter
/// configuration is module-wide, not isolated between simultaneously live emulators.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_new(board: *const u8, board_len: usize, flash_mb: u32, psram_mb: u32) -> *mut Emu {
    // SAFETY: forwards the caller's buffers unchanged to `new_impl`.
    unsafe { new_impl(board, board_len, flash_mb, psram_mb, false) }
}

/// Same as `esp32sim_new`, but installs the optional host device bridge on an
/// S3, C3, C6, C5, C61, H2, H21, H4, S31, P4 or classic ESP32 machine (see `host_bridge.rs`).
///
/// # Safety
/// The caller must supply a readable board-name buffer for `board_len` bytes
/// and must not use the returned pointer after `esp32sim_delete`.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_new_bridge(board: *const u8, board_len: usize, flash_mb: u32, psram_mb: u32) -> *mut Emu {
    // SAFETY: forwards the caller's buffers unchanged to `new_impl`.
    unsafe { new_impl(board, board_len, flash_mb, psram_mb, true) }
}

impl Emu {
    /// An emulator around the caller's own board (`esp32`, `esp32s3` or `esp32c6`), matching
    /// `esp32sim_new` with `board` in place of the bare board (upstream #517).
    pub fn new_with_board(chip: &str, board: esp_soc::Board, flash_mb: u32, psram_mb: u32) -> Option<Emu> {
        let selector = match chip {
            "esp32" => "esp32",
            "esp32s3" => "none",
            "esp32c6" => "esp32c6",
            _ => { log(&format!("[emu] chip '{}' takes no caller board: esp32, esp32s3 or esp32c6", chip)); return None }
        };
        new_emu(selector, Some(board), flash_mb, psram_mb, false)
    }
}

unsafe fn new_impl(board: *const u8, board_len: usize, flash_mb: u32, psram_mb: u32, bridge: bool) -> *mut Emu {
    // SAFETY: The caller provides a readable board-name buffer for this call.
    let board = unsafe { text(board, board_len) };
    new_emu(board, None, flash_mb, psram_mb, bridge).map_or(std::ptr::null_mut(), |e| Box::into_raw(Box::new(e)))
}

fn new_emu(board: &str, mut custom: Option<esp_soc::Board>, flash_mb: u32, psram_mb: u32, bridge: bool) -> Option<Emu> {
    std::panic::set_hook(Box::new(|info| log(&format!("[emu] panic: {}", info))));
    let board = board.to_string();
    let bridge_state = bridge.then(host_bridge::new_state);
    if bridge {
        let s3 = ["atech14", "atech", "stopwatch", "m5stack-stopwatch", "waveshare-cam", "waveshare",
                  "waveshare-lcd4b", "lcd4b", "waveshare-amoled18-v2", "amoled18-v2", "none", "bare"];
        let c6 = ["esp32c6", "c6", "none", "bare", "waveshare-c6-lcd147", "c6-lcd147", "lcd147",
                  "xiao-esp32c6", "xiao-c6", "xiao"];
        let c5 = ["esp32c5", "c5", "waveshare-c5-lcd147", "c5-lcd147", "xiao-esp32c5", "xiao-c5"];
        let c61 = ["esp32c61", "c61", "waveshare-c61-lcd147", "c61-lcd147", "xiao-esp32c61", "xiao-c61"];
        let h2 = ["esp32h2", "h2", "waveshare-h2-lcd147", "h2-lcd147", "xiao-esp32h2", "xiao-h2"];
        let h21 = ["esp32h21", "h21", "waveshare-h21-lcd147", "h21-lcd147", "xiao-esp32h21", "xiao-h21"];
        let h4 = ["esp32h4", "h4", "waveshare-h4-lcd147", "h4-lcd147", "xiao-esp32h4", "xiao-h4"];
        let s31b = ["esp32s31", "s31", "mosaico", "coreboard1"];
        // P4 names the plain factory below constructs: bare rev < 3 (`esp32p4`/`p4`) and
        // rev >= 3 (`esp32p4-rev3`/`p4-rev3`), the waveshare-p4-lcd35 board and its
        // `p4-lcd35`/`lcd35` aliases (esp32p4::board::make_board), each also with `+c6`
        // for the co-processor (the MachineKind::P4/P4Rev3/P4C6/P4Rev3C6 arms).
        let p4b = ["esp32p4", "p4", "esp32p4-rev3", "p4-rev3",
                   "esp32p4+c6", "p4+c6", "esp32p4-rev3+c6", "p4-rev3+c6",
                   "waveshare-p4-lcd35", "p4-lcd35", "lcd35",
                   "waveshare-p4-lcd35+c6", "p4-lcd35+c6", "lcd35+c6"];
        let classic = ["esp32", "esp32dev", "ttgo-tdisplay", "tdisplay", "ai-thinker-cam", "esp32cam",
                       "cyd", "esp32-2432s028", "ulanzi-tc001", "tc001"];
        if board != "esp32c3" && board != "c3" && !s3.contains(&board.as_str()) && !c6.contains(&board.as_str()) && !c5.contains(&board.as_str()) && !c61.contains(&board.as_str()) && !h2.contains(&board.as_str()) && !h21.contains(&board.as_str()) && !h4.contains(&board.as_str()) && !s31b.contains(&board.as_str())
            && !p4b.contains(&board.as_str()) && !classic.contains(&board.as_str()) {
            log("[emu] the host bridge supports only S3, C3, C6, C5, C61, H2, H21, H4, S31, P4 and classic ESP32 boards");
            return None;
        }
    }
    let Some(flash_bytes) = mib_bytes(flash_mb.max(1)) else { log("[emu] flash size exceeds the supported memory range"); return None };
    let Some(psram_bytes) = mib_bytes(psram_mb) else { log("[emu] PSRAM size exceeds the supported memory range"); return None };
    let c6_board = if matches!(board.as_str(), "esp32c6" | "c6") {
        esp32c6::board::make_board("none")
    } else if matches!(board.as_str(), "none" | "bare") {
        None // Unqualified bare boards select the default S3.
    } else {
        esp32c6::board::make_board(&board)
    };
    let c5_board = if matches!(board.as_str(), "esp32c5" | "c5") {
        esp32c5::board::make_board("none")
    } else if matches!(board.as_str(), "waveshare-c5-lcd147" | "c5-lcd147" | "xiao-esp32c5" | "xiao-c5") {
        esp32c5::board::make_board(&board)
    } else { None };
    let c61_board = if matches!(board.as_str(), "esp32c61" | "c61") {
        esp32c61::board::make_board("none")
    } else if matches!(board.as_str(), "waveshare-c61-lcd147" | "c61-lcd147" | "xiao-esp32c61" | "xiao-c61") {
        esp32c61::board::make_board(&board)
    } else { None };
    let h2_board = if matches!(board.as_str(), "esp32h2" | "h2") {
        esp32h2::board::make_board("none")
    } else if matches!(board.as_str(), "waveshare-h2-lcd147" | "h2-lcd147" | "xiao-esp32h2" | "xiao-h2") {
        esp32h2::board::make_board(&board)
    } else { None };
    let h21_board = if matches!(board.as_str(), "esp32h21" | "h21") {
        esp32h21::board::make_board("none")
    } else if matches!(board.as_str(), "waveshare-h21-lcd147" | "h21-lcd147" | "xiao-esp32h21" | "xiao-h21") {
        esp32h21::board::make_board(&board)
    } else { None };
    let h4_board = if matches!(board.as_str(), "esp32h4" | "h4") {
        esp32h4::board::make_board("none")
    } else if matches!(board.as_str(), "waveshare-h4-lcd147" | "h4-lcd147" | "xiao-esp32h4" | "xiao-h4") {
        esp32h4::board::make_board(&board)
    } else { None };
    // The classic ESP32: `esp32` is the bare module (esp32dev); its boards are named like the CLI's
    // `--board` (ttgo-tdisplay). `none`/`bare` stay the S3's, so the classic factory is not asked.
    // `esp32p4` is rev < 3, `esp32p4-rev3` rev >= 3; `+c6` adds the ESP32-C6 co-processor on SDIO
    // (`esp32p4::coproc`), whose images load with `COPROC_KIND` / `COPROC_FLASH`.
    let (p4_name, coproc) = board.strip_suffix("+c6").map_or((board.as_str(), false), |b| (b, true));
    let p4_board = esp32p4::board::make_board(p4_name).filter(|_| !matches!(p4_name, "none" | "bare"));
    let p4_rev3 = p4_board.is_some() || matches!(p4_name, "esp32p4-rev3" | "p4-rev3");   // the board has a v3.2 chip
    let p4 = p4_rev3 || matches!(p4_name, "esp32p4" | "p4");
    // The ESP32-S31: `esp32s31` is the bare module, `mosaico` the ESP-Mosaico and
    // `coreboard1` the Function-CoreBoard-1 (the CLI's names; the latter has no
    // peripheral board model, like the bare module, only its BoardInputs preset).
    let s31_board = esp32s31::board::make_board(&board).filter(|_| !matches!(board.as_str(), "none" | "bare"));
    let s31 = s31_board.is_some() || matches!(board.as_str(), "esp32s31" | "s31" | "coreboard1");
    let classic_board = if board == "esp32" {
        esp32::board::make_board("esp32dev")
    } else if p4 || s31 || c6_board.is_some() || c5_board.is_some() || c61_board.is_some() || h2_board.is_some() || h21_board.is_some() || h4_board.is_some() || matches!(board.as_str(), "none" | "bare") {
        None
    } else {
        esp32::board::make_board(&board)
    };
    let m = if let Some(b) = classic_board {
        let mut m = esp32::machine([0x24, 0x6f, 0x28, 0, 0x11, 0x22], flash_bytes);
        let b = custom.take().unwrap_or(b);
        let b = if let Some(state) = &bridge_state { host_bridge::board(b, state) } else { b };
        m.bus.board = b;
        m.bus.attach_board_devices();
        m.bus.set_flash_size(flash_bytes);
        let classic_psram_bytes = if matches!(psram_mb, 0 | 4) {
            psram_bytes
        } else {
            log("[emu] classic ESP32 PSRAM is 0 or 4 MiB; starting without PSRAM");
            0
        };
        if let Err(reason) = m.bus.set_psram_size(classic_psram_bytes) {
            log(&format!("[emu] {}", reason));
            return None;
        }
        m.console.mask = 2;
        prepare(&mut m);
        MachineKind::Esp32(Box::new(m))
    } else if board == "esp32c3" || board == "c3" {
        let mut m = esp32c3::machine([0x3c, 0x84, 0x27, 0xb6, 0xa7, 0x1c], flash_bytes);
        m.bus.set_flash_size(flash_bytes);
        m.console.mask = 2;                                  // the ROM mirrors its console to UART0 and USB-Serial/JTAG
        if let Some(state) = &bridge_state {
            m.bus.board = host_bridge::board(Box::new(esp_soc::NoBoard), state);
            m.bus.attach_board_devices();                    // attach the host I2C devices on C3 too
        }
        prepare(&mut m);
        MachineKind::C3(Box::new(m))
    } else if p4 {
        fn p4_machine<R: esp32p4::Revision>(flash_bytes: usize, psram_bytes: usize, board: Option<esp_soc::Board>, bridge_state: &Option<host_bridge::Shared>) -> Machine<esp32p4::Esp32p4<R>> {
            let mut m = esp32p4::machine_rev::<R>([0x30, 0xed, 0xa0, 0x00, 0x11, 0x22], flash_bytes);
            // As the S31/C6 arms: a real board is wrapped, a bare machine gets a
            // wrapped NoBoard, and either way the board's devices attach. With
            // neither board nor bridge the bus's default NoBoard stays untouched.
            if board.is_some() || bridge_state.is_some() {
                let b = board.unwrap_or_else(|| Box::new(esp_soc::NoBoard));
                let b = if let Some(state) = bridge_state { host_bridge::board(b, state) } else { b };
                m.bus.board = b;
                m.bus.attach_board_devices();
            }
            m.bus.set_flash_size(flash_bytes);
            let _ = m.bus.set_psram_size(psram_bytes);
            m.console.mask = 2;
            prepare(&mut m);
            m
        }
        match (p4_rev3, coproc) {
            (false, false) => MachineKind::P4(Box::new(p4_machine::<esp32p4::RevLt3>(flash_bytes, psram_bytes, p4_board, &bridge_state))),
            (true, false) => MachineKind::P4Rev3(Box::new(p4_machine::<esp32p4::RevGe3>(flash_bytes, psram_bytes, p4_board, &bridge_state))),
            (false, true) => MachineKind::P4C6(Box::new(esp32p4::coproc::CoSim::new(p4_machine(flash_bytes, psram_bytes, p4_board, &bridge_state), coproc_c6(), coproc_config()))),
            (true, true) => MachineKind::P4Rev3C6(Box::new(esp32p4::coproc::CoSim::new(p4_machine(flash_bytes, psram_bytes, p4_board, &bridge_state), coproc_c6(), coproc_config()))),
        }
    } else if s31 {
        // As the CLI's setup_s31: the board's NOR identity, PSRAM and eFuse (the Mosaico's, the
        // Function-CoreBoard-1's, or a devkit W25Q of the flash size on a bare module),
        // SPI_FAST_FLASH_BOOT. The PSRAM is the board's: 16 MiB in package on both named
        // boards (the coreboard1's with its MR2 mode attached), none on a bare module.
        let mut m = esp32s31::machine([0x10, 0x20, 0x30, 0x40, 0x50, 0x60], flash_bytes);
        m.bus.set_flash_size(flash_bytes);
        let inputs = if board == "coreboard1" { Some(esp32s31::soc::BoardInputs::function_coreboard_1()) }
            else if s31_board.is_some() { Some(esp32s31::soc::BoardInputs::mosaico_gd25q128()) }
            else { esp32s31::soc::BoardInputs::devkit_sized(flash_bytes) };
        let Some(inputs) = inputs else { log(&format!("[emu] S31 flash of {} bytes: 1, 2, 4, 8 or 16 MiB", flash_bytes)); return None; };
        if let Err(reason) = m.bus.set_board_inputs(inputs) { log(&format!("[emu] {}", reason)); return None; }
        let b = s31_board.unwrap_or_else(|| Box::new(esp_soc::NoBoard));
        let b = if let Some(state) = &bridge_state { host_bridge::board(b, state) } else { b };
        m.bus.board = b;
        m.bus.attach_board_devices();
        m.bus.set_strap(0x10);
        m.console.mask = 2;
        prepare(&mut m);
        MachineKind::S31(Box::new(m))
    } else if let Some(b) = c6_board {
        let mut m = esp32c6::machine([0xdc, 0x1e, 0xd5, 0x6e, 0x8c, 0xdc], flash_bytes);
        let b = custom.take().unwrap_or(b);
        let b = if let Some(state) = &bridge_state { host_bridge::board(b, state) } else { b };
        m.bus.board = b;
        m.bus.attach_board_devices();
        m.bus.set_flash_size(flash_bytes);
        m.console.mask = 2;
        prepare(&mut m);
        MachineKind::C6(Box::new(m))
    } else if let Some(b) = c61_board {
        let mut m = esp32c61::machine([0xdc, 0x1e, 0xd5, 0x6e, 0x8c, 0xdf], flash_bytes);
        let b = if let Some(state) = &bridge_state { host_bridge::board(b, state) } else { b };
        m.bus.board = b;
        m.bus.attach_board_devices();
        m.bus.set_flash_size(flash_bytes);
        let _ = m.bus.set_psram_size(psram_bytes);
        m.console.mask = 2;
        prepare(&mut m);
        MachineKind::C61(Box::new(m))
    } else if let Some(b) = c5_board {
        let mut m = esp32c5::machine([0xdc, 0x1e, 0xd5, 0x6e, 0x8c, 0xdd], flash_bytes);
        let b = if let Some(state) = &bridge_state { host_bridge::board(b, state) } else { b };
        m.bus.board = b;
        m.bus.attach_board_devices();
        m.bus.set_flash_size(flash_bytes);
        let _ = m.bus.set_psram_size(psram_bytes);
        m.console.mask = 2;
        prepare(&mut m);
        MachineKind::C5(Box::new(m))
    } else if let Some(b) = h2_board {
        let mut m = esp32h2::machine([0xdc, 0x1e, 0xd5, 0x6e, 0x8c, 0xde], flash_bytes);
        let b = if let Some(state) = &bridge_state { host_bridge::board(b, state) } else { b };
        m.bus.board = b;
        m.bus.attach_board_devices();
        m.bus.set_flash_size(flash_bytes);
        m.console.mask = 2;
        prepare(&mut m);
        MachineKind::H2(Box::new(m))
    } else if let Some(b) = h21_board {
        let mut m = esp32h21::machine([0xdc, 0x1e, 0xd5, 0x6e, 0x8c, 0xdf], flash_bytes);
        let b = if let Some(state) = &bridge_state { host_bridge::board(b, state) } else { b };
        m.bus.board = b;
        m.bus.attach_board_devices();
        m.bus.set_flash_size(flash_bytes);
        m.console.mask = 2;
        prepare(&mut m);
        MachineKind::H21(Box::new(m))
    } else if let Some(b) = h4_board {
        // Mirror the H2 arm: no PSRAM sizing call (SOC_SPIRAM_SUPPORTED is commented
        // out on the H4 — the trait default refuses, so a PSRAM request can never
        // silently fit phantom memory).
        let mut m = esp32h4::machine([0xdc, 0x1e, 0xd5, 0x6e, 0x8c, 0xdf], flash_bytes);
        let b = if let Some(state) = &bridge_state { host_bridge::board(b, state) } else { b };
        m.bus.board = b;
        m.bus.attach_board_devices();
        m.bus.set_flash_size(flash_bytes);
        m.console.mask = 2;
        prepare(&mut m);
        MachineKind::H4(Box::new(m))
    } else {
        let mut m = esp32s3::machine([0x44, 0x1b, 0xf6, 0x75, 0xdc, 0xe0]);
        let Some(b) = custom.take().or_else(|| esp32s3::board::make_board(&board)) else { log(&format!("[emu] unknown board '{}'", board)); return None };
        let b = if let Some(state) = &bridge_state { host_bridge::board(b, state) } else { b };
        m.bus.board = b;
        m.bus.attach_board_devices();
        m.bus.set_flash_size(flash_bytes);
        let _ = m.bus.set_psram_size(psram_bytes);
        m.bus.periph.lcd_cam.frame_cycles = esp32s3::periph::CPU_HZ / 10;
        prepare(&mut m);
        MachineKind::S3(Box::new(m))
    };
    // A worker reuses this WASM instance after deleting its previous emulator.
    // No generated code is shared: it was owned by the old CPUs and dropped with them.
    #[cfg(target_arch = "wasm32")]
    {
        use std::sync::atomic::Ordering::Relaxed;
        xtensa_lx7::jit::PRICED.store(false, Relaxed);
        xtensa_lx7::jit::CACHE_PROBES.store(false, Relaxed);
        xtensa_lx7::jit::FETCH_RING.store(false, Relaxed);
        xtensa_lx7::jit::CACHE_SET_MASK.store(63, Relaxed);
    }
    Some(Emu {
        m,
        bridge: bridge_state,
        out: Vec::new(), ethernet_out: Vec::new(), radius_out: Vec::new(), espnow_out: Vec::new(), radio154_out: Vec::new(), can_out: Vec::new(), ble_out: String::new(), hci_tx: Vec::new(), ble_forward: 0, nat: None, nat_out: Vec::new(), nat_left: Vec::new(), netmon: false,
        booted: false, rom_loaded: false, usb_taken: None,
        #[cfg(target_arch = "wasm32")]
        jit: BrowserJit::default(),
    })
}

/// The co-processor as the CLI's `--coproc` makes it: a bare 4 MB ESP32-C6 with an Espressif-OUI MAC
/// of its own; the page loads its images and boots it with the P4.
fn coproc_c6() -> esp32c6::Machine {
    let mut m = esp32c6::machine([0x40, 0x4c, 0xca, 0x00, 0x11, 0x22], 4 << 20);
    m.bus.set_flash_size(4 << 20);
    m.rt.enabled = false;                                    // std::time does not exist here
    m
}

/// The CLI's defaults: 10 µs slices, EN on GPIO 54, both chips rebooting, both on UART0.
fn coproc_config() -> esp32p4::coproc::Config { esp32p4::coproc::Config::default() }

/// The page is the one client: messages queue in a `WebServer` sink; the worker paces the run.
fn prepare<S: Soc>(m: &mut Machine<S>) {
    m.web = Some(WebServer::queued());
    m.rt.enabled = false;                                    // std::time does not exist here
    m.console.capture = true;
}

/// Destroy an emulator returned by `esp32sim_new`. A null pointer is ignored.
///
/// # Safety
/// A non-null `e` must be the live pointer returned by `esp32sim_new`. The caller must have
/// exclusive access, and the pointer must not be used again.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_delete(e: *mut Emu) {
    if !e.is_null() {
        // SAFETY: The caller returns the live allocation with unique ownership.
        drop(unsafe { Box::from_raw(e) });
    }
}

/// kind: 0 mask-ROM ELF, 1 bootloader (chip-specific offset), 2 partition table (0x8000), 3 app (0x10000),
/// 4 ELF for symbols, 5 whole flash image (0x0), 6 script text, 7 camera picture (BMP/PPM, or baseline JPEG
/// delivered verbatim by cameras that accept it),
/// 8 SD card image for the board's socket (chips with an SDMMC host: S3, P4,
/// classic ESP32, S31; held in memory, at least 512 KiB).
/// Returns 0, or 1 with the reason logged.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access. For nonzero `len`,
/// `ptr` must be non-null and readable for `len` bytes throughout this call.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_load(e: *mut Emu, kind: u32, ptr: *const u8, len: usize) -> u32 {
    // SAFETY: The caller provides exclusive access to a live emulator.
    let e = unsafe { &mut *e };
    // SAFETY: The caller provides a readable input buffer for this call.
    let data = unsafe { bytes(ptr, len) };
    match e.m.load(kind, data) { Ok(()) => { if kind == 0 { e.rom_loaded = true; } 0 } Err(msg) => { log(&format!("[emu] load kind {}: {}", kind, msg)); 1 } }
}

/// Write bytes into flash at an arbitrary offset (a data partition's contents).
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access. For nonzero `len`,
/// `ptr` must be non-null and readable for `len` bytes throughout this call.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_load_at(e: *mut Emu, offset: u32, ptr: *const u8, len: usize) -> u32 {
    // SAFETY: The caller provides exclusive access to a live emulator.
    let e = unsafe { &mut *e };
    // SAFETY: The caller provides a readable input buffer for this call.
    let data = unsafe { bytes(ptr, len) };
    match e.m.write_flash(offset as usize, data) { Ok(()) => 0, Err(msg) => { log(&format!("[emu] flash {:#x}: {}", offset, msg)); 1 } }
}

/// `--stub NAME[=value]`: return `value` immediately when execution reaches the function's entry.
/// NAME is a symbol (needs the ELF loaded) or a hex address. Returns 1 if it cannot be resolved.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access. For nonzero `len`,
/// `name` must be non-null and readable for `len` bytes throughout this call.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_stub(e: *mut Emu, name: *const u8, len: usize, value: u32) -> u32 {
    // SAFETY: The caller provides exclusive access to a live emulator.
    let e = unsafe { &mut *e };
    // SAFETY: The caller provides a readable symbol name for this call.
    e.m.stub(unsafe { text(name, len) }, value)
}

/// Parse a complete NAME[=value] stub using the same rules as the CLI.
/// # Safety
/// `e` must be live and exclusively borrowed; `spec` must be readable for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_stub_spec(e: *mut Emu, spec: *const u8, len: usize) -> u32 {
    let e = unsafe { &mut *e };
    let Ok(spec) = std::str::from_utf8(unsafe { bytes(spec, len) }) else { return 1; };
    match esp_soc::load::stub_spec(spec) {
        Ok((name, value)) => e.m.stub(name, value),
        Err(reason) => { log(&format!("[emu] stub: {reason}")); 1 }
    }
}

/// Attach an analysis: `profile-blocks`, `coverage`, `irq-latency` (no argument), `trace-fn`
/// (arg = symbol prefix as text). Returns 1 for an unknown name.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access. For each nonzero
/// length, its corresponding `name` or `arg` pointer must be non-null and readable throughout this
/// call.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_observer(e: *mut Emu, name: *const u8, len: usize, arg: *const u8, arg_len: usize) -> u32 {
    // SAFETY: The caller provides exclusive access to a live emulator.
    let e = unsafe { &mut *e };
    // SAFETY: The caller provides readable name and argument buffers for this call.
    e.m.observer(unsafe { text(name, len) }, unsafe { text(arg, arg_len) })
}

/// Every observer's report so far, as `emu` messages in the outbox.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_reports(e: *mut Emu) {
    // SAFETY: The caller provides exclusive access to a live emulator.
    let e = unsafe { &mut *e };
    let r = e.m.reports();
    if let Some(w) = e.m.web() { for line in r.lines() { w.send_text(&format!("{{\"t\":\"emu\",\"msg\":\"{}\"}}", json_escape(line))); } }
}

/// Start from the mask ROM (the normal path) or, with `app_direct` set, straight into the app image.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_boot(e: *mut Emu, app_direct: u32) -> u32 {
    // SAFETY: The caller provides exclusive access to a live emulator.
    let e = unsafe { &mut *e };
    // a ROM boot without a ROM runs from empty memory and prints nothing: say so (the page refuses it
    // earlier; the ABI stays permissive for callers that drive the machine another way)
    if app_direct == 0 && !e.rom_loaded { log("[emu] boot: no mask ROM loaded: the run will print nothing (pick the chip's ROM ELF, or boot the app directly)"); }
    if let Err(msg) = e.m.boot(app_direct != 0) { log(&format!("[emu] boot: {}", msg)); return 1; }
    // the WebSocket server announces the board in its per-client hello; here there is one client
    let name = e.m.board_name();
    let chip = e.m.chip();
    if let Some(w) = e.m.web() { w.send_text(&format!("{{\"t\":\"board\",\"name\":\"{}\",\"chip\":\"{}\"}}", name, chip)); }
    e.booted = true; 0
}

/// Run for `cycles` more emulated cycles. Returns 0 while the machine can go on; otherwise a stop
/// code: 2 unimplemented instruction, 3 breakpoint/ebreak, 4 exception limit, 5 semihosting call.
/// A chip reset (esp_restart, watchdog) reboots through the ROM and keeps going, like the CLI.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_run(e: *mut Emu, cycles: u32, unix_ms: f64) -> u32 {
    // SAFETY: The caller provides exclusive access to a live emulator.
    let e = unsafe { &mut *e };
    if !e.booted { return 9; }
    #[cfg(target_arch = "wasm32")] esp_soc::host::set_unix_time_ms(unix_ms as u64);
    let _ = unix_ms;
    e.m.run_slice(cycles)
}

/// The emulated CPU clock, so the driver paces the right chip: 240 MHz on the S3, 160 on the C3.
///
/// # Safety
/// `e` must point to a live emulator, and no mutable access may overlap this call.
#[no_mangle] pub unsafe extern "C" fn esp32sim_cpu_hz(e: *mut Emu) -> f64 {
    // SAFETY: The caller provides shared access to a live emulator without overlapping mutation.
    unsafe { &*e }.m.cpu_hz()
}
/// Return the current emulated cycle count.
///
/// # Safety
/// `e` must point to a live emulator, and no mutable access may overlap this call.
#[no_mangle] pub unsafe extern "C" fn esp32sim_cycles(e: *mut Emu) -> f64 {
    // SAFETY: The caller provides shared access to a live emulator without overlapping mutation.
    unsafe { &*e }.m.cycles()
}
/// Return the current emulated instruction count.
///
/// # Safety
/// `e` must point to a live emulator, and no mutable access may overlap this call.
#[no_mangle] pub unsafe extern "C" fn esp32sim_insns(e: *mut Emu) -> f64 {
    // SAFETY: The caller provides shared access to a live emulator without overlapping mutation.
    unsafe { &*e }.m.insns()
}

#[cfg(target_arch = "wasm32")]
#[cfg(feature = "cpu-profile")]
#[no_mangle] pub extern "C" fn esp32sim_kernel_census(i: u32) -> f64 { xtensa_lx7::jit::CENSUS.get(i as usize).map_or(0.0, |n| n.load(std::sync::atomic::Ordering::Relaxed) as f64) }

/// Drain what the machine sent since the last call; then index it with the accessors below.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_out_take(e: *mut Emu) -> u32 {
    // SAFETY: The caller provides exclusive access to a live emulator.
    let e = unsafe { &mut *e };
    e.out = e.m.web().map(|w| w.take_outbox()).unwrap_or_default();
    e.out.len() as u32
}
/// Return the kind of one message from the last output drain, or 0 for an invalid index.
///
/// # Safety
/// `e` must point to a live emulator, and no mutable access may overlap this call.
#[no_mangle] pub unsafe extern "C" fn esp32sim_out_kind(e: *mut Emu, i: u32) -> u32 {
    // SAFETY: The caller provides shared access to a live emulator without overlapping mutation.
    unsafe { &*e }.out.get(i as usize).map(|m| m.0 as u32).unwrap_or(0)
}
/// Return a message's data pointer, or null for an invalid index.
///
/// # Safety
/// `e` must point to a live emulator, and no mutable access may overlap this call. A non-null
/// result remains valid until the next `esp32sim_out_take` or `esp32sim_delete` call for `e`.
#[no_mangle] pub unsafe extern "C" fn esp32sim_out_ptr(e: *mut Emu, i: u32) -> *const u8 {
    // SAFETY: The caller provides shared access to a live emulator without overlapping mutation.
    unsafe { &*e }.out.get(i as usize).map(|m| m.1.as_ptr()).unwrap_or(std::ptr::null())
}
/// Return a message's data length, or 0 for an invalid index.
///
/// # Safety
/// `e` must point to a live emulator, and no mutable access may overlap this call.
#[no_mangle] pub unsafe extern "C" fn esp32sim_out_len(e: *mut Emu, i: u32) -> usize {
    // SAFETY: The caller provides shared access to a live emulator without overlapping mutation.
    unsafe { &*e }.out.get(i as usize).map(|m| m.1.len()).unwrap_or(0)
}

/// Return the board's current display pixel-write counter (`pixels_written`), or 0 if none.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_display_version(e: *mut Emu) -> f64 {
    if e.is_null() { return 0.0; }
    unsafe { &mut *e }.m.bus().board_ref().display_version() as f64
}

/// Write `[width, height, frames_lo, frames_hi]` into `out_ptr[0..min(4, out_len)]`.
/// Returns 1 if the board has a display, 0 otherwise.
///
/// # Safety
/// `e` must point to a live emulator; `out_ptr` must be writable for `out_len` `u32`s.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_display_info(e: *mut Emu, out_ptr: *mut u32, out_len: usize) -> u32 {
    if e.is_null() { return 0; }
    let emu = unsafe { &mut *e };
    let board = emu.m.bus().board_ref();
    let Some((w, h)) = board.display_size() else { return 0 };
    if !out_ptr.is_null() && out_len > 0 {
        let frames = board.display_frames();
        let vals = [w, h, frames as u32, (frames >> 32) as u32];
        let n = out_len.min(vals.len());
        let out = unsafe { std::slice::from_raw_parts_mut(out_ptr, n) };
        out.copy_from_slice(&vals[..n]);
    }
    1
}

/// Copy the board's visible RGB565 framebuffer into `ptr[0..cap_pixels]`.
/// Returns the number of `u16` pixels written (0 if no display).
///
/// # Safety
/// `e` must point to a live emulator; `ptr` must be writable for `cap_pixels` `u16`s.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_display_copy_rgb565(e: *mut Emu, ptr: *mut u16, cap_pixels: usize) -> u32 {
    if e.is_null() || ptr.is_null() || cap_pixels == 0 { return 0; }
    let emu = unsafe { &mut *e };
    let Some((_, _, px, _)) = emu.m.bus().board_ref().display() else { return 0 };
    let n = px.len().min(cap_pixels);
    let out = unsafe { std::slice::from_raw_parts_mut(ptr, n) };
    out.copy_from_slice(&px[..n]);
    n as u32
}

/// Copy the board's visible framebuffer converted from RGB565 to packed RGBA8888 into `ptr[0..cap_bytes]`.
/// Returns the number of pixels written (each pixel is 4 bytes).
///
/// # Safety
/// `e` must point to a live emulator; `ptr` must be writable for `cap_bytes` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_display_copy_rgba(e: *mut Emu, ptr: *mut u8, cap_bytes: usize) -> u32 {
    if e.is_null() || ptr.is_null() || cap_bytes < 4 { return 0; }
    let emu = unsafe { &mut *e };
    let Some((_, _, px, _)) = emu.m.bus().board_ref().display() else { return 0 };
    let n = px.len().min(cap_bytes / 4);
    let out = unsafe { std::slice::from_raw_parts_mut(ptr, n * 4) };
    for (i, &c) in px[..n].iter().enumerate() {
        let r5 = ((c >> 11) & 0x1f) as u8;
        let g6 = ((c >> 5) & 0x3f) as u8;
        let b5 = (c & 0x1f) as u8;
        let o = i * 4;
        out[o] = (r5 << 3) | (r5 >> 2);
        out[o + 1] = (g6 << 2) | (g6 >> 4);
        out[o + 2] = (b5 << 3) | (b5 >> 2);
        out[o + 3] = 255;
    }
    n as u32
}

/// Copy `board_ref().report()` UTF-8 text into `ptr[0..cap]`. Returns bytes written.
///
/// # Safety
/// `e` must point to a live emulator; `ptr` must be writable for `cap` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_board_report(e: *mut Emu, ptr: *mut u8, cap: u32) -> u32 {
    if e.is_null() || ptr.is_null() || cap == 0 { return 0; }
    let emu = unsafe { &mut *e };
    let r = emu.m.bus().board_ref().report();
    let b = r.as_bytes();
    let n = b.len().min(cap as usize);
    let out = unsafe { std::slice::from_raw_parts_mut(ptr, n) };
    out.copy_from_slice(&b[..n]);
    n as u32
}

/// Page input in the WebSocket JSON protocol.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access. For nonzero `len`,
/// `ptr` must be non-null and readable for `len` bytes throughout this call.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_in_text(e: *mut Emu, ptr: *const u8, len: usize) {
    // SAFETY: The caller provides exclusive access to a live emulator.
    let e = unsafe { &mut *e };
    // SAFETY: The caller provides a readable input buffer for this call.
    let input = unsafe { text(ptr, len) };
    if let Some(w) = e.m.web() { w.push_incoming(input.to_string()); }
}
/// Page input in the WebSocket binary protocol.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access. For nonzero `len`,
/// `ptr` must be non-null and readable for `len` bytes throughout this call.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_in_bin(e: *mut Emu, ptr: *const u8, len: usize) {
    // SAFETY: The caller provides exclusive access to a live emulator.
    let e = unsafe { &mut *e };
    // SAFETY: The caller provides a readable input buffer for this call.
    let input = unsafe { bytes(ptr, len) };
    if let Some(w) = e.m.web() {
        if input.len() > 8 << 20 { w.send_text(r#"{"t":"camera-error","message":"input exceeds 8 MiB"}"#); }
        else { w.push_incoming_bin(input.to_vec()); }
    }
}

/// Select a scripted IMU motion before execution (0 = still, 1 = the 30 s handling script) on a
/// board with an IMU model: the S3's `waveshare-amoled18-v2` (the fluidbox benchmark) or the S31's
/// `mosaico` (its BMI270, the two BMM150 turning with it), as the CLI's `--imu-motion`. Returns 1
/// if the board has none, the mode is unknown or the machine has executed an instruction.
/// # Safety
/// The pointer must reference a live exclusively borrowed emulator.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_set_imu_motion(e: *mut Emu, mode: u32) -> u32 {
    // SAFETY: The caller provides exclusive access to a live emulator.
    let e = unsafe { &mut *e };
    if e.m.insns() != 0.0 || mode > 1 { return 1; }
    if e.m.bus().board().set_imu_motion(mode) { 0 } else { 1 }
}

/// Enable or disable the scheduler-integrated block JIT. The interpreter remains available.
///
/// # Safety
/// `e` must be a live exclusively borrowed emulator.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_set_jit(e: *mut Emu, enabled: u32) {
    // SAFETY: The ABI caller guarantees a live exclusive handle.
    unsafe { &mut *e }.m.set_jit(enabled != 0);
}

/// Choose which tagged serial sources reach the page, de-duplicating firmware that logs to
/// both UART0 and USB-Serial/JTAG: `mode` 0 = both (every source — `usb`, `uart0`, `uart1`,
/// `uart2`, and `c6` on a P4+C6 — exactly as before this call existed; the default), 1 = `uart0` only,
/// 2 = `usb` only. Serial input to the guest is unchanged, and stdout-oriented console masks
/// are untouched: filtering happens where serial text is pushed to the page. The choice may
/// be changed at any time, including mid-run, and takes effect on the next output; text
/// already handed over is not recalled. Returns 0 on success, 1 for a null `e` or a `mode`
/// outside 0..=2 (the previous choice is then kept).
///
/// # Safety
/// A non-null `e` must be a live exclusively borrowed emulator.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_set_console(e: *mut Emu, mode: u32) -> u32 {
    if e.is_null() { return 1; }
    // SAFETY: The caller provides exclusive access to a live emulator.
    unsafe { &mut *e }.m.set_console_mode(mode)
}

/// Configure provisional uniform CPU cost and deadline-bounded batches before execution.
/// CPI and quantum must be nonzero; this API cannot detach the scheduler once configured.
/// # Safety
/// `e` must be a live exclusively borrowed emulator.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_set_approximate_jit_timing(e: *mut Emu, cpi: u32, quantum: u32) -> u32 {
    unsafe { &mut *e }.m.approximate_jit_timing(cpi, quantum)
}

#[cfg(all(target_arch = "wasm32", feature = "jit-tests"))]
mod jit_tests;
#[cfg(all(target_arch = "wasm32", feature = "jit-tests"))]
mod jit_memory_tests;

/// EX170: sweeps the compiled MADD.S/MSUB.S sequence against the fused helper's arithmetic.
/// Returns mismatches (must be 0); logs the halfway-class count.
#[cfg(all(target_arch = "wasm32", feature = "jit-tests"))]
#[no_mangle]
pub extern "C" fn esp32sim_test_fma_sweep(seed: f64, n: u32) -> u32 {
    std::panic::set_hook(Box::new(|info| log(&format!("[fma sweep] {info}"))));
    let (bad, halfway) = xtensa_lx7::jit::tests::fma_sweep(seed as u64, n, &mut |line| log(&line));
    log(&format!("fma sweep seed={seed} n={n} mismatches={bad} halfway={halfway}"));
    bad
}

/// Runs the generated-code differential suite in a real WASM runtime.
#[cfg(all(target_arch = "wasm32", feature = "jit-tests"))]
#[no_mangle]
pub extern "C" fn esp32sim_test_block_jit() -> u32 {
    std::panic::set_hook(Box::new(|info| log(&format!("[jit test] {info}"))));
    xtensa_lx7::jit::tests::run_tests() + jit_tests::run() + jit_memory_tests::run()
}

#[cfg(all(target_arch = "wasm32", feature = "jit-tests"))]
#[path = "../../tests/gpio_waveform.rs"]
mod gpio_waveform_tests;

#[cfg(all(target_arch = "wasm32", feature = "jit-tests"))]
#[no_mangle]
pub extern "C" fn esp32sim_test_gpio_waveform() -> u32 {
    std::panic::set_hook(Box::new(|info| log(&format!("[waveform test] {info}"))));
    gpio_waveform_tests::run();
    24
}
