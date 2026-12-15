# esp32sim as a future OpenHW Studio engine (S3 / C3 / C6)

Status: completed for S3/C3/C6 in this clone only (local branch `md` on upstream
`62d99b74`, MIT). No changes were made under
`OpenHW-studio-frontend` and nothing was pushed. Date: 2026-11-28.

## Prior-work check (required by this repo's AGENTS.md)

Searched `docs/experiments.md` by mechanism and aliases before touching S3
execution/browser work. Related entries: **EX010** (first native board-none S3
boot, superseded), **EX202** / **EX216** (S3/C3/C6 WASM manifests, host Ethernet
relay and I2C timing), and the repeated "eight WASM demos pass" checks in
EX204/EX211/EX262. What is different here: this is **not** a speed, timing-model
or board-behaviour experiment. It asks whether the *published* unified WASM can
be driven by a third-party host (OpenHW's runner) for S3/C3/C6, with no source
change to the boot path, and which host-facing capabilities exist. No prior
entry covers a host-driven bridge ABI or an OpenHW runner port, so no existing
experiment is being retried and no existing result is superseded.

## 1. The host-facing contract, layer by layer

### 1.1 Worker messages (`wasm/worker.js`)

Host → worker (`postMessage`):

| `op` | Payload | Effect / reply |
| --- | --- | --- |
| `init` | `wasm` ArrayBuffer, optional `frameAck`, `touchTrace` | `WebAssembly.instantiate`; imports `env.host_log` plus `createJitHost` from `web/wasm/jit.mjs`. Replies `{ready:true}`. |
| `create` | `board`, `flash_mb`, `psram_mb`, optional `jit`, `experiments`, `smoothDisplay`, `imuMotion` | `esp32sim_new` → `esp32sim_set_jit` → `esp32sim_cpu_hz`. Replies `{created:bool}`. |
| `load` | `kind` (u32) + `data`, or `at` (flash offset) + `data` | `esp32sim_load` / `esp32sim_load_at`. Replies `{loaded, ok}`. |
| `stub`, `wifi`, `wifi-nearby` | `spec` text | `esp32sim_stub_spec` / `esp32sim_wifi` / `esp32sim_wifi_nearby`. |
| `start` | `appDirect` | Applies timing experiments, `esp32sim_boot`, starts the wall-clock loop. Replies `{started}`. |
| `stop` | — | Stops the loop, replies `{stopped:0}`. |
| `text` | `data` JSON string | `esp32sim_in_text` → the machine's WebSocket-protocol dispatcher. |
| `bin` | `data` ArrayBuffer | `esp32sim_in_bin` (camera picture, ≤8 MiB). |
| `frame-ack` | — | Display backpressure credit. |
| `net-create`, `net-load`, `net-stub`, `net-start` | network manifest fields | `esp32sim_net_*` (a network of motes, not used in this spike). |

Worker → host: `{text}` (JSON from the emulator), `{bin}` (ArrayBuffer: type 1
TFT, 2 audio, 4 camera preview, 5 WiFi frames), `{log}`, `{ready}`, `{created}`,
`{loaded}`, `{started}`, `{stopped}`, `{pace:{behind,resyncs,speed,mips}}`,
`{netText}`, `{netStat}`, `{touchTrace}`.

### 1.2 Page glue (`web/emu.js`, `EmuLink`)

`EmuLink.connect(handler, status)` fetches the WASM, sends `init`, and returns
`send(data, timing)`. A string goes to `op:'text'`; binary goes to `op:'bin'`
with transfer. `boot(cfg, files)` issues `create` → `load` → `stub` → `wifi` →
`start`; `KINDS` is `rom:0, bootloader:1, ptable:2, app:3, elf:4, flash:5,
script:6, picture:7`, plus `+0x100` for the P4 co-processor. A manifest
(`wasm/fw/<name>.json`) supplies `board`, `flash_mb`, `psram_mb`, `files`,
`flash_at`, `wifi`, `wifi_nearby`, `stubs`, `app_direct`, `imu_motion`, `nodes`.

### 1.3 Rust sink and dispatcher

`esp-soc/src/web.rs`: `WebServer::queued()` has no sockets; `send_text` /
`send_binary` fill `outbox`; `push_incoming` / `push_incoming_bin` accept host
input; `poll_incoming*` drain it; `take_outbox` drains output. `wasm/src/lib.rs`
wraps exactly these in `esp32sim_out_take/_kind/_ptr/_len` and
`esp32sim_in_text/_in_bin`.

`esp-soc/src/machine/web.rs::web_poll_input()` parses the JSON and calls the
SoC bus. `docs/web-ui.md` is the protocol reference.

## 2. Capability matrix

"Reachable" means a stock host page/runner can do it with the published WASM
and no clone source change. "Source change" names what is missing.

| Capability | Reachable? | Exact op / export / Rust contract | Missing / needed |
| --- | --- | --- | --- |
| Boot firmware | Yes | `create` + `load` kinds 0–7 + `start`; `esp32sim_boot(emu, app_direct)`; `Machine::boot_rom/boot_app` | — |
| UART console in | Yes | `text` `{"t":"serial","line":…,"src":"usb|uart0|uart1"}`, `{"t":"key","data":…}`, `{"t":"bytes","hex":…}`; `SocBus::serial_input`, `SocBus::uart_input` | — |
| UART console out | Yes | `{"t":"serial","src","data"}`; `SocBus::console_take` → `WebServer::send_text`; worker `{text}` | — |
| GPIO input drive | Yes | `text` `{"t":"btn","pin":N,"v":0\|1}` (active-**low**: `v=1` drives 0); `{"t":"gpio","pin":N,"level":"1"}` (direct); `{"t":"strap","v":…}` for ROM straps; `SocBus::gpio_set_input` + `irq_dirty` | `gpio` was documented but absent from the dispatcher; fixed in this clone (see §4). |
| GPIO output observation | **No** (raw level) | `{"t":"stat",…,"gpio_in":"%x"}` is the *input* mask only. Board outputs appear as `ring`, `grid`, type-1 TFT frames and type-2 audio. Rust: `SocBus::gpio_state(pin) -> GpioState{output, output_enable, pull_up, pull_down}`, `observe_gpio`, `take_gpio_events`; `BoardModel::gpio_output_at/gpio_changes` | No WASM export or worker message. Added `esp32sim_bridge_gpio_get` and `esp32sim_bridge_gpio_take` here. |
| I2C device / host reply | **No** | Rust: `BoardModel::i2c_devices() -> Vec<(bus, addr, Box<dyn I2cDevice>)>`; `I2cDevice::{start_address,start,write,read,stop,pins}` in `esp-periph/src/i2c.rs`; `I2c::attach/detach/clear_devices` | No JS op to attach a device or supply read bytes. Added pre-boot `esp32sim_bridge_i2c_set/take`. |
| SPI device / host reply | **No** | Rust: `BoardModel::{spi_tx,spi_transfer,spi_transfer_pins,uses_spi_pins}`, `SpiPins`, `GpSpi` hosts 2/3 | No JS op. Added `esp32sim_bridge_spi_set/take` (fixed MISO per host). |
| One-wire devices | **No** | Only RMT bit streams (`BoardModel::rmt_frame(pin, bits)`) and GPIO edges (`gpio_output_at`, `uses_gpio_waveform`); e.g. WS2812 is a board model, not a generic one-wire bus | A new board/device model is required for any new one-wire peripheral; no bus protocol message exists. |
| PWM observation | **No** | Rust: `SocBus::pwm_output(pin) -> Option<(f64,u32)>`; LEDC/MCPWM register models documented in `docs/peripherals.md`; `BoardModel::camera_frame_with_clock` uses the same clock closure | No export/message. Could add one `esp32sim_pwm` export in the pattern of §4. |
| ADC input | **No** | Rust: `SocBus::analog_set(pin, AnalogSource)`, `adc_set_raw(pin, raw)`, `adc_observation(pin)` | No export/message; would need new ABI (and a JS waveform source). |
| I2S host PCM | **No** (out yes) | Out: type-2 audio from `SocBus::audio()`. In: `SocBus::i2s_input(port)`, `attach_pcm_sources`, `PcmSources` (CLI `--i2s-tone` / scripts) | No JS op to push PCM; new ABI needed. |
| Camera | Yes (RGBA) | `bin` `[3, w u16le, h u16le, RGBA…]` → `WebServer::push_incoming_bin` → `BoardModel::set_camera_picture`; out: type-4 preview; errors `{"t":"camera-error"}` | Baseline JPEG is a Rust-only path (`BoardModel::set_camera_jpeg`). |
| Touch / buttons / knob | Yes | `{"t":"touch","x","y","down"}`, `{"t":"btn",…}`, `{"t":"knob","d":±n}`, `{"t":"knobpress","v"}`; `SocBus::touch_input`, `BoardModel::touch/touch_at/named_pin/encoder` | — |
| Reset / boot straps | Yes | `{"t":"reset"}`, `{"t":"strap","v":…}` | — |
| WiFi / Ethernet / NAT / BLE | Partly | `create` → `wifi`/`wifi-nearby`; `esp32sim_netmon`, `esp32sim_ethernet_relay/take/receive`, `esp32sim_nat_relay/take/event`, `esp32sim_ble_*`; see `docs/wasm.md` | No worker ops for the relay/NAT/BLE exports yet; a custom host can call the WASM ABI directly. Out of scope for the minimal bridge. |
| Cycle-controlled stepping | **Yes, via ABI** | `esp32sim_run(emu, cycles:u32, unix_ms:f64)` runs exactly `cycles` more emulated cycles; `esp32sim_cycles`, `esp32sim_insns`; `MachineApi::run_slice` sets `max_cycles = bus.cycles() + cycles`. `tools/wasm-test.mjs` drives 2 M-cycle slices. Worker `loop()` is deliberately wall-paced, not cycle-paced. | No worker `step` op; a deterministic runner must instantiate the WASM itself (as `wasm-test.mjs` does) rather than use `worker.js`. No source change needed for the ABI. |
| Scheduling quantum / pacing | Yes | `create.experiments=[["esp32sim_set_quantum",N]]` (64–4096, multiple of 64, pre-boot; default 256 on wasm32, 64 native); `esp32sim_set_approximate_jit_timing(cpi,quantum)` via `experiments.mjs`; worker `pacing.mjs` caps slices at 2 M cycles, yields after 8 ms when interactive / 25 ms otherwise, resyncs when >0.5 s behind | Deterministic hosts should bypass worker pacing. |

## 3. Board names for the three target chips

From `esp32s3::board::make_board`, `esp32c6::board::make_board` and the
selection logic at the top of `wasm/src/lib.rs::esp32sim_new`:

- **ESP32-S3**: `atech14`/`atech`, `stopwatch`/`m5stack-stopwatch`,
  `waveshare-cam`/`waveshare`, `waveshare-lcd4b`/`lcd4b`,
  `waveshare-amoled18-v2`/`amoled18-v2`, bare module `none`/`bare`.
  There is **no** board literally named `esp32s3`: use `none` for a bare S3.
- **ESP32-C3**: `esp32c3`/`c3` only. The C3 has no `make_board`; it is a
  console-only machine with `esp_soc::NoBoard`. Any other board name will not
  select the C3.
- **ESP32-C6**: `esp32c6`/`c6` (bare C6, special-cased),
  `waveshare-c6-lcd147`/`c6-lcd147`/`lcd147`, `xiao-esp32c6`/`xiao-c6`/`xiao`.
  **Gotcha:** `none`/`bare` selects the bare **S3**, not the C6.

Mask ROM files used by the public hello manifests: `esp32s3_rev0_rom.elf`,
`esp32c3_rev3_rom.elf`, `esp32c6_rev0_rom.elf`. Flash/PSRAM: S3 8/2, C3 4/0,
C6 4/0 (as in `web/wasm/fw/*.json`).

## 4. Source changes made in this clone (minimal bridge)

Four Rust files changed; no per-chip crate or `esp-soc` bus/trait was modified
except the four-line web input dispatcher addition. All new ABI symbols are
additive: `esp32sim_new` still creates exactly the old machine, with no bridge
allocated. The rebuilt artifact carrying them is
`wasm/esp32sim-bridge.wasm` (see §7 for hash and export inspection).

1. **`wasm/src/host_bridge.rs` (new)** — a `BridgeBoard` decorator around
   `Box<dyn BoardModel>` that forwards every `BoardModel` callback and overrides
   only `gpio_changes`, `gpio_output_at`, `i2c_devices`, `spi_tx`,
   `spi_transfer` and `spi_transfer_pins`. Shared state is an
   `Arc<Mutex<BridgeState>>`: 1024-entry GPIO edge ring, per `(bus,addr)` I2C
   read queue + captured writes + NACK flag, and per GP-SPI host (2/3) MISO
   queue with a per-transfer cursor + captured MOSI (caps 8192 bytes). Exports:

   | Export | Contract |
   | --- | --- |
   | `esp32sim_new_bridge(...)` | Like `esp32sim_new`, with the board decorator installed on S3/C3/C6. |
   | `esp32sim_bridge_gpio_set(e,pin,level)` | Direct, non-inverted drive; sets `irq_dirty`. 0/1. |
   | `esp32sim_bridge_gpio_release(e,pin)` | Releases host drive so pad pulls resolve again. 0/1. |
   | `esp32sim_bridge_gpio_get(e,pin)` | Bitmask: 1 input level, 2 output latch, 4 output enable, 8 pull-up, 16 pull-down; `-1` for unsupported pins. |
   | `esp32sim_bridge_gpio_take(e,ptr,cap)` | Drains output edges, 16 bytes each: `u64le cycle, u8 pin, u8 level, 6 reserved`. Edges seen through `gpio_changes` (no timestamp) carry cycle 0; edges from `gpio_output_at` carry the bus cycle. |
   | `esp32sim_bridge_i2c_set(e,bus,addr,ptr,len)` | Bytes returned to guest I2C reads in order (0xff when exhausted). Refreshes the bus device list when the machine has not booted, so a new address works before `start`. |
   | `esp32sim_bridge_i2c_take(e,bus,addr,ptr,cap)` | Drains bytes the guest wrote to that device. |
   | `esp32sim_bridge_i2c_nack(e,bus,addr,nack)` | Selects ACK/NACK for address and data bytes. |
   | `esp32sim_bridge_spi_set(e,host,ptr,len)` | MISO bytes for GP-SPI host 2 or 3, appended behind any unconsumed tail (consumed prefix dropped), consumed one transfer at a time, padded with 0xff past the supplied tail without consuming later appends. |
   | `esp32sim_bridge_spi_take(e,host,ptr,cap)` | Drains MOSI bytes from that host. |
   | `esp32sim_bridge_pwm_hz(e,pin)` / `esp32sim_bridge_pwm_duty(e,pin)` | Routed LEDC/MCPWM snapshot from `SocBus::pwm_output`; -1 / `u32::MAX` when none. |
   | `esp32sim_bridge_adc_set(e,pin,raw)` / `esp32sim_bridge_adc_get(e,pin)` | Post-attenuation 12-bit ADC input and `(generation<<16)|raw` observation. |
   | `esp32sim_bridge_i2s_pcm(e,port,ptr,len)` | Pushes stereo i16le frames to `SocBus::i2s_input`. |

2. **`wasm/src/lib.rs`** — `mod host_bridge`, an `Emu.bridge` field, a private
   `new_impl(..., bridge: bool)`, and `esp32sim_new_bridge`, which installs the
   decorator for S3/C3/C6 (other chips are refused with a `host_log` message and
   a null handle). C3 gets `attach_board_devices()` in bridge mode; S3/C6 keep
   their existing call.

3. **`wasm/src/machine.rs`** — `MachineKind::attach_devices()`, used by
   `esp32sim_bridge_i2c_set` to refresh the concrete S3/C3/C6 bus device list
   after a new host address is configured. This was the root cause of the first
   I2C iteration failure: `attach_board_devices` runs at `create`, before a host
   can call `i2c_set`.

4. **`esp-soc/src/machine/web.rs` (+4 lines)** — implements the `gpio` text
   message already listed in `docs/web-ui.md:70` but missing from the
   dispatcher. It drives pin/level directly (unlike the active-low `btn` op).

Remaining limitations: no generic one-wire bus model exists to bridge (only
RMT/GPIO waveforms), there is no worker `step` op, and chips other than
S3/C3/C6 are refused. I2C replies are scripted per read and MOSI writes are
captured, but replies are not keyed by the written register address; SPI replies
are a sequential byte stream per host, not keyed by CS/pins. I2C NACK is a
simple flag, not a per-byte script. The decorator owns no device timing —
replies arrive through the existing board callbacks at the bus's device ticks.

## 5. Build and test checks (actually run)

Toolchain present: rustc / cargo **1.99.1**; target `wasm32-unknown-unknown`
installed.

- `cargo check -p esp32sim-wasm` — **pass**.
- `cargo clippy --workspace --all-targets -- -D warnings` — **fails before
  reaching the new code** on a pre-existing upstream lint in
  `esp32s31/src/soc.rs:410` (`clippy::needless_range_loop`). That file is not
  modified by this spike (clean in `git diff`). Re-running the same lint with
  `-A clippy::needless_range_loop` is used below to check our changes.
- `cargo clippy -p esp32sim-wasm -p esp-soc --all-targets -- -D warnings -A clippy::needless_range_loop` — result recorded in §7.
- `cargo clippy --release --target wasm32-unknown-unknown -p esp32sim-wasm --features jit-tests -- -D warnings` — also stops on the same pre-existing S31 lint; no result is claimed from it beyond that.
- `ESP32SIM_ROM_DIR=/tmp/opencode/esp32sim-probe/fw cargo test --workspace -- --include-ignored --skip external_` — result in §7.
- `cargo build --release --target wasm32-unknown-unknown -p esp32sim-wasm` plus a Node `WebAssembly.Module.exports` check — result in §7.

## 6. Boot proof of the prebuilt unified WASM (S3, C3, C6)

Artifact: `wasm/esp32sim.wasm`, 4,868,280 bytes,
SHA-256 `82a557c94d8bd7d0ece4c846f6f6a6cbd77349e43bedbaed35071c2d687149e9`
(md5 `0b72c36ac59be5c3d42ea413905e124c`, per `wasm/PREBUILT.md`). This is the
single published module containing all chips; the chip is chosen by `board` at
`create` time.

Harness (kept **outside** both repos, in `/tmp/opencode/esp32sim-probe/`):
- `index.html` drives `wasm/worker.js` directly: `init` → `create` → four
  `load`s → `start`; records every `{text}`, `{pace}`, `{log}` and status
  message in `window.__evidence`.
- `drive.cjs` loads it with Playwright from
  `/home/danish1075/Documents/simulator/OpenHW-studio-frontend/node_modules/playwright`
  (Chromium, headless), waits until serial output contains `Hello world!` **and**
  the machine's `stat.time` reaches 3.00 emulated seconds, then sends `stop`.
- Static server: `python3 -m http.server 8791 --bind 127.0.0.1` serving that
  temp directory. `jit.mjs` and `pacing.mjs` plus the firmware images were
  downloaded from `https://mikroverk.github.io/esp32sim/wasm/` into the temp
  directory; nothing was written into the frontend repo.
- Manifests: `hello.json`, `c3-hello.json`, `c6-hello.json` from that site;
  images: `esp32s3_rev0_rom.elf`, `esp32c3_rev3_rom.elf`,
  `esp32c6_rev0_rom.elf`, and each chip's public `*-bootloader.bin`,
  `*-ptable.bin`, `*-hello_world.bin`. Result JSON:
  `/tmp/opencode/esp32sim-probe/boot-evidence.json`, copied for retention to
  `wasm/openhw-boot-evidence.json` in this clone (SHA-256
  `a4061cd54d2c93e224252a91a4df4d70a5123519b9a7b7fc0841844d58c76bc0`).
  The proof was re-run after a harness interruption; the numbers below are from
  the final clean run.

Results (all three loads returned `ok:true`, `{board}` announced the expected
chip, no console errors, no emulator log errors):

| Manifest / board | Serial evidence | Time and instruction evidence | Worker pace |
| --- | --- | --- | --- |
| `hello`, board `none` → `{"chip":"esp32s3"}` | ESP-ROM `esp32s3-20210327`, `I (33) main_task: Calling app_main()`, `Hello world!` twice (boot + `esp_restart`) | 150 `stat` messages; final `time=3.00 s`, `insns=4,294,733` (≈1.43 Minsn/s average; the hello app mostly idles) | last `mips=0.276`, `speed=0.9997` emulated s / wall s, `resyncs=0` |
| `c3-hello`, board `esp32c3` → `{"chip":"esp32c3"}` | ESP-ROM `esp32c3-api1-20210207`, ESP-IDF v5.5.4 2nd-stage bootloader, `I (28) main_task: Calling app_main()`, `Hello world!` twice | final `time=3.00 s`, `insns=480,001,534` (≈160.0 Minsn/s average) | last `mips=159.98`, `speed=0.9999`, `resyncs=0` |
| `c6-hello`, board `esp32c6` → `{"chip":"esp32c6"}` | ESP-ROM `esp32c6-20220919`, ESP-IDF v5.5.4 2nd-stage bootloader, `Hello world!` twice | final `time=3.00 s`, `insns=480,003,128` (≈160.0 Minsn/s average) | last `mips=160.18`, `speed=1.0011`, `resyncs=0` |

The `speed` values are the worker's own emulated-seconds-per-wall-second
telemetry, not a controlled benchmark; an earlier run showed C3 pacing windows
between 0.890 and 1.089. No source was changed for this proof. Some console
lines appear twice/interleaved because the ROM mirrors its console to UART0 and
USB-Serial/JTAG and the page merges both sources. The first harness attempt used
string load kinds and produced `invalid header` loops; the harness was corrected
to numeric kinds (`rom:0, bootloader:1, ptable:2, app:3`) and the clean run above
is the one reported.

## 7. Check results

- `cargo check -p esp32sim-wasm`: pass.
- `cargo clippy -p esp32sim-wasm -p esp-soc --all-targets -- -D warnings -A clippy::needless_range_loop`: **pass (exit 0)**. The `-A` is only for the pre-existing upstream `esp32s31/src/soc.rs:410` lint that blocks the unmodified workspace-wide Clippy command (`cargo clippy --workspace --all-targets -- -D warnings` fails there before reaching this spike's code). `esp32s31/src/soc.rs` is not modified here.
- The wasm32 Clippy command from CI also stops at that same pre-existing S31 lint; no independent result is claimed from it.
- `ESP32SIM_ROM_DIR=/tmp/opencode/esp32sim-probe/fw cargo test -p esp32sim-wasm -p esp-soc -- --include-ignored --skip external_`: **all green** (254 + 18 + 7 + 13 + 1 + 5 + 14 + 7 + 5 tests, 0 failed). The first attempt failed one S31 ABI test solely because `esp32s31_rev0_rom.elf` was missing from the temp ROM directory; it was downloaded from the Pages site and the rerun passed. Nothing was changed to make that test pass.
- Rebuild command: `. ./tools/wasm-rustflags.sh && cargo build --release --target wasm32-unknown-unknown -p esp32sim-wasm && cp target/wasm32-unknown-unknown/release/esp32sim_wasm.wasm wasm/esp32sim-bridge.wasm && wasm-opt -O3 -g -o wasm/esp32sim-bridge.wasm wasm/esp32sim-bridge.wasm` — pass.
- Rebuilt artifact: `wasm/esp32sim-bridge.wasm`, 4,277,769 bytes, SHA-256 `ab1258af00e662c814c8398bb597b8dcf218219f49a4661055469449a49b4db4`. Node `WebAssembly.Module.exports` confirms all 15 bridge exports are present (`wasm/openhw-bridge-exports.json`, `missing: []`): `esp32sim_new_bridge`, the six GPIO exports, three I2C (`set/take/nack`), two SPI (`set/take`), two PWM (`hz/duty`), two ADC (`set/get`) and one I2S (`pcm`). `esp32sim_new` is unchanged and still boots all three chips (§9).
- The original pre-built `wasm/esp32sim.wasm` has **none** of these exports; it remains the untouched published artifact used for the historical worker boot proof in §6.

## 8. Verdict and estimated port size

**Feasible.** The published single WASM boots unmodified IDF `hello_world` on
S3, C3 and C6 at roughly real time with correct chip identity, console and
instruction counters. A future OpenHW runner can reuse the manager-side
protocol (create/load/start/stop, serial in/out, touch, camera RGBA) with no
upstream change. The genuinely missing pieces for a runner that models external
devices are host-controlled I2C/SPI replies and raw GPIO output reads; this
clone now exposes a minimal additive ABI for exactly those, but it requires a
WASM rebuild and a runner-side wrapper rather than a change to `worker.js`.

Rough port size (engineering estimate, not measured):

| Piece | Estimate |
| --- | --- |
| Runner adapter for boot, images, serial, GPIO/touch/camera via the stock ABI | 150–250 lines of TypeScript |
| Deterministic cycle stepping through the raw WASM ABI (bypassing `worker.js` pacing) | ~50 lines + the existing `createJitHost`/`host_log` imports |
| Runner-side device bridge over the new exports (I2C/SPI/GPIO; reply queues, edge decode) | 100–150 lines TS; Rust change here 343 new lines + 39 lines in `lib.rs` + 4 lines in `esp-soc` |
| Full parity with today's patched `esp32-emu` (board panels, WiFi/NAT, BLE, audio, camera JPEG, PWM/ADC/I2S) | Multi-week separate effort; not required to evaluate S3/C3/C6 |

Recommendation: evaluate the stock WASM first with the runner-side adapter; only
rebuild with this bridge if the evaluation needs host-driven I2C/SPI devices.
Do not merge this clone's source changes upstream without review: the board
decorator forwards ~45 `BoardModel` methods and needs per-device timing tests.

## 9. Completion table (S3 / C3 / C6)

All rows below are checked in the evidence JSON files named in the table. The
rebuilt WASM SHA-256 `ab1258af…` is the artifact for every row; all 15 exports
are present (`wasm/openhw-bridge-exports.json`). Boot uses stock `esp32sim_new`;
bus proofs use `esp32sim_new_bridge`.

| Chip | Exports present | Boot proof (rebuilt module) | GPIO proof | I2C proof | SPI proof | Remaining gaps |
| --- | --- | --- | --- | --- | --- | --- |
| ESP32-S3 (`none`) | 15/15 | `openhw-s3-boot-rebuilt-evidence.json`: board `esp32s3`, `Hello world!` ×2, 3.00 s, 4,294,604 insns, 149 `stat`, all checks green | `openhw-s3-bridge-evidence.json`: guest prints `GPIO4=1` after host `gpio_set(4,1)`; `gpio_get(4)&1=1`; 4 captured GPIO5 edges (both levels) | guest prints `I2C=DEADBEEF` after host reply `DE AD BE EF` at bus 0 / 0x42; captured write `10` (register pointer) | guest prints `SPI=11223344` after host MISO `11 22 33 44`; captured MOSI `9abcdef0` | No generic one-wire bus; SPI replies not keyed by CS/pins; no worker `step` op |
| ESP32-C3 (`esp32c3`) | 15/15 | `openhw-c3-boot-rebuilt-evidence.json`: board `esp32c3`, `Hello world!` ×2, 3.00 s, 480,000,000 insns, 150 `stat`, all checks green | same: `GPIO4=1`, `gpio_get&1=1`, 4 GPIO5 edges | same: `I2C=DEADBEEF`, captured write `10` | same: `SPI=11223344`, MOSI `9abcdef0` | C3 has no `make_board` (console-only); same generic gaps |
| ESP32-C6 (`esp32c6`) | 15/15 | `openhw-c6-boot-rebuilt-evidence.json`: board `esp32c6`, `Hello world!` ×2, 3.00 s, 480,000,000 insns, 149 `stat`, all checks green | same: `GPIO4=1`, `gpio_get&1=1`, 4 GPIO5 edges | same: `I2C=DEADBEEF`, captured write `10` | same: `SPI=11223344`, MOSI `9abcdef0` | Same generic gaps |

Guest firmware: a single Arduino sketch (`wasm/openhw-probe/bridge_probe.ino`)
compiled with `arduino-cli` 1.5.1 and esp32 core 3.3.10 for FQBNs
`esp32:esp32:esp32s3`, `esp32:esp32:esp32c3`, `esp32:esp32:esp32c6`; its app,
bootloader and partition-table binaries are retained under
`wasm/openhw-probe/fw/{s3,c3,c6}/`. It prints `BRIDGE-START`, drives GPIO5 high
then low, polls GPIO4, writes `0x10` and reads four bytes from I2C 0x42, clocks
four MOSI bytes out of GP-SPI2 and prints the four MISO bytes, then prints
`BRIDGE-DONE`. Harnesses: `wasm/openhw-probe/boot-proof.mjs` and
`wasm/openhw-probe/bridge-proof.mjs` drive the WASM ABI directly with the
existing `web/wasm/jit.mjs` host imports.

### Iterations and root causes fixed (all three chips re-run after each fix)

1. First S3 bridge run: `board`, boot, GPIO input and `BRIDGE-DONE` passed, but
   `I2C=`, `SPI=11111111` and four bogus `pin=0,level=0` edges. Cause: the
   harness passed a JS `ArrayBuffer.byteOffset` as a WASM pointer, so capture
   wrote to WASM address 0 and the JS buffers stayed zero. Fixed by allocating
   output buffers with `esp32sim_alloc` and copying out with `memory.slice`.
2. I2C root cause: `attach_board_devices()` ran during `esp32sim_new_bridge`,
   before the host could call `esp32sim_bridge_i2c_set`, so no device at 0x42
   existed. Added `MachineKind::attach_devices()` and call it from `i2c_set`
   while `!booted`; the guest then read `DE AD BE EF` and the host captured
   the `10` register-pointer write.
3. SPI root cause: the bridge returned the same reply slice from index 0 for
   every transfer, so four `SPI.transfer()` calls each got `0x11`. Added a
   per-transaction cursor to `SpiSlot`, reset by `spi_set`; the guest then read
   `11 22 33 44`.
4. Added the remaining small bridges named in the request: I2C NACK flag,
   PWM hz/duty snapshots, ADC raw set/observation and stereo I2S PCM push.
   Clippy flagged two style issues in the I2S addition (`manual_is_multiple_of`,
   `chunks_exact`); both were fixed, and clippy/tests/rebuild/all six proofs were
   re-run with the final artifact.

No disabled or failing check remains for these three chips. The only intentionally
unmodelled item from the requested list is a **generic one-wire bus**: the
emulator has RMT/GPIO waveform callbacks and board-specific one-wire-like
devices, but no one-wire transaction model for a host device to attach to.
Adding one would be a new peripheral model, not a bridge export.

## 10. Browser / component matrix and speed (rebuilt WASM)

All numbers in this section come from
`wasm/openhw-{s3,c3,c6}-components-evidence.json`. Artifact is the same
`wasm/esp32sim-bridge.wasm`, SHA-256
`ab1258af00e662c814c8398bb597b8dcf218219f49a4661055469449a49b4db4`.
Harness: `wasm/openhw-probe/components-proof.mjs`, driven directly against the
WASM ABI under Node/Playwright's host runtime with the compiled Arduino guest
`wasm/openhw-probe/components_probe.ino` (esp32 core 3.3.10, `arduino-cli` 1.5.1).
The browser harness uses the same WASM module and host imports as the page
worker; OpenHW Studio's worker/board wiring is deliberately untouched.

### Component matrix (all assertions green on all three chips)

| Component | Guest serial needle | Host-observed truth |
| --- | --- | --- |
| GPIO LED + button | `BTN=1` | Host `gpio_set(4,1)`; `gpio_take` captured pin-5 high and low LED edges. |
| I2C EEPROM | `EEPROM=DEADBEEF` | Host reply bytes `de ad be ef` at bus 0 / 0x42; `i2c_take` captured register pointer `10`. |
| I2C display sink (SSD1306-style) | `SSD1306=OK` | `i2c_take` at 0x3c captured exactly `00 a0 a1 a2 a3 a4 a5 a6 a7 a8 a9 aa ab ac ad ae af` (control byte + 16-byte framebuffer). |
| SPI shift register / display | `MAX7219=1122334455667788` | Host MISO `11 22 33 44 55 66 77 88`; `spi_take` captured MOSI `9a bc de f0 01 02 03 04`. |
| PWM actuator | `PWM=ATTACHED` | `pwm_hz(16)=1000.0`, `pwm_duty(16)=6656` (26/255 of 65535) on all chips. |
| ADC potentiometer | `ADC=2048` | `adc_set(2,2048)`; `adc_get(2)` returned raw `0x800` (2048). |
| I2S audio | `I2S=2,4660` | Host pushed stereo frame bytes `34 12 78 56` to port 0; guest read 2 bytes as sample `0x1234` (4660). |
| One-wire | — | **BLOCKED / not testable**: no generic one-wire transaction model exists in the emulator; only RMT/GPIO waveform callbacks and board-specific devices. No bridge export can be added without first modelling the bus. |

First component iteration on S3 failed only `pwm_snapshot`: the guest printed
`ledc: requested frequency 50 and duty resolution 8 can not be achieved ... div_param=0`
and the bridge correctly returned `pwm_hz=-1` (no running PWM). The sketch was
changed from 50 Hz to 1 kHz (still 8-bit, duty 26) and recompiled for all three
chips; the second iteration passed every assertion. No Rust source change was
needed, so `cargo check -p esp32sim-wasm` and the ABI tests still pass, and the
earlier boot/bridge proofs were re-run green after the change.

### Component-run speed (emulated seconds, wall ms, instructions, MIPS, ratio)

| Chip | Emulated s | Wall ms | Instructions | MIPS | Guest/wall |
| --- | ---: | ---: | ---: | ---: | ---: |
| S3 | 0.133 | 1,318.4 | 5,203,469 | 3.95 | 0.10 |
| C3 | 0.138 | 440.9 | 22,000,000 | 49.89 | 0.31 |
| C6 | 0.138 | 263.0 | 22,000,000 | 83.65 | 0.52 |

These runs stop at `COMP-DONE` rather than a fixed horizon; the wall time
includes one-off LEDC/I2S/GDMA driver setup, so they are not throughput
benchmarks.

### Fixed-window speed: two runs per chip

"Emulated" runs stop at 3.00 emulated seconds; "wall" runs stop after ~3 wall
seconds (a 1 M-cycle slice can overshoot the wall target). All runs booted from
real ROM/bootloader/partition/app, announced the expected chip and printed
`Hello world!`; no run stopped with an error.

| Chip | Window | Run | Emulated s | Wall ms | Instructions | MIPS | Guest/wall |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| S3 | emulated 3 s | 1 | 3.000 | 477.5 | 4,294,604 | 8.99 | 6.283 |
| S3 | emulated 3 s | 2 | 3.000 | 343.4 | 4,294,604 | 12.51 | 8.735 |
| S3 | wall ~3 s | 1 | 22.025 | 3,456.4 | 16,512,568 | 4.78 | 6.372 |
| S3 | wall ~3 s | 2 | 11.017 | 3,230.9 | 9,994,629 | 3.09 | 3.410 |
| C3 | emulated 3 s | 1 | 3.000 | 3,095.4 | 480,000,000 | 155.07 | 0.969 |
| C3 | emulated 3 s | 2 | 3.000 | 2,382.3 | 480,000,000 | 201.49 | 1.259 |
| C3 | wall ~3 s | 1 | 8.175 | 3,000.0 | 1,308,000,000 | 436.00 | 2.725 |
| C3 | wall ~3 s | 2 | 7.394 | 3,001.2 | 1,183,000,000 | 394.18 | 2.464 |
| C6 | emulated 3 s | 1 | 3.000 | 477.5 | 480,000,000 | 1,005.30 | 6.283 |
| C6 | emulated 3 s | 2 | 3.000 | 398.0 | 480,000,000 | 1,205.99 | 7.537 |
| C6 | wall ~3 s | 1 | 24.488 | 3,000.3 | 3,918,000,000 | 1,305.86 | 8.162 |
| C6 | wall ~3 s | 2 | 16.137 | 3,000.6 | 2,582,000,000 | 860.48 | 5.378 |

These are **unpaced direct-ABI runs on one host**, not browser wall-clock
pacing (the worker deliberately paces to real time and its `mips` telemetry was
recorded separately in §6). The spread between runs — especially C6's 24.49 vs
16.14 emulated seconds in two equal wall windows and S3's 22.03 vs 11.02 — is
measured variability on a loaded machine, not a chip comparison. No speedup or
cross-chip ranking is claimed from it.

## 11. WiFi and BLE in the browser (S3 / C3 / C6)

Same rebuilt artifact: `wasm/esp32sim-bridge.wasm`, SHA-256
`ab1258af00e662c814c8398bb597b8dcf218219f49a4661055469449a49b4db4`.
No Rust source change was needed: the BLE exports already exist in the module.
The browser gap was closed additively with `wasm/worker-ble.js` (a copy of the
stock worker plus `ble`, `ble-nearby`, `ble-scan`, `ble-command`,
`ble-virtual-command` ops and a `{bleLine}` message path drained from
`esp32sim_ble_take` / `esp32sim_ble_virtual_take`), plus `wasm/jit.mjs` and
`wasm/pacing.mjs` (the worker's host imports) and the page
`wasm/openhw-probe/ble-page.html`. Stock `esp32sim_new` and the prior worker
remain unchanged.

### WiFi matrix

Harness `wasm/openhw-probe/wifi-proof.mjs` uses `esp32sim_wifi`,
`esp32sim_netmon` and `esp32sim_nat_relay(flags=3)`, with Node sockets as the
host network (DNS `openhw.test` → a routable address whose host end terminates
at `127.0.0.1:8099`, HTTP 200 body `OPENHW-WIFI-OK`). Guest:
`wasm/openhw-probe/wifi_probe.ino` compiled by `arduino-cli` 1.5.1 / esp32 core
3.3.10 for each chip.

| Chip | AP / association | DHCP | DNS + TCP + HTTP | netmon frames | Result |
| --- | --- | --- | --- | --- | --- |
| S3 | `ssid=esp32sim,psk=esp32sim-pass`; `wifi:connected with esp32sim` | `ip=10.0.2.15`, gw `10.0.2.2` | 1 resolve, 1 TCP connect, 146 bytes out / 181 in, `HTTP=200,OPENHW-WIFI-OK` | 20 | green |
| C3 | same | same | same | 19 | green |
| C6 | same (modeled `pll_cal exceeds 2ms` warnings remain) | same | same | 20 | green |

### BLE matrix

Harness `wasm/openhw-probe/ble-proof.mjs` drives the browser worker in headless
Chromium. Scan guest: Arduino `BLE/examples/Scan`; connectivity guest:
Arduino `BLE/examples/Server`, both compiled for S3/C3/C6. Virtual controller
enabled with the app ELF via `ble`; nearby peer
`name=OpenHW-Peer,addr=60:55:f9:00:11:24,type=public,rssi=-60`.

| Chip | Scan sees peer | Connection | ATT read | ATT write | Result |
| --- | --- | --- | --- | --- | --- |
| S3 | serial `Advertised Device: Name: OpenHW-Peer`; `[ble] scan report ... name="OpenHW-Peer"` | `[ble] connected handle=0x0001` | `read handle=0x0010 value=48656c6c6f20576f726c642073617973204e65696c text="Hello World says Neil"` | `write complete handle=0x0010` | green |
| C3 | same | same | same | same | green |
| C6 | same | same | same | same | green |

All three chips produced 32 `[ble]` lines in the server run and three in the
scan run; every `ble` / `ble-nearby` / `ble-virtual-command` op returned 0.

### Radio speed (exact values from the evidence JSON)

WiFi component run (until `WIFI-DONE`) and two fixed-window runs per chip:
emulated s / wall ms / instructions / MIPS / guest-to-wall ratio.

| Chip | WiFi component | WiFi emulated-3s | WiFi wall-~3s |
| --- | --- | --- | --- |
| S3 | 1.88 / 3,777.3 / 31,713,409 / 8.4 / 0.50 | 3.00 / 5,220.9 / 35,113,583 / 6.7 / 0.57 | 0.28 / 3,037.6 / 17,141,751 / 5.6 / 0.09 |
| C3 | 1.91 / 1,124.9 / 306,000,000 / 272.0 / 1.70 | 3.00 / 1,470.6 / 480,000,000 / 326.4 / 2.04 | 7.15 / 3,001.5 / 1,144,000,000 / 381.1 / 2.38 |
| C6 | 1.93 / 792.9 / 309,000,000 / 389.7 / 2.44 | 3.00 / 900.4 / 480,000,000 / 533.1 / 3.33 | 16.34 / 3,000.1 / 2,615,000,000 / 871.7 / 5.45 |

BLE browser-worker runs (scan and server are the two runs per chip):

| Chip | BLE scan | BLE server (connect/discover/read/write) |
| --- | --- | --- |
| S3 | 0.32 s / 721 ms / 8,144,227 insns / 11.3 MIPS / 0.44 | 1.36 s / 1,564 ms / 12,904,390 insns / 8.3 MIPS / 0.87 |
| C3 | 0.26 s / 425 ms / 41,600,318 insns / 97.9 MIPS / 0.61 | 1.10 s / 1,268 ms / 176,000,830 insns / 138.8 MIPS / 0.87 |
| C6 | 0.28 s / 424 ms / 44,800,257 insns / 105.7 MIPS / 0.66 | 1.10 s / 1,263 ms / 176,000,961 insns / 139.4 MIPS / 0.87 |

These are the final re-runs: the BLE harness now waits for the virtual peer and
discovers the custom characteristic's ATT value handle from the guest's own
attribute table instead of assuming `0x0010`; the fixed sleeps that previously
kept a server run open for ~7.5 emulated seconds are gone, so the BLE wall times
above reflect the shorter runs. Every green check still passes. The S3 wall-clock
numbers include one-off JIT setup and a loaded host; they are measurements of
these runs, not a chip ranking. WiFi uses a local HTTP server, BLE uses the
emulator's virtual controller/peer: no RF, QoS or external-network claim is made.

### Radio iterations and root causes fixed

1. WiFi DNS first answered `127.0.0.1`: the guest treated the HTTP connection
   as loopback, so no NAT `TCP_CONNECT` record appeared and `HTTP=-1`. The reply
   is now a routable address while the host relay terminates on localhost.
2. WiFi's synchronous run loop starved Node's socket events: `TCP_CONNECT` was
   seen but `connect` never fired. Added a `setImmediate` yield before applying
   relay events; the guest then completed the HTTP round trip.
3. BLE browser page initially 404'd on the worker path, then on `jit.mjs` /
   `pacing.mjs`; those files were added/served from the clone. The page had an
   `init`/`create` deadlock (the worker sends `ready` only after `init`), fixed
   by posting `init` from `window.__start`, and an uninitialised `ev.log` array,
   fixed in the page.
4. C6's guest scan did not report the nearby peer with the default random
   address type; adding `type=public` to the nearby spec made the C6 scan see
   `OpenHW-Peer` without changing S3/C3 results.

No Rust rebuild was required for these fixes; `cargo check -p esp32sim-wasm`
and the ABI tests remain green, and the earlier bridge proof re-ran green.

## 12. Classic ESP32 bridge and OpenHW `esp32sc` (2026-11-28)

Root cause fixed: `esp32sim_new_bridge("esp32", …)` refused classic ESP32 with
"the host bridge supports only S3, C3 and C6 boards". `wasm/src/lib.rs` now
accepts `esp32`, `esp32dev`, `ttgo-tdisplay`/`tdisplay`,
`ai-thinker-cam`/`esp32cam`, `cyd` and `ulanzi-tc001`/`tc001`;
`wasm/src/machine.rs::MachineKind::attach_devices` refreshes the classic bus's
device list. `wasm/src/host_bridge.rs::BridgeBoard::uses_gpio_edges` now
returns true so the classic bus always forwards output edges to the host.

Rebuilt artifact `wasm/esp32sim-bridge.wasm`: 4,278,184 bytes, md5
`13228d2a1a67073efd20fbc5fc1f000d`, SHA-256
`895173d62567d99bcec475198fc8dba49702e7959b8f851fbe3524040b6f9b5b`. All 15
exports present (`wasm/openhw-bridge-exports.json`, `missing: []`). The same
bytes are staged in the frontend's three mirrors (`public/wasm/`,
`public/vendor/board-engines/esp32sim/`, `src/engines/esp32sim/`).

Classic component proof (`wasm/openhw-esp32-components-evidence.json`, all
green): sketch serial needles `BTN=1`, `ADC=2048`, `PWM=ATTACHED`,
`EEPROM=DEADBEEF`, `SSD1306=OK`, `MAX7219=1122334455667788`, `I2S=2,4660`,
`COMP-DONE`; captured GPIO5 high/low edges, I2C write `10`, display bytes
`00 a0..af`, MOSI `9abcdef001020304`, PWM 1000 Hz / duty 6656, ADC raw 2048.
Speed: component run 0.18 emulated s / 395.6 ms / 5,203,469-range work;
fixed 3 s runs 3.000 s / 717.6 ms / 13,742,349 insns / 19.2 MIPS / ratio 4.18
and 3.000 s / 656.6 ms / 13,742,349 insns / 20.9 MIPS / ratio 4.57;
wall-window runs 8.63 emulated s / 3,038.7 ms / 28,039,461 insns / 9.2 MIPS /
ratio 2.84 and 15.35 emulated s / 3,000.1 ms / 45,132,175 insns / 15.0 MIPS /
ratio 5.12.

OpenHW frontend e2e (`tests/e2e/esp32sc-vs-esp32.spec.js`, headless Chromium,
built `dist` served on :5174 to avoid concurrent HMR from other agents):
catalog, both boot/A-B cells, GPIO LED (host model current 8.18 mA, status
`dim`), SPI MAX7219 (`shutdown:false`, matrix `[0x7e,0x30,…]`) and ADC
(`ADC_VAL:2048`) pass. A/B speed: esp32sc needle 2,427 ms, guest/wall 0.999;
esp32-emu needle 2,653 ms, guest/wall 3.395. Component wall times: LED 97,850 ms,
SPI 120 s window, ADC 98,027 ms (guest/wall for the boot cell is the meaningful
throughput number; the component cells wait on fixed wall windows).

I2C host-model cell is **BLOCKED** in the runner, not weakened: the MPU6050 at
0x68 stayed at `i2cTxBytes:0` / `lastRegister:null` and the guest printed no
read bytes, although the direct classic ABI proof above shows I2C device
replies working at 0x42/0x3c. It is an explicit `test.skip` with that evidence.
One-wire/RMT, camera, WiFi and BLE cells are explicit skips with missing-model
reasons. No RF or hardware correlation is claimed. The direct ABI proofs in §13
now cover WiFi and BLE for that same classic board; the frontend cells were not
touched by this work.

## 13. Radio coverage for every remaining variant (2026-11-28)

Unchanged artifact: `wasm/esp32sim-bridge.wasm`, SHA-256
`895173d62567d99bcec475198fc8dba49702e7959b8f851fbe3524040b6f9b5b`
(the one rebuilt in §12). No Rust source or WASM rebuild was needed; all new
proofs call the existing ABI. All evidence files include per-image SHA-256
hashes of the staged ROM, bootloader, partition table and app binaries.

Harnesses and firmware provenance:

- `wasm/openhw-probe/wifi-proof.mjs` gained `esp32`, `ttgo-tdisplay` and
  `ai-thinker-cam` boards. They boot the *same* Arduino guest
  (`wasm/openhw-probe/wifi_probe.ino`, `arduino-cli` 1.5.1 / esp32 core 3.3.10,
  FQBN `esp32:esp32:esp32`) from `wasm/openhw-probe/fw/esp32-wifi/` and the
  public `esp32_rev300_rom.elf` (SHA-256
  `920b70635440517866aab2230964a570d2cf2b676658d93c52fbac108c1cca31`).
  `ble-proof.mjs` uses the installed Arduino `BLE/examples/Scan` and `Server`
  sketches built for the same FQBN; the guest's ATT value handle is discovered
  from its own attribute table (`0x002a` on classic, `0x0010` on S3/C3/C6).
- `wasm/openhw-probe/idf-wifi-proof.mjs` boots the pinned IDF station images:
  S31 (`mosaico`, 16 MiB flash, `esp32s31_rev0_rom.elf`,
  `s31-wifi_station.bin` from `tools/fetch-s31-firmware.sh`) and P4+C6
  (`esp32p4-rev3+c6`, `esp32p4_rev300_rom.elf` plus the C6 ROM and ESP-Hosted
  slave fetched by `tools/fetch-p4-firmware.sh`; stub `c6:0x420bac5c=0` from
  `web/wasm/fw/p4-c6-hosted.json`). Mask ROM ELFs were fetched by
  `tools/fetch-rom-elfs.sh` into `/tmp/opencode/esp32sim-probe/fw`.
- `wasm/openhw-probe/radio-limits-proof.mjs` records ABI return codes and the
  exact `host_log` lines for each capability that is **not** proven.
- Commands: `node wasm/openhw-probe/{wifi-proof,ble-proof}.mjs <variant>`,
  `node wasm/openhw-probe/idf-wifi-proof.mjs s31|p4c6`,
  `node wasm/openhw-probe/radio-limits-proof.mjs` (BLE proofs served from
  `python3 -m http.server 8792 --bind 127.0.0.1`; HTTP relay on 127.0.0.1:8099).

### Radio matrix (all chip variants exposed by this repo)

| Variant / board | WiFi association + DHCP | NAT data | BLE scan/connect/ATT | Result |
| --- | --- | --- | --- | --- |
| S3 `none`, C3 `esp32c3`, C6 `esp32c6` | green (§11, re-run green) | DNS + TCP + HTTP 200, 146 B out / 181 B in | green, handle `0x0010` | green, preserved |
| classic `esp32` | `WIFI=CONNECTED ip=10.0.2.15 gw=10.0.2.2` | 1 resolve, 1 TCP connect, `HTTP=200,OPENHW-WIFI-OK`, 22 netmon frames | peer `OpenHW-Peer`, `connected handle=0x0001`, `read`/`write complete handle=0x002a`, 27 `[ble]` lines | green |
| `ttgo-tdisplay`, `ai-thinker-cam` | same guest and needles as classic | same (22 frames each) | same as classic | green |
| S31 `mosaico` | `CONNECTED channel=6` + `GOT_IP ip=10.0.2.15`; gateway ping `5 sent / 5 received`, 22 netmon frames | **0 NAT records**: this pinned IDF station opens no TCP/UDP socket beyond the gateway; its ICMP ping is answered by the virtual AP, not relayed | `esp32sim_ble_virtual` → 1, `[emu] ble: BLE is unsupported on this chip` | WiFi association/DHCP green; app-level NAT round trip and BLE not proven (see gaps) |
| P4+C6 `esp32p4-rev3+c6` | C6 joins AP; P4 prints `got ip:10.0.2.15` and `connected to ap SSID:esp32sim`; 7 netmon frames | **0 NAT records**: the pinned ESP-Hosted station only takes a lease, it opens no TCP/UDP socket | `esp32sim_ble_virtual` → 1, `[emu] ble: BLE is unsupported on this chip` | WiFi through co-processor green; app-level NAT round trip and BLE not proven |
| P4 standalone `esp32p4-rev3` | `esp32sim_wifi` → 1, `[emu] wifi: this chip has no WiFi`; `nat_relay` → 1 | none | `esp32sim_ble_virtual` → 1, `[emu] ble: BLE is unsupported on this chip` | documented no-radio chip, not a pass |

`wasm/openhw-{esp32,ttgo-tdisplay,ai-thinker-cam,s31,p4c6}-wifi-evidence.json`,
`wasm/openhw-{esp32,ttgo-tdisplay,ai-thinker-cam}-ble-evidence.json`, the three
blocked-variant `wasm/openhw-{p4,p4-c6,s31}-ble-evidence.json` and
`wasm/openhw-radio-limits-evidence.json` hold the full serial tails, `[ble]`
lines, NAT traces, `stat` telemetry and artifact hashes.

### Speed, final evidence numbers (emulated s / wall ms / instructions / MIPS / guest-wall)

WiFi component run (until the guest's done needle) and two fixed-window runs:

| Variant | WiFi component | emulated-3s run | wall-~3s run |
| --- | --- | --- | --- |
| S3 | 1.88 / 3,777.3 / 31,713,409 / 8.4 / 0.50 | 3.00 / 5,220.9 / 35,113,583 / 6.7 / 0.57 | 0.28 / 3,037.6 / 17,141,751 / 5.6 / 0.09 |
| C3 | 1.91 / 1,124.9 / 306,000,000 / 272.0 / 1.70 | 3.00 / 1,470.6 / 480,000,000 / 326.4 / 2.04 | 7.15 / 3,001.5 / 1,144,000,000 / 381.1 / 2.38 |
| C6 | 1.93 / 792.9 / 309,000,000 / 389.7 / 2.44 | 3.00 / 900.4 / 480,000,000 / 533.1 / 3.33 | 16.34 / 3,000.1 / 2,615,000,000 / 871.7 / 5.45 |
| classic ESP32 | 2.12 / 1,990.0 / 65,030,192 / 32.7 / 1.07 | 3.00 / 2,036.6 / 67,951,791 / 33.4 / 1.47 | 8.06 / 3,000.2 / 84,103,358 / 28.0 / 2.69 |
| ttgo-tdisplay | 2.12 / 1,948.5 / 65,030,192 / 33.4 / 1.09 | 3.00 / 3,010.1 / 67,951,791 / 22.6 / 1.00 | 6.70 / 3,000.3 / 79,856,276 / 26.6 / 2.23 |
| ai-thinker-cam | 2.12 / 1,977.1 / 65,030,192 / 32.9 / 1.07 | 3.00 / 2,067.8 / 67,951,791 / 32.9 / 1.45 | 6.50 / 3,000.3 / 79,208,213 / 26.4 / 2.17 |
| S31 `mosaico` (component ends at `PING done`, 12.57 s guest) | 12.57 / 10,220.7 / 8,036,028,480 / 786.2 / 1.23 | 3.00 / 3,009.2 / 1,914,028,480 / 636.0 / 1.00 | 2.92 / 3,001.8 / 1,866,028,480 / 621.6 / 0.97 |
| P4+C6 (component ends at first lease, 3.71 s guest) | 3.71 / 6,323.6 / 3,261,515,632 / 515.8 / 0.59 | 3.00 / 5,245.0 / 2,635,237,232 / 502.4 / 0.57 | 1.40 / 3,007.0 / 1,226,110,832 / 407.8 / 0.47 |

BLE browser-worker runs (scan and the connect/discover/read/write server run):

| Variant | BLE scan | BLE server |
| --- | --- | --- |
| S3 | 0.32 s / 721 ms / 8,144,227 / 11.3 / 0.44 | 1.36 s / 1,564 ms / 12,904,390 / 8.3 / 0.87 |
| C3 | 0.26 s / 425 ms / 41,600,318 / 97.9 / 0.61 | 1.10 s / 1,268 ms / 176,000,830 / 138.8 / 0.87 |
| C6 | 0.28 s / 424 ms / 44,800,257 / 105.7 / 0.66 | 1.10 s / 1,263 ms / 176,000,961 / 139.4 / 0.87 |
| classic ESP32 | 0.48 s / 713 ms / 19,169,423 / 26.9 / 0.67 | 1.34 s / 1,592 ms / 24,717,917 / 15.5 / 0.84 |
| ttgo-tdisplay | 0.44 s / 826 ms / 18,989,827 / 23.0 / 0.53 | 1.44 s / 1,694 ms / 25,128,456 / 14.8 / 0.85 |
| ai-thinker-cam | 0.46 s / 759 ms / 19,568,023 / 25.8 / 0.61 | 1.40 s / 1,563 ms / 24,485,797 / 15.7 / 0.90 |

S31 and P4+C6 have no BLE speed row: the ABI call itself returns 1 with the
logged reason above, so there is no run to time. MIPS and guest/wall ratios are
measurements of these particular runs on this host, not a chip ranking; the P4
row co-simulates two chips on one thread.

### Honest gaps

- **App-level NAT data on S31 and P4+C6.** Association, DHCP and the guest's
  own network check are real (S31: ICMP `PING done sent=5 received=5`; P4+C6:
  ESP-Hosted SDIO path and lease), but both pinned guests open no TCP or UDP
  socket past the gateway: every counter in their evidence's `nat` object is 0.
  An app-level TCP/UDP round trip through the relay is therefore **not claimed**
  for those two images. Proving it needs a different S31/P4 guest (an IDF HTTP
  client built with the preview toolchains); none of the pinned or fetched
  images provides one. This is a guest-image gap, not an emulator NAT failure —
  the same ABI/NAT path is green on six Arduino guests above.
- **BLE on S31 and P4+C6.** `MachineKind::bus()` routes the virtual BLE ABI to
  the S31 bus or the P4 bus; neither implements `enable_ble`, so the exact ABI
  result is rc 1 / `[emu] ble: BLE is unsupported on this chip`. The P4's C6
  co-processor exposes WiFi through `MachineApi::attach_wifi`, not BLE; no
  VHCI-over-SDIO claim is made.
- **P4 standalone.** No radio on the die: `esp32sim_wifi` and `nat_relay` both
  return 1 with `this chip has no WiFi`. Only the C6 co-processor variant has
  WiFi.
- **BR/EDR on classic ESP32.** The virtual HCI is LE-only:
  `esp-soc/src/ble/vhci.rs:270` logs
  `the virtual controller is LE-only: enabled in mode 2 (BR/EDR), its commands get Unknown HCI Command`;
  `docs/esp32.md:68-76` records the model. The green classic proof is BLE only.
- **RF / real-network correlation.** All radios are virtual: the AP, DHCP, DNS,
  TCP peer and nearby BLE device live in the emulator and the host process. No
  over-the-air, silicon, QoS, range or power measurement is claimed.

### Checks re-run with this work

`cargo check -p esp32sim-wasm` pass; `cargo clippy -p esp32sim-wasm -p esp-soc
--all-targets -- -D warnings -A clippy::needless_range_loop` pass (the `-A` is
still only for the pre-existing upstream S31 lint, §7);
`ESP32SIM_ROM_DIR=/tmp/opencode/esp32sim-probe/fw cargo test -p esp32sim-wasm
--release -- --include-ignored --skip external_` pass (5 + 14 + 7 + 5 + 0
tests, 0 failed). Earlier proofs re-ran green: boot S3/C3/C6, bridge S3/C3/C6,
components S3/C3/C6/classic ESP32, WiFi and BLE S3/C3/C6. No golden output or
Rust source changed; no push was made.

## 13. Opt-in external BLE HCI forwarding (page-side controller / Bumble-style host)

Date: 2026-11-28. Branch `md` in this clone; no push.

### What Espressif does (research)

Espressif's `espressif/esp-emulator` (v1.0.0 release notes, 2026-11-13;
`docs/guides/BROWSER.md`, "HCI forwarding"; `docs/guides/BLE.md`;
`tools/bumble_test.py`) exposes a browser API with four calls:
`enable_ble_forwarding()` (before `load_app_elf`, so the ELF symbols that locate
the controller hooks are installed first), `ble_hci_tx_drain()` (guest H4
packets as `[u32 len LE][H4 packet]...`), `ble_hci_has_tx()` and
`ble_hci_rx_push(packet)` (one H4 packet from the page, ACLs longer than 251
bytes fragmented). The page runs its own BLE host stack (Google Bumble under
Pyodide) against those packets; natively the same role is played by
`--ble-hci tcp:HOST:PORT` (a Bumble virtual controller or BSController) or
`--ble-hci hciN` (a physical Linux HCI adapter). In esp-emulator the firmware's
packets are **not** processed by its built-in virtual controller while
forwarding is on. Sources: `https://github.com/espressif/esp-emulator/blob/main/docs/guides/BROWSER.md`,
`.../docs/guides/BLE.md`, `.../tools/bumble_test.py`, and the v1.0.0 release
notes at `https://github.com/espressif/esp-emulator/releases/tag/v1.0.0`.
Espressif's source tree does not contain the Rust module with these calls
(it is published as WebAssembly in the `www/pkg/` bundle), so the names and
framing above come from its public API docs, not from reading its WASM ABI.

### Contract added here (additive; stock behaviour unchanged)

A new `SocBus` capability (`esp-soc/src/soc.rs`) is implemented on the S3, C3,
C6 and classic ESP32 buses that already host the VHCI/NimBLE controller. It
swaps the `Session`'s controller for a pure H4 pipe and back:

| C ABI export (WASM) | Meaning |
| --- | --- |
| `esp32sim_ble_forward(e, enabled)` | `enabled != 0` installs the pipe; `0` restores the built-in controller. Must be called before boot; needs the virtual controller's ELF (`esp32sim_ble_virtual`), either call order works. |
| `esp32sim_ble_forwarding(e)` | 1 while forwarding is installed, else 0. |
| `esp32sim_ble_hci_take(e)` | Number of complete H4 packets from the guest since the last take; takes/drains them all. |
| `esp32sim_ble_hci_ptr(e, i)` / `esp32sim_ble_hci_len(e, i)` | Bytes / length of taken packet `i`, including its H4 type byte; valid until the next take or deletion. |
| `esp32sim_ble_hci_rx_push(e, ptr, len)` | One H4 packet from the page (type 1..=4, length 1..=1024) into the guest's receive path; 0 on success, 1 otherwise. |

The guest never sees a change in its VHCI/NimBLE transport: `Hook::Send` /
`ble_transport_to_ll_*` still read the guest's packet as before, but
`Session::send` now queues it for the page; the injected task's receive callback
gets only packets the page pushed. Guest resets keep the pipe and drop both H4
queues. The built-in controller, virtual peer, GATT scripts, `--ble-nearby` and
C3 `--ble full` are untouched; forwarding defaults off and is a no-op on
S31/P4 (their buses return "not available").

The copied worker `wasm/worker-ble.js` gained `ble-forward` and `ble-hci-rx`
ops and a `{bleHciTx}` ArrayBuffer message per taken packet; stock
`wasm/worker.js` was not changed. A caller can also skip the worker entirely
and drive the ABI directly, which is what the proof does.

### What worked — HCI evidence

`wasm/openhw-probe/ble-hci-proof.mjs` instantiates the rebuilt WASM directly
(with `web/wasm/jit.mjs` host imports), loads the pinned S3/C3/C6/classic
firmware (ELF with the required controller/VHCI symbols), installs the virtual
controller, opts in, boots, and acts as a minimal page-side controller: every
guest H4 command is answered with an H4 Command Complete (0x0e, status 0), or
a Command Status for LE Create Connection. It asserts that a first command is
seen, the page answers it, and the guest sends a **different next command only
after** that answer is pushed back. The first round trip is
`01 03 0c 00` (HCI Reset) → `04 0e 04 01 03 0c 00`, the next is
`01 01 10 00` (Read Local Version). Firmware then proceeds through LE Rand,
the resolving-list setup, LE Set Advertising Enable and vendor commands;
evidence records every packet's bytes, opcode, emulated cycle, wall time and
speed. A control run with forwarding off shows no HCI packets published.

| Chip | Command/event round trips (24 recorded) | Emulated s / wall ms / insns / MIPS / guest:wall | Result |
| --- | --- | --- | --- |
| S3 | first `01030c00` → `040e0401030c00`; next `01011000`. 18 distinct opcodes | 0.068 / 2,633 / 6,794,645 / 2.6 / 0.03 | green |
| C3 | same first pair; next `01011000`. 18 distinct opcodes | 0.09 / 180 / 14,400,000 / 79.9 / 0.60 | green |
| C6 | same first pair; next `01011000`. 17 distinct opcodes | 0.095 / 164 / 15,200,000 / 92.6 / 0.58 | green |
| classic ESP32 | same first pair; next `01051000` (Read Buffer Size). 19 distinct opcodes | 0.200 / 699 / 16,549,629 / 23.7 / 0.29 | green |

Files: `wasm/openhw-{s3,c3,c6,esp32}-ble-hci-evidence.json`. The S3 numbers
are unusually slow because that run was paced by the JIT warm-up on this host;
all values are direct measurements, not a chip ranking. These are HCI transport
proofs, **not** GATT or Bumble interoperability proofs: the page-side responder
is a small hand-written controller, not Bumble, and no real HCI adapter was
used.

### Rebuild and regression checks

Rebuilt with `. ./tools/wasm-rustflags.sh` then `cargo build --release
--target wasm32-unknown-unknown -p esp32sim-wasm`; artifact
`wasm/esp32sim-bridge.wasm`, 4,927,281 bytes, SHA-256
`5926a75722d82a3a390a309bb336b904c02047480c92f1d81373871ef1c19a3a` (the
pre-change rebuild on this toolchain was `73b6a5ba...` from the same source;
the committed historical artifact was `895173d6...`). Node
`WebAssembly.Module.exports` confirms the six new `esp32sim_ble_*` HCI exports
plus the previous `esp32sim_ble_virtual*` set. Checks: `cargo check -p
esp32sim-wasm` pass; targeted `cargo test -p esp-soc --lib -- ble::` (18 tests)
and the BLE tests in `esp32s3`/`esp32c3`/`esp32c6`/`esp32` (14 + 17 + 43 + 12)
pass; Clippy on the touched packages with `--no-deps -D warnings` passes, as
does the wasm32 `--features jit-tests --no-deps -D warnings` command. Both
unqualified workspace Clippy commands still fail at the pre-existing
`esp32s31/src/soc.rs:410` `needless_range_loop` lint on Rust 1.99.1, before
reaching this code; that file was not touched. The existing built-in proofs
were rerun on the rebuilt WASM and remain green: `ble-proof.mjs s3|c3|c6|esp32`
(scan + connect/discover/read/write for each), `boot-proof.mjs s3|c3|c6`.

### Honest gaps

- **No Bumble/Pyodide or Linux HCI parity claim.** No Bumble process, Pyodide,
  BlueZ, `hciN`, TCP relay or physical adapter was involved. The proof uses a
  minimal page-side H4 responder driven from Node. The wire contract is
  compatible with a host that speaks H4 (so a Bumble-like page can be plugged
  in), but interoperability with Bumble or BlueZ was not tested.
- **No link layer, RF or GATT in the forwarded path.** The host owns the
  controller entirely: advertising, scanning, connection events, ACL
  reassembly, pairing and encryption are the page's responsibility. The
  built-in virtual peer (and its script commands and `--ble-nearby`) is
  bypassed while forwarding is on.
- **BR/EDR is not modeled** on this path either. HCI packets are carried as
  opaque H4 bytes, but no Classic link manager, SCO routing or SDP exists;
  the classic ESP32 proof above is BLE only.
- **Pairing / SMP not modeled.** A page that wants pairing must implement SMP
  and the controller's encryption events itself; the guest's `LE Encrypt`
  command is just forwarded.
- **ACL fragmentation is the page's job.** Packets up to 1024 bytes are
  carried whole in either direction; unlike esp-emulator's
  `ble_hci_rx_push`, no automatic ACL fragmentation is performed.
- **No event-driven guest wakeup from the queue.** As with the built-in
  controller, packets are consumed when the guest's injected VHCI task polls;
  `next_deadline` stays None for the forwarding controller, so host pushes do
  not schedule emulator time by themselves.

## 13. Unified-gateway frame relay (OpenHW frontend `esp32sc`)

The rebuilt WASM exports `esp32sim_ethernet_relay/take/ptr/len/receive`
(frame-level, 14–1518 byte Ethernet, no FCS). Source inspection shows
implementations in **all four** relevant SoC crates: `esp32/src/soc.rs:107`,
`esp32s3/src/soc.rs:91`, `esp32c3/src/soc.rs:74`, `esp32c6/src/soc.rs:62`
(`set_ethernet_relay`, `take_ethernet_frames`, `receive_ethernet_frame`).
The socket-level `esp32sim_nat_relay` is deliberately not used.

Frontend `src/worker/runners/esp32sc-runner.ts` now has a small adapter:
board attrs `gateway:1` / `gatewayUrl` (or runner options) opt in; when absent
no link is created and the per-tick pump is skipped by a single boolean test.
On opt-in it configures a virtual AP (`ssid=ESP-GUEST` by default), calls
`esp32sim_ethernet_relay(e,1)`, opens `GatewayLink` to
`ws://127.0.0.1:5030/api/network-gateway?sessionId=<room>`, drains ≤64 TX
frames per pump via `take/ptr/len` (fresh WASM memory view after every call)
and feeds ≤8 RX frames per pump into `esp32sim_ethernet_receive`.
`BOARD_IP` status is handled by `onFrame`/`onStatus`; this gateway build did
not emit `BOARD_IP` in frame-relay mode (status `ip` empty) — the DHCP lease
arrives as a relay frame. `close()`/`resetEngine()` close the link and turn
the relay back off, restoring the internal VirtualNet path.

`tests/e2e/esp32sc-gateway.spec.js` (built `dist`, static :5174) proves
`STATUS=3`, `IP=192.168.4.3`, `HTTP-CODE:200`, `HTTP-BODY:hello-openhw`
through the gateway NAT to `10.150.211.85:8092`, room `esp32sc-gw-room`,
worker status `{"room":"esp32sc-gw-room","ip":"","up":true}`, relay frame
counters `out:18 / in:34`. Gateway-off A/B (same harness, quiet runs):
guest/wall **1.000 before → 0.999 after** and needle wall **2427 → 2474 ms**
(+1.9 %, inside host noise); the adapter adds no work when disabled. No RF
or silicon correlation is claimed.

## 14. Gap-closure loop (same branch `md`, no push)

Date 2026-11-28. This section continues §13. The WASM was rebuilt after adding
ACL fragmentation and a diagnostic counter: `wasm/esp32sim-bridge.wasm`, 4,927,281→4,929,403 bytes, SHA-256
`f3440da353bd75b3468804d1801bd46804cc038a6b0ab273a14d002f57db65c0`. The
§13 hash `5926a757…` is historical for the earlier build. One further additive
export was added: `esp32sim_ble_hci_rx_fragments(e) -> u32`, a cumulative count
of H4 packets the page's pushes enqueued for the guest after ACL fragmentation.
Everything in §13 is otherwise unchanged; forwarding is still default off.

### Gap-closure table

| # | Gap | Status | Evidence / precise blocker |
| --- | --- | --- | --- |
| 1 | H4 ACL fragmentation in `ble_hci_rx_push` | **Closed** | `Session::push_hci` now splits an ACL payload >251 bytes into fragments. Per Apache NimBLE `ble_hs_hci_evt_acl_process` each fragment's ACL length must equal its own payload length, and `ble_l2cap_rx` reassembles using the PB flag; the implementation keeps the L2CAP header in the first fragment, sets PB=0x10 on continuations and rejects packets whose declared ACL length disagrees with the H4 length. Unit test `a_long_acl_packet_from_the_host_is_fragmented_for_nimble_reassembly` asserts every header byte, both fragment lengths and exact reassembly of a 400-byte payload. `ble-hci-acl-proof.mjs` pushes a 405-byte H4 packet through the real ABI on S3/C3/C6/classic ESP32: rc 0 and exactly 2 fragments each (`wasm/openhw-{s3,c3,c6,esp32}-ble-hci-acl-evidence.json`). |
| 2 | Host-push-driven guest wakeup | **Closed by measurement; no code change needed** | `ble-hci-latency-proof.mjs` drives the HCI round trip in 4,096-cycle slices on C3 and measures 20 command→response pairs: 172,032–323,584 cycles, median 319,488 (≈2.0 ms at 160 MHz), mean 312,730. The 24-round-trip proofs stay green. A 400,000-cycle-slice control run reports exactly 400,000 cycles only because the harness observes a command at the *end* of a slice; the small-slice bound shows the guest's injected VHCI task polls on its own tick (and yields one tick deliberately to let the host finish), not on the run-slice boundary. `next_deadline` remains None for the forwarding controller; no idle-skip change was made because a 1-cycle deadline would stall every tick. |
| 3 | External TCP/WebSocket relay | **Closed for TCP; WebSocket relay wired, browser relay proof not run** | `ble-hci-tcp-proof.mjs` starts a real Node TCP controller peer on loopback, bridges each H4 packet from WASM to the socket and each framed reply back, and records 24 round trips on each of S3/C3/C6/classic ESP32 (`01030c00` → `040e0401030c00` → `01011000`; 255–380 bytes sent, 281–305 received). Framing is `[1\|3]` fixed-length, `[2]` 2-byte ACL length, `[4]` 1-byte event length. `wasm/worker-ble.js` gained a `ble-hci-relay` op: one H4 packet per binary WebSocket frame, `ble-hci-rx` on receive; closed on `create`. Bumble's `ws-server` transport uses the same one-packet-per-frame H4 contract, verified in gap 4. Linux `hciN` is a kernel HCI socket facility and cannot be opened from a browser or from WASM: **not supported, not claimed**. |
| 4 | Bumble / Pyodide | **Partially closed** | Bumble 0.0.231 is installed locally. `ble-hci-bumble-peer.py` runs a real Bumble `Controller` + `Host` + `Device` GATT client over Bumble's `ws-server` H4 transport; `ble-hci-bumble-proof.mjs` bridges it to the forwarded WASM pipe with Node's WebSocket client. Real Bumble parsed the guest's commands and answered them in both directions (C3: 28,850 bytes to Bumble, 44,024 back; S3 5,922/9,045; C6 18,769/27,611), proving the H4 transport is consumable by Bumble. **GATT did not complete**: after start-up the guest either never advertises (C3/classic) or reports `no advertisement from guest` (S3/C6) while repeatedly restarting BLE init. A compatibility shim was required for Espressif vendor opcode `0xfc01` (Bumble's HCI parser cannot parse it) and for the start-up information responses; with those shims the firmware still does not reach a connectable state. No Bumble GATT read/write is claimed. Pyodide was not installed or run; no browser-level Bumble proof. |
| 5 | Pairing / SMP and GATT over the forwarded path | **Partially closed** | `ble-hci-page-peer.mjs` implements a page-side H4 peer with ACL CID 4/6; `ble-hci-gatt-proof.mjs` proves a LE Connection Complete event from the page plus an ATT Read Request (`0x0a` handle `0x0010`) answered with `0b 48656c6c6f20576f726c642073617973204e65696c` ("Hello World says Neil") and an ATT Write Request `12 10 00 4f 48 57` answered with `13`, on S3/C3/C6 (`wasm/openhw-{s3,c3,c6}-ble-hci-gatt-evidence.json`); classic ESP32/Bluedroid needs a different handle/flow and is not proven. SMP: the guest answered our Pairing Request with Pairing Response, then Pairing Confirm, then **Pairing Failed reason 0x04**, while requesting LE Secure Connections in `auth_req` (`0x08`). Our peer only implements legacy JustWorks confirm/random; completing SC needs real P-256/f4 crypto, which is not implemented. The link is never encrypted, so this is **not** a completed JustWorks pairing; no RF or timing claim. |
| 6 | S31 / P4 forwarding | **Blocked (no VHCI surface in this tree)** | S31: `esp32s31/src/soc.rs` `impl Soc for S31` has no `function_hooks`/`function_hook` and no BLE controller module; `esp32s31/src/bus.rs` has no `ble` field or VHCI intercept. The S31 bus's `SocBus` implementation supplies no `enable_ble`, so the ABI already returns `BLE is unsupported on this chip`. Adding forwarding would first require implementing S31's Bluedroid BTDM VHCI intercept, not just routing. P4: no radio on the die; `esp32p4/src/coproc.rs` models SDIO boot, flash, EN and faults only (no `hci`/`vhci` symbols), and `MachineApi for CoSim` routes `bus()` to the P4 bus while exposing only the C6's WiFi (`attach_wifi`, `net_monitor`, `attach_nat`). VHCI-over-SDIO (ESP-Hosted) is not modeled, so there is no HCI pipe on the co-processor to forward. No fake registration was added. |
| 7 | BR/EDR and RF physics | **Blocked (architectural)** | The H4 pipe forwards opaque bytes, but no link manager, SCO routing, inquiry/SDP, radio front end, path loss, interference or timing model exists. `esp-soc/src/ble/vhci.rs:270` already logs that the virtual controller is LE-only in mode 2; the classic-ESP32 proof in §11 is BLE only. Real RF correlation would need a PHY/BabbleSim-style medium that esp32sim does not have. Not claimed. |

### Checks re-run in the gap loop

`cargo check -p esp32sim-wasm` pass. `cargo test -p esp-soc --lib -- ble::`
19 pass (including the new fragmentation test); the BLE tests in
`esp32s3`/`esp32c3`/`esp32c6`/`esp32` pass (14/17/43/12, one pre-existing ignored
test). Clippy on touched packages with `--no-deps -D warnings` passes, as does
the wasm32 `--features jit-tests --no-deps -D warnings` build; the unqualified
workspace commands still stop at the pre-existing `esp32s31/src/soc.rs:410`
lint (Rust 1.99.1), untouched here. Re-ran on the rebuilt WASM and all green:
`boot-proof.mjs` S3/C3/C6, `ble-proof.mjs` S3/C3/C6/classic ESP32 (scan + server),
`wifi-proof.mjs` S3/C3/C6/classic ESP32, `components-proof.mjs` S3/C3/classic
ESP32, and the original 24-round-trip `ble-hci-proof.mjs` on all four chips.
No push was made.

## 15. Gap-closure loop, round 2 (same branch `md`, no push)

Date 2026-11-28. No Rust or WASM source changed in this round: the artifact is
still `f3440da353bd75b3468804d1801bd46804cc038a6b0ab273a14d002f57db65c0`.
Only probe harnesses, evidence and this document changed.

### Round-2 status (supersedes the open rows of §14)

| Item | Status | Evidence / blocker |
| --- | --- | --- |
| Bumble GATT interop | **Closed for C3 / S3 / C6**; classic ESP32 blocked | `ble-hci-bumble-proof.mjs` + `ble-hci-bumble-peer.py` now drive a real Bumble 0.0.231 Controller/Host/Device over Bumble's `ws-server` H4 transport. The C3/S3/C6 runs report `{"allGreen":true}` with events `advertisement`, `connected`, `gatt-complete`, and on C3 `disconnected`. The custom characteristic read returned `48656c6c6f20576f726c642073617973204e65696c` ("Hello World says Neil"), Bumble wrote `4f4857` and read it back as `4f4857`; 838 bytes guest→Bumble and 1,093 back on C3 (C6: 834/1,078). The missing pieces that made the guest connectable were: answer vendor `0xfc01` as Unknown Command (`0xfc00` vendors `0xfd09/0xfd0a/0xfd0c/0xfd12/0xfd16` must succeed for Bluedroid); shim start-up information responses to the values the guest accepts; answer `0x1005` (the first opcode map entry was missing); answer `Read Remote Version Information` (`0x041d`) with **Command Complete**, not Command Status (a Command Status made NimBLE log `Received status 0` and reset); answer `0x2016` and `0x2022` with Command Complete; and stop Bumble's `LE Set Random Address` handler from changing the link address (otherwise `LocalLink` logs "no connection for <random address>" and drops the ATT traffic). Classic ESP32 gets past several of these but then crashes under Bumble (`Guru Meditation` / `ELF file SHA256` in its serial, no advertisement): Bluedroid over a Bumble controller is **not** proven. |
| JustWorks / LE Secure Connections | **Partially closed: encryption proven, pairing not fully complete** | With `phone.pair(connection)` in the Bumble peer, the H4 wire contains a full SC exchange on CID 6: Pairing Request `0103000d100303`, Pairing Response `02030008100303`, public keys (`0c`), confirm (`03`), random (`04`) and DHKey checks (`0d`) in both directions (10 SMP packets on C3). HCI Encryption Change `04080400010001` (status 0, handle 1, encryption enabled) was observed, and the subsequent Bumble GATT read/write succeeded while encrypted. The guest nevertheless ends with SMP Pairing Failed bytes `0508` (reason 0x08, UNSPECIFIED_REASON) and Bumble reports `smp/UNSPECIFIED_REASON [0x8]`; the link is encrypted but Bumble does not call the pairing complete. This is reported honestly, not claimed as full pairing or authenticated bonding. |
| Pyodide / browser relay | **Closed** | `ble-hci-pyodide-page.html` + `ble-hci-pyodide-proof.mjs` load Pyodide 0.27.7 (Python 3.12.7) from jsDelivr in headless Chromium, run a minimal Python HCI client in the page, and bridge the WASM guest's forwarded H4 through a binary WebSocket echo relay: 9 echoes, 6 guest commands, 6 Python answers, first command `01030c00`, first Python reply `040e0401030c00`, `bleForward === 0` and `bleHciRx === 0` replies, no page errors, 3,398 ms wall (`wasm/openhw-c3-ble-hci-pyodide-evidence.json`). This proves a browser-page H4 round trip with Python; it is not a Pyodide+Bumble proof. |
| Linux `hciN` sockets | **Blocked** | `hci0` exists and BlueZ reports it powered (`AC:F2:...`, version 0x0c). As uid 1000 with `CapEff 0x0000000000000000`, a Python `AF_BLUETOOTH`/`SOCK_RAW`/`BTPROTO_HCI` socket opens and binds and `send()` succeeds, but `HCI_Read_Local_Version_Information` gets no event (`recv` timeout after 3 s); setting `HCI_FILTER` returns `EINVAL` in this environment. BlueZ owns the adapter and there is no `CAP_NET_ADMIN`; a real `--ble-hci hciN` backend needs either root/`setcap cap_net_admin` or a dedicated adapter. Browser/WASM has no `AF_BLUETOOTH` API at all. Evidence: `wasm/openhw-linux-hci-socket-evidence.json`. |
| BR/EDR and RF physics | **Blocked (architectural, unchanged)** | The forwarded H4 pipe is transport-only. There is no link manager, SCO, inquiry/SDP, radio front end, path loss or interference model; `esp-soc/src/ble/vhci.rs:270` states the virtual controller is LE-only in mode 2. No registration or timing was faked. |

### Round-2 checks

No Rust changes, so the §14 `cargo check`, targeted tests, Clippy results and
WASM hash still apply. Re-ran on the unchanged artifact: Bumble proofs
C3/S3/C6 all green (including the encrypted GATT and SMP byte capture),
Pyodide browser proof green, and the pre-existing boot/BLE/WiFi/component/HCI
proofs remain green. No push was made.

## 16. Gap-closure loop, round 3 (same branch `md`, no push)

Date 2026-11-29. No Rust/WASM source changed: the artifact is still
`f3440da353bd75b3468804d1801bd46804cc038a6b0ab273a14d002f57db65c0`.
Only probe harnesses, evidence and this document changed.

| Item | Status | Evidence / precise blocker |
| --- | --- | --- |
| Guest SMP `0508` / full SC completion | **Partially closed** | Bumble's SC crypto succeeds on both sides (Pairing Confirm and DHKey Check `expected == got` in Bumble's debug log) and the guest receives HCI Encryption Change `04080400010001`. With `PairingConfig(sc=True, mitm=False, bonding=False)` and a delegate whose initiator/responder key distributions are both 0, Bumble logs `pairing complete` and emits `{"event":"pairing-complete","encryption":"1"}`; the GATT read/write after it succeeds. The guest nevertheless still sends SMP Pairing Failed `0508` (UNSPECIFIED_REASON) **after** encryption, so mutual completion is not achieved. Injecting `LE Long Term Key Request` and acking the guest's LTK reply made NimBLE log `Received status 0` and reset, so that experiment was reverted rather than left in the proof. Honest status: encrypted link + Bumble-side complete, guest-side failure bytes preserved in evidence. |
| Pyodide + Bumble | **Closed** | `ble-hci-pyodide-bumble-page.html` + `ble-hci-pyodide-bumble-proof.mjs` install Bumble **0.0.236** with `micropip` inside Pyodide 0.27.7 in headless Chromium, instantiate a real `bumble.controller.Controller`, and feed it the WASM guest's H4 across the worker + WebSocket echo relay. Six guest commands were parsed and answered by Bumble; first `01030c00` → `040e0401030c00`, plus version/features/command-mask replies. `{"ok":true,...,"bumble":{"result":"OK bumble-controller 0.0.236"},"echoes":8,"tx":6,"rx":6,"pageErrors":[]}` (`wasm/openhw-c3-ble-hci-pyodide-bumble-evidence.json`). A small synchronous sink adapter was needed because Bumble normally dispatches events on an asyncio loop; no HCI bytes were synthesized by the adapter. |
| Classic ESP32 under Bumble | **Blocked (guest stack, not Bumble framing)** | The earlier `Guru Meditation` crash no longer reproduces, but the guest never advertises. A direct-WASM run with the minimal responder shows the same stop after exactly 26 commands, ending `0x2008` (LE Set Advertising Data) and `0x2009` (LE Set Scan Response Data), with **no** LE Set Advertising Enable (`0x200a`) ever sent. Adding the built-in controller's full 249-byte `Read Local Name` response did not change it. Under Bumble the classic run likewise reports `no advertisement from guest`. Bluedroid needs controller state this forwarding path does not provide; no fake event is injected. |
| Linux `hciN` | **Blocked (unchanged, now with credentials evidence)** | `sudo -n id` returns "a password is required"; `CapEff` is `0x0000000000000000`. Raw `AF_BLUETOOTH` sockets open/bind/send but `recv` times out and `HCI_FILTER` returns EINVAL; BlueZ owns the powered `hci0`. No `cap_net_admin` and no dedicated adapter, so a real `--ble-hci hciN` backend cannot be proven here. Browser/WASM has no kernel-socket API at all. |
| BR/EDR / RF physics | **Blocked (architectural, unchanged)** | H4 forwarding carries opaque bytes only; no link manager, SCO, inquiry/SDP, PHY, path-loss or interference model exists. `esp-soc/src/ble/vhci.rs:270` records the LE-only controller in mode 2. No registration or timing was faked. |

