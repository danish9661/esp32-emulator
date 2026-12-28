const CHIPS = {
  esp32s3: {
    arch: 'Xtensa LX7 · 2 cores',
    clock: '240 MHz',
    rom: 'esp32s3_rev0_rom.elf',
    boards: [
      { id: 'none', label: 'Bare Module' },
      { id: 'atech14', label: 'Atech 1.4" TFT' },
      { id: 'waveshare-lcd4b', label: 'Waveshare LCD 4B' },
      { id: 'waveshare-amoled18-v2', label: 'Waveshare AMOLED 1.8"' },
      { id: 'stopwatch', label: 'M5 Stopwatch' },
    ],
    demos: [
      { id: 's3-hello', label: 'Hello World', board: 'none', bl: 'hello-bootloader.bin', pt: 'hello-ptable.bin', app: 'hello_world.bin' },
      { id: 's3-atech', label: 'Atech 1.4" TFT Demo', board: 'atech14', bl: 'atech-bootloader.bin', pt: 'atech-ptable.bin', app: 'atech-firmware.bin' },
      { id: 's3-panel', label: 'Waveshare Panel Demo', board: 'waveshare-lcd4b', bl: 'panel-bootloader.bin', pt: 'panel-ptable.bin', app: 'panel-demo.bin' },
      { id: 's3-tank', label: 'Pocket Tank (TFT)', board: 'atech14', bl: 'pocket-tank-bootloader.bin', pt: 'pocket-tank-ptable.bin', app: 'pocket-tank.bin', flashMb: 16, psramMb: 2 },
      { id: 's3-ble', label: 'BLE Candle', board: 'none', bl: 's3-ble-candle-bootloader.bin', pt: 's3-ble-candle-ptable.bin', app: 's3-ble-candle.bin' },
      { id: 's3-wifi', label: 'Wi-Fi Station', board: 'none', bl: 's3-wifi-bootloader.bin', pt: 's3-wifi-ptable.bin', app: 's3-wifi_station.bin' },
      { id: 's3-ap', label: 'Wi-Fi SoftAP', board: 'none', bl: 's3-softap-bootloader.bin', pt: 's3-softap-ptable.bin', app: 's3-wifi_softap.bin' },
      { id: 's3-apsta', label: 'Wi-Fi AP+STA', board: 'none', bl: 's3-softap-bootloader.bin', pt: 's3-softap-ptable.bin', app: 's3-wifi_apsta.bin' },
    ],
  },
  esp32: {
    arch: 'Xtensa LX6 · 2 cores',
    clock: '240 MHz',
    rom: 'esp32_rev300_rom.elf',
    boards: [
      { id: 'none', label: 'Bare Module' },
      { id: 'esp32dev', label: 'ESP32 DevKit' },
      { id: 'ttgo-tdisplay', label: 'TTGO T-Display' },
      { id: 'cyd', label: 'CYD 2.8" Touch' },
      { id: 'ulanzi-tc001', label: 'Ulanzi TC001' },
    ],
    demos: [
      { id: 'classic-hello', label: 'Hello World', board: 'none', bl: 'classic-hello-bootloader.bin', pt: 'classic-hello-ptable.bin', app: 'classic-hello_world.bin' },
      { id: 'classic-tdisplay', label: 'TTGO T-Display Demo', board: 'ttgo-tdisplay', bl: 'schematik-tdisplay-bootloader.bin', pt: 'schematik-tdisplay-ptable.bin', app: 'schematik-tdisplay-app.bin' },
      { id: 'classic-ap', label: 'Wi-Fi SoftAP', board: 'none', bl: 'classic-softap-bootloader.bin', pt: 'classic-softap-ptable.bin', app: 'classic-wifi_softap.bin' },
      { id: 'classic-apsta', label: 'Wi-Fi AP+STA', board: 'none', bl: 'classic-softap-bootloader.bin', pt: 'classic-softap-ptable.bin', app: 'classic-wifi_apsta.bin' },
      { id: 'classic-psram', label: 'PSRAM Test (4 MB)', board: 'none', bl: 'classic-psram-idf-bootloader.bin', pt: 'classic-psram-idf-ptable.bin', app: 'classic-psram-idf-app.bin', psramMb: 4 },
    ],
  },
  esp32c3: {
    arch: 'RISC-V RV32IMC · 1 core',
    clock: '160 MHz',
    rom: 'esp32c3_rev3_rom.elf',
    boards: [{ id: 'none', label: 'Bare Module' }],
    demos: [
      { id: 'c3-hello', label: 'Hello World', board: 'none', bl: 'c3-hello-bootloader.bin', pt: 'c3-hello-ptable.bin', app: 'c3-hello_world.bin' },
      { id: 'c3-ble', label: 'BLE GATT Server', board: 'none', bl: 'c3-ble-bootloader.bin', pt: 'c3-ble-ptable.bin', app: 'c3-ble-server.bin' },
      { id: 'c3-adv', label: 'BLE Advertiser', board: 'none', bl: 'c3-ble-bootloader.bin', pt: 'c3-ble-ptable.bin', app: 'c3-ble-advertiser.bin' },
      { id: 'c3-crypto', label: 'Crypto / TLS', board: 'none', bl: 'c3-crypto-tls-bootloader.bin', pt: 'c3-crypto-tls-ptable.bin', app: 'c3-crypto-tls.bin' },
      { id: 'c3-wifi', label: 'Wi-Fi Station', board: 'none', bl: 'c3-wifi-bootloader.bin', pt: 'c3-wifi-ptable.bin', app: 'c3-wifi_station.bin' },
      { id: 'c3-ap', label: 'Wi-Fi SoftAP', board: 'none', bl: 'c3-softap-bootloader.bin', pt: 'c3-softap-ptable.bin', app: 'c3-wifi_softap.bin' },
    ],
  },
  esp32c6: {
    arch: 'RISC-V RV32IMAC · LP',
    clock: '160 MHz',
    rom: 'esp32c6_rev0_rom.elf',
    boards: [
      { id: 'none', label: 'Bare Module' },
      { id: 'waveshare-c6-lcd147', label: 'Waveshare C6 LCD 1.47"' },
      { id: 'xiao-esp32c6', label: 'XIAO ESP32-C6' },
    ],
    demos: [
      { id: 'c6-hello', label: 'Hello World', board: 'none', bl: 'c6-hello-bootloader.bin', pt: 'c6-hello-ptable.bin', app: 'c6-hello_world.bin' },
      { id: 'c6-energy', label: '802.15.4 Energy Scan', board: 'waveshare-c6-lcd147', bl: 'c6-energy-bootloader.bin', pt: 'c6-energy-ptable.bin', app: 'c6-energy_scan.bin' },
      { id: 'c6-contiki', label: 'Contiki-NG (Thread/6LoWPAN)', board: 'none', bl: 'c6-contiki-bootloader.bin', pt: 'c6-contiki-ptable.bin', app: 'c6-contiki.bin' },
      { id: 'c6-rpl', label: '6LoWPAN RPL Client', board: 'none', bl: 'c6-rpl-bootloader.bin', pt: 'c6-rpl-ptable.bin', app: 'c6-rpl-client.bin' },
      { id: 'c6-xiao', label: 'XIAO C6 Demo', board: 'xiao-esp32c6', bl: 'c6-xiao-bootloader.bin', pt: 'c6-xiao-ptable.bin', app: 'c6-xiao.bin' },
      { id: 'c6-crypto', label: 'Crypto / TLS', board: 'none', bl: 'c6-crypto-tls-bootloader.bin', pt: 'c6-crypto-tls-ptable.bin', app: 'c6-crypto-tls.bin' },
      { id: 'c6-wifi', label: 'Wi-Fi Station', board: 'none', bl: 'c6-wifi-bootloader.bin', pt: 'c6-wifi-ptable.bin', app: 'c6-wifi_station.bin' },
      { id: 'c6-ap', label: 'Wi-Fi SoftAP', board: 'none', bl: 'c6-softap-bootloader.bin', pt: 'c6-softap-ptable.bin', app: 'c6-wifi_softap.bin' },
    ],
  },
  esp32c5: { arch: 'RISC-V RV32IMAC · 5 GHz', clock: '240 MHz', rom: 'esp32c5_rev0_rom.elf', boards: [{ id: 'none', label: 'Bare Module' }, { id: 'xiao-esp32c5', label: 'XIAO ESP32-C5' }], demos: [] },
  esp32c61: { arch: 'RISC-V RV32IMAC · 1 core', clock: '160 MHz', rom: '', boards: [{ id: 'none', label: 'Bare Module' }], demos: [] },
  esp32h2: { arch: 'RISC-V RV32IMA · 802.15.4', clock: '96 MHz', rom: 'esp32h2_rev0_rom.elf', boards: [{ id: 'none', label: 'Bare Module' }, { id: 'xiao-esp32h2', label: 'XIAO ESP32-H2' }], demos: [] },
  esp32p4: {
    arch: 'RISC-V RV32IMAFC · 2 cores',
    clock: '400 MHz',
    rom: 'esp32p4_rev0_rom.elf',
    boards: [
      { id: 'none', label: 'Bare Module' },
      { id: 'waveshare-p4-lcd35', label: 'Waveshare P4 LCD 3.5"' },
    ],
    demos: [
      { id: 'p4-hello', label: 'Hello World (SMP)', board: 'none', bl: 'p4-hello-smp-bootloader.bin', pt: 'p4-hello-ptable.bin', app: 'p4-hello-smp_world.bin' },
      { id: 'p4-lcd35', label: 'Waveshare LCD 3.5"', board: 'waveshare-p4-lcd35', rom: 'esp32p4_rev300_rom.elf', bl: 'p4-scintilla-lcd35-bootloader.bin', pt: 'p4-scintilla-lcd35-ptable.bin', app: 'p4-scintilla-lcd35.bin', flashMb: 16, psramMb: 32 },
    ],
  },
  esp32s31: {
    arch: 'RISC-V RV32IMAFC · 2 cores',
    clock: '320 MHz',
    rom: 'esp32s31_rev0_rom.elf',
    boards: [
      { id: 'none', label: 'Bare Module' },
      { id: 'mosaico', label: 'ESP-Mosaico (16M/16M)' },
    ],
    demos: [
      { id: 's31-mosaico', label: 'ESP-Mosaico Demo', board: 'mosaico', bl: 's31-mosaico-demo-bootloader.bin', pt: 's31-mosaico-demo-ptable.bin', app: 's31-mosaico-demo.bin', flashMb: 16, psramMb: 16 },
    ],
  },
};

