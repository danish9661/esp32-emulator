# ESP32-S31 FIXEDBIN stimulus fixtures #7 — USJ register-TX + USB-OTG TinyUSB CDC + corrected camcap (built + native-booted)

Branch `agent/s31-fixtures7`, worktree `wt-esp32-s31fix7` created from
`md` tip `3a56b449` (docs(FEATURES): MCPWM S31 ✅). All three fixtures
**BUILT** with ESP-IDF v6.1 and **native-booted**: USJ register-TX
**PASS** (spec tokens + TX bytes merged on serial slot 0), TinyUSB
CDC device **PASS-init** (driver install + CDC init err=0x0, no fault
loop; enumeration is the FE usbAttach cell's proof), corrected
camcap **PASS at the pinpoint** (`CAM_START err=0x0`; next fault is
the guest's `esp_cam_ctlr_receive` call, filed precisely below). No
engine files changed. FE copies placed uncommitted (below); main
lane commits them. No push, no FEATURES flips.

## Environment and gates (observed values)

- Disk: 9.6 GiB free at worktree creation, ≥8.9 GiB across the
  build-script per-fixture gates (script aborts <6 GiB), 8952 MiB at
  last build.
- RAM (lane rule ≥4096 MiB ×2 readings, load1 ≤12, floor 2048 MiB):
  first readings 5257/5178 MiB at load1 13.0/14.0 — light phases
  proceeded, heavy phases waited inside the script/CLI gates;
  launches at 8202 MiB load1 ≤11.2 (USJ build, after script wait),
  7213/6476 MiB load1 ≤8.5 (USBCDC), 7410292 kB load1 8.3 (camcap2),
  CLI gate readings 7482/6408 MiB load1 ≤8.1. MemAvailable stayed
  >5.2 GiB throughout; PSI was not observed >2.
- IDF: shallow fetch of pin
  `fff9895c82d744c7237be8847347bdd1b07c6643` (v6.1, same as
  fixtures#3/#4/#5; lane pin pair f055aa28/fff9895c) + submodules
  into `.tmp-vitest/idf-src` only, HEAD verified, deleted at lane
  end. No surviving v6.1 tree existed (`~/.espressif/frameworks`
  absent; only `~/esp-idf-v5.5.4`). Toolchain in `~/.espressif`
  verified first, reused: riscv32-esp-elf esp-15.2.0_20251204,
  python env `idf6.1_py3.14_env`; manual env per the fixtures#5
  resume lane (`export.sh` bypassed). ROM
  `~/.espressif/tools/esp-rom-elfs/20260528/esp32s31_rev0_rom.elf`
  sha256 `a52ad7513deb656a910a5740125f1cce2c7941f11ce57213b7b43aea93d5ab87`
  (identical to fixtures#5's 20241011 copy).
- CLI provenance: built worktree-local (`CARGO_TARGET_DIR=
  .tmp-vitest/cargo-target`, JOBS=2, 1m53s, rc=0) per the
  fixtures#5 shared-target warning. Boots:
  `esp32sim-s31 --flash-image <merged> --boot rom --rom
  .tmp-vitest/esp32s31_rev0_rom.elf --board <none|coreboard1>
  --console <uart0|both> --no-dump --max-seconds 15/20`. Full stdout
  committed beside this README as `s31-<fix>-boot.stdout.txt`
  (USJ also `-both`).
- Builds: 3 successful merges, every one with `flasher_args.json`
  offsets verified (0x2000 bootloader / 0x8000 partition-table /
  0x10000 app) before merging. Every build's bootloader
  `961c63ad…` (full `961c63ad6eacd77cf4887a90ecaf30f54cef245848a65b4daa092a39fa9c5f66`)
  and partition table `7f00b6c0…` (full
  `7f00b6c042a89b15b0cac534f82ed988caf29278ff5700b0c511eb1b5bb7c820`)
  — same pins as fixtures#3/#4/#5.

## Engine contracts the guests are written against

- **USJ** (`esp32s31/src/periph.rs:376` `UsbS31{UsbSerialJtag}`,
  block 0x20391, bus `0x20391000`): PCR gate word `USB_CLOCK =
  0x20587144` (`periph.rs:30`, HP_SYS_CLKRST USB_DEVICE_CTRL0
  BASE+0x144; APB_CLK_EN bit0, RST_EN bit1 per hp_sys_clkrst_reg.h
  at the pin — engine `clock_write` masks bit0, default clock=1).
  Shared register map (`esp_periph usb_serial_jtag.rs`): EP1 +0x0,
  EP1_CONF +0x4 (WR_DONE bit0 flush → TX_DONE raw bit3,
  SERIAL_IN_EP_DATA_FREE bit1), INT_RAW +0x8, INT_ENA +0x10,
  INT_CLR +0x14, CONF0 +0x18. `console_take` (soc.rs:1286) merges
  `UsbS31::host_receive()` into serial slot 0.
- **USB-OTG DWC2** (`esp32s31/src/bus.rs:228,345`): HS core at
  `USB_OTG = 0x20300000` (DR_REG_USB_OTGHS_BASE), IRQ source 99,
  `Dwc2::esp32p4_hs` config. Guest side is stock TinyUSB
  (`tinyusb_driver_install` + `tinyusb_cdcacm_init`); S31 has only
  the USB 2.0 PHY on dedicated pins 44/45 (upstream usb README pin
  table), so no GPIO PHY remap applies.
- **Camcap** (per `docs/evidence/s31-camcap-0x106/README.md`):
  esp_cache_msync accepts only `[0x40000000,0x44000000)` (flash) /
  `[0x50000000,0x54000000)` (PSRAM) vaddr windows;
  `esp_cam_ctlr_dvp_init` (dvp/src/esp_cam_ctlr_dvp_cam.c:322) is
  the only caller of `cam_ll_enable_bus_clock`. Engine-side, the
  same lane proved the dvp_init clock sequence + AXI-GDMA scatter
  in `lcd_i80.rs` (`camcap_fixture_shape_...` test).

## Guests (committed)

- `tools/s31-usj/` (`s31_usj`): register-TX guest mirroring the
  FE usbserial cell's S3/C6 Arduino sketch token-for-token
  (`tests/e2e/esp32sim-usbserial.spec.js:33-59` — `S31_USJ_READY`
  tag, `USJ_CONF0:%08x`, `USJ_FREE`, 12 bytes `USJ-HELLO-42` into
  EP1, EP1_CONF=1 WR_DONE, 80 ms, `USJ_TXDONE:%u` from INT_RAW
  bit3, `USJ_RAW:%08x`, `USJ_DONE`), preceded by the S31 PCR
  enable it needs (read/modify/write 0x20587144: APB_CLK_EN=1,
  RST_EN=0; printed as `USJ_PCR_INIT`/`USJ_PCR`). Register offsets
  verified at the pin against
  `soc/esp32s31/register/soc/usb_serial_jtag_reg.h` +
  `reg_base.h:38` (DR_REG_USB_SERIAL_JTAG_BASE 0x20391000).
- `tools/s31-usbcdc/` (`s31_usbcdc`): TinyUSB CDC-ACM device
  adapted from the IDF v6.1 example at
  `examples/peripherals/usb/device/tusb_serial_device` (the v6.1
  home of the former `examples/usb/device/tinyusb` virtual-comport
  example named in the lane brief; its README lists ESP32-S31 as
  supported and its pytest parametrizes esp32s31). Upstream flow
  preserved (queue, `tinyusb_driver_install(TINYUSB_DEFAULT_CONFIG())`,
  `tinyusb_cdcacm_init` on ACM_0, line-state callback, echo loop,
  TAG `"example"` logs); adaptations: project name, captured
  `esp_err_t` printed as `USBCDC_*` tokens instead of
  `ESP_ERROR_CHECK` aborts, `MINIMAL_BUILD ON` as upstream.
  sdkconfig.defaults = reproducible-build block +
  `CONFIG_TINYUSB_CDC_ENABLED=y` (the upstream example's only
  default). **No PHY-select hurdle appeared**: the build went
  through first try with documentation-only defaults (the managed
  component `espressif/esp_tinyusb ^2.0.1~1` was fetched by the
  component manager into the scratch build dir and deleted with
  it). One non-fatal engine note, verbatim in the boot stderr:
  `1 peripheral registers whose model refused an access (dropped;
  last value written): 0x20359030x3(last write 0x0)` (CNNT_SYS_REG
  +0x30, reg_base.h:21); guest continued to INIT_DONE with no
  fault loop.
- `tools/s31-camcap2/` (`s31_camcap2`): the s31-camcap guest with
  exactly the camcap-0x106 evidence recipe's two corrections:
  (1) `esp_cam_ctlr_dvp_init(0, CAM_CLK_SRC_DEFAULT, &pin_cfg)`
  before `esp_cam_new_dvp_ctlr` (pin_dont_init stays 1 — the
  documented combination; declaration in the exported
  `dvp/include/esp_private/esp_cam_dvp.h:26`, NC pins skipped by
  the driver's config macro); (2) frame buffer via
  `esp_cam_ctlr_alloc_buffer(handle, 320*240*2,
  MALLOC_CAP_SPIRAM|MALLOC_CAP_DMA)` (the driver wrapper the
  upstream dvp test app uses) with `CONFIG_SPIRAM=y` +
  `CONFIG_SPIRAM_MODE_OCT=y` (same as tools/s31-psram). The guest
  still does no SCCB/sensor init (there is none in either camcap
  guest), so reaching START needs no sensor; frame completion
  needs a DVP source (see Next fault).
- `tools/build-s31-fixtures7.sh`: fixtures#5 script conventions
  (pin check, flasher_args verification before merge, `ONLY=`,
  per-fixture build-dir deletion, disk ≥6 GiB gate before each
  fixture, RAM ≥4096 MiB ×2 with load1 ≤12 bounded wait).

## Results (2026-12-15)

| Fixture | app sha256 | merged sha256 | bytes (app/merged) |
|---|---|---|---|
| s31-usj | `fa42c4f0…5eee8` | `151c0b81…54e75` | 187056 / 252592 |
| s31-usbcdc | `dc656961…2cbb` | `a3e80a15…ffd66` | 219440 / 284976 |
| s31-camcap2 | `6ace8c16…cd4e` | `bdf66dce…686b` | 235488 / 301024 |

(Full shas in the sha256sum output at lane end; merged shas are
the FE-copy shas in the FE table below.)

| Fixture | Verdict |
|---|---|
| USJ | **BUILT + BOOTED PASS** (all spec tokens; TX bytes on slot 0). |
| USBCDC | **BUILT + BOOTED PASS-init** (install/ACM/callback err=0x0; no enumeration in CLI boot — FE cell proof). |
| Camcap2 | **BUILT + BOOTED PASS at START** (`CAM_START err=0x0`); next fault = guest `receive` unsupported (filed below). |

Verbatim boot serials (guest lines):

USJ, `--console uart0` (0 exceptions, 0 refused registers):

```text
S31_USJ_READY
USJ_PCR_INIT:00000001
USJ_PCR:00000001
USJ_CONF0:00000001
USJ_FREE:1
USJ_TXDONE:1
USJ_RAW:00000008
USJ_DONE
USJ7_DONE
```

USJ, `--console both`: the CLI runs the guest twice (two POWERON
resets in the merged stream), and the slot-0 USB bytes interleave
with the second pass's UART0 head — verbatim excerpt
`USJ-HELLO-42S31_USJ_READY`. This proves the console merge:
`USJ-HELLO-42` (the exact EP1 payload) surfaces on serial slot 0
via `console_take`. Assert the uart0 boot's tokens in cells; treat
`--console both` interleave as transport evidence only.

USBCDC, `--board none --console uart0` (0 exceptions; reaches the
echo loop and idles there):

```text
USBCDC_BOOT
I (63) example: USB initialization
W (63) tusb_desc: No Device descriptor provided, using default.
W (63) tusb_desc: No Full-speed configuration descriptor provided, using default.
W (63) tusb_desc: No High-speed configuration descriptor provided, using default.
W (63) tusb_desc: No Qualifier descriptor provided, using default.
W (63) tusb_desc: No String descriptors provided, using default.
I (63) tusb_desc: … bMaxPacketSize0 │ 64 … idVendor │ 0x303a … idProduct │ 0x4001 …
I (63) TinyUSB: TinyUSB Driver installed on port 0
USBCDC_INSTALL err=0x0
USBCDC_ACM_INIT err=0x0
USBCDC_CB_REG err=0x0
I (63) example: USB initialization DONE
USBCDC_INIT_DONE
USBCDC_DONE_INIT_ONLY_NO_HOST
```

The CLI boot attaches no virtual host/gadget, so there is no
enumeration, bus reset, or CDC data in this proof — by lane
design. (The CLI does have a scripted `--usb-host FILE` host
runner for S31, cli/src/lib.rs:72,1189; driving a gadget-peer
script through it was not attempted — enumeration proof belongs
to the FE cell with usbAttach/gadget, which exercises the same
DWC2+link path the wasm bridge probes with rc=0.)

Camcap2, `--board coreboard1 --console uart0` (0 exceptions):

```text
I (140) esp_psram: Found 16MB PSRAM device
I (363) esp_psram: Adding pool of 16384K of PSRAM memory to heap allocator
CAM_CTRL_INIT=0x00000000 CAM_CTRL1_INIT=0x00000000
CAM_DVP_INIT err=0x0
CAM_CTRL_AFTER_DVP_INIT=0x00000000 CAM_CTRL1_AFTER_DVP_INIT=0x00000000
CAM_NEW err=0x0 handle=0x50000a1c
CAM_CTRL_AFTER_NEW=0x00000100 CAM_CTRL1_AFTER=0x00000000
CAM_BUF_PSRAM ptr=0x50000d80 ext_ram=1 ok=1
CAM_BUF ok
CAM_CBS err=0x0
CAM_ENABLE err=0x0
CAM_START err=0x0 new_trans=1
CAM_CTRL_AFTER_START=0x00000100 CAM_CTRL1_AFTER_START=0x20000000
E (364) CAM_CTLR: esp_cam_ctlr_receive(54): controller driver function not supported
CAM_RECV err=0x106 recv_size=0 new_trans=1
CAM_STOP err=0x0
CAMCAP_DONE
CAMCAP2_DONE
```

Boot stderr (verbatim): `1 unmodelled peripheral registers used
as storage: 0x20587158=0x3d` and `3 peripheral registers whose
model refused an access (dropped; last value written):
0x20396004x1(last write 0x0) 0x20396008x1(last write 0x0)
0x20587078x1(last write 0x3)` (CAM_CTRL/CAM_CTRL1 zero-writes and
AXI_PDMA_CTRL0 @ HP_SYS_CLKRST+0x78; start still latched
CAM_CTRL=0x100 / CAM_CTRL1=0x20000000).

### Camcap next fault (precise filing)

`CAM_RECV err=0x106` is **guest-driver API shape, identical on
silicon**, not an engine fault and not the old START refusal:
`esp_cam_ctlr_receive` (esp_cam_ctlr.c:54) returns
`ESP_ERR_NOT_SUPPORTED` when `handle->receive` is NULL, and the
DVP driver never installs `base.receive`
(esp_cam_ctlr_dvp_cam.c:932-941 installs del/enable/start/stop/
disable/callbacks/get_internal_buffer/get_buffer_len/
alloc_buffer/format_conversion only). The DVP completion path is
`on_trans_finished` after `start`, which needs an actual DVP
signal source; the engine CLI has none for S31 (`--cam-image`
refused on S31, fixtures#3 evidence) and this guest performs no
SCCB sensor init, so no frame/EOF can occur natively regardless.
FE capture-cell follow-ups, in order: (a) assert
`CAM_START err=0x0` + `CAM_BUF_PSRAM … ext_ram=1` (do not assert
CAM_RECV); (b) a guest variant that waits on `on_trans_finished`
instead of calling `receive`; (c) a DVP source model (board cam
component / SCCB-modeled sensor) to deliver a frame through the
AXI-GDMA CAM0 IN channel — the engine scatter itself is already
test-proved (`lcd_i80.rs`
`camcap_fixture_shape_refused_then_dvp_init_sequence_delivers_gdma_frame`).

Board requirement (negative control, same merged bin,
`--board none`): with CONFIG_SPIRAM=y but no PSRAM die preset the
bootloader/app PSRAM probe faults before app_main —
`W oct_psram: PSRAM ID read error: 0x0000001c…` /
`I esp_psram: Found 16MB PSRAM device` / `Guru Meditation Error:
Core 0 panic'ed (Store access fault)` repeating. The FE camcap2
cell must run on a PSRAM board preset (coreboard1 shape), like
the s31-psram cell.

## FE copies (uncommitted; main lane commits)

| FE path (`OpenHW-studio-frontend/public/firmware/`) | sha256 | == engine merged |
|---|---|---|
| `esp32s31-usj-fixture.bin` | `151c0b81…54e75` | `s31-usj-merged.bin` ✓ |
| `esp32s31-usbcdc-fixture.bin` | `a3e80a15…ffd66` | `s31-usbcdc-merged.bin` ✓ |
| `esp32s31-camcap2-fixture.bin` | `bdf66dce…686b` | `s31-camcap2-merged.bin` ✓ |

Plus draft `esp32s31-fixtures7-NOTICE.txt` beside them (same
format as fixtures#5's NOTICE).

## FE-cell recipes (for sweep lanes post-build)

Common shape: machine ESP32-S31, ROM `esp32s31_rev0_rom.elf`,
console UART0, merged asset at offset 0
(`esp32s31-<fix>-fixture.bin`), flash 2 MiB unless noted.

- **USJ** (un-skip/extend `esp32sim-usbserial.spec.js`'s S31 cell
  with this FIXEDBIN instead of a sketch): assert
  `S31_USJ_READY`, `USJ_CONF0:00000001`, `USJ_FREE:1`,
  `USJ_TXDONE:1`, `USJ_RAW:00000008`, `USJ_DONE`, `USJ7_DONE`,
  and — with the wasm USB host attached — that the slot-0 serial
  stream carries `USJ-HELLO-42` (the EP1 payload; native proof
  above). Note the guest prints its tokens on UART0; the payload
  bytes go to the USB host side only.
- **USBCDC** (candidate `esp32sim-usbcdc-s31`): attach the wasm
  USB host (`esp32sim_usb_attach`, probe-proved rc=0 for S31) so
  the DWC2 device enumerates as VID 0x303a / PID 0x4001 CDC; then
  host-open the CDC port, send a string, and assert the guest
  echo (`USBCDC_RX itf=0 len=N`, `USBCDC_ECHO_FLUSH err=0x0`,
  bytes echoed back) plus init tokens `USBCDC_INSTALL/ACM_INIT/
  CB_REG err=0x0`, `USBCDC_INIT_DONE`. Board `none`; no circuit
  needed (USB attach is the stimulus).
- **Camcap2** (candidate `esp32sim-camcap2-s31`): board must be a
  PSRAM preset (coreboard1 shape, 16 MiB flash — see negative
  control above). Assert `CAM_DVP_INIT err=0x0`, `CAM_NEW err=0x0`,
  `CAM_BUF_PSRAM … ext_ram=1 ok=1`, `CAM_ENABLE err=0x0`,
  `CAM_START err=0x0 new_trans=1`, `CAMCAP2_DONE`. Do **not**
  assert `CAM_RECV` (unsupported on the DVP driver by design);
  a frame-arrival assertion waits on the DVP-source/SCCB model
  follow-up filed above.

## Resume checklist (executed this lane; kept for rebuilds)

```sh
git worktree add <wt> agent/s31-fixtures7   # or reuse this worktree
# 1. IDF v6.1 fetch (scratch only; toolchain already cached):
git init .tmp-vitest/idf-src
git -C .tmp-vitest/idf-src remote add origin https://github.com/espressif/esp-idf.git
git -C .tmp-vitest/idf-src fetch --depth 1 origin fff9895c82d744c7237be8847347bdd1b07c6643
git -C .tmp-vitest/idf-src checkout FETCH_HEAD
git -C .tmp-vitest/idf-src submodule update --init --depth 1 --jobs 4
# 2. Manual env + build (gates in-script):
export IDF_PATH=$PWD/.tmp-vitest/idf-src
export IDF_PYTHON_ENV_PATH=$HOME/.espressif/python_env/idf6.1_py3.14_env
export ESP_IDF_VERSION=6.1
export ESP_ROM_ELF_DIR=$HOME/.espressif/tools/esp-rom-elfs/20260528
export PATH=$IDF_PYTHON_ENV_PATH/bin:$HOME/.espressif/tools/riscv32-esp-elf/esp-15.2.0_20251204/riscv32-esp-elf/bin:$IDF_PATH/tools:$PATH
ONLY=s31-usj      sh tools/build-s31-fixtures7.sh
ONLY=s31-usbcdc   sh tools/build-s31-fixtures7.sh
ONLY=s31-camcap2  sh tools/build-s31-fixtures7.sh
# 3. CLI (worktree-local target) + boots:
TMPDIR=$PWD/.tmp-vitest CARGO_TARGET_DIR=$PWD/.tmp-vitest/cargo-target \
  CARGO_BUILD_JOBS=2 cargo build --release -p esp32sim --bin esp32sim-s31
cp $HOME/.espressif/tools/esp-rom-elfs/20260528/esp32s31_rev0_rom.elf .tmp-vitest/
./.tmp-vitest/cargo-target/release/esp32sim-s31 \
  --flash-image esp32s31/firmware/s31-usj-merged.bin --boot rom \
  --rom .tmp-vitest/esp32s31_rev0_rom.elf --board none --console uart0 --no-dump --max-seconds 15
# (usbcdc identical, --max-seconds 20; camcap2 with --board coreboard1, 20s)
# 4. Baseline check:
TMPDIR=$PWD/.tmp-vitest CARGO_TARGET_DIR=$PWD/.tmp-vitest/cargo-target \
  CARGO_BUILD_JOBS=2 cargo test -p esp32s31 --lib
```

## Verification (this lane)

- `sh -n tools/build-s31-fixtures7.sh` clean; 3 merges each
  verified `flasher_args.json` offsets 0x2000/0x8000/0x10000
  before merging.
- Boots: USJ (uart0 + both consoles), USBCDC (uart0), camcap2
  (coreboard1; plus the `--board none` negative control) — guest
  tokens verbatim above; full stdout beside this README
  (negative-control stdout not committed: repeating panic loop).
  Exception scan (`Guru Meditation|LoadProhibited|…`) = 0 lines on
  all four committed boot stdouts.
- `cargo test -p esp32s31 --lib` (worktree-local target, JOBS=2):
  **336 passed, 0 failed** (no engine files changed; count grew
  334→336 via the md tip since fixtures#5).
- Scratch confined to `<worktree>/.tmp-vitest/` and deleted whole
  at lane end (IDF fetch tree, project dirs, logs after copying
  boots, ROM copy, cargo target). Tree clean after commit
  (firmware bins force-added past the `*.bin` ignore, as with
  fixtures#2–#5).