### Round-3 checks

No Rust changes. `cargo check -p esp32sim-wasm`, `cargo test -p esp-soc --lib
-- ble::` (19 pass) and Clippy `--no-deps -D warnings` on touched packages
remain green from §15. Re-ran on the unchanged WASM: Bumble C3/S3/C6 green
(with pairing-complete, encryption and GATT), both Pyodide proofs green, and
boot/BLE/WiFi/components/24-round-trip/ACL/TCP/latency proofs green. No push.

## 17. Gap-closure loop, round 4 (same branch `md`, no push)

Date 2026-11-29. No Rust/WASM source changed: the artifact is still
`f3440da353bd75b3468804d1801bd46804cc038a6b0ab273a14d002f57db65c0`.

| Item | Status | Evidence / precise blocker |
| --- | --- | --- |
| Classic ESP32 advertising under forwarded HCI | **Blocked (host-side state, not an H4 response gap)** | Replayed the exact 26-command classic start-up sequence through the built-in `esp_soc::ble::Controller` in a temporary Rust test and diffed its packets against the forwarded/Bumble stream: every Command Complete matched byte-for-byte (`0x0c03`, `0x1005`, `0x0c31`, `0xfd09`, `0x0c33`, `0x1001`, `0x1009`, `0x1002`, `0x1003`, `0x0c14`, `0x0c13`, `0x2008`, `0x2009`, …), including adding the built-in 249-byte `Read Local Name` response. With either the minimal page peer or real Bumble the guest still stops after `0x2008` (LE Set Advertising Data) and `0x2009` (LE Set Scan Response Data) and never issues `0x200a` (LE Set Advertising Enable). No missing vendor/event-mask/LE-feature response remains to shim; Bluedroid needs controller state this forwarded path does not supply. The earlier crash under Bumble did not reproduce in the latest run. The temporary diagnostic test was removed. |
| Linux `hciN` | **Blocked; TCP equivalent implemented and proven** | Non-privileged attempts: only `hci0` exists, `sudo -n id` needs a password, `CapEff 0x0`, raw HCI sockets open/bind/send but `recv` times out and `HCI_FILTER` is EINVAL while BlueZ owns the adapter. No dedicated USB adapter was found. Implemented a reusable emulator-side H4 TCP backend `wasm/openhw-probe/ble-hci-tcp-backend.mjs` (emulator listens on `tcp:PORT`, a Bumble/BSController-like peer connects and speaks H4 — the `--ble-hci tcp:PORT` equivalent). `ble-hci-tcp-backend-proof.mjs` proves 24 round trips with a local Node controller peer on S3/C3/C6/classic ESP32 (`01030c00` → `040e0401030c00` → `01011000` or `01051000`, 255–380 bytes in, 281–553 out). This is **not** BlueZ or `hciN` parity; no kernel HCI socket is used. |
| BR/EDR + RF physics | **Partially modelled, mostly architectural** | Added a deterministic log-distance RSSI helper and a valid HCI LE Advertising Report builder in `ble-hci-controller.mjs`, proven by `ble-hci-rssi-model-proof.mjs`: 0.1/1/2/5/10/100 m → +20/0/-6/-14/-20/-40 dBm (clamped, tx-power offset 4 dB outside the clamp), H4 event `043e170201000004030201aac40b0201060509546865726d6ffa`. This only supplies a value a page controller may put in an H4 report; **no** emissions, spectrum, fading, interference, RF timing or path-loss-to-time mapping is modelled. The minimum BR/EDR HCI command set (Inquiry, Create/Accept Connection, remote features/version, scan enable, link-key events, SCO setup, SDP over L2CAP CID 1) is documented in the evidence JSON; no BR/EDR controller is registered because none exists in the engine. |
| S31 / P4 VHCI | **Blocked (exact ABI evidence)** | `ble-hci-chip-limits-proof.mjs` installs the virtual BLE controller with a real symbol-bearing ELF: C3 control returns rc 0, while S31, P4 and P4+C6 all return rc 1 with `[emu] ble: BLE is unsupported on this chip`. Source facts: `esp32s31/src/soc.rs` `impl Soc` has no `function_hooks`/`function_hook` and no `enable_ble`; `esp32s31/src/bus.rs` has no `ble`/VHCI field. `MachineApi for CoSim` routes `bus()` to the P4 bus and exposes only C6 WiFi; `esp32p4/src/coproc.rs` models SDIO boot/flash/EN/faults with no HCI/VHCI pipe. A smallest-hook implementation would first need Bluedroid BTDM VHCI interception on S31 and an ESP-Hosted HCI-over-SDIO channel on the C6 — neither exists to hook. No fake registration added. |

