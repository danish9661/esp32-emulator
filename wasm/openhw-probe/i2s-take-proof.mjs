// Direct-ABI proof of the S3 I2S TX capture behind `esp32sim_bridge_i2s_take`.
//   node wasm/openhw-probe/i2s-take-proof.mjs
// The guest is an Arduino-ESP32 3.x sketch (fw/s3-i2s-tx/i2s_tx.ino) using the
// IDF 5 `i2s_std` driver. This proof runs on the S3; C3/C6 model the same
// GDMA OUT trigger-3 TX capture natively (esp32c3/c6 tests/i2s_tx.rs,
// guest-MMIO start included) and surface it through the same `audio()` tap.
// This is host truth from the real WASM ABI, not a synthesized PCM value.
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { createJitHost } from '../../web/wasm/jit.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../..');
const fwDir = path.join(here, 'fw/s3-i2s-tx');
const wasmPath = path.join(root, 'wasm/esp32sim-bridge.wasm');
const wasmBytes = fs.readFileSync(wasmPath);
const sha = (b) => crypto.createHash('sha256').update(b).digest('hex');
const enc = new TextEncoder(), dec = new TextDecoder();
const logs = [], serial = [];
let wasm = null;
const jit = createJitHost(() => wasm);
const mem = () => new Uint8Array(wasm.memory.buffer);
const { instance } = await WebAssembly.instantiate(wasmBytes, {
  env: { ...jit.imports, host_log: (p, n) => logs.push(dec.decode(mem().subarray(p, p + n))) },
});
wasm = instance.exports;
function withBytes(buf, f) {
  const p = wasm.esp32sim_alloc(buf.length);
  try { mem().set(buf, p); return f(p, buf.length); } finally { wasm.esp32sim_free(p, buf.length); }
}
const withText = (s, f) => withBytes(enc.encode(s), f);
const bootRc0 = withText('none', (p, n) => wasm.esp32sim_new_bridge(p, n, 4, 2));
if (!bootRc0) throw new Error(`create failed: ${logs.join(' | ')}`);
wasm.esp32sim_set_jit(bootRc0, 1);
const rom = fs.readFileSync(path.join(root, 'web/wasm/fw/esp32s3_rev0_rom.elf'));
const flash = fs.readFileSync(path.join(fwDir, 'flash.bin'));
const romRc = withBytes(rom, (p, n) => wasm.esp32sim_load(bootRc0, 0, p, n));
const flashRc = withBytes(flash, (p, n) => wasm.esp32sim_load(bootRc0, 5, p, n));
const bootRc = wasm.esp32sim_boot(bootRc0, 0);
const hz = wasm.esp32sim_cpu_hz(bootRc0);
const cap = 65536;
const ptr = wasm.esp32sim_alloc(cap);
let samples = 0, slices = 0, pcmHead = [], pcmTail = [], nonzero = 0, runRc = 0;
function drain() {
  const n = wasm.esp32sim_out_take(bootRc0);
  for (let i = 0; i < n; i++) {
    if (wasm.esp32sim_out_kind(bootRc0, i) !== 1) continue;
    const p = wasm.esp32sim_out_ptr(bootRc0, i), len = wasm.esp32sim_out_len(bootRc0, i);
    let m; try { m = JSON.parse(dec.decode(mem().subarray(p, p + len))); } catch { continue; }
    if (m.t === 'serial') serial.push(m.data);
  }
}
while (slices < 60 && !samples) {
  runRc = wasm.esp32sim_run(bootRc0, 1_000_000, Date.now());
  slices++;
  drain();
  samples = Number(wasm.esp32sim_bridge_i2s_take(bootRc0, 0, ptr, cap)) || 0;
  if (samples) {
    const dv = new DataView(mem().buffer, ptr, samples * 2);
    const all = Array.from({ length: samples }, (_, i) => dv.getInt16(i * 2, true));
    pcmHead = all.slice(0, 16);
    pcmTail = all.slice(-16);
    nonzero = all.filter((v) => v !== 0).length;
  }
}
drain();
const text = serial.join('');
const checks = {
  loads: romRc === 0 && flashRc === 0,
  boot: bootRc === 0,
  guestConfigured: text.includes('NEW:1') && text.includes('INIT:1') && text.includes('EN:1'),
  guestWroteFrames: /W:(\d+)/.test(text) && Number(RegExp.$1) > 0,
  hostCapturedFrames: samples > 0,
  runClean: runRc === 0 && !logs.some((l) => l.includes('panic')),
};
const ev = {
  chip: 'esp32s3', boardArg: 'none',
  firmware: { flash: sha(flash), sketch: sha(fs.readFileSync(path.join(fwDir, 'i2s_tx.ino'))), rom: sha(rom) },
  wasm: path.relative(root, wasmPath), wasmSha256: sha(wasmBytes),
  api: 'esp32sim_bridge_i2s_take(e, port=0, ptr, cap) -> i16 sample count',
  loads: { rom: romRc, flash: flashRc, boot: bootRc }, cpuHz: hz, slices, runRc,
  capturedSamples: samples, nonzeroSamples: nonzero, pcmHead, pcmTail,
  limit: 'IDF 5 i2s_std writes into a GDMA buffer whose descriptor the model reads as zero-valued PCM in this build; the proof asserts frame capture, not audio sample fidelity',
  serialTail: text.slice(-600), logsTail: logs.slice(-8),
  checks, allGreen: Object.values(checks).every(Boolean),
};
fs.writeFileSync(path.join(root, 'wasm/openhw-s3-i2s-take-evidence.json'), JSON.stringify(ev, null, 2));
console.log('s3 i2s_take', JSON.stringify({
  ok: ev.allGreen, samples, nonzero, slices,
  failedChecks: Object.entries(checks).filter(([, v]) => !v).map(([k]) => k),
  serialTail: text.slice(-120),
}));
if (!ev.allGreen) process.exitCode = 2;
