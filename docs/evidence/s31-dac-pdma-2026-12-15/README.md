# ESP32-S31 DAC PDMA streaming — sourcing recheck 2026-12-15: still BLOCKED

Re-verification of the `DacS31` BLOCKED note in
`esp32s31/src/analog_sensors.rs` (audits of 2026-12-13/14/15 in that doc).
Question: are the four defining facts of the S31 LP-DAC PDMA streaming
engine now sourced by a primary source — (1) FIFO depth/width,
(2) `PDMA_EMPTY` trigger level/edge semantics (empty vs watermark),
(3) enable/start/clear bits and data-path addressing, (4) sample format?

**Verdict: no. (3) and the driver-level part of (4) remain sourced as
before; (1) and (2) are still unsourced everywhere searched, including
sources the earlier audits had not checked (IDF tags v6.1.1/v6.2-beta1/
v6.3-dev/v6.0.3, CN TRM, esp-chip-errata, QEMU, esp-emulator, Zephyr,
esp-pac, upstream sbc-emu). No engine behavior was changed: `TRANS`
stays accepted-but-inert and `PDMA_EMPTY` never raises.**

## Exact missing facts

- **FIFO depth/width**: no `SOC_DAC` FIFO-length cap in any checked
  `soc_caps.h` (only UART/LP-UART FIFO lengths), no depth field in
  `dac_reg.h`/`dac_struct.h`, and `dac_ll.h` exposes only
  `dac_ll_dma_reset_fifo`. The FIFO's own pop width is likewise nowhere
  stated (the u16 driver-buffer format is sourced, see below).
- **`PDMA_EMPTY` trigger condition**: access type is sourced
  (R/WTC/SS, `dac_struct.h:327-330`), but the description in both
  headers is literally `need_des` (`dac_reg.h:397,400-406`;
  `dac_struct.h:322,327-328`). Nothing states empty-vs-watermark or
  level-vs-latched-edge. The IDF driver never touches this interrupt:
  completion is GDMA `on_trans_done`/`on_trans_total_eof`
  (`generic/dac_dma.c:133-136` at master below).

## Sources checked (2026-12-15, this lane)

| Source | Revision / identity | DAC-PDMA hit? |
|---|---|---|
| TRM EN `documentation.espressif.com/esp32-s31_technical_reference_manual_en.pdf` | Pre-release v0.2, 2026-11-18, 1332 pp, sha256 `87cc211d102691e054ceb091b06d437e4d09b913b83761402992deafcaf016a9` — bit-identical to the 12-13/14/15 audits | No: ch.58 DAC "[to be added later]" (Release Status p4; extracted-text line 420), `PDMA_EMPTY` 0 hits, `DAC.*FIFO` 0 hits, 23 word-`DAC` hits are the base map (`0x2081_A000`, p322), `LP_ADC_INTR, LP_DAC_INTR` names and the unrelated I2S PDM/DAC output mode |
| TRM CN `..._cn.pdf` | 2026-11-18, 1257 pp, sha256 `7a85b8152049017b47e89f1e0fb20d7502b3e3ee46e1087c6f35ba9ddfd2e249` | No: ch.58 `DAC 控制器 (DAC) [to be added later]` (extracted line 416), `PDMA_EMPTY` 0 hits |
| Datasheet `esp32-s31_datasheet_en.pdf` | v0.6, 2026-11-20, 112 pp, sha256 `6610f7e625c0769dfe7f43efa2ade590db2e5e90404a982bcc9291914decb243` | No: §4.2.3.4 (p81) three feature bullets, no FIFO/EMPTY/depth. ("asynchronous FIFO depth is 4" in the same PDF belongs to the SARADC DIGI controller section, not DAC — not transplantable.) |
| esp-chip-errata (`espressif/esp-chip-errata`) | HEAD `27c97ff8deaccf716474e2343502ffd5097d0c6f` (2026-12-11) | No: S31 errata summary lists only SPI-855, ECDSA_DS-836, RNG-891, SDC-892, RMT-897; `dac`/`pdma` 0 hits in the S31 summary, descriptions and revision history |
| IDF master | `5b795ce66ff460733a2b44a0c0dae1172a8222a3` (2026-12-14) — still HEAD at recheck | No (detail below) |
| IDF release/v6.1 | `f055aa2808c74600d73215977dc53365f2b4010d` (2026-12-09) — still branch HEAD | No: `dac_ll.h` and `dac_reg.h` byte-identical to master (sha256 `297b5e3d…` / `72fe4444…`); DAC caps identical |
| IDF tags v6.1.1 `051e4c4e…` (2026-11-13), v6.2-beta1 `9675f1c4…` (2026-12-04), v6.3-dev `fe3412a3…` (2026-11-11), v6.2-dev `6589ba9b…` (2026-05-25) | fetched this lane | No: `dac_reg.h` byte-identical to master at v6.1.1/v6.2-beta1/v6.3-dev; `dac_ll.h` differs only in size and still exposes only `dac_ll_dma_reset_fifo`; at these tags `SOC_DAC_SUPPORTED` is still commented out (`TODO: [ESP32S31] IDF-14767`) and CMakeLists has no generic backend — they predate the master generic enablement |
| IDF v6.1 tag `fff9895c…` (the engine pin) and v6.0 family (`662a3be3…`, v6.0.3 `76f5dedd…` 2026-08-31) | fetched this lane | No: v6.1 pin has `dac_reg.h`/`dac_struct.h` only (no S31 `dac_ll.h`, no generic `dac_dma.c`); v6.0 has no `soc/esp32s31` DAC headers at all (404) and no generic backend in CMakeLists |
| esp-technical-reference-manual-latex (`espressif/…`) | HEAD `26855e24e42e69dae1f836a4883049ad381ee505` (2026-12-14), `ESP32-S31/` 96 entries | No: no DAC folder (58 is TMPSEN, 59 ADC, 61 ANACOM); `pdma_empty`/`dac.*fifo` 0 hits |
| ROM ELF `web/wasm/fw/esp32s31_rev0_rom.elf` | sha256 `a52ad7513deb656a910a5740125f1cce2c7941f11ce57213b7b43aea93d5ab87` | No: `nm`/`strings` DAC hits are only PHY routines (`phy_dac_rate_set`, `phy_dac_scale_set`, `phy_pll_dac_mem_update`, `phy_tsens_dac_*`); no LP-DAC/PDMA routine, no `0x2081a000` reference in disassembly (corroboration only) |
| sbc-emu upstream (`joakimeriksson/sbc-emu`) | HEAD `46bf00642afa8d889dc948c6458a33b6d6ce79fe` (2026-12-11), sparse `espressif/` | No: `2081a000`/`LP_DAC`/`PDMA_EMPTY` 0 hits; its S31 `analog.rs` is the analog-I2C master at `0x2010_f800` |
| QEMU (`espressif/qemu`) | HEAD `093b0c343e5457f16ead57d89cf2a75361cf3acf` (2026-11-20) | No: no esp32s31 machine or DAC device in the tree (`2081a000`/`lp_dac` 0 hits in `hw/riscv`) |
| esp-emulator (`espressif/esp-emulator`) | HEAD `d145c96d921c1cdcde8d3329eb18a24797b55f71` (2026-12-12) | No: only `test_apps/smoke/sdkconfig.defaults.esp32s31` matches `s31`; 0 DAC/PDMA hits |
| Zephyr (`zephyrproject-rtos/zephyr`) | HEAD `a7341431cf37fc3d9bd44b7cd38be95b25d917f7` (2026-12-11), `drivers/dac/dac_esp32.c` | No: oneshot-only driver (`dac_ll_update_output_value`, `DT_DRV_COMPAT espressif_esp32_dac`); 0 hits for `s31`/`pdma`/`fifo` |
| esp-pac esp32s31 DAC API docs (docs.rs, generated) | latest at recheck | No: field descriptions propagate `need_des` (8 hits on the DAC index page), `fifo` 0 hits — generated from the same headers, not an independent source |
| Web/GitHub/forum/registry searches | this lane | No new primary source: symbol searches (`pdma_empty_int_raw`, `DAC_PDMA_EMPTY`, `SOC_DAC` FIFO) return only the IDF headers above and generated docs; the ESP32 forum S31 thread is bot-blocked to fetch and its indexed snippets state resolutions/pads only, no FIFO semantics; the component registry surfaces no S31 DAC-PDMA component |

