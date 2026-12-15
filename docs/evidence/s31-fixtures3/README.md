# ESP32-S31 FIXEDBIN stimulus fixtures #3 — BLOCKED-disk (audit prep only)

Branch `agent/s31-fixtures3`, base `39e6ba4d` (md tip at lane start). **No
fixture was built or boot-proved in this lane**: the hard ≥8G-free disk gate
failed at lane start and worsened, so per instructions this lane did audit
prep only — sources, build script, and this evidence. There are no binaries
in `esp32s31/firmware/` from this lane and no boot serials; every verdict
below is `NOT RUN`, not a pass/fail claim. No engine files were changed.

## Environment and gates (observed values)

- Disk (`df -h /home`): **4.8G free at lane start** (167G volume, 159G used,
  98%), 4.5G after worktree creation, **3.7G at last check** (other lanes
  share the volume and were consuming it). Gate ≥8G: **FAILED throughout** —
  no IDF fetch, no fixture builds, no cargo verification were started.
- RAM (`free -m` available): 5977 MiB at first check, 5621 MiB, 5306 MiB at
  last check — above the 5120 MiB gate, but irrelevant while disk-blocked.
- IDF tree: **absent**. `wt-esp32-s31fix2/.tmp-vitest/esp-idf` does not exist
  (lane #2 removed its scratch after capture, per
  `docs/evidence/s31-fixtures2/README.md`), and a bounded find across
  `~/Documents/simulator` found no other IDF tree / `esp_cam_ctlr_dvp.h`.
  The camera-driver audit therefore rests on lane #2's recorded evidence at
  the same pin (below), not a fresh tree grep.
- Worktree: `/home/danish1075/Documents/simulator/wt-esp32-s31fix3` on
  `agent/s31-fixtures3` from `md` (`39e6ba4d`). Scratch confined to its
  `.tmp-vitest/` (one fake flasher-args JSON used to test the verification
  snippet; deleted).

## Ladder verdicts

| Rung | Fixture | Verdict |
|---|---|---|
| 1 | Secread (`s31-secread`) | NOT RUN (disk). Source + audit ready. |
| 2 | ESP-NOW (`s31-espnow`) | NOT RUN (disk). Native = TX-side only; RX needs the wasm bridge (audit below). |
| 3 | USB-host (`s31-usbhost`) | NOT RUN (disk). Guest shape proven on P4; S31 gadget-peer attach is wasm/engine-test only, no CLI flag (audit below). |
| 4 | Camera capture (`s31-camcap`) | NOT RUN (disk). Driver presence: EXISTS at the pin per lane #2; capture attempt source ready, signature verify-first. |
| 5 | Sleep (`s31-sleep`) | NOT RUN (disk). Engine model is unit-tested timer-only; deep-wake RTC retention is an open check. |

Prepared (this commit): `tools/s31-{secread,espnow,usbhost,camcap,sleep}/`
(each `main/main.c` + `CMakeLists.txt` ×2 + `sdkconfig.defaults` mirroring
`tools/s31-hello/`), `tools/build-s31-fixtures3.sh` (fixtures#2 conventions:
≥8G disk gate, ≥5120 MiB RAM gate bounded 20 min, `ninja -j2`, merged bins,
plus a `flasher_args.json` offset verification before merge; `sh -n` clean
and the Python check exercised on a synthetic flasher-args file).

## Rung audits (what the resume lane can rely on)

### 1. Secread

Bare-register decode is the authoritative path, mirroring
`esp32s31/src/efuse.rs:51-62` (IDF v6.1 `efuse_reg.h` citations there):
EFUSE base `0x20715000` (`efuse.rs:5`), RD_REPEAT_DATA1 `+0x34` bits[23:21]
SPI_BOOT_CRYPT_CNT (odd parity = flash enc enabled, `:59-62`), DATA3 `+0x3c`
bit2 SECURE_BOOT_EN (`:51-55`), DATA5 `+0x44` bit11 SHA384 (`:56-58`), DATA2
`+0x38` KEY_PURPOSE_0 (`:63-69`), DATE `+0x190`. Engine defaults are
all-zero (`secure_boot_readback_defaults_zero_and_follows_seeded_image`,
`efuse.rs:212`), expected serial on the stock CLI image:
`FLASHENC_ENABLED=0 FLASHENC_CNT=0 KEY_PURPOSE0=0`, `SECBOOT_ENABLED=0
SECBOOT_SHA384=0`, `SECREAD_DONE`. Seeded-image readback (the FE secread
cell shape) needs an eFuse image input on S31: the CLI refuses
`--efuse-regs` on S31 (`cli/src/lib.rs:1044` setup_s31 flag list), so the
seeded variant is wasm-bridge/FE-only today — pinpoint for the main lane if
native seeded proof is wanted. IDF API prints
(`esp_flash_encrypt_enabled`, `esp_secure_boot_v2_enabled`) are
`__has_include`-guarded; verify both names by tree grep at resume.

### 2. ESP-NOW

