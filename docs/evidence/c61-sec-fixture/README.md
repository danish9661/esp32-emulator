# ESP32-C61 IDF security/advanced fixture — built + native-booted, faults E1–E7 filed

Branch `agent/c61-sec-fixture` (base `md` `1b77f798`). One IDF
(not Arduino) ESP32-C61 app, `tools/c61-sec/`, built with ESP-IDF
v5.5.4 (`735507283d5b2f9fb363a1901172dbd9e847945d`, target
`esp32c61`) into app + merged flash images in
`esp32c61/firmware/` (`c61-sec.bin`, `c61-sec-merged.bin`), via
`tools/build-c61-sec.sh` (adapted from `tools/build-c61-fixture.sh`).
Full serial of the final capture: `boot-run.log` beside this README.
No engine code, FEATURES, or push changes in this lane — every
engine divergence found is filed below (E1–E7) with guest evidence.

The guest prints one token per stage and continues on error. Stage
order on first boot: SHA-256 (mbedtls + bare block mode), bare
ECC_MULT mul, ECDSA secp256r1 keygen/sign/verify, flash-encryption
readback, secure-boot readback, ETM GPTimer-alarm→GPIO-toggle,
PSRAM probe, SDIO-slave init, SD-over-SPI mount attempt, then
light sleep and deep sleep **last** (reordered from the task list:
on this engine `esp_light_sleep_start()` never returns — E3 — and
would block every later stage; on a fixed engine light sleep
returns, deep sleep reboots, and the wake boot prints
`C61_SLEEP_DEEP_WAKE` + `C61SEC_DONE` via the RTC-NOINIT stage word
or the DEEPSLEEP reset reason).

## Per-stage verdicts (verbatim, final capture `boot-run.log`)

| Stage | Token(s) verbatim | Verdict |
|---|---|---|
| HASH (mbedtls) | `C61_HASH err=0 digest=ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad` | PASS — canonical SHA-256("abc") |
| HASH (bare block) | `C61_SHA_BARE err=0 digest=ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad busy0` | PASS — engine SHA block mode, same digest |
| ECC_MULT bare | `C61_ECC_MULT done=1 polls=1 x0=0x47669978 y0=0x227873d1 conf=0x00000004` / `C61_ECC_MULT_X=7cf27b188d034f7e8a52380304b51ac3c08969e277f21b35a60b48fc47669978` | PASS — 2·G secp256r1 exact (work mode 0) |
| ECCDSA | `C61_ECC_KEYGEN err=0`, `C61_ECC_SIGN err=0 r0=d9ba93b0 s0=2b206c11`, `C61_ECC_SIGN_OK`, `C61_ECC_VERIFY err=0`, `C61_ECC_VERIFY_OK` | PASS via software ECC in the committed bin (HW paths hang: E1/E2 — both resolved engine-side, see fault notes; HW-on scratch rebuild passes the same tokens through the HW paths) |
| FLASHENC | `C61_FLASHENC err=0x0 cnt=0 enabled=0 ll_cnt=0 bare_cnt=0 bare_parity=0 raw30=0x00000000 raw34=0x00000000 raw38=0x00000000` | PASS unseeded — count 0, disabled (expected) |
| SECBOOT | `C61_SECBOOT err=0x0 en=0 api=0 ll=0 bare26=0 field_bit=0 raw34=0x00000000` | PASS unseeded — disabled (expected). `esp_secure_boot_permanently_disabled()` does not exist in IDF v5.5.4 `esp_secure_boot.h`; `esp_secure_boot_enabled()` is the API |
| ETM | all installs `err=0x0` (`CHAN/TASK/TASK_ADD/TIMER/EVENT/CONNECT/ENABLE/ALARMCFG/CB/TIMEREN/TIMERSTART`), `C61_ETM_TOGGLES count=0 level=0 alarm_cb=1`, `C61_ETM_COUNT err=0x0 value=64` | FAIL — no GPIO toggles (E4). Timer counted 200 ms (loop exit condition), alarm ISR fired once |
| PSRAM | `C61_PSRAM size=0 init=0 linked=0 ptr=0x0 pattern=0` | NO BACKING — token as designed (E6): CLI `--psram-mb` refused, `esp_psram` not linked with SPIRAM off |
| SDIO slave | `SDIO6_INIT err=0x0 mode=packet queue=4 recv=256`, `C61_SDIO_START err=0x0`, `C61_SDIO_DEINIT done` | PASS native init/start/deinit (packet mode, no peer). FE host seam missing: E7 |
| SD-over-SPI | `C61_SDSPI_MOUNT_ENTER host=1 cs=8`, `C61_SDSPI_MOUNT err=0x103 card=0x0` | EXPECTED FAIL no card — `0x103` (ESP_ERR_TIMEOUT class), returned promptly, no hang |
| Sleep light | `C61_SLEEP_LIGHT_ENTER`, `C61_SLEEP_LIGHT_ARM err=0x0`, then no wake token; budget stop `pc=0x408064aa` (pmu_sleep_start poll, see E3) | FAIL/HANG on engine — fault filed, not hidden |
| Sleep deep | (unreached: light sleep never returns on this engine) | BLOCKED by E3. Guest code path exists (500 ms timer, RTC-NOINIT magic, wake print + DONE) for a fixed engine/FE |

