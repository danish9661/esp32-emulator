//! Controller lifecycle and legacy VHCI packet delivery in a guest FreeRTOS task.
use emu_core::Core;
use std::collections::HashMap;

pub const INIT: u32 = 48;
pub const TASK: u32 = 112;
pub const POLL: u32 = 176;
pub const CREATED: u32 = 192;
const BUFFER_SIZE: u32 = 512;
const INVALID_STATE: u32 = 0x103;
const INVALID_ARG: u32 = 0x102;

// Xtensa little-endian, no-transform assembly, relative to controller_init.
// Literals at +4: create, task, name, delay, poll, created, buffer, stack size.
// +48: entry a1,64; l32r a8,create; l32r a10,task; l32r a11,name;
// l32r a12,stack; movi a13,0; movi a14,23; movi a15,0; movi a9,0;
// s32i a9,a1,0; callx8 a8; l32r a8,created; callx8 a8; mov a2,a10; retw.
// +112: entry a1,48; again: l32r a8,poll; callx8 a8; beqz a10,sleep;
// mov a8,a10; l32r a10,buffer; l32i a11,a10,0; addi a10,a10,16;
// callx8 a8; j again; sleep: movi a10,1; l32r a8,delay; callx8 a8; j again.
// +176/+192: entry a1,32; retw. These two entries are host-intercepted.
pub const XTENSA_CODE: &[u8] = &[
    0x36, 0x81, 0x00, 0x81, 0xf4, 0xff, 0xa1, 0xf4, 0xff, 0xb1, 0xf4, 0xff, 0xc1, 0xf9, 0xff, 0xd2, 0xa0, 0x00, 0xe2,
    0xa0, 0x17, 0xf2, 0xa0, 0x00, 0x92, 0xa0, 0x00, 0x92, 0x61, 0x00, 0xe0, 0x08, 0x00, 0x81, 0xf1, 0xff, 0xe0, 0x08,
    0x00, 0xa0, 0x2a, 0x20, 0x90, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x36, 0x61, 0x00, 0x81, 0xe8, 0xff, 0xe0, 0x08, 0x00, 0x16, 0x1a, 0x01,
    0xa0, 0x8a, 0x20, 0xa1, 0xe7, 0xff, 0xb2, 0x2a, 0x00, 0xa2, 0xca, 0x10, 0xe0, 0x08, 0x00, 0x06, 0xf9, 0xff, 0xa2,
    0xa0, 0x01, 0x81, 0xdf, 0xff, 0xe0, 0x08, 0x00, 0x06, 0xf6, 0xff, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x36, 0x41, 0x00, 0x90, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x36, 0x41, 0x00, 0x90, 0x00, 0x00,
];

pub struct Abi {
    pub code: &'static [u8],
    pub ram: std::ops::Range<u32>,
    pub hz: u64,
    /// Where `mode` is in the `esp_bt_controller_config_t` given to init, on a chip whose controller
    /// takes more than BLE; `None` on a BLE-only chip, whose init takes BLE alone (IDF v5.3.6
    /// `components/bt/controller/esp32c3/bt.c:1823`, which the S3 builds too).
    pub config_mode: Option<u32>,
    /// The chip's `esp_power_level_t` range and TX-power defaults (see `TxPower`); `None` on a
    /// chip whose `esp_ble_tx_power_*` error semantics are not sourced from its headers (the S31:
    /// the wrappers live in the closed controller library, so they stay guest code, unhooked).
    pub tx_power: Option<TxPowerParams>,
    /// Engine-owned home for the packet buffer when the guest's `_bt_controller_bss` span cannot
    /// hold it: `(address, size)` inside `ram`, validated in `Ble::enable`. The S31 supplies one
    /// (IDF v6.1 BTDM links a 44-byte controller BSS ending at `_heap_start`; see `esp32s31::ble`);
    /// every other chip leaves this `None` and keeps the BSS-span placement byte-identical.
    /// The `_bt_controller_bss_start`/`_end` symbols stay required either way: they name the
    /// BTDM VHCI link shape the hooks expect, override or not.
    pub vhci_buffer: Option<(u32, u32)>,
}

/// Per-chip `esp_ble_tx_power_*` numbering: the valid `esp_power_level_t` range, the level an
/// untouched power type reads back (the Kconfig default: P9 on the C3 family and C6, P3 on the
/// classic ESP32), and the errors a bad level or type returns (ESP_FAIL/`ESP_ERR_NOT_SUPPORTED`
/// in IDF v5.5.4's `esp32c3`/`esp32c6` bt.c, `ESP_ERR_INVALID_ARG` in its classic `esp32` bt.c).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TxPowerParams {
    pub min_level: u8,
    pub max_level: u8,
    pub initial: u8,
    /// IDF v5.5.4's C6 bt.c maps the enhanced INIT type onto the SCAN slot.
    pub init_aliases_scan: bool,
    pub bad_level_rc: u32,
    pub bad_type_rc: u32,
    /// A CONN set with no matching live link: `ESP_FAIL` on the C3 family (its bt.c returns the
    /// `ble_txpwr_set` failure as `ESP_FAIL`), `ESP_ERR_INVALID_ARG` on the classic ESP32 (its
    /// bt.c maps every `ble_txpwr_set` failure to that, IDF v5.5.4 esp32/bt.c:1999).
    pub conn_refused_rc: u32,
}