### Round-4 checks

No Rust changes. `cargo check -p esp32sim-wasm`, `cargo test -p esp-soc --lib
-- ble::` (19 pass) and Clippy `--no-deps -D warnings` on touched packages pass.
Re-ran green on the unchanged WASM: boot/BLE/WiFi/components (C3), 24-round-trip
HCI, ACL, TCP, latency, Bumble C3, both Pyodide proofs, the new TCP backend proof
(all four chips), chip-limits and RSSI-model proofs. No push.

## 18. Gap-closure loop, round 5 (same branch `md`, no push)

Date 2026-11-29. Rust source **did** change this round: an additive Bluedroid
compatibility mode was added. WASM rebuilt: `wasm/esp32sim-bridge.wasm`,
SHA-256 `c1f09b1ef1443b339a8bd2dca8fb60bc67439c5935262f1c7f63f82c887db854`.
New export `esp32sim_ble_forward_mode(e, mode)`: 0 off, 1 external-only
(previous behaviour), 2 Bluedroid compatibility. All prior hashes remain
historical. Node exports confirmed by `WebAssembly.Module.exports`.

| Item | Status | Evidence |
| --- | --- | --- |
| Classic ESP32 advertising / GATT | **Partially closed (mode 2, page peer)** | `ble-hci-classic-proof.mjs`: with `forwardMode: 2`, the guest publishes 43 H4 packets including LE Set Advertising Enable `010a200101`, accepts the page's LE Connection Complete, and answers ATT Read `0b 48656c6c6f20576f726c642073617973204e65696c` and ATT Write `13` on handle `0x002a`. Evidence `wasm/openhw-esp32-ble-hci-classic-evidence.json`, `{"ok":true,"advertising":true,...,"failedChecks":[]}`. Mode 2 uses the existing `esp_soc::ble::Controller` for HCI **command answers** (the CLI oracle) while the page supplies link-layer events and ACL; the guest's H4 is still published to the page. It is a compatibility shim, **not** a claim that Bluedroid runs against a fully external controller. Plain external-only (mode 1) still stops after `0x2008`/`0x2009` as documented in §17. |
| Full mutual SC pairing | **Blocked (guest-side rejection)** | Real Bumble completes its side (`pairing-complete`, encryption `04080400010001`), but the guest still sends SMP `0508` (UNSPECIFIED_REASON) after encryption. Tried and reverted: LTK Request injection with immediate Encryption Change (NimBLE `Received status 0` + reset), holding Encryption Change until LTK Reply, and Command Status instead of Complete for the reply — all regressed GATT or reset the guest. Source: NimBLE-Arduino `ble_sm.c`/`ble_sm_sc.c` map several internal failures to `BLE_SM_ERR_UNSPECIFIED` (`ble_sm_chk_store_overflow`, `ble_sm_alg_*` failures in the DHKey path); Bumble's own DHKey check matched its expected value, so the rejection is host-stack interop, not H4 framing. Exact bytes retained in `wasm/openhw-{c3,s3,c6}-ble-hci-bumble-evidence.json`. |
| Linux `hciN` | **Blocked; TCP backend proven** | Unchanged capability evidence (§17); reusable `ble-hci-tcp-backend.mjs` proves 24 round trips on all four chips. No BlueZ/`hciN` parity claim. |
| S31 / P4 and BR/EDR / RF | **Blocked as documented** | `ble-hci-chip-limits-proof.mjs` still returns rc 1 / `BLE is unsupported on this chip` for S31, P4 and P4+C6; RSSI model remains a value-only H4 field with no physics (§17). No fake controller registration. |

