import { createJitHost } from './jit.mjs';
import { createPacing } from './pacing.mjs';
import { applyExperiments } from './experiments.mjs';
let pacing = createPacing();
// Optional host-stage diagnostics. Run entry is not controller consumption;
// framebuffer output is not physical panel scanout. Epoch times match the page.
let traceEnabled = false, pendingInputTrace = [];
const traceNow = () => performance.timeOrigin + performance.now();
// esp32sim in a Web Worker: owns the wasm instance, paces it to wall time, and relays the UI
// protocol (docs/web-ui.md) to the page as postMessage — text as strings, binary as ArrayBuffers.
let CPU_HZ = 240e6;   // replaced from the module once an emulator exists: the C3 runs at 160 MHz
let wasm = null, emu = 0, running = false, t0 = 0, resyncs = 0, lastStat = { wall: 0, insns: 0, cycles: 0 };
let net = 0, netNodes = 0, netT0 = 0;   // a network of motes: several emulators on one medium
const enc = new TextEncoder(), dec = new TextDecoder();
const mem = () => new Uint8Array(wasm.memory.buffer);
function put(bytes) { const p = wasm.esp32sim_alloc(bytes.length); mem().set(bytes, p); return p; }
function withBytes(bytes, f) { const p = put(bytes); try { return f(p, bytes.length); } finally { wasm.esp32sim_free(p, bytes.length); } }
const blockJit = createJitHost(() => wasm);
let experiments = [], setupError = null, smoothDisplay = false, imuMotion = 0;
let frameAck = false, framesInFlight = 0, pendingFrame = null;
// Aggregated JIT/block counters (docs/wasm.md `esp32sim_jit_stats` order, summed over
// all cores): field names in ABI order. Read on demand by the `stats` op below; a
// module without the export (or no emulator) reads null, never a guessed zero row.
const JIT_STATS_FIELDS = ['jit_enabled', 'blocks_built', 'block_flushes', 'blocks_compiled',
  'resident_blocks', 'translated_instructions', 'jit_retired_instructions',
  'interpreted_instructions', 'fallbacks', 'cache_hits', 'code_bytes', 'fused_loop_fires',
  'insn_count'];
function readJitStats() {
  if (!emu || !wasm || typeof wasm.esp32sim_jit_stats !== 'function') return null;
  const p = wasm.esp32sim_alloc(JIT_STATS_FIELDS.length * 8);
  if (!p) return null;
  try {
    const n = wasm.esp32sim_jit_stats(emu, p, JIT_STATS_FIELDS.length);
    const dv = new DataView(mem().buffer, p, 8 * n);
    const fields = {};
    for (let i = 0; i < n; i++) fields[JIT_STATS_FIELDS[i]] = Number(dv.getBigUint64(i * 8, true));
    return fields;
  } finally { wasm.esp32sim_free(p, JIT_STATS_FIELDS.length * 8); }
}
// Read a board's `report()` text (sensor/board-specific JSON-ish status); null when the
// module lacks the export or there is no emulator.
function readBoardReport() {
  if (!emu || !wasm.esp32sim_board_report) return null;
  const cap = 16384, p = wasm.esp32sim_alloc(cap);
  if (!p) return null;
  try { const n = wasm.esp32sim_board_report(emu, p, cap); return dec.decode(mem().subarray(p, p + n)); }
  finally { wasm.esp32sim_free(p, cap); }
}
// The virtual BLE controller (`ble-virtual`): its [ble] lines go to the page as { ble }. `bleLink` is
// the peer's link as those lines told it (`connected …` up, `disconnected` down).
let bleVirtual = false, bleLink = false;
const imports = { env: { ...blockJit.imports, host_log: (p, n) => postMessage({ log: dec.decode(mem().subarray(p, p + n)) }) } };

