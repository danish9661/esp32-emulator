# ESP32-S31 camcap `CAM_START err=0x106` — pinpoint: fixture-correct refusal, no engine gate wrong

Branch `agent/s31-camera-capture`, base `9fc590f5` (md). Verdict up front:
**the 0x106 refusal is guest IDF software behaving exactly as on silicon;
no engine MMIO/GDMA/clock gate is misimplemented.** Two guest-side
violations in `tools/s31-camcap` (below). Fixing the fixture needs an IDF
rebuild (PSRAM buffer + real `dvp_init` call) — out of scope here (no IDF
builds, disk tight). c561ca8f's earlier LCDCAM_CLK_EN fix is already in
this base and was re-verified, not re-litigated.

## Correction to the lane premise

`0x106` is `ESP_ERR_NOT_SUPPORTED`, not `ESP_ERR_INVALID_STATE`
(`esp_err.h:27-30`, local IDF v5.5.4; unchanged in v6.1: INVALID_STATE is
`0x103`). The boot log already pinpoints the return site:

```text
E (64) dvp_cam: esp_cam_ctlr_dvp_start_trans(181): failed to sync(M2C) trans buffer
CAM_START err=0x106 new_trans=1
```

## Primary refusal (the 0x106): esp_cache_msync on an internal-SRAM buffer

Chain, IDF v6.1 `fff9895c82d744c7237be8847347bdd1b07c6643` (per-file fetch,
see Sources):

1. Fixture: `tools/s31-camcap/main/main.c:64` `malloc(320*240*2)` (internal
   heap — boot log `heap_init: At 2F010CA0 len 0006A310`), handed to the
   driver via `on_get_new_trans` (`main.c:41-49,96` `bk_buffer_dis=1`).
   `new_trans=1` proves the callback fired and the buffer was accepted
   into `start_trans`.
2. `esp_cam_ctlr_dvp_start_trans` (`esp_cam_ctlr_dvp_cam.c:180-181`):
   `ESP_RETURN_ON_ERROR(esp_cache_msync(trans.buffer, trans.buflen,
   ESP_CACHE_MSYNC_FLAG_DIR_M2C), "failed to sync(M2C) trans buffer")` —
   the serial line above. DMA reset/start (lines 183-184) never execute.
3. `esp_cache_msync` (`components/esp_mm/esp_cache_msync.c`, v6.1):
   `valid = cache_hal_vaddr_to_cache_level_id(vaddr, size, …);
   if (!valid) { …; return ESP_ERR_NOT_SUPPORTED; }` — a pure vaddr-range
   check, returned before any cache register is touched.
4. `cache_ll_vaddr_to_cache_level_id`
   (`components/hal/esp32s31/include/hal/cache_ll.h`, v6.1): valid **only**
   for ranges inside `SOC_DRAM_FLASH` `[0x40000000, 0x44000000)` or
   `SOC_DRAM_PSRAM` `[0x50000000, 0x54000000)`
   (`soc/esp32s31/include/soc/ext_mem_defs.h`: bases `0x40000000` /
   `0x50000000`, `SOC_MMU_PAGE_SIZE 0x10000 × SOC_MMU_ENTRY_NUM 1024`).
   The fixture buffer lives in internal SRAM at `0x2F01xxxx–0x2F07xxxx`
   (heap line above; controller handle `0x2f07b2f8`) — outside both
   windows → `false` → `0x106`.

