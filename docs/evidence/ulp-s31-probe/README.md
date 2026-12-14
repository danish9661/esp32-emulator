# ULP firmware path + S31 IDF v6.1 feasibility probe (2026-12-14)

Probe lane `agent/ulp-s31-probe` on esp32sim `56536022`. No engine behaviour
changed; `esp32 --lib` untouched-green (330 passed, JOBS=2, shared target,
TMPDIR=<worktree>/.tmp-vitest). Resource gates at build starts: disk 9.5-11G
free (≥6G), RAM available 4.7-9.2G (≥4096MiB; two bounded builds started at
2.4-3.2G when sibling lanes spiked — ninja/cargo were `-j2`/`JOBS=2`).

| Item | Verdict |
|---|---|
| A classic ULP FSM (esp32) | **BUILT + boots; ULP self-loads and runs; wake BLOCKED by RDY_FOR_WAKEUP seam** (below) |
| A3 RISC-V LP core (S3/C6) | Assess-only: guest-self-load format matches engine; no build attempted |
| B S31 IDF v6.1 build | **Recipe-only BLOCKED-build**: no local v6.1 tree/tools; estimated download >700MB gate |
| B sbc-emu Linux image stretch | **Fetched + booted to SPL banner; stalls pre-OpenSBI** (divergences below) |
| C native `ulp_boot` test | Skipped per brief (A did not reach wake); test described in §C |

## A. Classic ESP32 ULP FSM — built, self-loads, runs once; wake seam

### Engine load expectation (grep before building)

There is **no host-side ULP binary loader** in esp32sim, and none is needed:
the IDF build embeds the ULP program in the *app* image and the **guest**
`ulp_load_binary()` copies it to RTC slow memory (esp32/src/ulp.rs, esp32/src/bus.rs
`rtc_slow` at HP 0x5000_0000, 0x2000 bytes). IDF v5.5.4
`components/ulp/ulp_fsm/ulp.c:125-165`: header `ulp_binary_header_t`
{magic 0x00706c75, text_offset, text_size, data_size, bss_size}, memcpy
text+data to RTC_SLOW_MEM+load_addr, memset bss 0. `ulp_run(entry)` ESP32 branch
sets SENS PC_INIT=(entry−RTC_SLOW_MEM), clears FORCE_START_TOP, sets
RTC_CNTL STATE0.SLP_TIMER_EN (bit24), WAKEUP_FORCE_EN per sleep config.

### Build (smallest observable stock example)

IDF v5.5.4 `examples/system/ulp/ulp_fsm/` has only `ulp` (pulse counter — needs
GPIO0 edges to wake, unobservable headless) and `ulp_adc` (ADC ch6 reads 0 <
low_thr 1500 ⇒ ULP wakes every cycle). Built `ulp_adc` for esp32:

```sh
cp -R ~/esp-idf-v5.5.4/examples/system/ulp/ulp_fsm/ulp_adc <scratch>/ulp_adc
# tool gap found: esp32ulp-elf-as absent from ~/.espressif/tools (xtensa/riscv gcc 14.2.0 present)
curl -fsSL -o esp32ulp-elf.tar.gz https://github.com/espressif/binutils-gdb/releases/download/esp32ulp-elf-2.38_20240113/esp32ulp-elf-2.38_20240113-linux-amd64.tar.gz  # 11,138,071 bytes
tar -xzf esp32ulp-elf.tar.gz
export PATH=<scratch>/tools/esp32ulp-elf/bin:$HOME/.espressif/tools/xtensa-esp-elf/esp-14.2.0_20260121/xtensa-esp-elf/bin:$PATH
. ~/esp-idf-v5.5.4/export.sh
cd <scratch>/ulp_adc && idf.py set-target esp32 && ninja -j2 -C build   # 620/620, exit 0
```

Outputs: `ulp_adc_example.bin` 152K, `bootloader.bin` 24K (0x5f20),
`partition-table.bin` 3.0K, `ulp_main.bin` **124 bytes**: magic `0x706c75`,
text_offset=12, text_size=112 (28 insns), data_size=0, bss_size=16.
ulp_main.sym: entry=0x0, low_thr=0x70, high_thr=0x74, sample_counter=0x78,
last_result=0x7c. Format matches the engine exactly — no loader gap.

### Boot evidence (CLI, verbatim; full log `ulp_adc-cli-boot.log`)

```
esp32sim --chip esp32 --boot rom --bootloader .../bootloader.bin \
  --ptable .../partition-table.bin --app .../ulp_adc_example.bin \
  --elf .../ulp_adc_example.elf --max-seconds 120 --timeout 150s --no-dump
ets Jul 29 2019 12:21:46
rst:0x1 (POWERON_RESET),boot:0x13 (SPI_FAST_FLASH_BOOT)
...
Not ULP wakeup
Entering deep sleep
[emu] stop: Halted   (120.000s emulated, never woke)
```