function drainBle() {
  for (let len; (len = wasm.esp32sim_ble_virtual_take(emu));) {
    const p = wasm.esp32sim_ble_ptr(emu), line = dec.decode(mem().subarray(p, p + len));
    const event = line.replace(/^t=\S+\s+/, '');
    if (event.startsWith('connected ')) bleLink = true; else if (event === 'disconnected') bleLink = false;
    postMessage({ ble: line });
  }
}
// The C6's 802.15.4 radio (docs/wasm.md): frames the guest starts sending (guest TX and
// hardware ACKs, PSDU without FCS) are posted as { radio154, radio154Ch } after each run
// slice, and { op: 'radio154', data, rssi, lqi, ch } puts one PSDU on that air, answered
// by { radio154Done: id, ok, rc }: rc 0 taken, 1 no such radio, 2 a bad frame, 3 offered
// but the radio did not take it (not listening, filtered — normal on a real medium, so
// not logged), 4 the frame is on another channel (likewise only in the answer). `ch`
// omitted or 0 is any channel. Draining is always on, as the guest's TX queue is.
function drainRadio154() {
  if (!emu || !wasm.esp32sim_radio154_take) return;
  const n = wasm.esp32sim_radio154_take(emu);
  for (let i = 0; i < n; i++) {
    const p = wasm.esp32sim_radio154_ptr(emu, i), len = wasm.esp32sim_radio154_len(emu, i);
    const buf = new ArrayBuffer(len);
    new Uint8Array(buf).set(mem().subarray(p, p + len));
    const ch = wasm.esp32sim_radio154_chan ? wasm.esp32sim_radio154_chan(emu, i) : 0;
    postMessage({ radio154: buf, radio154Ch: ch }, [buf]);
  }
}
// The guest's TWAI/CAN controllers (docs/wasm.md): frames a controller starts sending are
// posted as { can: [{ ctrl, id, ext, rtr, fd, brs, len, data }] } after each run slice
// (data is the payload byte array, len its length), and { op: 'can', id, ctrl, canId,
// flags, data } puts one frame on that controller's bus, answered by
// { canDone: id, ok, rc }: rc 0 taken, 1 no such controller, 2 a bad frame (over-length,
// identifier out of range, or an FD frame on a classic controller), 3 offered but the
// controller did not take it (in reset mode, filtered, or RX FIFO full — likewise not
// logged). flags: 1 extended ID, 2 remote frame, 4 CAN FD, 8 bit-rate switch; the
// booleans ext/rtr/fd/brs are accepted instead of flags. ctrl defaults to 0.
function drainCan() {
  if (!emu || !wasm.esp32sim_can_take) return;
  const n = wasm.esp32sim_can_take(emu);
  if (!n) return;
  const frames = [];
  for (let i = 0; i < n; i++) {
    const p = wasm.esp32sim_can_ptr(emu, i), len = wasm.esp32sim_can_len(emu, i);
    const flags = wasm.esp32sim_can_flags(emu, i);
    frames.push({
      ctrl: wasm.esp32sim_can_ctrl(emu, i),
      id: wasm.esp32sim_can_id(emu, i),
      ext: !!(flags & 1), rtr: !!(flags & 2), fd: !!(flags & 4), brs: !!(flags & 8),
      len,
      data: [...mem().subarray(p, p + len)],
    });
  }
  postMessage({ can: frames });
}
// The enterprise access point's EAP pass-through (docs/wasm.md, "WPA3 and Wi-Fi
// Enterprise"): EAP packets from the station are posted as { radiusEap } after each run
// slice while the relay is on; { op: 'wifi-radius-rx', data } hands one of the host's
// answers back, and { op: 'wifi-radius-pmk', data } delivers the PMK/MSK from its
// Access-Accept. The gateway outside speaks RADIUS; the emulator never sees the secret.
function drainRadiusEap() {
  if (!emu || !wasm.esp32sim_wifi_radius_take) return;
  const n = wasm.esp32sim_wifi_radius_take(emu);
  for (let i = 0; i < n; i++) {
    const p = wasm.esp32sim_wifi_radius_ptr(emu, i), len = wasm.esp32sim_wifi_radius_len(emu, i);
    const buf = new ArrayBuffer(len);
    new Uint8Array(buf).set(mem().subarray(p, p + len));
    postMessage({ radiusEap: buf }, [buf]);
  }
}
function drain() {
  if (bleVirtual) drainBle();
  drainRadio154();
  drainCan();
  drainRadiusEap();
  const n = wasm.esp32sim_out_take(emu);
  for (let i = 0; i < n; i++) {
    const kind = wasm.esp32sim_out_kind(emu, i), p = wasm.esp32sim_out_ptr(emu, i), len = wasm.esp32sim_out_len(emu, i);
    if (kind === 1) postMessage({ text: dec.decode(mem().subarray(p, p + len)) });
    else {
      const display = mem()[p] === 1;
      // Backpressure is opt-in: legacy consumers need not acknowledge frames. A page
      // that has not handled its last two frames gets only the newest retained frame.
      const frameTrace = traceEnabled && display
        ? { stage: 'worker-frame', atMs: traceNow(), cycles: wasm.esp32sim_cycles(emu) } : undefined;
      if (frameAck && display && framesInFlight >= 2) { pendingFrame = { bin: mem().slice(p, p + len).buffer, frameTrace, ack: true }; continue; }
      const buf = new ArrayBuffer(len);
      new Uint8Array(buf).set(mem().subarray(p, p + len));
      if (frameAck && display) { framesInFlight++; pendingFrame = null; }
      postMessage({ bin: buf, frameTrace, ack: frameAck && display }, [buf]);
    }
  }
}