Boot chain verbatim head: `ESP-ROM:esp32c61-eco3-20250228` →
`rst:0x1 (POWERON),boot:0xf (SPI_FAST_FLASH_BOOT)` → 2nd-stage
bootloader (`chip revision: v1.0`, `efuse block revision: v0.3`,
SPI 80MHz DIO 4MB, `Loaded app from partition at offset 0x10000`)
→ `c61_sec` app (`c61-sec-1`, IDF v5.5.4) → stages above. Stop
line of final capture: 30 emulated seconds (budget), 0
exceptions — the guest is parked in the E3 poll, not crashed.

## Build recipe (reproduce)

```
. ~/esp-idf-v5.5.4/export.sh
tools/build-c61-sec.sh
```

Script gates (both logged): disk abort below 6144 MiB free
(re-checked after build); RAM wait (bounded 20 min) for
MemAvailable ≥4096 MiB on two consecutive readings with PSI full
avg10 ≤2 (load1 logged, non-blocking per lane rule). Build runs in
`.tmp-vitest/projects/c61-sec` with `ninja -j2`, logs in
`.tmp-vitest/logs/c61-sec-build.log`; build dir deleted after
merge. Merged offsets read from `flasher_args.json` (verified
present): **bootloader `0x0`**, partition table `0x8000`, app
`0x10000`, mode `dio`, freq `80m`, size `4MB`.

Final build SHAs/sizes: app `c61-sec.bin` = `d37c6b9e…ae` (359328
bytes), bootloader `1555eb19…` / partition table `7f00b6c0…`
(same as c61-core builds — unchanged sources), merged
`c61-sec-merged.bin` = `00c379a7…f4` (424864 bytes). Full shas:
app `d37c6b9e1c6e9d8aa1611eb053dc9085139dcaab617a928b812d7b31d5d583ae`,
merged `00c379a7a6694f5ff42551e782d25cffc418b1f70340f9c1520c16d0c96239f4`.

sdkconfig deviations (all commented in `sdkconfig.defaults`):
`MBEDTLS_HARDWARE_SHA=n` (C61 HW SHA routes through GDMA v2;
engine models GDMA v1 clone — software digest identical, bare
stage covers engine SHA), `MBEDTLS_HARDWARE_ECC=n` +
`MBEDTLS_HARDWARE_ECDSA_VERIFY=n` (E1/E2 hangs; software
sign/verify tokens), `ESP_TASK_WDT_EN=n` (bounded poll stages
must not panic mid-token).

Build/boot history (each step kept the earlier evidence): (1)
HW-ECC build hung in `mbedtls_ecdsa_genkey` (E1); (2) software
ECC + HW ECDSA verify hung in verify (E2, pc symbolized:
`ecdsa_hal_verify_signature`); (3) soft verify reached ETM/sleep,
exposing a guest poll bug (`vTaskDelay(1)` = 0 ticks at 100 Hz,
`C61_ETM_COUNT value=835` — fixed to busy-poll on the raw counter);
(4) SDIO/SDSPI moved before sleep; (5) final capture above.

## Native boot (the proof)

CLI built fresh in this worktree's scratch target
(`CARGO_TARGET_DIR=<wt>/.tmp-vitest/cargo-target`, jobs=2):

```
cp esp32c61/firmware/c61-sec-merged.bin .tmp-vitest/boot-flash.bin
esp32sim --chip c61 --boot rom \
  --rom <FE>/public/firmware/esp32c61_rev100_rom.elf \
  --flash-image .tmp-vitest/boot-flash.bin --board none --max-seconds 30
```

(A copy is booted because `--flash-image` is written back at exit;
the committed merged bin keeps its build hash.) `--psram-mb 2` on
the same CLI exits 2 with verbatim `--psram-mb is not available on
the C61` (captured separately, not in boot-run.log).

Gate timeline (honest): lane-start readings 5996/6119 MiB passed;
builds ran at 4446–5884 MiB under load1 17–32 (PSI full avg10
≤0.57 on passing readings); one transient dip to 679 MiB /
PSI 5.28 was observed before the run-8 build and the script gate
waited it out (5963 PSI 8.54 → 8776 PSI 3.14 → 7774 PSI 1.15 →
6724 PSI 0.42, two-pass). System restart #5 (OOM) killed the
first 60 s boot mid-verify; resume re-verified gates (5955/7966
MiB, PSI 0.02/0.00) before relaunching. Disk stayed ≥7819 MiB.

## Engine faults filed (no engine edits in this lane)

