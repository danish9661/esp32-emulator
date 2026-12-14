# ESP32-S31 MPLL analog-master gate fix + Linux stretch re-run (2026-12-14)

Lane `agent/s31-mpll-stretch` on esp32sim `55a7958f` (worktree
`wt-esp32-s31mpll`). One rung advanced: ROM → SPL → FIT load → OpenSBI
entry → spin in OpenSBI `wait_for_coldboot`. **No OpenSBI banner, no
Linux claim.** Next rung is the privileged-profile port (below), not begun.

## The divergence and the fix (commit 187b4215)

In-tree: `esp32s31/src/soc.rs:1495-1498` ticked the MPLL with
`analog.master_enabled() && clocks.modem_on()`. sbc-emu (read-only
reference, `espressif/esp32s31/src/soc.rs:1012`) passes `true` with the
comment "the S31 MPLL is fully digital — no regi2c … that SPL calibrates
it on silicon without enabling either"; their `mpll.rs` is byte-identical
to ours (`diff` clean), only the call site differed.

SPL expectation (pinned sources): espressif/u-boot
`integration/v2024.07-esp32s31` @ `e5dff8d3` (pin in sbc-emu
`scripts/esp32s31-fixture.sh:19`), `board/espressif/esp32s31/spl_psram.c`
`psram_mpll_init`: PMU power-up (IMM tie-highs + `HP_ACTIVE 0x5DC00000`),
clear `MSPI_CAL_STOP`, write `MSPI_DIV` fb_div=24, then
`while (!(readl(ANA_PLL_CTRL0) & MSPI_CAL_END)) ;` — no modem-lpcon or
modem-clock enable anywhere in the function. SPL never enables the analog
master, so `MSPI_CAL_END` (engine: `mpll.done` bit 8 via
`clocks.rs:156` `0x174` read) never set and SPL polled forever.

IDF side: ESP-IDF v6.1 `fff9895c` `rtc_clk_mpll_configure`
(`components/esp_hw_support/port/esp32s31/rtc_clk.c`) wraps its call in
`ANALOG_CLOCK_ENABLE()` / `_regi2c_ctrl_ll_master_enable_clock(true)`
(`hal/regi2c_ctrl_ll.h`: `MODEM_LPCON.clk_conf.clk_i2c_mst_en` — engine
`analog.master_enabled()` = lpcon enable bit 2, `modem_lpcon.rs:12`).
IDF enables the master before every calibration, so removing the engine
gate does not change IDF-path timing; the gate was the IDF driver's
software discipline mistaken for a silicon prerequisite. PMU power
(`Mpll::set_power`, from `Power::mpll_enabled()` `bus.rs` PMU-write hook)
still gates advancement inside the model.

Fix shape: decouple in `mpll.rs` — drop the `analog_clock` parameter —
rather than sbc's literal `true` at the call site. `Analog::master_enabled`
(pub API, `pub mod analog`) is kept; only the tick gate is gone.

Tests: `mpll::tests` updated (renamed
`mpll_needs_power_and_elapsed_quanta_not_a_written_done_bit`; the
`advance(100, false)` gated-step assertion replaced — no such input
exists anymore) and a new soc-level test
`mpll_calibration_completes_without_analog_master_or_modem_clock`
replays the SPL sequence over MMIO (calibration start + fb_div with
master and modem gate off, PMU power-up, `ANA_PLL_CTRL0` bit 8) and
asserts no CAL_END unpowered, CAL_END after 16 quanta powered.

Verify (JOBS=2, shared `CARGO_TARGET_DIR`, Compiling paths checked to be
the worktree after one stale-fingerprint run against the main tree):

- `cargo test -p esp32s31 --lib mpll`: 7 passed (RAM avail 5219 MiB at
  build start, after a bounded recheck 4140 → 5239 MiB).
- `cargo test -p esp32s31 --lib`: **310 passed** (309 baseline + 1 new).
- `cargo clippy -p esp32s31 --all-targets -- -D warnings`: clean.

## Stretch re-run (verbatim serial in the two .log files)

Release CLI built from the worktree (`--release -p esp32sim`, RAM avail
5306 MiB at gate check). Image sha256-verified before boot:
`wt-esp32-ulpprobe/.tmp-vitest/s31linux/s31_full_flash.bin`
`8a1545c0…46cd5` (gz `90210bf8…d522b`, matches release pins); ROM main
`esp-roms/esp32s31_rev0_rom.elf` `a52ad751…ab87` ✓.

```sh
esp32sim --chip s31 --board coreboard1 --boot rom --rom <a52ad751 rom> \
  --flash-image <s31_full_flash.bin> --flash-mb 16 \
  --max-seconds 60 --timeout 180s --no-dump
```

