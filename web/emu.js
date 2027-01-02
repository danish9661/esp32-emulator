// emu.js — main-thread host API for the standalone esp32sim workbench pages.
//
// It is a thin, dependency-free client for web/wasm/worker.js:
//   const emu = new EmuClient();
//   await emu.init();                 // fetches + instantiates wasm/esp32sim.wasm
//   await bootManifest(emu, 'hello'); // fetch wasm/fw/hello.json and boot it
//   emu.addEventListener('json', e => ...);   // parsed {"t":...} protocol lines
//   emu.addEventListener('bin',  e => ...);   // display/audio binary frames
//
// Every method here maps to an existing worker op and, through it, to a real wasm
// export. There is no engine-free state: calls the current module cannot answer
// resolve to null / {ok:false} rather than invented values.

// Stable load-kind numbers (wasm/src/lib.rs + esp-soc/src/load.rs LoadKind).
export const KINDS = Object.freeze({
  rom: 0, bootloader: 1, ptable: 2, app: 3, elf: 4, flash: 5, script: 6, picture: 7, sdcard: 8,
});
// Coprocessor images (the P4's C6) carry the same 0x100 kind bit the CLI/manifest uses.
const COPROC_BIT = 0x100;
// Coprocessor flash offsets carry bit 31 so load_at routes to the C6's flash space.
const COPROC_FLASH_BIT = 0x80000000;

const DEFAULT_WORKER_URL = new URL('./wasm/worker.js', import.meta.url);
const DEFAULT_WASM_URL = new URL('./wasm/esp32sim.wasm', import.meta.url);
const DEFAULT_FW_BASE = new URL('./wasm/fw/', import.meta.url);

function resolveKind(kind) {
  if (typeof kind === 'number') return kind;
  if (typeof kind === 'string' && kind.startsWith('c6:')) {
    return (KINDS[kind.slice(3)] ?? Number(kind.slice(3))) | COPROC_BIT;
  }
  return KINDS[kind] ?? Number(kind);
}

// The mask ROM ELF the checkout/host ships for the chip a board name implies — the same
// table the deleted web/emu.js used (tools/fetch-rom-elfs.sh lays these next to manifests).
export function romForBoard(board) {
  const b = String(board || '');
  if (b === 'esp32c3' || b === 'c3') return 'esp32c3_rev3_rom.elf';
  if (b === 'esp32p4' || b === 'p4') return 'esp32p4_rev0_rom.elf';
  if (b === 'esp32p4-rev3' || b === 'p4-rev3' || b === 'waveshare-p4-lcd35' || b.includes('+c6')) return 'esp32p4_rev300_rom.elf';
  if (/^(esp32s31|s31|mosaico|coreboard1|esp-mosaico)$/.test(b)) return 'esp32s31_rev0_rom.elf';
  if (/c6/.test(b)) return 'esp32c6_rev0_rom.elf';
  if (/^(esp32|esp32dev.*|ttgo-tdisplay|tdisplay|cyd|esp32-2432s028|ulanzi-tc001|tc001|ai-thinker-cam|esp32cam)$/.test(b)) return 'esp32_rev300_rom.elf';
  return 'esp32s3_rev0_rom.elf';
}

export class EmuClient extends EventTarget {
  constructor({ workerUrl = DEFAULT_WORKER_URL, wasmUrl = DEFAULT_WASM_URL } = {}) {
    super();
    this.workerUrl = workerUrl;
    this.wasmUrl = wasmUrl;
    this.worker = new Worker(workerUrl, { type: 'module' });
    this.seq = 0;
    this.pending = new Map();
    this.ready = false;
    this.created = false;
    this.emuPtr = 0;
    this.running = false;
    this.worker.onmessage = (ev) => this._on(ev.data);
    this.worker.onerror = (ev) => this._emit('error', { message: ev.message, filename: ev.filename, lineno: ev.lineno });
  }

  _emit(type, detail) { this.dispatchEvent(new CustomEvent(type, { detail })); }

  _on(m) {
    if (!m || typeof m !== 'object') return;
    // Id-correlated request replies win before generic events.
    if (m.id != null && this.pending.has(m.id)) {
      const p = this.pending.get(m.id);
      this.pending.delete(m.id);
      clearTimeout(p.timer);
      p.resolve(m);
    }
    if (m.ready) { this.ready = true; this._emit('ready', m); return; }
    if (m.created !== undefined) { this.created = !!m.created; this.emuPtr = m.ptr || 0; this._emit('created', m); return; }
    if (m.loaded !== undefined) { this._emit('loaded', m); return; }
    if (m.started !== undefined) { this.running = !!m.started; this._emit('started', m); return; }
    if (m.stopped !== undefined) { this.running = false; this._emit('stopped', m); return; }
    if (m.pace) { this._emit('pace', m.pace); return; }
    if (m.bin) { this._emit('bin', m.bin); return; }
    if (m.log !== undefined) { this._emit('log', m.log); return; }
    if (m.text !== undefined) {
      this._emit('text', m.text);
      try { const j = JSON.parse(m.text); if (j && typeof j === 'object') this._emit('json', j); } catch { /* raw console line */ }
      return;
    }
    // Everything else (ble, radio154, can, netStat, touchTrace, …) is emitted by its key.
    this._emit('message', m);
  }