Native diagnostic (dual-core `run()` chunk loop mirroring
`esp_soc::usb_host::run_machine_until`, RTC-slow reads; log `ulp_boot-diag.log`):

```
chunk 0 stop=Halted reset_cause=0x1 wake=0x100000 state0=0x80200000
  sample_counter=6488065 (low16=1) last_result=25362432 (low16=0) low_thr=1500 high_thr=2000
chunk 1..29 identical (frozen)
```

So the guest **did** self-load (thresholds present in RTC slow memory), the ULP
**ran exactly once** (sample_counter low16 0→1; ADC result low16=0 stored), then
froze with STATE0=0x80200000 (SLEEP_EN|WAKEUP_FORCE_EN set, **SLP_TIMER_EN
clear**) and WAKEUP_ENA ULP bit set (0x38=0x100000), cause never latched.

### Pinpointed seam (not a loader gap)

`adc.S` wake_up path: `READ_RTC_FIELD(LOW_POWER_ST, RDY_FOR_WAKEUP)`; if 0 →
exit/halt (timer stays enabled, retry next period); else `wake`, clear
SLP_TIMER_EN, halt. Engine `ulp.rs:503-509` runs the first slice **immediately
on the SLP_TIMER_EN rising edge** — while the HP core is still awake between
`ulp_run()` and `esp_deep_sleep_start()`. Engine composes
`RDY_FOR_WAKEUP=1` always (ulp.rs module doc: deliberate, to avoid
budget-trapping `wake_up.S`-shape poll loops in tick-atomic slices). Result:
first slice sees RDY=1 awake → WAKE dropped by `sleep.rs ulp_wake` (`!deep_sleep`
early return) → WR_REG clears SLP_TIMER_EN → Disabled forever → deadlock above.

Sourced silicon semantics (IDF ulp_instruction_set.rst:1149): "If WAKE
instruction is executed while RTC_CNTL_RDY_FOR_WAKEUP is zero, it has no
effect"; example 1 there is the adc.S shape (retry until RDY, WAKE, clear
timer). On silicon RDY=0 during the awake first run, so adc.S takes the exit
path and retries after the sleep period, by when the chip is asleep.

Fix shape for the main lane (NOT done here — behaviour change, contradicts the
documented always-1 choice and its frozen test
`low_power_st_main_state_in_idle_tracks_sleep` asserting RDY=1 awake):
window RDY_FOR_WAKEUP (0 while awake; 1 in deep sleep after MIN_SLP_VAL from
sleep entry — entry tick already tracked in ulp.rs `sleep_entry_slow`), plus
RDY-poll handling so `wake_up.S` spins suspend instead of budget-trapping
(e.g. treat a slice that only polls RDY/MAIN_STATE_IN_IDLE as Delayed until
the window opens). Either that, or defer the first timer-edge run by
SENS_SLEEP_CYCLES[cycle_sel] ticks — but that changes frozen edge semantics
(unit tests assert immediate run) and the defensive RDY/IDLE poll in
wake_up.S exists precisely because a first run while awake is legal.

Minor observation: HP reads of ULP-stored words show garbage high halves
(sample_counter 0x00630001, last_result 0x01830000; low halves correct, guest
masks &0xffff). Classic ST halfword store vs engine full-word compose —
worth a look when the RDY seam is fixed; not wake-blocking.

### A3. RISC-V LP core (S3/C6) — assess only

Engine (esp32s3/src/ulp_riscv.rs): same guest-self-load shape —
`ulp_riscv_load_binary` memcpy to RTC slow memory (HP 0x5000_0000), LP reset
PC = LP 0 (ulp_riscv.ld ORIGIN 0, ENTRY(reset_vector)); hart starts on
SLP_TIMER_EN rising edge / COCPU_SEL fall / FORCE_START_TOP|START_TOP edge
with COCPU_DONE_FORCE=1, COCPU_SEL=0; LP clock 17.5MHz; LP reg window
0x8000..0xa000 → HP RTC_CNTL 0x60008000. IDF examples:
`examples/system/ulp/ulp_riscv/*` (S3/S2) and `examples/system/ulp/lp_core/*`
(S3/C6/P4, needs riscv32-esp-elf-gcc — present locally, 14.2.0). No exotic
tool (no esp32ulp-elf needed). Not built: brief allows build only if classic
A succeeded quickly; A stopped at the wake seam. Same RDY-class risk does not
apply (LP hart is a real RV32 hart; its wake path is DONE_FORCE+timer, no
RDY poll), so an S3 `ulp_riscv/gpio` or lp_core hello is the recommended next
probe. S31 LP exists engine-side (esp32s31 sleep.rs LP hart at
LP_CORE_BOOT_ADDR) but has no firmware path until §B.

