const CHIPS = {
  esp32s3: {
    arch: 'Xtensa LX7 · 2 cores',
    clock: '240 MHz',
    boards: [
      { id: 'none', label: 'Bare Module' },
      { id: 'atech14', label: 'Atech 1.4" TFT' },
      { id: 'waveshare-lcd4b', label: 'Waveshare LCD 4B' },
      { id: 'waveshare-amoled18-v2', label: 'Waveshare AMOLED 1.8"' },
      { id: 'stopwatch', label: 'M5 Stopwatch' },
    ],
  },
  esp32: {
    arch: 'Xtensa LX6 · 2 cores',
    clock: '240 MHz',
    boards: [
      { id: 'none', label: 'Bare Module' },
      { id: 'esp32dev', label: 'ESP32 DevKit' },
      { id: 'ttgo-tdisplay', label: 'TTGO T-Display' },
      { id: 'cyd', label: 'CYD 2.8" Touch' },
      { id: 'ulanzi-tc001', label: 'Ulanzi TC001' },
    ],
  },
  esp32c3: { arch: 'RISC-V RV32IMC · 1 core', clock: '160 MHz', boards: [{ id: 'none', label: 'Bare Module' }] },
  esp32c6: {
    arch: 'RISC-V RV32IMAC · LP',
    clock: '160 MHz',
    boards: [
      { id: 'none', label: 'Bare Module' },
      { id: 'waveshare-c6-lcd147', label: 'Waveshare C6 LCD 1.47"' },
      { id: 'xiao-esp32c6', label: 'XIAO ESP32-C6' },
    ],
  },
  esp32c5: {
    arch: 'RISC-V RV32IMAC · 5 GHz',
    clock: '240 MHz',
    boards: [
      { id: 'none', label: 'Bare Module' },
      { id: 'xiao-esp32c5', label: 'XIAO ESP32-C5' },
    ],
  },
  esp32c61: { arch: 'RISC-V RV32IMAC · 1 core', clock: '160 MHz', boards: [{ id: 'none', label: 'Bare Module' }] },
  esp32h2: {
    arch: 'RISC-V RV32IMA · 802.15.4',
    clock: '96 MHz',
    boards: [
      { id: 'none', label: 'Bare Module' },
      { id: 'xiao-esp32h2', label: 'XIAO ESP32-H2' },
    ],
  },
  esp32p4: {
    arch: 'RISC-V RV32IMAFC · 2 cores',
    clock: '400 MHz',
    boards: [
      { id: 'none', label: 'Bare Module' },
      { id: 'waveshare-p4-lcd35', label: 'Waveshare P4 LCD 3.5"' },
    ],
  },
  esp32s31: {
    arch: 'RISC-V RV32IMAFC · 2 cores',
    clock: '320 MHz',
    boards: [
      { id: 'none', label: 'Bare Module' },
      { id: 'mosaico', label: 'ESP-Mosaico (16M/16M)' },
    ],
  },
};

const $ = (id) => document.getElementById(id);
const chipSelect = $('chip-select');
const boardSelect = $('board-select');
const speedSelect = $('speed-select');
const btnRun = $('btn-run');
const btnPause = $('btn-pause');
const btnReset = $('btn-reset');
const btnRotate = $('btn-rotate');
const fwFile = $('fw-file');
const fwName = $('fw-name');
const dropZone = $('drop-zone');
const statusPill = $('status-pill');
const consoleEl = $('console');
const serialForm = $('serial-form');
const serialText = $('serial-text');
const gpioTraceEl = $('gpio-trace');
const ledStripEl = $('led-strip');
const screen = $('screen');
const ctx = screen.getContext('2d');
const placeholder = $('screen-placeholder');

let worker = null;
let wasmReady = false;
let running = false;
let loadedFw = null;
let rotation = 0;
let netFrames = 0;
let bleEvents = 0;
let radioFrames = 0;
let logBuffer = '';

function setStatus(state, text) {
  statusPill.className = `pill ${state}`;
  statusPill.textContent = text;
}

function appendConsole(text) {
  logBuffer += text;
  if (logBuffer.length > 120_000) logBuffer = logBuffer.slice(-80_000);
  consoleEl.textContent = logBuffer;
  consoleEl.scrollTop = consoleEl.scrollHeight;
}

function appendTrace(text) {
  if (gpioTraceEl.firstElementChild?.classList.contains('muted')) {
    gpioTraceEl.innerHTML = '';
  }
  const row = document.createElement('div');
  row.textContent = `${new Date().toLocaleTimeString()}  ${text}`;
  gpioTraceEl.appendChild(row);
  while (gpioTraceEl.children.length > 200) gpioTraceEl.firstChild.remove();
  gpioTraceEl.scrollTop = gpioTraceEl.scrollHeight;
}

