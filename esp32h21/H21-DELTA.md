# ESP32-H21 delta checklist (H2 clone -> H21)

This crate was cloned from `esp32h2/` (crate/package/board strings renamed
`esp32h2`->`esp32h21`, `H2`->`H21` where they denote the chip; shared
`esp-periph`/`esp-soc` API names such as `UartLayout::C6`, `AhbLayout::C6`,
`LedcLayout::C6`, `PcntLayout::C6`, `EtmLayout::C6` and `GdmaH2::map_c6` keep
their spelling because those crates expose no H21 variant — `ChipPins::H21`,
`UartPins::H21`, `GpioLayout::H21` and a `SarAdc::new_h21` were added
additively, see the Applied table).

Sources are the locally installed IDF v5.5.4 headers
(`~/esp-idf-v5.5.4/components/soc/esp32h21/…`), read in full for
`soc_caps.h`, `soc.h`, `interrupts.h`, `reg_base.h` and `clk_tree_defs.h`
and diffed against the `esp32h2/` counterparts, verified present
2026-12-15. **Applied** = changed in this crate with a citation.
**Deferred** = still cloned-from-H2 behaviour; do not treat as H21 silicon
truth. The H21 caps file is largely commented out with `TODO: [ESP32H21]
IDF-xxxxx` markers: a commented cap means *not yet in IDF*, not absent
silicon, so every such peripheral keeps its H2-clone behaviour as a
Deferred row and is never claimed present **or** absent. Only a cap that
is absent entirely (not commented) or defined 0 was treated as a silicon
absence, following the H2 precedent. No register value below was invented:
anything not sourced stayed cloned and is listed as deferred. One
correction to the pre-audit peek that commissioned this crate:
`SOC_SDIO_SLAVE_SUPPORTED` is **commented** (`soc_caps.h:76`), not
defined, as-found in the file read for this audit.

## What H21 is, per headers (identity verdict)

From the unconditional (non-commented) defines alone, H21 is a **distinct
sibling chip in the same H-series platform family as H2, not a stepping of
it and not proven a successor product**: same single RV32 core
(`SOC_CPU_CORES_NUM (1U)`, PLIC, `SOC_CPU_HAS_CSR_PC`, `soc_caps.h:149-153`),
same 96 MHz PLL from a 32 MHz XTAL (`clk_tree_defs.h:59`;
`SOC_XTAL_SUPPORT_32M 1`, `soc_caps.h:84`), same APB 32 MHz and ROM-bootloader
CPU point 64 MHz (`soc.h:138-140`), same memory map sizes (320 KB HP SRAM
to `0x40850000`, 128 KB ROM mask window to `0x40020000`, 4 KB LP SRAM span
to `0x50001000` — the "16k LP memory" comment at `soc.h:162` is stale text
over a 4 KB span — flash window `0x42000000..0x43000000`, ROM stack
`0x4084f380`; `soc.h:150-167,205`), same systimer/timer-group shapes
(fixed ÷2 systimer divider `soc_caps.h:426`; 2 groups × 1 timer `:437-439`),
same AHB GDMA v1, 3 pairs (`:182-184`), shared I/D cache (`:145`) and
256-entry MMU (`ext_mem_defs.h:43,61`, identical file). Against that, the
proven differences are pin- and map-level, not a re-spin of H2: 26 GPIOs
(not 28), a C5-generation GPIO register map with a 9-bit OUT_SEL, EFUSE at
a different base, different PMU/CACHE register placement, different
UART0/SPI2/MSPI native pins, and a PCR with the CPU-period fields removed.
Product positioning (variant vs successor, radio fit) is **not** proven by
these headers: the radio caps are commented out (Deferred table), so this
crate claims only the above.

## Applied