### Round-5 checks

`cargo check -p esp32sim-wasm` pass; `cargo test -p esp-soc --lib -- ble::`
20 pass (new mode-2 unit test); Clippy `--no-deps -D warnings` on touched
packages pass. Re-ran green on the rebuilt WASM: boot/BLE/WiFi/components (C3),
24-round-trip HCI, ACL, TCP, latency, Bumble C3, both Pyodide proofs, TCP
backend (4 chips), chip limits, RSSI model, and the new classic proof. No push.

## 19. Stack survey and architectural blockers (same branch `md`, no push)

Date 2026-11-29. No Rust/WASM source changed in this round.
`wasm/openhw-stack-survey-evidence.json` records the commands, errors and
source references.

| Item | Status | Evidence |
| --- | --- | --- |
| Second independent H4 stack | **Blocked (real attempts made)** | Bumble remains the only stack proven end-to-end (C3/S3/C6 native, plus Bumble 0.0.236 under Pyodide). `bscontroller` 0.1.4 was installed and launched, but returns `bscontroller: set BSIM_OUT_PATH or pass --bsim-dir to select a BabbleSim build`; BabbleSim itself cannot be built here (`repo` missing; `gcc -m32` fails with missing `crt1.o`/`crti.o`/`libgcc_s.so.1`). Its `Controller` has no H4-only mode — every controller goes through `radio/babblesim.py`. Zephyr `nrf52_bsim`/`native_sim` is likewise absent and needs the same 32-bit PHY build. BlueZ `btvirt` is not installed and kernel HCI needs CAP_NET_ADMIN. The supported software equivalent remains the proven TCP H4 backend. |
| S31 VHCI | **Blocked (source-level)** | `esp32s31/src/soc.rs::impl Soc for S31` has no `function_hooks`/`function_hook` and no `enable_ble`; `esp32s31/src/bus.rs` has no `ble` field or VHCI intercept; the pinned S31 firmware ELF contains no `esp_vhci_host_send_packet`, `esp_bt_controller_init` or `ble_transport_to_ll` symbol strings. There is nothing analogous to C3's `enable_ble` to extend, so no additive hook was fabricated. |
| P4 / C6 HCI-over-SDIO | **Blocked (source-level)** | `MachineApi for CoSim` routes `bus()` to the P4 bus and exposes only the C6's WiFi (`attach_wifi`, `add_wifi_ap`, `attach_nat`, `net_monitor`); `esp32p4/src/coproc.rs` models SDIO boot, flash, EN and faults and contains no `hci`/`vhci` pipe to attach to. ESP-Hosted HCI-over-SDIO is not implemented in this tree. |
| BR/EDR | **Blocked (no consumer)** | Bumble does have a BR/EDR controller mode (`tools/bumble_classic_peer.py`), but it needs OGF 2/3/0x3F command shims, faked SSP pairing events, eSCO feature overrides and a Bluedroid BTDM guest controller. This tree's classic ESP32 is LE-only (`esp-soc/src/ble/vhci.rs:270`: mode 2 logs "virtual controller is LE-only") and S31 Bluedroid VHCI is absent (above). No BR/EDR controller was registered. |
| RF physics | **Blocked beyond a value model** | BSController delegates path loss to an external BabbleSim PHY via `-at=<attenuation_db>`; its `radio/babblesim.py` only converts PHY RSSI from Q16 to dBm. Without a PHY build there is no reusable in-process spectrum/fading/timing model. Our RSSI helper remains a deterministic H4 field value only (§17). |

