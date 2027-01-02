// dashboard.js — wiring for web/run.html. All engine access goes through EmuClient
// (web/emu.js) and the worker ops added for this workbench; nothing here touches Rust.
import { EmuClient, bootManifest, bootConfig, romForBoard } from './emu.js';

const $ = (id) => document.getElementById(id);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const params = new URLSearchParams(location.search);

const client = new EmuClient();
window.__emu = client; // handy in the dev console / CDP probes

// ---------------------------------------------------------------- chip metadata
const CHIP_META = {
  esp32:   { cores: 2, pins: 40, arch: 'Xtensa LX6' },
  esp32s3: { cores: 2, pins: 49, arch: 'Xtensa LX7' },
  esp32c3: { cores: 1, pins: 22, arch: 'RISC-V RV32IMC' },
  esp32c6: { cores: 1, pins: 31, arch: 'RISC-V RV32IMAC' },
  esp32c5: { cores: 1, pins: 29, arch: 'RISC-V RV32IMAC' },
  esp32c61:{ cores: 1, pins: 31, arch: 'RISC-V (C61)' },
  esp32h2: { cores: 1, pins: 28, arch: 'RISC-V RV32IMA' },
  esp32h21:{ cores: 1, pins: 28, arch: 'RISC-V (H21)' },
  esp32h4: { cores: 2, pins: 40, arch: 'RISC-V (H4)' },
  esp32p4: { cores: 2, pins: 55, arch: 'RISC-V RV32IMAFC', coproc: 'ESP32-C6 companion (SDIO, in-lock-step)' },
  esp32s31:{ cores: 2, pins: 62, arch: 'RISC-V RV32IMAFC (S31)' },
};
function chipKey(chip) {
  const c = String(chip || 'esp32s3').toLowerCase();
  for (const k of ['esp32s31', 'esp32s3', 'esp32c61', 'esp32c6', 'esp32c5', 'esp32h21', 'esp32h2', 'esp32h4', 'esp32p4', 'esp32c3', 'esp32']) {
    if (c.startsWith(k)) return k;
  }
  return 'esp32s3';
}

const BOARD_SUGGESTIONS = ['none', 'esp32', 'esp32dev', 'ttgo-tdisplay', 'cyd', 'ulanzi-tc001',
  'atech14', 'waveshare-lcd4b', 'waveshare-amoled18-v2', 'stopwatch', 'waveshare-cam',
  'esp32c3', 'esp32c6', 'waveshare-c6-lcd147', 'xiao-esp32c6', 'esp32p4', 'esp32p4-rev3',
  'esp32p4-rev3+c6', 'waveshare-p4-lcd35', 'esp32s31', 'mosaico', 'coreboard1'];
{
  const dl = $('board-list');
  for (const b of BOARD_SUGGESTIONS) { const o = document.createElement('option'); o.value = b; dl.appendChild(o); }
}

// ---------------------------------------------------------------- status / console
function setStatus(kind, text) {
  const el = $('status');
  el.className = `pill ${kind}`;
  el.textContent = text;
}

const consoleEl = $('console');
let consolePending = [];
let consoleScheduled = false;
let consoleAll = '';
const CONSOLE_CAP = 200_000;
function appendConsole(text, cls = '') {
  if (!text) return;
  consolePending.push({ text, cls });
  consoleAll = (consoleAll + text).slice(-CONSOLE_CAP);
  if (!consoleScheduled) {
    consoleScheduled = true;
    requestAnimationFrame(flushConsole);
  }
}
function flushConsole() {
  consoleScheduled = false;
  const frag = document.createDocumentFragment();
  for (const s of consolePending) {
    const span = document.createElement('span');
    if (s.cls) span.className = s.cls;
    span.textContent = s.text;
    frag.appendChild(span);
  }
  consolePending = [];
  consoleEl.appendChild(frag);
  while (consoleEl.childNodes.length > 6000) consoleEl.firstChild.remove();
  consoleEl.scrollTop = consoleEl.scrollHeight;
}