Result: new line after `flash-qio: QE set failed, staying DIO`:

```
Trying to boot from NOR
```

then the 60 s emulated cap (19.2 G insns, 0 exceptions, 0 interrupts).
`Trying to boot from NOR` is printed by `boot_from_devices`
(u-boot `common/spl/spl.c:627`) **after** `spl_board_init()` returns
(`spl.c:715` vs `:747`), and `psram_init()` failure would have printed
`spl: psram_init failed` (board `spl.c:76-77`) — absent. So
`psram_mpll_init`'s `MSPI_CAL_END` poll completed and PSRAM init
finished; the one-liner hypothesis was correct.

## Next divergence (pinpointed, not fixed — Task 4 stop)

Samples at 0.5/1/2/4/5 s emulated all halt at `pc=0x2f000e04`,
`mtvec=0x2f000400`; `--profile` (2 s) shows a 4-instruction loop at
`0x2f000dfa/dfe/e00/e04`, 24.95 % each. That region is **OpenSBI
fw_dynamic** loaded by the SPL FIT loader (flash FIT at file offset
`0x100000`, external-data base `ALIGN(totalsize,4)=0x3b4`):
`opensbi` → load/entry `0x2f000000`, `uboot` → `0x50400000`,
`fdt-1` → `0x50300000`. Disassembly of fw_dynamic at the loop
(`div a5,a5,zero` = `cpu_relax()`, `include/sbi/riscv_barrier.h:46`):

```
lw   a5,0(a4)        ; a4 = 0x2f02100c (coldboot_done, BSS)
fence r,rw
bnez a5, exit
loop: div a5,a5,zero ; cpu_relax()
      lw a5,0(a4); fence r,rw; beqz a5,loop
```

This is OpenSBI `wait_for_coldboot()` (`lib/sbi/sbi_init.c:204-206`,
branch at rev `integration/v1.6-esp32s31`; sbc pin `5395e03`), called
from `init_warmboot` (`sbi_init.c:483`). It spins because no hart ever
became the coldboot hart: `sbi_init` requires
`next_mode_supported` for `scratch->next_mode`, fw_dynamic's default is
`PRV_S` (`firmware/fw_dynamic.S`: `_dynamic_next_mode: RISCV_PTR PRV_S`;
U-Boot's `jump_to_image_no_args` passes no fw_dynamic_info override),
and `misa_extension('S')` is false on esp32sim's core:
`Cpu::new_esp32s31()` reports `MISA_RV32IMAFC = 0x40001125`
(`riscv-rv32/src/state.rs:101,228-235`) — no S bit (18) or U bit (20),
and no S-mode CSR execution at all. Core1 executed 0 instructions, so
the lottery loss cannot be a race: core0 is simply ineligible, as would
core1 be. No OpenSBI banner prints because the banner comes from the
coldboot hart after `wake_coldboot_harts` (`sbi_init.c:259`).

### Next rung (stopped here per brief)

The privileged-profile port already costed by the previous lane
(sbc-emu's implementation is the reference scope, its
`docs/esp32s31.md` "How it is built"): `Cpu::privileged` in riscv-rv32 —
M/S/U modes, `medeleg`/`mideleg`, `sret`, `sfence.vma`, Sv32 MMU with
hardware A/D, `mcounteren`/`scounteren`, `time` CSR, illegal-instruction
traps for absent CSRs — plus CLIC S-mode sources/apertures in esp32s31.
Multi-day. A misa-S bit flip alone would be a half-land (OpenSBI would
coldboot, then trap on unimplemented S CSRs); not done. After the port,
the expected next stalls are the ones that port creates visibility for:
OpenSBI→U-Boot (S-mode) handoff, then CLIC S-mode systimer clockevent
for Linux.

## Reproduction

```sh
git -C sperte/esp32sim worktree add wt-esp32-s31mpll -b agent/s31-mpll-stretch md
# apply 187b4215, then:
TMPDIR=$PWD/.tmp-vitest CARGO_TARGET_DIR=<main>/target CARGO_BUILD_JOBS=2 \
  cargo test -p esp32s31 --lib
CARGO_BUILD_JOBS=2 cargo build --release -p esp32sim --bin esp32sim
timeout 300s <main>/target/release/esp32sim --chip s31 --board coreboard1 \
  --boot rom --rom <main>/.tmp-vitest/esp-roms/esp32s31_rev0_rom.elf \
  --flash-image <ulpprobe scratch>/s31_full_flash.bin --flash-mb 16 \
  --max-seconds 60 --timeout 180s --no-dump
# --profile --max-seconds 2 gives the PC histogram quoted above.
```

Paths in the committed logs are normalized (`/home/alice`) per
`docs/evidence/README.md`; hashes and counts are untouched.