const $ = (id) => document.getElementById(id);
const chipSelect = $('chip-select');
const demoSelect = $('demo-select');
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
const adcSlider = $('adc-slider');
const adcVal = $('adc-val');
const tempSlider = $('temp-slider');
const tempVal = $('temp-val');
const imuSelect = $('imu-select');

let worker = null;
let wasmReady = false;
let running = false;
let loadedFw = null;
let rotation = 0;
let resolveCreate = null;
let resolveStart = null;
let netFrames = 0;
let bleEvents = 0;
let radioFrames = 0;
let logBuffer = '';
let consoleDirty = false;

function setStatus(state, text) {
  statusPill.className = `pill ${state}`;
  statusPill.textContent = text;
}

function appendConsole(text) {
  logBuffer += text;
  if (logBuffer.length > 100_000) logBuffer = logBuffer.slice(-60_000);
  if (!consoleDirty) {
    consoleDirty = true;
    requestAnimationFrame(() => {
      consoleDirty = false;
      consoleEl.textContent = logBuffer;
      consoleEl.scrollTop = consoleEl.scrollHeight;
    });
  }
}

function appendTrace(text) {
  if (gpioTraceEl.firstElementChild?.classList.contains('muted')) gpioTraceEl.innerHTML = '';
  const row = document.createElement('div');
  row.textContent = `${new Date().toLocaleTimeString()}  ${text}`;
  gpioTraceEl.appendChild(row);
  while (gpioTraceEl.children.length > 200) gpioTraceEl.firstChild.remove();
  gpioTraceEl.scrollTop = gpioTraceEl.scrollHeight;
}