client.addEventListener('log', (e) => appendConsole(e.detail + (String(e.detail).endsWith('\n') ? '' : '\n'), 'c-emu'));
client.addEventListener('text', (e) => {
  // Non-JSON text is raw guest/host console output.
  try { JSON.parse(e.detail); } catch { appendConsole(e.detail, ''); }
});
client.addEventListener('json', (e) => handleProtocol(e.detail));
client.addEventListener('pace', (e) => handlePace(e.detail));
client.addEventListener('bin', (e) => handleBin(e.detail));
client.addEventListener('started', (e) => {
  if (e.detail.started) {
    setStatus('running', 'running');
    $('btn-stop').disabled = false; $('btn-reset').disabled = false; $('btn-boot').textContent = '↻ Reboot';
  }
});
client.addEventListener('stopped', (e) => {
  const code = e.detail.stopped;
  client.running = false;
  $('btn-stop').disabled = true;
  setStatus(code ? 'error' : 'paused', code ? `stopped · code ${code}` : 'stopped');
});
client.addEventListener('error', (e) => appendConsole(`[worker-error] ${e.detail.message || 'unknown'}\n`, 'c-err'));

// ------------------------------------------------------------- protocol messages
let chip = null, boardName = null;
let latestStat = null, latestPace = null;
const paceHistory = { mips: [], speed: [], time: [] };
const HIST_MAX = 120;

function handleProtocol(m) {
  if (!m || typeof m !== 'object') return;
  switch (m.t) {
    case 'serial':
      appendConsole(m.data || '', m.src === 'usb' ? 'c-sys' : '');
      break;
    case 'board':
      boardName = m.name; chip = m.chip;
      renderCores();
      buildGpioForChip();
      appendConsole(`[board] ${m.name} (${m.chip})\n`, 'c-sys');
      break;
    case 'stat':
      latestStat = m;
      break;
    case 'emu':
      appendConsole(m.msg + '\n', 'c-emu');
      break;
    case 'gpio_trace':
    case 'gpio_trace_vcd':
    case 'gpio_trace_error':
      appendConsole(`[gpio-trace] ${m.error || JSON.stringify(m).slice(0, 400)}\n`, 'c-sys');
      break;
    default:
      // ring/grid/panel/netmon/ble-* and friends: not part of this dashboard's panels.
      break;
  }
}

// ---------------------------------------------------------------- display frames
const screen = $('screen');
const sctx = screen.getContext('2d');
let frameImage = null;
function handleBin(buf) {
  const bytes = new Uint8Array(buf);
  if (bytes.length < 5 || bytes[0] !== 1) return; // type 1 = primary RGB565 frame
  const w = bytes[1] | (bytes[2] << 8);
  const h = bytes[3] | (bytes[4] << 8);
  if (!w || !h || bytes.length < 5 + w * h * 2) return;
  if (screen.width !== w || screen.height !== h) {
    screen.width = w; screen.height = h;
    frameImage = sctx.createImageData(w, h);
    $('display-res').textContent = `${w} × ${h} RGB565`;
    $('screen-placeholder').style.display = 'none';
    screen.classList.add('has-frame');
  }
  const img = frameImage || (frameImage = sctx.createImageData(w, h));
  const d = img.data;
  let o = 5;
  for (let i = 0; i < w * h; i++) {
    const p = bytes[o] | (bytes[o + 1] << 8); o += 2;
    const j = i * 4;
    d[j] = ((p >> 11) & 0x1f) * 255 / 31;
    d[j + 1] = ((p >> 5) & 0x3f) * 255 / 63;
    d[j + 2] = (p & 0x1f) * 255 / 31;
    d[j + 3] = 255;
  }
  sctx.putImageData(img, 0, 0);
}

