# ESP32-S31 privileged (M/S/U + Sv32) profile: OpenSBI coldboot → Linux shell (2026-12-14)

Lane `agent/riscv-priv-profile` on esp32sim `db5d229a` (worktree
`wt-esp32-priv`). Opt-in privileged profile in `riscv-rv32`, enabled only
for ESP32-S31 (`Cpu::privileged` from `Cpu::new_esp32s31`). With the
profile off every existing chip is byte-identical (goldens below).
Design ported from the sibling sbc-emu emulator (read-only reference,
its `docs/esp32s31.md` "How it is built"), re-verified piece by piece
against the RISC-V privileged spec and ESP-IDF v5.5.4 headers, and
adapted to this tree where the two have diverged (no `vec_always` or
JIT-stats regression, no debugger-watch fields, no translated-JIT:
blocks run only where fetch is untranslated, compiled regions are
never entered with the profile on).

## Rungs (one commit each)

- `a5b77b0e` R1 CSR/privilege skeleton: `priv_mode` (M/S/U), mstatus
  MPP/SPP/SPIE/MPIE (+MPRV/SUM/MXR/TVM/TW/TSR), medeleg/mideleg,
  scause/sepc/stval/sscratch/satp storage, `sret`/`mret` semantics,
  delegation-aware trap entry, S31-absent CSR illegality (OpenSBI
  feature probing: `sbi_hart.c hart_detect_features`, OpenSBI
  integration/v1.6-esp32s31 @ 5395e03, the sbc-emu pin), `misa` S|U
  only here. Bit positions: ESP-IDF v5.5.4
  `riscv/include/riscv/encoding.h:33-74` (mstatus/sstatus),
  `:158-167` (satp32 MODE/ASID/PPN). Privileged ISA: Machine/Supervisor
  CSRs, Trap Delegation, `mret`/`sret`, counters (`mcounteren`).
- `8e2d0a7f` R2 Sv32 (`mmu.rs`, landed in R1 as the TLB type): satp
  MODE=1, 2-level walk, 4 KiB + 4 MiB pages, hardware A/D update,
  page-fault causes 12/13/15 with `xtval`=VA, SUM/MXR/MPRV.
  `sfence.vma`/`satp` writes flush the whole TLB (ASIDLEN=0, so a
  full flush is the exact ASID-less semantics). Fetch/load/store and
  FLW/FSW translate; PIE 128-bit accesses still go physical (same
  gap as the reference; not reached by this boot).
- `8d87be22` R3 Interrupts: `mideleg` S bits (SSIP/STIP/SEIP = 0x222)
  in `mip`; `sie`/`sip` inactive in CLIC mode — S accesses trap to M
  and OpenSBI emulates them (`sbi_emulate_csr.c`, CONFIG_SMCLIC).
  CLIC S-mode: `ClicCore::smode` (S31 only), `candidate_s`, attr
  mode 01; `pack()` presents M candidate else S candidate with
  `CLIC_IRQ_SMODE`. Bit 17 of the presented candidate is per-profile:
  SMODE when privileged (S31 presents external lines only), INTERNAL
  (core-local ID) otherwise (C5) — decode sites never see both.
  S apertures 0x10a00000 (own hart) / 0x10a10000 (other hart) alias
  the one CLIC bank (esp32s31.dts, integration/v6.18-esp32s31).
  `sintthresh` stays 0 in firmware runs (nothing guest-writable
  models it); the level/threshold gate is unit-tested directly.
- `a6dc6113` clippy fixes for the above.
- R4 (this evidence): stretch re-boot past `wait_for_coldboot`.
- R5: profile-off regression (below).

## Stretch boot (verbatim serial in the two .log files)

Release CLI built from this worktree (3m50s, JOBS=2, shared target
dir; Compiling paths verified as this worktree). Inputs sha256-pinned
before boot, matching the s31-mpll-stretch evidence:
ROM `esp32s31_rev0_rom.elf` `a52ad751…ab87`, flash
`s31_full_flash.bin` `8a1545c0…46cd5` (wt-esp32-ulpprobe scratch).

```sh
esp32sim --chip s31 --board coreboard1 --boot rom --rom <rom> \
  --flash-image <s31_full_flash.bin> --flash-mb 16 \
  --max-seconds 180 --timeout 600s --no-dump
```