No proofs were re-run for this research-only round; the committed build is still
`c1f09b1ef1443b339a8bd2dca8fb60bc67439c5935262f1c7f63f82c887db854` from §18.
No push.

## 20. Final blocker attempts (same branch `md`, no push)

Date 2026-11-29. No Rust/WASM source changed; build hash remains
`c1f09b1ef1443b339a8bd2dca8fb60bc67439c5935262f1c7f63f82c887db854`.

| Attempt | Result |
| --- | --- |
| Legacy (non-SC) JustWorks: `PairingConfig(sc=False, mitm=False, bonding=False)` with zero key distributions | Bumble reports `pairing-complete` and HCI Encryption Change `04080400010001` fires; the guest still sends `0508`. SMP bytes: request `01030000100000`, response `02030008100000`, legacy confirm/random both ways, guest failure `0508`. Evidence `wasm/openhw-c3-ble-hci-bumble-legacy-pairing-evidence.json`. This shows the failure is not SC-specific. |
| Peripheral-style LTK handshake: hold HCI Encryption Change, emit `LE Long Term Key Request`, wait for the guest's `LE LTK Request Reply`, then release Encryption Change (tried with legacy config) | Guest logs `Received status 0` and resets after the LTK reply; GATT no longer completes. Reverted to the proven path. The LTK-request shim is not viable with this guest build. |
| Classic mode 1: inject an LE Advertising Report after `0x2009` (LE Set Scan Response Data) | No LE Set Advertising Enable; guest stops after 26 commands. Mode 2 remains the only proven classic path (§18). |
| S31/P4, BR/EDR, RF via other stacks | No new source surface exists: S31 has no VHCI hook or BLE symbols, P4+C6 has no SDIO HCI pipe, classic ESP32 is LE-only, and BSController/Zephyr need an unavailable 32-bit BabbleSim build while BlueZ needs CAP_NET_ADMIN (§19). No fake registration or timing added. |

Re-ran green after restoring the proven Bumble config: 24-round-trip HCI,
classic mode-2 GATT, Bumble C3, TCP backend and chip-limit proofs;
`cargo check -p esp32sim-wasm` and the 20 `esp-soc` BLE tests pass. No push.

## 21. Source-first blocker loop (same branch `md`, no push)

Date 2026-11-29. Rust source changed (BR/EDR minimum command set); WASM rebuilt:
`wasm/esp32sim-bridge.wasm`, SHA-256
`c4a02c870cfab4e37686cd42989d10d249c532911f52405bdf4a9604a0043a67`,
104 `esp32sim_*` function exports. All earlier hashes remain historical.

| Item | Status | Exact source/evidence |
| --- | --- | --- |
| Full mutual SC pairing | **FIXED** | Source search found NimBLE-Arduino `hci_common.h:376-378`: `struct ble_hci_le_lt_key_req_reply_rp { uint16_t conn_handle; }` — a **2-byte** return, not status-only. Our external-controller shim had answered `LE LTK Request Reply` with 1 byte, making `ble_hs_hci_process_ack` log `Received status 0` and reset. Fixed `ble-hci-bumble-peer.py` to answer `[status, handle_lo, handle_hi]` and to hold HCI Encryption Change until the guest has supplied the LTK (real peripheral controller order). Result on C3/S3/C6: events `ltk-request-sent`, `ltk-reply-acked`, `deferred-encryption-change`, `pairing-complete`, HCI Encryption Change `04080400010001`, **no guest `0508`**, and Bumble GATT read/write after encryption (`{"allGreen":true}`, `guestPairingFailed: []`). Evidence `wasm/openhw-{c3,s3,c6}-ble-hci-bumble-evidence.json`. This is an external-controller fix, not a guest-firmware patch or imported keys. |
| Classic fully-external mode 1 | **Blocked (source-level)** | Used the built-in `Controller` as oracle: made `Read Local Name` store/return the name from `Write Local Name` in the page responder and injected an LE Advertising Report after `0x2009`; Bluedroid still stops after 26 commands and never sends `0x200a`. Mode 2 remains the proven classic path (§18). No source gap remains in the H4 responses we can identify. |
| S31 / P4 VHCI | **Blocked (exact lines)** | `esp32s31/src/soc.rs:43` `impl Soc for S31` has no `function_hooks`/`function_hook`/`enable_ble`; `esp32s31/src/bus.rs` has no `ble` field or VHCI intercept; pinned S31 ELF has no `esp_vhci_host_send_packet`, `esp_bt_controller_init` or `ble_transport_to_ll` strings. `wasm/src/machine.rs` `MachineApi for CoSim` routes `bus()` to the P4 bus and exposes only C6 WiFi; `esp32p4/src/coproc.rs` has no HCI/VHCI symbols. There is no symbol or transport to hook additively. |
| BR/EDR | **Partially implemented in source (no guest consumer)** | Added `INQUIRY` (0x0401), `INQUIRY_CANCEL` (0x0402), `CREATE_CONNECTION` (0x0405) to `esp-soc/src/ble/opcodes.rs` and handlers in `esp-soc/src/ble.rs`: Inquiry → Command Status + Inquiry Result (event 0x02), Inquiry Cancel → Command Complete, Create Connection → Command Status + Connection Complete (event 0x03). New test `br_edr_inquiry_and_connection_have_minimum_hci_events` passes. No BR/EDR controller is registered because the only guest (classic ESP32) is LE-only and S31 Bluedroid has no VHCI hook; no radio/SCO/SDP timing is claimed. |
| RF physics | **Partially improved** | `ble-hci-controller.mjs` now has `rssiWithFading(distanceM, {frequencyHz, txPowerDbm, exponent, reflection, heightTx, heightRx, phaseOffset})`, a deterministic two-ray ground-reflection term on top of log distance. Evidence `wasm/openhw-rssi-model-evidence.json` shows multipath nulls (e.g. 1 m: 0→0 dBm, 2 m: −6→−8 dBm, 20 m: −26→−31 dBm). Still not spectrum, noise, interference, antenna patterns, stochastic fading, or RF timing. |
| Second independent H4 stack | **Fixed (Rust peer)** | `wasm/openhw-probe/h4_peer.rs` is a standalone Rust H4 controller peer (no Bumble/JS/Python code). Compiled with rustc 1.99.1; `ble-hci-rust-peer-proof.mjs` connects it to the WASM TCP backend and proves 24 round trips on S3/C3/C6/classic ESP32 (`01030c00` → `040e0401030c00` → `01011000`/`01051000`, 255–256 bytes in, 281–353 back). Evidence `wasm/openhw-{s3,c3,c6,esp32}-ble-hci-rust-peer-evidence.json`. This is an independent *controller implementation*, not BlueZ/BabbleSim parity. |

### Round-6 checks

`cargo check -p esp32sim-wasm` pass; `cargo test -p esp-soc --lib -- ble::`
21 pass; Clippy `--no-deps -D warnings` on touched packages pass. Re-ran green
on the rebuilt WASM: boot/BLE/WiFi/components (C3), 24-round-trip HCI, ACL, TCP,
latency, Bumble C3 (full mutual pairing), Pyodide + Pyodide-Bumble, TCP backend,
chip limits, RSSI model, classic mode 2, Rust peer. No push.

## 22. Speed optimization A/B (same branch `md`, no push)

Date 2026-11-29. No WASM source changed: hash remains
`c4a02c870cfab4e37686cd42989d10d249c532911f52405bdf4a9604a0043a67`.

### Dominant overhead

Wall-paced worker runs are pacing-bound: raising the run quantum from 2M to
8M cycles in `wasm/pacing-fast.mjs` / `wasm/worker-fast.js` leaves a 3-second
boot at ~3.1 s on C3 (baseline 3,111 ms / 160.1 MIPS vs optimized 3,116 ms /
160.5 MIPS; `wasm/openhw-c3-speed-worker-evidence.json`). The worker deliberately
paces emulated time to the host clock, so a larger quantum cannot improve wall
time there. Unpaced headless harnesses are call-boundary bound: 480 slices at
1M cycles vs 60 slices at 8M cycles for the same 3 emulated seconds, with
median wall time improving on C3/S3/C6. Classic ESP32 is JIT/host-stack bound
and shows no benefit from larger quanta.

### A/B numbers (median of 4 interleaved trials per variant)

| Chip | Boot 3 s baseline → optimized | Component baseline → optimized |
| --- | --- | --- |
| C3 | 1,661.9 ms / 409.0 MIPS / 2.56× → 1,296.1 ms / 375.8 MIPS / 2.35× (**+22.0 %**) | 274.4 ms / 80.2 MIPS → 247.8 ms / 96.9 MIPS (**+9.7 %**) |
| S3 | 568.5 ms / 9.9 MIPS / 6.90× → 437.7 ms / 11.1 MIPS / 7.77× (**+23.0 %**) | 1,738.6 ms / 3.0 MIPS → 1,285.7 ms / 4.0 MIPS (**+26.1 %**) |
| C6 | 485.6 ms / 1,026.9 MIPS / 6.42× → 448.8 ms / 1,089.7 MIPS / 6.81× (**+7.6 %**) | 231.5 ms / 95.0 MIPS → 212.1 ms / 113.2 MIPS (**+8.4 %**) |
| ESP32 | 10,415 ms / 30.8 MIPS / 0.30× → 10,459 ms / 29.4 MIPS / 0.29× (**−0.4 %**) | 598.5 ms / 11.0 MIPS → 573.9 ms / 11.6 MIPS (+4.1 %) |

Evidence: `wasm/openhw-{c3,s3,c6,esp32}-speed-ab-evidence.json` (boot) and
`wasm/openhw-{c3,s3,c6,esp32}-speed-components-ab-evidence.json` (components).
The speed-optimized harness is selected with `ESP32SIM_SPEED_SLICE=8000000`;
the default remains 1M so every existing proof is unchanged. The 24-round-trip
HCI proof with a 2M slice stays green but is page-interaction bound (C3 149 ms
vs 153 ms), so no HCI speedup is claimed.

### Scope and frontend telemetry

`wasm/pacing-fast.mjs` and `wasm/worker-fast.js` are new copies; stock
`wasm/worker.js` and all proof workers are untouched. The worker already
publishes the exact telemetry the speed UI needs, once per second:
`postMessage({ pace: { behind: <seconds>, resyncs: <count>, speed: <guest/wall ratio>, mips: <instructions/ms-divisor> } })`.
`mips` is computed as `max(0, insns delta) / (wall ms delta) / 1000`.
The page also receives `{ board: { name, chip } }` at startup. No frontend file
was edited; the UI agent can key `window.__simPaceByBoard[board.name]` from
those two messages if desired.

### Regression

All existing proofs stay green: boot/BLE/WiFi/components (C3), 24-round-trip
HCI, ACL, TCP, latency, Bumble with mutual pairing, Pyodide + Pyodide-Bumble,
TCP backend, chip limits, RSSI model, classic mode 2 and Rust H4 peer. No push.

## 23. Controller-framed I2C/SPI transaction ABI (same branch `md`, no push)

Date 2026-11-29. The frontend OLED path used to reconstruct Adafruit_SSD1306
Wire transactions from a flat byte capture (command argument counts plus a
0x40 data-burst look-ahead). That heuristic cannot decode a generic display
library and is replaced here by real controller framing.

**Source:** one touched Rust file, `wasm/src/host_bridge.rs`. Three additive
exports, no change to the 15 existing bridge exports or `esp32sim_new`:

| Export | Contract |
| --- | --- |
| `esp32sim_bridge_i2c_txn_take(e, ptr, cap) -> bytes` | Whole records only. Each: `u8 bus, u8 addr, u8 flags(bit0 read, bit1 nack, bit2 truncated), u8 reserved, u16le len, u16le seq, u8[len] data, u8 stop(1=STOP, 0=repeated start)`. `data` is guest-written bytes or bytes actually received, address excluded. |
| `esp32sim_bridge_spi_txn_take(e, host, ptr, cap) -> bytes` | Same header, `bus`=2/3, `addr`=requested MISO length, `data`=MOSI bytes of one controller USR transfer. Per-host streams. |
| `esp32sim_bridge_i2s_take(e, port, ptr, cap) -> i16 count` | Consume-offset captured TX PCM, i16le, from the chip's GDMA OUT I2S TX path where modelled (S3, C3, C6, C5, H2 family; see each crate's `tests/i2s_tx.rs`); chips without that path return 0. |

I2C records are written from `I2cDevice::{start,write,read,stop}` on the host
device, which the I2C controller invokes at its own RSTART/WRITE/READ/STOP
command boundaries (`esp-periph/src/i2c.rs`, `fn step`). SPI records are written
at `BoardModel::spi_tx/spi_transfer` boundaries. A `TxnStream` keeps a flat
byte buffer plus a `complete` record boundary; `take` never returns a partial
record and keeps an un-STOPped transaction pending. Two `#[cfg(test)]` unit
tests cover RW/STOP framing, repeated-start/NACK, truncation and cap splitting.

**Rebuild:** `. ./tools/wasm-rustflags.sh && cargo build --release
--target wasm32-unknown-unknown -p esp32sim-wasm`, copy
`target/.../esp32sim_wasm.wasm` to `wasm/esp32sim-bridge.wasm`.
Artifact 4,941,601 bytes, md5 `bcdcb96d6b8e85f250eb4a0e5b99701d`, SHA-256
`b5cddd6466d273edde3ad1bde8be58e59d6e1de233ea1b06b95f00ac456a1115`; 107 WASM
function exports, 17 `esp32sim_bridge_*` plus `esp32sim_new_bridge`, and no
missing required export. The frontend mirrors were copied byte-for-byte.

**Proof:** `node wasm/openhw-probe/i2c-txn-framing-proof.mjs all` →
`wasm/openhw-i2c-txn-framing-evidence.json`, `allGreen: true` on classic/S3/C3/C6.
Generic `components_probe.ino` traffic at 0x3C is one framed write record
`00 a0…af` with STOP=1; 0x42 is write `10` then read `deadbeef` (read=1);
SPI is eight one-byte records with real boundaries (host 3 on classic, host 2
on the RISC chips). No Adafruit-specific pattern is used anywhere in the proof.

**Frontend:** `esp32sc-runner.ts` replays each I2C record as one host-model
transaction (`start(addr, rw)`, bytes, `stop()`), stages reply bytes from real
read records, and maps SPI records into `exchange()` per byte without splitting
a MAX7219 register write into per-byte frames. Original OLED cell stays green
(3.4 % fill, 78 lit bytes, displayOn On, 1080 host RX bytes). New S3/C3/C6
cells prove 74HC595 SPI (`shiftReg=storageReg=outputs=0xA5`), 1 kHz PWM buzzer
(`status=Buzzing`, `frequency=1000 Hz`) and UART RX injection → `RX=Z` → guest
TX. I2S/MAX98357 and 1-Wire/DHT remain precise `test.skip` cells with the
exact ABI reasons recorded in `matrix.md`.

**Frontend rerun caveat:** a later full-suite rerun while other agents were editing UI sources lost some cells to Vite full reloads (`Execution context was destroyed`); those cells were re-run individually and passed. The OLED cell was re-run last and passed (3.4 % fill, 78 lit bytes).

**Checks:** `cargo test -p esp32sim-wasm --lib -- host_bridge::tests` 2 passed;
`cargo clippy -p esp32sim-wasm --no-deps -- -D warnings` pass; three-repo-mirror
`npm run check:engine-bytes` repo side OK; `npm run build` green in the
frontend; `public/version.json` build noise reverted. No push.

## 24. MicroPython v1.29 guest BLE on esp32sim (same branch `md`, no push)

Date 2026-11-29. No Rust/WASM source changed in this clone: proofs were first
run on the then-committed bridge `c4a02c870cfab4e37686cd42989d10d249c532911f52405bdf4a9604a0043a67`
and re-run green after the unrelated I2C ABI commit `08e12651` on the now
committed artifact `wasm/esp32sim-bridge.wasm`, SHA-256
`b5cddd6466d273edde3ad1bde8be58e59d6e1de233ea1b06b95f00ac456a1115` — the
hash recorded in the three committed evidence JSON files.

### Research and firmware choice

MicroPython's ESP32 port builds `bluetooth` on the NimBLE backend for classic
ESP32, S3, C3 and C6 (`ports/esp32/README.md`, `mpnimbleport.c`,
`boards/sdkconfig.ble`; the v1.29.0 `bluetooth` docs list Central/Peripheral/
Broadcaster/Observer, GATT client/server and pairing). All four generic board
download pages advertise BLE; v1.26+ images are NimBLE builds. The latest
stable image at the time is **v1.29.0 (2026-08-24)**. Chosen image:
`ESP32_GENERIC_C3-20260824-v1.29.0.bin`, SHA-256
`bf72ed9eb88ad3a8f49d02c3d371f9ea34c90a8a303aeb9e324d8efd4a2a655a`,
fetched by `tools/fetch-micropython-boards.sh`; its pinned `.meta.zip`
(SHA-256 `3bbdb710…`) supplies `ESP32_GENERIC_C3-20260824-v1.29.0.elf`
(SHA-256 `9667dce7…`). `readelf -sW` on that ELF shows every symbol
`esp_soc::ble::vhci::install` requires: `esp_bt_controller_init`,
`esp_bt_controller_enable`, `esp_vhci_host_register_callback`,
`esp_vhci_host_check_send_available`, `esp_vhci_host_send_packet`,
`xTaskCreatePinnedToCore`, `vTaskDelay` and `_bt_controller_bss_start/end`
(0x3fca1000/0x3fca12c0), so `esp32sim_ble_virtual` returns 0.

The combined image is loaded by the RISC-V mask ROM at flash **0x0**
(bootloader 0, ptable 0x8000, factory 0x10000–0x200000). Its partition table
has no `vfs` entry, so MicroPython creates one in the remaining 2 MiB from
**0x200000**; `examples/micropython-ble/build-vfs.sh` packs a full 2 MiB
LittleFS v2 image (4096-byte blocks, 32-byte pages) with `main.py`. No source
or emitted bytes were faked: every `MPY-*` line below is the guest's UART
output; host truth is the same ABI the browser worker uses.

### Proofs (all green, evidence JSON under `wasm/`)

| Proof | Guest script / host truth | Result |
| --- | --- | --- |
| `node wasm/openhw-probe/micropython-ble-proof.mjs c3 scan` | `examples/micropython-ble/scan.py`: `BLE.active(True)`, `gap_scan` with an IRQ callback. Host sets nearby `name=OpenHW-Peer,addr=60:55:f9:00:11:24,type=public,rssi=-60` via `esp32sim_ble_nearby`. | Guest printed `MPY-SCAN-RESULT 6055f9001124 -60 0201060c094f70656e48572d50656572` (name bytes decode to `OpenHW-Peer`), `MPY-SCAN-DONE 2`, `MPY-SCAN-FINAL 2`; host `[ble]` lines report the same address/RSSI/name. `{"allGreen":true}`. |
| `node wasm/openhw-probe/micropython-ble-proof.mjs c3 advertise` | `examples/micropython-ble/advertise.py`: registers a READ\|WRITE characteristic, `gap_advertise(100000, b'\x02\x01\x06\x09\x09MPY-Peer')`. Built-in virtual controller; host sends `esp32sim_ble_virtual_command("connect")` after seeing the guest's advertisement. | Guest `MPY-ADVERTISING 16`, then `MPY-CONNECTED 1`; host `[ble] advertising name="MPY-Peer" data=02010609094d50592d50656572`, `[ble] connected handle=0x0001 guest=peripheral`, command rc 0. `{"allGreen":true}`. |
| `node wasm/openhw-probe/micropython-ble-hci-proof.mjs c3 advertise` | Same guest, forwarding mode 1 (`esp32sim_ble_forward_mode`) with a real Bumble 0.0.231 central/controller on Bumble's `ws-server` H4 transport. | Bumble saw `advertisement name=MPY-Peer`, `connected`, full SC pairing (`ltk-request-sent`, `ltk-reply-acked`, `deferred-encryption-change`, `pairing-complete`), then `read` = `48656c6c6f20576f726c642073617973204e65696c` ("Hello World says Neil"), `write` = `4f4857`, `read-back` = `4f4857` on UUID `BEB5483E-…-B26A9`, `gatt-complete`; guest printed `MPY-GATTS-WRITE 4f4857` and encryption IRQ `28 (1, 1, …)`. 753 bytes guest→Bumble, 984 back over the ABI. `{"allGreen":true}`. |

Evidence files: `wasm/openhw-mpy-c3-{scan,advertise}-evidence.json` and
`wasm/openhw-mpy-c3-advertise-hci-evidence.json`. They record all loads (rc 0),
firmware/VFS/ELF/WASM hashes, 12 emulated seconds for the built-in runs
(1,920M instructions) and the header bytes of every H4 packet for the Bumble
run. `web/wasm/fw/mpy-c3-ble.json` is the generic `tools/wasm-test.mjs`
manifest; `ESP32SIM_WASM=wasm/esp32sim-bridge.wasm node tools/wasm-test.mjs
mpy-c3-ble` passes.

### Honest limits

- Only the C3 image/ELF was fetched and proven here. S3/C6/classic v1.29.0
  images exist with the same NimBLE `bluetooth` module, but no S3/C6/classic
  MicroPython boot proof was added in this round.