// Touch → guest (same JSON protocol the deleted run.html used).
function canvasPoint(ev) {
  const r = screen.getBoundingClientRect();
  return {
    x: Math.round(((ev.clientX - r.left) / r.width) * screen.width),
    y: Math.round(((ev.clientY - r.top) / r.height) * screen.height),
  };
}
let touching = false;
screen.addEventListener('pointerdown', (ev) => {
  touching = true; screen.setPointerCapture?.(ev.pointerId);
  const { x, y } = canvasPoint(ev); client.touch(x, y, true);
});
screen.addEventListener('pointermove', (ev) => {
  if (!touching) return;
  const { x, y } = canvasPoint(ev); client.touch(x, y, true);
});
const touchEnd = (ev) => { if (!touching) return; touching = false; const { x, y } = canvasPoint(ev); client.touch(x, y, false); };
screen.addEventListener('pointerup', touchEnd);
screen.addEventListener('pointercancel', touchEnd);

// ---------------------------------------------------------------- performance
function handlePace(p) {
  latestPace = p;
  pushHist(paceHistory.mips, p.mips || 0);
  pushHist(paceHistory.speed, p.speed || 0);
  pushHist(paceHistory.time, p.emuSec || 0);
  $('spark-mips-now').textContent = (p.mips || 0).toFixed(1);
  $('spark-speed-now').textContent = (p.speed || 0).toFixed(2) + '×';
  $('spark-time-now').textContent = (p.emuSec || 0).toFixed(1) + 's';
  drawAllSparks();
}
function pushHist(a, v) { a.push(v); if (a.length > HIST_MAX) a.shift(); }

function drawSpark(canvas, data, color) {
  const dpr = window.devicePixelRatio || 1;
  const w = canvas.clientWidth || 140, h = canvas.clientHeight || 56;
  if (canvas.width !== Math.round(w * dpr)) { canvas.width = Math.round(w * dpr); canvas.height = Math.round(h * dpr); }
  const ctx = canvas.getContext('2d');
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, w, h);
  if (!data || data.length < 2) {
    ctx.strokeStyle = '#33405a'; ctx.beginPath(); ctx.moveTo(4, h - 6); ctx.lineTo(w - 4, h - 6); ctx.stroke();
    return;
  }
  let lo = Math.min(...data), hi = Math.max(...data);
  if (hi - lo < 1e-9) { hi += 1; lo = Math.max(0, lo - 1); }
  const pad = 4;
  const X = (i) => pad + i / (data.length - 1) * (w - pad * 2);
  const Y = (v) => h - pad - (v - lo) / (hi - lo) * (h - pad * 2);
  ctx.beginPath();
  data.forEach((v, i) => { i ? ctx.lineTo(X(i), Y(v)) : ctx.moveTo(X(i), Y(v)); });
  ctx.strokeStyle = color; ctx.lineWidth = 1.6; ctx.lineJoin = 'round'; ctx.stroke();
  ctx.lineTo(X(data.length - 1), h - 2); ctx.lineTo(X(0), h - 2); ctx.closePath();
  ctx.fillStyle = color + '22'; ctx.fill();
  const lx = X(data.length - 1), ly = Y(data[data.length - 1]);
  ctx.beginPath(); ctx.arc(lx, ly, 2.4, 0, Math.PI * 2); ctx.fillStyle = color; ctx.fill();
}
function drawAllSparks() {
  drawSpark($('spark-mips'), paceHistory.mips, '#4aa8ff');
  drawSpark($('spark-speed'), paceHistory.speed, '#3ddc84');
  drawSpark($('spark-time'), paceHistory.time, '#b58cff');
}
window.addEventListener('resize', drawAllSparks);

