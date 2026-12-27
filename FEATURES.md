# What esp32sim Emulates

This page lists what the esp32sim engine emulates on each chip and what is
not emulated yet. The engine runs natively (CLI harness) and as WebAssembly
in the browser (`esp32sim-bridge.wasm`, consumed by the OpenHW Studio
frontend through `esp32sc-runner`). Board/host bridges, virtual parts and
the unified gateway between them are described in the frontend repo.

## Support matrix

✅ works (browser-cell evidence named below) · ⏳ modelled in the engine, no
browser cell yet · <span style="color:red">✗</span> on this silicon but **not emulated** ·
N/A not on this silicon

| | ESP32 | S3 | C3 | C6 | C61 | CAM | C5 | S31 | P4 | H2 |
|---|:---:|:---:|:---:|:---:|:---:|:---:|:---:|:---:|:---:|:---:|
| **Wireless and network** |  |  |  |  |  |  |  |  |
| CPU boot (mask ROM → bootloader → app) | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| Wi-Fi (2.4 GHz) | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | N/A | N/A |
| Bluetooth LE | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | N/A | ✅ |
| Bluetooth Classic (BR/EDR) | ✅ | N/A | N/A | N/A | N/A | ✅ | N/A | ✅ | N/A | N/A |
| Thread / 802.15.4 | N/A | N/A | N/A | ✅ | N/A | N/A | ✅ | ✅ | N/A | ✅ |
| Zigbee (802.15.4 app layer) | N/A | N/A | N/A | ✅ | N/A | N/A | ✅ | ✅ | N/A | ✅ |
| ESP-NOW | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | N/A | N/A |
| Ethernet | ✅ | N/A | N/A | N/A | N/A | ✅ | N/A | ✅ | ✅ | N/A |
| **Buses and storage** |  |  |  |  |  |  |  |  |
| UART · GPIO · timers · watchdogs | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| I2C master (bridge slaves + regfiles) | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| SPI master | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| Bridge SPI slaves (MFRC522/NRF24/CC1101/MCP3008) | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| SD card over SPI | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| SDMMC host | ✅ | ✅ | N/A | N/A | N/A | ✅ | N/A | ✅ | ✅ | N/A |
| SDIO slave/host | ✅ | N/A | N/A | ✅ | ✅ | ✅ | ✅ | N/A | N/A | N/A |
| PARLIO | N/A | N/A | N/A | ✅ | N/A | N/A | ✅ | ✅ | N/A | N/A |
| USB Serial/JTAG | N/A | ✅ | ✅ | ✅ | ✅ | N/A | ✅ | ✅ | ✅ | ✅ |
| USB-OTG (device) | N/A | ✅ | N/A | N/A | N/A | N/A | N/A | ✅ | ✅ | N/A |
| USB host | N/A | ✅ | N/A | N/A | N/A | N/A | N/A | ✅ | ✅ | N/A |
| **Timing and analog** |  |  |  |  |  |  |  |  |
| LEDC (PWM) | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| RMT TX → NeoPixel replay | ✅ | ✅ | ✅ | ✅ | N/A | ✅ | ✅ | ✅ | ✅ | ✅ |
| RMT RX (guest receive peripheral) | ✅ | ✅ | ✅ | ✅ | N/A | ✅ | ✅ | ✅ | ✅ | ✅ |
| PCNT | ✅ | ✅ | N/A | ✅ | N/A | ✅ | ✅ | ✅ | ✅ | ✅ |
| MCPWM | ✅ | ✅ | N/A | ✅ | N/A | ✅ | ✅ | ✅ | ✅ | ✅ |
| I2S TX capture | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| I2S RX stimulus (host→guest) | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| ADC one-shot | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| ADC continuous | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| DAC | ✅ | N/A | N/A | N/A | N/A | ✅ | N/A | ✅ | N/A | N/A |
| Temperature sensor | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| Touch sensor | ✅ | ✅ | N/A | N/A | N/A | ✅ | N/A | ✅ | N/A | N/A |
| TWAI (CAN) | ✅ | ✅ | ✅ | ✅ | N/A | ✅ | ✅ | ✅ | ✅ | ✅ |
| **Display and camera** |  |  |  |  |  |  |  |  |
| Camera (DVP) | N/A | ✅ | N/A | N/A | N/A | ✅ | N/A | ✅ | N/A | N/A |
| LCD (i80, RGB) | N/A | ✅ | N/A | N/A | N/A | N/A | N/A | ✅ | ✅ | N/A |
| **Security** |  |  |  |  |  |  |  |  |
| AES · SHA · RSA | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| Flash encryption | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| Secure Boot (V1/V2) | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| ETM (event task matrix) | N/A | N/A | N/A | ✅ | ✅ | N/A | ✅ | ✅ | ✅ | ✅ |
| **Memory and low power** |  |  |  |  |  |  |  |  |
| PSRAM | ✅ | ✅ | N/A | N/A | ✅ | ✅ | ✅ | ✅ | ✅ | N/A |
| Sleep (light/deep, timer wake) | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| LP / ULP core | ✅ | ✅ | N/A | ✅ | N/A | ✅ | ✅ | ✅ | ✅ | N/A |
| Speed @1× throttle (realtime achieved) | 12.0 (1.00×) | 14.5 (1.00×) | 563 (1.00×) | 469 (1.00×) | 560 (1.00×) | 4.9 (1.00×) | 521 (1.00×) | 696 (1.00×) | 1517 (1.00×) | 787 (1.00×) |
| Speed @2× throttle (realtime achieved) | 8.0 (2.01×) | 9.5 (2.01×) | 669 (2.00×) | 661 (2.00×) | 721 (2.00×) | 8.0 (2.01×) | 1319 (2.00×) | 696 (1.08×) | 2257 (2.00×) | 970 (2.00×) |
| Speed uncapped (flat-out capability) | 14.5 (22.99×) | 12.7 (7.55×) | 1135 (7.04×) | 798 (4.95×) | 886 (5.51×) | 5.3 (7.66×) | 960 (3.98×) | 719 (1.12×) | 2912 (4.01×) | 1044 (10.36×) |
| Busy MIPS @1× (delivered, busy workload) | 13.8 (1.00×) | 20.5 (1.00×) | 563 (1.00×) | 469 (1.00×) | 560 (1.00×) | 11.1 (1.00×) | 521 (1.00×) | 4304 (0.98×) | 1838 (0.97×) | 787 (1.00×) |
| Busy MIPS uncapped (host peak) | 26.1 (33.67×) | 41.5 (58.82×) | 1135 (7.04×) | 798 (4.95×) | 886 (5.51×) | 15.7 (21.10×) | 960 (3.98×) | 5362 (8.29×) | 2062 (2.85×) | 1044 (10.36×) |

The former SC column (`openhw-esp32sc` board type) was removed on
2026-12-15: SC boots the same classic silicon through the same engine and
bridge as ESP32 (family `openhw-esp32sc` in
`tests/e2e/esp32sim-chips.spec.js`, runner `esp32sc-runner`), and its column
was cell-identical to ESP32 on all 41 rows, so its cells are folded into the
ESP32 column above. The board type remains in the frontend for existing
circuits. CAM is the classic-based camera board and keeps its own column:
it shares the classic silicon and engine paths (N/A and red-✗ cells mirror
ESP32), and ✅/⏳ differences between ESP32 and CAM are board-level browser
evidence only (CAM additionally has the camera board path, hence
Camera ✅). Silicon presence is audited against IDF v5.5.4
`soc_caps.h` per chip (S31: the ESP32-S31 datasheet feature list); a red ✗
means the chip has the feature and this engine does not model it (yet).
Named partials behind cells: S31 AES·SHA·RSA is ⏳ for AES/SHA only (RSA
accelerator not modelled); S31 BLE is ⏳ for the shared-session mount only (guest transport unsourced on
both halves: no BT modem register map in TRM/IDF/QEMU, and the guest stack is
a closed BTDM binary; evidence in `esp32s31/src/ble.rs`); S3 and S31
SDIO slave are N/A (documented-unsupported; S3 reclassified from red ✗
2026-12-16): Espressif states S3 SDIO is master-only (esp-hosted#370;
chip-series comparison marks slave unsupported) with no SLC register map
in IDF v5.5.4/v6.x, TRM, ROM, QEMU or PACs across four passes (the
SLCHOST base is the host-mode block; evidence in `esp-periph/src/sdio.rs`);
the S31
datasheet lists an SD/MMC host but no SDIO slave interface. C5 has no ✅
cells yet: no browser-cell evidence exists for C5 in this repo's suites.
Speed rows (added 2026-12-16): @1× = achieved realtime rate under native
`--realtime` pacing (does guest time keep up with the wall clock?);
@2× achieved = same measurement at a 2× request (native `--speed`
multiplier landed 2026-12-16: fast chips steady-state 1.999–2.009× =
≥99.95% of request, identity at 1.0 preserved; S31/P4 hello achieved@2×
= 2.00× on final tree (rtspeed ABBA: P4 hello uncapped 26.6×, S31 hello
12.7×); heavy achieved@2× after region-entry real-time batching (2026-12-16):
P4 scintilla 2.00× (1.9967), S31 mosaico 1.08× still throughput-bound
(uncapped 1.12×); x86_64 JIT backend + inline plain-mem path landed
the same day (+3.4% mosaico / −3.5% wifi, `perf-s31-inline` evidence),
and the 30 s native real-time basis is now S31 0.9977× / P4 0.9993×
(`perf-region-entry` evidence);
browser measured on repin-30 pin 696796cd (region-entry batching +
Sized `has_inline_mem`; fixed hello firmwares, 2 reps, ≥10 s windows,
load1 2.1–3.1): S31 1.00× @1× / 1.26× @2× (PASS ≥1.0×), P4 0.995× @1×
/ 1.25× @2× (PASS); repin-29 3dd85acb gave S31 0.99×/1.27× and P4
1.00×/1.22× — after the S31 block-JIT gate fix
(`!privileged` → `!translating(Load)`, `65bbeebe`: S31 never entered the
block JIT in any build before) and the tick/CLIC/chunk512 fixes in the
same pin; classic post-cap-fix 1.33–1.39× @2× (pre-repin pin bb8199dd);
`perf-browser-speed`/`perf-wasmjit` evidence);
uncapped = flat-out emu-rate with no pacing (headroom ceiling that
decides whether 2× is possible at all; browser 2× was previously
cap-bound by a flat 4M-cycle tick budget, fixed to scale with speed, FE
`45d055ee`). @1×/uncapped values are HEAVY-firmware medians (each chip's
heaviest committed workload; `docs/evidence/perf-heavy-2026-12-16/`):
ESP32 eth 22.99×, S3/C3/C6/C61 Wi-Fi stations, CAM direct DVP batch
7.66× (board VSYNC pump blocks deep idle-skip — eth fixture under cam
board 7.97× vs 22.99× bare, so CAM is measured, not derived), C5/H2
Thread leaders, S31 Mosaico demo 1.12× uncapped / 1.00× realtime /
1.08× achieved@2× (pre-region-entry 0.75×/0.56×/0.75×; S31 wifi
fixture 9.4× uncapped / 0.98× realtime), P4 scintilla 4.01× uncapped /
1.00× realtime / 2.00× achieved@2× (pre-region-entry 2.85×/0.97×/1.55×;
`perf-region-entry-2026-12-16` evidence supersedes the older S31/P4
heavy cells; realtime batching capped per pacing check, headless keeps
its origin).
Hello basis medians in
`docs/evidence/perf-throttle-2026-12-16/` and
`docs/evidence/perf-p4-speed-2026-12-16/`. Loaded
low-end proxy (2-core pin + load): 8 chips sustain 1× and assume 2×;
S31/P4 collapse (0.16×/0.32× realtime). Speed cells show measured host
throughput MIPS (guest instructions ÷ user CPU-seconds, medians from
the evidence JSONs) with the emu-rate ratio in parentheses; idle-
dominated workloads (ESP32 eth, CAM) read low because the guest mostly
waits (idle-skip), not because the engine is slow — their emu-rates
stay high. @2× S31/P4 MIPS is saturation-scaled from measured uncapped
(achieved≈uncapped when throughput-bound). Displayed @1× ratios
rounded to 2dp (raw medians in evidence; S31 0.9977, P4 0.9993). Busy-MIPS rows use each
chip's busiest measured workload: ESP32/S3/CAM = hello boot+run
(10 s window, measured 2026-12-16; 2 s boot-window peaks: ESP32
53.2, S3 57.4, CAM 36.0 MIPS);
`docs/evidence/perf-busy-mips-2026-12-16/` — their heavy fixtures
are idle-dominated so heavy-basis MIPS read low despite high
emu-rates because the guest waits and the engine idle-skips; CAM
is the classic hello under the ai-thinker-cam board, whose VSYNC
pump costs ~1.7× the user time of the bare board); other chips =
heavy-fixture busy guests (S31 = wifi fixture post-fix). C5/H2 @2× achieved directly measured 2026-12-16 (1.996×/1.998× incl, steady 1.996×; `perf-c5h2-speed2x` evidence pending commit in lane wt — values from lane report).