Identical-on-silicon proof: steps 3–4 are guest library code with no
hardware access before the return; the engine merely executes them. The
engine's own map agrees with the IDF linker heap (`SRAM_BASE =
0x2f00_0000`, `esp32s31/src/bus.rs:30`). Note the asymmetry that makes
this an IDF/fixture-config property, not an engine one: the GDMA
descriptor sync in `esp_cam_ctlr_dvp_dma_start`
(`esp_cam_ctlr_dvp_gdma.c`) and `esp_cam_ctlr_dvp_get_recved_size` both
guard with `esp_ptr_external_ram(...)`; only the frame-buffer sync in
`start_trans` is unconditional — so on S31 v6.1 a DVP frame buffer must
be in PSRAM (the cacheable window), internal buffers always `0x106`.

## Secondary omission (engine-visible, also fixture-correct)

`main.c:94` sets `pin_dont_init=1` but never calls
`esp_cam_ctlr_dvp_init`. Header semantics (`esp_cam_ctlr_dvp.h:75`, v6.1):
"Don't initialize DVP pins if users have called
`esp_cam_ctlr_dvp_init` before". `esp_cam_new_dvp_ctlr` therefore skips
`esp_cam_ctlr_dvp_init`, which is the only caller of
`cam_ll_enable_bus_clock` (APB_CLK_EN bit0 + SYS_CLK_EN bit2 at
HP_SYS_CLKRST `0x2058714c`, LCDCAM_CLK_EN bit2 at `+0x154`,
`cam_ll.h`/`hp_sys_clkrst_reg.h`). Native replay stderr (this lane):

```text
esp32s31: 4 peripheral registers whose model refused an access (dropped; last value written): 0x20396004x17(last write 0x10) 0x20396008x25(last write 0x20000000) 0x2039600cx2(last write 0x0) 0x20587078x1(last write 0x3)
```

That is the engine clock gate doing its job (`clock_on()` = APB_CLK_EN,
`esp32s31/src/lcdcam.rs`): with the register-file clock gated, silicon
drops the same CAM_CTRL/CAM_CTRL1 writes. c561ca8f already landed the
one real engine bug in this sequence (StartupClocks `+0x154` writable
mask `0x7fb → 0x7ff` so LCDCAM_CLK_EN latches; `startup_clocks.rs`) with
test `dvp_init_clock_sequence_opens_cam_gate_in_order`
(`esp32s31/tests/lcd_i80.rs:188`) — present at this base, re-run below.

## What a corrected fixture needs (later lane, needs IDF rebuild)

1. Call `esp_cam_ctlr_dvp_init(0, clk_src, &pin_cfg)` before
   `esp_cam_new_dvp_ctlr`, or set `pin_dont_init=0` with a complete pin
   config (`xclk_io != GPIO_NUM_NC` or `external_xtal`).
2. Allocate the frame buffer in PSRAM: `heap_caps_aligned_alloc` /
   `esp_cam_ctlr_alloc_buffer` with `MALLOC_CAP_SPIRAM | MALLOC_CAP_DMA`
   on a PSRAM board, or `bk_buffer_dis=0` with `CONFIG_SPIRAM=y` (backup
   buffer caps become `MALLOC_CAP_SPIRAM|DMA`,
   `esp_cam_ctlr_dvp_cam.c` `DVP_CAM_BK_BUFFER_ALLOC_CAPS`).
   An internal-SRAM buffer will `0x106` on S31 v6.1 in any emulator.

## Regression test (this change, no engine-code change)

`camcap_fixture_shape_refused_then_dvp_init_sequence_delivers_gdma_frame`
(`esp32s31/tests/lcd_i80.rs`): asserts the precise engine-visible refusal
point — fixture shape (no clock sequence): CAM_CTRL/CAM_CTRL1 writes
refused, nothing latches, capture inactive — then the sourced dvp_init
sequence: no refusals, CAM_START latches, and a staged board frame
scatters through the AXI-GDMA CAM0 IN channel into the guest descriptors
(`IN_DONE|IN_SUC_EOF`, EOF descriptor, buffer bytes in order).

## Native replay (this lane, verbatim)

Command (prebuilt shared-target md `esp32sim-s31`; merged-bin sha256
`5ca851f7…299` matches docs/evidence/s31-fixtures3/README.md):

```sh
esp32sim-s31 --rom esp32s31_rev0_rom.elf --boot rom --board none \
  --console uart0 --no-dump --flash-image esp32s31/firmware/s31-camcap-merged.bin \
  --max-seconds 10