// ---------------------------------------------------------------- cores card
function renderCores() {
  const meta = CHIP_META[chipKey(chip)];
  const host = $('cores');
  host.innerHTML = '';
  const coreNames = meta.cores === 1 ? ['Core 0'] : Array.from({ length: meta.cores }, (_, i) => `Core ${i}`);
  for (const name of coreNames) {
    const row = document.createElement('div');
    row.className = 'core-row';
    row.innerHTML = `<span class="core-name">${name}</span>
      <span class="core-vals">
        <span>PC <b title="No debug export">n/a</b></span>
        <span>reset <b title="No reset-state export">unknown</b></span>
        <span class="live">${meta.arch}</span>
      </span>`;
    host.appendChild(row);
  }
  if (meta.coproc) {
    const row = document.createElement('div');
    row.className = 'core-row';
    row.innerHTML = `<span class="core-name">C6 coproc</span>
      <span class="core-vals"><span>PC <b>n/a</b></span><span>reset <b>unknown</b></span><span class="live">${meta.coproc}</span></span>`;
    host.appendChild(row);
  }
}

// ---------------------------------------------------------------- registers card
const REG_DEFS = [
  ['emu_time', 'emu time (s)', (s, p) => s ? s.time.toFixed(2) : '–'],
  ['emu_us', 'emulated (µs)', (s, p) => p ? Math.round(p.emuUs).toLocaleString() : '–'],
  ['cycles', 'cycles', (s, p) => p ? Math.round(p.cycles).toLocaleString() : '–'],
  ['insns', 'instructions', (s, p) => s ? Math.round(s.insns).toLocaleString() : (p ? Math.round(p.insns).toLocaleString() : '–')],
  ['mips', 'insn rate (M/s)', (s, p) => p ? p.mips.toFixed(2) : '–'],
  ['speed', 'speed ratio', (s, p) => p ? p.speed.toFixed(3) + ' ×' : '–'],
  ['behind', 'behind (s)', (s) => s ? Number(s.behind).toFixed(2) : '–'],
  ['resyncs', 'resyncs', (s) => s ? String(s.resyncs) : '–'],
  ['frames', 'display frames', (s) => s ? String(s.frames) : '–'],
  ['cam', 'camera frames', (s) => s ? String(s.cam) : '–'],
  ['gpio_in', 'gpio_in mask', (s) => s ? '0x' + String(s.gpio_in).toUpperCase().padStart(8, '0') : '–'],
  ['cpu_hz', 'CPU clock', () => cpuHz ? (cpuHz / 1e6).toFixed(0) + ' MHz' : '–'],
];
let cpuHz = 0;
const regValueEls = new Map();
function buildRegs() {
  const host = $('regs');
  for (const [key, label] of REG_DEFS) {
    const row = document.createElement('div');
    row.className = 'reg'; row.dataset.key = key;
    row.innerHTML = `<span class="rk" title="${label}">${label}</span><span class="rv">–</span>`;
    host.appendChild(row);
    regValueEls.set(key, row.querySelector('.rv'));
  }
}
function updateRegs() {
  for (const [key, , fn] of REG_DEFS) {
    const el = regValueEls.get(key);
    const next = fn(latestStat, latestPace);
    if (el.textContent !== next) {
      el.textContent = next;
      const row = el.closest('.reg');
      row.classList.remove('changed');
      void row.offsetWidth; // restart the CSS flash animation
      row.classList.add('changed');
    }
  }
}
buildRegs();

