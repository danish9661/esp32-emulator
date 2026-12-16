#!/usr/bin/env node
// Node census for the pinned bridge wasm: JIT on/off A/B per chip.
// Usage: node jit-census.mjs <wasm> <chip> <emuSeconds> [jitOn|jitOff]
import { readFileSync, existsSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const fwDir = join(root, 'web', 'wasm', 'fw');
const wasmPath = process.argv[2];
const chip = process.argv[3];
const emuSeconds = Number(process.argv[4] || 10);
const jitOn = (process.argv[5] || 'jitOn') !== 'jitOff';
const wasmBytes = readFileSync(wasmPath);
const enc = new TextEncoder(), dec = new TextDecoder();
const JIT_STATS_FIELDS = ['jit_enabled', 'blocks_built', 'block_flushes',
  'blocks_compiled', 'resident_blocks', 'translated_instructions', 'jit_retired_instructions',
  'interpreted_instructions', 'fallbacks', 'cache_hits', 'code_bytes', 'fused_loop_fires',
  'insn_count'];

const MANIFESTS = {
  p4: { board: 'esp32p4', flash_mb: 2, psram_mb: 0, files: { rom: 'esp32p4_rev0_rom.elf', bootloader: 'public/p4-hello-bootloader.bin', ptable: 'public/p4-hello-ptable.bin', app: 'public/p4-hello_world.bin' } },
  s31: { board: 'esp32s31', flash_mb: 16, psram_mb: 0, files: { rom: 'esp32s31_rev0_rom.elf', bootloader: '../../../esp32s31/firmware/s31-hello-bootloader.bin', ptable: '../../../esp32s31/firmware/s31-hello-ptable.bin', app: '../../../esp32s31/firmware/s31-hello_world.bin' } },
  esp32: { board: 'esp32', flash_mb: 16, psram_mb: 0, files: { rom: 'esp32_rev300_rom.elf', bootloader: 'public/classic-hello-bootloader.bin', ptable: 'public/classic-hello-ptable.bin', app: 'public/classic-hello_world.bin' } },
  s3: { board: 'none', flash_mb: 2, psram_mb: 0, files: { rom: 'esp32s3_rev0_rom.elf', bootloader: 'public/hello-bootloader.bin', ptable: 'public/hello-ptable.bin', app: 'public/hello_world.bin' } },
  c3: { board: 'esp32c3', flash_mb: 4, psram_mb: 0, files: { rom: 'esp32c3_rev3_rom.elf', bootloader: 'public/c3-hello-bootloader.bin', ptable: 'public/c3-hello-ptable.bin', app: 'public/c3-hello_world.bin' } },
  s31act: { board: 'mosaico', flash_mb: 16, psram_mb: 16, imu: 1, files: { rom: 'esp32s31_rev0_rom.elf', bootloader: 'public/s31-mosaico-demo-bootloader.bin', ptable: 'public/s31-mosaico-demo-ptable.bin', app: 'public/s31-mosaico-demo.bin' } },
  p4act: { board: 'waveshare-p4-lcd35', flash_mb: 16, psram_mb: 32, files: { rom: 'esp32p4_rev300_rom.elf', bootloader: 'public/p4-scintilla-lcd35-bootloader.bin', ptable: 'public/p4-scintilla-lcd35-ptable.bin', app: 'public/p4-scintilla-lcd35.bin' } },
};

const m = MANIFESTS[chip];
if (!m) { console.error('unknown chip', chip); process.exit(2); }
const logs = [];
let w;
const hostStats = { compiled: 0, failed: 0, released: 0, compileMs: 0, firstError: null };
const free = [], live = new Map();
const imports = {
  host_jit_compile(ptr, len) {
    const t0 = performance.now();
    try {
      const bytes = new Uint8Array(w.memory.buffer, ptr, len).slice();
      const module = new WebAssembly.Module(bytes);
      const instance = new WebAssembly.Instance(module, { env: { memory: w.memory, table: w.__indirect_function_table } });
      const slot = free.length ? free.pop() : w.__indirect_function_table.grow(1);
      w.__indirect_function_table.set(slot, instance.exports.run);
      live.set(slot, len); hostStats.compiled++;
      return slot;
    } catch (e) {
      hostStats.failed++;
      if (!hostStats.firstError) hostStats.firstError = String(e && e.message || e);
      return 0;
    } finally { hostStats.compileMs += performance.now() - t0; }
  },
  host_jit_release(slot) {
    if (!live.has(slot)) return;
    live.delete(slot);
    try { w.__indirect_function_table.set(slot, null); } catch {}
    free.push(slot); hostStats.released++;
  },
  host_log(p, n) { logs.push(dec.decode(new Uint8Array(w.memory.buffer, p, n))); },
};
const { instance } = await WebAssembly.instantiate(wasmBytes, { env: imports });
w = instance.exports;
const mem = () => new Uint8Array(w.memory.buffer);
const withBytes = (bytes, f) => { const p = w.esp32sim_alloc(bytes.length); mem().set(bytes, p); try { return f(p, bytes.length); } finally { w.esp32sim_free(p, bytes.length); } };
const file = (rel) => {
  const p = join(fwDir, rel);
  if (existsSync(p)) return readFileSync(p);
  const alt = join(process.env.HOME, '.espressif/tools/esp-rom-elfs/20260528', rel);
  if (existsSync(alt)) return readFileSync(alt);
  const main = join(process.env.ESP32SIM_MAIN_FW || join(root, 'web', 'wasm', 'fw'), rel);
  return readFileSync(main);
};

const emu = withBytes(enc.encode(m.board), (p, n) => w.esp32sim_new(p, n, m.flash_mb | 0, m.psram_mb | 0));
if (!emu) { console.error('new returned null', logs.slice(-3)); process.exit(1); }
const kinds = { rom: 0, bootloader: 1, ptable: 2, app: 3 };
for (const [k, v] of Object.entries(m.files)) {
  const rc = withBytes(new Uint8Array(file(v)), (p, n) => w.esp32sim_load(emu, kinds[k], p, n));
  if (rc !== 0) { console.error(`load ${k} failed ${rc}`, logs.slice(-3)); process.exit(1); }
}
w.esp32sim_set_jit(emu, jitOn ? 1 : 0);
if (m.imu && w.esp32sim_set_imu_motion(emu, m.imu) !== 0) console.error('imu refused');
if (w.esp32sim_boot(emu, 0) !== 0) { console.error('boot failed', logs.slice(-3)); process.exit(1); }
const hz = w.esp32sim_cpu_hz(emu);
const target = hz * emuSeconds;
let text = '';
const drain = () => {
  const n = w.esp32sim_out_take(emu);
  for (let i = 0; i < n; i++) {
    const kind = w.esp32sim_out_kind(emu, i), p = w.esp32sim_out_ptr(emu, i), len = w.esp32sim_out_len(emu, i);
    if (kind === 1) { try { const msg = JSON.parse(dec.decode(mem().subarray(p, p + len))); if (msg.t === 'serial') text += msg.data; } catch {} }
  }
};
const t0 = Date.now();
while (w.esp32sim_cycles(emu) < target) {
  const rc = w.esp32sim_run(emu, 2_000_000, Date.now());
  if (rc !== 0) { console.error(`run stopped rc=${rc} at ${(w.esp32sim_cycles(emu) / hz).toFixed(3)}s`, logs.slice(-3)); break; }
  drain();
}
drain();
const wall = (Date.now() - t0) / 1000;
const cycles = w.esp32sim_cycles(emu);
const insns = w.esp32sim_insns(emu);
let stats = null;
if (w.esp32sim_jit_stats) {
  const p = w.esp32sim_alloc(JIT_STATS_FIELDS.length * 8);
  const n = w.esp32sim_jit_stats(emu, p, JIT_STATS_FIELDS.length);
  const dv = new DataView(w.memory.buffer, p, 8 * n);
  stats = {};
  for (let i = 0; i < n; i++) stats[JIT_STATS_FIELDS[i]] = Number(dv.getBigUint64(i * 8, true));
  w.esp32sim_free(p, JIT_STATS_FIELDS.length * 8);
}
const prepareOk = w.esp32sim_jit_prepare ? w.esp32sim_jit_prepare(emu, 0, Date.now()) : 'no-export';
let jitCounters = null;
if (w.esp32sim_test_jit_counts) {
  const NAMES = ['calls', 'insnsViaJit', 'exitEND', 'exitTRAP', 'exitSTOP', 'exitLEAVE', 'gateEntries', 'gateNoJitState', 'gateTranslating', 'gateNotWhole', 'gateHwlp', 'gateBlockBreak', 'codeWarming', 'codeUncompilable', 'codeAttempts', 'stepWaiting', 'stepIrq', 'stepNotAllowed', 'stepLookupNone', 'stepReturns'];
  const p = w.esp32sim_alloc(NAMES.length * 8);
  const n = w.esp32sim_test_jit_counts(p, NAMES.length);
  const dv = new DataView(w.memory.buffer, p, 8 * n);
  jitCounters = {};
  for (let i = 0; i < n; i++) jitCounters[NAMES[i]] = Number(dv.getBigUint64(i * 8, true));
  w.esp32sim_free(p, NAMES.length * 8);
}
console.log(JSON.stringify({
  chip, jit: jitOn ? 'on' : 'off', hz,
  emuSeconds: +(cycles / hz).toFixed(3), wallS: +wall.toFixed(3),
  emuRate: +(cycles / hz / wall).toFixed(4),
  insns: Math.round(insns), minsPerS: +(insns / 1e6 / wall).toFixed(2),
  hostStats, stats,
  blockJitInsns: w.esp32sim_block_jit_insns ? w.esp32sim_block_jit_insns(emu) : null,
  jitPrepareProbe: prepareOk, jitCounters,
  helloSeen: text.includes('Hello world!'),
  logsTail: logs.slice(-2),
}, null, 1));
w.esp32sim_delete(emu);