## Chips

| Chip | CPU | Notes |
|------|-----|-------|
| ESP32 | Xtensa LX6, dual-core, 240 MHz | Wi-Fi, BLE, EMAC + Ethernet relay, SDMMC host, PSRAM model, LEDC, RMT, PCNT, MCPWM0/1, I2S, TWAI, DAC, touch (in `esp32/src/adc.rs`), crypto accelerators. No USB-OTG (not on this silicon — see #19); classic ULP FSM subset modelled in `esp32/src/ulp.rs` (see Low power). The `openhw-esp32sc` board type (formerly the SC matrix column, removed 2026-12-15 as cell-identical) runs this same silicon. |
| ESP32-S3 | Xtensa LX7, dual-core, 240 MHz | USB-Serial/JTAG and USB-OTG models exist in `esp32s3`; PSRAM quad/octal model present. Browser radio cells are proven in the clone evidence, not yet in the frontend suite. |
| ESP32-C3 | RISC-V RV32IMC, single-core, 160 MHz | No DAC (not on silicon). BLE virtual controller works in the browser (`esp32sc-ble.spec.js`). I2S TX capture modelled via GDMA OUT trigger 3 (`esp32c3/tests/i2s_tx.rs`). |
| ESP32-C6 | RISC-V RV32IMAC + LP core, 160 MHz | Wi-Fi 6 and 802.15.4 models present in `esp32c6`; browser cells pending. No DAC. |
| ESP32-C61 | RISC-V RV32IMAC, single-core, 160 MHz | Engine crate `esp32c61` cloned from `esp32c6` with IDF v5.5.4-sourced deltas (`esp32c61/C61-DELTA.md`): CLIC (not PLIC), 512-entry MMU with PSRAM bit, GDMA v2 x2 pairs, ECC/ECDSA, analog comparator; no AES/RSA/DS/HMAC/MPI, MCPWM, PCNT, RMT, TWAI, PARLIO, SDM, UHCI or LP core (absent in `soc_caps.h`/`reg_base.h`/`interrupts.h` alike). Upstream ROM ELF `esp32c61_rev100_rom.elf` is published (esp-rom-elfs releases 20260313/20260528; chip in mass production since 2025-06-16, full IDF 6.0 support); the `openhw-esp32c61` FE board type is registered (unified component API v1 shell; boot cell ✅ browser LIVE on repin-15). C61 Arduino compile remains blocked on unpublished `esp32c61-libs`. Matrix column added 2026-12-15 (boot ✅ browser LIVE PASS on repin-15; other cells ⏳/N/A per IDF v5.5.4 `soc_caps.h` presence audit). |
| ESP32-CAM | Xtensa LX6 (classic) + camera | DVP camera DMA/FIFO models (`camera_dma`, `camera_fifo`) plus SD-over-SPI; proven by the `esp32-cam-*` specs. |
| ESP32-C5 | RISC-V RV32IMAC, single-core | ⏳ Crate `esp32c5` cloned from `esp32c6` (workspace member; wasm `esp32c5`/`c5` routing incl. board creation; CLI `--chip c5` + `esp32sim-c5` binary). IDF v5.5.4-sourced deltas applied: 384 KiB HP SRAM + ROM stack, 32 MiB flash window with 512-entry fixed-64K MMU (valid bit 10), interrupt renumbering (status at +0x150), EFUSE at 0x600B4800 (`reg_base.h:107`), 29 GPIO, 6 ADC channels. CLIC delivery PASS (standard CLIC at 0x2080_0000 replaces the cloned PLIC; claim/threshold/edge tests pass). Clock PARTIAL→applied subset: 240 MHz default point, HS_DIV follows SOC_CLK_SEL, BUS_CLK_UPDATE self-clears, all PCR READY bits read 1, PLL_DIV_CLK_EN seeded 0x1ff, EFUSE_XTAL_48M_SEL seeded (remaining: APB decrease-divider dynamic idle-drop needs a runtime ClockTree divider; FOSC kept 20 with header-template justification in DELTA). Wi-Fi 5 GHz PASS (esp-soc band/freq derivation in channel parsers + C5 ModemBb stored band/freq; ch36→5180 MHz). PSRAM PASS (backing store + sizing API, MMU bit-9 resolve, SPI1 CS1 execution; trait sizing + reboot re-arm, GDMA window buffers, and chained v2 `LINK_ADDR` descriptors in the window PASS). Pin routing PASS (`ChipPins::C5` with C5 signal numbers; Gpio C5 layout: matrix +0x2d4/+0xad4, IO_MUX pads +0x0, reset fill 256 with 9-bit LEDC OUT_SEL decode so 256 no longer aliases ch0; deferred: low GPIO offsets ENABLE/IN/STATUS/PINn stay canonical, C5 gamma-write intercepts off (no GAMMA_WR regs), `UartPins::C6` native pins). Proofs: lib tests, hermetic `boot_proof`, cloned integration suites pass; mask-ROM banner boots in browser (FE board registered; bridge constructs at
240 MHz); ROM→app boot FIXED engine-side (loader skips vaddr-0 PT_LOAD; boot-mode
strapping modelled; rev100/eco2 ROM ELF sourced — matches bootloader veneers
326/326 — plus rdcycle/LP_TIMER-update and CLIC interrupt-matrix ID fixes;
external ROM→app test prints BOOT_C5) — matrix cells are ⏳ where modelled and red ✗ where C5 silicon is not
yet modelled. |
| ESP32-S31 | RISC-V RV32IMAFC, dual-core | ⏳ Engine crate present (`esp32s31`, workspace member, wasm board routing `esp32s31`/`s31`, CLI `--chip s31`). Native proof: mask-ROM hello passes under the standalone CLI via the committed hello_golden firmware+ROM. A frontend board type is registered in the frontend repo (boot-to-serial browser
cell passes there); in this repo the cells are ⏳ where modelled and red ✗ where
S31 silicon is not yet modelled. The crate is broad beyond that one line: APM, PMU/PMS/power policy, MWDT + RTC WDT/timer/calibration, brownout, bus monitor, cache, clock tree (+ startup clocks), Key Manager, TRNG, MSPI/SPI-NAND, modem-LP controller, pads — all modelled in-engine with register-level tests, none
with browser cells yet. External boot proofs pass for the Wi-Fi station
image (CONNECTED, GOT_IP, PING 5/5) and the Mosaico board image (keys,
magnetometers, DONE). FE board registration (2026-12-16, FE `b2f4e896`): board type `openhw-esp32mosaico` (family `esp32mosaico` → chip esp32s31 @320 MHz) boots the `mosaico_gd25q128` preset (16 MiB GD25Q128 flash + 16 MiB in-package PSRAM) by board type with no `s31Board` attr needed; proven live on pin `bb8199dd` (probe/construct/camcap2 `cksum=588180c5`, legacy attr path regression PASS). Stretch boot of the sbc-emu Linux image reaches a
Linux 6.18 root shell (opt-in privileged M/S/U+Sv32 profile, S31-only;
evidence in `docs/evidence/s31-priv-profile/`). |
| ESP32-P4 | RISC-V dual-core, 360 MHz | ⏳ Engine crate `esp32p4` (workspace member; wasm bridge-factory chip — `esp32p4`/`p4`/rev3/lcd35 names ±c6, board wrapped when bridged). Browser-proven boot to serial (FE `openhw-esp32p4`: FIXEDBIN goldens hello and the Arduino pairing `FlashSize=2M,PartitionScheme=minimal`, both exact-2 MiB images; host GPIO/I2C/SPI-slave/USB-host-peer cells are engine-proven and flip at the wasm repin — the pinned bridge predates the P4 factory, so the runner uses the plain factory today). HS DWC2 guest-as-host peer wired (`esp32sim_usb_host_peer_attach`); GP-SPI `spi_transfer_pins` slave dispatch wired. Matrix column added; ✅ cells from sweep-5 browser evidence (boot/GPIO/I2C/SPI/slaves). |
| ESP32-H2 | RISC-V RV32IMA, single-core, 96 MHz | ⏳ Engine crate `esp32h2` cloned from `esp32c6` with IDF-sourced deltas (`esp32h2/H2-DELTA.md`): BLE + IEEE 802.15.4 silicon, **no Wi-Fi** (no phantom MAC modelled), no SDIO slave, no LP core, no PSRAM. Boots the rev0 mask ROM to `SPI_FAST_FLASH_BOOT` (external boot proof; banner recorded in H2-DELTA); wasm factory routing `esp32h2`/`h2` and CLI `--chip esp32h2`. FE board type registered (family routing + bridge construct browser-proven); app-boot stall fixed engine-side (PCR_BUS_CLK_UPDATE self-clears) and in pin 3a8cd6c2 — browser boot/GPIO/I2C cells in reproof-2. Matrix column added (all ⏳ pending those cells). |
| ESP32-H21 | RISC-V RV32IMA, single-core, 96 MHz | Engine crate `esp32h21` cloned from `esp32h2` with IDF-sourced deltas (`esp32h21/H21-DELTA.md`): a distinct sibling chip on the C5-generation GPIO map (26 pins, EFUSE at 0x600B4000, LP_TIMER update bit 27, UART0 native TX16/RX15). Radio/BLE/USB/ETM-class caps are commented-out TODOs in IDF v5.5.4 (deferred rows — no silicon-presence claim either way) and no upstream ROM ELF exists yet, so boot proof is hermetic-only. Not a matrix column yet. |
| ESP32-H4 | RISC-V RV32IMAFC, dual-core, 96 MHz | Engine crate `esp32h4` cloned from `esp32c5` (CLIC/GDMA-v2 machinery) with IDF-sourced deltas (`esp32h4/H4-DELTA.md`): PREVIEW target in IDF v5.5.4 — defined dual-core/CLIC/GDMA/40-GPIO base with most capability caps still TODO-commented (radios/ADC/TWAI/ETM/PARLIO/USB-JTAG deferred, never claimed), hart2 held in reset (SMP bring-up deferred), no ROM ELF published yet so boot proof is hermetic-only. Not a matrix column yet. |

Every chip starts the way a real chip does: mask ROM, second-stage
bootloader, then the application. ROM images are loaded through
`esp32sim_load` / `esp32sim_load_at` (bounds-checked `Result` paths).

Board shells (2026-12-16): ESP32-C61, ESP32-H2, ESP32-S31, ESP32-P4 and
ESP-Mosaico ship as unified component API v1 shells in the emulator repo
(`openhw-esp32c61`/`h2`/`s31`/`p4`/`mosaico`: manifest, schematic/UI,
no-op LogicClass; manifests are the pin source of truth). The frontend adds
the matching family routing, BoardConfigModal presets (C61 160 MHz/4 MB,
H2 96 MHz/4 MB, S31 bare 2 MB vs mosaico 16 MB+PSRAM via `s31Board`,
P4 360 MHz/2 MB vs `p4Board:'rev3'`), ExploreCommunity/gamification entries,
network-tab gating (P4/H2 have no Wi-Fi radio; H2/S31 BLE) and autowiring
pin tables (Rust crate + bundled wasm) curated only from e2e/runner-proven
roles: C61 I2C 23/22, SPI2 6/7/2/8, LEDC 16, ADC 1/3/4/5; H2 I2C 12/22,
SPI 10/25/11/0, PWM 16/4, ADC 2/1/4/5, LED GPIO8; S31 I2C 6/7, SPI
42/36/51/50, I2S 2/3/4/5, MCPWM PWM 4, ADC 42/50/51, LED GPIO5; P4 I2C 7/8,
SPI 36/32/33/26, LEDC 20, ADC 16/20-23, LED GPIO5; Mosaico shared FE-fixture
I2C SDA1/SCL3 (upstream SDA56/SCL3). All roles are filtered against each
shell manifest, and the Rust crate tests assert every table pin exists on
the board; no unsupported protocol (DAC/CAN/1-Wire/USB/SDIO/QSPI/FSMC) is
claimed for the new families.

## Wireless and networking

- **Wi-Fi**: in the browser build the firmware talks to the OpenHW unified
  gateway (opt-in per board via the `gateway` attribute). Scan, join and
  HTTP-through-NAT are proven (`lib-wifi-scan`, `lib-wifi-join-http` sweep
  cells; `esp32-wifi-gateway.spec.js`). The gateway endpoint itself does
  not terminate TCP at 192.168.4.1 — internet egress works through NAT.
  S3 Wi-Fi TX descriptor→link fetch is proven natively; S3 BLE native
  suite (14 tests: trampoline/ABI, ATT hosting, VHCI) passes. Browser
  radio cells for S3/C3/C6 remain the frontend lane.
- **Bluetooth Classic (BR/EDR)**: classic silicon only (ESP32/CAM and S31; on S31 the guest BTDM/VHCI transport is an unsourced engine seam — see `esp32s31/src/ble.rs` — while the host-side BR/EDR session itself is modelled (recheck 2026-12-16 `docs/evidence/s31-recheck-2026-12-16`: still no BT MAC/BB register map at IDF master; TX-power table closed in bt-lib; SPP/A2DP examples now list S31 upstream — unblock order is Classic fixture first, then TX values, then mode-offset re-measure on re-pin; pin offset 180 stands; native SPP-acceptor fixture boots to BTC_SPP_STARTED + BTC_TXPWR err=0 with all 21 Classic HCI commands answered status 0 (0x0C3A/0x0C1E validate-and-ack; inquiry/page data paths unmodelled; evidence `docs/evidence/s31-btc-fixture/`); browser cell pending — cell stays ⏳)). It
  shares the VHCI transport with LE (`esp32/src/ble.rs`); BR/EDR HCI
  reset/inquiry/create-connection proven natively over VHCI. Completion:
  CREATE_CONNECTION registers a live connection (DISCONNECT answers
  status 0 and clears it; MAX_LINKS → 0x0c) and is paced like inquiry
  (`PAGING_DELAY` via `advance_to`/`next_deadline`; disconnect during
  paging cancels; compat forwarding inherits pacing), inquiry results are
  paced by controller cycles (`INQUIRY_RESULT_DELAY`), and SCO is routed
  both ways (built-in `send()` accepts H4 type 3 on established links,
  `LinkAction::Sco` queues intact type-3 packets to the guest task;
  peer sink + `Session::send_sco` injection). Remaining limits:
  no SCO codec/clocking (mSBC) yet (Setup/Accept/Reject Synchronous Connection HCI commands `0x0428–0x042a` and the CVSD speech codec `esp_soc::ble::cvsd` are now implemented), paging delay is model pacing not radio timing, and no
  host script feeds `send_sco` yet (forwarding hosts push type 3 via
  the pre-existing pass-through). No browser cell yet (⏳).
- **Zigbee**: rides the same 802.15.4 radio as Thread (C6/C5/S31). The
  radio is proven natively, including Zigbee NWK frame transit both ways
  (`esp32c6/tests/zigbee_frame.rs`); APS/ZCL remains guest firmware.
  Multi-node browser transit proven 2026-12-17 on C6: HA_on_off_switch
  coordinator + HA_on_off_light end-device in one gateway room —
  formed → joined → bound → GPIO9 press/release → `Send 'on_off toggle'`
  → `Light sets to On` (FE `esp32sim-thread-transit.spec.js` Zigbee leg;
  engine plain-ACK pending-bit fix + evidence
  `docs/evidence/c6-zigbee-ack-pending-2026-12-17/`). Browser join needs
  the FE fine lockstep quantum (0.2 ms attr); at the default 8 ms the
  association ACK turnaround is missed.
- **ESP-NOW**: action frames ride the shared Wi-Fi link queues
  (`espnow_tx`/`espnow_rx` in `esp-soc/src/wifi.rs`) on all Wi-Fi chips,
  proven natively (3 tests); RISC-V RX delivery (per-chip trait forwards + peer-queue tick gate) fixed engine-side — browser RX re-proof on pin f09555bf in the wireless sweep (⏳ until then). S31 mounts the same shared
  machinery (BLE/BR-EDR session, 802.15.4 radio at 0x20103000, ESP-NOW via the
  Wi-Fi link queues); its guest NimBLE/VHCI transport hook and BT modem register
  map remain unsourced seams — no BT/BLE MAC register header exists in the pinned
  IDF v6.1 tree, so the session is host-driven only there. Browser full-file PASS
  (esp32-espnow-blynk 3/3: Blynk NAT + two-board broadcast). Off-chip modules now modelled as virtual components with exact-protocol cells: LoRa SX1276 (SPI regfile/FIFO) and SIM800L (UART AT subset) — no dedicated matrix rows (external modules, not silicon peripherals).
- **Wi-Fi generations**: C6 is 2.4 GHz-only 802.11ax — the shared
  `esp-soc` channel parsers now derive band/frequency for 5 GHz channels
  too (`channel_band`/`channel_freq_mhz` in `esp-soc/src/wifi.rs`), but
  the C6 modem stores no band/frequency, so there is no 5 GHz model on
  C6 silicon. C5 also has 5 GHz (`soc_caps.h:703`): band/freq derived
  from channel number in esp-soc parsing, and C5 ModemBb stores both
  (`esp32c5/src/wifi.rs`).
- **Bluetooth LE**: classic Bluedroid works through the backend compile
  path (`esp32sc-ble.spec.js`, `esp32sc-ble-hci.spec.js`). Browser-compile
  of Bluedroid sketches currently fails at link (`IRAM0 segment data does
  not fit`) — see remaining work. C3 uses the built-in virtual BLE
  controller in the browser.
- **802.15.4 / Thread (C6)**: radio models exist (`esp32c6`, runner
  `radio154` relays). Native proofs: `radio_thread` suite 25/25 (secured/
  unsecured enhanced ACKs, guest enhack fetch/encrypt, channel refusal) plus
  an MMIO-level RX_DONE/TX_DONE bus test (`mmio_rx_and_tx_state_transitions_raise_events`).
  Browser Thread cell still pending.
- **Ethernet (classic)**: EMAC register/DMA model in `esp32/src/eth.rs`
  (blocks 0x69 DMA+EXT / 0x6a MAC at 0x3ff69000, source 38; descriptor
  walks are DRAM-bounded and capped; DPORT clock/reset gating with zero
  idle tick cost). TX descriptors deliver relay frames and RX fills from
  `receive_ethernet_frame` when armed (Wi-Fi relay path unchanged
  otherwise); relay selection survives reboot. Proven natively (reset
  readbacks, TX→60-byte relay frame + TI, RX fill + RI, SW_RST). PHY/MDIO modelled (Clause-22 register file behind GMII: BMCR reset/
  autoneg restart self-clear, BMSR link + autoneg-complete from the
  `set_phy_link` host seam, PHYID1/2 (LAN8720A model choice, named in
  code), ANAR/ANLPAR, vendor storage; RX PAUSE frames parse to quanta/
  counter latch). Pause TX holdoff modelled (RX pause quanta decrement one per `eth_step`,
  own-bit held, TX resumes at zero; pause generation implemented (FCBBA self-clearing transmit on TFCE +
  RX-FIFO watermark edge trigger, RFCE-gated decode), checksum offload
  modelled (TX insert by TDES CIC mode, RX verify + ExtendedStatus/RDES0
  status bits under `rxipcoffload`), PMT magic wake + RWUFFR CRC-pattern
  remote-wakeup filters PASS (windowed register programming, mask
  honored, CRC ordering documented model choice), LPI entry/exit timing
  modelled in `eth_step` ticks (pls = PHY link status per header, gates
  entry). Multicast hash filtering, SA recognition, pause zero-quanta/PLT, RX LPI
  pattern detect, `pwrdwn` gating and addr1-15 DA recognition are modelled
  (hash structure/algorithm sourced from the DWC-generic driver; ESP32-silicon
  hash presence is not claimed - named in `eth.rs`). Remaining named seams:
  timestamp snapshot trigger (BLOCKED with exhaustive evidence: no sourced RX
  enable exists on classic silicon; counter latch modelled), and `pmt_int`
  not folded into `irq_sources()` (no PMT enable bit in `dmain_en` -
  DMA-status latch is guest-visible). The SocBus-level `set_phy_link`
  wrapper is done (integrator, `esp32/src/eth.rs`). The Wi-Fi ethernet relay itself is also
  proven (`set_ethernet_relay`/`take_ethernet_frames`). Host PHY-link export
  `esp32sim_ethernet_phy_link` is live in pin f09555bf (classic/S31);
  browser ETH cell (link-up + IP) runs in the wireless sweep.

## Buses and storage

- **UART**: console plus host-injected input (`esp32sim_in_text`/`in_bin`);
  every sweep cell asserts on serial. CONF0 LOOPBACK feeds TX back into
  the receiver (per-chip loopback bit; S31 unsourced), with RXFIFO
  overflow and RXFIFO_TOUT after the last looped byte (esp-emulator
  parity 2026-12-16).
- **Flash loading / CLI**: `--flash-image` (and the browser Flash load
  kind) accepts Intel HEX (`esptool merge-bin --format hex`),
  content-detected with checksum verification; CLI `--log-file F`
  sends emulator diagnostics to F instead of stderr while the guest
  console stays on stdout (esp-emulator parity 2026-12-16; audit in
  `docs/evidence/esp-emulator-parity-engine/`).
- **GPIO**: engine output edges are drained per slice into host models
  (cycle-stamped), so bit-banged receivers (TM1637, WS2812-by-wire,
  OneWire) see ordered edges; responder parts (DHT22, DS18B20, HC-SR04,
  IR receiver) schedule pin drives through the runner's cycle queue and
  slices are capped at the next due target for exact timing. S31 host GPIO readback (`bridge_gpio_get`) is wired via its pads'
  programmed-state (bonded pins 0-61 excluding 29/41; bare and boarded alike). Web GPIO trace accepts S31 pins 57-61 (per-chip valid-mask start gate over 64-pin storage).
- **I2C**: controller-framed transactions replay into host models;
  register-file slaves are answered synchronously in-engine from a
  per-tick shadow (no staged-reply lag). MCP-agent-owned staged-reply
  work is merged upstream of this branch; this tree builds on it. Catalog i2c-b
  PASS (pointer-less BH1750/SHT31 via staged queue, >8 slaves supported). Bridge-staged
  devices attach pre-boot on every machine kind (`attach_devices` exhaustive;
  S31 gap fixed with regression tests); S31 I2C SSD1306 host cell PASS in
  browser.
- **SPI**: two GP-SPI hosts. Displays use framed transactions with
  engine-stamped DC levels (per-transfer attribution, not heuristics).
  Register-read slaves (MFRC522, NRF24L01, CC1101, MCP3008, SD card) are
  answered synchronously in-engine (`esp32sim_bridge_spi_slave_set`),
  because staged JS replies lag a tick behind the guest and break
  register protocols. SPI slave framing re-arms on the CS rising edge, so per-byte
  manual-CS transfers stay in sync across windows (bridge regression tests). Catalog spi-b/spi-c PASS after the engine CS re-arm; spi-a still FAILs
  (MAX7219 sees 0 bytes in the multi-slave batch - runner CS/DC follow-up open). Guest-controlled allocation sizes in the slaves
  are capped (SD image ≤ 64 MiB computed in u64; FIFOs ≤ 4096).
- **SD**: SPI-mode card state machine in-engine (CMD0/8/17/24/41/55/58,
  CRC7/CRC16, data tokens), proven natively end-to-end (init sequence,
  CMD17/CMD24 round-trip, wild-sector 64 MiB cap). Browser SD-SPI cards
  eject/re-insert at runtime on a running guest (esp-emulator parity,
  FE pick `3d9a2e85`). SDMMC host wired on
  classic at 0x3ff68000 (`SdmmcLayout::Esp32`, source 37) with bus DMA `run_sdmmc()`
  and route integration (`esp32/src/bus.rs`). S31 SDMMC×2 mounts the shared
  P4-layout model at 0x20342000 with IDMAC proof (CMD0/8 both slots, CMD17 read). Browser SDMMC cell PASSes on S3
  (esp32sim-sdmmc-s3, IDMAC byte-exact); classic/S31 browser cells are
  attach/run now wired engine-side with native byte-exact CMD24/CMD17 tests;
  browser cells pending the final wasm rebuild.
  S31 Ethernet mounts a sourced GMAC ch0 subset (descriptor walks + relay seam +
  pause/checksum/PMT/MAC-IRQ/DA1-7/LPI + PTP sec/ns timebase & target-time IRQ; addr8-15 is a named gap in `esp32s31/src/eth.rs`).
- **PSRAM**: classic window proven end-to-end natively (0x3f800000 + high
  half, all widths/pages, cache-gate faults, SPI-QPI enable); S3 SPI1 CS1
  write + MMU window proven natively against the same array. Browser PSRAM cells PASS on classic/CAM;
  S3 OPI guest init faults engine-side (StoreProhibited inside the PSRAM
  window during IDF OPI startup) — esp32sim-psram spec records both.
- **USB**: Serial/JTAG proven natively (CONF/INT staging, TX FIFO →
  WR_DONE/TX_DONE, S3/C3 mounting). USB host: the `UsbHost` software level
  over `UsbLink` is proven (power/connect/reset/power-off), and the DWC2
  host register core is now modelled in `esp-periph/src/usb_otg.rs`
  (HCFG/HPRT port state machine with tick-timed reset pulse, HCCHAR0/
  HCTSIZ0/HCINT0 channel 0, host interrupts into GINTSTS — 27 unit tests plus an S3 USB0 mount test).
  Channels 0–7 are implemented (per-channel HCCHAR/HCTSIZ/HCINT/HCDMA
  state, HAINT aggregate, round-robin activation, SETUP only on control
  EP0, per-channel DATA toggles, HAINT→GINTSTS.HCHINT) and an S3 bus peer
  slot installs a downstream `UsbHostPeer` on the mounted core
  (control-read + bulk echo proven through the S3 mount). Deferred
  seams now closed: slave/FIFO host datapath implemented (DMAEN=0 peeked
  DFIFO0 staging drained on ACK, host GRXSTSP status words, GNPTXSTS/
  HPTXSTS space accounting, TxFNum flushes) and periodic scheduling gated
  (PerSchedEna + HFNUM/OddFrm parity, host SOF from frame boundaries;
  42 usb_otg tests). Descriptor-DMA frame-list walk (channel-bitmask entries sourced from the IDF
  HAL writers), QTD scatter/gather lists, split transactions, HS bulk-OUT PING
  and multi-packet-per-frame periodic scheduling (HCCHAR.EC MultiCnt) are
  modelled (63 usb_otg tests). Browser TinyUSB CDC cell PASS (esp32sc-usb: S3
  enumerates 0x303a:0x1001 and echoes host bytes; runner descriptor-offset bug
  fixed alongside).
  S3 USB-OTG device model exists (`Dwc2`); browser TinyUSB cells are the
  frontend lane. Classic has no USB silicon (#19). Guest-as-host bridge export modelled engine-side (`esp32sim_usb_host_peer_attach`, S3/S31/P4; browser enumeration pending the final rebuild).
- **SDIO**: classic SLC packet transport is modelled (descriptor DMA walk
  for all 4 links, owner-bit semantics, doorbell/token state, host packet
  queues via `slave_host_push`/`take_host_packets`); the peer SDIO host CMD5/52/53 data phases + SLCHOST status subset are modelled
  at that seam (PF_DATA peek modelled; RD_RETRY trigger, APBWIN window access, CIS serving
and function-2 FIFO remain BLOCKED-deferred in the `ClassicSlc` doc). The SDIO slave core now lives in shared `esp-periph/src/sdio.rs`
  (extracted verbatim from C6; `esp32c6/src/sdio.rs` is a thin wrapper,
  12/12 tests unchanged). S3 mount remains BLOCKED on sourcing, not
  structure: IDF v5.5.4 S3 headers carry HINF/SLCHOST bases
  (0x6000B000/0x60015000, source 12) but no SLC register map
  (`SOC_SDIO_SLAVE_SUPPORTED`/sdio_slc_reg.h absent — transplanting the
  C6/classic map would invent addresses, and the two already diverge; a retry against IDF v6.1, QEMU, and the S3 TRM
  found the same gap — evidence-complete BLOCKED in `esp-periph/src/sdio.rs`). No
  browser cells (⏳).
- **PARLIO**: modelled on C6 (`esp32c6/src/parlio.rs`, TX path); S3 has no PARLIO silicon (`SOC_PARLIO_SUPPORTED` absent in S3
  `soc_caps.h`); C5 PARLIO is modelled by the C6-clone mount. No browser cell (⏳).
- **Guest slave modes**: guest I2C-slave is modelled in the shared
  `esp-periph` I2C controller (classic + S3/C3/C6 mounts): SLAVE_ADDR/MS_MODE
  personality, SR addressed/RW status, FIFO-watermark and completion
  interrupts, and host-seam `slave_host_write`/`slave_host_read` (no wasm ABI
  change). Guest GP-SPI-slave is modelled on classic only (`ClassicGpSpi`):
  SPI_SLAVE mode, USR-armed full-duplex and CMD_DEFINE WRBUF/RDBUF/status
  frames over the 64-byte W-register PIO window via `slave_host_transfer`;
  DMA-mode streaming is modelled on classic (OUTLINK/INLINK staging,
  uncapped DLEN, 64 KiB cap; 256-byte frame proven), and wasm bridge seams
  expose guest I2C/SPI slave host transfers across classic, S3, C3, C6 (and
  C5 for I2C; SLC across classic/C6/C5/C61): `esp32sim_bridge_i2c_slave_*`,
  `..._spi_slave_transfer`, `..._slc_host_push`/`..._slc_take` (unmounted chips
  return error codes, named in code). Shared-model slave DMA streaming is implemented on S3/C3/C6 too
  (bus-level pumps gathering the OUT preset and scattering MOSI through
  GDMA IN descriptors; 256-byte frames proven end-to-end, DMA-off frames
  stay on the PIO window). Host-side bridge slaves are a different thing —
  see SPI above.
- **LP peripherals**: C6's always-on LP domain blocks (`LP_UART`, `LP_I2C`,
  `LP_WDT`, `LP_IO` in `esp32c6/src/periph.rs`) are modelled with native cells
  (`esp32c6/tests/lp_peri.rs`: `LP_UART` FIFO/INT, `LP_WDT` write-protect/feed/
  4-stage interrupt+reset ladder and deadline, and optional `LP_I2C` controller
  mounted at `0x600B1800`). S31 has a modem-LP controller module (`modem_lpcon.rs`)
  and CLINT (`esp32s31/src/clint.rs`, MSIP raises CLIC ID 3).
- **RMT**: TX completions are captured at the board callback as decoded
  WS2812 data bits (`esp32sim_bridge_rmt_take`) and replayed onto DIN
  pins with standard timings, so Adafruit_NeoPixel-via-RMT frames reach
  host models. C6 TX is proven natively to board pins (symbols → CONF0
  START → TX_END). RMT **RX is modelled** (shared sampling model in `esp-periph/src/rmt.rs`
  + compact C3/C6 translation): bus hooks feed routed matrix input levels
  before the tick (classic `signal_input`, S3/C3/C6 `ChipPins` routes with
  per-chip invert bit = `input_select>>1`), symbols pack
  duration/level halves with idle-threshold and RX_LIM ends, RX_END/RX_ERR
  interrupts. Bus-level proofs on classic, C6 and C3 (GPIO4 → RMT_SIG_IN0 →
  packed symbol + RX_END); S3 evidence is model tests + existing RMT suite
  (board-driven pins sample from the next tick chunk there). Named limits:
  RX glitch filter registers are stored, not modelled; classic has no
  RX_LIM (idle/full ends only). S31 PCNT/MCPWM/RMT are modelled in
  `esp32s31/src/counters.rs` (matrix-routed edges sampled per tick; RMT RX covers
  matrix-routed inputs, the SIG_IN_SEL=0 native bypass is a named seam).

## Timing and analog

- **LEDC/PWM**: host models read frequency/duty from the bridge
  (`esp32sim_bridge_pwm_*`); servo/LED cells pass in the sweep.
- **ADC**: one-shot reads take the host-solved pin voltage
  (`esp32sim_bridge_adc_set`); potentiometer cells pass on classic and
  on S3/C3/C6 (chips spec); host stimulus (`esp32sim_bridge_adc_set`) is now
also live on P4 (new SAR model, HP DIGI + LP one-shot) and S31 — engine-side,
browser cells pending the next repin. Continuous (DIGI) mode is modelled on the shared `SarAdc` (pattern-table
  conversions, type2 packing into a fixed FIFO, EOF_NUM/MAX_MEAS done,
  overflow) with the GDMA ADC trigger wired on C3 and C6 (trigger 8,
  `receive_streaming` descriptor drain, EOF irq — bus-level proofs).
  S3's different APB_SARADC layout is modelled and mounted (block 0x40,
  source 65, mount proof); its GDMA bus hook is wired (`adc_dma_step` in
  `esp32s3/src/bus/dma.rs`: trigger-8 drain proven end-to-end). Browser
  cell pending. S31 SARADC is modelled locally (one-shot + DIGI pattern/FIFO core
  at the sourced LP bases, GDMA drain wired via the LP-AHB-PDMA (trigger 0,
  sources 164-167; threshold monitor deferred named seam), with DAC
  register-latch and PDMA streaming (implemented user-directed 2026-12-16 on the sourced driver mechanics — u16 samples, LP-GDMA OUT trigger-1 refill, GDMA-first start, SIMUL/ALTER routing per IDF master `dac_dma.c`/`dac_continuous.c` — with ASSUMED FIFO depth (16 u16) and PDMA_EMPTY underrun latch, both unsourced at master f4af9832 (`dac_reg.h` literally "need_des") and marked ASSUMED in code; hermetic table→ADC2 loopback + native raw-register guest `DACPDMA_STREAM n=8 crc=0x0e542535` proven, `docs/evidence/s31-dac-pdma-streaming`; browser cell `esp32sim-sweepd3.spec.js` "S31 DAC PDMA streaming" PASS on repin-30 pin 696796cd — S31 DAC cell ✅)
  at the pinned IDF rev - evidence in `analog_sensors.rs`), touch measure-count
  and TSENS models in `esp32s31/src/analog_sensors.rs`. DAC→ADC loopback is
  proven in-engine (powered DAC feeds ADC2 conversion) and the esp32-dac
  browser cell PASSes with a raw-register stimulus that keeps the DAC powered.
- **I2S**: classic `audio()` returns unit-0 TX PCM bank (S3 pattern) and
  `bridge_i2s_take` consumes it by cursor. Classic TX capture is FIXED
  (see #15: CONF TX_START translation + OUTLINK walk, native proof).
  S3 TX captures via GDMA-out completion and S3 RX stimulus is proven
  natively (host PCM → `rx_input()` → I2S0 RX DMA buffer bytes).
  C3/C6 TX capture is modelled via GDMA OUT trigger 3 (`i2s_tx` tests, reboot
  carry included); RX port 0 entry exists as before.
- **PCNT/TWAI**: classic covered by `esp32-pcnt.spec.js` and
  `esp32-twai.spec.js` / `esp32-twai-tx.spec.js` (TWAI specs pass in the
  browser via the runner's opt-in `canPeer:1` virtual peer — injection +
  `HOST_TWAI_TX` surfacing restored after the legacy runner retirement;
  gateway `can:1` mode unchanged). C3/C6 TWAI proven
  natively (MMIO init/start, TX, SRR self-reception, peer RX, reset-mode
  deafness); browser PCNT counts proven after runner board self-loop
  GPIO fan-out fix (esp32-pcnt + esp32-interrupts specs pass) and Wi-Fi
  gateway scan proven with the documented `gateway:'1'` opt-in attr
  (esp32-wifi-gateway passes); C6 PCNT proven (GPIO-edge count + threshold IRQ via DPORT).
  C6 LP-core, AES-DMA, SHA-DMA and ECC integration suites pass natively;
  C3/C6 Wi-Fi and C6 BLE have passing native suites. C3/C6 I2S TX capture is
  modelled (GDMA OUT trigger 3, reboot carry).
  PDM (RX decimation seam + TX passthrough, classic PDM_CONF forwarded) and
  TDM multi-slot packing (≤16 slots, skip-mask) are modelled with unit
  proofs; standard framing remains the browser-celled path. S31 TWAI×2 (shared
  `TwaiFd`), PARLIO TX (S31-layout model, AXI-GDMA FIFO staging wired via `stage_parlio_dma`) and ETM
  (GPIO/TG/systimer + MCPWM/LEDC/PDMA/SARADC events and tasks incl. OVF/CMP/
TIMER_STOP/START counters, MCPWM `GEN_STOP` and LEDC `DUTY_SCALE_UPDATE`, `EtmLayout::S31`; still unmounted: PDMA
FIFO_EMPTY/FULL (no FIFO occupancy model) and ADC thresholds (`CHANNEL` unsourced `"need_des"` in IDF v6.1) -
decode None with warn-once, listed in `bus.rs`) are modelled in `esp32s31`.
- **Watchdog/timer family**: the combined UART·GPIO·timers·watchdogs row
  covers TimerGroup timers + MWDT/RWDT and SYSTIMER alarms (classic
  `timers.rs` TIMG+LACT; S31 `mwdt.rs`/`rtc_wdt.rs`/`rtc_timer.rs` modules).
- **Temperature/Hall sensors**: classic host seams proven natively
  (`set_temperature_celsius` → TSENS_OUT/RDY registers; `set_hall_input`
  differential ADC1 ch0−ch3 signed counts; documented inferred transfers).
  S3 TSENS readback cell passes. Host temperature seam now exists
  (`esp32sim_bridge_temp_set` + runner `tempC` pump; classic/S3/S31 wired; per-chip conversions corrected to IDF guest math (classic raw=32+1.8T, S3/S31 IDF transfer) — browser re-proof pending next repin),
  C3/C5/C6/H2/P4 refuse −1 — no TSENS model there); browser temp cell
  (37.5 °C ±1.0) runs on pin 3a8cd6c2.
- **MCPWM**: classic MCPWM0 and MCPWM1 proven natively (timer/operator config
  → `pwm_output` duty after first wrap, counter, TEZ interrupt via DPORT,
  INT_CLR, clock-gate/reset behaviour per group).
- **Touch**: classic model in `esp32/src/adc.rs` (`measure_touch`, counts are
  inferred, not silicon calibration); SENS-register proof at 0x3ff48800
  (one-shot MEAS_DONE/counts, RTC timer re-measure with a touched pad,
  channel disable). Browser touch cells PASS on classic/CAM (esp32-touch, esp32-cam-touch) via
the bridge_touch_set host seam + runner touch pump (engine counts 300 touched /
1000 untouched). S3's pad-numbered enable/active mask bug (measure stuck
at 0) is fixed engine-side; S3 browser re-proof pending on the current pin.