/// The virtual controller's BLE TX-power table, as `ble_txpwr_set`/`get` keep it in the guest
/// controller library (IDF v5.5.4 `components/bt/controller/esp32c3/bt.c:2224`, whose behaviour
/// the C3 full-mode fixture in `examples/ble-tx-power` records): one slot each for DEFAULT, ADV,
/// SCAN and INIT (the ADV/INIT handles do not select slots in practice: a handle the guest never
/// set reads the shared slot), per-connection slots, and an unset non-connection type reads the
/// DEFAULT slot, which itself reads `initial` until set. `ready` is the controller having been
/// initialized: before that a get returns `ESP_PWR_LVL_INVALID` (255) and a set `ESP_FAIL` here
/// (the guest library load-faults on a pre-init set instead; the emulator does not reproduce a
/// crash). A connection slot can be set or read only for the handle of the link that is up;
/// an unset one then reads the DEFAULT fallback, as a connection's power starts from the
/// default on the real controller (`examples/ble-tx-power-conn` in C3 full mode: a set for
/// handle 2 while handle 1 is up fails and reads 255, and a reconnected handle 1 reads the
/// DEFAULT fallback again, not the level the previous link set). `on_links` drops a
/// connection slot when its own `(handle, epoch)` leaves the live set
/// (`Session::conn_links`), so no stale level survives a disconnect — not even a
/// disconnect and reconnect, both reusing handle 1, that no TX-power call happened
/// between — while a second simultaneous link keeps its slot (and its epoch) untouched
/// when the first ends: live handles are independent.
#[derive(Clone, Debug, PartialEq)]
pub struct TxPower {
    params: TxPowerParams,
    slots: [Option<u8>; 4],
    /// Per-connection levels by handle, with the epoch of the link that set them.
    conn: HashMap<u16, (u64, u8)>,
    /// The live `(handle, epoch)` pairs last observed (`on_link`/`on_links`).
    link: HashMap<u16, u64>,
}

