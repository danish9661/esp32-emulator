# ESP32-S31 FIXEDBIN stimulus fixtures #3 — built + native-booted (resume lane)

Branch `agent/s31-fixtures3`, base `39e6ba4d` (md tip at audit-lane start).
Audit lane (`5b24408f`): sources + build script + this evidence only, disk
≥8G gate failed throughout (see Environment history). **Resume lane
(2026-12-15, this update)**: disk gate met (8.0G free, parent instruction:
abort a phase BLOCKED-disk only below 6G, re-checked before each build),
IDF v6.1 shallow-fetched into this worktree's scratch only, all five
fixtures built (`ninja -j2`), merged, and booted natively with a CLI built
from this worktree (shared target, `CARGO_BUILD_JOBS=2`). Results per rung
below; verbatim serials are in the resume section. No engine files changed
(`cargo test -p esp32s31 --lib`: 322 passed).

## Environment and gates (observed values)

Audit lane history: disk (`df -h /home`) **4.8G free at lane start**, 4.5G
after worktree creation, **3.7G at last check** — ≥8G gate FAILED throughout,
no builds started. RAM 5977→5306 MiB. IDF tree absent then (lane #2 removed
its scratch); camera audit rested on lane #2 evidence at the same pin.

Resume lane (2026-12-15): disk **8.0G free at start**, re-checked before
each build phase (13G at espnow, 14G at usbhost builds, 11–12G at
camcap/sleep — other lanes' cleanups moved it both ways; never <6G abort
threshold). RAM gate ≥5120 MiB bounded 20 min per build script invocation
(waits observed: secread 4985→5917, usbhost 4313→5255 over ~2 min,
camcap 5097→5316). IDF: shallow fetch `fff9895c…` + submodules into
`.tmp-vitest/esp-idf` only (679M). Toolchain `esp-15.2.0_20251204` riscv32
+ gdb 17.1 already in `~/.espressif` (checked first, not re-fetched);
`export.sh` was bypassed (it demands xtensa/gdb/ulp tool versions that are
absent) in favour of the equivalent manual env: `IDF_PATH`, `IDF_PYTHON_ENV_PATH=idf6.1_py3.14_env`,
`ESP_IDF_VERSION=6.1`, `ESP_ROM_ELF_DIR=~/.espressif/tools/esp-rom-elfs/20241011`,
PATH = pyenv + riscv bin + `$IDF_PATH/tools`. ROM ELF for boots:
`.tmp-vitest/esp32s31_rev0_rom.elf` (FE copy, sha256 `a52ad751…87`).
Worktree: `wt-esp32-s31fix3`; scratch confined to its `.tmp-vitest/`.

## Ladder verdicts (resume lane)

| Rung | Fixture | Verdict |
|---|---|---|
| 1 | Secread | **BUILT + BOOTED PASS** (unseeded zero readback, `SECREAD_DONE`). |
| 2 | ESP-NOW | **BUILT + BOOTED PASS (TX ceiling)**; RX needs wasm bridge (no CLI flag, no existing bridge RX harness in repo). |
| 3 | USB-host | **BUILT + BOOTED PASS (bare baseline)** `INSTALL:0/CLIENT:0/NO_DEVICE/DONE no_device`; gadget-peer ENUM is bridge-only. |
| 4 | Camera capture | **BUILT + BOOTED, capture BLOCKED at START** (`CAM_START err=0x106` NOT_SUPPORTED after buffer supplied; reaches `CAMCAP_DONE`, no frames — as expected with no sensor). |
| 5 | Sleep | **BUILT, BOOT BLOCKED-engine**: light-sleep timer wake never delivered; `HP_SYS_HP_WDT0_RESET` instead, deep stage unreachable. |

Prepared (audit commit): `tools/s31-{secread,espnow,usbhost,camcap,sleep}/`
(each `main/main.c` + `CMakeLists.txt` ×2 + `sdkconfig.defaults` mirroring
`tools/s31-hello/`), `tools/build-s31-fixtures3.sh` (fixtures#2 conventions:
≥5120 MiB RAM gate bounded 20 min, `ninja -j2`, merged bins, plus a
`flasher_args.json` offset verification before merge; resume lane lowered
its disk gate 8G→6G per parent instruction and re-checks per fixture).

## Resume-lane results (2026-12-15)