```

Guest lines (full stdout/stderr committed beside this README;
stdout is byte-identical to the fixtures#3 boot):

```text
CAM_CTRL_INIT=0x00000000 CAM_CTRL1_INIT=0x00000000
CAM_BUF ok
CAM_NEW err=0x0 handle=0x2f07b2f8
CAM_CTRL_AFTER_NEW=0x00000000 CAM_CTRL1_AFTER=0x00000000
CAM_CBS err=0x0
CAM_ENABLE err=0x0
E (64) dvp_cam: esp_cam_ctlr_dvp_start_trans(181): failed to sync(M2C) trans buffer
CAM_START err=0x106 new_trans=1
CAM_CTRL_AFTER_START=0x00000000 CAM_CTRL1_AFTER_START=0x00000000
CAM_RECV skipped start_failed
CAMCAP_DONE
```

Pre/post are the same by construction: no engine code changed (the only
engine fix in this sequence, c561ca8f, predates this base and is covered
by the re-run tests below).

## Environment / gates (observed)

- RAM: `free -m` available 7924 MiB at lane start (gate ≥5120 satisfied,
  no poll needed); 9027 MiB at last check.
- Disk: 3.1G free at lane start, **2.1G (df -h) / 2.23G bytes avail at
  build decision** — below the lane's 2.8G abort floor through other
  lanes' activity (nothing deleted by this lane). Polling showed it
  fluctuating 2.1–3G; the builds below were run shared-target
  incremental (`CARGO_BUILD_JOBS=2`, touch-lib), consumed ~0 net disk
  (2.23G → 2.22G bytes avail), and were monitored after each phase.
  The native replay used the prebuilt binary (no build, no disk).
- Worktree `wt-esp32-s31cam` on `agent/s31-camera-capture` from `md`
  (`9fc590f5`); scratch only under `<wt>/.tmp-vitest/`.

## Sources

IDF v6.1 `fff9895c82d744c7237be8847347bdd1b07c6643` files fetched
per-file from `raw.githubusercontent.com/espressif/esp-idf/<pin>/…`
(`esp_cache_msync.c`, `hal/esp32s31/include/hal/cache_ll.h`,
`soc/esp32s31/include/soc/ext_mem_defs.h`,
`esp_driver_cam/dvp/src/esp_cam_ctlr_dvp_{cam,gdma}.c`,
`esp_driver_cam/dvp/include/esp_cam_ctlr_dvp.h`) — no full v6.1 tree
exists locally (only `~/esp-idf-v5.5.4`, which lacks esp32s31; its
`esp_cam_ctlr_dvp_cam.c:180-181` corroborates the msync call site).
No register semantics were inferred beyond these citations.

## TEST-RESULTS

All commands in the worktree with
`TMPDIR=$PWD/.tmp-vitest CARGO_TARGET_DIR=<sperte>/target CARGO_BUILD_JOBS=2`:

```text
$ cargo test --release -p esp32s31 --test lcd_i80 camcap_fixture_shape_refused_then_dvp_init_sequence_delivers_gdma_frame -- --nocapture
    Finished `release` profile [optimized + debuginfo] target(s) in 18.83s
running 1 test
test camcap_fixture_shape_refused_then_dvp_init_sequence_delivers_gdma_frame ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 11 filtered out

$ cargo test --release -p esp32s31 --test lcd_i80
running 12 tests
test camcap_fixture_shape_refused_then_dvp_init_sequence_delivers_gdma_frame ... ok
test i80_dma_chain_tops_in_order_with_eof_on_tail ... ok
test camera_untouched_does_no_work ... ok
test dvp_init_clock_sequence_opens_cam_gate_in_order ... ok
test camera_dvp_gating_through_the_bus ... ok
test i80_burst_delivers_cmd_then_data_once_in_order ... ok
test lcdcam_block_is_gated_until_clocked ... ok
test rgb_frame_delivers_and_raises_vsync ... ok
test lcd_idle_does_no_work ... ok
test i80_burst_tops_fifo_from_axi_gdma_out_trigger0 ... ok
test camera_dma_scatters_staged_frame_into_guest_descriptors ... ok
test rgb_vsync_reaches_clic_source_13_and_clears_on_wtc ... ok
test result: ok. 12 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out

$ cargo test --release -p esp32s31 --lib
test result: ok. 326 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out

$ cargo clippy --release -p esp32s31 --all-targets -- -D warnings
    Finished `release` profile [optimized + debuginfo] target(s) in 3.90s
(EXIT=0, no warnings)
```

Native replay pre/post: identical engine code (test + docs only), same
binary, same fixture bin — serial above; stdout byte-identical to
`docs/evidence/s31-fixtures3/camcap-boot.stdout.txt` (`diff` clean).