impl TxPower {
    /// `ESP_FAIL` as the `esp_err_t` it bit-patterns to.
    pub const FAIL: u32 = u32::MAX;
    /// `ESP_ERR_NOT_SUPPORTED` (IDF v5.5.4 `components/esp_common/include/esp_err.h:30`).
    pub const NOT_SUPPORTED: u32 = 0x106;
    /// `ESP_PWR_LVL_INVALID`.
    pub const INVALID: u32 = 255;
    const DEFAULT: u32 = 0;
    const ADV: u32 = 1;
    const SCAN: u32 = 2;
    const INIT: u32 = 3;
    const CONN: u32 = 4;
    pub fn new(params: TxPowerParams) -> Self {
        Self { params, slots: [None; 4], conn: HashMap::new(), link: HashMap::new() }
    }
    pub fn reset(&mut self) {
        self.slots = [None; 4];
        self.conn.clear();
        self.link.clear();
    }
    /// The links observed at a TX-power call, as `(handle, epoch)` pairs
    /// (`Session::conn_links`): a per-connection level survives only while its exact
    /// `(handle, epoch)` is still live. A handle that ends, or returns under a new
    /// epoch, loses its level; a simultaneous link that stays live keeps its own.
    pub fn on_links(&mut self, connected: &[(u16, u64)]) {
        let live: HashMap<u16, u64> = connected.iter().copied().collect();
        self.conn.retain(|handle, value| live.get(handle) == Some(&value.0));
        self.link = live;
    }
    /// Single-link form of `on_links`: `Some((handle, epoch))` for the one live link,
    /// `None` for none.
    pub fn on_link(&mut self, connected: Option<(u16, u64)>) {
        match connected {
            Some(link) => self.on_links(&[link]),
            None => self.on_links(&[]),
        }
    }
    fn slot(&self, enh_type: u32) -> usize {
        if enh_type == Self::INIT && self.params.init_aliases_scan { Self::SCAN as usize } else { enh_type as usize }
    }
    fn fallback(&self) -> u32 {
        self.slots[Self::DEFAULT as usize].map_or(u32::from(self.params.initial), u32::from)
    }
    /// `connected` are the handles of the links that are up (empty for none); callers
    /// pass the live set through `on_links` first so a slot from a previous link is gone
    /// before it is read. `esp_ble_tx_power_get_enhanced` (and the enhanced half of the
    /// legacy get).
    pub fn get_enhanced(&self, enh_type: u32, handle: u16, ready: bool, connected: &[u16]) -> u32 {
        if enh_type > Self::CONN || !ready {
            return Self::INVALID;
        }
        if enh_type == Self::CONN {
            if !connected.contains(&handle) {
                return Self::INVALID;
            }
            let level = self.conn.get(&handle).filter(|&&(epoch, _)| self.link.get(&handle).is_none_or(|&live| live == epoch)).map(|&(_, level)| level);
            return level.map_or_else(|| self.fallback(), u32::from);
        }
        self.slots[self.slot(enh_type)].map_or_else(|| self.fallback(), u32::from)
    }
    /// `esp_ble_tx_power_set_enhanced` (and the enhanced half of the legacy set).
    pub fn set_enhanced(&mut self, enh_type: u32, handle: u16, level: u32, ready: bool, connected: &[u16]) -> u32 {
        if enh_type > Self::CONN {
            return self.params.bad_type_rc;
        }
        if !ready || level < u32::from(self.params.min_level) || level > u32::from(self.params.max_level) {
            return if ready { self.params.bad_level_rc } else { Self::FAIL };
        }
        if enh_type == Self::CONN {
            if !connected.contains(&handle) {
                return self.params.conn_refused_rc;
            }
            let epoch = self.link.get(&handle).copied().unwrap_or(0);
            self.conn.insert(handle, (epoch, level as u8));
        } else {
            self.slots[self.slot(enh_type)] = Some(level as u8);
        }
        0
    }
    /// Legacy type to (enhanced type, handle): CONN_HDL0-8 carry their index, ADV/SCAN/DEFAULT
    /// their slot (IDF v5.5.4 `esp32c3/bt.c:2194` `enh_power_type_get`, `esp32c6/bt.c:1535`).
    fn legacy(ty: u32) -> Option<(u32, u16)> {
        match ty {
            0..=8 => Some((Self::CONN, ty as u16)),
            9 => Some((Self::ADV, 0)),
            10 => Some((Self::SCAN, 0)),
            11 => Some((Self::DEFAULT, 0)),
            _ => None,
        }
    }
    pub fn get_legacy(&self, ty: u32, ready: bool, connected: &[u16]) -> u32 {
        match Self::legacy(ty) {
            Some((enh, handle)) => self.get_enhanced(enh, handle, ready, connected),
            None => Self::INVALID,
        }
    }
    pub fn set_legacy(&mut self, ty: u32, level: u32, ready: bool, connected: &[u16]) -> u32 {
        match Self::legacy(ty) {
            Some((enh, handle)) => self.set_enhanced(enh, handle, level, ready, connected),
            None => self.params.bad_type_rc,
        }
    }
}

impl Default for TxPower {
    fn default() -> Self {
        Self::new(TxPowerParams { min_level: 0, max_level: 15, initial: 11, init_aliases_scan: false, bad_level_rc: Self::FAIL, bad_type_rc: Self::NOT_SUPPORTED, conn_refused_rc: Self::FAIL })
    }
}

pub trait VhciBus: crate::SocBus {
    fn abi() -> Abi;
    fn ble(&mut self) -> &mut Ble;
    fn valid_callback(&mut self, pc: u32) -> bool;
    fn flash_offset(&mut self, pc: u32) -> Option<usize>;
    fn ble_debug(&self) -> bool;
    fn valid_packet_range(&self, address: u32, len: usize) -> bool {
        let ram = Self::abi().ram;
        address >= ram.start && address.checked_add(len as u32).is_some_and(|end| end <= ram.end)
    }
}

#[derive(Clone, Copy)]
enum Hook {
    Init,
    Created,
    Poll,
    Enable,
    Disable,
    Deinit,
    Status,
    Release,
    Register,
    Available,
    Send,
    PowerGet,
    PowerSet,
    PowerGetEnhanced,
    PowerSetEnhanced,
}

#[derive(Default)]
pub struct Ble {
    pub session: crate::ble::peer::Session,
    /// The keys of `kinds`, sorted: `intercept` binary-searches it before it hashes (EX280).
    pub hooks: Vec<u32>,
    kinds: HashMap<u32, Hook>,
    entry: u32,
    pub init: u32,
    pub create: u32,
    pub delay: u32,
    pub buffer: u32,
    pub status: u32,
    /// The mode of the config init took, the only one enable takes.
    pub mode: u32,
    pub callbacks: [u32; 2],
    pub send_ready: bool,
    yield_to_host: bool,
    pub tx_power: TxPower,
    pub task_created: bool,
    pub original_flash: Option<(usize, Vec<u8>)>,
    /// `[ble]` lines: stderr, or kept for the browser build (`BleLog::keep`)
    pub lines: crate::ble::log::BleLog,
}