// ---------------------------------------------------------------- GPIO grid
const gpio = { max: 49, states: null, driven: new Map(), built: 0 };
function gpioMaxFromSelect() {
  const v = $('gpio-range').value;
  if (v === 'auto') return CHIP_META[chipKey(chip)].pins;
  return Number(v);
}
function buildGpioForChip() {
  if ($('gpio-range').value === 'auto') {
    gpio.max = gpioMaxFromSelect();
    buildGpioGrid();
  }
}
function buildGpioGrid() {
  const max = Math.max(1, Math.min(256, gpioMaxFromSelect()));
  gpio.max = max;
  const grid = $('gpio-grid');
  grid.innerHTML = '';
  for (let pin = 0; pin < max; pin++) {
    const b = document.createElement('button');
    b.type = 'button';
    b.className = 'gpio-pad';
    b.dataset.pin = pin;
    b.title = `GPIO${pin}\nleft click: toggle host drive\tright click: release`;
    b.innerHTML = `<span class="pin">${pin}</span><span class="dot"></span><span class="dir">—</span>`;
    b.addEventListener('click', () => toggleDrive(pin));
    b.addEventListener('contextmenu', (ev) => { ev.preventDefault(); releaseDrive(pin); });
    grid.appendChild(b);
  }
  gpio.built = max;
  refreshGpioGrid();
}
async function toggleDrive(pin) {
  const level = gpio.driven.get(pin) === 1 ? 0 : 1;
  try {
    const ok = await client.gpioSet(pin, level);
    if (ok) { gpio.driven.set(pin, level); await refreshGpioGrid(); }
    else appendConsole(`[gpio] set GPIO${pin} failed (rc!=0)\n`, 'c-err');
  } catch (e) { appendConsole(`[gpio] ${e.message}\n`, 'c-err'); }
}
async function releaseDrive(pin) {
  try { await client.gpioRelease(pin); } catch { /* release is best-effort */ }
  gpio.driven.delete(pin);
  await refreshGpioGrid();
}
async function releaseAllDrives() {
  for (const pin of [...gpio.driven.keys()]) { try { await client.gpioRelease(pin); } catch { /* */ } }
  gpio.driven.clear();
  await refreshGpioGrid();
}
async function refreshGpioGrid() {
  if (!client.created) return;
  try {
    const r = await client.gpioGrid(gpio.max);
    if (!r || !r.states) { $('gpio-info').textContent = r?.error || 'gpio-grid unavailable'; return; }
    gpio.states = r.states;
    paintGpioStates();
  } catch (e) { /* worker busy between turns; next tick retries */ }
}
function paintGpioStates() {
  const cells = $('gpio-grid').children;
  for (let i = 0; i < cells.length; i++) {
    const cell = cells[i], st = gpio.states?.[i];
    if (st === undefined) continue;
    if (st < 0) { cell.disabled = true; cell.classList.remove('high', 'oe', 'host', 'pu', 'pd'); continue; }
    cell.disabled = false;
    cell.classList.toggle('oe', !!(st & 4));
    cell.classList.toggle('pu', !!(st & 8));
    cell.classList.toggle('pd', !!(st & 16));
    cell.classList.toggle('host', gpio.driven.has(i));
    cell.classList.toggle('high', !!(st & 1));
    const dir = cell.querySelector('.dir');
    if (dir) dir.textContent = (st & 4) ? ((st & 2) ? 'OUT1' : 'OUT0') : 'IN';
  }
}
// Live input bitmask from the 20 ms stat message (faster than 1 Hz full state).
function paintLiveInputs() {
  if (!$('gpio-live').checked || !latestStat?.gpio_in) return;
  let bits;
  try { bits = BigInt('0x' + latestStat.gpio_in); } catch { return; }
  const cells = $('gpio-grid').children;
  for (let i = 0; i < cells.length && i < 64; i++) {
    const st = gpio.states?.[i];
    if (st !== undefined && st < 0) continue;
    cells[i].classList.toggle('high', ((bits >> BigInt(i)) & 1n) === 1n);
  }
}
$('gpio-range').addEventListener('change', buildGpioGrid);
$('gpio-refresh').addEventListener('click', refreshGpioGrid);
$('gpio-release-all').addEventListener('click', releaseAllDrives);
buildGpioGrid();

