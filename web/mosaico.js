// mosaico.js — minimal kiosk for the ESP-Mosaico (ESP32-S31) demo manifest.
// Same EmuClient/worker path as run.html, fixed to wasm/fw/s31-mosaico.json
// unless ?fw=<other manifest> overrides it (useful for smoke tests).
import { EmuClient, bootManifest } from './emu.js';

const $ = (id) => document.getElementById(id);
const FW = new URLSearchParams(location.search).get('fw') || 's31-mosaico';

const client = new EmuClient();
window.__mosaico = client;

const statusEl = $('status');
function setStatus(kind, text) { statusEl.className = `pill ${kind}`; statusEl.textContent = text; }

// --------------------------------------------------------------- console (batched)
const consoleEl = $('console');
let pending = [], scheduled = false, all = '';
function append(text, cls = '') {
  if (!text) return;
  pending.push({ text, cls });
  all = (all + text).slice(-120_000);
  if (!scheduled) { scheduled = true; requestAnimationFrame(flush); }
}
function flush() {
  scheduled = false;
  const frag = document.createDocumentFragment();
  for (const s of pending) {
    const span = document.createElement('span');
    if (s.cls) span.className = s.cls;
    span.textContent = s.text;
    frag.appendChild(span);
  }
  pending = [];
  consoleEl.appendChild(frag);
  while (consoleEl.childNodes.length > 4000) consoleEl.firstChild.remove();
  consoleEl.scrollTop = consoleEl.scrollHeight;
}
client.addEventListener('log', (e) => append(e.detail + '\n', 'c-emu'));
client.addEventListener('text', (e) => { try { JSON.parse(e.detail); } catch { append(e.detail); } });
client.addEventListener('json', (e) => {
  const m = e.detail;
  if (m.t === 'serial') append(m.data || '', m.src === 'usb' ? 'c-sys' : '');
  else if (m.t === 'board') { $('display-res').textContent = `${m.name} · ${m.chip}`; append(`[board] ${m.name} (${m.chip})\n`, 'c-sys'); }
  else if (m.t === 'emu') append(m.msg + '\n', 'c-emu');
});

// --------------------------------------------------------------- RGB565 display
const canvas = $('screen');
const ctx = canvas.getContext('2d');
let image = null;
client.addEventListener('bin', (e) => {
  const bytes = new Uint8Array(e.detail);
  if (bytes.length < 5 || bytes[0] !== 1) return;
  const w = bytes[1] | (bytes[2] << 8), h = bytes[3] | (bytes[4] << 8);
  if (!w || !h || bytes.length < 5 + w * h * 2) return;
  if (canvas.width !== w || canvas.height !== h) {
    canvas.width = w; canvas.height = h;
    image = ctx.createImageData(w, h);
    $('display-res').textContent = `${w} × ${h}`;
    $('placeholder').style.display = 'none';
  }
  image ||= ctx.createImageData(w, h);
  const d = image.data;
  let o = 5;
  for (let i = 0; i < w * h; i++) {
    const p = bytes[o] | (bytes[o + 1] << 8); o += 2;
    const j = i * 4;
    d[j] = ((p >> 11) & 0x1f) * 255 / 31;
    d[j + 1] = ((p >> 5) & 0x3f) * 255 / 63;
    d[j + 2] = (p & 0x1f) * 255 / 31;
    d[j + 3] = 255;
  }
  ctx.putImageData(image, 0, 0);
});

// --------------------------------------------------------------- touch
function point(ev) {
  const r = canvas.getBoundingClientRect();
  return { x: Math.round((ev.clientX - r.left) / r.width * canvas.width), y: Math.round((ev.clientY - r.top) / r.height * canvas.height) };
}
let down = false;
canvas.addEventListener('pointerdown', (ev) => { down = true; canvas.setPointerCapture?.(ev.pointerId); const p = point(ev); client.touch(p.x, p.y, true); });
canvas.addEventListener('pointermove', (ev) => { if (!down) return; const p = point(ev); client.touch(p.x, p.y, true); });
const up = (ev) => { if (!down) return; down = false; const p = point(ev); client.touch(p.x, p.y, false); };
canvas.addEventListener('pointerup', up);
canvas.addEventListener('pointercancel', up);

// --------------------------------------------------------------- perf line
client.addEventListener('pace', (e) => {
  const p = e.detail;
  $('perf').textContent = `${(p.mips || 0).toFixed(1)} M/s · ${(p.speed || 0).toFixed(2)}× · ${(p.emuSec || 0).toFixed(1)} s`;
});
client.addEventListener('started', () => setStatus('running', 'running'));
client.addEventListener('stopped', (e) => setStatus(e.detail.stopped ? 'error' : 'paused', `stopped ${e.detail.stopped}`));

// --------------------------------------------------------------- controls
$('serial-form').addEventListener('submit', (ev) => {
  ev.preventDefault();
  const input = $('serial-input');
  const line = input.value;
  if (!line) return;
  input.value = '';
  client.serialLine(line);
  append('› ' + line + '\n', 'c-in');
});
$('btn-clear').addEventListener('click', () => { consoleEl.innerHTML = ''; all = ''; });

let booting = false;
async function boot() {
  if (booting) return;
  booting = true;
  try {
    setStatus('loading', 'loading wasm…');
    if (!client.ready) await client.init();
    setStatus('booting', `booting ${FW}…`);
    const man = await bootManifest(client, FW, { onStatus: (s) => setStatus('booting', s) });
    setStatus('running', `running · ${man.board}`);
    try { const r = await client.boardReport(); $('board-report').textContent = r || '(empty)'; } catch { /* report optional */ }
  } catch (e) {
    setStatus('error', 'boot failed');
    append(`[ui] ${e.stack || e.message}\n`, 'c-err');
  } finally {
    booting = false;
  }
}
$('btn-reboot').addEventListener('click', boot);

// Expose a tiny status hook for headless smoke checks.
window.__mosaicoStatus = () => ({ ready: client.ready, created: client.created, running: client.running, consoleTail: all.slice(-2000) });
boot();