impl Ble {
    pub fn restore_flash(&mut self, flash: &mut [u8]) -> Option<(usize, usize)> {
        super::restore_patched_flash(&mut self.original_flash, flash)
    }

    pub fn enable(&mut self, symbols: &HashMap<String, u32>, init_size: u32, abi: &Abi) -> Result<(), String> {
        let get = |name: &str| symbols.get(name).copied().ok_or_else(|| format!("BLE requires ELF symbol {name}"));
        let entry = get("esp_bt_controller_init")?;
        let init = entry.checked_add(3).ok_or("BLE invalid init address")? & !3;
        if entry.checked_add(init_size).is_none_or(|end| end.saturating_sub(init) < INIT + abi.code.len() as u32) {
            return Err("BLE controller init has no room for the guest task trampoline".into());
        }
        let bss_start = get("_bt_controller_bss_start")?;
        let bss_end = get("_bt_controller_bss_end")?;
        // With an override the packet buffer lives at the chip-supplied home instead of the
        // BSS span (whose size then no longer matters, only its presence by name, above);
        // without one the span must hold the buffer inside DRAM, exactly as before.
        let buffer = match abi.vhci_buffer {
            Some((addr, size)) => {
                if addr & 3 != 0 || size < BUFFER_SIZE || !abi.ram.contains(&addr)
                    || addr.checked_add(size).is_none_or(|end| end > abi.ram.end)
                { return Err("BLE VHCI buffer override is misaligned, undersized or outside DRAM".into()); }
                addr
            }
            None => {
                if !abi.ram.contains(&bss_start)
                    || bss_end > abi.ram.end
                    || bss_start & 3 != 0
                    || bss_end.saturating_sub(bss_start) < BUFFER_SIZE
                { return Err("BLE controller BSS is too small or outside DRAM".into()); }
                bss_start
            }
        };
        let mut next = Self {
            entry,
            init,
            buffer,
            create: get("xTaskCreatePinnedToCore")?,
            delay: get("vTaskDelay")?,
            ..Self::default()
        };
        for (name, kind) in [
            ("esp_bt_controller_init", Hook::Init),
            ("esp_bt_controller_enable", Hook::Enable),
            ("esp_vhci_host_register_callback", Hook::Register),
            ("esp_vhci_host_check_send_available", Hook::Available),
            ("esp_vhci_host_send_packet", Hook::Send),
        ] { next.kinds.insert(get(name)?, kind); }
        for (name, kind) in [
            ("esp_bt_controller_get_status", Hook::Status),
            ("esp_bt_controller_rom_mem_release", Hook::Release),
            ("esp_bt_controller_disable", Hook::Disable),
            ("esp_bt_controller_deinit", Hook::Deinit),
            ("esp_bt_controller_mem_release", Hook::Release),
            ("esp_bt_mem_release", Hook::Release),
        ] { if let Some(&address) = symbols.get(name) { next.kinds.insert(address, kind); } }
        if let Some(params) = abi.tx_power {
            for (name, kind) in [
                ("esp_ble_tx_power_get", Hook::PowerGet),
                ("esp_ble_tx_power_set", Hook::PowerSet),
                ("esp_ble_tx_power_get_enhanced", Hook::PowerGetEnhanced),
                ("esp_ble_tx_power_set_enhanced", Hook::PowerSetEnhanced),
            ] { if let Some(&address) = symbols.get(name) { next.kinds.insert(address, kind); } }
            next.tx_power = TxPower::new(params);
        }
        next.kinds.insert(init + POLL, Hook::Poll);
        next.kinds.insert(init + CREATED, Hook::Created);
        next.hooks = next.kinds.keys().copied().collect();
        next.hooks.sort_unstable();
        next.lines = std::mem::take(&mut self.lines);
        *self = next;
        Ok(())
    }

    /// A guest reset at `cycles`: a link it ends is reported then (`Session::reset`).
    pub fn reset(&mut self, cycles: u64, hz: u64) {
        self.session.reset();
        self.log(cycles, hz);
        self.tx_power.reset();
        self.status = 0;
        self.callbacks = [0; 2];
        self.send_ready = false;
        self.yield_to_host = false;
        self.task_created = false;
    }

    pub fn command(&mut self, command: &str, cycles: u64, hz: u64) -> Result<(), String> {
        if self.hooks.is_empty() { return Err("BLE requires --ble and the application ELF".into()); }
        self.session.advance_to(cycles);
        let result = self.session.command(command);
        self.log(cycles, hz);
        result
    }

    /// The devices around the station (`--ble-nearby`), replacing the ones there were.
    pub fn set_nearby(&mut self, list: Vec<crate::ble::peer::Nearby>, cycles: u64, hz: u64) -> Result<(), String> {
        if self.hooks.is_empty() { return Err("BLE requires --ble and the application ELF".into()); }
        self.session.advance_to(cycles);
        self.session.set_nearby(list);
        self.log(cycles, hz);
        Ok(())
    }