// ---------------------------------------------------------------- memory viewer
const memView = $('mem-view');
let memInflight = false;
function parseAddr() {
  const raw = $('mem-addr').value.trim().replace(/^0x/i, '');
  const a = Number.parseInt(raw, 16);
  if (!Number.isFinite(a) || a < 0 || a > 0xffffffff) throw new Error('bad address (use 0x hex or decimal)');
  return a >>> 0;
}
function asciiOf(bytes, off, n) {
  let s = '';
  for (let i = 0; i < n; i++) { const c = bytes[off + i]; s += c >= 32 && c < 127 ? String.fromCharCode(c) : '·'; }
  return s;
}
function renderMemory(addr, bytes) {
  const rows = [];
  for (let off = 0; off < bytes.length; off += 16) {
    const n = Math.min(16, bytes.length - off);
    let hex = '';
    for (let i = 0; i < 16; i++) {
      if (i < n) { const b = bytes[off + i]; hex += (b ? `<span class="nz">${b.toString(16).padStart(2, '0')}</span>` : '00') + ' '; }
      else hex += '   ';
      if (i === 7) hex += ' ';
    }
    const ascii = asciiOf(bytes, off, n).replace(/[<>&]/g, (c) => ({ '<': '&lt;', '>': '&gt;', '&': '&amp;' }[c]));
    rows.push(`<div class="mem-row"><span class="ma">${(addr + off).toString(16).padStart(8, '0')}</span><span class="mb">${hex}</span><span class="mc">${ascii}</span></div>`);
  }
  memView.innerHTML = rows.join('');
}
async function readMemory() {
  if (memInflight || !client.ready) return;
  let addr;
  try { addr = parseAddr(); } catch (e) { $('mem-err').textContent = e.message; return; }
  const len = Number($('mem-len').value);
  memInflight = true; $('mem-err').textContent = '';
  try {
    const r = await client.memRead(addr, len);
    renderMemory(r.addr, r.bytes);
  } catch (e) { $('mem-err').textContent = e.message; }
  finally { memInflight = false; }
}
$('mem-refresh').addEventListener('click', readMemory);
$('mem-addr').addEventListener('change', () => { $('mem-addr').dataset.touched = '1'; readMemory(); });
$('mem-len').addEventListener('change', readMemory);
setInterval(() => { if ($('mem-auto').checked && client.running) readMemory(); }, 800);

// ---------------------------------------------------------------- report buttons
$('btn-board-report').addEventListener('click', async () => {
  const el = $('board-report');
  try { const t = await client.boardReport(); el.textContent = t || '(empty report)'; }
  catch (e) { el.textContent = 'board_report failed: ' + e.message; }
});
$('btn-jit-stats').addEventListener('click', async () => {
  const el = $('jit-out');
  try { const s = await client.jitStats(); el.textContent = s ? JSON.stringify(s, null, 2) : '(no esp32sim_jit_stats export / no emulator)'; }
  catch (e) { el.textContent = 'stats failed: ' + e.message; }
});

// ---------------------------------------------------------------- serial form
$('serial-form').addEventListener('submit', (ev) => {
  ev.preventDefault();
  const input = $('serial-input');
  const line = input.value;
  if (!line) return;
  input.value = '';
  if ($('chk-raw-json').checked) {
    try { JSON.parse(line); } catch { appendConsole('[ui] raw-JSON mode: input is not valid JSON\n', 'c-err'); return; }
    client.sendText(line);
    appendConsole('› ' + line + '\n', 'c-in');
  } else {
    client.serialLine(line);
    appendConsole('› ' + line + '\n', 'c-in');
  }
});
$('btn-clear-console').addEventListener('click', () => { consoleEl.innerHTML = ''; consoleAll = ''; });
$('btn-download-log').addEventListener('click', () => {
  const blob = new Blob([consoleAll], { type: 'text/plain' });
  const a = document.createElement('a');
  a.href = URL.createObjectURL(blob);
  a.download = `esp32sim-console-${Date.now()}.log`;
  a.click();
  URL.revokeObjectURL(a.href);
});