## Display and camera

- **SPI displays** (ILI9341, ST7735, Nokia 5110, MAX7219, e-paper):
  framed SPI + stamped DC + CS-persist command state. Proven by
  `iso-ili9341`, `iso-st7735`, `iso-nokia5110`, `iso-max7219`,
  `epaper-tm1637` cells.
- **Camera (CAM)**: DVP capture path proven by `esp32-cam-*` specs
  (still/PPM output cells). S3 camera MMIO wiring proven natively
  (PERIP_CLK_EN1 gate → CAM_CLK_SEL/CAM_START → `cam_active`, CAM_RESET); the browser SCCB-probe failure (`CAM_INIT=262`) is FIXED engine-side — esp32-camera defaults SCCB to I2C port 1 while the board registered the OV5640 only on bus 0; the sensor now registers on both controllers (native SCCB probe/ID proof on both buses). Browser re-proof PASSES (`esp32sim-camera-s3`: CAM_INIT=0, frame checksum identical on b06d3b65 spot re-run). S31 has DVP silicon (lcdcam) — its cell is blocked on a FIXEDBIN stimulus fixture, not silicon absence.
- **LCD**: S3 RGB register path proven natively (USER/CTRL gating of
  running, geometry decode, VSYNC interrupt). i80 command mode is modelled end-to-end at register+burst level
  (`LCD_CMD_VAL` 0x28 readback, USER LCD_CMD/START + 2-cycle phase,
  `dma_lcd_step` emits the cmd byte once (DC=0) then drains data bytes
  (DC=1) through the board `lcd_i80` hook at RGB cadence with GDMA
  trigger-5 topping; integration proof `esp32s3/tests/lcd_i80.rs` 3/3),
  and the classic crate has no LCD device at all. S31 LCD_CAM is modelled at its
  own map (FIRST/LATTER_CMD_VAL split, RGB gate in LCD_MISC, IRQ 13; i80 + RGB +
  DVP camera MMIO gating proven, AXI-GDMA topping/scatter + CLIC delivery (source 13) wired) in
  `esp32s31/src/lcdcam.rs`.