Builds: `ONLY=s31-<fix> sh tools/build-s31-fixtures3.sh` per fixture
(disk+RAM gates in-script, logged values in Environment). Boots:
`esp32sim-s31` built from this worktree (shared target, JOBS=2, 1m49s),
`--rom .tmp-vitest/esp32s31_rev0_rom.elf --boot rom --board none --console
uart0 --no-dump --flash-image esp32s31/firmware/s31-<fix>-merged.bin`.
Every build's bootloader is `961c63ad…` (this toolchain; the hello pin is
`d60f6fac…` — same divergence lane #1 recorded) and partition table
`7f00b6c0…` (hello pin). Merged offsets verified vs `flasher_args.json`
(0x2000/0x8000/0x10000) before every merge.

| Fixture | app sha256 | merged sha256 | bytes (app/merged) |
|---|---|---|---|
| s31-secread | `442747d0…f2e` | `1cc445e1…677` | 183K / 247K |
| s31-espnow | `fd79909f…b97` | `63a69312…841` | 837K / 901K |
| s31-usbhost | `ab2f2f0f…a87` | `4adb7eb6…799` | 239K / 303K |
| s31-camcap | `1b6beeaa…828` | `5ca851f7…299` | 216K / 280K |
| s31-sleep | `dc8c137b…ec7` | `bdd5ce51…71571` | 202K / 266K |

Verify-first outcomes (tree greps at pin `fff9895c…`, source fixes applied):
- secread: API is `esp_flash_encryption_enabled()` (`esp_flash_encrypt.h:42`,
  deprecated in favour of `esp_efuse_is_flash_encryption_enabled`);
  `esp_secure_boot_v2_enabled` does not exist — `esp_secure_boot_enabled()`
  (`esp_secure_boot.h:104`). Our reg pointer renamed `EFUSE`→`EFUSE_REGS`
  (collides with `extern efuse_dev_t EFUSE` via `esp_secure_boot.h`).
- espnow: no `esp_now` component in v6.1 (`esp_now.h` lives in `esp_wifi`;
  REQUIRES `esp_wifi` only); send-cb type is
  `(const esp_now_send_info_t *, esp_now_send_status_t)` (`esp_now.h:127`).
- usbhost: no in-tree `components/usb`; host lib is registry
  `espressif/usb` **1.6.1** (manifest added; its targets include esp32s31,
  `SOC_USB_OTG_SUPPORTED=1`). API shapes matched source exactly; `esp_timer`
  added to REQUIRES.
- camcap: `esp_cam_ctlr_receive(handle, trans, timeout_ms)`
  (`esp_cam_ctlr.h:80`), field is `received_size` (`esp_cam_ctlr_types.h:34`).
  `bk_buffer_dis=1` without a buffer callback asserts at start
  (`esp_cam_ctlr_dvp_cam.c:178`); `bk_buffer_dis=0` fails `CAM_NEW err=0x101`
  (internal buffer alloc). Final shape: `on_get_new_trans` callback
  supplying a user buffer (driver test-app pattern).
- sleep: `esp_deep_sleep_start()` is `void __noreturn__` (`esp_sleep.h:692`).

Verbatim boot serials (guest lines; full stdout boots committed beside this
README as `docs/evidence/s31-fixtures3/<fix>-boot.stdout.txt`):

Secread (PASS, 0 exceptions):
```text
EFUSE_DATE=0x02509194
EFUSE_DATA1=0x00000000 DATA2=0x00000000 DATA3=0x00000000 DATA5=0x00000000
FLASHENC_ENABLED=0 FLASHENC_CNT=0 KEY_PURPOSE0=0
SECBOOT_ENABLED=0 SECBOOT_SHA384=0
IDF_FLASHENC_ENABLED=0
IDF_SECBOOT_ENABLED=0
SECREAD_DONE
```

ESP-NOW (PASS TX ceiling; CLI has no espnow flag — `grep cli/src/` empty —
and no bridge RX harness exists in `wasm/openhw-probe/`; stderr:
`[emu] wifi: 1 frames sent by the station, 0 received`):
```text
ESPNOW_INIT err=0x0
ESPNOW_SEND_CB status=0
ESPNOW_SEND err=0x0
ESPNOW_TX cb_seen=1 status=0
ESPNOW_DONE
```