  // Send an id-tagged op and await the matching reply message.
  request(replyKeys, msg, timeoutMs = 8000) {
    const id = ++this.seq;
    const keys = Array.isArray(replyKeys) ? replyKeys : [replyKeys];
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`worker op ${msg.op} timed out`));
      }, timeoutMs);
      // The worker echoes `id` on the reply; _on resolves by id regardless of key.
      this.pending.set(id, { resolve, reject, timer, keys });
      this.worker.postMessage({ ...msg, id });
    });
  }

  // Wait for the next event of `type` satisfying `test` (one-shot).
  once(type, test = () => true, timeoutMs = 60000) {
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => { this.removeEventListener(type, h); reject(new Error(`timeout waiting for ${type}`)); }, timeoutMs);
      const h = (ev) => { if (test(ev.detail)) { clearTimeout(timer); this.removeEventListener(type, h); resolve(ev.detail); } };
      this.addEventListener(type, h);
    });
  }

  post(msg, transfer) { this.worker.postMessage(msg, transfer || []); }

  // ---- lifecycle -------------------------------------------------------------
  async init(wasmUrl = this.wasmUrl) {
    if (this.ready) return;
    const res = await fetch(wasmUrl, { cache: 'no-cache' });
    if (!res.ok) throw new Error(`wasm fetch ${wasmUrl}: HTTP ${res.status}`);
    const buf = await res.arrayBuffer();
    const ready = this.once('ready', () => true, 60000);
    this.post({ op: 'init', wasm: buf }, [buf]);
    await ready;
  }

  async create(cfg = {}) {
    const created = this.once('created', (d) => d.created !== undefined, 30000);
    this.post({
      op: 'create',
      board: cfg.board || 'none',
      flash_mb: cfg.flash_mb | 0 || 4,
      psram_mb: cfg.psram_mb | 0 || 0,
      jit: cfg.jit === false ? false : true,
      imuMotion: cfg.imuMotion | 0,
      smoothDisplay: !!cfg.smoothDisplay,
      mac: cfg.mac,
      console: cfg.console,
      experiments: cfg.experiments,
    });
    const m = await created;
    return !!m.created;
  }

  // kind: numeric LoadKind or a manifest kind string ("app", "c6:app", …).
  async load(kind, data, at) {
    const loaded = this.once('loaded', () => true, 60000);
    const k = resolveKind(kind);
    const copy = data instanceof ArrayBuffer ? data : data.buffer;
    if (at === undefined) this.post({ op: 'load', kind: k, data: copy }, [copy]);
    else this.post({ op: 'load', at: at >>> 0, data: copy }, [copy]);
    const m = await loaded;
    if (!m.ok) throw new Error(`load failed (${typeof kind === 'string' ? kind : k}${at !== undefined ? ' @0x' + at.toString(16) : ''})`);
    return m;
  }

  stub(spec) { this.post({ op: 'stub', spec }); }
  wifi(spec, netmon = false) { this.post({ op: 'wifi', spec, netmon }); }

  async start(appDirect = false) {
    const started = this.once('started', () => true, 30000);
    this.post({ op: 'start', appDirect: !!appDirect });
    const m = await started;
    if (!m.started) throw new Error(m.error || 'boot failed');
    return m;
  }

  stop() { this.post({ op: 'stop' }); this.running = false; }

  // ---- serial / input --------------------------------------------------------
  sendText(data) { this.post({ op: 'text', data }); }
  sendJson(obj) { this.sendText(JSON.stringify(obj)); }
  sendBin(data) {
    const buf = data instanceof ArrayBuffer ? data : data.buffer.slice(data.byteOffset, data.byteOffset + data.byteLength);
    this.post({ op: 'bin', data: buf }, [buf]);
  }
  serialLine(line, src) { this.sendJson(src ? { t: 'serial', src, line } : { t: 'serial', line }); }
  touch(x, y, down) { this.sendJson({ t: 'touch', x: x | 0, y: y | 0, down: down ? 1 : 0 }); }

  // ---- console source (export esp32sim_set_console: both|uart0|usb) ---------
  async setConsole(mode) {
    const m = await this.request('consoleDone', { op: 'console', mode });
    return !!m.ok;
  }

  // ---- scalar state / time ---------------------------------------------------
  async query() { return (await this.request('query', { op: 'query' })).q; }
  // Emulated microseconds from cycles/cpu_hz; null before the machine exists.
  async emulatedUs() { const q = await this.query(); return q ? q.emuUs : null; }

  // ---- GPIO pad bridge (esp32sim_bridge_gpio_*) ------------------------------
  async gpioGrid(max = 64) { const m = await this.request('gpioGrid', { op: 'gpio-grid', max }); return m; }
  async gpioGet(pin) { const m = await this.request('gpioGet', { op: 'gpio-get', pin }); return m.state; }
  async gpioSet(pin, level) { return (await this.request('gpioDone', { op: 'gpio-set', pin, level: level ? 1 : 0 })).ok; }
  async gpioRelease(pin) { return (await this.request('gpioDone', { op: 'gpio-release', pin })).ok; }

  // ---- host wasm linear-memory read (NOT guest address space) ----------------
  async memRead(addr, len = 256) {
    const m = await this.request('memDump', { op: 'mem-read', addr, len });
    if (m.error) throw new Error(m.error);
    return { addr: m.addr, bytes: new Uint8Array(m.bytes) };
  }

  async boardReport() { return (await this.request('boardReport', { op: 'board-report' })).text; }
  async jitStats() { return (await this.request('jitStats', { op: 'stats' })).stats; }

  // ---- network/link controls with real exports -------------------------------
  // NAT host relay switch (flags: bit0 enable, bit1 host DNS, bit2 host SNTP).
  async natRelay(flags = 1) { return (await this.request('relayDone', { op: 'nat-relay', flags })).ok; }
  // Wired Ethernet host relay + PHY cable link (classic ESP32/S31 EMAC boards).
  async ethernetRelay(on) { return (await this.request('relayDone', { op: 'eth-relay', on })).ok; }
  async ethernetPhyLink(up) { return (await this.request('relayDone', { op: 'eth-link', up })).ok; }

  terminate() { try { this.worker.terminate(); } catch { /* already gone */ } }
}