## Security

- **Secure Boot**: V1 digest derivation and V1/V2 enable bits are modelled
  (espsecure-vector test in `esp-periph/src/efuse.rs`, classic eFuse
  `secure_boot_v1/v2_enabled` in `esp32/src/periph.rs`), and SBV2 RSA-PSS
  verify is implemented with OpenSSL/espsecure-derived pinned vectors
  (public-exponent only over the shared `bn_modexp`; degenerate inputs
  reject without panicking). Per-chip boot-path browser cells pending (⏳).
- **eFuse**: per-chip eFuse blocks are modelled for reset/field reads and
  key derivation (BLK1/BLK2 key purposes; C5 EFUSE base 0x600B4800 after the
  sourced delta; CLI `--efuse-regs` loading). BLK1 burn + RD_DIS gating
  proven through Peripherals (classic); browser cells pending.
- **Crypto breadth**: beyond the AES/SHA/RSA row, the shared crypto library
  includes ECC (C6-mount suites pass), HMAC/DS helpers in `efuse.rs`, a
  TRNG model (`esp-periph/src/rng.rs`; S31 `trng.rs` with dedicated tests),
  S31 Key Manager (`key_manager.rs`) and APM (`apm.rs`) register cells, and
  library-level ECDSA P-256 verify over the shared bignum primitives
  (FIPS 186-4 vector; no on-chip ECDSA register block exists — C6's
  `ECC_MULT` is the point-multiplication engine ROM sequences drive).
  Per-block browser cells pending (⏳).