Result: `OpenSBI: ESP32-S31 firmware active` (the coldboot hart now
exists: `misa` carries S), U-Boot 2024.07 in S mode, Linux 6.18
(`Booting Linux on hartid 0`, `SBI specification v2.0 detected`,
TIME/IPI/RFENCE/SRST/DBCN/HSM detected), cramfs root mounted,
`/sbin/init` run, root shell prompt `~ #` printed. Stop line:
`core0 57600000000 + core1 56939171584 insns in 369.0s wall`
(emulated 180.000s cap; 800 exceptions, 104671 interrupts).

Shell input proof (second bounded run, `--max-seconds 20`,
`--inject-on '~ #' --inject 'uname -a\n'`):

```
~ # uname -a
Linux esp32s31 6.18.0 #1 SMP Wed Nov 18 17:57:31 UTC 2026 riscv32 GNU/Linux
```

Next divergences visible in the logs (not fixed here, none blocking
the shell): U-Boot `ERROR: reserving fdt memory region failed
(addr=2f030000 size=40000 flags=4)` (boots on regardless); DWC2 USB
host probes with no PHY behind it; SD/MMC polls unanswered
(7200/7800 commands unanswered in run 1); 35 unmodelled peripheral
registers used as storage (listed in the log tail).

## Profile-off regression (R5)

All with JOBS=2, shared `CARGO_TARGET_DIR`, TMPDIR in this worktree.
RAM avail at each build start was checked ≥5120 MiB except one early
clippy invocation noted below.

- `cargo test -p riscv-rv32 --lib`: 27 passed (incl. 10 new:
  mret/sret round-trip, delegation routing, profile-off identity,
  CSR legality, Sv32 translation/faults/A-D/MPRV/MXR, S-mode CLIC
  claim/threshold/complete).
- `cargo test -p esp32s31 --lib`: 311 passed (310 baseline + 1 pack).
- `cargo test -p esp-periph --lib clic`: 2 passed (new).
- `cargo test -p esp32c6 -p esp32c3 -p esp32c5 -p esp32h2 -p esp32p4
  -p esp32s3 --lib`: 73/108/98/85/65/182 passed, 1 ignored.
- Goldens (release, `--include-ignored`): `hello_world_c6`,
  `hello_world_c6_reboot`, `classic_reset_clock_and_flash_size`
  passed unmodified (console text and instruction counts).
- `cargo test --release -p esp32s31 --test hello_golden
  idf61_hello_world_prints_from_mask_rom_spi_boot -- --include-ignored`:
  passed (IDF v6.1 hello under the privileged profile, M-mode path).
- `cargo clippy -p riscv-rv32 -p esp-periph -p esp32s31 --all-targets
  -- -D warnings`: clean.

Deviation: the first clippy run (which failed on the derivable-Default
lint fixed in `a6dc6113`) started at 4186 MiB avail, below the 5120 MiB
gate; every later cargo step re-checked the gate. Browser lanes held
avail mostly in the 4100–5100 MiB band for the first hours; builds ran
in the ≥5120 windows that opened.

## Reproduction

```sh
git -C sperte/esp32sim worktree add wt-esp32-priv -b agent/riscv-priv-profile md
# apply a5b77b0e..a6dc6113, then:
TMPDIR=$PWD/.tmp-vitest CARGO_TARGET_DIR=<main>/target CARGO_BUILD_JOBS=2 \
  cargo test -p riscv-rv32 --lib && cargo test -p esp32s31 --lib
CARGO_BUILD_JOBS=2 cargo build --release -p esp32sim --bins
timeout 650 <main>/target/release/esp32sim --chip s31 --board coreboard1 \
  --boot rom --rom <esp32s31_rev0_rom.elf> \
  --flash-image <s31_full_flash.bin> --flash-mb 16 \
  --max-seconds 180 --timeout 600s --no-dump
```

Paths in the committed logs are normalized (`/home/alice`) per
`docs/evidence/README.md`; hashes and counts untouched. Two
email-shaped fragments in otherwise verbatim kernel lines are
redacted (the only redactions): the compiler banner's build-host
fragment `br@<build-host>` and a copyright line's public author
address written as `giometti at linux.it`. `node
tools/check-evidence-privacy.mjs` passes on the committed tree.