- The Bumble path does **not** raise the guest's `_IRQ_CENTRAL_CONNECT`:
  Bumble's `LocalLink` sends LE Connection Complete to the initiating
  controller only, so the peripheral controller never emits it. The guest's
  connect IRQ is proven with the built-in controller instead; the Bumble run
  proves the connection via its own `connected` event and the encrypted GATT
  bytes. Injecting the event by hand was tried (`MPY_INJECT_CONN=1`) and left
  disabled because it did not produce the IRQ.
- MicroPython omits IRQ/flag constants from the `bluetooth` module to save
  ROM; guest scripts define them with `micropython.const`. This is firmware
  behaviour, not an emulator gap.
- No RF, spectrum or Classic BT claim. The frontend runner gap for BLE is
  documented separately in the frontend handover/matrix files.

### Frontend BLE wiring (same date, frontend commit `30443400`)

The browser runner `src/worker/runners/esp32sc-runner.ts` now has an opt-in
built-in BLE path. Board attrs `ble:1`, `bleElfUrl`, `bleNearby` and
`bleConnect` install the VHCI hooks **before boot** through the existing
`esp32sim_ble_virtual` ABI and publish the emulator's own `[ble]` lines as a
`BLE host truth` console line. `FIXEDBIN:<url>` is also handled, so a curated
flash image can be loaded without a compile. The bundled assets are a 2 MiB
C3 BLE-server flash image (SHA-256 `4c1bf496…`) and a 624-byte symbol ELF
(SHA-256 `dd06967d…`) generated by `tools/make-ble-symbols-elf.py` from the
pinned C3 `app.elf`; `public/firmware/esp32sc-c3-ble-NOTICE.txt` records the
licences. The e2e spec `tests/e2e/esp32sc-ble.spec.js` passed 2/2 in headless
Chromium on an isolated build: guest `Starting BLE work!` /
`Characteristic defined!` and host lines
`advertising service=4fafc201-… name="BLE Server Example"` plus
`connected handle=0x0001 guest=peripheral` with `elfRc 0`, `connectRc 0`.
The default-off test confirms no ELF fetch, no connect command and no
connection line.