Engine seam exists and is S31-wired: `SocBus::take_espnow_frames` /
`receive_espnow_frame` delegate to the S31 link queues
(`esp32s31/src/soc.rs:1016-1018`), seam test at `soc.rs:1778`, link test at
`esp32s31/src/wifi.rs:250`. Wasm exports `esp32sim_espnow_receive` /
`esp32sim_espnow_take` (`wasm/src/espnow.rs:8,22`) — that is the RX
injection path (FE recipe below). The native CLI has **no** ESP-NOW option
(grep of `cli/src/`: no `espnow`; `--script` actions are
button/touch/serial/stop class). So the native proof ceiling is the TX
side: `ESPNOW_INIT err=0x0`, `ESPNOW_SEND err=0x0`, `ESPNOW_SEND_CB
status=0`, `ESPNOW_TX cb_seen=1`, `ESPNOW_DONE` (guest libespnow completion
against the modelled MAC is itself part of what the boot proves — if the
send callback never fires, that is a finding, pinpoint in
`esp-soc/src/wifi.rs` espnow TX path `:1400/:1725`).

### 3. USB-host

Guest shape is the proven P4/C2/S3 one: install, register async client,
pump `usb_host_lib_handle_events(20, NULL)` +
`usb_host_client_handle_events(client, 0)`
(`docs/evidence/p4-usbhost-guest-2026-12-14/usbhost_p4.ino:62-74`; the
lib-pump is load-bearing — client-only pumping stalls enumeration in
debounce, that README's root-cause section). S31 attaches a host peer via
`SocBus::set_usb_host_peer` (`esp32s31/src/soc.rs:1068`) →
`CdcGadgetPeer::new(0x303a, 0x4001, 64, Speed::Full)`
(`esp-periph/src/usb_otg.rs:453`); the wasm bridge exposes it as
`esp32sim_usb_host_peer_attach` / `esp32sim_bridge_usb_host_peer_attach`
(`wasm/src/host_bridge.rs:2036,2055`, S31 accepts, test `:3254`). The
native CLI's `--usb-host FILE` is the *opposite* direction (host-side
script driving the guest as device, `cli/src/lib.rs:1088-1094`,
`esp-soc/src/usb_host/script.rs`) and there is **no CLI gadget-peer flag**
(grep `cli/src/`: no `set_usb_host_peer`), so a bare native boot proves
`USBHOST_INSTALL:0` / `USBHOST_CLIENT:0` / `USBHOST_NO_DEVICE` /
`USBHOST_DONE no_device` only. Full ENUM proof needs the engine-test shape
(pattern: `esp32p4/tests/usbhost_guest_repro.rs:27`, `external_*` ignored
test) or the FE bridge attach below.

### 4. Camera capture attempt

Driver presence (no fresh tree — see Environment): lane #2 audited the
same pin `fff9895c…`: `SOC_LCDCAM_CAM_SUPPORTED=1` and
`esp_driver_cam` compiles the DVP sources for esp32s31, and its probe
boot-proved `esp_cam_new_dvp_ctlr` + `esp_cam_ctlr_enable` err=0
(`docs/evidence/s31-fixtures2/README.md` rung 6). `s31-camcap` reuses that
init verbatim and adds `esp_cam_ctlr_start` + one
`esp_cam_ctlr_receive(…, 200ms)` + stop. Capture itself is fixture-blocked
regardless of disk: no SCCB sensor/DVP source, and the CLI refuses
`--cam-image/--cam-stream/--cam-size` on S31 (`cli/src/lib.rs:1039-1041`).
Expected evidence at resume: `CAM_START err=…`, `CAM_CTRL_AFTER_START=…`,
`CAM_RECV err=… recv_size=0` (timeout class), `CAMCAP_DONE`. **Verify-first:**
grep the pin tree for `esp_cam_ctlr_receive` / `esp_cam_ctlr_trans_t` in
`esp_cam_ctlr.h` before the first camcap build (signature written from the
v5.x/v6 driver shape; fields `buffer/buflen/recv_size`).

### 5. Sleep

Engine model (`esp32s31/src/sleep.rs`, unit tests `:213-262`): timer-wake
only (PMU WAKEUP_ENA bit13, cause latched at STATUS0 `+0x170` = `1<<13`),
light resumes in place, deep requests reset cause 5 via
`SocBus::poll_chip_reset`. The guest (`s31-sleep`) does light (200 ms
timer) → deep (500 ms timer) staged by an RTC_NOINIT magic word. Open
checks the boot will answer: (a) IDF `esp_light_sleep_start` polling the
PMU SOC_WAKEUP bit against the model's synchronous wake (`sleep.rs:11-13`);
(b) RTC_NOINIT retention across the engine deep-wake reboot — if the magic
is lost the guest re-enters the light branch and loops, which would
pinpoint retention handling in the S31 reset path (`deep_wake` consumption,
`sleep.rs:83-86`, `soc.rs` poll_chip_reset). Other wake sources are
documented named limits in `sleep.rs:30-33` — not probed here.

## FE-cell recipes (for sweep lanes post-repin)