- **Crypto accelerators**: AES/SHA/RSA models in `esp32/src/crypto.rs`;
  covered by `esp32-hash-crc.spec.js`. S3 mounting proven natively
  (AES register trigger vs NIST vector, RSA multiply through the S3
  decode, AES/SHA DMA known-answer tests). Browser crypto KAT cells PASS on
  S3/C3/C6 (esp32-crypto-chips: SHA-256/AES-128/CRC32 exact digests; RSA rests
  on the native suites, same precedent as classic) and the C6 ETM timer→GPIO
  cell PASSes (esp32c6-etm: host LED steady via ETM set-task). S31 crypto KATs
  PASS via FIXEDBIN firmware (esp32s31-crypto-etm: SHA/AES/CRC exact digests)
  and its ETM TG0→GPIO cell PASSes, but the AES·SHA·RSA row stays ⏳ on S31:
  no RSA accelerator is modelled engine-side there.
- **Host bridge hardening**: all bridge ABI entry points validate
  host/pin/kind ranges and return error codes instead of panicking; the
  bridge contains no `unwrap`/`expect` on guest-controlled paths.
  Firmware loading (`esp32sim_load`, `esp32sim_load_at`) is
  `Result`-based with checked flash bounds. The runner uses no
  `eval`/`Function`/dynamic import on firmware-controlled data, and the
  worker's sandbox injection keeps built-in logic classes authoritative
  over dynamically supplied `logicCode` copies.