    fn log(&mut self, cycles: u64, hz: u64) {
        for line in self.session.drain_log() { self.lines.note(format!("t={:.6}s {line}", cycles as f64 / hz as f64)); }
    }
}

pub fn install<B: VhciBus>(bus: &mut B) -> Result<(), String> {
    let abi = B::abi();
    let b = bus.ble();
    let (entry, init, buffer) = (b.entry, b.init, b.buffer);
    let literals = [b.create, init + TASK, buffer + 4, b.delay, init + POLL, init + CREATED, buffer, 4096];
    if !bus.valid_callback(entry) { return Err("BLE controller init does not match the guest calling convention".into()); }
    if let Some(offset) = bus.flash_offset(init + 4) {
        let len = INIT as usize + abi.code.len() - 4;
        if bus.flash_offset(init + 4 + len as u32 - 1) != Some(offset + len - 1) {
            return Err("BLE controller init crosses a noncontiguous flash mapping".into());
        }
        if bus.ble().original_flash.is_none() {
            let original = (0..len)
                .map(|i| bus.read8_unpriced(init + 4 + i as u32))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| "BLE cannot read trampoline memory")?;
            bus.ble().original_flash = Some((offset, original));
        }
    }
    for (i, value) in literals.into_iter().enumerate() { bus.load_bytes(init + 4 + i as u32 * 4, &value.to_le_bytes())?; }
    bus.load_bytes(init + INIT, abi.code)?;
    bus.load_bytes(buffer + 4, b"vhci\0")?;
    Ok(())
}

/// Keeps the mode of the config at `config` for enable: the config's own where the chip's `Abi`
/// says where it is, BLE on a BLE-only chip. `false` for a config that cannot be read or whose mode
/// is not 1, 2 or 3: IDF's init hands the mode to the controller library unchecked, and no
/// controller has another.
fn take_mode<B: VhciBus>(bus: &mut B, config: u32, abi: &Abi) -> bool {
    let mode = match abi.config_mode {
        None => Some(1),
        Some(offset) => config
            .checked_add(offset)
            .and_then(|at| bus.read8_unpriced(at).ok())
            .filter(|mode| (1..=3).contains(mode))
            .map(u32::from),
    };
    if let Some(mode) = mode {
        bus.ble().mode = mode;
    }
    mode.is_some()
}

/// The substitution at the core's pc, if there is one. The machine asks at every pc in a bucket of
/// its 64-bit bloom, nearly all of them no hook (EX280): the sorted `hooks` answer those without
/// hashing the pc.
#[inline(always)]
pub fn intercept<C: Core, B: VhciBus>(cpu: &mut C, bus: &mut B, redirect: impl FnOnce(&mut C, u32)) -> bool {
    bus.ble().hooks.binary_search(&cpu.pc()).is_ok() && hit(cpu, bus, redirect)
}