Common shape (lanes #1/#2): machine kind ESP32-S31, ROM
`esp32s31_rev0_rom.elf`, console UART0, files `{bootloader:
s31-hello-bootloader.bin, ptable: s31-hello-ptable.bin, app: s31-<fix>.bin}`
or the merged asset at offset 0. Flash 2 MiB, board `none` for all five
(no PSRAM needed).

- **Secread** (candidate `esp32sim-secread-s31`): seed an eFuse image with
  SPI_BOOT_CRYPT_CNT odd + SECURE_BOOT_EN + SHA384 bits (and an XTS key
  purpose) through the FE eFuse-image seam; expect `FLASHENC_ENABLED=1`,
  `SECBOOT_ENABLED=1 SECBOOT_SHA384=1`, `SECREAD_DONE`. Unseeded baseline:
  all-zero lines above.
- **ESP-NOW** (candidate `esp32sim-espnow-s31`): board `none`; after
  `ESPNOW_INIT err=0x0`, inject one action frame via
  `esp32sim_espnow_receive(emu, frame, len)` (`wasm/src/espnow.rs:8`;
  frame construction per `esp-soc/src/wifi/tests.rs:2295` `espnow_frame`)
  and drain TX via `esp32sim_espnow_take` (`:22`). Expect guest
  `ESPNOW_RX len=…`, `ESPNOW_SEND_CB status=0`, `ESPNOW_DONE`; host take
  returns the guest's broadcast frame.
- **USB-host** (candidate `esp32sim-usbhost-s31`): board `none`; attach
  the gadget component: `esp32sim_usb_host_peer_attach(emu, 0x303a, 0x4001,
  64, 1)` (FS) (`wasm/src/host_bridge.rs:2036`). Expect `USBHOST_NEW_DEV
  addr=1`, `USBHOST_ENUM:303a:4001`, `USBHOST_DONE enumerated`. Without
  the gadget component: `USBHOST_NO_DEVICE` baseline.
- **Camera capture** (candidate `esp32sim-camcap-s31`): board `none`, no
  attrs. Expect `CAM_NEW err=0x0`, `CAM_ENABLE err=0x0`, `CAM_START err=…`,
  `CAM_RECV err=… recv_size=0`, `CAMCAP_DONE`. Do not assert frames.
- **Sleep** (candidate `esp32sim-sleep-s31`): board `none`. Expect
  `SLEEP_LIGHT_WAKE … cause=… TIMER`, `SLEEP_DEEP_ENTER`, ROM deep-sleep
  reset line, `SLEEP_DEEP_WAKE … TIMER`, `SLEEP_DONE` in one run.

## Resume checklist (when disk ≥8G free)

```sh
git worktree add <wt> agent/s31-fixtures3   # or reuse this worktree
# 1. IDF v6.1 fetch (lane#1 recipe, scratch only):
git init .tmp-vitest/esp-idf
git -C .tmp-vitest/esp-idf remote add origin https://github.com/espressif/esp-idf.git
git -C .tmp-vitest/esp-idf fetch --depth 1 origin fff9895c82d744c7237be8847347bdd1b07c6643
git -C .tmp-vitest/esp-idf checkout FETCH_HEAD
git -C .tmp-vitest/esp-idf submodule update --init --depth 1 --jobs 4
bash .tmp-vitest/esp-idf/install.sh esp32s31
# 2. Verify-first greps (3 known-uncertain API surfaces):
grep -rn "esp_flash_encrypt_enabled" $IDF_PATH/components/spi_flash/include/
grep -rn "esp_secure_boot_v2_enabled\|esp_secure_boot_enabled" $IDF_PATH/components/bootloader_support/include/ $IDF_PATH/components/esp_hw_support/include/ 2>/dev/null
grep -rn "esp_cam_ctlr_receive\|esp_cam_ctlr_trans_t" $IDF_PATH/components/esp_driver_cam/include/
# 3. Build (disk/RAM gates in-script; ONLY= per fixture, ~2 fix rounds each):
. $IDF_PATH/export.sh
sh tools/build-s31-fixtures3.sh        # merged bins + flasher_args check + shas
# 4. Native boots (shared-target release CLI, JOBS=2), e.g.:
esp32sim-s31 --flash-image esp32s31/firmware/s31-secread-merged.bin --boot rom \
  --rom <esp32s31_rev0_rom.elf> --console uart0 --max-seconds 10
#    usbhost bare expect NO_DEVICE; sleep needs --max-seconds ~20 to cover
#    light 200ms + deep reboot (emulated time runs fast natively; keep 20).
# 5. Verify untouched baseline:
TMPDIR=$PWD/.tmp-vitest CARGO_TARGET_DIR=<shared> CARGO_BUILD_JOBS=2 \
  cargo test -p esp32s31 --lib
```

## Verification (this lane)

- `sh -n tools/build-s31-fixtures3.sh` clean; its `flasher_args.json`
  offset check exercised against a synthetic file (offsets → filenames OK).
- `cargo test -p esp32s31 --lib`: **NOT RUN** — disk gate failed; the lane
  changed no engine files, so the baseline claim is `git status`-based
  (only `tools/s31-*`, `tools/build-s31-fixtures3.sh`, this evidence).
- No merged/app binaries committed (none built). Scratch kept to
  `<worktree>/.tmp-vitest/` only.