- **Flash encryption**: classic AES-256 tweak/key proven against espsecure
  vectors (incl. 192-bit key) in `esp-periph/src/efuse.rs`, plus a mounted-path
  proof (eFuse BLK1 key → SPI_ENCRYPT at 0x3ff5b000 → decrypt round-trip, CNT
  parity gate). Browser cell pending. Post-classic chips (S3/C3/C6/C5/S31) mount the
  true AES-XTS sector form (espsecure `--aes-xts` vectors; classic tweaked-ECB
  unchanged) via shared `esp-periph/src/flash_encrypt.rs` — mounted-path
  round-trips pass per chip; KM derivation is modelled on C5/S31 (AES deploy KAT-exact vs IDF HAL vectors,
  ECDH0/ECDH1 sourced; RECOVER/HUK binding is a documented placeholder since
  silicon binds to a PUF-derived HUK with no sourced format - `HUK_VLD` stays 0). Secure Boot V2
  enable readback (incl. C5/S31 SHA384 flags) is mounted per chip; SBV1 is
  classic-only silicon (no enable field on S3/C3/C6/C5/S31).

## Low power

Classic light/deep sleep with RTC-timer (and GPIO in light sleep) wake is
modelled (`esp32/src/sleep.rs`, `esp32-wdt-sleep.spec.js`). Light sleep freezes the APB
domain (TG/LEDC/RMT/UART) while the RTC-slow domain advances, so the esp_ipc
stall release completes without INT-WDT livelock (register-level tests). LP/ULP cores
are not modelled on classic; C6 LP-core model exists in-engine and its
integration suite passes natively. C3/C6 timer-wake of a waiting (WFI)
core is proven natively (systimer source wakes the core); light/deep
sleep **entry** is modelled on C3 (RTC_CNTL) and C6 (PMU, below). Browser cells pending for all of the above. S3 sleep-entry PASS natively (shared `RtcCntl` SLEEP_REGS decode +
  `esp32s3/src/sleep.rs` mirroring classic: light sleep wakes on
  timer/EXT0 at the next pc, deep sleep reboots with cause 5; zero work
  while awake). C3 sleep-entry PASS (mounted on RTC_CNTL via `SLEEP_REGS_C3`: light
  timer wake resumes at the next pc, deep wake reboots with cause 5;
  GPIO0-5 wakeup replaces EXT0 — C3 has no EXT0 silicon. Named limits:
  `WAKEUP_CAUSE` does not survive C3 reboot (rtc ram not preserved,
  pre-existing) and `INT_RAW.SLP_WAKEUP` is not raised, mirroring
  S3/classic semantics), C6 sleep-entry PASS natively via the PMU (`esp32c6/src/sleep.rs`:
  `SLEEP_REQ` at PMU+0x120, deep-vs-light from LP_AON STORE9 bit0, LP_TIMER-alarm
  wake latches the cause + HP SOC_WAKEUP, `STATUS0.WAKEUP_CAUSE` survives the
  deep-sleep reboot; named limit: only the LP_TIMER wake source is wired, other
  CNTL2 sources and the PMU sleep-reject path are not modelled). C5 sleep-entry
  PASS likewise via its PMU (+4 layout vs C6, STORE8 deep discriminator;
  `esp32c5/src/sleep.rs`, lp_core regression-checked). S31 HP sleep-entry PASS
  likewise (PMU SLEEP_REQ at +0x150, STORE8 deep discriminator, RTC-timer wake
  cause 1<<13; `esp32s31/src/sleep.rs`), and its LP core executes via the shared
  RISC-V runner (`esp32s31/tests/lp_core.rs`; LP UART/IO/ETM wake sources are
  named seams). S3 touch PASS (SENS touch decode in shared RTC
  model + `set_touch_input` soc seam, classic-parity counts); C3 touch
  is N/A — no touch silicon (no `sens_reg.h`/TOUCH registers). Classic ULP FSM core is