// ---- manifest boot (web/wasm/fw/<name>.json), mirroring the deleted web/emu.js flow ----

export async function fetchManifest(name, fwBase = DEFAULT_FW_BASE) {
  const url = new URL(`${name}.json`, fwBase);
  const res = await fetch(url, { cache: 'no-cache' });
  if (!res.ok) throw new Error(`manifest ${name}.json: HTTP ${res.status}`);
  return res.json();
}

// Fetch every file a manifest names into [kind, ArrayBuffer, at?] tuples.
export async function manifestFiles(man, fwBase = DEFAULT_FW_BASE) {
  const files = [];
  const get = async (u) => {
    const r = await fetch(new URL(u, fwBase), { cache: 'no-cache' });
    if (!r.ok) throw new Error(`${u}: HTTP ${r.status}`);
    return r.arrayBuffer();
  };
  for (const [kind, url] of Object.entries(man.files || {})) {
    for (const u of [].concat(url)) files.push([kind, await get(u)]);
  }
  // flash_at: { "0x610000": "data.bin" } — raw bytes at a flash offset.
  for (const [off, u] of Object.entries(man.flash_at || {})) {
    files.push(['flash', await get(u), parseInt(off, 16) >>> 0]);
  }
  // coproc: the P4's C6 companion images — c6:<kind> load bit, and bit31 flash routing.
  for (const [kind, u] of Object.entries((man.coproc || {}).files || {})) {
    for (const x of [].concat(u)) files.push([`c6:${kind}`, await get(x)]);
  }
  for (const [off, u] of Object.entries((man.coproc || {}).flash_at || {})) {
    files.push(['flash', await get(u), (parseInt(off, 16) | COPROC_FLASH_BIT) >>> 0]);
  }
  return files;
}

// Create + load + start from an already-fetched file tuple list.
export async function bootConfig(emu, cfg, files) {
  const ok = await emu.create(cfg);
  if (!ok) throw new Error(`esp32sim_new returned 0 for board "${cfg.board}" (bad board name or memory size)`);
  // Load in manifest order; each load is awaited so transfer buffers stay alive.
  for (const [kind, data, at] of files) await emu.load(kind, data, at);
  for (const spec of cfg.stubs || []) emu.stub(spec);
  if (cfg.wifi) emu.wifi([].concat(cfg.wifi).join('\n'), !!cfg.netmon);
  return emu.start(!!cfg.appDirect);
}

// One-call manifest boot. Returns the manifest (for titles/captions).
export async function bootManifest(emu, name, { fwBase = DEFAULT_FW_BASE, onStatus } = {}) {
  const say = (s) => { try { onStatus?.(s); } catch { /* noop */ } };
  say(`fetching manifest ${name}…`);
  const man = await fetchManifest(name, fwBase);
  say('fetching firmware images…');
  const files = await manifestFiles(man, fwBase);
  const cfg = {
    board: man.board || 'none',
    flash_mb: man.flash_mb || 8,
    psram_mb: man.psram_mb ?? 2,
    wifi: man.wifi,
    stubs: man.stubs || [],
    appDirect: !!man.app_direct,
    imuMotion: man.imu_motion | 0,
    console: man.console || undefined,
    netmon: !!man.netmon,
  };
  say(`booting ${name} on ${cfg.board}…`);
  await bootConfig(emu, cfg, files);
  say('running');
  return man;
}