| Area | H2 clone | H21 applied | Source (IDF v5.5.4) |
|---|---|---|---|
| Crate identity | `esp32h2`, `H2`, ROM `esp32h2_rev0_rom.elf` | `esp32h21`, `H21`, ROM `esp32h21_rev0_rom.elf` (conventional name; no such ELF exists upstream yet — Boot proof) | naming convention of the H2 crate; ROM gap below |
| Memory map | 320 KB HP SRAM, 128 KB ROM window, 4 KB LP SRAM, 16 MB flash window, ROM stack `0x4084_F380` | **Kept, sourced parity**: every value is identical in the H21 header | `soc/esp32h21/include/soc/soc.h:150-167` (IROM_HIGH hard-coded `0x43000000` at :151, same span as H2's page-size expression), `:205` (stack) |
| EFUSE base | `0x600B_0800` (block 0xb0, delta -0x800) | `0x600B_4000` (block 0xb4, no delta); register offsets verified unchanged (all 116 common `efuse_reg.h` register offsets identical, DATE default `35684640` at `efuse_reg.h:2701`) | `soc/esp32h21/register/soc/reg_base.h:58` |
| Interrupt numbering | H2 table, COUNT=65 | **Kept**: the H21 enum is the same order with the same values (PMU=0 … ECDSA=64, MAX=65); only names changed (`ETS_I2S1_INTR_SOURCE`, `ETS_USB_INTR_SOURCE`, `ETS_PWM_INTR_SOURCE`, `ETS_GPSPI2_INTR_SOURCE`, …) and H2's explicit `=48` anchor is implicit here, landing on the same value | `soc/esp32h21/include/soc/interrupts.h:19-84` (APB_ADC :67, PWM :68, ECDSA :83, MAX :84) |
| Interrupt-matrix status regs | `+0x104` status, ECDSA map `+0x100` | **Kept**: all 69 common `interrupt_matrix_reg.h` register offsets identical (I2S map renamed `I2S1`) | `register/soc/interrupt_matrix_reg.h:784,796` |
| Peripheral bases | H2 map | **Kept**: every numeric base is identical except GPIO_EXT and EFUSE (next rows). Name-only renames in the header (UART0, SPIMEM0/1, I2C0/1, TIMERG0/1, I2S0, MCPWM0, GPSPI2, ECC) change no address. Macros with no H2 device behind them (`DR_REG_LP_IO`/`OTP_DEBUG`/`MISC`, `IEEE802154_REG_BASE`) are absent from the H21 file; the radio keep is Deferred below | `register/soc/reg_base.h:9-65` (whole file) |
| GPIO_EXT base | `0x6009_1F00` | `0x6009_1E00` recorded; the ext register *detail* is Deferred (its offsets all differ — Deferred table) | `register/soc/reg_base.h:42` |
| CPU clock 96 MHz | 96 MHz (`SOC_CPU_CLK_SRC_PLL`), XTAL 32, APB 32, systimer ÷6 = XTAL÷2 fixed, RTC slow ÷706 | **Kept, sourced parity**: PLL 96 MHz and XTAL 32 MHz are unconditional in the H21 headers | `clk_tree_defs.h:59` (PLL 96 MHz), `soc.h:139-140`, `soc_caps.h:84,426`; `clk_tree_defs.h:47-48` (RC_FAST 8.5 MHz, RC_SLOW 136 kHz approx, same as H2) |
| PCR readbacks | SYSCLK_CONF +0x10c XTAL 32/HS_DIV 2, FREQ_QUERY_0 +0x120 PLL 96/FOSC 8, PLL_DIV_CLK_EN +0x124 seed `0x3f`, DATE `35717248`, CPU_WAITI_CONF +0x110 `\|0x5`, BUS_CLK_UPDATE +0x148 self-clear | Same offsets/seeds (all 84 common `pcr_reg.h` register offsets identical), with two sourced changes: DATE is `37786000`, and CPU_WAITI_CONF has no CPUPERIOD/PLL_FREQ fields on H21 — only `CPU_WAIT_MODE_FORCE_ON` bit 3 (default 1) — so the readback ORs `0x8`, not `0x5` | `pcr_reg.h:1837-1869` (SYSCLK_CONF), `:1868-1887` (CPU_WAITI_CONF: FORCE_ON bit 3 default 1 at :1872-1878), `:1946-1961` (FREQ_QUERY_0), `:1965` (PLL_DIV_CLK_EN), `:2189-2192` (BUS_CLK_UPDATE +0x148), `:2242-2243` (DATE 37786000) |
| PCR READY bits | RO `*_READY` bits ORed 1 at the H2 conf offsets | **Kept**: common PCR register offsets are identical, so the same conf-offset mask applies | `register/soc/pcr_reg.h` (offset-identical to H2 for all 84 common registers) |
| Timer groups: one timer per group | `with_timers_per_group(1, 1)` | **Kept, sourced parity** | `soc_caps.h:437-439` (`SOC_TIMER_GROUPS (2)`, `..._TIMERS_PER_GROUP (1U)`, total 2) |
| GPIO count and map | 28 pins, canonical C6 offsets (`ChipPins::H2`, `GpioLayout::C6`), software signal 128 | **26 pins on the C5-generation map**: additive `GpioLayout::H21` (ENABLE +0x34, IN +0x64, STATUS +0x74, PROCPU_INT +0xa4, PIN0 +0xd4, FUNC_IN_SEL +0x2d4, FUNC_OUT_SEL +0xad4 — the C5 offsets) with its own `input_select` field (bit 7 here, not the C5's bit 8); additive `ChipPins::H21` (valid `(1<<26)-1`, input_select `0x80`, output_mask `0x3ff`, mux_base 0). `gpio_state` refuses pin > 25; the IO_MUX pad-write hook covers pads 0..25 at `+0x0` | `soc_caps.h:195,214-218` (26 pins, IN/OUT max 25, digital mask `0x3FFF81F`: GPIO0..4 + 12..25); `register/soc/gpio_reg.h:65` (ENABLE +0x34), `:101` (IN +0x64), `:113` (STATUS +0x74), `:149` (PROCPU_INT +0xa4), `:185` (PIN0 +0xd4), `:1715` (FUNC0_IN_SEL +0x2d4), `:1731-1734` (SIG0_IN_SEL bit 7), `:4172-4197` (FUNC0_OUT_SEL +0xad4, OUT_SEL bits[8:0] default 256, OUT_INV bit 9, OE_SEL bit 10, OE_INV bit 11); `register/soc/io_mux_reg.h:151,157` (MAX_PAD 25, GPIO0 pad at +0x0) |
| GPIO matrix electricals | OUT_SEL default/ software signal 128, 8-bit OUT_SEL | Software signal **256**: 9-bit OUT_SEL, reset fill 256 (the `with_layout` default, no 128 override) | `gpio_reg.h:4173` (OUT_SEL default 256); `soc/gpio_sig_map.h:262` (`SIG_GPIO_OUT_IDX 256`, H2: 128 at its :253) |
| LEDC/MCPWM matrix decode | `LedcLayout::C6` (8-bit), `Mcpwm::new(87, 8)` | `LedcLayout::H21` (additive shared variant: C6 register behaviour, 9-bit decode) and `Mcpwm::new(87, 9)` — OUT_INV is bit 9, not bit 8, on H21 | `gpio_reg.h:4173,4182` (OUT_SEL [8:0], OUT_INV bit 9); `ledc_reg.h` offsets identical to H2 (parity row below) |
| LP-function pins | GPIO7~14 LP (H2 comment) | GPIO5~11 remain LP function; RTCIO count 7 (H2: 8) — recorded here; wake/hold behaviour itself is the cloned LP model (Deferred) | `soc_caps.h:203,233` |
| SARADC channels | 5 channels, `SarAdc::new_h2` table ch0..4 -> GPIO1..5 | Count **kept sourced** (5); table kept via additive `SarAdc::new_h21` but **Deferred-unsourced** (see Deferred ADC row) | `soc_caps.h:105-107` (`SOC_ADC_PERIPH_NUM (1U)`, channel num (5)) |
| UART0 native pins | TX GPIO24 / RX GPIO23, function 0 (`UartPins::H2`) | TX GPIO16 / RX GPIO15, function 0 (`UartPins::H21` additive; matrix signals 6/9 unchanged) | `soc/uart_pins.h:15-16`; `register/soc/io_mux_reg.h:225,229` (FUNC_U0RXD_U0RXD / FUNC_U0TXD_U0TXD = 0); `soc/gpio_sig_map.h` (U0RXD/U0TXD idx 6, same values as H2) |
| SPI2 native pins | func 2, CLK GPIO4 / MOSI GPIO5 / MISO GPIO0 / CS [GPIO1] | func 2, CLK GPIO2 / MOSI GPIO3 / MISO GPIO4 / CS [GPIO12] (HD GPIO1, WP GPIO0) | `soc/spi_pins.h:20-26` |
| MSPI flash pins | H2 iomux pins (HD 18, WP 17, CS0 15, CLK 19, MOSI 20, MISO 16) | Shifted (HD 23, WP 22, CS0 20, CLK 24, MOSI 25, MISO 21) — recorded; the SpiMem model is not pin-routed, so no behaviour changes | `soc/spi_pins.h:11-17` |
| Cache controller | FREEZE +0x2c, LOCK +0x88, SYNC +0x98, PRELOAD +0xd8, AUTOLOAD +0x134, DATE `35680848` | All five modelled offsets +4 and DATE `37782016` (the H21 cache map is shifted one register) | `register/soc/cache_reg.h:98` (FREEZE +0x30), `:242` (LOCK +0x8c), `:322` (SYNC +0x9c), `:423` (PRELOAD +0xdc), `:485` (AUTOLOAD +0x138), `:1317-1318` (DATE +0x3fc, default 37782016) |
| PMU modelled offsets | HP INT_RAW +0x160 set, LP set +0x170, LP_CPU_PWR0/1 +0x180/+0x184, COMM +0x188; sleep CNTL0 +0x120, CNTL2 +0x128, STATUS0 +0x140 | Shifted: HP set +0x174 (RAW/ST/ENA/CLR), LP set +0x184, PWR0 +0x194, PWR1 +0x198, COMM +0x19c; CNTL0 +0x134, CNTL2 +0x13c, STATUS0 +0x154 (crate-local `Pmu`/`sleep.rs` constants) | `register/soc/pmu_reg.h:3240` (INT_RAW +0x174), `:3280` (HP_INT_ST +0x178), `:3320` (ENA +0x17c), `:3360` (CLR +0x180), `:3400` (LP_INT_RAW +0x184), `:3489` (LP_INT_ST +0x188), `:3756` (LP_CPU_PWR0 +0x194), `:3843` (HP_LP_CPU_COMM +0x19c), `:2957` (SLP_WAKEUP_CNTL0 +0x134), `:2988` (CNTL2 +0x13c), `:3095` (STATUS0 +0x154) |
| LP_TIMER update latch | bit 28 | **bit 27** (`LpSys` latch/self-clear mask) | `register/soc/lp_timer_reg.h:49-55` (`LP_TIMER_MAIN_TIMER_UPDATE` bitpos [27]) |
| Wi-Fi MAC absent | No device; trait defaults error | **Kept**: no `SOC_WIFI_SUPPORTED` anywhere in the H21 caps file and no WIFI_MAC base in `reg_base.h` (both greps empty, as on H2) — an absent cap, not a commented one | `soc_caps.h` (0 hits), `register/soc/reg_base.h` (whole file) |
| GDMA / PSRAM parity | AHB v1, 3 pairs; `has_psram = false` | **Kept, sourced parity**: AHB version/pairs identical; neither caps file defines any SPIRAM/PSRAM cap, so no-PSRAM is parity, not a guess | `soc_caps.h:182-184`; PSRAM: 0 hits in both caps files |
| Shared-model register offsets | H2 shared models | **Kept as sourced parity** for every block whose common register offsets are identical H2↔H21: AES, APB_SARADC, ASSIST_DEBUG, DS, ECC_MULT, ECDSA, EFUSE, GDMA, HMAC, HP_APM, I2C_ANA_MST, I2S, INTMTX, INTPRI, LEDC, LP_AON, LP_APM, LP_CLKRST, LP_TIMER, LP_WDT, LPPERI, MCPWM, MEM_MONITOR, PARL_IO, PCR, PLIC, RMT, RSA, SHA, SOC_ETM, SYSTIMER, TEE, TRACE, TWAI, UHCI, USB_SERIAL_JTAG (0 offset diffs among common registers, `register/soc/*_reg.h` whole-file offset diff, 2026-12-15) | diff evidence in commit; exceptions are the Applied rows above and the Deferred PCNT/PAU/GPIO_EXT rows |
| Board names (strings only) | `waveshare-h2-lcd147`, `xiao-esp32h2` | `waveshare-h21-lcd147`, `xiao-esp32h21` (pinouts cloned, see Deferred) | renaming per task; no H21 board pinout sourced — see Deferred |
| Wasm / CLI routing | `MachineKind::H2` + factory/board arms + `attach_devices` arm; CLI `--chip esp32h2|h2` with `setup_h2` | `MachineKind::H21` + `new_impl` arm (bare `esp32h21`/`h21` and the board names, board wrapped + attached exactly like the H2 arm) + `attach_devices` arm + bridge allowlist; CLI `--chip esp32h21|h21` with a cloned `setup_h21` (EFUSE base `0x600B4000`, Wi-Fi flags refused up front) | mechanical mirror of the H2 arms in `wasm/src/lib.rs`/`machine.rs` and `cli/src/lib.rs` |

## Deferred (cloned-from-H2, needs H21 work)

| Area | Status / why deferred | Source for the real H21 value |
|---|---|---|
| Radio (BLE + IEEE 802.15.4) | **All radio caps commented**: `SOC_BT_SUPPORTED`, `SOC_IEEE802154_SUPPORTED`, `..._BLE_ONLY` (`soc_caps.h:27-29`) and the whole BLE block (`:563-571`) are `//`-commented with no TODO id; `IEEE802154_REG_BASE` has no macro in `reg_base.h`, and `PWDET_CONF_REG 0x600A0810` itself carries `TODO ... need check` (`reg_base.h:65`). The cloned radio/`ModemBb`/BLE-hook model is kept **without claiming the silicon has or lacks the radio**. (Hints only, not applied: the interrupt enum still enumerates BT/ZB sources, `interrupts.h:36-40`, and PM caps say "modem includes BLE and 15.4", `soc_caps.h:528`.) | `soc_caps.h:27-29,563-571`; `register/soc/reg_base.h:65` |
| USB-Serial/JTAG | Cap commented `TODO IDF-11616` (`soc_caps.h:31`); base macro present (`0x6000F000`, `reg_base.h:24`). Shared `UsbSerialJtag` model kept as the H2 clone, register detail not re-audited | `soc_caps.h:31`; `reg_base.h:24` |
| ETM | `SOC_ETM_SUPPORTED` commented `TODO IDF-11576` (`soc_caps.h:72`), `SOC_TIMER_SUPPORT_ETM` commented (`:443`), `SOC_GDMA_SUPPORT_ETM` commented (`:185`); `soc_etm_source.h` is missing whole H2 blocks (PCNT events 45-47, PDMA 104-109, UART 111-124, SPI 125, I2C 130, LCDCAM 131, CAN 132, RTC tasks) while every *common* define has the H2 value. `EtmLayout::C6` numbering kept as H2-verified clone, not H21 truth | `soc_caps.h:72,185,443`; `soc/soc_etm_source.h` vs H2 (missing-name diff) |
| TWAI | Cap commented `TODO IDF-11574` (`soc_caps.h:71`), detail caps commented (`:451-455`); base `0x6000C000` and sigmap `TWAI0_*` 73-76 present. Single-TWAI clone kept | `soc_caps.h:71,451-455`; `reg_base.h:21`; `soc/gpio_sig_map.h` TWAI0 rows |
| PARLIO | Cap commented `TODO IDF-11570, IDF-11572` (`soc_caps.h:73`), detail caps commented (`:340-348`); base present. Clone kept (TX bit only, as on H2) | `soc_caps.h:73,340-348`; `reg_base.h` PARL_IO base |
| SDIO slave | Cap **commented** (`soc_caps.h:76`, no TODO id — contrary to the commissioning peek), no HINF/SLC/SLCHOST bases. Device stays unmounted **as on H2, without an absent-silicon claim** | `soc_caps.h:76`; `reg_base.h` (whole file) |
| LP core / ULP | `SOC_ULP_SUPPORTED` commented (`soc_caps.h:34`), no LP-core cap; `soc.h` carries no LP-core window. Pump stays disabled as on H2, Deferred | `soc_caps.h:34` |
| Commented-cap peripherals kept cloned | Each of these caps is `//`-commented in IDF v5.5.4, so the H2 clone behaviour is kept and **not** claimed as H21 silicon: ADC digital controller (`soc_caps.h:20,100-104,127-135`), ANA_CMPR enable (`:21`; NUM/share defined `:242-243`, still unmodelled as on H2), DEDICATED_GPIO (`:22`), TEMP_SENSOR (`:32`), I2S (`:39`, detail `:267-279`), SDM (`:40`), LEDC (`:42` IDF-11568; only `SOC_LEDC_CHANNEL_NUM (6)` defined at `:283` with a check-todo), COEXISTENCE (`:45`), BOD (`:55`, though brownout-reset is defined `:142`), APM (`:56`), PMU/LP_TIMER/LP_AON/LP_PERIPHERALS enables (`:57-60`; bases present), CLK_TREE (`:61` IDF-11521 — so the header's `#if SOC_CLK_TREE_SUPPORTED` XTAL fallbacks for GPTIMER/UART/SPI clock defaults, `clk_tree_defs.h:161-177,199-215,240-253`, are not modelled; devices tick on the nominal domains as on H2), ASSIST_DEBUG (`:62`), RNG (`:65`), REG_I2C (`:67`; base macro present with need-check todo, `reg_base.h:64`), PHY (`:68`), PCNT (`:69`), MCPWM (`:70`), RMT (`:74`), LIGHT/DEEP_SLEEP and PM (`:78-81`), MMU page-size-configurable (`:164-165`; `ext_mem_defs.h` identical so the 256-entry guest-selectable-page clone is kept), GPIO glitch-filter + ETM-extension caps (`:196-197,201`) | per-row `soc_caps.h` lines in the Status column |
| GPIO_EXT detail | Base moved (Applied), but all 32 common `gpio_ext_reg.h` register offsets differ from H2 (the H21 file is written against `DR_REG_GPIO_BASE`, e.g. ETM_EVENT_CH0 at GPIO+0x118, `gpio_ext_reg.h:408`, vs H2's EXT+0x60) and the ETM/glitch caps are commented. The cloned ext/ETM-task behaviour is kept Deferred | `register/soc/gpio_ext_reg.h` (offset diff vs H2); `soc_caps.h:196-197,201` |
| PCNT register map | Caps commented (above) **and** 22 of 26 common `pcnt_reg.h` offsets differ from H2 (e.g. INT_ENA at `+0x58` H21 vs `+0x48` H2, `pcnt_reg.h:935` vs H2 :859). `PcntLayout::C6` clone kept Deferred — a guest writing the H21 INT_ENA will not land on the modelled word | `soc_caps.h:69,298-302`; `register/soc/pcnt_reg.h` (offset diff) |
| PAU register map | 6 common `pau_reg.h` offsets differ; no PAU device is modelled on H2 either (block falls to misc RAM), so nothing to apply yet | `register/soc/pau_reg.h` (offset diff) |
| ADC channel table | `soc/esp32h21/include/soc/adc_channel.h` is empty (licence + `#pragma once`, 0 defines — the H2 file maps ch0..4 to GPIO1..5 at its :8-19). `SarAdc::new_h21` reuses the H2 table and the `GPIO1..=5` host seam **as a clone**, not as sourced H21 pinout; only the 5-channel count is sourced (`soc_caps.h:106`) | `soc/adc_channel.h` (whole file); `soc_caps.h:105-107` |
| EFUSE field layout | Only the base and the register *offsets* are verified (Applied). The word/bit seeding in `efuse_h21` (wafer/pkg/block-version/flash-cap, MAC words) is the H2 clone's, flagged in-code as unverified for H21 | `reg_base.h:58`; `register/soc/efuse_reg.h` (offsets identical) |
| GPIO signal routing remaining | `ChipPins::H21`, the 26-pin count, the C5-generation offsets, pads from +0x0, the 256 fill, IN_SEL bit 7, and the UART0/SPI2 native tuples are applied. Still cloned from H2: individual peripheral signal numbers beyond the sigmap values verified identical (the H21 `gpio_sig_map.h` values match H2 for every common non-MODEM_DIAG name; MODEM_DIAG moved to 128+ and `SIG_GPIO_OUT` to 256 — the latter applied, the former unused by the model) | `soc/gpio_sig_map.h` (value diff vs H2) |
| Boards | `waveshare-h21-lcd147` / `xiao-esp32h21` are the H2 boards renamed; their pin wiring (BOOT/LED/RF-switch/LCD pins) is **not** sourced for any real H21 board. Treat as bare-module stand-ins until an H21 board is defined | — (no source; rename only) |
| LP peripheral detail | LP_AON/LP_WDT/LP_TIMER/LP_CLKRST/LPPERI register models cloned (their register offsets are identical H2↔H21 — Applied parity row; bases in `reg_base.h:50-57`). Blocks with no H21 base macro (`LP_IO`, `OTP_DEBUG`) fall to misc RAM as on H2. No LP-core wake behaviour exists to model (Deferred LP-core row) | `reg_base.h:50-57` |
| Comment citations | In-code `soc/esp32h2/…` citations were renamed to `soc/esp32h21/…` with the H2 line numbers. Only citations added/edited for the Applied rows above were re-verified against the H21 headers; the rest are pointers to the corresponding H21 file, not verified line numbers | — |
| Boot / mask ROM | **Deferred — no ROM ELF to boot against.** Evidence 2026-12-15: the `esp-rom-elfs` releases `20260528` and `20260313` tarballs (streamed listings, nothing extracted to disk) contain no `*h21*` ELF (`20260528` matches only `esp32h2_rev0_rom.elf`); the local `~/.espressif/tools/esp-rom-elfs/20241011/` likewise has only `esp32h2_rev0_rom.elf`. The hermetic boot proof (below) is the boot evidence until Espressif ships an H21 ROM ELF; the `external_*` tests name the file they need | esp-rom-elfs release listings 20260528/20260313 (see commit) |

## Boot proof

- Hermetic (no ROM/firmware): `esp32h21/tests/boot_proof.rs::
  boot_sequence_registers_and_uart0_output` — SocBus construction at the
  H21 map (320 KB HP SRAM, 128 KB ROM window, 4 KB LP SRAM), EFUSE
  readback at the moved base `0x600B4000`, H21 interrupt matrix (UART0 =
  source 33, status at +0x104, ECDSA = last map at +0x100), 256-entry MMU
  entry 255, PCR readbacks (XTAL 32 at +0x10c, PLL 96/FOSC 8 at +0x120,
  CPU_WAIT_MODE_FORCE_ON at +0x110, BUS_CLK_UPDATE self-clear), CACHE DATE
  at the H21 value, ROM-stack boot entry, synthetic SRAM program printing
  `H21\n` on UART0.
- Mask ROM: **Deferred** — no `esp32h21` ROM ELF exists upstream as of
  2026-12-15 (evidence in the Deferred table). `external_h21_mask_rom_
  boots_to_serial` and `external_h21_rom_to_app_boots_to_serial` are
  ignored `external_*` tests that fail naming the needed inputs
  (`esp32h21_rev0_rom.elf`, plus a merged H21 flash image in
  `ESP32SIM_H21_MERGED_BIN` for the ROM-to-app test), ready to run
  verbatim once the ELF ships. No banner is quoted here because none was
  observed — quoting the H2 banner in an H21 file would be fabrication.