## What remains sourced (unchanged, for the eventual implementation)

At IDF master `5b795ce6…` / release/v6.1 `f055aa28…`:

- Registers/bits: `PDMA_CFG` +0x8 (ALTER bit0 `dac_reg.h:164`,
  RESET_FIFO bit1 WT `:173`, TRANS bit2 `:181`), `PDMA_TIMER_CFG` +0xc
  (TIMER_EN bit0 `:194`, TIMER_TARGET [24:1] default 2 `:202`),
  `DATA_OUTPUT_CFG` +0x10 (PADn_DATA_SEL `:214-229`), `PDMA_EMPTY`
  INT_RAW bit31 `:400-406`.
- Caps: `SOC_DAC_SUPPORTED 1` (`soc_caps.h:28`), `SOC_DAC_CHAN_NUM 2` /
  `SOC_DAC_HS_RESOLUTION 10` / `SOC_DAC_RESOLUTION 12` (`:169-171`);
  FIFO-length caps are UART/LP-UART only (`:513-514`).
- ll helpers (579-line `dac_ll.h`): timer target `:536`, enable timer
  (TIMER_EN+TRANS together) `:546`, alternate mode `:562`, reset FIFO
  `:570` — the last helper in the file; no depth/empty helper.
- Driver format: resolutions >8 ⇒ u16 codes, 2 B/sample, unshifted
  (`dac_priv_common.h:100`; `dac_continuous.c:503-514,522`;
  `SOC_DAC_DMA_16BIT_ALIGN` undefined for S31).
- Data path: LP-AHB GDMA TX, trigger `GDMA_TRIG_PERIPH_DAC,0`
  (`generic/dac_dma.c:114`); start order GDMA-first then
  `dac_ll_dma_enable_timer(true)` (`:187`); completion via GDMA
  callbacks (`:133-136`), never the DAC interrupt block.
- Sibling contrast (API shape only, nothing transplanted): ESP32-S2's
  `dac_ll.h` likewise exposes only `dac_ll_dma_reset_fifo`/`_reset_fsm`
  for the FIFO and its `esp32s2/dac_dma.c` completes via SPI-DMA
  interrupts — i.e. DMA-side completion is the family pattern, but no
  sibling sources an S31 FIFO depth or `PDMA_EMPTY` level.

## Decision

Do not implement PDMA streaming. Generating FIFO words now would invent
the FIFO depth/width and the `PDMA_EMPTY` trigger condition.
`DacS31` keeps the sourced register latch (SINTX path + DAC→ADC2
loopback) unchanged; `TRANS` remains accepted-but-inert and
`PDMA_EMPTY` never raises, until a TRM DAC chapter or an ll helper
sources the depth and the EMPTY level.

Reproduction: re-fetch the URLs/revisions above and grep
`PDMA_EMPTY|need_des|SOC_DAC.*FIFO|fifo` in `dac_reg.h`, `dac_struct.h`,
`dac_ll.h`, `soc_caps.h`; `pdftotext` the TRM/datasheet PDFs and grep
`PDMA_EMPTY`, `DAC.*FIFO`, `to be added later`.