function loop() {
  if (!running) return;
  const now = performance.now();
  let cur = wasm.esp32sim_cycles(emu);
  let target = (now - t0) / 1000 * CPU_HZ;
  if (target - cur > CPU_HZ * 0.5) { t0 = now - cur / CPU_HZ * 1000; target = cur + CPU_HZ * 0.02; resyncs++; }   // hopelessly behind: skip, don't burst
  const turnMs = pacing.turnMs(now);
  while (cur < target) {
    const before = performance.now();
    const remaining = pacing.sliceCycles(target - cur, turnMs - (before - now), now);
    const previous = cur;
    const inputTraceIds = pendingInputTrace;
    if (inputTraceIds.length) { postMessage({ touchTrace: { stage: 'run-entry', ids: inputTraceIds, atMs: traceNow(), cycles: cur } }); pendingInputTrace = []; }
    const rc = wasm.esp32sim_run(emu, remaining, Date.now());
    cur = wasm.esp32sim_cycles(emu);
    if (inputTraceIds.length) postMessage({ touchTrace: { stage: 'run-exit', ids: inputTraceIds, atMs: traceNow(), cycles: cur } });
    pacing.observe(cur - previous, performance.now() - before);
    drain();
    if (rc !== 0) { running = false; postMessage({ stopped: rc }); return; }
    if (performance.now() - now >= turnMs) break;                       // let messages flow, come back
  }
  const aheadMs = cur / CPU_HZ * 1000 - (performance.now() - t0);
  const wall = performance.now();
  if (wall - lastStat.wall > 1000) {
    const insns = wasm.esp32sim_insns(emu);
    // Emulated seconds per wall second over the window. Unlike `behind`, a resync does not reset it.
    const speed = Math.max(0, cur - lastStat.cycles) / CPU_HZ / ((wall - lastStat.wall) / 1000);
    // Emulated time derived from the same cycle counter the pace uses (no separate ABI):
    // emuUs is the integer-microsecond form the page's emulated_us() wrapper returns.
    const emuSec = cur / CPU_HZ;
    postMessage({ pace: { behind: Math.max(0, -aheadMs / 1000), resyncs, speed, mips: Math.max(0, (insns - lastStat.insns)) / (wall - lastStat.wall) / 1000, emuSec, emuUs: Math.round(emuSec * 1e6), cycles: cur, insns } });
    lastStat = { wall, insns, cycles: cur };
  }
  // Only yield immediately when this turn left catch-up work unfinished. Once we reach
  // its target, sleep even if running the guest has put us slightly behind wall time.
  // MessageChannel avoids the nested timer clamp during expensive interactive turns.
  if (cur < target) yieldPort.postMessage(0);
  else setTimeout(loop, Math.max(1, Math.min(20, aheadMs)));
}
const yieldChannel = typeof MessageChannel === 'function' ? new MessageChannel() : null;
const yieldPort = yieldChannel ? yieldChannel.port2 : { postMessage: () => setTimeout(loop, 0) };
if (yieldChannel) yieldChannel.port1.onmessage = loop;

// A network runs on its own clock: network time in nanoseconds paced to the wall clock, with
// each node's console and LED drained per turn. The medium and the stepping are in the module
// (esp32c6::net) — this only says how far to run and relays what came out.
function netLoop() {
  if (!running) return;
  const now = performance.now();
  const targetNs = (now - netT0) * 1e6;
  const curNs = wasm.esp32sim_net_now_ns(net);
  if (targetNs - curNs > 5e8) { netT0 = now - curNs / 1e6; resyncs++; }   // hopelessly behind: skip
  const turnStart = performance.now();
  while (wasm.esp32sim_net_now_ns(net) < targetNs) {
    wasm.esp32sim_net_run(net, Math.min(targetNs, wasm.esp32sim_net_now_ns(net) + 5e6));   // 5 ms of network time
    if (performance.now() - turnStart >= 12) break;
  }
  const stats = [];
  for (let i = 0; i < netNodes; i++) {
    const len = wasm.esp32sim_net_console_take(net, i);
    if (len) { const p = wasm.esp32sim_net_console_ptr(net); postMessage({ netText: { node: i, data: dec.decode(mem().subarray(p, p + len)) } }); }
    stats.push({ tx: wasm.esp32sim_net_stat(net, i, 0), rx: wasm.esp32sim_net_stat(net, i, 1),
                 dropped: wasm.esp32sim_net_stat(net, i, 2), ns: wasm.esp32sim_net_stat(net, i, 3),
                 led: wasm.esp32sim_net_stat(net, i, 4), halted: wasm.esp32sim_net_stat(net, i, 6) !== 0 });
  }
  const wall = performance.now();
  if (wall - lastStat.wall > 500) {
    // `t` is the protocol's message type, so the network clock travels as `sec`
    postMessage({ netStat: { sec: wasm.esp32sim_net_now_ns(net) / 1e9, nodes: stats, resyncs,
                             behind: Math.max(0, (targetNs - wasm.esp32sim_net_now_ns(net)) / 1e9) } });
    lastStat = { wall, insns: 0 };
  }
  setTimeout(netLoop, 5);
}