function populateBoards() {
  const info = CHIPS[chipSelect.value];
  $('m-arch').textContent = info.arch;
  $('m-clock').textContent = info.clock;
  boardSelect.innerHTML = '';
  for (const b of info.boards) {
    const opt = document.createElement('option');
    opt.value = b.id;
    opt.textContent = b.label;
    boardSelect.appendChild(opt);
  }
}

function renderRgb565(bin, width, height) {
  if (!width || !height) return;
  if (screen.width !== width || screen.height !== height) {
    screen.width = width;
    screen.height = height;
    $('display-res').textContent = `${width} × ${height}`;
  }
  const src = new Uint16Array(bin);
  const img = ctx.createImageData(width, height);
  const dst = img.data;
  const n = Math.min(src.length, width * height);
  for (let i = 0; i < n; i++) {
    const p = src[i];
    const r = ((p >> 11) & 0x1f) * 255 / 31;
    const g = ((p >> 5) & 0x3f) * 255 / 63;
    const b = (p & 0x1f) * 255 / 31;
    const o = i * 4;
    dst[o] = r; dst[o + 1] = g; dst[o + 2] = b; dst[o + 3] = 255;
  }
  ctx.putImageData(img, 0, 0);
  placeholder.classList.add('hidden');
}

function renderLeds(leds) {
  if (!Array.isArray(leds) || leds.length === 0) return;
  ledStripEl.innerHTML = '';
  for (const [r, g, b] of leds.slice(0, 64)) {
    const dot = document.createElement('span');
    dot.className = 'led-dot';
    dot.style.background = `rgb(${r},${g},${b})`;
    dot.style.boxShadow = r + g + b > 20 ? `0 0 8px rgb(${r},${g},${b})` : 'none';
    ledStripEl.appendChild(dot);
  }
}

async function initWorker() {
  if (worker) return;
  try {
    setStatus('idle', 'Loading WASM…');
    worker = new Worker('../wasm/worker.js', { type: 'module' });
    worker.onmessage = (ev) => {
      const m = ev.data || {};
      if (m.ready) {
        wasmReady = true;
        setStatus('idle', 'Ready');
        appendConsole('[esp32-emu] WebAssembly engine ready.\n');
      } else if (m.created) {
        appendConsole(`[esp32-emu] Created ${chipSelect.value} (${boardSelect.value}).\n`);
      } else if (m.text) {
        appendConsole(m.text);
      } else if (m.log) {
        appendConsole(m.log + (m.log.endsWith('\n') ? '' : '\n'));
      } else if (m.stat) {
        $('m-speed').textContent = `${(m.stat.speed ?? 0).toFixed(2)}×`;
        $('m-time').textContent = `${(m.stat.sec ?? 0).toFixed(2)} s`;
        $('m-insns').textContent = (m.stat.insns ?? 0).toLocaleString();
        if (m.stat.memBytes) $('m-ram').textContent = `${(m.stat.memBytes / 1048576).toFixed(1)} MB`;
      } else if (m.bin && m.w && m.h) {
        renderRgb565(m.bin, m.w, m.h);
      } else if (m.leds) {
        renderLeds(m.leds);
      } else if (m.ble) {
        bleEvents++;
        $('ble-events').textContent = String(bleEvents);
        $('ble-status').textContent = m.ble;
      } else if (m.radio154) {
        radioFrames++;
        $('radio-frames').textContent = String(radioFrames);
        $('radio-status').textContent = `Active · ch ${m.radio154Ch || '?'}`;
      } else if (m.net) {
        netFrames++;
        $('net-frames').textContent = String(netFrames);
        $('net-status').textContent = 'Relay active';
      } else if (m.error) {
        setStatus('error', 'Error');
        appendConsole(`[esp32-emu] Error: ${m.error}\n`);
      }
    };
    const res = await fetch('../wasm/esp32sim-bridge.wasm');
    if (!res.ok) throw new Error(`HTTP ${res.status} fetching WASM binary`);
    const bytes = await res.arrayBuffer();
    worker.postMessage({ op: 'init', wasm: bytes }, [bytes]);
  } catch (err) {
    setStatus('error', 'Serve over HTTP');
    appendConsole(`[esp32-emu] Could not load WASM engine (${err.message}).\n`);
    appendConsole('[esp32-emu] Serve the repo root with a local static server, e.g.: python3 -m http.server 8080\n');
    appendConsole('[esp32-emu] Then open http://localhost:8080/demo/\n');
  }
}