PARTIAL (modelled in-engine, no browser cell, no guest binary in-tree): `esp32/src/ulp.rs`
implements the `ulp_run()` start path (`RTC_CNTL_ULP_CP_SLP_TIMER_EN` rising edge +
`SENS_PC_INIT`, not S2/S3 `ULP_CP_CTRL`), the `SENS_SLEEP_CYCLES_S0..S4` restart timer
counted in RTC slow ticks (END/SLEEP `cycle_sel`, HALT stop), an interpreter subset from
IDF v5.5.4 `ulp.h` encodings (LD/ST, ALU reg/imm/stage, BX/B/BS branches, WAKE, DELAY,
HALT; 16384-instruction slice budget, unknown opcodes trap by name, never panic), and
RD_REG/WR_REG into RTC_CNTL/RTC_IO/SENS with masked fields. ADC runs through the existing
ClassicAdc SENS seam and TSENS through the host temperature seam (named trap without it),
so the IDF `ulp_fsm` example shapes (pulse counting, ADC oversampling) execute
opcode-for-opcode. WAKE (`I_WAKE`) wakes deep sleep via `sleep.rs` with cause bit 9
(`RTC_ULP_TRIG_EN`) when WAKEUP_ENA and `ULP_CP_WAKEUP_FORCE_EN` are set. Proven natively
by hand-encoded programs (counting loop + marker store, SLEEP_CYCLES restart marker
increments, deep-sleep wake cause, SENS reg round-trip, ADC/TSENS seam values); the
existing sleep tests still pass. Closed since: I2C opcode + RTC_I2C-block access, software FORCE_START_TOP start,
timed DELAY (+ADC/TSENS waits), LOW_POWER_ST MAIN_STATE_IN_IDLE compose. Remaining
named: TSENS without a host temperature traps by name (sourced dead-end; seam path
exists), FORCE_EN-clear WAKE latches to MIN_SLP_VAL; RDY_FOR_WAKEUP is windowed by
deep-sleep + MIN_SLP_VAL (wake-seam fix: real IDF ulp_adc guest wakes/loops
natively, hermetic RDY-poll tests; browser ULP cell pending next repin), live RTC_GPIO_IN on both ULP RD_REG and main-CPU MMIO paths (+0x24 RO compose;
RTC_GPIO_OUT/ENABLE drive reflects into IN_NEXT (W1TS/W1TC fold, open-drain
release); STATUS edge latching implemented per TRM v5.9 Reg 6.41–6.45 (edge types latch, level types track, W1TS/W1TC clear; browser cell pending), PIN config
remains RegRam storage).
S3 ULP FSM subset is modelled likewise (`esp32s3/src/ulp.rs`, tests `ulp_fsm`):
S3 start path (`ULP_CP_RESET` pulse, SLP_TIMER_EN bit31, PC_INIT at RTC_CNTL+0xFC),
single `ULP_CP_TIMER_SLP_CYCLE` restart interval, 2-bit sub-opcodes per `esp32s3/ulp.h`,
SENS RD/WR_REG + ADC/TSENS seams, WAKE via the S3 sleep cause path. Deferred named:
the I2C opcode (traps by name). The S3 RISC-V LP core executes via the shared
RISC-V runner (`esp32s3/src/ulp_riscv.rs`; LP-side IRQs are a named seam).

## CPU, interrupts, clocks and memory system

- **Cores/FPU**: LX6 dual-core (ESP32), LX7 dual (S3), RV32IMAC (C3),
  RV32IMAC + LP core (C6), RV32IMAC (C5), RV32IMAFC dual-core with FPU
  (S31 — the `F` in IMAFC). FPU arithmetic has dedicated tests (riscv-rv32 S31 FPU matrix + Xtensa
  LX7 ops); Xtensa PIE vector opcodes are fully implemented in the
  interpreter (219/219 table entries, TRM-sourced exact tests incl. the
  FFT family; audit-fixed MSB-first concat ordering). The JIT admits
  only its pre-existing subset and declines the rest to the interpreter
  helper — correct by construction, named as the remaining seam.
- **Interrupt routing**: classic/S3 use the programmable interrupt matrix
  (intmtx source→CPU routing, `source_status` model); C3/C6 use PLIC-style
  delivery; C5 uses a standard CLIC (0x2080_0000, `clic_std` delivery; mask-ROM
  banner passes — remaining gaps are clock/PCR details in C5-DELTA.md). ETM (event task matrix) is modelled in shared
  esp-periph and mounted on C6/P4/S31 and C5, each with its own `EtmLayout` (C5 numbering
  differs from C6 in every non-GPIO block; `run_etm_task` drain; GDMA
  done-family events IN_DONE/IN_SUC_EOF/OUT_DONE/OUT_EOF/OUT_TOTAL_EOF
  decode + dispatch on C6/H2/C5, esp-emulator parity 2026-12-16).
- **Clocks**: CPU/APB/XTAL trees per chip in each crate's clock model
  (classic 240 MHz, S3 240 MHz, C3/C6 160 MHz in the chips table above;
  C5 runs the sourced 240 MHz default point with
  PCR readbacks (partial PCR model); S31 has `clocks.rs` + `startup_clocks.rs`). PCR-style clock/reset
  controllers (C5/S31) are only partially modelled (named in C5-DELTA.md).