onmessage = async (ev) => {
  const m = ev.data;
  try {
    if (m.op === 'frame-ack') {
      if (!frameAck) return;
      framesInFlight = Math.max(0, framesInFlight - 1);
      if (pendingFrame && framesInFlight < 2) { const message = pendingFrame; pendingFrame = null; framesInFlight++; postMessage(message, [message.bin]); }
      return;
    }
    if (m.op === 'init') { bleVirtual = bleLink = false; frameAck = m.frameAck === true; traceEnabled = !!m.touchTrace; const r = await WebAssembly.instantiate(m.wasm, imports); wasm = r.instance.exports;  postMessage({ ready: true }); }
    else if (m.op === 'create') {
      running = false;
      // Keep credits for already posted frames until their ACKs arrive, but never send
      // a retained frame from the emulator being replaced.
      pendingFrame = null;
      pacing = createPacing();
      pendingInputTrace = [];
      if (emu) { wasm.esp32sim_delete(emu); emu = 0; }
      emu = withBytes(enc.encode(m.board), (p, n) => wasm.esp32sim_new(p, n, m.flash_mb | 0, m.psram_mb | 0));
      if (emu !== 0) wasm.esp32sim_set_jit(emu, m.jit === false ? 0 : 1);
      setupError = null;
      experiments = m.experiments === undefined ? [] : m.experiments;
      // Optional factory MAC and console source choice, both before load/boot: `mac` is
      // "aa:bb:cc:dd:ee:ff" (esp32sim_set_mac), `console` is both|uart0|usb
      // (esp32sim_set_console; default both, every tagged source as before).
      if (emu !== 0 && m.mac !== undefined && wasm.esp32sim_set_mac) {
        const hex = String(m.mac).replace(/[:-]/g, '');
        if (/^[0-9a-fA-F]{12}$/.test(hex)) { const b = Uint8Array.from({ length: 6 }, (_, i) => parseInt(hex.substr(i * 2, 2), 16)); withBytes(b, (p, n) => wasm.esp32sim_set_mac(emu, p, n)); }
        else setupError ||= 'invalid mac: ' + m.mac;
      }
      if (emu !== 0 && m.console !== undefined && wasm.esp32sim_set_console) {
        const mode = { both: 0, uart0: 1, usb: 2 }[m.console];
        if (mode === undefined || wasm.esp32sim_set_console(emu, mode) !== 0) setupError ||= 'invalid console: ' + m.console;
      }
      smoothDisplay = m.smoothDisplay === true;
      imuMotion = m.imuMotion | 0;
      bleVirtual = bleLink = false;
      if (emu !== 0 && wasm.esp32sim_cpu_hz) CPU_HZ = wasm.esp32sim_cpu_hz(emu);
      postMessage({ created: emu !== 0, ptr: emu });
    }
    else if (m.op === 'load') { const rc = withBytes(new Uint8Array(m.data), (p, n) => m.at !== undefined ? wasm.esp32sim_load_at(emu, m.at >>> 0, p, n) : wasm.esp32sim_load(emu, m.kind, p, n)); postMessage({ loaded: m.at !== undefined ? 'at' + m.at : m.kind, ok: rc === 0 }); }
    else if (m.op === 'stub') { if (withBytes(enc.encode(m.spec), (p, n) => wasm.esp32sim_stub_spec(emu, p, n)) !== 0) setupError ||= 'invalid stub: ' + m.spec; }
    else if (m.op === 'wifi') {
      if (withBytes(enc.encode(m.spec), (p, n) => wasm.esp32sim_wifi(emu, p, n)) !== 0) setupError ||= 'invalid WiFi configuration (see console)';
      // the Network panel: the station's frames as type-5 messages (a module without the export has none)
      else if (m.netmon && wasm.esp32sim_netmon) wasm.esp32sim_netmon(emu);
    }
    // The virtual BLE controller and its peer (docs/wasm.md): enabled from the application ELF before
    // boot; `ble` gives the peer one command and answers { bleDone: id, ok }, the reason on `log`.
    else if (m.op === 'ble-virtual') {
      if (!emu) setupError ||= 'no emulator for the virtual BLE controller';
      else if (withBytes(new Uint8Array(m.elf), (p, n) => wasm.esp32sim_ble_virtual(emu, p, n)) !== 0) setupError ||= 'cannot enable the virtual BLE controller (see console)';
      else bleVirtual = true;
    }
    else if (m.op === 'ble') {
      // Only a running guest answers. Without a link only `connect` (and `disconnect`, which the peer
      // refuses then) goes in: the peer would queue anything else for the next link, ahead of that
      // link's `connect`, which would then never run. What the command produced at once (a write
      // command's line, a refusal's reason) goes out before the answer.
      const command = String(m.command).trim();
      let ok = false;
      if (!emu || !bleVirtual || !running) postMessage({ log: `[worker] ble: "${command}" refused: the emulator is not running` });
      else if (!bleLink && command !== 'connect' && command !== 'disconnect') postMessage({ log: `[worker] ble: "${command}" refused: no link` });
      else { ok = withBytes(enc.encode(command), (p, n) => wasm.esp32sim_ble_virtual_command(emu, p, n)) === 0; drainBle(); }
      postMessage({ bleDone: m.id, ok });
    }
    else if (m.op === 'wifi-nearby') { if (withBytes(enc.encode(m.spec), (p, n) => wasm.esp32sim_wifi_nearby(emu, p, n)) !== 0) setupError ||= 'invalid networks around the station (see console)'; }
    // The virtual station on the guest's own access point (docs/wasm.md, "Reaching the
    // firmware's own access point"): answered { wifiStaDone: id, ok } in the ble style, the
    // reason on `log` (from the ABI's host_log, or here for a module with no such export).
    else if (m.op === 'wifi-sta') {
      let ok = false;
      if (!emu || !wasm.esp32sim_wifi_sta) postMessage({ log: '[worker] wifi-sta: no emulator with a virtual station' });
      else ok = withBytes(enc.encode(String(m.spec ?? '')), (p, n) => wasm.esp32sim_wifi_sta(emu, p, n)) === 0;
      postMessage({ wifiStaDone: m.id, ok });
    }
    // The enterprise access point's RADIUS relay (docs/wasm.md, "WPA3 and Wi-Fi
    // Enterprise"): 'wifi-radius' switches it (spec as esp32sim_wifi_radius takes it),
    // 'wifi-radius-rx' hands one EAP packet from the host's endpoint to the station,
    // 'wifi-radius-pmk' delivers the PMK (32 bytes) or MSK (64) from an Access-Accept.
    // Answered { wifiRadiusDone / wifiRadiusRxDone / wifiRadiusPmkDone: id, ok, rc }.
    else if (m.op === 'wifi-radius') {
      let ok = false;
      if (!emu || !wasm.esp32sim_wifi_radius) postMessage({ log: '[worker] wifi-radius: no emulator or no such export' });
      else ok = withBytes(enc.encode(String(m.spec ?? '')), (p, n) => wasm.esp32sim_wifi_radius(emu, p, n)) === 0;
      postMessage({ wifiRadiusDone: m.id, ok });
    }
    else if (m.op === 'wifi-radius-rx') {
      let rc = 1;
      if (!emu || !wasm.esp32sim_wifi_radius_receive) postMessage({ log: '[worker] wifi-radius-rx: no emulator or no such export' });
      else rc = withBytes(new Uint8Array(m.data), (p, n) => wasm.esp32sim_wifi_radius_receive(emu, p, n));
      postMessage({ wifiRadiusRxDone: m.id, ok: rc === 0, rc });
    }
    else if (m.op === 'wifi-radius-pmk') {
      let rc = 1;
      if (!emu || !wasm.esp32sim_wifi_radius_pmk) postMessage({ log: '[worker] wifi-radius-pmk: no emulator or no such export' });
      else rc = withBytes(new Uint8Array(m.data), (p, n) => wasm.esp32sim_wifi_radius_pmk(emu, p, n));
      postMessage({ wifiRadiusPmkDone: m.id, ok: rc === 0, rc });
    }
    // Console source shown on the page (both|uart0|usb), esp32sim_set_console; answered
    // { consoleDone: id, ok } in the ble style. Default (never called) is both, as before.
    else if (m.op === 'console') {
      const mode = { both: 0, uart0: 1, usb: 2 }[m.mode];
      let ok = false;
      if (!emu || !wasm.esp32sim_set_console || mode === undefined) postMessage({ log: '[worker] console: no emulator or bad mode' });
      else ok = wasm.esp32sim_set_console(emu, mode) === 0;
      postMessage({ consoleDone: m.id, ok });
    }
    // ---- standalone workbench debug/control ops (all optional-export guarded) ----
    // One-shot scalar snapshot: cycles/insns/cpu_hz and the derived emulated time.
    else if (m.op === 'query') {
      let q = null;
      if (emu) {
        const hz = wasm.esp32sim_cpu_hz ? wasm.esp32sim_cpu_hz(emu) : CPU_HZ;
        const cycles = wasm.esp32sim_cycles(emu);
        q = { cycles, insns: wasm.esp32sim_insns(emu), cpuHz: hz, emuSec: cycles / hz, emuUs: Math.round(cycles / hz * 1e6), running };
      }
      postMessage({ query: true, id: m.id, q });
    }
    // Full GPIO pad state for pins 0..max-1 in one crossing (esp32sim_bridge_gpio_get:
    // bit0 in, bit1 out latch, bit2 OE, bit3 pull-up, bit4 pull-down; -1 unsupported).
    else if (m.op === 'gpio-grid') {
      const max = Math.max(1, Math.min(256, m.max | 0 || 64));
      let states = null, error = '';
      if (!emu) error = 'no emulator';
      else if (!wasm.esp32sim_bridge_gpio_get) error = 'module has no esp32sim_bridge_gpio_get export';
      else { states = []; for (let pin = 0; pin < max; pin++) states.push(wasm.esp32sim_bridge_gpio_get(emu, pin)); }
      postMessage({ gpioGrid: true, id: m.id, states, error });
    }
    else if (m.op === 'gpio-get') {
      let state = null, rc = 1;
      if (emu && wasm.esp32sim_bridge_gpio_get) { state = wasm.esp32sim_bridge_gpio_get(emu, m.pin | 0); rc = state < 0 ? 1 : 0; }
      postMessage({ gpioGet: true, id: m.id, pin: m.pin | 0, state, rc });
    }
    // Host-driven pad level (direct, non-inverted) and release of that drive. The same
    // bus input the page's JSON {t:'gpio'} message reaches; the export returns 0/1.
    else if (m.op === 'gpio-set') {
      let rc = 1;
      if (emu && wasm.esp32sim_bridge_gpio_set) rc = wasm.esp32sim_bridge_gpio_set(emu, m.pin | 0, m.level ? 1 : 0);
      postMessage({ gpioDone: true, id: m.id, op: 'set', pin: m.pin | 0, level: m.level ? 1 : 0, rc, ok: rc === 0 });
    }
    else if (m.op === 'gpio-release') {
      let rc = 1;
      if (emu && wasm.esp32sim_bridge_gpio_release) rc = wasm.esp32sim_bridge_gpio_release(emu, m.pin | 0);
      postMessage({ gpioDone: true, id: m.id, op: 'release', pin: m.pin | 0, rc, ok: rc === 0 });
    }
    // Read a range of the module's OWN WebAssembly linear memory (the `memory` export).
    // This is host-side wasm memory, not the guest's address space: no guest-physical
    // read export exists, so a guest-address hex viewer is blocked on the engine.
    else if (m.op === 'mem-read') {
      let bytes = null, error = '';
      const addr = m.addr >>> 0, len = Math.max(1, Math.min(m.len | 0 || 256, 65536));
      if (!wasm) error = 'wasm module not initialised';
      else if (addr + len > wasm.memory.buffer.byteLength) error = `0x${addr.toString(16)}+${len} is past linear memory (${wasm.memory.buffer.byteLength} bytes)`;
      else bytes = wasm.memory.buffer.slice(addr, addr + len);
      postMessage({ memDump: true, id: m.id, addr, len: bytes ? bytes.byteLength : 0, bytes, error }, bytes ? [bytes] : []);
    }
    else if (m.op === 'board-report') {
      postMessage({ boardReport: true, id: m.id, text: readBoardReport() });
    }
    // JIT/block counters on demand; null stats when the export is absent.
    else if (m.op === 'stats') {
      postMessage({ jitStats: true, id: m.id, stats: readJitStats() });
    }
    // Link/relay controls that DO have engine exports. `nat-relay` is the host side of
    // the station's NAT queue switch (flags bit0 on, bit1 host DNS, bit2 host SNTP);
    // packet take/event pumping is not wired through this worker. `eth-relay`/`eth-link`
    // drive the wired EMAC path; there is no Wi-Fi host-link export.
    else if (m.op === 'nat-relay') {
      let rc = 1;
      if (emu && wasm.esp32sim_nat_relay) rc = wasm.esp32sim_nat_relay(emu, m.flags | 0);
      postMessage({ relayDone: true, id: m.id, which: 'nat', rc, ok: rc === 0 });
    }
    else if (m.op === 'eth-relay') {
      let rc = 1;
      if (emu && wasm.esp32sim_ethernet_relay) rc = wasm.esp32sim_ethernet_relay(emu, m.on ? 1 : 0);
      postMessage({ relayDone: true, id: m.id, which: 'eth', rc, ok: rc === 0 });
    }
    else if (m.op === 'eth-link') {
      let rc = 1;
      if (emu && wasm.esp32sim_ethernet_phy_link) rc = wasm.esp32sim_ethernet_phy_link(emu, m.up ? 1 : 0);
      postMessage({ relayDone: true, id: m.id, which: 'eth-link', rc, ok: rc === 0 });
    }
    else if (m.op === 'start') {
      // Optional timing-model exports (`?timing=hw`), applied after the loads and before the first instruction.
      running = false;
      if (!emu) throw new Error('no emulator to start');
      if (setupError) throw new Error(setupError);
      applyExperiments(wasm, emu, experiments);
      if (smoothDisplay && (!wasm.esp32sim_set_smooth_display || wasm.esp32sim_set_smooth_display(emu, 1) !== 0)) throw new Error('smooth display publication is unsupported');
      // A manifest's `imu_motion`: the board's scripted handling (its IMU and magnetometers), from the first instruction.
      if (imuMotion && (!wasm.esp32sim_set_imu_motion || wasm.esp32sim_set_imu_motion(emu, imuMotion) !== 0)) throw new Error('scripted IMU motion is unsupported on this board');
      const rc = wasm.esp32sim_boot(emu, m.appDirect ? 1 : 0); if (rc === 0) { running = true; t0 = performance.now(); lastStat = { wall: t0, insns: wasm.esp32sim_insns(emu), cycles: wasm.esp32sim_cycles(emu) }; loop(); } postMessage({ started: rc === 0 }); }
    else if (m.op === 'net-create') {
      setupError = null;
      running = false;
      bleVirtual = bleLink = false;
      pendingFrame = null;
      if (net) { wasm.esp32sim_net_delete(net); net = 0; }
      if (emu) { wasm.esp32sim_delete(emu); emu = 0; }
      net = wasm.esp32sim_net_new(m.slice_ns || 0);
      netNodes = 0;
      for (const node of m.nodes) {
        const mac = (node.mac || '02:00:00:00:00:0' + (netNodes + 1)).split(':').map(h => parseInt(h, 16));
        const added = withBytes(new Uint8Array(mac), (mp) => withBytes(enc.encode(node.board || m.board || 'none'),
          (bp, bn) => wasm.esp32sim_net_add(net, mp, node.flash_mb || m.flash_mb || 2, (node.start_ms || 0) * 1e6, node.x || 0, node.y || 0, bp, bn)));
        if ((added >>> 0) === 0xffffffff) {
          wasm.esp32sim_net_delete(net); net = 0; netNodes = 0;
          break;
        }
        netNodes++;
      }
      postMessage({ created: net !== 0, nodes: netNodes });
    }
    else if (m.op === 'net-load') { const rc = withBytes(new Uint8Array(m.data), (p, n) => wasm.esp32sim_net_load(net, m.node, m.kind, p, n)); postMessage({ loaded: 'n' + m.node + ':' + m.kind, ok: rc === 0 }); }
    else if (m.op === 'net-stub') { if (withBytes(enc.encode(m.spec), (p, n) => wasm.esp32sim_net_stub_spec(net, m.node, p, n)) !== 0) setupError ||= 'invalid stub for node ' + m.node + ': ' + m.spec; }
    else if (m.op === 'net-start') { if (setupError) throw new Error(setupError); const rc = wasm.esp32sim_net_boot(net); if (rc === 0) { running = true; netT0 = performance.now(); netLoop(); } postMessage({ started: rc === 0 }); }
    else if (m.op === 'stop') { running = false; postMessage({ stopped: 0 }); }
    else if (m.op === 'text') {
      if (traceEnabled && m.touchTrace) {
        postMessage({ touchTrace: { stage: 'worker-receive', ...m.touchTrace, atMs: traceNow(), cycles: wasm.esp32sim_cycles(emu) } });
        if (pendingInputTrace.length < 2048) pendingInputTrace.push(m.touchTrace.id);
      }
      pacing.input(performance.now());
      withBytes(enc.encode(m.data), (p, n) => wasm.esp32sim_in_text(emu, p, n));
    }
    else if (m.op === 'bin') {
      pacing.input(performance.now());
      const data = new Uint8Array(m.data);
      if (data.length > 8 * 1024 * 1024) {
        postMessage({ text: JSON.stringify({ t: 'camera-error', message: 'input exceeds 8 MiB' }) });
        return;
      }
      withBytes(data, (p, n) => wasm.esp32sim_in_bin(emu, p, n));
    }
    else if (m.op === 'radio154') {
      const rssi = m.rssi === undefined ? -65 : Math.max(-128, Math.min(127, m.rssi | 0));
      const lqi = m.lqi === undefined ? 255 : Math.max(0, Math.min(255, m.lqi | 0));
      const ch = m.ch === undefined ? 0 : Math.max(0, m.ch | 0);
      let rc = 1;
      if (!emu || !wasm.esp32sim_radio154_receive) postMessage({ log: '[worker] radio154: no emulator with an 802.15.4 radio' });
      else {
        rc = wasm.esp32sim_radio154_receive_ch
          ? withBytes(new Uint8Array(m.data), (p, n) => wasm.esp32sim_radio154_receive_ch(emu, p, n, rssi, lqi, ch))
          : withBytes(new Uint8Array(m.data), (p, n) => wasm.esp32sim_radio154_receive(emu, p, n, rssi, lqi));
        if (rc === 1) postMessage({ log: '[worker] radio154: this emulator has no 802.15.4 radio (ESP32-C6 only)' });
        else if (rc === 2) postMessage({ log: '[worker] radio154: frame must be a 3..=125-byte PSDU without FCS' });
      }
      postMessage({ radio154Done: m.id, ok: rc === 0, rc });
    }
    else if (m.op === 'can') {
      const ctrl = m.ctrl === undefined ? 0 : Math.max(0, m.ctrl | 0);
      const flags = m.flags === undefined
        ? (m.ext ? 1 : 0) | (m.rtr ? 2 : 0) | (m.fd ? 4 : 0) | (m.brs ? 8 : 0)
        : Math.max(0, m.flags | 0);
      let rc = 1;
      if (!emu || !wasm.esp32sim_can_receive) postMessage({ log: '[worker] can: no emulator with a TWAI controller' });
      else {
        const data = new Uint8Array(m.data || new ArrayBuffer(0));
        rc = withBytes(data, (p, n) => wasm.esp32sim_can_receive(emu, ctrl, p, n, Math.max(0, m.canId | 0), flags));
        if (rc === 1) postMessage({ log: `[worker] can: this emulator has no TWAI controller ${ctrl}` });
        else if (rc === 2) postMessage({ log: '[worker] can: bad frame (length, identifier range, or FD on a classic controller)' });
      }
      postMessage({ canDone: m.id, ok: rc === 0, rc });
    }
    // The page as the USB host on the guest's USB-OTG port (docs/wasm.md, "USB"): one host
    // request at a time through esp32sim_usb_* — attach the cable, VBUS/reset/suspend ops,
    // control and bulk transfers, then take the completion once the guest has run. Answered
    // by { usbDone: id, ok, rc, ... }: attach/portOp/control/bulkIn/bulkOut rc codes are the
    // ABI's (0 queued, 1 no host/no port, 2 bad arguments, 3 already attached or busy);
    // 'status' adds { port } (packed bits, 0xffffffff = no host); 'take' adds { outcome,
    // packets, naks, data } on success, or rc 6 = nothing finished yet.
    else if (m.op === 'usb') {
      let rc = 1, extra = {};
      if (!emu || !wasm.esp32sim_usb_attach) postMessage({ log: '[worker] usb: no emulator with a USB-OTG port (S3, P4, S31)' });
      else if (m.action === 'attach') rc = wasm.esp32sim_usb_attach(emu);
      else if (m.action === 'status') { extra.port = wasm.esp32sim_usb_port(emu); rc = extra.port === 0xffffffff ? 1 : 0; }
      else if (m.action === 'portOp') rc = wasm.esp32sim_usb_port_op(emu, m.op2 | 0);
      else if (m.action === 'control') {
        rc = withBytes(new Uint8Array(m.setup), (p) => withBytes(new Uint8Array(m.data || []), (d, n) => wasm.esp32sim_usb_submit_control(emu, p, d, n, m.mps || 64)));
      } else if (m.action === 'bulkOut') {
        rc = withBytes(new Uint8Array(m.data), (p, n) => wasm.esp32sim_usb_submit_bulk_out(emu, m.ep | 0, m.mps | 0, p, n));
      } else if (m.action === 'bulkIn') rc = wasm.esp32sim_usb_submit_bulk_in(emu, m.ep | 0, m.mps | 0, m.len | 0);
      else if (m.action === 'take') {
        if (wasm.esp32sim_usb_take(emu)) {
          const len = wasm.esp32sim_usb_len(emu);
          const buf = new ArrayBuffer(len);
          new Uint8Array(buf).set(mem().subarray(wasm.esp32sim_usb_ptr(emu), wasm.esp32sim_usb_ptr(emu) + len));
          postMessage({ usbDone: m.id, ok: true, rc: 0, outcome: wasm.esp32sim_usb_outcome(emu), packets: wasm.esp32sim_usb_packets(emu), naks: wasm.esp32sim_usb_naks(emu), data: buf }, [buf]);
          return;
        }
        rc = 6;
      } else rc = 2;
      postMessage({ usbDone: m.id, ok: rc === 0, rc, ...extra });
    }
  } catch (err) { postMessage({ log: '[worker] ' + (err && err.stack || err) }); running = false; if (m.op === 'start' || m.op === 'net-start') postMessage({ started: false, error: err.message || String(err) }); else postMessage({ stopped: 1 }); }
};