## B. S31 IDF v6.1 feasibility

### Local inventory (all absent, verified)

- No IDF v6.1 tree: only `~/esp-idf-v5.5.4` (components/soc has no esp32s31
  dir; `grep -c s31` = 0; no S31 soc_caps anywhere).
- Arduino-esp32 3.3.10: `grep -ci s31 boards.txt` = **0**; tools/sdk libs are
  esp32/s2/s3/c2/c3/c5/c6/h2/p4 only — no esp32s31-libs. (FE lane note confirmed.)
- esp-rom-elfs local (20241011) has no s31 ELF; the 20260528
  `esp32s31_rev0_rom.elf` (sha a52ad751…ab87) exists in the main lane scratch
  and matches the pin in docs/esp32s31.md.
- Network: **available** (github.com 200; `git ls-remote` shows tag v6.1 =
  fff9895c82d744c7237be8847347bdd1b07c6643, same commit as
  `tools/fetch-s31-firmware.sh` IDF_COMMIT).

### Recipe (already in tree; build not attempted — size gate)

`tools/fetch-s31-firmware.sh` is the exact recipe: IDF v6.1 @fff9895c,
`idf.py --preview set-target esp32s31`, examples get-started/hello_world
(+`tools/s31-hello/sdkconfig.defaults`, reproducible pin), c6-wifi-station,
mosaico-board, wifi-softap. Flash offsets (esp32s31/tests/hello_golden.rs):
bootloader **0x2000**, ptable **0x8000**, app **0x10000**; hello sizes
22160/3072/156848 bytes with pinned SHA-256s in the script. Minimal new cell:
hello_world with a GPIO/I2C blink main (copy hello set, swap app) →
NOTICE-pattern fixedbin under web/wasm/fw/public (app ~157KB > 64KB ⇒
hosted/remote or accept the size, per FE lane rules).

Size estimate → **BLOCKED-build (>700MB total-download gate)**: local IDF
v5.5.4 tree measures 3.6G on disk; a shallow v6.1 clone is ~1-2G download
(23 submodules) and riscv32-esp-elf tools alone are 2.0G installed
(~0.7G download) — combined comfortably over the 700MB cap, before disk for
both trees (9.8G free at probe time, other lanes active). Time est. (for a
dedicated run): shallow clone 5-15 min, install esp32s31 tools 10-20 min,
hello build -j2 ~5-10 min, golden boot seconds.

### sbc-emu cross-reference (sibling: sperte/sbc-emu, verified Linux boot)

Their esp32s31 crate is esp32sim @d043ff1d + Linux changes
(docs/esp32s31.md). Diffed against this tree (56536022, newer):

| Area | sbc-emu | esp32sim tip | Divergence? |
|---|---|---|---|
| Reset plain trigger (OpenSBI SRST `writel(BIT(20))`) | `reset.rs`: `value==SW_RESET` fast path requests Software reset, cited to OpenSBI esp32s31.c | `reset.rs:44` mask check **rejects** plain SW_RESET with Fault::Prohibited | **YES — concrete.** Linux `reboot` via SBI SRST would fault here. Candidate 2-line fix (sbc version above) for main lane |
| CLIC S-mode sources | `ClicCore{smode:true}`, `candidate_s()` fallback, `CLIC_IRQ_SMODE` in riscv-rv32 exec/block | No smode anywhere (esp-periph clic, riscv-rv32, S31 interrupts pack M-mode `candidate()` only) | **YES.** S-mode systimer clockevent (Linux) unpresentable; IDF M-mode firmware unaffected |
| Board preset | `BoardInputs::function_coreboard_1()` (16MiB NOR + 16MiB PSRAM, MR2 reports 16MiB to SPL) | Only hello_w25q16 / mosaico_gd25q128 presets | **YES** (preset exists there, absent here) |
| MPLL analog-master gate | docs claim bypass | clocks.rs + mpll.rs **byte-identical** to sbc's | No (already matches) |
| core_control.rs | — | identical + one extra unit test | No |
| DW MMC host | absent | sdmmc.rs exists here (IDF path); both no Linux claim | n/a |

### Stretch boot of the published Linux image (scratch only, not committed)