async function handleFile(file) {
  if (!file) return;
  loadedFw = { name: file.name, data: await file.arrayBuffer() };
  fwName.textContent = `${file.name} (${(file.size / 1024).toFixed(1)} KB)`;
  appendConsole(`[esp32-emu] Loaded ${file.name} (${file.size} bytes).\n`);
}

function startRun() {
  if (!wasmReady || !worker) {
    appendConsole('[esp32-emu] Engine is not ready yet.\n');
    return;
  }
  const boardArg = boardSelect.value === 'none' ? chipSelect.value : boardSelect.value;
  worker.postMessage({ op: 'create', board: boardArg, flash_mb: 4, psram_mb: 0, jit: true });
  if (loadedFw) {
    const copy = loadedFw.data.slice(0);
    worker.postMessage({ op: 'load', at: 0, data: copy }, [copy]);
  }
  const spd = Number(speedSelect.value);
  worker.postMessage({ op: 'run', speed: spd > 0 ? spd : undefined, realtime: spd > 0 });
  running = true;
  btnRun.disabled = true;
  btnPause.disabled = false;
  btnReset.disabled = false;
  setStatus('running', spd > 0 ? `Running (${spd}×)` : 'Running (Max)');
}

function pauseRun() {
  if (!worker) return;
  worker.postMessage({ op: 'stop' });
  running = false;
  btnRun.disabled = false;
  btnPause.disabled = true;
  setStatus('paused', 'Paused');
}

chipSelect.addEventListener('change', populateBoards);
btnRun.addEventListener('click', startRun);
btnPause.addEventListener('click', pauseRun);
btnReset.addEventListener('click', () => {
  pauseRun();
  startRun();
});

btnRotate.addEventListener('click', () => {
  rotation = (rotation + 90) % 360;
  screen.style.transform = `rotate(${rotation}deg)`;
  btnRotate.textContent = `↻ ${rotation}°`;
});

fwFile.addEventListener('change', (e) => handleFile(e.target.files?.[0]));
dropZone.addEventListener('dragover', (e) => { e.preventDefault(); dropZone.classList.add('drag'); });
dropZone.addEventListener('dragleave', () => dropZone.classList.remove('drag'));
dropZone.addEventListener('drop', (e) => {
  e.preventDefault();
  dropZone.classList.remove('drag');
  handleFile(e.dataTransfer?.files?.[0]);
});

serialForm.addEventListener('submit', (e) => {
  e.preventDefault();
  const text = serialText.value;
  if (!text) return;
  serialText.value = '';
  if (worker && running) worker.postMessage({ op: 'serial', data: text + '\n' });
  appendConsole(`> ${text}\n`);
});

for (const btn of document.querySelectorAll('.gpio-btn')) {
  const pin = Number(btn.dataset.pin);
  const press = (down) => {
    btn.classList.toggle('down', down);
    appendTrace(`GPIO ${pin} → ${down ? 'LOW (pressed)' : 'HIGH (released)'}`);
    if (worker && running) worker.postMessage({ op: 'gpio', pin, level: !down });
  };
  btn.addEventListener('pointerdown', () => press(true));
  btn.addEventListener('pointerup', () => press(false));
  btn.addEventListener('pointerleave', () => { if (btn.classList.contains('down')) press(false); });
}

screen.addEventListener('pointerdown', (e) => {
  if (!worker || !running) return;
  const r = screen.getBoundingClientRect();
  const x = Math.round(((e.clientX - r.left) / r.width) * screen.width);
  const y = Math.round(((e.clientY - r.top) / r.height) * screen.height);
  worker.postMessage({ op: 'touch', x, y, down: true });
});
screen.addEventListener('pointerup', () => {
  if (worker && running) worker.postMessage({ op: 'touch', x: 0, y: 0, down: false });
});

for (const tab of document.querySelectorAll('.tab')) {
  tab.addEventListener('click', () => {
    for (const t of document.querySelectorAll('.tab')) {
      t.classList.toggle('active', t === tab);
      t.setAttribute('aria-selected', t === tab ? 'true' : 'false');
    }
    for (const pane of document.querySelectorAll('.tab-pane')) {
      pane.classList.toggle('active', pane.id === `tab-${tab.dataset.tab}`);
    }
  });
}

$('btn-clear-log').addEventListener('click', () => {
  logBuffer = '';
  consoleEl.textContent = '';
  gpioTraceEl.innerHTML = '<div class="muted">Button clicks and guest pin events will appear here.</div>';
});

$('btn-download-log').addEventListener('click', () => {
  const blob = new Blob([logBuffer], { type: 'text/plain' });
  const a = document.createElement('a');
  a.href = URL.createObjectURL(blob);
  a.download = `esp32-emu-${chipSelect.value}.log`;
  a.click();
  URL.revokeObjectURL(a.href);
});

populateBoards();
initWorker();