**Exact forwarded-HCI gap in the frontend:** the WASM exports
`esp32sim_ble_forward`, `esp32sim_ble_forward_mode`, `esp32sim_ble_hci_take`,
`esp32sim_ble_hci_ptr/len`, `esp32sim_ble_hci_rx_push` and
`esp32sim_ble_forwarding` all exist in the loaded module, but the worker
message router (`simulation.worker.ts` / `board.worker.ts`) has no
`ble-forward`/`ble-hci-rx`/`ble-hci-relay` op and the runner only receives a
binary firmware string plus board attrs — not H4 frames. Adding the worker
ops (the clone's `wasm/worker-ble.js` is the reference) and a page-side
controller is required before a frontend Bumble relay can be claimed. This
round did not add those worker ops; the clone's Bumble proofs remain the
full-network evidence.

## 25. One-wire timeline, I2S TX capture and MicroPython BLE on S3/C6 (same branch `md`, no push)

Date 2026-11-30. No behaviour of the existing 18 bridge exports changed; one
**additive** export was added and the whole module rebuilt. All three mirrors
(`src/engines/esp32sim/`, `public/vendor/board-engines/esp32sim/`,
`public/wasm/`) plus `dist/` are byte-identical to
`wasm/esp32sim-bridge.wasm`: **4,945,773 bytes**, md5
`d8563cce74b261861b0fbd9e32bae514`, SHA-256
`c4ea33cd0c890b80ee60f662efceb4a2ed973221cc684af2d984dade3fdc4499`.
`npm run check:engine-bytes` reports REPO SIDE OK; `npm run build` is green;
`public/version.json` build noise was reverted. `cargo clippy
-p esp32sim-wasm --no-deps -- -D warnings` passes. The full workspace clippy
with `--features jit-tests` currently fails in `esp32s31` on a pre-existing
`needless_range_loop` warning from Rust 1.99.1, unrelated to this change.

### Additive one-wire ABI

| Export | Contract |
| --- | --- |
| `esp32sim_bridge_gpio_schedule(e, ptr, cap) -> records` | Each 10-byte record is `u64le cycle, u8 pin, u8 level`. Only cycles strictly after the current bus cycle are accepted; they enter the same `ScriptAction::Gpio` timeline the CLI's `gpio` script uses. The existing `esp32sim_bridge_gpio_take` supplies the guest's timed output edges. |

`Machine::schedule_gpio` (`esp-soc/src/machine.rs`) inserts and re-sorts from
the script cursor so already-consumed events stay in order; the WASM wrapper
validates the record size and never trusts a guest value to panic.
`wasm/openhw-probe/onewire-schedule-proof.mjs s3|c3|c6` boots a bit-banged
DHT22 sketch, captures the guest's GPIO4 start edge from `gpio_take` and then
schedules three host levels at exact cycles. The sampled pin sequence is
`0,1,0` on all three chips (`wasm/openhw-{s3,c3,c6}-onewire-schedule-evidence.json`,
`allGreen: true`). **Precise limit:** a full DHT22 library decode at stock
26/70 us pulses is NOT claimed. In this engine the guest's GPIO polling loop
costs more than a pulse width (measured widths 50/94 us for 26/70 us host
slots, with later bits lost), which is a guest-side timing artefact rather
than an ABI gap; `onewire-dht22-proof.mjs` retains the negative result and its
width trace. The bridge timeline itself is proven.

### I2S TX host truth on S3

`wasm/openhw-probe/i2s-take-proof.mjs` boots an Arduino-ESP32 3.x sketch using
IDF 5's `i2s_std` driver from `fw/s3-i2s-tx/` and calls
`esp32sim_bridge_i2s_take` on the real WASM module. Guest printed
`NEW:1 INIT:1 EN:1 W:64`; the host captured 132 PCM frames through the S3
GDMA→I2S0 path (`wasm/openhw-s3-i2s-take-evidence.json`,
`allGreen: true`). The captured samples are zero-valued in this build even
though the guest wrote a non-zero byte pattern: the proof asserts **frame
capture**, not audio sample fidelity. C3/C6 have no `SocBus::audio()` PCM and
remain exact skips.

### MicroPython v1.29 BLE on S3/C6

`tools/fetch-micropython-boards.sh` now pins all three generic boards. The new
images and ELFs are `ESP32_GENERIC_S3-20260824-v1.29.0.bin` SHA-256
`1dd9dcd27ba2d6a1cb7f7b49a063f46d3d807d68b0151161233920228285e300` /
`.elf` `2b4e7ca7685957fba8ac3ba88473c85a69ad20886b961489494efbf8a17074ba`
and `ESP32_GENERIC_C6-20260824-v1.29.0.bin` `3688ba4e2c3949e639f5772e99fdb0efa1258b162a496133f78c108434195c89` /
`.elf` `9bc6f6eb17ae2251173b8378f1cef9e204d57efdc89666a232788f4ece69e185`
(`.meta.zip` hashes are recorded in the script). `micropython-ble-proof.mjs
{s3,c6} {scan,advertise}` and `micropython-ble-hci-proof.mjs {s3,c6} advertise`
are green: the guest scans the host's `OpenHW-Peer` at −60 dBm, advertises
`MPY-Peer`, and a real Bumble 0.0.231 central completes LE Secure Connections
and GATT read `48656c6c6f20576f726c642073617973204e65696c` / write `4f4857` /
read-back `4f4857`. H4 bytes: S3 753/984, C6 749/969. Evidence:
`wasm/openhw-mpy-{s3,c6}-{scan,advertise,advertise-hci}-evidence.json`.
`micropython-ble-hci-proof.mjs` now accepts all three chips; C3's original
evidence is unchanged. A C3 scan proof was re-run on the final rebuilt module
to confirm the new export does not affect BLE behaviour.

### Frontend forwarded-HCI wiring

`src/worker/runners/esp32sc-runner.ts` gained opt-in `bleForwardMode` and
`bleHciRelayUrl` board attrs plus public `bleForward`, `bleHciRx` and
`bleHciRelay` methods; it owns one binary WebSocket whose frames are exactly
one H4 packet (Bumble `ws-server` framing), queues packets emitted before the
socket opens, and publishes H4 counters and host-truth lines. The shared
message routers in `simulation.worker.ts` / `board.worker.ts` gained the
`ble-forward` / `ble-hci-rx` / `ble-hci-relay` ops and a `BLE_HCI_TX` fan-out;
every op is a no-op for boards without an esp32sc runner, and no socket, poll
or extra WASM call exists while forwarding is off. Curated merged flash images
and symbol ELFs for S3/C3/C6 live in `OpenHW-studio-frontend/public/firmware`
with hashes in `esp32sc-hci-ble-NOTICE.txt`; `tools/make-ble-symbols-elf.py
--c6` preserves the 160-byte `esp_app_desc` record C6's `Ble::enable` needs.

**WebUI result (final):** `tests/e2e/esp32sc-ble-hci.spec.js` against a
`vite preview` of the built frontend (no HMR) drives a real Bumble 0.0.231
central for S3, C3 and C6. Each board prints `Starting BLE work!` /
`Characteristic defined!`; the worker publishes the first H4 Reset
`01030c00` guest→relay and the matching `040e0401030c00` relay→guest, and
Bumble reports `advertisement`, `connected`, LE Secure Connections
(`ltk-request-sent`, `ltk-reply-acked`, `deferred-encryption-change`,
`pairing-complete`), then GATT read `48656c6c6f20576f726c642073617973204e65696c`,
write `4f4857`, read-back `4f4857` and `gatt-complete`. The final spec run is **3/3 green in one serial pass**; C6 needed the matching full `esp32sc-c6-hci-ble-app.elf` (SHA-256
`f60ae28dc9cb03f02c94a5fc61c9285f9113890cd472672c5ebe50e05a1eb3de`); with
the tiny C6 ELF the guest crashed after the first H4 exchange. No fake H4 bytes: every packet crossed the
`esp32sim_ble_hci_*` ABI. The three merged flash images originally placed the
bootloader at 0x1000 and booted to `invalid header: 0xffffffff`; they were
rebuilt with the bootloader at **0x0**, matching `Soc::BOOTLOADER_OFFSET`, and
the NOTICE hashes were updated.

## 26. Upstream sync: `origin/main` `48565dc7` merged into `md` (2026-12-08)

This clone's `md` branch (26 local commits on base `62d99b74`) merged upstream
`origin/main` at `48565dc7` — 314 upstream commits it had not seen, including
the Web Bluetooth / raw-ATT BLE bridge (#455/#457), the AP+STA socket board
(#453), GPIO trace (#387), WPA2 MIC check (#450), `--flash-file` (#470), new
board devices (PN532, VL6180X, ADXL345, LM75, CardKB2, ILI948x and others) and
the C3 GP-SPI/AES-INT_RAW fixes. Nothing was pushed.

Only three files conflicted; every resolution keeps both sides:

- `esp-soc/src/ble/peer.rs`: `Session` keeps this clone's `link`/`forward`/
  `forward_mode` fields and the forwarding reinstall in `reset()`, with
  upstream's raw-ATT reset semantics (`link_ended`, preserved `att_rx`/host).
- `esp-soc/src/wifi.rs`: the ESP-NOW Action-frame interception stays first in
  `station_tx`/`next_rx`/`nothing_due`, ahead of upstream's `for_station`
  (guest-AP-to-virtual-station) routing and `aps.is_empty()` station gating;
  `nat_line` takes upstream's `(label, t)` signature; `is_espnow_action` kept.
- `wasm/src/machine.rs`: both this clone's `attach_devices()` (bridge device
  refresh) and upstream's `xtensa_jit_instructions()` are kept.

One non-conflicting divergence was synced by hand: `wasm/worker.js` is this
clone's frontend-facing mirror of `web/wasm/worker.js` (identical at the
pre-merge head); upstream changed only the web copy (Web Bluetooth
`ble-virtual`/`ble` ops), so the mirror was re-synced from it — the diff is
purely those additive ops. `wasm/worker-fast.js`, `worker-ble.js` and
`worker-baseline.js` are this clone's variants and were not touched.

Checks on the merged tree (newest stable rustc 1.100.1):
`cargo clippy --workspace --all-targets -- -D warnings` and the wasm32
`jit-tests` Clippy both pass, and
`ESP32SIM_ROM_DIR=<roms> cargo test --release --workspace --no-fail-fast --
--include-ignored --skip external_` is green (2377 passed, 0 failed).
`node tools/wasm-test.mjs hello c3-hello c6-hello p4-hello panel
s31-mosaico` passes on the rebuilt module, `bridge-proof.mjs` is all-green on
S3/C3/C6 against the rebuilt bridge module, and
`node tools/check-evidence-privacy.mjs` passes. The P4 hosted images the new
goldens boot were fetched with `tools/fetch-p4-firmware.sh` (pinned SHA-256).

The committed bridge artifact was rebuilt from the merged source
(`wasm-opt -O3 -g`): `wasm/esp32sim-bridge.wasm`, 4,669,458 bytes, SHA-256
`2194ede8e97caef36c4048cc3ad6d45dac876185b45c160af801d8629724a911`; its 115
exports include every bridge, ESP-NOW (`esp32sim_set_mac` included), BLE
forwarding and virtual-peer symbol. `wasm/esp32sim.wasm` (the untouched
published snapshot, see `wasm/PREBUILT.md`) is unchanged. The pre-merge `md`
head is preserved on branch `md-pre-upstream-sync-48565dc7`.

## 27. Thread (802.15.4) support and BLE re-verification (2026-12-08)

Three agents worked in parallel worktrees off `ce459f28`; integrated as merges
`thread/radio` (`7b788772`), `thread/wasm-link` (`a9bd305a`) and `thread/proof`
(`905bd3f3`), plus two integration fixes. Nothing pushed by the agents.

**Radio (`esp32c6/src/radio.rs`, IDF 5.5.4 headers cited inline).** Synthesised
version-2 enhanced ACKs (pending bit from a new frame-pending table with
`set_frame_pending[_ext]` host API; received header IEs are not echoed, matching
OpenThread's generator which builds fresh IEs), energy-based CCA modes from
`ED_CFG`, and named MAC-security registers. Frames are not encrypted/decrypted by
the model (TX security programming round-trips only), and a guest-generated
enhanced ACK is not fetched from its buffer — the model synthesises instead.
11 new tests in `esp32c6/tests/radio_thread.rs`.

**Proof (`examples/thread-ot/`).** ESP-IDF v5.5.4 `ot_cli` built for ESP32-C6 runs
unmodified: single node reaches Leader (mesh-local IPv6, 15 TX, no unsupported
radio commands); two nodes on `esp32c6::net::Network` attach (leader + child).
The one blocker found — every mote cloned the same HW-RNG stream, hence the same
random Thread extended address — is fixed in `28972ae3`: the C6 HW RNG is seeded
from the node MAC (`mac_rng_seed` in `esp32c6/src/periph.rs`, covered on the
reboot path), after which the two-node harness attaches with no extaddr/RNG
manipulation (extaddrs `e2937b8ab882fe0c` / `2256efc202801df0`).

**WASM relay (`wasm/src/radio154.rs`).** `esp32sim_radio154_receive` (PSDU
without FCS, rssi/lqi; rc 1 = no 802.15.4 radio, 2 = bad args, 3 = radio did not
take it), `esp32sim_radio154_take/ptr/len` for guest TX + hardware ACKs, and
worker ops `{op:'radio154'}` in / `{radio154}` out per slice in both
`wasm/worker.js` copies (byte-identical). TX frames are queued at their start
cycle in the C6 bus (cap 1024) so post-slice polling cannot lose them. Bare C6
only; the P4+C6 coprocessor returns rc 1. The frame-pending setter is not yet
exposed over the WASM ABI.

**BLE re-verification and `set_mac` fix.** A fourth agent re-ran the BLE matrix
on C3/C6/S3 (native `ble`/`ble_full` suites, `ble-api`/`ble-connection`,
Bumble/Pyodide HCI-forwarding and MicroPython proofs): virtual peer, forwarded
HCI incl. real-Bumble LE Secure Connections, and ACL fragmentation pass on all
three chips (C3 built-in full BLE passes; two harness-only artefacts — a fake
page peer with hardcoded SMP confirm/random, and a 10 s advertisement wait too
short for Xtensa speed — are documented in its report, not engine bugs). One
genuine gap was found and fixed: `esp32sim_set_mac` was a no-op on C3/S3/C6 (only
classic ESP32 overrode it). Per-chip `SocBus::set_mac` overrides now rewrite the
BLK1 eFuse MAC words `0x44`/`0x48` (preserving the rest of word `0x48`), and the
C6 reseeds its MAC-seeded HW RNG to match; one regression test per chip
(`tests/set_mac.rs`). TX-power API behaviour remains untested (no fixture).

**Checks on the integrated tree:** both Clippy steps pass; full workspace suite
`cargo test --release --workspace --no-fail-fast -- --include-ignored --skip
external_` green (2381 passed in the first pass; the only failures were six
missing pinned P4 firmware images in this checkout — fetched with
`tools/fetch-p4-firmware.sh`'s pinned hashes, after which `goldens` 52/52 and
`host_control` 8/8 pass); `wasm-test.mjs hello c3-hello c6-hello c6-energy-scan
c6-contiki` pass; `ble-api`/`ble-connection` pass; MicroPython S3 BLE scan
passes; `bridge-proof.mjs` all-green on S3/C3/C6;
`check-evidence-privacy.mjs` passes (re-run at commit time).

**Artifact:** `wasm/esp32sim-bridge.wasm` rebuilt from the integrated source
(`wasm-opt -O3 -g`), 4,676,414 bytes, SHA-256
`0bfde8b98d8d45f6317f812cae93229b8b6041756267509505adf10eacd9eea4`, 119 exports
(the 115 of §26 plus the four `radio154` exports; `esp32sim_set_mac` now honoured
on C3/S3/C6 as well as classic ESP32).

## 28. Thread completion and Phase-1 engine batch (2026-12-08)

Four agents in parallel worktrees off `3ee04d35`, integrated as merges
`thread/finish` (`e3a5f65a`), `wasm/i2c-regfile` (`befc8628`),
`esp-periph/timg-wdt` (`5730c828`), `esp-soc/ota-boot` (`0d50288e`); the only
conflict was both appended tests at the end of `wasm/tests/abi.rs` (kept both).

**Guest enhanced ACKs.** When firmware writes `ENHACK_GENERATE_DONE_NOTIFY`
(0x7c, IDF 5.5.4 `ieee802154_struct.h`) during `TX_ENH_ACK` for a version-2 AR
frame, the bus fetches the frame at `DMA_TX_ADDR` and that exact frame (guest
CSL/link-metric IEs, pending bit, addressing) goes on the air instead of the
synthesised ACK; no notify by turnaround expiry sends the synthesised ACK.
Exactly one ACK per frame either way. Deviations from IDF, documented in code:
synthesised fallback exists (IDF sends nothing without a generator), the
deadline is turnaround expiry rather than `TX_ACK_TIMEOUT`, and the fetch
happens at the notify write. Note OpenThread's own data frames are 802.15.4-2006,
so OT-to-OT traffic takes the plain hardware ACK even on silicon; the enhack
path fires for v2 AR frames. The two-instance proof
(`wasm/openhw-probe/thread-two-instance-proof.mjs`, IDF `ot_cli` firmware, two
module instances pumping `radio154` frames) verifies leader+child attach and a
guest-generated enhanced ACK `[12 28 77 ff ff 34 12]` to a crafted v2 probe.

**WASM 802.15.4 ABI additions.** `esp32sim_radio154_set_pending(emu, short,
pending)` drives the frame-pending table (sleepy-child/page-as-parent flows);
`esp32sim_radio154_receive_ch` adds a channel argument (rc 4 = wrong channel,
not delivered, checked after bad-args/non-C6 and before not-listening);
`esp32sim_radio154_chan(emu, index)` returns the channel captured at TX/ACK
start. Worker drains post `{radio154, radio154Ch}`; copies stay identical.

**I2C register-file bridge device.** New
`esp32sim_bridge_i2c_regfile_set(e, bus, addr, reg_width, ptr, len)` installs a
shadow-register device (rc 1 not a bridge machine, 2 bad args: null/empty/>64KiB
contents, width not 1/2, bus>255, addr>127). First `reg_width` bytes of a write
set the register pointer, which persists across STOP (as every in-tree device
model), subsequent bytes write the shadow (extends with zeros, wraps at the
address space), reads return shadow bytes auto-incrementing (past the end:
0x00). Two-byte register addresses are big-endian, matching every 2-byte device
in-tree (GT911, OV5640). Last `_set` wins per address against the older scripted
byte-queue mode; txn capture and the NACK flag are shared. Firmware-level
readback proof (guest writes a register address, reads an ID register with
repeated start) remains to be added on top of the unit/ABI tests.

**TIMG watchdog.** The shared `TimerGroup` now counts watchdog stages over
delivered APB ticks/prescaler: stage interrupt sets `INT_RAW` at the per-chip
bit (**2** on S3/P4/classic, **1** on C3/C6 — IDF 5.5.4 `timer_group_reg.h` per
chip) and the matrix source; `WDTFEED` restarts counter/stage, raw clears via
`INT_CLR`. S31 keeps its own `Mwdt`. Limits: reset stages set a flag no SoC
polls yet (counter stops until fed; no reboot), `WPROTECT` is stored not
enforced, `USE_XTAL` is ignored (C3/C6 expiry at ~half the XTAL-based wall time;
S3/classic/P4 APB-sourced unaffected).

**OTA-aware boot + multi-ELF.** New `esp-soc/src/partition.rs`: partition-table
parsing and otadata selection exactly as IDF 5.5.4's bootloader (CRC over the
4 seq bytes only; active copy = larger valid seq; candidates: otadata slot →
backwards to factory → remaining OTA slots → test). `Machine::boot_app_auto()`
tries candidates in order (skipping erased/out-of-flash slots); the WASM
app-direct path uses it when a table is present and falls back to the historical
fixed `0x10000`. Deviations: no MD5 entry verification, no anti-rollback
secure-version check. `add_symbols` now keeps every ELF and re-matches symbols
to the running app's `esp_app_desc` (project+version) at boot/reboot, logging a
mismatch once; consequence: with several `--elf` files only the matching app's
symbols stay applied after boot (bootloader+app merged tracing loses the
bootloader's symbols; pre-boot stub resolution improves).

**Checks on the integrated tree:** both Clippy steps pass;
`ESP32SIM_ROM_DIR=<fw> cargo test --release --workspace --no-fail-fast --
--include-ignored --skip external_` → **2431 passed, 0 failed** (goldens
unchanged, none regenerated); `wasm-test.mjs hello c3-hello c6-hello
c6-energy-scan c6-contiki c6-rpl-net` pass; `thread-two-instance-proof` OK
(guest-generated enhack seen, synth fallbacks 0); `bridge-proof.mjs` all-green
S3/C3/C6; `check-evidence-privacy.mjs` passes.

**Artifact:** `wasm/esp32sim-bridge.wasm` rebuilt (`wasm-opt -O3 -g`), 4,814,270
bytes, SHA-256 `6174114edebad343aad90ad1f354e367054cbe91773282deb3904c0b540d14b8`,
123 exports; `wasm/openhw-bridge-exports.json` refreshed (16 required bridge
exports incl. `esp32sim_bridge_i2c_regfile_set`, missing []).

## 29. Wave 2: console choice, guest-AP reachability, Thread demo page (2026-12-08)

Three agents off `e45c8afd`, integrated as merges `wasm/console-choice`
(`39d84fe9`), `wasm/wifi-sta` (`78f64c4e`), `web/thread-demo` (`66e51eb9`),
plus integrator worker wiring.

**Console choice.** `esp32sim_set_console(emu, mode)` (0=both default, 1=uart0,
2=usb) filters the tagged serial push at the Rust layer (`Console::web_mask`
in `esp-soc/src/console.rs`, applied in `Machine::drain_console`, the late-join
hello backlog, and P4+C6 `c6` lines). Never called = exactly today's behaviour;
serial input, backlogs, `--exit-on` untouched. Worker: `create.console` field
and `{op:'console'}` op in both `worker.js` copies.

**Guest softAP reachability.** The only missing link was WASM wiring: new
`MachineApi::attach_wifi_station` + `esp32sim_wifi_sta` (rc 0 ok / 1 unsupported /
2 bad spec; spec parsed by the shared `StaConfig::parse`, null/oversized refused
before reading) and worker op `{op:'wifi-sta'}`. The `StationLink` neighbour
already carried relayed frames both ways once joined (pinned by an existing
esp-soc test); no StationLink change was needed. Gateway contract (alone mode,
no built-in AP): page enables ethernet relay, calls `wifi_sta`, then relays
Ethernet frames; the gateway is the DHCP client (firmware AP serves DHCP —
`VirtualSta` does no DHCP in relay mode) and retries DISCOVER until accepted
(pre-join receives refuse with rc 1). AP+STA demux is deliberately not done.

**Thread demo page.** `web/thread-demo.html`+`.js`: two C6s in separate Web
Workers (Contiki images) pumping `radio154` frames. First merge shared one MAC
(worker `create` could not set it) so peers were dropped as "frame from
ourselves"; integrator added `create.mac` (`esp32sim_set_mac`, distinct per
node) to both worker copies. Re-verified headlessly (Playwright/Chromium):
distinct addresses `0200.00ff.fe00.0001/2`, bidirectional pump, app-level
`rx len 4 count N from <peer>` on both consoles.

**Checks:** both Clippy steps pass; full workspace suite 2434 passed / 0 failed;
`bridge-proof.mjs` all-green S3/C3/C6 on the rebuilt module; `wasm-test.mjs`
hello/c3/c6 pass; evidence-privacy passes.

**Artifact:** `wasm/esp32sim-bridge.wasm` rebuilt, 4,826,515 bytes, SHA-256
`2614741cf08eeda0fd194dda864820d4a668b59b340c3783e5cde94d3d18c416`, 125 exports
(+"esp32sim_set_console", "esp32sim_wifi_sta"); `openhw-bridge-exports.json`
refreshed.

## 30. BLE forwarded HCI plain mode vs Bluedroid compat (2026-12-08, branch `fix/ble-mode0`)

Mode mapping (three enumerations — the source of repeated confusion):

| layer | plain external | compat | off |
|---|---|---|---|
| frontend/worker attr | 1 | 2 | — |
| WASM ABI `esp32sim_ble_forward_mode` | 1 | 2 | 0 |
| esp-soc `Session::forward_hci_mode` | **0** | 1 | — |

Each chip's `Soc::ble_hci_forward_mode` converts WASM→session with `mode - 1`
(S3/C3/C6/classic, identical). "Plain mode 0" therefore means WASM mode 1.
Compat (WASM 2 / session 1) lets the built-in virtual controller answer HCI
commands while the page supplies link events/ACL — a shim for Bluedroid
fixtures, never a claim of a fully external controller. `ble-hci-runner.mjs`
now accepts names (`'plain'`/`'external'`/`'compat'`/`'off'`) or WASM numbers,
rejects anything else, and asserts `esp32sim_ble_forwarding() == 1` after
installing a non-zero mode.

**Plain-mode end-to-end with a real Bumble 0.0.231 controller/host**
(`ble-hci-bumble-peer.py`, `ws-server` H4 transport): no engine bug was found —
plain mode already worked; the failures were harness-side (see below).
One-command regression: `node wasm/openhw-probe/ble-hci-bumble-plain-proof.mjs`
(c3/s3/c6 NimBLE ble-server fixtures). All green: advertisement (`BLE Server
Example`), connected, SC pairing (`ltk-request-sent`, `ltk-reply-acked`,
`deferred-encryption-change`, `pairing-complete`, HCI Encryption Change
`04080400010001`, no guest SMP Pairing Failed), GATT read `424c4520…706c65`
("BLE Server Example"), write `4f4857`, read-back; C3/S3 also `disconnected`.
Wire bytes ≈849 guest→Bumble / 1110 back (C6 845/1095). Evidence:
`wasm/openhw-{c3,s3,c6}-ble-hci-bumble-evidence.json` (now records
`forwardMode {wasmAbi:1, sessionMode:0}` and `bleLines: []` — zero built-in
controller lines, pinning that nothing was answered locally).

MicroPython v1.29 guest (`micropython-ble-hci-proof.mjs … advertise`, WASM
mode 1) also green on c3/c6/s3: Bumble saw `MPY-Peer`, connected, SC pairing
as above, read `Hello World says Neil`, write/read-back `4f4857` on
`BEB5483E-…-B26A9`; guest printed `MPY-GATTS-WRITE 4f4857` and encryption
IRQ 28. Two harness fixes were needed: (1) the Bumble peer's advertisement
wait grew 10 s → 60 s (S3 guest boots/advertises slowly under the JIT and the
proof failed before it emitted anything); (2) the proof's claim that Bumble
never sends LE Connection Complete to the peripheral host was wrong — the
wire capture contains `043e13…` (status 0, handle 1, role peripheral) from
Bumble itself, now a check (`leConnectionCompleteFromBumble`, zero
host-injected packets). The guest script listens only for central-connect
IRQ 1, so the peripheral connection surfaces as IRQ 29 + encryption IRQ 28.

Rust pin: `plain_external_mode_zero_never_answers_locally_even_across_reset`
in `esp-soc/src/ble/peer.rs` (session mode 0 publishes H4, answers nothing
locally, reinstalls plain after a guest reset; compat mode 1 still answers).

**Limits (unchanged):** classic ESP32 Bluedroid in plain mode still stops
after `0x2008`/`0x2009` (§18) — use compat mode 2 for that fixture
(`ble-hci-classic-proof.mjs`, green). `ble-hci-gatt-proof.mjs` (page peer, no
Bumble) fails `smpJustWorksCompleted` at HEAD with and without this change.
No RF timing/PHY is claimed anywhere here; Bumble's LocalLink is a simulated
link layer, not radio.

## 31. Caveat fixes: BLE plain mode, TX power, Thread security, guest-AP e2e (2026-12-08)

Four agents in parallel worktrees off `e19a7e9a`; integrated as merges
`fix/thread-security` (`e5886c86`), `fix/ble-mode0` (`6bccc348`),
`fix/ble-txpower` (`9937e4aa`), plus the frontend guest-AP branch
(`fix/guestap-e2e` `5e81a4cd`, merged frontend-side as `03c10567`).

**BLE plain HCI mode 0 — proven, no engine bug.** Plain external forwarding
(session mode 0 = WASM/frontend mode 1) works end-to-end with a real Bumble
0.0.231 controller on C3/S3/C6 for both NimBLE fixtures and MicroPython:
advertising → connection → LE Secure Connections → encrypted GATT read/write,
with zero locally-answered commands (`bleLines: []`) and no guest SMP failure.
Failures were harness-side only: a 10 s advertisement wait too short for the
slow S3 guest, a mode-mapping footgun in the runner (now named modes +
loud failure when forwarding did not actually engage), and a pairing-status
check that reported failure unconditionally. New durable coverage:
`wasm/openhw-probe/ble-hci-bumble-plain-proof.mjs` (one-command C3/S3/C6
regression) and a Rust test pinning that session mode 0 never answers locally,
including across guest reset. Classic ESP32 Bluedroid in plain mode remains
blocked after `0x2008/0x2009` (pre-existing); compat mode covers that fixture.

**BLE TX power — real bug fixed.** `esp_ble_tx_power_set_enhanced` was not
hooked in the virtual controllers, so a real guest panicked in a reboot loop;
legacy get returned a constant and set accepted invalid type/level/connection
arguments. New `examples/ble-tx-power` NimBLE fixture (IDF 5.5.4, built for
C3/S3/C6, images committed under `web/wasm/fw/public/`) exercises legacy +
enhanced set/get, invalid arguments, and pre-init reads. The virtual
controllers now model all four APIs per chip (DEFAULT/ADV/SCAN/INIT slots,
DEFAULT fallback, connection slots gated on a live link, IDF error codes,
reset on guest reset); virtual serial output is byte-identical to C3
full-mode ground truth on C3/S3/C6. Four new ROM-gated tests in
`cli/tests/ble.rs`. Connected-link TX power is unit-tested only (no fixture
establishes a connection for it); classic ESP32 is params + unit tests only.

**Thread MAC security — implemented (TX offload).** Per IDF 5.5.4 evidence, TX
security is a programmed hardware offload (`OT_RADIO_CAPS_TRANSMIT_SEC` only;
OT does no software TX crypto), while RX decryption is software above the MAC
by design (no RX-security registers exist). The C6 model now runs AES-CCM*
(RFC 3610, `esp-periph/src/crypto.rs`, Python-`cryptography` known-answer
tests) at TX fetch when `tx_security_en` is set — aux header parsed exactly as
`esp_ieee802154_frame.c`, guest SRAM stays plaintext, refusals raise
`TX_ABORT/TX_SECURITY_ERROR` with the `TX_SEC_ERR_*` sub-reason, enable cleared
at every terminal state as `ieee802154_sec_clear` does. Secured guest-generated
enhanced ACKs are handled; the synthesised fallback ACK stays unsecured
(documented deviation). Unmodified IDF `ot_cli` two-node attach re-verified
3× in this work (both directions' secured frames pass the peer's MIC check).

**Guest-AP `wifiSta` — dedicated gateway e2e added (frontend).**
`tests/e2e/esp32sc-guestap-gateway.spec.js` + `tests/fixtures/esp32sc-guestap/`
(Arduino SoftAP+HTTP sketch compiled in-browser): guest AP alone (no built-in
AP), virtual station joins it over the air, Ethernet relay to the stock
unified gateway room, HTTP GET returns the guest marker (`guestap-marker-7f3a`,
lease `192.168.4.2`). Proven discrepancy vs. the original premise: the stock
gateway hub intercepts UDP/67 and serves DHCP itself (guest AP's DHCPS is
bypassed), and its virtual-network `.1` RSTs are echoed into the guest —
both gateway-lane behaviours, absorbed by the spec's host-peer retry logic and
documented in the fixture README; no runner or engine change was needed.

**Checks on the integrated tree:** both Clippy steps (`-D warnings`) pass;
`ble` suite 14/14 (incl. 4 TX-power), `goldens` 52/52 unchanged,
C6/esp-periph/esp-soc/wasm suites green, other chip/core suites 1102 passed /
0 failed; `ble-hci-bumble-plain-proof.mjs` exit 0 (C3/S3/C6);
`wasm-test.mjs hello c3-hello c6-hello c6-energy-scan c6-contiki` pass;
evidence-privacy passes. (One full-workspace `cargo test` invocation died
mid-compile from a transient `target/release/build` disappearance under disk
pressure — the same suites were then run green in bounded batches above; no
test result was taken from the interrupted run.)

**Artifact:** `wasm/esp32sim-bridge.wasm` rebuilt (`wasm-opt -O3 -g`),
4,842,590 bytes, SHA-256
`2ee852c90949bb635a2bc1119391a9c49ef4984c65ea72772763b7e6c07bb3af`, 125 exports
(unchanged surface; TX-power/security are internal model fixes).
`wasm/openhw-bridge-exports.json` refreshed.

## 32. Classic Bluedroid in plain mode: root cause (2026-12-09, branch `fix/classic-plain`)

Supersedes the "classic still stops after `0x2008`/`0x2009`" limit in §30/§31.
No Rust or WASM changed (artifact above, `2ee852c9…`, unchanged): the engine
plain path was never dropping packets. The stall was caused by the *answers*
the two page-side responders gave to Read Local Extended Features (`0x1004`),
which classic Bluedroid validates during controller bring-up.

Mode mapping (verified in `wasm/openhw-probe/ble-hci-runner.mjs:4-9`): frontend
1 = external, WASM ABI `esp32sim_ble_forward_mode` 1 = plain / 2 = compat,
esp-soc `Session::forward_hci_mode` (`esp-soc/src/ble/peer.rs:846-850`) 0 =
plain / 1 = compat. `0x2008`/`0x2009` are LE Set Advertising Data /
LE Set Scan Response Data (`esp-soc/src/ble/opcodes.rs:39-40`); the command
the guest never reached in plain mode was LE Set Advertising Enable
`0x200a=01` (`010a200101`), and in compat mode it also sends, in order,
`0x200a=00`, `0x2008`, `0x2009`, `0x200a=00`, `0x2006` (LE Set Advertising
Parameters), `0x200a=00`, `0x200a=01` — 39 HCI commands total.

Byte-level evidence (classic fixture `wasm/openhw-probe/fw/esp32-ble-server/`,
direct-WASM runner, same guest in every run):

| Responder (plain mode unless stated) | Guest behaviour |
| --- | --- |
| Compat mode 2 (built-in answers, §18 ground truth) | 39 commands, reaches `0x200a=01`, GATT read/write pass (`ble-hci-classic-proof.mjs`) |
| Plain + exact clone of the built-in controller's answers (page-side JS replay of `esp-soc/src/ble.rs` `Controller::hci`) | Identical 39-command sequence, advertising enable reached. Plain forwarding and the classic VHCI glue (`esp32/src/ble.rs`, `esp-soc/src/ble/vhci.rs` Poll/Send) deliver every packet — hypotheses (a)/(c) excluded |
| Plain + the repo's minimal page responder as found | 26 commands, stops after `0x2008`/`0x2009`, no `0x200a` ever (the §18 symptom) |
| Plain + exact clone except `0x1004` page 1 features `[2,0,…]` → `[0,0,…]` (single field) | Reproduces the 26-command stall exactly; guest also skips the LE bring-up reads (`0x200f/0x2002/0x201c/0x2003/0x202a/0x2001/0x2029/0x202e`) |
| Plain + real Bumble 0.0.231 as previously configured (wire dump) | Guest reset-loops HCI bring-up: 22-command cycles ending `0x2029` then `0x0c03` (Reset), 37 cycles in 45 s, never advertises. Every command was answered (813 Command Completes) — Bumble was not leaving a command unanswered |
| Plain + exact clone except `0x1004` max_page_number `1 → 3` with a successful all-zero page 2 (Bumble's native shape, single field) | Reproduces the reset loop (cycles end after `0x2029`, then `0x0c03`) |
| Plain + exact clone with *all* other Bumble differing fields combined (`0x1009` BD_ADDR, `0x201c` supported states, `0x2003` bit 0, `0x202a` size 8), `0x1004` kept at the ESP32 values | Advertising enable reached — those fields are not the cause |

Root cause (case (b), external-controller answers): Bluedroid's init reads
`0x1004` pages while `page_number <= max_page_number` and checks the feature
bytes. The built-in controller reports max page 1, page 0 features
`[0,0,0,0,0x40,0,0,0x80]`, page 1 features `[2,0,0,0,0,0,0,0]`, and status
`0x12` for page > 1 (`esp-soc/src/ble.rs:411-423`). The minimal page responder
answered page 1 with a copy of page 0 (byte 0 `0x00` instead of `0x02`), and
Bumble's native controller answers max page 3 with different page-0 bits
(`0x60` vs `0x40`) and a successful zero page 2. Either mismatch makes
Bluedroid abandon/restart bring-up before advertising enable. No answer was
faked in the engine: plain mode still answers nothing locally
(`plain_external_mode_zero_never_answers_locally_even_across_reset`,
`esp-soc/src/ble/peer.rs:1024-1050`, `bleLines: []` in the evidences below).

Fixes (harness responders only, matching the values a real ESP32 controller
reports to Bluedroid on the same chip):

- `wasm/openhw-probe/ble-hci-controller.mjs`: `0x1004` is now page-aware
  (ESP32 values above); `0x201c` LE Read Supported States and `0x080f`
  Write Default Link Policy are now answered instead of Unknown HCI Command
  (both also reset-looped classic init once `0x1004` was fixed).
- `wasm/openhw-probe/ble-hci-bumble-peer.py`: `0x1004` is shimmed page-aware
  to the same ESP32 values alongside the existing capability shims (all other
  Bumble/BLE behaviour unchanged).

Result: `ble-hci-classic-plain-proof.mjs` (new; plain mode + page responder)
passes advertising/connection/GATT read/write with the same 43-packet count
as compat, and real Bumble in plain mode now completes the full classic flow
(`ble-hci-bumble-proof.mjs esp32`: advertisement, connection, SC pairing with
LTK handshake and HCI Encryption Change, encrypted GATT read/write,
disconnect; `wasm/openhw-esp32-ble-hci-bumble-evidence.json` `allGreen:true`).
`esp32` is now in the default chip list of `ble-hci-bumble-plain-proof.mjs`
(C3/S3/C6 wire bytes unchanged: 849/1110, 849/1110, 845/1095). Compat mode 2
remains available and unchanged.

Remaining limit: plain mode requires an external controller that reports
ESP32-compatible `0x1004` extended-features (and answers `0x201c`/`0x080f`)
for classic Bluedroid; a generic controller presenting different capability
values (stock Bumble defaults) will still make this guest reset-loop its
bring-up. That is a guest/controller compatibility property, not an H4
forwarding gap. `ble-hci-gatt-proof.mjs` still fails `smpJustWorksCompleted`
identically with and without this change (pre-existing, §30).

Checks: classic proof compat and plain both green; Bumble plain proof
c3/s3/c6/esp32 green; `ble-hci-proof`, `ble-hci-acl-proof`,
`ble-hci-latency-proof`, `ble-hci-tcp-backend-proof`, `ble-hci-tcp-proof`
green (unchanged responder users); `cargo test -p esp-soc ble` green (no Rust
changed). No push.

## 32. Follow-ups: classic plain mode, TX-power CONN, pending ABI, gateway AP yield (2026-12-08)

Four more agents, integrated as merges `fix/classic-plain` (`32d1e40a`),
`txpower-conn` (`f0cd959e`), frontend `fix/thread-pending` (`2521639c`,
merged frontend-side), and gateway `fix/gateway-apyield` (`0eae80d`, merged
into `openhw-unified-gateway` main as `6445f9d`).

**Classic Bluedroid plain mode — root-caused, proven.** The stall after
`0x2008/0x2009` was case (b), external-controller answer content: Bluedroid
validates Read Local Extended Features `0x1004` during bring-up and aborts
before advertising enable when page 1 differs from ESP32 silicon (max page 1,
page-1 byte0 `0x02`; Bumble natively answers max page 3 with a zero page 2).
Byte-level bisection reproduced the stall/reset-loop with single-field
mutations. The page-side responders (`ble-hci-controller.mjs`,
`ble-hci-bumble-peer.py`) now answer `0x1004` page-aware with the ESP values
(plus `0x201c`/`0x080f`); classic Bluedroid then completes plain-mode Bumble
pairing + encrypted GATT, and `esp32` joined the plain-proof defaults. No Rust
changed; plain mode still answers nothing locally. Stock-default Bumble with
non-ESP capability values will still reset-loop this guest — a controller
compatibility property, not a forwarding gap.

**BLE TX power on a connected link — fixture + two more bugs fixed.** New
`examples/ble-tx-power-conn` NimBLE GATT server probes CONN legacy+enhanced
set/get at connect, after disconnect, and on reconnect (C3/S3/C6 built;
images committed). Exposed: wrong-handle CONN access was accepted while any
link was up, and a previous link's CONN level survived reconnect. Slots are
now keyed to the live handle (`Session::conn_handle`) and dropped when the
link changes. All 22 markers byte-identical across C3-full/C3/S3/C6-virtual;
8/8 `ble_tx_power_*` CLI tests pass. Limits: no pairing forced (probes at
connection completion), single-link model (handle always 1), classic not
re-run with this fixture.

**Frame-pending over the WASM ABI/frontend.** The engine already exported
`esp32sim_radio154_set_pending`; the frontend runner now exposes
`threadSetPending(shortAddr, pending)` (ABI rc mirrored: 2 bad args checked
first, 1 no radio, else ABI rc) with telemetry counters, plus board attr
`threadPending` (comma-separated short addrs) applied once at `startThread`.
No per-frame calls in `pumpThread`; the Go thread room stays a dumb broadcast
(no wire pending convention).

**Gateway guest-AP yield.** `openhw-gw` now, for rooms with a claimed soft AP
(`APOwnerSet`): broadcasts DHCP to peers instead of serving it (guest AP's
DHCPS leases the station), and skips the gVisor VN feed (no RST poison).
Predicates factored (`shouldServeDHCP`/`shouldFeedVN`); unclaimed rooms are
byte-for-byte unchanged. Explicit claim token accepted: literal text
`AP_OWNER` (closes the race before the AP's first ARP-from-.1). Frontend sends
it via `GatewayLink.sendText` (ordered pre-open backlog) only when `wifiSta`
is configured. `go test ./...` + `-race` clean; live two-client smoke passed
all assertions. Room-wide blast radius by design: one claim takes the whole
room off gateway DHCP/VN until the claimer disconnects.

**Checks:** both Clippy steps (`-D warnings`) pass on the merged engine;
`ble` suite 18/18 (incl. TX-power), C6 `radio_thread` + esp32sim-wasm suites
green; `ble-hci-bumble-plain-proof` exit 0 for c3/s3/c6/esp32;
`wasm-test.mjs hello c3-hello c6-hello` pass. Frontend serially (prod preview
+ patched gateway): `esp32sc-gateway`, `esp32sc-ble-hci` (3/3),
`esp32sc-guestap-gateway` pass (agent run: dev-lane preview, patched gw).

**Artifact:** `wasm/esp32sim-bridge.wasm` rebuilt, 4,842,767 bytes, SHA-256
`79e208303ded4a82631181b4b459ace93b54c04d2629867f186c5da50e2ec954`, 125 exports;
`wasm/openhw-bridge-exports.json` refreshed.

## 33. Two-link CONN TX power: single-link model, epoch-keyed drop (2026-12-09)

**Option B taken — two simultaneous links are impossible in the model by
construction, so no two-live-link guest proof exists to run.** Evidence:
`esp-soc/src/ble.rs` holds one `HANDLE` (1) and one `connected: bool` per side (a
second `LE_Create_Connection` gets status 0x0c, ACL off handle 1 is invalid, a
scripted second `connect` queues until the link ends); `peer.rs` holds one
`connected: bool`/`pending` and `Session::conn_handle` is a single `Option<u16>`;
the C3 full-mode `ble_lc.rs` holds one central `connection`
(`Option<Connection>`, "central is already connected"). Both VHCI TX-power hooks
(Xtensa `vhci.rs`, C6 `ble.rs`) pass that single live handle to `TxPower`.
Integrator limit: guest firmware opening a second simultaneous link gets no second
handle (queued/refused above), in virtual and in C3-full modes alike.

**Bug found and fixed while strengthening the unit evidence:** `TxPower::on_link`
dropped CONN slots only when the *observed handle* changed. Handles are always 1,
so a disconnect+reconnect with no TX-power call in between (the
`ble-tx-power-conn` fixture always probes while down, masking it) kept the previous
link's level. `Session::conn_link()` now reports `(handle, epoch)` — the epoch
counts links brought up and survives `Session::reset` — and both hooks pass it to
`on_link`, which drops on any `(handle, epoch)` change. Regression coverage: a
peer-level Session+TxPower test (link up → unset reads DEFAULT fallback → set P10
→ second connect queues, slot untouched → disconnect+reconnect unobserved → new
link reads fallback, set P12 → disconnect refuses → reset reseeds) plus the
`vhci.rs` sequence extended (unobserved reconnect, handle-2 set then handle-1
returns at fallback, no per-handle resurrection). No firmware rebuilt; no WASM
/WIFI surface changed.

## 33. Limits round: synth-ACK security, multi-link TX power, classic TX power (2026-12-08)

Three agents off `afc81fa2`, integrated as merges `fix/synth-sec` (`d2bc83a1`),
`txpower-multi` (`78436440`), `txpower-classic` (`375ac6b3`), plus a one-line
merge fix in `esp-soc/src/ble/vhci.rs` tests (`on_link(Some((1, 0)))` for the
`(handle, epoch)` signature).

**Synthesised fallback ACK security.** Hybrid, IDF-faithful: for a secured
version-2 request (level 5, key-id mode 1, key id != 0 — the only shape OT
generates, `mac_frame.cpp GenerateEnhAck`) with `tx_security_en` still
programmed at turnaround and fitting offset, the synthesised ACK is encrypted
via the AES-CCM* path (counter = last observed secured counter + 1, else 0);
otherwise it is withheld entirely (IDF's generator-failure behaviour, frame
already handed up). The required frame counter/key selection live in guest
SRAM (`esp_openthread_radio.c`), so the model tracks rather than reads them;
a guest counter jump it never sees makes the synthesised counter lag (OT peers
accept >= stored counter; a bad secured ACK would fail MIC, hence strict
gating). Unsecured v2 and v0/v1 paths byte-unchanged; guest enhack always
wins. 4 new KAT/withhold tests; two-instance OT proof re-run green on the
rebuilt WASM (guestSeconds [30.3, 18.3], guestGeneratedEnhAcks [1,0]).

**Multi-link TX power — Option B with evidence.** Simultaneous links are
architecturally impossible today: single `HANDLE=1` + `connected: bool` in the
virtual controller (second connect -> 0x0c), single `Option<Connection>` in
C3 full mode, single-handle `Session::conn_handle`. No multi-link invented.
Fixed instead: CONN slots dropped only on handle change, so an unobserved
disconnect+reconnect kept the previous link's level (handle is always 1) —
slots now key on `(handle, epoch)` (`Session::conn_link()`), with peer-level
regression. Single-link model limit documented in `esp-soc/src/ble.rs`.

**Classic TX power — fixture + bug fix.** New `examples/ble-tx-power-classic`
(Bluedroid BLE-only broadcaster, IDF v5.5.4): initial 5, levels 0..7, every
failure `ESP_ERR_INVALID_ARG` 258. Proven bug: CONN-without-link returned
`ESP_FAIL` instead of the classic wrapper's 258 — fixed via per-chip
`conn_refused_rc` in `TxPowerParams` (classic 0x102, others unchanged).
`ble_tx_power_classic_virtual` test added; images committed. Limits: virtual
mode only (no classic full-mode ground truth), connected classic CONN covered
at unit level only.

**Checks:** both Clippy steps (`-D warnings`) pass after the one-line merge
fix; `ble` suite 19/19 (incl. classic + conn variants); C6 radio_thread +
esp32sim-wasm suites green; `ble-hci-bumble-plain-proof` exit 0 c3/s3/c6/esp32;
`thread-two-instance-proof` OK on rebuilt WASM; `wasm-test hello/c3/c6` pass;
evidence-privacy passes.

**Artifact:** `wasm/esp32sim-bridge.wasm` rebuilt, 4,845,872 bytes, SHA-256
`31810782a8732b0ebcd2e0a14d61a21c28406f5846b9d359bb4a8b65fad73358`, 125 exports;
`wasm/openhw-bridge-exports.json` refreshed.

## 34. Multi-link virtual peer: two simultaneous ACL links (2026-12-09, branch `fix/multi-link`)

The §33 Option B single-link model is superseded in the virtual/forwarded
path (`esp-soc` `Session`): the built-in controller and the peer now hold up
to `MAX_LINKS` (2) ACL links, handles allocated lowest-free from 1 (reused
once freed, at a fresh epoch). `LE_Create_Connection` refuses with 0x0c
only when both handles are taken; a scripted second `connect` fires after
the guest re-advertises while connected. Each link keeps its own ACL
reassembly, withheld buffer credits, peer pending ATT request, discovery
state, peripheral value and raw-session guest-side state; HCI disconnect
and peer disconnect end only their handle. Scripted/raw ATT commands
address the lowest-handle peer-central link (documented on
`Peer::script_target`); guest-central links are served per handle.
`Session::conn_handles`/`conn_links` report every live `(handle, epoch)`;
`conn_handle`/`conn_link` remain as lowest-link compat wrappers.
`TxPower` CONN slots are now keyed by `(handle, epoch)` in a live-set
map (`on_links`): ending one link drops only its slot, the surviving
link keeps its level, and a reconnected handle starts at the DEFAULT
fallback. Both VHCI hooks (Xtensa `vhci.rs`, C6 `ble.rs`) sync the full
live set per TX-power call. Forwarded HCI is unchanged on the wire:
plain mode still owns no controller state, and compat mode's built-in
answer controller is the same multi-link `Controller`.

Guest proof: `wasm/openhw-probe/micropython-ble-two-link-proof.mjs`
(MicroPython C3 `advertise2.py`, re-advertising on connect) over a
rebuilt bridge: guest prints `MPY2-CONNECTED 1` and `2` with the host
peer reporting handles 0x0001/0x0002, a write lands on link 1, link 1
disconnects, a read on link 2 returns the written value, link 2
disconnects — all checks green (`wasm/openhw-mpy-c3-advertise2-evidence.json`).
Single-link evidence unchanged: CLI `ble` suite 19/19 (incl. tx-power
fixtures), `ble-hci-bumble-plain-proof` c3 exit 0 on the rebuilt bridge.

Remaining limit: C3 full mode (`esp32c3/src/ble_lc.rs`, real guest
controller library) still holds one central `connection`; two-link
guest-central is unmodelled there. Raw ATT host events (`AttEvent`)
carry no handle: with two links the raw session is the script-target
link only, and its `Disconnected` end does not name a handle.

## 33b. Limits close-out addendum (same day)

- **Synth-ACK security** (supersedes the section-31 wording): the synthesised
  fallback ACK now honours programmed TX security for secured version-2
  requests — encrypted with the tracked last-observed counter + 1 when
  level-5/mode-1 programming still stands at the turnaround, and withheld
  entirely (IDF's generator-failure behaviour) otherwise; the counter remains
  the one guest-SRAM parameter the model tracks rather than reads.
- **Multi-link BLE** (`fix/multi-link`): the virtual/forwarded peer model
  sustains 2 simultaneous ACL links (handles 1-2, per-link state, disconnect
  isolation, per-handle CONN TX-power); guest-proven with a MicroPython
  two-connection fixture. C3-full remains single-central-link.
- **Classic connected TX power** (`ble-txpower-classic-conn`): connected-link
  fixture on classic ESP32 in virtual/plain/compat (24 markers identical);
  forwarded Connection/Disconnection events now drive the live handle for
  TX-power hooks (bug fixed in `Session::observe_forwarded`).
- **Gateway AP scoping** (`fix/gateway-apyield` follow-up): DHCP yield is
  per-sender-client and VN withholding per AP-owned flow (owner client,
  learned owner MACs, .1-sourced frames); unclaimed rooms unchanged. Guest-AP
  e2e re-verified against the scoped gateway (1 attempt, 0 RSTs).
- **Merge fix:** classic-conn forwarded test adapted to the multi-link
  `&[u16]` TxPower API during integration.
- Artifact rebuilt: `wasm/esp32sim-bridge.wasm` 4,874,929 bytes, SHA-256
  `4860889a982f93b9b656d237411ba53bb4c54db62c18d933421b411734a4dde1`.

## 34. Eight-workstream batch: TWAI, IPv6, WPA3, USB FIFO, ETM, LP core (2026-12-09)

Six of eight parallel agents merged into `md` (Secure Boot and Matter/BLE
Mesh still running at this writing): TWAI/CAN (`d5d99c2b`, classic CAN on
classic/C3/S3/C6/P4; FD typed but unmounted — S31/C5 headers unavailable),
IPv6 (`1b4387f1`, NDP/RA/SLAAC in built-in net + 0x86DD relay pass-through),
WPA3/Enterprise (`6e9b5010`, SAE H2E+H&P firmware-proven, EAP-TLS proven via
in-script RADIUS, `esp32sim_wifi_radius_*` ABI), USB TinyUSB FIFO
(`de853bf1`, slave FIFO enumeration + CDC echo native and WASM page-host ABI),
ETM (`187a7acc`, C6/P4 mounted, exact-cycle dispatch), C6 LP core
(`32c3bf01`, second RV32 hart; IDF lp_core examples pass). Merge conflicts
resolved keeping both sides (worker ops, lib.rs Emu initializer, peripherals
rows, C6/P4 constructor lines).

**Artifact:** `wasm/esp32sim-bridge.wasm` rebuilt, 5,102,423 bytes, SHA-256
`1ea7e4e977db57c482a5cb23f4feeaa02ec9d78f3710657ae8e793a0286d218e`, 150 exports;
`wasm/openhw-bridge-exports.json` refreshed.

## 35. Secure Boot, Matter audit, JIT stats/fusion (2026-12-10)

Final three workstreams of the eight-agent batch, integrated as merges
`fix/secure-boot` (`ca543db4`), `fix/matter-demo` (`52b2c62c` merge),
`fix/jit-perf` (`13639feb` merge). That completes 8/8.

**Secure Boot (classic ESP32).** Premise correction from evidence: SBv1 is the
symmetric DPORT engine (AES-256 key in BLK2, IV+SHA-512 abstract at flash
offset 0), not RSA-PDE (that is SBv2). Implemented: eFuse coding schemes 3/4
+ REPEAT and WP/RP (physical OR-burns, busy-once CMD semantics the ECO3 ROM
anti-fault reload requires), flash encryption end-to-end (SPI_ENCRYPT
peripheral, dedicated-PP mux, transparent cache decryption gated on
FLASH_CRYPT_CNT parity; key generation works via the guest RNG, pre-provision
via `--efuse-regs` also proven), and the SecureBootEngine register block
recovered from the mask ROM so the unmodified ROM verifies. Proofs: guest
first-boot provisioning then encrypted+verified boot to `Hello world!`,
pre-provisioned variant, and tamper refusals (csum err / `Secure boot check
fail` loop / partition-not-bootable). SBv2 not implemented (documented);
S3/C3/C6 get WP/RP/burns only.

**Matter.** No Matter SDK exists on this machine (no esp-matter/connectedhomeip/
chip-tool; IDF 5.5.4 ships none), so full Matter commissioning is impossible
here — an SDK-availability limit. Proven instead: OT Commissioner/Joiner
commissioning over WASM 802.15.4 (`Join success`, datasets equal; channel 15
pinned against the synthetic CCA scene, 0.1 ms pump slices for the 1728 us ACK
window). Open blocker, precisely scoped: attach after commissioning stalls —
the secured+fragmented Child ID Response is fully ACKed at MAC layer but the
joiner never becomes child with no MLE warning (suspects: 6LoWPAN reassembly
of link-secured fragments, TX AES-CCM* vs OT software RX-decrypt interop, or
silent OT exits). The proof script exits 2 at the phase-4 cap by design.

**JIT stats + fusion.** New `esp32sim_jit_stats`/`esp32sim_jit_stat` exports
(13 fields: enabled, builds, flushes, compiled, resident blocks, translated
insns, JIT-retired, interpreted, fallbacks [= interpreted], cache hits, code
bytes, fused-loop fires, insn count) over `emu_core::Core::jit_stats()`.
Fused counter-loop path for the disassembled `memw; l32i; addi; memw; s32i`
shape (+ HW-loop and two-block branch forms): strict whitelist + closed-form
exit count, exact accounting, extensive bails (price_control, CPI>1, observers,
defer, bloom, window overflow, non-writable/unmapped counter, code-page
residence); fires are rare because the HW-loop prefix + memo resume absorb
most entries first. Per-block cost precompute deliberately NOT done:
extras are already precomputed at decode and `retire()` charges in O(1);
native probe shows pricing is ~25% of interpreter throughput and a cached
total cannot be exact on cuts/traps. Measurements (ABI harness, this machine):
base 995-1011M cyc/s (~4.55x realtime at 240MHz), fused 974-984M (layout
noise) — i.e. engine ceiling already exceeds 2x needs; the frontend's ~73M
cyc/s ceiling is worker pacing, not engine. Idle parity confirmed (480M
cycles vs 6.25M insns in delay windows). Frontend Playwright throttle run not
executed by the agent (needs full app+compile service); ABI harness used.

**Merge hygiene note:** the WPA3 merge had committed literal conflict markers
into both worker copies (drainCan vs drainRadiusEap); resolved keeping both
functions/calls, copies byte-identical (`d5e25808`).

**Checks:** both Clippy steps (`-D warnings`) pass on the merged tree;
BLE 20/20, hello_world goldens 13/13 byte-identical, WASM differential
111,126 cases PASS (agent run), evidence-privacy passes.

**Artifact:** `wasm/esp32sim-bridge.wasm` rebuilt, 5,150,633 bytes, SHA-256
`27ce1d05988cc7f8c05339bbfcbcc977c1ede094f1a3aeaecf329b8c59d0cd57`, 152 exports;
`wasm/openhw-bridge-exports.json` refreshed.

## 36. Final limits close-out: SBv2, CAN-FD models, C3 multi-link, OT attach, frontend+gateway surfacing (2026-12-10)

Six agents integrated: `fix/sbv2` (`39d0158a` merge), `fix/canfd-mounts`
(`dc5f314e`), `fix/c3-multilink` (`a1724aba`), `fix/ot-attach`
(`19448023`), frontend `fix/frontend-surfacing` (merged `f5beffce`), gateway
`fix/gateway-canradius` (`4e4893a` merge) + RTR wire fix (`a03bb40`).

**SBv2.** Audit correction: classic ECO3+/S3/C3 are RSA-PSS only (no ECDSA in
their ROMs); C6 adds ECDSA P-192/P-256. Real gaps were only `--efuse-regs`
loading on C3/C6 and C6 ECC P-192 key-length honouring (ROM P-192 verifies
hung forever). Proven native per mode (S3/C3/C6 RSA, C6 ECDSA P-256/P-192,
classic ECO3 RSA): provisioning boot, ROM-verified boot, and tamper refusals
(signature-block CRC/signature, app checksum) all with unmodified ROMs.

**CAN FD mounts.** Complete C5 `twaifd` register model in `esp-periph`
(12 tests) from IDF 5.5.4 headers; nothing mounted — S31 has no CAN evidence
in-repo and no IDF v6.1 checkout exists on this machine (no base invented),
C5 has no crate. FD frames remain refused (rc 2) on classic controllers.

**C3-full multi-link.** The 1-link cap was ours (IDF defaults: 6 activities,
3 NimBLE connections). `ble_lc` now holds 2 links: guest CSs bound at first
connection event (ROM dedupes CONNECT_IND by InitA — per-central InitAs),
concurrent activities stepped earliest-due, disconnect isolation, TX-power
CONN independence proven in full mode (NimBLE fixture + MicroPython
advertise2). Single-link goldens unchanged.

**OT attach after commissioning — root-caused and fixed.** The TX-security
nonce address must be SECURITY_ADDR1/0 big-endian (full reverse of the
LSB-first register packing); the model read it little-endian, so every
key-id-mode-1 frame failed OT's MIC check (`ProcessReceiveSecurity` ->
`kErrorSecurity`) while mode-0/unsecured traffic passed. Fix shares the
synthesised-ACK engine. `matter-ot-commission-proof` now passes phases 1-5
(join -> attach attempt 1 -> ping rx=3 -> UDP echo); thread-two-instance
regression clean. Wire RTR semantics aligned everywhere it mattered:
gateway CAN now treats RTR len as requested length with no payload bytes
(and strips payload on SocketCAN write), matching frontend/engine.

**Frontend + gateway surfacing.** Runner: CAN room pump (`can:1`), USB
page-host enumeration/CDC pump (`usb:1`), RADIUS EAP relay + PMK delivery
(`wifiRadius:1` + `wifiMode`), `threadSetPending`/`threadPending`,
`create.mac`/`create.console`, worker `console` op. Gateway: CAN room +
SocketCAN bridge (vcan unavailable here — translation unit-tested, live
smoke room-only), RADIUS proxy with RFC2548/flat MPPE unwrap and
`0x01||key` delivery (frontend parser aligned to gateway-canonical form).
Serial prod-preview e2e vs patched gateway: gateway, BLE HCI 3/3, guest-AP
(1 attempt, 0 RSTs) pass.

**Checks:** both Clippy steps (`-D warnings`) pass on merged md; BLE 20/20,
C6 radio_thread + wasm suites green, hello goldens unchanged, plain-HCI
(c3/s3/c6/esp32) + classic plain/compat + two-link proofs exit 0,
thread-two-instance + matter-ot-commission proofs OK on rebuilt WASM,
evidence-privacy passes.

**Artifact:** `wasm/esp32sim-bridge.wasm` rebuilt, 5,152,423 bytes, SHA-256
`97ccace351a4287e4990fb8dbe3a227af2717ec316dec5aa7008bb4dc2484e12`, 152 exports;
`wasm/openhw-bridge-exports.json` refreshed.

## 14. Host stats op, ESP32-CAM board wiring, one-wire/RMT spec (2026-12-10)

No Rust change and no WASM rebuild in this step: the pinned bridge artifact
above (md5 `a78668e2e02cb2bde6b9b7a4569453de`, SHA-256
`97ccace3…e12`, 152 exports) already contains everything below except the
one-wire/RMT capture named in the spec. Node `WebAssembly.Module.exports`
confirms `esp32sim_jit_stats`, `esp32sim_jit_stat`,
`esp32sim_bridge_gpio_schedule`, `esp32sim_new_bridge` and `esp32sim_load`
are present, and that no `*rmt*`/`*onewire*` export exists.

### JIT stats wiring (done, JS only)

`esp32sim_jit_stats(e, out, out_len)` (`wasm/src/s3.rs`, 13 fields in
`emu_core::JitStats::fields` order: jit_enabled, blocks_built, block_flushes,
blocks_compiled, resident_blocks, translated_instructions,
jit_retired_instructions, interpreted_instructions, fallbacks, cache_hits,
code_bytes, fused_loop_fires, insn_count) was exported but unreachable from
either host. `wasm/worker.js` now has a `stats` op: it allocates 13 u64s,
calls the export, and replies `{jitStats:{field:count}, id}` (null plus a log
line when there is no emulator/export, never a fabricated zero row). The same
file had a pre-existing parse error at this revision — the `can` op block was
missing its closing brace before `usb`, so the worker would not parse at all;
fixed with the single missing `}` (verified by `node --check`). The frontend
runner (`esp32sc-runner.ts`, direct-ABI, does not use `worker.js`) reads the
same export once after boot and logs it; see the frontend commit.

### Camera: real model exists, runner board arg was the blocker (done, JS only)

The Rust side is complete, not a stub: `esp32::board::make_board("ai-thinker-cam")`
attaches an OV2640 SCCB register model (`esp-soc/src/camera.rs`, replaying the
public esp32-camera v2.1.4 transactions) plus I2S0/DMA DVP delivery; the public
driver captures QQVGA RGB565 with `esp_camera_init=ESP_OK` in
`esp32/tests/support/camera_fixture.rs` (EX232), and host JPEG delivery is
EX256. `BridgeBoard` forwards `set_camera_picture`/`set_camera_jpeg`/
`camera_frame_with_clock` to the inner board, and a host still enters via
`esp32sim_load(kind=7)` (BMP/PPM or baseline JPEG, `esp-soc/src/load.rs`) or
`esp32sim_in_bin` type-3 RGBA. The frontend runner instead created the cam
board with board arg `'esp32'` (bare dev board, no sensor attached), so SCCB
probe found nothing and the guest returned `ESP_ERR_NOT_SUPPORTED` (0x106).
Fix in `esp32sc-runner.ts`: the `esp32cam` chip preset now uses board arg
`'ai-thinker-cam'` and, before boot, loads a deterministic 160×120 PPM host
still with `esp32sim_load(kind=7)` (logged rc). Absent a picture the engine
delivers black frames; limits remain: fixed approximate 10 FPS, raw
RGB565/YUV422 or host-supplied baseline JPEG only (no encoder/decoder/scaler,
no per-PCLK timing). The retired esp32-emu cell's byte-pattern assertion
(`buf[i] == i & 0xff`) described that engine's fabricated pattern, not this
model's RGB565 conversion of the host still, so it is not reused here.

### One-wire / RMT: spec only (no export to wire)

Verified absent: no RMT/one-wire transaction export in `emu-core`, `esp-soc`
or the WASM (152 exports scanned). What exists today:

- `BoardModel::rmt_frame(pin, bits)` (`esp-soc/src/board.rs:39`) is the only
  RMT observation point. The `Ws2812` device model consumes it
  (`esp-soc/src/devices/ws2812.rs`), but `BridgeBoard::rmt_frame`
  (`wasm/src/host_bridge.rs`) forwards to the inner board **without capture**,
  so a generic host runner on a bare board cannot observe guest RMT TX
  (NeoPixel) frames at all.
- `esp32sim_bridge_gpio_schedule` (10-byte `u64le cycle, u8 pin, u8 level`
  records, strictly-future cycles only) can place bit-banged replies on the
  exact virtual-cycle timeline, and `esp32sim_bridge_gpio_take` captures guest
  start edges with cycle stamps. Proven for the timeline itself
  (`wasm/openhw-probe/onewire-schedule-proof.mjs`, s3/c3/c6 green), but a
  stock-timing DHT22 decode is **not** proven: `onewire-dht22-proof.mjs` on S3
  read garbage with checksum KO (`openhw-s3-onewire-dht22-evidence.json`,
  allGreen:false) because the guest GPIO polling loop costs more than the
  26/70 µs pulse widths. Wiring this into a frontend DHT22/DS18B20 cell today
  would claim a decode the engine evidence contradicts.

Smallest honest implementation, when scheduled (Rust, needs a bridge rebuild
per §7 recipe, then the usual three-mirror md5 sync and spec pin update):

1. `wasm/src/host_bridge.rs`: capture `rmt_frame` in `BridgeState` (bounded
   queue of pin + packed bits, drop-oldest like the GPIO edge ring) and add
   `esp32sim_bridge_rmt_take(e, ptr, cap) -> records` (suggest
   `u64-ish seq u16, u8 pin, u8 flags, u16 bit_count, bits packed LSB-first`),
   plus a unit test at the `BridgeBoard` level mirroring the existing
   `Ws2812` capture test in `esp-soc/src/devices/ws2812.rs`.
2. Runner side (`esp32sc-runner.ts`): drain `rmt_take` per tick and publish
   decoded bits to the wired NeoPixel/WS2812 host model (the same class of
   publish the I2C/SPI txn taps already do); only then may a NeoPixel cell
   drop its skip.
3. DHT22/DS18B20 need a different piece — a board-level 1-wire device model
   (guest edges in via `gpio_output_at`/`uses_gpio_waveform`, replies timed by
   the bus clock, as `Ws2812` receives RMT), because host-side scheduling
   cannot beat the guest polling granularity. Do not fake it with widened
   pulses in a product cell.

### WiFi gateway limit text (verified stale for classic, corrected in registry)

`esp32sc-runner.ts` already implements the opt-in unified-gateway frame relay
(`startGateway`, board attrs `gateway:1`/`gatewayUrl`, off by default with no
socket and no ABI call) and the frontend cell
`tests/e2e/esp32sc-gateway.spec.js` proves AP join + DHCP + HTTP through it
on the classic board. The registry's `no-wifi-gateway` detail ("not bridged
by this runner") is therefore wrong for the classic/esp32cam families; the
registry text now says so. S3/C3/C6 share the same runner code path but have
no frontend gateway cell yet, so their limit detail says exactly that instead
of claiming the transport is unwired.