// ---------------------------------------------------------------- console mode
$('console-mode').addEventListener('change', async (ev) => {
  const mode = ev.target.value || 'both'; // engine default is both
  if (!client.created) return; // applied at create via boot cfg on next boot
  try {
    const ok = await client.setConsole(mode);
    appendConsole(`[console] source → ${mode} ${ok ? '' : '(refused)'}\n`, ok ? 'c-sys' : 'c-err');
  } catch (e) { appendConsole(`[console] ${e.message}\n`, 'c-err'); }
});

// ---------------------------------------------------------------- boot actions
let booting = false;
function selectedFw() { return $('fw-select').value; }
async function bootSelected() {
  if (booting) return;
  booting = true;
  const id = selectedFw();
  $('btn-boot').disabled = true;
  try {
    setStatus('loading', 'loading wasm…');
    if (!client.ready) await client.init();
    setStatus('booting', `booting ${id}…`);
    const man = await bootManifest(client, id, {
      onStatus: (s) => setStatus('booting', s),
    });
    afterBoot(man);
  } catch (e) {
    setStatus('error', 'boot failed');
    appendConsole(`[ui] ${e.stack || e.message}\n`, 'c-err');
  } finally {
    booting = false;
    $('btn-boot').disabled = false;
  }
}
function afterBoot(man) {
  $('btn-stop').disabled = false;
  $('btn-reset').disabled = false;
  setStatus('running', `running · ${man.board}`);
  // cpu_hz is not in the 1 Hz pace message; take it from the on-demand query once.
  client.query().then((q) => { if (q?.cpuHz) { cpuHz = q.cpuHz; updateRegs(); } }).catch(() => {});
  // Surface the emulator struct pointer in the memory address box once.
  if (client.emuPtr && !$('mem-addr').dataset.touched) $('mem-addr').value = '0x' + client.emuPtr.toString(16);
  refreshGpioGrid();
}
$('btn-boot').addEventListener('click', bootSelected);
$('btn-reset').addEventListener('click', bootSelected);
$('btn-stop').addEventListener('click', () => { client.stop(); $('btn-stop').disabled = true; setStatus('paused', 'stopped'); });

// ---------------------------------------------------------------- custom files
$('cf-boot').addEventListener('click', async () => {
  const status = $('cf-status');
  const read = (f) => f ? f.arrayBuffer() : null;
  try {
    const board = $('cf-board').value.trim() || 'none';
    status.textContent = 'reading files…';
    const [romF, blF, ptF, appF] = [$('cf-rom').files[0], $('cf-bootloader').files[0], $('cf-ptable').files[0], $('cf-app').files[0]];
    const files = [];
    if (romF) files.push(['rom', await read(romF)]);
    else {
      const romName = romForBoard(board);
      status.textContent = `fetching ${romName}…`;
      const r = await fetch(new URL(`wasm/fw/${romName}`, location.href), { cache: 'no-cache' });
      if (!r.ok) throw new Error(`ROM ${romName} missing (${r.status}); choose the ROM ELF manually`);
      files.push(['rom', await r.arrayBuffer()]);
    }
    if (blF) files.push(['bootloader', await read(blF)]);
    if (ptF) files.push(['ptable', await read(ptF)]);
    if (!appF) throw new Error('an app.bin is required');
    files.push(['app', await read(appF)]);
    const cfg = {
      board,
      flash_mb: Number($('cf-flash').value) || 8,
      psram_mb: Number($('cf-psram').value) || 0,
      wifi: $('cf-wifi').value.trim() || undefined,
      jit: $('chk-jit').checked,
    };
    if (!client.ready) await client.init();
    status.textContent = 'booting…';
    await bootConfig(client, cfg, files);
    afterBoot({ board });
    status.textContent = 'booted';
    $('custom-strip').open = false;
  } catch (e) {
    status.textContent = 'failed: ' + e.message;
    appendConsole(`[custom] ${e.stack || e.message}\n`, 'c-err');
  }
});