function sendJson(obj) {
  if (worker && running) worker.postMessage({ op: 'text', data: JSON.stringify(obj) });
}

function populateBoardsAndDemos() {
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
  demoSelect.innerHTML = '';
  for (const d of info.demos) {
    const opt = document.createElement('option');
    opt.value = d.id;
    opt.textContent = d.label;
    demoSelect.appendChild(opt);
  }
  const custom = document.createElement('option');
  custom.value = '';
  custom.textContent = 'Custom / Upload .bin';
  demoSelect.appendChild(custom);
  if (info.demos.length > 0) {
    demoSelect.value = info.demos[0].id;
    boardSelect.value = info.demos[0].board;
  }
}

function currentDemo() {
  const info = CHIPS[chipSelect.value];
  return info.demos.find((d) => d.id === demoSelect.value) || null;
}

function handleBin(buf) {
  const bytes = new Uint8Array(buf);
  if (bytes.length < 5) return;
  const kind = bytes[0];
  if (kind !== 1) return; // type 1 = primary RGB565 display frame
  const width = bytes[1] | (bytes[2] << 8);
  const height = bytes[3] | (bytes[4] << 8);
  if (!width || !height || bytes.length < 5 + width * height * 2) return;
  if (screen.width !== width || screen.height !== height) {
    screen.width = width;
    screen.height = height;
    $('display-res').textContent = `${width} × ${height}`;
  }
  const img = ctx.createImageData(width, height);
  const dst = img.data;
  let o = 5;
  for (let i = 0; i < width * height; i++) {
    const p = bytes[o] | (bytes[o + 1] << 8);
    o += 2;
    const d = i * 4;
    dst[d] = ((p >> 11) & 0x1f) * 255 / 31;
    dst[d + 1] = ((p >> 5) & 0x3f) * 255 / 63;
    dst[d + 2] = (p & 0x1f) * 255 / 31;
    dst[d + 3] = 255;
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

function handleText(raw) {
  let msg;
  try { msg = JSON.parse(raw); } catch { appendConsole(raw); return; }
  switch (msg.t) {
    case 'serial':
      if (msg.data && msg.src !== 'usb') appendConsole(msg.data);
      break;
    case 'stat':
      if (typeof msg.time === 'number') $('m-time').textContent = `${msg.time.toFixed(2)} s`;
      if (typeof msg.insns === 'number') $('m-insns').textContent = msg.insns.toLocaleString();
      if (typeof msg.speed === 'number') $('m-speed').textContent = `${msg.speed.toFixed(2)}×`;
      break;
    case 'ring':
      renderLeds(msg.leds);
      break;
    case 'panel':
      if (msg.label) $('display-title').textContent = msg.label;
      if (msg.w && msg.h) $('display-res').textContent = `${msg.w} × ${msg.h}`;
      break;
    case 'camera-error':
      appendConsole(`[camera] ${msg.message}\n`);
      break;
    default:
      break;
  }
}

async function fetchBytes(url) {
  const res = await fetch(url);
  if (!res.ok) throw new Error(`HTTP ${res.status} loading ${url}`);
  return res.arrayBuffer();
}

async function initWorker() {
  if (worker) return;
  try {
    setStatus('idle', 'Loading WASM…');
    worker = new Worker('./wasm/worker.js', { type: 'module' });
    worker.onmessage = (ev) => {
      const m = ev.data || {};
      if (m.ready) {
        wasmReady = true;
        setStatus('idle', 'Ready');
        appendConsole('[esp32-emu] WebAssembly engine ready.\n');
      } else if (m.created !== undefined) {
        if (m.created) appendConsole(`[esp32-emu] Created ${chipSelect.value} (${boardSelect.value}).\n`);
        else appendConsole(`[esp32-emu] Failed to create ${chipSelect.value} (${boardSelect.value}).\n`);
        if (resolveCreate) { const fn = resolveCreate; resolveCreate = null; fn(!!m.created); }
      } else if (m.started !== undefined) {
        if (resolveStart) { const fn = resolveStart; resolveStart = null; fn(!!m.started); }
      } else if (m.text) {
        handleText(m.text);
      } else if (m.log) {
        appendConsole(m.log + (m.log.endsWith('\n') ? '' : '\n'));
      } else if (m.pace) {
        if (typeof m.pace.speed === 'number') $('m-speed').textContent = `${m.pace.speed.toFixed(2)}×`;
      } else if (m.bin) {
        handleBin(m.bin);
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
      } else if (m.stopped !== undefined && running) {
        running = false;
        btnRun.disabled = false;
        btnPause.disabled = true;
        setStatus('paused', `Stopped (${m.stopped})`);
      } else if (m.error) {
        setStatus('error', 'Error');
        appendConsole(`[esp32-emu] Error: ${m.error}\n`);
      }
    };
    const bytes = await fetchBytes('./wasm/esp32sim-bridge.wasm');
    worker.postMessage({ op: 'init', wasm: bytes }, [bytes]);
  } catch (err) {
    setStatus('error', 'Serve over HTTP');
    appendConsole(`[esp32-emu] Could not load WASM engine (${err.message}).\n`);
  }
}

async function handleFile(file) {
  if (!file) return;
  loadedFw = { name: file.name, data: await file.arrayBuffer() };
  demoSelect.value = '';
  fwName.textContent = `${file.name} (${(file.size / 1024).toFixed(1)} KB)`;
  appendConsole(`[esp32-emu] Loaded custom firmware ${file.name} (${file.size} bytes).\n`);
}

async function startRun() {
  if (!wasmReady || !worker) {
    appendConsole('[esp32-emu] Engine is not ready yet.\n');
    return;
  }
  const info = CHIPS[chipSelect.value];
  const demo = currentDemo();
  const boardArg = boardSelect.value === 'none'
    ? (chipSelect.value === 'esp32s3' ? 'none' : chipSelect.value)
    : boardSelect.value;
  setStatus('idle', 'Loading firmware…');
  const created = await new Promise((resolve) => {
    resolveCreate = resolve;
    worker.postMessage({
      op: 'create',
      board: boardArg,
      flash_mb: demo?.flashMb ?? 4,
      psram_mb: demo?.psramMb ?? 0,
      jit: true,
      imuMotion: Number(imuSelect.value),
    });
  });
  if (!created) { setStatus('error', 'Create failed'); return; }
  try {
    const romFile = demo?.rom || info.rom;
    if (romFile) {
      const rom = await fetchBytes(`./fw/${romFile}`);
      worker.postMessage({ op: 'load', kind: 0, data: rom }, [rom]);
    }
    if (demo) {
      fwName.textContent = `Preset: ${demo.label}`;
      const [bl, pt, app] = await Promise.all([
        fetchBytes(`./fw/${demo.bl}`),
        fetchBytes(`./fw/${demo.pt}`),
        fetchBytes(`./fw/${demo.app}`),
      ]);
      worker.postMessage({ op: 'load', kind: 1, data: bl }, [bl]);
      worker.postMessage({ op: 'load', kind: 2, data: pt }, [pt]);
      worker.postMessage({ op: 'load', kind: 3, data: app }, [app]);
      appendConsole(`[esp32-emu] Loaded preset "${demo.label}".\n`);
    } else if (loadedFw) {
      const copy = loadedFw.data.slice(0);
      worker.postMessage({ op: 'load', at: 0, data: copy }, [copy]);
    }
  } catch (err) {
    setStatus('error', 'Asset missing');
    appendConsole(`[esp32-emu] Firmware fetch error: ${err.message}\n`);
    return;
  }
  const started = await new Promise((resolve) => {
    resolveStart = resolve;
    worker.postMessage({ op: 'start', appDirect: false });
  });
  if (!started) {
    setStatus('error', 'Boot failed');
    appendConsole('[esp32-emu] Boot failed.\n');
    return;
  }
  running = true;
  btnRun.disabled = true;
  btnPause.disabled = false;
  btnReset.disabled = false;
  setStatus('running', 'Running');
}

function pauseRun() {
  if (!worker) return;
  worker.postMessage({ op: 'stop' });
  running = false;
  btnRun.disabled = false;
  btnPause.disabled = true;
  setStatus('paused', 'Paused');
}

chipSelect.addEventListener('change', populateBoardsAndDemos);
demoSelect.addEventListener('change', () => {
  const demo = currentDemo();
  if (demo) { boardSelect.value = demo.board; fwName.textContent = `Preset: ${demo.label}`; }
});
btnRun.addEventListener('click', startRun);
btnPause.addEventListener('click', pauseRun);
btnReset.addEventListener('click', () => { pauseRun(); startRun(); });

btnRotate.addEventListener('click', () => {
  rotation = (rotation + 90) % 360;
  screen.style.transform = `rotate(${rotation}deg)`;
  btnRotate.textContent = `↻ ${rotation}°`;
});

fwFile.addEventListener('change', (e) => handleFile(e.target.files?.[0]));
dropZone.addEventListener('dragover', (e) => { e.preventDefault(); dropZone.classList.add('drag'); });
dropZone.addEventListener('dragleave', () => dropZone.classList.remove('drag'));
dropZone.addEventListener('drop', (e) => { e.preventDefault(); dropZone.classList.remove('drag'); handleFile(e.dataTransfer?.files?.[0]); });

serialForm.addEventListener('submit', (e) => {
  e.preventDefault();
  const text = serialText.value;
  if (!text) return;
  serialText.value = '';
  sendJson({ t: 'serial', line: text });
  appendConsole(`> ${text}\n`);
});

for (const btn of document.querySelectorAll('#gpio-buttons .gpio-btn')) {
  const pin = Number(btn.dataset.pin);
  const press = (down) => {
    btn.classList.toggle('down', down);
    appendTrace(`GPIO ${pin} → ${down ? 'LOW (pressed)' : 'HIGH (released)'}`);
    sendJson({ t: 'btn', pin, v: down ? 1 : 0 });
  };
  btn.addEventListener('pointerdown', () => press(true));
  btn.addEventListener('pointerup', () => press(false));
  btn.addEventListener('pointerleave', () => { if (btn.classList.contains('down')) press(false); });
}

for (const sw of document.querySelectorAll('#gpio-switches .gpio-btn.switch')) {
  const pin = Number(sw.dataset.pin);
  sw.addEventListener('click', () => {
    const on = sw.dataset.on !== '1';
    sw.dataset.on = on ? '1' : '0';
    sw.classList.toggle('on', on);
    appendTrace(`SW GPIO ${pin} → ${on ? 'HIGH (ON)' : 'LOW (OFF)'}`);
    sendJson({ t: 'gpio', pin, level: on ? 1 : 0 });
  });
}

adcSlider.addEventListener('input', () => {
  const mv = Number(adcSlider.value);
  adcVal.textContent = `${(mv / 1000).toFixed(2)} V`;
  sendJson({ t: 'adc', unit: 1, ch: 0, mv });
});

tempSlider.addEventListener('input', () => {
  const c = Number(tempSlider.value);
  tempVal.textContent = `${c.toFixed(1)} °C`;
  sendJson({ t: 'temp', mc: Math.round(c * 1000) });
});

imuSelect.addEventListener('change', () => {
  appendTrace(`IMU motion → ${imuSelect.value === '1' ? 'Tilt & Shake' : 'At Rest'}`);
});

screen.addEventListener('pointerdown', (e) => {
  const r = screen.getBoundingClientRect();
  const x = Math.round(((e.clientX - r.left) / r.width) * screen.width);
  const y = Math.round(((e.clientY - r.top) / r.height) * screen.height);
  sendJson({ t: 'touch', x, y, down: 1 });
});
screen.addEventListener('pointerup', () => {
  sendJson({ t: 'touch', x: 0, y: 0, down: 0 });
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

populateBoardsAndDemos();
initWorker();