USB-host (PASS bare baseline; stderr note: 1 refused reg write `0x20359030`):
```text
USBHOST_READY
USBHOST_INSTALL:0
USBHOST_CLIENT:0
USBHOST_NO_DEVICE
USBHOST_DONE no_device
```

Camera capture (BLOCKED at START, reaches DONE; no frames as expected):
```text
CAM_BUF ok
CAM_NEW err=0x0 handle=0x2f07b2f8
CAM_CBS err=0x0
CAM_ENABLE err=0x0
CAM_START err=0x106 new_trans=1
CAM_CTRL_AFTER_START=0x00000000 CAM_CTRL1_AFTER_START=0x00000000
CAM_RECV skipped start_failed
CAMCAP_DONE
```
`0x106` = `ESP_ERR_NOT_SUPPORTED` from the DVP `start_trans` chain
(`esp_cache_msync`/`gdma_start`, `esp_cam_ctlr_dvp_cam.c:154-195`,
`esp_cam_ctlr_dvp_gdma.c:162-176`) after the callback supplied the buffer;
stderr also shows LCDCAM `0x20396004/08` writes refused (dropped) by the
engine model. Earlier shapes: `bk_buffer_dis=1`+no callback →
`assert failed: esp_cam_ctlr_dvp_start_trans …:178` reboot loop;
`bk_buffer_dis=0` → `CAM_NEW err=0x101`/`CAMCAP_BAD stage=new`.

Sleep (BLOCKED-engine; one `HP_SYS_HP_WDT0_RESET` in 20 emulated s,
`SLEEP_LIGHT_WAKE` never printed, deep stage unreachable):
```text
SLEEP_BOOT stage=0x00000000 reset_reason=1
SLEEP_LIGHT_ENTER
SLEEP_LIGHT_ARM err=0x0
rst:0x7 (HP_SYS_HP_WDT0_RESET),boot:0x10 (SPI_FAST_FLASH_BOOT)
W (6) boot.esp32s31: PRO CPU has been reset by WDT.
SLEEP_BOOT stage=0x00000000 reset_reason=6
SLEEP_LIGHT_ENTER
SLEEP_LIGHT_ARM err=0x0
```
Pinpoint: IDF light-sleep entry does not resume on the modelled PMU timer
wake (`esp32s31/src/sleep.rs`); the HP WDT fires/reset during light sleep
instead. RTC_NOINIT magic retention across deep wake remains untested
(deep stage never reached).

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
  attrs. Native-verified lines: `CAM_NEW/CAM_CBS/CAM_ENABLE err=0x0`,
  `CAM_START err=0x106 new_trans=1`, `CAMCAP_DONE`. Do not assert frames
  or start-ok until the engine LCDCAM/GDMA path accepts the start.
- **Sleep** (candidate `esp32sim-sleep-s31`): board `none`. **Blocked
  engine-side** (resume boot above): light wake never returns,
  `HP_SYS_HP_WDT0_RESET` instead. Cell must stay skipped until the S31
  light-sleep timer-wake model lands; then expect `SLEEP_LIGHT_WAKE …
  cause=… TIMER`, `SLEEP_DEEP_ENTER`, `SLEEP_DEEP_WAKE … TIMER`,
  `SLEEP_DONE` in one run.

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
grep -rn "esp_flash_encryption_enabled" $IDF_PATH/components/bootloader_support/include/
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

## Verification (resume lane)

- `sh -n tools/build-s31-fixtures3.sh` clean (gate edit only); every
  build's `flasher_args.json` offsets verified in-script before merge.
- Boots: secread/espnow/usbhost/camcap/sleep all booted from the committed
  merged binaries on the worktree-built CLI (verbatim lines above;
  camcap's first two guest shapes are recorded as findings, final shape
  is the committed source). Sleep boot is BLOCKED-engine (above).
- `TMPDIR=$PWD/.tmp-vitest CARGO_TARGET_DIR=<sperte>/target
  CARGO_BUILD_JOBS=2 cargo test -p esp32s31 --lib`: **322 passed, 0 failed**
  (no engine files changed; CLI binary rebuilt from this worktree in 1m49s,
  shared target).
- Scratch kept to `<worktree>/.tmp-vitest/` only (IDF tree, projects,
  logs, ROM copy). Audit lane's `sh -n`/synthetic-flasher-args checks stand.