Download (network ✓, disk 9.8G ✓): release `esp32s31-linux-1` asset
`s31_full_flash.bin.gz` 5.6MB → sha256
90210bf84f6f66760bde41a34f94efb05b2da4170bc34c3e9971680fa6dd522b (matches
release note) → gunzip 16,080,896 bytes, sha256
8a1545c0943c1bbb5f43028fa0ab81c4fc611a6e1c600267b33b5e7a97246cd5 (matches).
Booted: `esp32sim --chip s31 --board none --boot rom --rom <20260528 s31 rom>
--flash-image s31_full_flash.bin --flash-mb 16 --max-seconds 60 --timeout 240s`.
Verbatim (full log `s31-linux-stretch-boot.log`):

```
ESP-ROM:esp32s31-20251218
rst:0x1 (POWERON),boot:0x10 (SPI_FAST_FLASH_BOOT)
load:0x2f040000,len:0x9444
entry 0x2f040000
U-Boot SPL 2024.07 (Nov 18 2026 - 17:56:13 +0000)
ESP32-S31 SPL active
flash-qio: QE set failed, staying DIO
[emu] --timeout: wall-clock ran out at t=36.955s
core0 11825512448 + core1 0 insns; 0 exceptions, 0 interrupts
```

Chain reaches **ROM → SPL banner**, then spins after the QE-fail line with
zero interrupts delivered and hart1 never started (expected pre-OpenSBI).
Likely SPL next waits on PSRAM/MSPI calibration or a systimer interrupt;
esp32sim lacks the function_coreboard_1 PSRAM-MR2 preset (above) and S-mode
CLIC. No Linux/SBI claim. Divergence list above is that deliverable.

### Route comparison for esp32sim S31 browser cells

| Route | Download | Build | Reaches in esp32sim today | Effort to useful cell |
|---|---|---|---|---|
| IDF v6.1 hello/gpio/i2c (FIXEDBIN NOTICE) | ~1-2G clone + tools (over 700MB gate) | idf.py -j2 ~10 min | Already proven by committed goldens (hello/wifi/softap/mosaico) | New app = swap main, rebuild, NOTICE+JSON cell. Cheapest *correct* path; needs a one-time v6.1 tree on a machine with disk |
| sbc-emu Linux image | 5.6MB (16MB unpacked) | none | ROM→SPL only (stalls above) | Needs reset-plain-trigger + CLIC-S + coreboard preset + SPL-wait fix first — research project, not a cell |

## C. Native test — described, not committed (A stopped at wake seam)

`esp32/tests/ulp_boot.rs` was written and run as the diagnostic (dual-core
`m.run()` chunk loop; `run_until_cycle` is core0-only and stalls this
dual-core build). Shape for when the RDY seam is fixed — external_ +
`#[ignore]` per AGENTS.md, env-path build (app 152KB > 64KB committed-binary
cap, so no web/wasm/fw/public copy):

```rust
#[test]
#[ignore = "needs a build of IDF v5.5.4 examples/system/ulp/ulp_fsm/ulp_adc for esp32: set ULP_ADC_BUILD to its build directory"]
fn external_ulp_adc_boot_wakes_from_deep_sleep() {
    let dir = PathBuf::from(std::env::var_os("ULP_ADC_BUILD").expect(/* … */));
    let rom = std::fs::read(esp_soc::rom::require("esp32_rev300_rom.elf")).unwrap();
    let mut m = esp32::machine([0; 6], 4 << 20);
    m.console.capture = true;
    m.load_rom(&rom).unwrap();
    for (off, f) in [(0x1000, "bootloader/bootloader.bin"),
                     (0x8000, "partition_table/partition-table.bin"),
                     (0x10000, "ulp_adc_example.bin")] {
        m.write_flash(off, &std::fs::read(dir.join(f)).unwrap()).unwrap();
    }
    m.boot_rom();
    // loop: m.max_cycles = (chunk+1)*2*240M; m.run(2e9); drain console;
    // on Stop::SwReset print RTC slow markers then m.reboot() (mirrors CLI).
    // assert console contains "Deep sleep wakeup" and "was below threshold";
    // sample_counter (RTC slow +0x78, &0xffff) >= 1, last_result (+0x7c) == 0.
}
```

Run today it fails at the assert with the frozen chunk table in §A — that
failure *is* the regression test for the RDY fix.

## Verification

- IDF ULP-ADC build: ninja -j2 exit 0 (620/620); ulp_main.bin header checked.
- CLI boot + native diagnostic: §A logs (committed alongside).
- `cargo test --release -p esp32 --lib` (JOBS=2, shared target): **330 passed**.
- S31 stretch boot: §B log; image hashes match release pins; ROM sha matches
  a52ad751…ab87.
- No tracked engine files modified (git status: only this evidence dir added;
  scratch .tmp-vitest/ untracked).