- **Boot modes/memory**: strap-selected boot (flash boot frequency/mode
  pins) and UART/SLC download mode are only modelled as far as the mask
  ROM paths need (classic SLC stub, limitation #20). Cache/MMU fidelity
  varies by chip: C6/C5/S31 have cache+MMU models (C5: 512-entry fixed
  64K MMU); S3 uses *approximate* cache/timing/cost models
  (`approximate_cache.rs`, `memory_cost_model.rs`, `rough_memory.rs`) —
  performance-fidelity approximations, not cycle-exact cache behavior.
  DMA is per-generation (classic per-peripheral engines, GDMA on
  S3/C3/C6, AHB GDMA v2 gaps noted for C5/S31 in C5-DELTA.md).

## Known limitations and remaining work

Items 1-19 from the first classic catalog pass (159 types), plus items
20-21 added later, with current status. Statuses were set in the
2026-12-12 verification batch; re-audited 2026-12-13 against the `md` tip
(browser re-proofs still pending where noted).

| # | Item | Status |
|---|------|--------|
| 1 | iso-ili9341 guest stall (tight sketch) | ✅ CLOSED — DC stamps registered (runner `59bedd98`, `(this.w as any)` in `wireBusBridges`); tight-sketch proof PASS at pin `1b9ae4e5`: new `iso-ili9341-tight` cell (delays stripped from `iso-ili9341`, asserts identical) frames `[42,0,0,0,15]/[43,…]/[44]/[248,0…]`, `writeCount=256`, `vramFillPercentage=0.4`; loose `iso-ili9341` and standalone `esp32-ili9341` (`writeCount=2400`) also PASS. Transient stalls under load are wall-starvation (heap balloon vs wall-clock `forMs`), not DC attribution. |
| 2 | iso-st7735 DC attribution | FIXED — CS-persist command state + DC carry (emu `cd3023d`, runner `4d5226e3`). |
| 3 | spi-c MFRC522 MISO (VersionReg 0xFF) | Synchronous slave implemented (`d8435115`); CS-framing fixed (`5fe21376`, destructure repaired after). Native proof: VersionReg 0x92 + register round-trip + OOB-index safety (`spi_slave_mfrc522_version_comirq_and_oob_reg`, `wasm/src/host_bridge.rs`). Browser spi-c PASS 2026-12-16 on pin `1b9ae4e5` (repin-25): `MFRC_VER1:92` / `MFRC_VER:92` (browser-compile, backendCompile=0). |
| 4 | spi-c NRF24L01 STATUS/CONFIG | Same dispatch path as #3. Native proof: STATUS/CONFIG/RF_CH/FIFO_STATUS readback + CS-framed writes + TX_DS latch (`spi_slave_nrf24_config_rfch_status_and_fifo`, `wasm/src/host_bridge.rs`). Browser spi-c PASS 2026-12-16 on pin `1b9ae4e5`: `NRF_STATUS:E CFG:8` / `NRF_CFG2:8`. |
| 5 | spi-c CC1101 MARCSTATE | Same dispatch path as #3. Native proof: MARCSTATE reads 0x01 (IDLE) not 0xFF after a poisoned-frame CS cycle, FREQCTRL0 round-trip, SRX strobe → 0x0D (`spi_slave_cc1101_marcstate_after_cs_framing`, `wasm/src/host_bridge.rs`). Browser spi-c PASS 2026-12-16 on pin `1b9ae4e5`: `CC_MARC1:1` / `CC_MARC:1` (MARCSTATE 0x01, not 0xFF). |
| 6 | iso-mcp3008 SAR conversion | PASS — `iso-mcp3008` browser cell (code 620 = ch2 2.0V/3.3V), re-verified 2026-12-12. |
| 7 | sd-spi block-phase lag (CMD17/24) | FAIL (re-confirmed 2026-12-12: R58 idle, DR:FF, TOK:5 late) — slave not dispatched; fallback fix `0856f9c0`. Native proof now: full init + CMD17/24 round-trip + wild-sector cap (`spi_slave_sd_init17_24_and_wild_sector_rejected`, `wasm/src/host_bridge.rs`); browser sd-spi PASS 2026-12-16 on pin `1b9ae4e5`: `R58:0 R24:0 DR:5 R17:0 TOK:FE SD_BAD:0 SD_DONE`. |
| 8 | SD wild-write host safety | FIXED + browser-proven — u64 sector math + 64 MiB cap (`69af8418`); sd-cap PASS 2026-12-16 on pin `1b9ae4e5`: wild-sector CMD24 `0xFFFFFFFF` → `DR:5` rejected, host alive, `SD_BAD:0 SDCAP_OK` on subsequent normal round-trip. |
| 9 | epaper-tm1637 TM1637 bytes lost | FIXED — release-edge synthesis (`7a7687ee`) restored the ACK-slot DIO edge: `iso-tm1637` PASS and epaper digits [63,6,91,79] correct (2026-12-12). Remaining EPD `ramPointer` assert CLOSED 2026-12-16: combined cell LIVE PASS in browser on pin `1b9ae4e5…` (FE `5e953b25`) — `ramPointer=4736` + digits [63,6,91,79] at full strength; runner guard `156f7b5a` re-proven, no runner/engine change. |
| 10 | onewire-dht: DHT22 timeout | FIXED — browser PASS on pin a4f5f315 (esp32-dht22 + cam-dht22: `DHT_T:27.3 DHT_H:61.2`). Causes: engine pad-edge release truthfulness + runner fine-slice gate for OW/DHT endpoints; guest sketch bitbangs the 1100µs start (core 3.3.10 `rmtInit` detaches the TX bus, so the old `rmtWrite`-start pattern no-ops on silicon). |
| 11 | onewire-dht: DS18B20 reads 0x00 | FIXED — browser PASS on pin a4f5f315 (esp32-onewire + cam-onewire: `OW temps: [25×6]`, `CAMOW_TEMP:25.00`). Presence lands inside the guest sample window via the runner fine-slice gate (2000-cycle slices while an OW/DHT endpoint is wired). |
| 12 | hc-sr04 echo width (SR:1) | FIXED — `hc-sr04` PASS 2026-12-12 (SR:5800 ×16, echoWidthsUs all 5800) via cycle-accurate slice capping (`e023a8eb`). |
| 13 | ir-receiver NEC replay | FIXED — `ir-receiver` PASS 2026-12-12 (IR_LEAD:9000,4500, IR_HEX:E0E040BF, 67 edges) via scheduled edge replay (`e023a8eb`). |
| 14 | neopixel-rmt (RMT TX dropped) | FIXED — `neopixel-rmt` PASS 2026-12-12 (ring+matrix pixels latched via RMT capture + DIN replay, `53685568`/`d756c89b`). |
| 15 | i2s-audio (TX tap zero frames) | FIXED (native proof) — root cause: `sync()` translated TX_START from `RXEOF_NUM` (0x24) instead of `CONF` (0x08), so shared `tx_running`/`frames_due` stayed 0 and the OUTLINK walk never ran. Fixed + TX_CONF1 BCK/half synthesis; `classic_tx_outlink_capture_produces_frames` (esp32/src/i2s.rs tests) proves 16/16 frames + OUT_EOF. Browser DAC cell (`esp32-i2s-tx`) PASS (root cause was engine-side: OUT_EOF_DES_ADDR never published, guest ISR panicked on null — fixed + auto-wrback owner clear; DAC totalFrameCount 3,300,398); TEMP `[i2sentry]`/`[i2stake]` stripped. C3/C6 TX capture modelled likewise (GDMA OUT trigger 3; `i2s_tx` tests). |
| 16 | lib-wifi-scan (gateway) | FIXED — gateway opt-in (`gateway:'1'` board attr) + gateway on :5099; scan/join/HTTP pass. |
| 17 | lib-ble browser compile | CLOSED 2026-12-16 (compile path + zip-ctor retention fixed) — root cause measured: pinned ld.lld lacks GNU Xtensa literal relaxation (+17 KB vs GNU ld). GNU ld.bfd fallback wired (Bluedroid link: 113,799 B IRAM0). Header mounting + retry completion landed 2026-12-16 (FE `5b501c68`): sketch-TU packed-row seeding (backend-down fallback), origin-local `ld-bfd.wasm` (compile-assets allowlist 404ed it), pristine-input restore + full archive-span `--start-group` for GNU ld, esp32-family 600 s compile timeout (180 s default killed the worker mid-link). Browser lib-ble now compiles+links+boots (`compileSource=browser`, 0 backend hits, `BLE_START`) but the guest panicked in `BLEDevice::init` (PC `0x400dc899`) — engine root cause FIXED 2026-12-16 (`cf6dc559`): classic `load_rom` now back-fills the ROM-side `.data_btdm` copy (`*_data_start_btdm_rom`) as esp32c3 already did; without it ROM `btdm_r_data_init` zeroed the RAM image, NULLing `r_modules_funcs_p` so `btdm_rom_ref_init` faulted (evidence `docs/evidence/classic-btdm-init/`; hooked boot `BLE_ADV_OK:1`, unhooked progresses into `btController`). Browser re-proof on pin `bb8199dd` (repin-28, FE `0ee168cb`): still FAIL but the fork moved — runner host truth `BLE virtual {rc:0, bytes:10213692, via:firmwareElf}` proves the browser ELF is supplied and accepted with hooks installed, yet the guest executes the unpatched init path to the bit-identical fault PC `0x400dc899` (×3 runs; not the btController/WDT stall). FE wiring closed (runner now logs BLE install rc/bytes/via permanently). CAPTURE LANDFALL 2026-12-16 (`485f53d9`): the faulting ~10.2 MB browser ELF is irreproducible — the compile-assets pack registry was rebuilt mid-window (vite snapshots its allowlist per process), and with current packs the browser cell PASSES (`BLE_ADV_OK:1`, ×3) with all `Ble::enable` symbols present exactly once in the captured ELF (8.35 MB, hooked native PASS too); the old PC `0x400dc899` is `gpio_config` in the new layout. Formal closure re-proof FAIL again (FE `53fb1ff5`, fresh vite, pin `bb8199dd`): the 10,213,692 B ELF is reproducible after all — it links when the pack snapshot excludes the `BLE` pack (BLE sources via zip steps; capture run's passing 8.35 MB elf included it). Same PC `0x400dc899`, `A2=0x58`, rc=0 ELF accepted. Recapture+symbolize (`6d4323fd`, engine exonerated) pinpointed the guest-image cause: zip-compiled `BLEDevice.cpp.o` emits the `_setBleLibraryInUse` ctor in `.init_array`, but the ld.bfd retry script kept only `.ctors`, so `--gc-sections` collected it → guest released BLE memory in `initArduino()`, `createServer()` returned nullptr (would fault on silicon too). **CLOSED (FE `612b3da6` + `479479b5`):** `withInitArrayKeep()` in `full-worker.js` retains `.init_array` ctors at both link sites; zip-path cell PASS (`BLE_START → BLE_ADV_OK:1 → BLE_DONE`, elf 10,214,124 B, BLE pack excluded), lib-ble removed from expected failures; lib-webserver (#18) regression clean. Backend path green (`esp32sc-ble.spec.js`). |
| 18 | lib-webserver browser compile | FIXED — TU-pool workers never received lib packs (`state.packSpecs` was core-only, so `Network.h` from the packed WiFi extension was missing in pool TUs); pool init now ships lib pack specs. `lib-webserver` PASS in-browser (WEBSERVER_UP, 0 backend hits). |
| 20 | SDIO hosted links (classic SLC) | PARTIAL — packet transport modelled (descriptor DMA walk, host queues, doorbell/tokens; TX/RX_DONE+EOF, errors latched safely, full host queue holds the completed packet (owner kept, no DONE) until drained, ROM download-boot park preserved). Peer SDIO host CMD5/52/53 data phases + SLCHOST status subset modelled at the queue seam (PF_DATA peek modelled; RD_RETRY trigger, APBWIN window access, CIS serving
and function-2 FIFO remain BLOCKED-deferred in the `ClassicSlc` doc). S3 SDIO slave documented-unsupported → matrix N/A (master-only per Espressif; no SLC register map in IDF v5.5.4/v6.1/TRM/ROM/QEMU/PACs, four passes; evidence-complete in `esp-periph/src/sdio.rs`). |
| 21 | Guest I2C/SPI slave peripherals | PASS (model + WASM bridge) — guest I2C-slave in the shared model (classic + S3/C3/C6/C5 mounts, host write/read/NACK proven); guest GP-SPI-slave on classic (PIO + DMA streaming) and in the shared gpspi model for S3/C3/C6 (PIO full-duplex + DMA streaming bus pumps, 256 B frames proven). Wasm bridge seams `esp32sim_bridge_i2c_slave_*` now dispatch across classic/S3/C3/C6/C5 and `esp32sim_bridge_spi_slave_transfer` across classic/S3/C3/C6 (unmounted chips return error codes, named in code); HD slave command decode modelled incl. sub-byte cmd/addr phases, DIO/QIO line modifiers and pin-level lane capture (`HdLaneFrame` seam + S3 bus pump; `esp32sim_bridge_spi_slave_transfer_hd_lanes` implemented, S3-only; `esp32sc-spi-hd` cell PASS (exact QIO lane readback both directions)). |
| 19 | USB on classic (USB-OTG device) | N-A-BY-SILICON — the original ESP32 has no USB-OTG peripheral: IDF v5.5.4 `soc/esp32` `reg_base.h` has no `DR_REG_USB_BASE`, `soc_caps.h` has zero USB hits (vs S3 `SOC_USB_OTG_SUPPORTED=1`), no `usb_dwc` headers or `ETS_USB*` source under `soc/esp32`, and `Dwc2Config` offers only P4/S3 instances. Nothing to wire; `esp32/src/usb.rs` intentionally does not exist. |

Also open, outside the numbered items: the variant browser cells marked ⏳
in the matrix (see the matrix for the live list). `lib-prefs-spiffs-sd`
SD-library lag is fixed (engine `sd_exec` completion + FE cfg seeding;
browser PASS `SD_LIB_OK:1` on a locally rebuilt bridge — cell goes live
on md at repin-6).

## Build and test

Engine (from this repo root):

```sh
. ./tools/wasm-rustflags.sh
CARGO_BUILD_JOBS=2 cargo build --release --target wasm32-unknown-unknown -p esp32sim-wasm
cp target/wasm32-unknown-unknown/release/esp32sim_wasm.wasm wasm/esp32sim-bridge.wasm
```

Then mirror the binary byte-identical to the frontend locations
(`public/wasm/`, `src/engines/esp32sim/`,
`public/vendor/board-engines/esp32sim/`) and update the pin in
`tests/e2e/esp32sim-chips.spec.js`. Never commit a binary whose sha256
differs across locations.

Tests: `cargo test --release --workspace -- --include-ignored --skip external_`
(native), plus the frontend Playwright suites (`esp32-catalog-sweep`,
`esp32sim-chips`, `esp32-cam-*`, `esp32-dht22`, `esp32-onewire`,
`esp32-i2s-tx`, `esp32-ili9341`, …) against vite :5173.

## Version

- Branch: `md` (local only, no push; this audit was made from the `md` tip).
- Bridge WASM sha256: pinned in the frontend chips spec
  (`PINNED_WASM_SHA256`); update both together.
- **Recent upstream backports (through `60e94fc3`)**: PRs `#490` (S3 SPI GDMA TX FIFO),
  `#501` (BLE flash patch protection across `write_flash`), `#503` (block cache 16K
  victim slots), `#505` (S31 CLINT MSIP→CLIC ID 3), `#506` (RMT `MEM_RADDR_EX` + 384-word
  RAM), `#507` (BLE hook sorted binary search), `#508` (UART `RXFIFO_TOUT` idle threshold
  across all chips), `#509` (`--net station=A.B.C.D`), `#511` (`StopRequest`), `#514`
  (`--display-rotate`), `#515` (`tools/make-sd-image.py`), `#516`+`#529` (I2C clock stretching,
  timeout & peripheral reset), `#517` (`Emu::new_with_board`), `#521` (classic `fast_mem`),
  `#526` (C3/C6 idle skip to `next_deadline`), `#532` (Xtensa FP/PIE fixes).
- Last updated: 2026-12-27 (`md` branch after 17 upstream backports, `#21`, C6 `LP_WDT`/`LP_I2C`,
  and S31 CLINT).