// ---------------------------------------------------------------- UI tick
setInterval(() => {
  updateRegs();
  paintLiveInputs();
  if (client.created && gpio.built && Date.now() - (gpio.lastPoll || 0) > 1000) {
    gpio.lastPoll = Date.now();
    refreshGpioGrid();
  }
}, 250);

// ---------------------------------------------------------------- query param boot
const fwParam = params.get('fw');
if (fwParam) {
  const sel = $('fw-select');
  if (![...sel.options].some((o) => o.value === fwParam)) {
    const o = document.createElement('option'); o.value = fwParam; o.textContent = fwParam; sel.appendChild(o);
  }
  sel.value = fwParam;
}

// ---------------------------------------------------------------- headless self-test
async function runSelfTest(fw) {
  const out = $('selftest');
  out.hidden = false;
  const checks = [];
  const record = (name, ok, detail = '') => { checks.push({ name, ok: !!ok, detail: String(detail).slice(0, 300) }); out.textContent = checks.map((c) => `${c.ok ? 'PASS' : 'FAIL'}  ${c.name}  ${c.detail}`).join('\n'); };
  const errors = [];
  window.addEventListener('error', (e) => errors.push(String(e.message)));
  try {
    await client.init();
    record('wasm init + ready', client.ready);
    let bootError = '';
    try { await bootManifest(client, fw, {}); } catch (e) { bootError = e.message; }
    record('manifest boot started', client.running, bootError || fw);
    // Give the guest time to print its banner; hello_world normally prints within seconds.
    let sawHello = false;
    const deadline = Date.now() + 15000;
    while (Date.now() < deadline) {
      if (/Hello world!/.test(consoleAll)) { sawHello = true; break; }
      await sleep(250);
    }
    if (fw === 'hello') record('guest console: Hello world!', sawHello);
    await sleep(1500);
    const q = await client.query();
    record('query cycles/insns/emuUs', q && q.cycles > 0 && q.emuUs > 0, q ? `cycles=${Math.round(q.cycles)} emuUs=${q.emuUs}` : 'null');
    const grid = await client.gpioGrid(8);
    record('gpio-grid(8)', Array.isArray(grid.states) && grid.states.length === 8, (grid.states || []).join(','));
    const setOk = await client.gpioSet(2, 1);
    const st = await client.gpioGet(2);
    record('gpio set/get pin2', setOk && (st & 1) === 1, `rc=${setOk} state=${st}`);
    await client.gpioRelease(2);
    const mem = await client.memRead(client.emuPtr || 0, 64);
    record('mem-read 64 bytes', mem.bytes.length === 64, `addr=0x${mem.addr.toString(16)}`);
    const rep = await client.boardReport();
    record('board-report returns string', typeof rep === 'string', (rep || '').slice(0, 80));
    const con = await client.setConsole('both');
    record('setConsole(both)', con === true);
    await sleep(1200);
    record('pace messages flowing', paceHistory.mips.length > 0, `${paceHistory.mips.length} samples`);
    record('stat messages flowing', !!latestStat, latestStat ? `time=${latestStat.time}` : 'none');
    if (errors.length) record('no page errors', false, errors.join(' | '));
    const pass = checks.every((c) => c.ok);
    out.dataset.pass = pass ? '1' : '0';
    document.title = `${pass ? 'SELFTEST_PASS' : 'SELFTEST_FAIL'} ${checks.filter((c) => !c.ok).length}/${checks.length} failed`;
    out.textContent = (pass ? 'ALL CHECKS PASSED\n\n' : 'FAILURES PRESENT\n\n') + out.textContent;
    window.__selftestResult = { pass, checks, consoleTail: consoleAll.slice(-4000) };
  } catch (e) {
    record('selftest exception', false, e.stack || e.message);
    document.title = 'SELFTEST_FAIL exception';
    window.__selftestResult = { pass: false, checks, error: String(e) };
  }
}
if (params.has('selftest')) {
  runSelfTest(fwParam || 'hello');
} else if (fwParam && !params.has('noautoboot')) {
  bootSelected();
}