#[inline(never)]
fn hit<C: Core, B: VhciBus>(cpu: &mut C, bus: &mut B, redirect: impl FnOnce(&mut C, u32)) -> bool {
    let abi = B::abi();
    let Some(&hook) = bus.ble().kinds.get(&cpu.pc()) else {
        return false;
    };
    let cycles = bus.cycles();
    bus.ble().session.advance_to(cycles);
    let arg = cpu.arg(bus, 0);
    let mut result = 0;
    match hook {
        Hook::Init => {
            if bus.ble().status != 0 {
                result = INVALID_STATE;
            } else if arg == 0 || !take_mode(bus, arg, &abi) {
                result = INVALID_ARG;
            } else if bus.ble().task_created {
                bus.ble().status = 1;
            } else {
                match install(bus) {
                    Ok(()) => {
                        cpu.flush_caches();
                        redirect(cpu, bus.ble().init + INIT);
                        return true;
                    }
                    Err(error) => {
                        bus.ble().lines.note(error);
                        result = u32::MAX;
                    }
                }
            }
        }
        Hook::Created => {
            if arg == 1 {
                bus.ble().task_created = true;
                bus.ble().status = 1;
            } else {
                bus.ble().lines.note(format!("controller task creation failed: {arg:#x}"));
                result = u32::MAX;
            }
        }
        Hook::Enable => {
            if bus.ble().status != 1 {
                result = INVALID_STATE;
            } else if arg != bus.ble().mode {
                // "mode should be equal to the mode which set in esp_bt_controller_init()"
                // (IDF v5.3.6 components/bt/controller/esp32/bt.c:1918; esp32c3/bt.c:2073 likewise)
                result = INVALID_ARG;
            } else {
                // BR/EDR only, so nothing the firmware does reaches this controller: say why
                if arg == 2 {
                    bus.ble().lines.note("the virtual controller is LE-only: enabled in mode 2 (BR/EDR), its commands get Unknown HCI Command".into());
                }
                bus.ble().status = 2;
            }
        }
        Hook::Disable => {
            if bus.ble().status != 2 {
                result = INVALID_STATE;
            } else { bus.ble().status = 1; }
        }
        Hook::Deinit => {
            if bus.ble().status != 1 {
                result = INVALID_STATE;
            } else {
                bus.ble().status = 0;
                bus.ble().callbacks = [0; 2];
                bus.ble().send_ready = false;
                bus.ble().yield_to_host = false;
                bus.ble().tx_power.reset();
                // keep one task per boot; delete it when memory release is modeled.
                bus.ble().session.reset();
                bus.ble().log(cycles, abi.hz);
            }
        }
        Hook::Status => result = bus.ble().status,
        // The injected task and packet buffer occupy controller memory for this boot.
        Hook::Release => { if bus.ble().status != 0 { result = INVALID_STATE; } }
        Hook::Register => {
            if arg == 0 || arg > u32::MAX - 7 {
                result = INVALID_ARG;
            } else if let (Ok(send), Ok(recv)) = (bus.read32_unpriced(arg), bus.read32_unpriced(arg + 4)) {
                if !bus.valid_callback(send) || !bus.valid_callback(recv) {
                    result = INVALID_ARG;
                } else {
                    bus.ble().callbacks = [send, recv];
                    bus.ble().send_ready = true;
                }
            } else { result = INVALID_ARG; }
        }
        Hook::Available => result = u32::from(bus.ble().status == 2),
        Hook::Send => {
            let len = cpu.arg(bus, 1) as usize;
            if bus.ble().status != 2
                || len == 0
                || len > (BUFFER_SIZE - 16) as usize
                || !bus.valid_packet_range(arg, len)
            {
                bus.ble().lines.note("rejected invalid VHCI packet pointer, length or controller state".into());
            } else {
                let packet: Result<Vec<u8>, _> = (0..len).map(|i| bus.read8_unpriced(arg + i as u32)).collect();
                if let Ok(packet) = packet {
                    if bus.ble_debug() { eprintln!("[ble] tx {:02x?}", packet); }
                    bus.ble().session.send(&packet);
                    bus.ble().send_ready = true;
                    let cycles = bus.cycles();
                    bus.ble().log(cycles, abi.hz);
                }
            }
        }
        Hook::Poll => {
            // A command-complete callback wakes the host. Let it finish the operation
            // before delivering the next event, especially scan-enable followed by reports.
            if std::mem::take(&mut bus.ble().yield_to_host) {
                cpu.return_from_stub(bus, 0);
                return true;
            }
            if bus.ble().status == 2 && bus.ble().callbacks[1] != 0 {
                if let Some(packet) = bus.ble().session.pop_packet() {
                    let buffer = bus.ble().buffer;
                    if packet.len() <= (BUFFER_SIZE - 16) as usize
                        && bus.load_bytes(buffer, &(packet.len() as u32).to_le_bytes()).is_ok()
                        && bus.load_bytes(buffer + 16, &packet).is_ok()
                    {
                        if bus.ble_debug() { eprintln!("[ble] rx {:02x?}", packet); }
                        bus.ble().yield_to_host = true;
                        result = bus.ble().callbacks[1];
                    } else { bus.ble().lines.note("rejected oversized or unmapped controller packet".into()); }
                } else if bus.ble().send_ready {
                    bus.ble().send_ready = false;
                    result = bus.ble().callbacks[0];
                }
            }
        }
        Hook::PowerGet | Hook::PowerSet | Hook::PowerGetEnhanced | Hook::PowerSetEnhanced => {
            let ready = bus.ble().status != 0;
            let connected = bus.ble().session.conn_handles();
            let links = bus.ble().session.conn_links();
            bus.ble().tx_power.on_links(&links);
            let (arg1, arg2) = (cpu.arg(bus, 1), cpu.arg(bus, 2));
            result = match hook {
                Hook::PowerGet => bus.ble().tx_power.get_legacy(arg, ready, &connected),
                Hook::PowerSet => bus.ble().tx_power.set_legacy(arg, arg1, ready, &connected),
                Hook::PowerGetEnhanced => bus.ble().tx_power.get_enhanced(arg, arg1 as u16, ready, &connected),
                _ => bus.ble().tx_power.set_enhanced(arg, arg1 as u16, arg2, ready, &connected),
            };
        }
    }
    cpu.return_from_stub(bus, result);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    // The `examples/ble-tx-power` sequence as the C3 full-mode controller answered it.
    #[test]
    fn tx_power_matches_the_c3_fixture_readbacks() {
        let mut tx = TxPower::default();
        // pre-init: gets are invalid, sets fail instead of faulting
        assert_eq!(tx.get_legacy(11, false, &[]), TxPower::INVALID);
        assert_eq!(tx.set_legacy(9, 12, false, &[]), TxPower::FAIL);
        let ready = true;
        assert_eq!(tx.get_legacy(11, ready, &[]), 11);
        assert_eq!(tx.get_legacy(9, ready, &[]), 11);
        assert_eq!(tx.get_legacy(10, ready, &[]), 11);
        assert_eq!(tx.get_legacy(0, ready, &[]), TxPower::INVALID);
        assert_eq!(tx.set_legacy(9, 11, ready, &[]), 0);
        assert_eq!(tx.get_legacy(9, ready, &[]), 11);
        assert_eq!(tx.set_legacy(11, 8, ready, &[]), 0);
        assert_eq!(tx.get_legacy(11, ready, &[]), 8);
        assert_eq!(tx.get_legacy(10, ready, &[]), 8, "unset SCAN falls back to DEFAULT");
        assert_eq!(tx.get_legacy(0, ready, &[]), TxPower::INVALID, "CONN never falls back");
        assert_eq!(tx.set_legacy(10, 10, ready, &[]), 0);
        assert_eq!(tx.get_legacy(10, ready, &[]), 10);
        assert_eq!(tx.set_legacy(0, 12, ready, &[]), TxPower::FAIL);
        assert_eq!(tx.set_legacy(99, 11, ready, &[]), TxPower::NOT_SUPPORTED);
        assert_eq!(tx.get_legacy(99, ready, &[]), TxPower::INVALID);
        assert_eq!(tx.set_legacy(9, 16, ready, &[]), TxPower::FAIL);
        assert_eq!(tx.get_legacy(9, ready, &[]), 11, "a refused set keeps the old level");
        assert_eq!(tx.set_enhanced(1, 0, 12, ready, &[]), 0);
        assert_eq!(tx.get_enhanced(1, 0, ready, &[]), 12);
        assert_eq!(tx.get_enhanced(1, 1, ready, &[]), 12, "ADV handles share the slot");
        assert_eq!(tx.get_legacy(9, ready, &[]), 12);
        assert_eq!(tx.set_enhanced(0, 0, 7, ready, &[]), 0);
        assert_eq!(tx.get_enhanced(0, 0, ready, &[]), 7);
        assert_eq!(tx.get_legacy(11, ready, &[]), 7);
        assert_eq!(tx.set_enhanced(2, 0, 11, ready, &[]), 0);
        assert_eq!(tx.get_enhanced(2, 0, ready, &[]), 11);
        assert_eq!(tx.get_legacy(10, ready, &[]), 11);
        assert_eq!(tx.get_enhanced(3, 0, ready, &[]), 7, "unset INIT falls back to DEFAULT");
        assert_eq!(tx.set_enhanced(3, 0, 6, ready, &[]), 0);
        assert_eq!(tx.get_enhanced(3, 0, ready, &[]), 6);
        assert_eq!(tx.get_enhanced(2, 0, ready, &[]), 11);
        assert_eq!(tx.set_enhanced(4, 0, 10, ready, &[]), TxPower::FAIL);
        assert_eq!(tx.get_enhanced(4, 0, ready, &[]), TxPower::INVALID);
        assert_eq!(tx.set_enhanced(99, 0, 11, ready, &[]), TxPower::NOT_SUPPORTED);
        assert_eq!(tx.get_enhanced(99, 0, ready, &[]), TxPower::INVALID);
        assert_eq!(tx.set_enhanced(1, 0, 16, ready, &[]), TxPower::FAIL);
        assert_eq!(tx.get_enhanced(1, 0, ready, &[]), 12);
        // An established link (handle 1, as `examples/ble-tx-power-conn` records on the real
        // C3 controller) takes and reports its connection power, by enhanced and legacy
        // (CONN_HDL1 == 1) alike; an unset live slot reads the DEFAULT fallback (7 here).
        tx.on_link(Some((1, 1)));
        assert_eq!(tx.get_enhanced(4, 1, ready, &[1]), 7, "unset CONN reads DEFAULT");
        assert_eq!(tx.set_enhanced(4, 1, 10, ready, &[1]), 0);
        assert_eq!(tx.get_enhanced(4, 1, ready, &[1]), 10);
        assert_eq!(tx.get_legacy(1, ready, &[1]), 10, "legacy CONN_HDL1 is handle 1");
        assert_eq!(tx.set_legacy(1, 12, ready, &[1]), 0);
        assert_eq!(tx.get_enhanced(4, 1, ready, &[1]), 12);
        // A handle that is not the live link is refused, as on the real controller.
        assert_eq!(tx.set_enhanced(4, 2, 11, ready, &[1]), TxPower::FAIL, "wrong handle set");
        assert_eq!(tx.get_enhanced(4, 2, ready, &[1]), TxPower::INVALID, "wrong handle get");
        assert_eq!(tx.get_enhanced(4, 1, ready, &[1]), 12, "live slot unchanged");
        assert_eq!(tx.set_enhanced(4, 1, 16, ready, &[1]), TxPower::FAIL, "bad level on a live link");
        assert_eq!(tx.get_enhanced(4, 1, ready, &[1]), 12);
        // Disconnect: the slot can no longer be set or read.
        tx.on_link(None);
        assert_eq!(tx.get_enhanced(4, 1, ready, &[]), TxPower::INVALID);
        assert_eq!(tx.set_enhanced(4, 1, 11, ready, &[]), TxPower::FAIL);
        // Reconnect (same handle, new epoch, as `Session::conn_link` reports it): the
        // previous link's level is gone, DEFAULT fallback again.
        tx.on_link(Some((1, 2)));
        assert_eq!(tx.get_enhanced(4, 1, ready, &[1]), 7, "reconnect does not inherit the old link's level");
        assert_eq!(tx.get_legacy(1, ready, &[1]), 7);
        // A disconnect and reconnect no TX-power call happened between (same handle, only
        // the epoch moves) likewise drops the slot: the epoch, not the handle, is the key.
        assert_eq!(tx.set_enhanced(4, 1, 10, ready, &[1]), 0);
        tx.on_link(Some((1, 3)));
        assert_eq!(tx.get_enhanced(4, 1, ready, &[1]), 7, "an unobserved disconnect drops the slot too");
        // A different live handle likewise starts from DEFAULT, independent of the old one,
        // and the old handle's level is gone (not kept per handle) when it comes back.
        assert_eq!(tx.set_enhanced(4, 1, 10, ready, &[1]), 0);
        tx.on_link(Some((2, 4)));
        assert_eq!(tx.get_enhanced(4, 2, ready, &[2]), 7, "second handle starts at DEFAULT");
        assert_eq!(tx.get_enhanced(4, 1, ready, &[2]), TxPower::INVALID, "previous handle is not live");
        assert_eq!(tx.set_enhanced(4, 2, 13, ready, &[2]), 0);
        assert_eq!(tx.get_enhanced(4, 2, ready, &[2]), 13);
        tx.on_link(Some((1, 5)));
        assert_eq!(tx.get_enhanced(4, 1, ready, &[1]), 7, "handle 1 does not resurrect its dropped level");
        assert_eq!(tx.get_enhanced(4, 2, ready, &[1]), TxPower::INVALID, "handle 2 is not live any more");
        tx.reset();
        assert_eq!(tx.get_legacy(11, ready, &[]), 11, "reset restores the seeded default");
        assert_eq!(tx.get_enhanced(4, 1, ready, &[1]), 11);
    }

    #[test]
    fn tx_power_params_cover_c6_alias_and_level_floor_and_classic_errors() {
        let mut c6 = TxPower::new(TxPowerParams { min_level: 3, max_level: 15, initial: 11, init_aliases_scan: true, bad_level_rc: TxPower::FAIL, bad_type_rc: TxPower::NOT_SUPPORTED, conn_refused_rc: TxPower::FAIL });
        assert_eq!(c6.set_enhanced(3, 0, 6, true, &[]), 0, "C6 INIT");
        assert_eq!(c6.get_enhanced(2, 0, true, &[]), 6, "aliases onto SCAN");
        assert_eq!(c6.set_legacy(10, 3, true, &[]), 0);
        assert_eq!(c6.get_enhanced(3, 0, true, &[]), 3);
        assert_eq!(c6.set_legacy(9, 2, true, &[]), TxPower::FAIL, "below the C6 N15 floor");
        let mut classic = TxPower::new(TxPowerParams { min_level: 0, max_level: 7, initial: 5, init_aliases_scan: false, bad_level_rc: 0x102, bad_type_rc: 0x102, conn_refused_rc: 0x102 });
        assert_eq!(classic.get_legacy(11, true, &[]), 5);
        assert_eq!(classic.set_legacy(9, 8, true, &[]), 0x102);
        assert_eq!(classic.set_legacy(99, 5, true, &[]), 0x102);
        assert_eq!(classic.set_legacy(9, 7, true, &[]), 0);
        assert_eq!(classic.get_legacy(9, true, &[]), 7);
        // The `examples/ble-tx-power-classic` sequence: a CONN set before any
        // connection is refused with the classic wrapper's ESP_ERR_INVALID_ARG
        // (IDF v5.5.4 esp32/bt.c:1999 maps every ble_txpwr_set failure to it),
        // not the C3 family's ESP_FAIL; on a live link the same set succeeds.
        assert_eq!(classic.set_legacy(0, 5, true, &[]), 0x102, "CONN_HDL0 before connect");
        assert_eq!(classic.get_legacy(0, true, &[]), TxPower::INVALID);
        classic.on_link(Some((1, 0)));
        assert_eq!(classic.set_legacy(1, 5, true, &[1]), 0);
        assert_eq!(classic.get_legacy(1, true, &[1]), 5);
    }
}