- **E1 ECC_MULT CONF layout cloned from C6.** Engine
  `esp32c61/src/ecc.rs` reads WORK_MODE bits[7:5]
  (`(conf >> 5) & 7`, modes 0/2/3) and verification result bit 8.
  C61 silicon (`soc/esp32c61/register/soc/ecc_mult_reg.h:66-138`):
  START[0], RESET[1], KEY_LENGTH[2], MOD_BASE[3], WORK_MODE[7:4]
  (S=4), SECURITY_MODE[8], VERIFICATION_RESULT[29]. IDF
  `esp_ecc_point_multiply` writes mode 3 (VERIFY_THEN_POINT_MUL)
  at [7:4]; engine decodes mode 1, `calculate()` returns without
  setting INT_RAW, guest polls `ecc_hal_is_calc_finished()`
  forever (first-build hang in genkey). Bare work-mode-0 mul is
  layout-invariant and passes (above).
  **Resolved (`agent/c61-ecc-hw`):** `esp32c61/src/ecc.rs` now decodes
  the C61 layout — WORK_MODE `(conf >> 4) & 0xf` (`ecc_mult_reg.h:103-121`,
  verified against local IDF v5.5.4 `~/esp-idf-v5.5.4`), SECURITY_MODE
  bit 8 as plain R/W storage (`:122-130`), VERIFICATION_RESULT bit 29
  RO (`:131-138`); MOD_BASE[3]/CLK_EN[30]/gate[31] store as written.
  Modes 0/2/3 (the HAL's set, `ecc_ll.h:79-119`) are modelled;
  Jacobian (4/6/7), mod-op (8-11) and reserved (1/5) modes never
  assert INT_RAW. Hermetic bus tests (`esp32c61/tests/ecc.rs`,
  `c61_ecc_mult_*`) drive the HAL RMW sequence verbatim. Native:
  HW-on rebuild (scratch only, `MBEDTLS_HARDWARE_ECC=y`, committed
  bin unchanged) boots `C61_ECC_KEYGEN err=0`.
- **E2 ECDSA hardware verify never completes.** IDF wraps
  `mbedtls_ecdsa_verify` to the HW alt when
  `MBEDTLS_HARDWARE_ECDSA_VERIFY=y` (default y, Kconfig:633;
  CMakeLists:300-326) → `ecdsa_hal_verify_signature`
  (`components/hal/ecdsa_hal.c:192`) polls ECDSA_CONF state
  (`0x6008e000+0x20`, bits[1:0]==LOAD). Engine ECDSA block is
  `RegRam` storage only (`esp32c61/src/periph.rs:777,858`;
  C61-DELTA deferred row) — no state FSM. Symbolized stop pc in
  the HW-verify build: `ecdsa_hal_verify_signature+0x44`.
  **Resolved (`agent/c61-ecc-hw`):** `esp32c61/src/ecdsa.rs` models
  the block at 0x6008_E000 — CONF[21:0] (`ecdsa_reg.h:18-63`), START
  stage bits (`:213-236`), STATE FSM IDLE/LOAD/GET (`:242-249`),
  RESULT (`:255-262`), DATE default 36725040 (`:276`), SHA_MODE
  (`:287-295`), parameter memories Z/R/S/QAX/QAY (`:340-370`) — and
  runs the FIPS 186-4 verify over Z/R/S/QAX/QAY on LOAD_DONE in
  SIGN_VERIFY mode (P-192/P-256 by ECC_CURVE bit 2), reusing the
  ECC_MULT curve/point arithmetic. PCR_ECDSA_CONF rst_en pulse
  (`pcr_reg.h:1380`) resets it. The rev100 ROM's `ets_ecdsa_verify`
  drives this same FSM (disassembly: PCR pulse, START→LOAD poll,
  Z/R/S/QAX/QAY writes, LOAD_DONE→IDLE poll, RESULT read), so the
  ROM secure-boot verify path works against the model too. Limits:
  verify reads Z_MEM (the USER_PROVIDED path both the mbedTLS alt
  and the ROM use); the SHA-peripheral z path is storage-only, and
  sign-generate/export complete the FSM with RESULT=0 instead of
  fabricating a signature (needs the eFuse key the HAL selects).
  Hermetic bus tests (`esp32c61/tests/ecdsa.rs`) drive the HAL
  verify sequence with the FIPS P-256 vector. Native: the HW-on
  rebuild above boots `C61_ECC_VERIFY err=0` / `C61_ECC_VERIFY_OK`
  through `ecdsa_hal_verify_signature` and reaches the E3 sleep
  poll with no exception.
- **E3 PMU sleep offsets diverge from C61 silicon.** Engine
  (`esp32c61/src/sleep.rs`, `bus.rs` hook `a==0x600B_0120`,
  `periph.rs:451`): CNTL0 +0x120, CNTL2 +0x128, STATUS0 +0x140,
  INT_RAW presented raw at +0x15c / masked at +0x160. C61
  (`soc/esp32c61/register/soc/pmu_reg.h`): CNTL0 +0x124 (:2360),
  CNTL2 +0x12c (:2391), STATUS0 +0x144 (:2491), INT_RAW +0x160
  (:2631; wakeup bit31, reject bit30). The real IDF guest writes
  SLEEP_REQ at +0x124 (engine never enters sleep) and polls
  `hp_ext.int_raw` at +0x160 (masked by absent ENA) in
  `pmu_sleep_start` — final stop `pc=0x408064aa` in that poll
  (`pmu_ll_hp_is_sleep_reject`, `hal/esp32c61/include/hal/pmu_ll.h:508`).
  Engine sleep unit tests pass because they drive the engine's
  own offsets. Deep-wake/DONE are unreachable via IDF APIs until
  this lands; the guest wake path is ready for the fix.
  *Resolved:* the C61 crate now uses the silicon map — CNTL0 +0x124
  (`pmu_reg.h:2360`), CNTL2 +0x12c (`:2391`), STATUS0 +0x144
  (`:2491`), INT_RAW +0x160 (`:2631`, ST/ENA/CLR/LP/PWR/COMM likewise
  +4, bits unchanged) — and reads the deep/light flag from
  LP_AON_STORE8 bit0 at +0x20 (`RTC_SLEEP_MODE_REG`,
  `esp_rom/esp32c61/include/esp32c61/rom/rtc.h:75`;
  `lp_aon_reg.h:113`), not STORE9. Hermetic guest-sequence tests at
  the C61 offsets failed pre-fix (`left: 0 right: 1` sleep never
  engages; deep misread as light, `left: 1 right: 2`) and pass now.
  Native boot of this fixture: `C61_SLEEP_LIGHT err=0x0 cause=4 TIMER`,
  `C61_SLEEP_DEEP_ENTER`/`C61_SLEEP_DEEP_ARM err=0x0`, wake boot
  `C61_SLEEP_DEEP_WAKE cause=4 TIMER magic=0 reset=8` (reset-reason
  branch; the RTC-NOINIT word is not retained across the engine
  reboot) then `C61SEC_DONE`, 0 exceptions.
- **E4 ETM timer→GPIO routing dead (two candidates).**
  (a) Event numbering: C61 `TG0_EVT_CNT_CMP_TIMER0=49`,
  `SYSTIMER_EVT_CNT_CMP0=53`
  (`soc/esp32c61/include/soc/soc_etm_source.h:57-63`) vs engine
  `EtmLayout::C6` dispatch firing 48+g / 50+c
  (`esp32c61/src/periph.rs:1100-1103`, C61-DELTA deferred row).
  (b) `alarm_cb=1` vs ~10 expected for 200 ms/20 ms — possible
  interaction of per-iteration `gptimer_get_raw_count` software
  captures with engine alarm reload; unverified. TIMG register
  offsets are identical C61↔C6 (`timer_group_reg.h` T0CONFIG
  +0x0, ALARMLO +0x10), so the timer block layout is not suspect.
  **Resolved (lane `agent/c61-etm-slc`, base `bf5bc3b1`).** Numbering
  verified in IDF v5.5.4 `soc/esp32c61/include/soc/soc_etm_source.h`:
  TG alarms 49..52 (:57-60), SYSTIMER cmp 53..55 (:61-63), ADC
  thresholds 57..60 (:65-68), TG tasks 81..100 (:191-210), ADC tasks
  101..104 (:211-214), GDMA starts 125..126/128..129 (:233-236);
  `TIMER_LL_ETM_EVENT_TABLE` is `[2][1]`
  (`hal/esp32c61/include/hal/timer_ll.h:45-52`, timer0 per group).
  New `EtmLayout::C61` (`esp-periph/src/etm.rs`: DATE 36737361 at
  +0x1f4, EVT_ST0..3 +0x1a8 / TASK_ST0..4 +0x1c8 —
  `soc_etm_reg.h:2597/4689/7111-7112`, 7-bit event fields :1398) and
  C61 dispatch at 49+2g / 53+c / 57+i; MCPWM counters now drained
  unfired (the C61 header defines no MCPWM ids). Numbering alone was
  **not** sufficient — native re-boot still printed `count=0` — the
  second cause was the GPIO task binding: the guest binds pin 20 via
  GPIO_EXT `ETM_TASK_P4_CFG` at 0x60091e00+0x168 (5 pins/word, 6-bit
  fields; `gpio_ext_reg.h:209`, `hal/esp32c61/.../gpio_etm_ll.h`),
  while the shared GPIO model only decoded the canonical C6 words.
  `GpioLayout::C61` gains `etm_ext` (`esp-periph/src/gpio.rs`:
  EVENT +0xf18 / TASK +0xf58 on the GPIO block, C5/C6 unchanged).
  Native proof (fresh wt CLI build, `--chip c61 --boot rom`, FE
  rev100 ROM, copy of `c61-sec-merged.bin`, 30 emulated seconds):
  `C61_ETM_TOGGLES count=1 level=1 alarm_cb=1`,
  `C61_ETM_COUNT err=0x0 value=64`, 0 exceptions.
  `alarm_cb=1` outcome: **guest-loop artifact, not a dispatch bug** —
  the busy-poll exits at the first autoreload wrap (reload 0 @
  20000 ticks, `value=64` ticks after reload; `start_count` is taken
  >64 ticks after start, so the unsigned `now-start` underflows past
  the 200000 exit test), hence exactly one alarm and one observed
  toggle in that window; the ~10 expectation assumed a delta the
  autoreloading counter never reaches. Hermetic pre-fix failures
  (verbatim): `c61_gptimer_alarm_toggles_gpio_at_event_49` panicked
  at `assert!(p.etm_dispatch())`; `c61_systimer_cmp_sets_gpio_at_event_53`
  panicked `left: 0 right: 4` with `[etm] channel 0 enabled with
  unmodelled event 53 / task 2`.
- **E5 Efuse security layout cloned from C6.** Engine
  `flash_encryption_enabled()`/`secure_boot_v2_enabled()`
  (`esp32c61/src/periph.rs:952-965`) use `EFUSE_SEC_LAYOUT_4BIT`
  (crypt shift 18, SECURE_BOOT_EN +0x38 bit20;
  `esp-periph/src/flash_encrypt.rs`) citing C61 `efuse_reg.h`
  lines that actually describe different fields. C61 silicon:
  SPI_BOOT_CRYPT_CNT in RD_REPEAT_DATA0 (+0x30) [25:23]
  (`efuse_reg.h:275-282`), SECURE_BOOT_EN in RD_REPEAT_DATA1
  (+0x34) [26] (:368-374) — matching the guest's IDF/LL reads.
  Unseeded capture agrees (all zero); a seeded FE/host value via
  the engine helpers would disagree with guest reads. The
  engine's own mount test (`periph.rs:1518-1519`) pins the
  cloned bit.
  *Resolved:* additive `EFUSE_SEC_LAYOUT_C61` in `esp-periph`
  (crypt_cnt word offset + KEY_PURPOSE position table + aggressive
  field generalised in `EfuseSecurityLayout`; S3/C3/C6/C5 layouts
  decode byte-identically): CNT [25:23]@+0x30
  (`efuse_reg.h:275-282`), KEY_PURPOSE_0..5 packed [3:0]+4k@+0x34
  (`:319-360`), SECURE_BOOT_EN bit26@+0x34 (`:368-374`),
  SECURE_BOOT_AGGRESSIVE_REVOKE bit27@+0x34 (`:375-382`), matching
  `efuse_ll.h:35,55`. The C61 helpers and the mounted PGM test now
  seed at those positions; a seeded-storage hermetic test failed
  pre-fix at the CNT assert and passes now. Unseeded native tokens
  unchanged (`C61_FLASHENC … cnt=0 enabled=0`, `C61_SECBOOT … en=0`).
- **E6 PSRAM not modelled on C61.** CLI `setup_c61` refuses
  `--psram-mb` (`cli/src/lib.rs:994-1004`, exit 2 verbatim
  above); `SpiMem::has_psram=false` (`periph.rs:920-921`); MMU
  entry bit9 SPIRAM stored without backing (C61-DELTA deferred).
  Guest probe token `size=0 init=0 linked=0 ptr=0x0` is the
  honest no-backing readback. (With SPIRAM off, IDF also drops
  `esp_psram_get_size` from the link — first-build undefined
  reference — hence the guest's weak-symbol probe.)
  **E6 resolved (2026-12-16, branch `agent/c61-psram`):** C61 PSRAM
  is modelled like the C5's. Silicon is quad-only (`esp32c61/
  Kconfig.spiram` QUAD choice, default 40M; `soc_caps.h:68`
  `SOC_SPIRAM_SUPPORTED`, `:340` `SOC_PSRAM_DMA_CAPABLE`, `:156`
  `SOC_AHB_GDMA_SUPPORT_PSRAM`): `SocBus::psram` backing behind MMU
  bit 9 (guest-selectable POWER_CTRL page size via `page_shift()` —
  the C61 delta vs the C5's fixed 64K), SPI1 CS1 quad execution
  against the array, GDMA window gather/SHA seam, unfitted entries
  fault instead of aliasing flash, CLI `--psram-mb` accepted, WASM
  C61 arm sizes like the C5 arm. Hermetic `esp32c61/tests/psram.rs`
  (6 tests) + GDMA-gather unit test pass (pre-fix: 23 compile
  errors); full `esp32c61` suite 200 passed / 3 ignored; clippy
  clean on `esp32c61` and the wasm lib. Native proof (rev100 ROM,
  fresh wt CLI build): a SPIRAM=y QUAD/40M rebuild of this fixture
  in scratch (merged sha256 `c6b53cd2…91e4`; committed bins
  untouched, merged still `00c379a7…f4`) with `--psram-mb 8` prints
  `esp_psram: Found 8MB PSRAM device`, `Adding pool of 8192K of
  PSRAM memory to heap allocator`, `C61_PSRAM size=8388608 init=1
  linked=1 ptr=0x420609bc pattern=1`, `C61_PSRAM_OK`, 0 exceptions.
  The committed SPIRAM-off bin still prints `linked=0` under
  `--psram-mb 8` (a link property of that build, not the engine)
  and is stage-token-identical with/without the flag, 0 exceptions
  both ways; the SPIRAM=y build without the flag aborts cleanly at
  startup (`quad_psram: PSRAM chip is not connected`). No
  instruction-count change when PSRAM is unfitted (empty backing,
  entries fault as the C5 model does). Noted, untouched: base
  `md`'s cli crate fails `-D warnings` clippy (10 pre-existing
  unreachable dispatch patterns) and its test target references
  symbols the base lib lacks — both predate this lane.
- **E7 Wasm SLC bridge has no C61 arm.** Native guest SDIO-slave
  init/start/deinit pass at MMIO level, but
  `esp32sim_bridge_slc_host_push/take` (`wasm/src/host_bridge.rs:1698,1723`)
  dispatch only classic/C6/C5 (`esp32c6_bus`/`esp32c5_bus`
  :1110-1129) and refuse other chips — FE SDIO host packets to a
  C61 guest have no seam until a C61 arm mirrors the C6 one.
  **Resolved (lane `agent/c61-etm-slc`).** `esp32c61_bus` added beside
  the C5/C6 borrows and both exports gained a C61 arm identical in
  shape to the C5 arm (the C5 arm differs from C6 only in bus type —
  same queue call shapes). Bases verified identical addresses:
  HINF/SLC/HOST 0x60016000/0x60017000/0x60018000, HOST named
  `DR_REG_HOST_BASE` on the C61 (`reg_base.h:25-27`); the C61 bus
  already carried the same `slc_host_push`/`slc_host_peek_len`/
  `slc_take_host_packet` forwards (`esp32c61/src/sdio.rs`). Source +
  host test only — no wasm binary rebuilt in this lane (main lane
  repins). Pre-fix host-test failure verbatim: the extended
  `slc_bridge_queue_rc_parity_...` test panicked at
  `host_bridge.rs:4599` with `assertion left == right failed:
  queued, left: 1, right: 0` on the `esp32c61` board. Post-fix the
  same host test passes (queue rc parity + framed guest-send drain
  through the SLC registers on C61); no native-CLI proof exists for
  E7 (wasm-only seam) — host test + code inspection are the evidence.

Also noted (not faults): engine SHA DMA (`esp32c61/tests/sha_dma.rs`)
is covered by design but the mbedtls HW-SHA guest path was not
exercised (GDMA v2 HAL vs cloned v1 GDMA, see sdkconfig comment);
SD-over-SPI mount returned `0x103` promptly with no card, as
expected natively.

## FE hand-off (uncommitted copy for the main lane)

`public/firmware/esp32c61-sec-fixture.bin` in the FE checkout =
engine `esp32c61/firmware/c61-sec-merged.bin`, sha256
`00c379a7…f4` (identical, verified). Left uncommitted there for
the main lane to commit with its spec cells.

FE cell splitting recipe: boot the merged fixture on the C61
machine and assert per stage — `C61_HASH`/`C61_SHA_BARE` digest
equals `ba7816bf…20015ad`; `C61_ECC_MULT_X` equals the 2·G
constant above; `C61_ECC_SIGN_OK` + `C61_ECC_VERIFY_OK` (r/s vary,
assert tokens + err=0 only); `C61_FLASHENC` cnt/enabled and
`C61_SECBOOT` en under seeded efuse (mind E5: seed via the C61
field positions the guest reads, [25:23]@+0x30 / bit26@+0x34, or
fix E5 first); ETM toggles once E4's event numbering lands
(expect `count=1 level=1 alarm_cb=1` — E4 resolution note above:
`alarm_cb≈10` was wrong, the guest poll exits at the first wrap);
PSRAM token flips once E6
lands (`--psram-mb` sizing + `C61_PSRAM_OK`); SDIO packet echo
once E7's bridge arm lands (guest init tokens already pass);
SDSPI mount under the FE SD-card component (native token stays
`err=0x103`); sleep light/deep wake tokens once E3 lands (guest
already stage-words the deep wake and prints DONE on that boot).

## Verification

- `cargo test --release -p esp32c61` (scratch target, jobs=2):
  **192 passed, 0 failed, 3 ignored**.
- `cargo clippy --release -p esp32c61 --all-targets -- -D warnings`:
  clean.
- Native boot: `boot-run.log` (all stages above; sleep poll stop
  is the E3 evidence, 0 exceptions). One line sanitized before
  commit (ROM path home label → `/home/alice/`): original sha256
  `7aa69d89…d53`, sanitized `2c450c00…bd51`; measured values
  unchanged. `tools/check-evidence-privacy.mjs` flags only
  pre-existing files (6, none in this lane's evidence).
- Scratch (IDF build copies incl. two diag ELF trees, cargo
  target, boot flash copy) lived only under this worktree's
  `.tmp-vitest/` and is deleted at lane end.

## v2 — AES stage + SPIRAM=y variant (2026-12-16)

Branch `agent/c61-sec2-fixture` (base `md` `3960a930`, which
includes `93fa06df` E6 PSRAM and `3960a930` E1/E2 ECC fixes — so
E1, E2 and E6 are RESOLVED on the base; v2 does not depend on
them being re-proven, but both native boots below re-exercise
the ECC_MULT/SHA stages on this base). E3 (sleep), E4 (ETM) and
E5/E7 are not in this base (sibling lanes
`agent/c61-pmu-efuse` / `agent/c61-etm-slc` unmerged at lane
start) — those stages are recorded verbatim as-is, unfixed.

Guest diff (`tools/c61-sec/main/main.c`, stage order otherwise
unchanged):
- New `stage_aes()` between `stage_hash()` and
  `stage_sha_bare()`: mbedtls AES-128 ECB of the FIPS-197 vector
  (`key=000102…0f`, `pt=00112233…ff`), in-guest assert
  `ct == 69c4e0d86a7b0430d8cdb78070b4c55a`, decrypt round-trip
  back to `pt`. `dec_ok` folds both the ct KAT and the
  round-trip. Prints `C61_AES err=%d ct=<32hex> dec_ok=%d`.
  C61 has no AES peripheral (`SOC_AES_SUPPORTED` absent in
  IDF v5.5.4 `soc_caps.h`), so this is the mbedtls software
  core (`MBEDTLS_AES_C` default y; `MBEDTLS_HARDWARE_AES`
  depends on `SOC_AES_SUPPORTED`) — no sdkconfig change needed.
- PSRAM probe comment updated for the two v2 flavours (print
  format unchanged).
- `sdkconfig.defaults`: `CONFIG_APP_PROJECT_VER` `c61-sec-1`
  → `c61-sec-2` (+ comment recording the AES/SPIRAM config
  rules). Committed file stays SPIRAM-off; see build diff.

Builds (`tools/build-c61-sec2.sh [stock|psram|all]`, IDF v5.5.4
`735507283…`, ninja -j2, scratch under `.tmp-vitest/projects/`,
each build dir deleted after its merge; disk gate abort
<3072 MiB free, re-checked per variant):

| Variant | Diff vs committed `sdkconfig.defaults` | App bin | Merged bin |
|---|---|---|---|
| stock | none (SPIRAM off; generated `sdkconfig` verified `CONFIG_SPIRAM` unset) | `c61-sec2.bin` 360064 B, sha256 `7d25e5ef98f8aabeed046fe757d259e558e67a402e5a963b66f5a08223fd6a51` | `c61-sec2-merged.bin` 425600 B, sha256 `cc07c39c362fe134cacf0b6c4dd6f0032af9e78c815601b4532f0ab5fe8ba6d6` |
| psram | scratch copy += `CONFIG_SPIRAM=y`, `CONFIG_SPIRAM_MODE_QUAD=y`, `CONFIG_SPIRAM_SPEED_40M=y` (the `components/esp_psram/esp32c61/Kconfig.spiram:1-38` defaults; generated `sdkconfig` verified `CONFIG_SPIRAM=y`) | `c61-sec2-psram.bin` 368608 B, sha256 `ffecec6af43c64ee07da5cf02065a7b44618909ead8cdd084c4c38ff8b7b3e98` | `c61-sec2-psram-merged.bin` 434144 B, sha256 `802a7fd719c5898e148dbbc669d12e3cc2e0899e253c55ccbdc3af56f16bae35` |

Merged offsets (both, from each `flasher_args.json`):
bootloader `0x0` (`1555eb19…f772f9e`), partition table `0x8000`
(`7f00b6c0…c820` — both identical to v1), app `0x10000`, mode
`dio`, freq `80m`, size `4MB`. Committed v1 bins untouched
(verified sha256 `d37c6b9e…d583ae` / `00c379a7…d0c96239f4`).

Native boots (fresh wt CLI build, jobs=2, scratch target;
`--chip c61 --boot rom --rom <FE>/public/firmware/
esp32c61_rev100_rom.elf` sha256 `c4ee94d3…c2e`; a copy of each
merged bin booted since `--flash-image` is written back):

(a) stock, no `--psram-mb` (`boot-v2-stock.log` beside this
README) — verbatim:

```
C61_HASH err=0 digest=ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad
C61_AES err=0 ct=69c4e0d86a7b0430d8cdb78070b4c55a dec_ok=1
C61_SHA_BARE err=0 digest=ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad busy0
C61_ECC_MULT done=1 polls=1 x0=0x47669978 y0=0x227873d1 conf=0x00000004
C61_ECC_MULT_X=7cf27b188d034f7e8a52380304b51ac3c08969e277f21b35a60b48fc47669978
C61_ECC_KEYGEN err=0 / C61_ECC_SIGN err=0 r0=05fa82e9 s0=36fb9782 / C61_ECC_SIGN_OK / C61_ECC_VERIFY err=0 / C61_ECC_VERIFY_OK
C61_FLASHENC err=0x0 cnt=0 enabled=0 ll_cnt=0 bare_cnt=0 bare_parity=0 raw30=0x00000000 raw34=0x00000000 raw38=0x00000000
C61_SECBOOT err=0x0 en=0 api=0 ll=0 bare26=0 field_bit=0 raw34=0x00000000
C61_ETM_TOGGLES count=0 level=0 alarm_cb=1
C61_PSRAM size=0 init=0 linked=0 ptr=0x0 pattern=0
SDIO6_INIT err=0x0 mode=packet queue=4 recv=256 / C61_SDIO_START err=0x0 / C61_SDIO_DEINIT done
C61_SDSPI_MOUNT err=0x103 card=0x0
C61_SLEEP_LIGHT_ENTER / C61_SLEEP_LIGHT_ARM err=0x0  (then E3 poll, stop pc=0x408064aa)
[emu] stop: Halted — 4800000000 insns in 69.0s wall = 69.5 Minsn/s; emulated 30.000s (4800000000 cycles); 0 exceptions, 61 interrupts
```

(b) psram variant with `--psram-mb 8` (`boot-v2-psram.log`) —
verbatim additions over (a):

```
I (43) esp_psram: Found 8MB PSRAM device
I (43) esp_psram: Speed: 40MHz
I (116) esp_psram: SPI SRAM memory test OK
I (126) esp_psram: Adding pool of 8192K of PSRAM memory to heap allocator
C61_AES err=0 ct=69c4e0d86a7b0430d8cdb78070b4c55a dec_ok=1
C61_PSRAM size=8388608 init=1 linked=1 ptr=0x420609bc pattern=1
C61_PSRAM_OK
[emu] stop: Halted — 4800000000 insns in 58.1s wall = 82.6 Minsn/s; emulated 30.000s (4800000000 cycles); 0 exceptions, 61 interrupts
```

All other stage tokens in (b) identical to (a) (SHA digests,
`C61_ECC_MULT_X`, FLASHENC `cnt=0`, SECBOOT `en=0`, ETM
`toggles count=0 alarm_cb=1`, SDIO pass, SDSPI `0x103`, sleep
enter/arm then E3 poll). 0 exceptions in both boots.

Gate timeline (honest; lane start 3829 MiB, load1 21.40,
PSI full avg10 0.00 — polled, never launched below 4096 MiB×2
+ PSI ≤2): stock build passed at 5183/8007 MiB (load1
17.26/15.85, PSI 0.04/0.14); psram build at 4672/6951 MiB
(load1 18.16/14.16, PSI 0.64/0.02); CLI build at 8055/6513 MiB
(load1 17.51/16.87, PSI 0.00/0.45); boot (a) at 4943/7739 MiB
(load1 15.81/11.11, PSI 0.00); boot (b) at 6523/7325 MiB
(load1 13.90/11.17, PSI 0.00). Load1 exceeded the ≤12 guidance
on the build gates (parallel lanes); per lane rule launches
proceeded on MemAvailable+PSI pass and are reported here.
Disk: 6843 MiB at stock-build start, 6379 MiB after it,
6182 MiB after the psram build (all >3072 MiB gate).

Logs sanitized before commit (ROM path home label →
`/home/alice/`): stock original sha256
`64c0e3f87b16198de6fd45a6b6c0ea8c47e610832d436ae2a49acf62554f71ce`
→ sanitized
`650d4a6f571d8af9a7e7b4a678cce1c78449bdbbdc0ef1fdd046f4a2619dcb56`;
psram original sha256
`ea8d55638cf905f3880950b9debf3de834801c7afb58a39f848e090b8db84361`
→ sanitized
`576e17ebf9f11d07498e3f77866e51ed9a9dac7c309d3bd1956a65c1bc2a4175`;
measured values unchanged.

FE hand-off (uncommitted copies in the FE checkout, left for
the main lane; `cmp`-identical to the engine merged bins):
`public/firmware/esp32c61-sec2-fixture.bin` =
`c61-sec2-merged.bin` sha256 `cc07c39c…ba6d6`;
`public/firmware/esp32c61-sec2-psram-fixture.bin` =
`c61-sec2-psram-merged.bin` sha256 `802a7fd7…bae35`.

FE cell recipes:
- AES·SHA·RSA row / efuse cells (stock bin): boot
  `esp32c61-sec2-fixture.bin` on the C61 machine and assert
  `C61_AES err=0 ct=69c4e0d86a7b0430d8cdb78070b4c55a dec_ok=1`;
  `C61_HASH`/`C61_SHA_BARE` digest `ba7816bf…20015ad`;
  `C61_ECC_MULT_X=7cf27b18…47669978`;
  `C61_ECC_SIGN_OK` + `C61_ECC_VERIFY_OK` (r/s vary);
  `C61_FLASHENC cnt=0`, `C61_SECBOOT en=0` unseeded.
- PSRAM cell (psram bin): boot
  `esp32c61-sec2-psram-fixture.bin` with the board `psramMb`
  attr set to `'8'`. Mechanism (verified in the FE tree):
  `src/worker/runners/esp32sc-runner.ts:4126-4128` parses
  `boardAttrs.psramMb` (finite, 0–16) over the chip config
  (`esp32c61` cfg `psramMb: 0` at `:240`); the PSRAM spec
  precedent is `tests/e2e/esp32sim-psram.spec.js:61-62`
  (`attrs: { psramMb: '4', … }`). Note the C5 cells in
  `tests/e2e/esp32sim-chips.spec.js` pass `attrs: {}` (no
  psram attr there) — the attr mechanism above is the one to
  use. Assert `C61_PSRAM size=8388608 init=1 linked=1
  pattern=1` + `C61_PSRAM_OK` + the AES token. Requires a wasm
  pin including the E6 fix (`93fa06df`) for the size to back
  real memory; the SPIRAM=y guest without backing aborts
  cleanly at startup (v1 E6 note).

v2 verification: both IDF builds green (above); native boots
(a)+(b) 0 exceptions with the verbatim tokens above; no
engine code changed in this lane (guest + build script +
bins + evidence only), so no cargo test/clippy run was needed
beyond the fresh CLI build (which rebuilt `esp32c61` clean;
the 10 cli unreachable-pattern warnings are the pre-existing
base-md ones noted under E6). Scratch lived only under this
worktree's `.tmp-vitest/` and is deleted at lane end.
