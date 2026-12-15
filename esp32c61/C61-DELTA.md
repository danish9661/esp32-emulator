# ESP32-C61 delta checklist (C6 clone -> C61)

This crate was cloned from `esp32c6/` (crate/package/board strings renamed
`esp32c6`->`esp32c61`, `C6`->`C61` where they denote the chip; shared
`esp-periph`/`esp-soc` API names such as `UartLayout::C6`, `AhbLayout::C6`,
`LedcLayout::C6`, `EtmLayout::C6` and `GdmaH2::map_c6` keep their C6 spelling
because those crates expose no C61 variant — `ChipPins::C61`,
`GpioLayout::C61` and a `SarAdc` C61 channel table were added additively, see
the Applied table).

Sources are the locally installed IDF v5.5.4 headers
(`~/esp-idf-v5.5.4/components/soc/esp32c61/…`), verified present 2026-12-15,
plus the ESP32-C61 TRM v1.0 citations already used by this workspace's SDIO
code (`esp32/src/periph.rs:1658-1659`, Register 31.4 `HINF_CIS_CONF_Wn`).
**Applied** = changed in this crate with a citation. **Deferred-unverified** =
still cloned-from-C6 behaviour; do not treat as C61 silicon truth. No register
value below was invented: anything not sourced stayed cloned and is listed as
deferred.

Headline vs the H2 clone: the C61 diverges from the C6 far more than the H2
did — it is a CLIC chip (`SOC_INT_PLIC_SUPPORTED 0`, `SOC_INT_CLIC_SUPPORTED
1`), has a 512-entry MMU with a PSRAM bit, GDMA v2 with 2 pairs, PSRAM support,
an analog comparator, and *no* AES/RSA/DS/HMAC/MPI, MCPWM, PCNT, RMT, TWAI,
PARLIO, SDM, UHCI, LP core, LP UART or LP I2C (three independent IDF signals
agree on each removal: no `soc_caps.h` define, no `reg_base.h` base macro, no
`interrupts.h` source, and no clock section in `clk_tree_defs.h`).

## Applied

| Area | C6 clone | C61 applied | Source (IDF v5.5.4) |
|---|---|---|---|
| HP SRAM size | 512 KB, high `0x4088_0000` | 320 KB, high `0x4085_0000` (`bus::SRAM_HIGH`) | `soc/esp32c61/include/soc/soc.h:159` (`SOC_IRAM_HIGH`/`SOC_DRAM_HIGH` 0x40850000) |
| ROM window | `0x4000_0000..0x4005_0000` (320 KB) | `0x4000_0000..0x4004_0000` (256 KB, `ROM_HIGH`) | `soc.h:155` (`SOC_IROM_MASK_HIGH 0x40040000`) |
| ROM boot stack | `0x4087_E000` | `0x4084_EA70` (`soc.rs` `boot_core`, exact `SOC_ROM_STACK_START`) | `soc.h:198` |
| Flash window + MMU entries | 16 MB window `0x4200_0000..0x4300_0000`, 256 entries | 32 MB window `0x4200_0000..0x4400_0000` (`FLASH_HIGH`), 512 entries (`MMU_ENTRIES`) | `soc.h:148` (`SOC_IROM_HIGH 0x44000000`); `soc/esp32c61/include/soc/ext_mem_defs.h:68` (`SOC_MMU_ENTRY_NUM 512`) |
| MMU entry bits | VALID bit 9 (`1<<9`), page field `& 0x1ff` | VALID bit 10 (`1<<10`); bit 9 is `SOC_MMU_ACCESS_SPIRAM` (stored, PSRAM backing deferred — see Deferred) | `ext_mem_defs.h:49-50` |
| Interrupt source numbering | C6 table (WIFI_MAC=0 … ECC=76, COUNT=77) | C61 table (66 sources, COUNT=66): WIFI_MAC 0, WIFI_MAC_NMI 1, WIFI_PWR 2, WIFI_BB 3, BT_MAC 4, BT_BB 5, BT_BB_NMI 6, LP_TIMER 7, COEX 8, BLE_TIMER 9, BLE_SEC 10, I2C_MST 11, ZB_MAC 12, PMU 13, EFUSE 14, LP_RTC_TIMER 15, LP_WDT 16, LP_PERI_TIMEOUT 17, LP_APM_M0 18, FROM_CPU0..3 19..22, ASSIST_DEBUG 23, TRACE 24, CACHE 25, CPU_PERI_TIMEOUT 26, GPIO_PRO 27, GPIO_EXT 28, PAU 29, HP_PERI_TIMEOUT 30, MODEM_PERI_TIMEOUT 31, HP_APM_M0..M3 32..35, CPU_APM_M0/M1 36/37, MSPI 38, I2S0 39, UART0 40, UART1 41, UART2 42, LEDC 43, USB_SERIAL_JTAG 44, I2C_EXT0 45, TG0_T0/T1/WDT 46/47/48, TG1_T0/T1/WDT 49/50/51, SYSTIMER_T0..T2 52..54, APB_ADC 55 (= TEMPERATURE_SENSOR), SLC0 56, SLC1 57, DMA_IN_CH0/1 58/59, DMA_OUT_CH0/1 60/61, GSPI2 62, SHA 63, ECC 64, ECDSA 65, MAX 66. Removed vs C6: LP_UART 16, LP_I2C 17, LP_APM0, UHCI0, TWAI0/1, RMT, MCPWM0 61, PCNT, PARL_IO, SLC (old name), DMA_IN/OUT_CH2, AES, RSA. New vs C6: UART2, CPU_APM_M0/M1, SLC1, ECDSA, split GPIO_PRO/GPIO_EXT | `soc/esp32c61/include/soc/interrupts.h:19-86` (implicit enum order; `ETS_UART2_INTR_SOURCE` :61, `ETS_APB_ADC_INTR_SOURCE` :74, `ETS_SLC1_INTR_SOURCE` :77, `ETS_ECDSA_INTR_SOURCE` :85) |
| Interrupt-matrix status regs | `+0x134..=0x13c` (77*4) | `+0x108..=0x110` region (STATUS_REG_0 at +0x108); CLOCK_GATE at +0x128; last map (ECDSA) at +0x104 | `soc/esp32c61/register/soc/interrupt_matrix_reg.h:1271` (STATUS_REG_0 +0x108), `:1385` (CLOCK_GATE +0x128), `:1252` (ECDSA map +0x104) |
| UART2 (third HP UART) | UART0/1 at blocks 0x00/0x01, LP UART in console slot 3 | UART2 mounted at block 0x06 (`0x6000_6000`, the slot RMT occupied on C6), source UART2=42; console slot 3 now carries UART2 (no `[lp] ` tag — the LP UART device is removed, below) | `soc/esp32c61/register/soc/reg_base.h:14` (`DR_REG_UART2_BASE 0x60006000`); `soc_caps.h:424` (`SOC_UART_HP_NUM (3)`, no `SOC_UART_LP_NUM`) |
| EFUSE base | `0x600B_0800` | `0x600B_4800` (device-set delta moved; the LP-domain aliasing at block 0xb0 is reworked accordingly) | `reg_base.h:55` (`DR_REG_EFUSE0_BASE 0x600B4800`) |
| GPIO_EXT base | `0x6009_1F00` | `0x6009_1E00` (device-set block moved) | `reg_base.h:36` (`DR_REG_GPIO_EXT_BASE 0x60091E00`) |
| ECDSA register block | No device model, no interrupt source (on C6) | `RegRam` storage at `0x6008_E000` (block 0x8e), source ECDSA=65 wired in the device set. Engine not modelled (storage only, START has no effect — named in deferred) | `reg_base.h:33` (`DR_REG_ECDSA_BASE`); `soc_caps.h:67` (`SOC_ECDSA_SUPPORTED`); `interrupts.h:85` |
| Removed devices (silicon absences) | AES (0x88), RSA (0x8a), RMT (0x06), MCPWM (0x14), PCNT (0x12), TWAI0/1 (0x0b/0x0d), PARLIO (0x15), XTS_AES flash-enc block (0x02 range), LP UART (LP block) mounted | **Devices unmounted**: their blocks fall to misc RAM like any unmodelled block. The shared `esp-periph` structs stay (fields kept for the machine report/seams), but nothing is reachable at the C6 addresses and no interrupt source exists for them. Tests for the removed devices are dropped (see commit notes). DS/HMAC/MPI were never mounted as separate devices on C6 either and stay absent | `soc_caps.h`: no `SOC_AES_SUPPORTED`/`SOC_RSA_*`/`SOC_MCPWM_SUPPORTED`/`SOC_PCNT_SUPPORTED`/`SOC_RMT_SUPPORTED`/`SOC_TWAI_SUPPORTED`/`SOC_PARLIO_SUPPORTED`/`SOC_SDM_SUPPORTED`/`SOC_UHCI_SUPPORTED`/`SOC_MPI_SUPPORTED`/`SOC_HMAC_SUPPORTED`/`SOC_DIG_SIGN_SUPPORTED` (C6 defines all at its soc_caps.h:23-62 etc.); `reg_base.h` (whole file: no AES/RSA/DS/HMAC/MCPWM/PCNT/RMT/TWAI/PARL bases, 55 bases vs C6's 72); `interrupts.h` (sources above); `clk_tree_defs.h` (no MCPWM/RMT/TWAI/PARLIO/SDM clock sections) |
| LP core / ULP absent | LP core hart pumped from the bus tick (`pump_lp`, PMU triggers, LP timer wake) | **Pump disabled**: `pump_lp` never instantiates the LP hart (the always-on LP register blocks — LP_CLKRST/LP_AON/LP_TIMER/LP_WDT/PWR — stay modelled; `lp_core` integration test dropped). There is no LP ROM/RAM program a C61 guest can run | `soc_caps.h`: no `SOC_LP_CORE_SUPPORTED` and no `SOC_ULP_SUPPORTED` (C6: `soc_caps.h:40-41`); no `SOC_LP_PERIPHERALS_SUPPORTED` either |
| LP UART / LP I2C absent | LP UART device in console slot 3; LP I2C at `0x600B_1800` | **LP UART device removed**; console slot 3 takes UART2 (above). LP_I2C was misc RAM on C6 and stays absent | `soc_caps.h:424` (`SOC_UART_HP_NUM (3)`; no `SOC_UART_LP_NUM`/`SOC_UART_HAS_LP_UART` — C6 caps define both); `soc_caps.h:227` (`SOC_I2C_NUM (1U)` — HP only; no `SOC_LP_I2C_SUPPORTED`); `reg_base.h`: no LP_UART/LP_I2C base |
| CPU clock 160 MHz | 160 MHz clone point (`PLL_F160M` = 480/3) | **160 MHz kept, now sourced for C61**: XTAL 40 MHz, SPLL 480 MHz ÷3 = PLL_F160M is a CPU clock source; the model keeps the nominal point (the bootloader's 80 MHz BTLD point is `soc.h:135`). No PCR readback values were re-derived beyond the BUS_CLK_UPDATE row below (see Deferred clock row) | `soc/esp32c61/include/soc/clk_tree_defs.h:70` (`SOC_CPU_CLK_SRC_PLL_F160M`), `:105` (`SOC_XTAL_FREQ_40M`), `:125` (PLL_F160M = SPLL÷3); `soc.h:135` (BTLD 80 MHz) |
| PCR offsets: LEDC / ETM / UART | LEDC_CONF +0x34, LEDC_SCLK_CONF +0x38; ETM_CONF +0x98; UART0/1 SCLK at +0x4/+0x10 | LEDC_CONF/SCLK_CONF **unchanged** (+0x34/+0x38 — the C6 clone's hooks stay correct); ETM_CONF moved to +0x13c; UART1_SCLK_CONF +0x10 unchanged, UART2_SCLK_CONF +0x1c new (no hook — UART2 clocks are not modelled, as on C6) | `soc/esp32c61/register/soc/pcr_reg.h:413,439` (LEDC), `:2122` (ETM_CONF), `:43,131,219` (UART0/1/2 SCLK) |
| PCR SYSCLK readbacks | C6 offsets: SYSCLK_CONF +0x110 (XTAL 40), FREQ_QUERY_0 +0x124 (PLL 480/FOSC 20), PLL_DIV_CLK_EN +0x128 seed `0x3f` | **Offsets moved, values kept**: seeds now written at SYSCLK_CONF +0xe8, FREQ_QUERY_0 +0xfc, PLL_DIV_CLK_EN +0x100. (C6 AHB seed `0x300` at +0x11c dropped with its offset, as on H2.) | `pcr_reg.h:1621` (SYSCLK_CONF +0xe8), `:1741` (FREQ_QUERY_0 +0xfc), `:1760` (PLL_DIV_CLK_EN +0x100); C6 offsets at C6 `pcr_reg.h:1599,1698,1748,1767` for contrast |
| PCR BUS_CLK_UPDATE self-clear | RegRam storage (bit stuck; the C6 clone has no working clear) | Bit 0 cleared on write at `+0x120` (`v & !1`): written 1 to apply pending SYSCLK/CPU_FREQ/AHB_FREQ writes, hardware (WTC) clears it when the update lands. Without this the 2nd-stage bootloader's CPU-clock switch polls `PCR+0x120` bit 0 forever (the H2 ROM→app stall class) | `pcr_reg.h:1998` (`PCR_BUS_CLK_UPDATE_REG +0x120`); C61 `CPU_FREQ_CONF` +0xf0 (`:1686`), `AHB_FREQ_CONF` +0xf4 (`:1700`) |
| Timer groups: one timer per group | Shared `TimerGroup` kept two timers/group (as cloned) | `TimerGroup::with_timers_per_group(1, 1)` in both groups: the T1 window reads 0 / writes ignored, T1 never ticks. WDT INT bit stays 1 (C61 register bit, unchanged from C6) | `soc_caps.h:373` (`SOC_TIMER_GROUP_TIMERS_PER_GROUP (1U)`); C61 `interrupts.h` TG sources T0/T1/WDT per group |
| GPIO count | 31 pins accepted (`pin > 30` refused in `gpio_state`; `ChipPins::C6`) | 30 pins (`pin > 29`; additive `ChipPins::C61` in `esp-soc`: valid `(1<<30)-1`, IN_SEL bit 8, mux_base 0 — GPIO0's pad is at IO_MUX +0x0; `Gpio::with_layout(30, GpioLayout::C61)`) | `soc_caps.h:167,184-185` (`SOC_GPIO_PIN_COUNT 30`, `SOC_GPIO_IN_RANGE_MAX 29`); `register/soc/gpio_reg.h:2094` (SIG0_IN_SEL BIT(8)); `register/soc/io_mux_reg.h:122` (GPIO0 pad +0x0) |
| GPIO register layout | Canonical C6 offsets (ENABLE +0x20, IN +0x3c, STATUS +0x44, PROCPU_INT +0x5c, PIN0 +0x74) | **Additive `GpioLayout::C61`** in `esp-periph` (same numeric map as the C5 layout, independently sourced): ENABLE +0x34, IN +0x64, STATUS +0x74, PROCPU_INT +0xa4, PIN0 +0xd4, folded onto the canonical model by the shared `translate()` path | `gpio_reg.h:101` (ENABLE +0x34), `:173` (IN +0x64), `:197` (STATUS +0x74), `:269` (PROCPU_INT +0xa4), `:341` (PIN0 +0xd4) |
| SARADC channels | 7 accepted (`pin <= 6` host seam; shared table ch0..6 -> GPIO0..6) | 4 channels: host seam accepts only GPIO1/3/4/5 (the C61 ADC1 pins); the shared `SarAdc` channel table gains an additive C61 entry (unit 0, ch0..3 -> GPIO1/3/4/5) | `soc_caps.h:80-81` (`SOC_ADC_PERIPH_NUM (1U)`, `SOC_ADC_MAX_CHANNEL_NUM (4)`); `soc/esp32c61/include/soc/adc_channel.h:8-19` (ADC1 ch0..3 = GPIO1/3/4/5); C6 caps/ adc_channel.h for contrast |
| LP_TIMER update latch bit | Bit 28 (`1 << 28`, the C6/H2 encoding) | **Bit 27** in `LpSys`: MAIN_TIMER_UPDATE latches on `1 << 27` | `soc/esp32c61/register/soc/lp_timer_reg.h:83` (`LP_TIMER_MAIN_TIMER_UPDATE (BIT(27))`) |
| Cache controller DATE | C6 extmem DATE `0x2207_0400` at +0x3fc | DATE `36774432` at +0x3fc. The five modelled operation registers (FREEZE_CTRL +0x2c, LOCK_CTRL +0x88, SYNC_CTRL +0x98, PRELOAD_CTRL +0xd8, AUTOLOAD_CTRL +0x134) are kept cloned (offsets not re-audited for C61 — see Deferred) | `soc/esp32c61/register/soc/cache_reg.h:1217,1220` (CACHE_DATE default 36774432) |
| SDIO slave kept | SDIO slave device (HINF/SLC/SLCHOST blocks, source SLC0) | **Kept, sourced for C61**: `SOC_SDIO_SLAVE_SUPPORTED`, HINF/SLC/HOST bases at the same addresses (HOST is the SLCHOST rename), sources SLC0=56/SLC1=57. The cloned model's CIS_CONF word-to-address mapping follows the workspace's existing C61 TRM citation (ESP32-C61 TRM v1.0, Register 31.4) | `soc_caps.h:62`; `reg_base.h:25-27` (HINF 0x60016000, SLC 0x60017000, HOST 0x60018000); `interrupts.h` SLC0/SLC1; `esp32/src/periph.rs:1658-1659` (TRM Reg 31.4 citation style reused in `sdio.rs`) |
| Wi-Fi / BLE / 802.15.4 kept | Wi-Fi MAC device + full virtual station/AP link; BLE virtual controller; 802.15.4 radio (ZB_MAC) | **Kept**: Wi-Fi 6 (`SOC_WIFI_SUPPORTED`, `SOC_WIFI_HE_SUPPORT`) with MAC version 3 (model detail deferred), BLE 5.0, and the 802.15.4 radio model (ZB_MAC source exists). The `SOC_IEEE802154_SUPPORTED` caps define is commented out in IDF 5.5.4 — noted, not acted on (see Deferred) | `soc_caps.h:33` (WIFI), `:522` (HE), `:523` (MAC v3), `:527,530` (BLE 5.0); `soc_caps.h:28` (IEEE802154 commented), `:541` (`SOC_PHY_COMBO_MODULE` Wi-Fi/BLE/15.4); `interrupts.h` ZB_MAC=12 |
| Pin routing (`ChipPins::C61` / `UartPins::C61`) | `ChipPins::C6` (31 pins) and C6 native UART0 tuple (TX16/RX17) at route sites | Additive `esp_soc` entries: `ChipPins::C61` (30 pins, mux_base 0 — see GPIO row) used at this crate's route sites. `UartPins::C61` native (TX GPIO11, RX GPIO10); SPI2 native tuple (func 2, CLK GPIO6, MOSI GPIO7, MISO GPIO2, CS GPIO8 — note CS moved from the C6's GPIO16) | `soc/esp32c61/include/soc/uart_pins.h:15-16` (`U0RXD_GPIO_NUM 10`, `U0TXD_GPIO_NUM 11`); `soc/esp32c61/include/soc/spi_pins.h:22-26` (SPI2 MISO2/HD3/WP4/CLK6/MOSI7/CS8 at :26) |
| Crate identity | `esp32c6`, `C6`, ROM `esp32c6_rev0_rom.elf` | `esp32c61`, `C61`, ROM `esp32c61_rev0_rom.elf` (`Soc::NAME`/`ROM_ELF`) | ROM ELF name as shipped in IDF esp-rom-elfs releases (no local copy — see Boot proof) |
| Board names (strings only) | `waveshare-c6-lcd147`, `xiao-esp32c6` | `waveshare-c61-lcd147`, `xiao-esp32c61` (pinouts cloned, see deferred) | renaming per task; no C61 board pinout sourced — see deferred |
| Wasm / CLI routing | C6 factory arms | `MachineKind::C61` variant + `new_impl` arm (bare `esp32c61`/`c61` and the board names, board wrapped + attached exactly like the C6 arm) + `attach_devices` arm + bridge allowlist; CLI `--chip esp32c61|c61` with a cloned `setup_c61` | mechanical mirror of the C6/C5/H2 arms in `wasm/src/lib.rs`/`machine.rs` and `cli/src/lib.rs` |

Register bases verified unchanged (kept cloned, cited): UART0/1
`0x6000_0000/0x6000_1000`, MSPI0/1 (SPI0/1 rename) `0x6000_2000/0x6000_3000`,
I2C_EXT0 `0x6000_4000`, LEDC `0x6000_7000`, TIMG0/1 `0x6000_8000/0x6000_9000`,
SYSTIMER `0x6000_A000`, I2S `0x6000_C000`, SARADC `0x6000_E000`,
USB-Serial/JTAG `0x6000_F000`, INTMTX `0x6001_0000`, SOC_ETM `0x6001_3000`,
AHB_GDMA (GDMA rename) `0x6008_0000`, SPI2 `0x6008_1000`, SHA/ECC_MULT
`0x6008_9000/0x6008_B000`, IO_MUX `0x6009_0000`, GPIO `0x6009_1000`,
MEM_MONITOR `0x6009_2000`, PAU `0x6009_3000`, HP_SYSTEM `0x6009_5000`, PCR
`0x6009_6000`, TEE `0x6009_8000`, HP_APM `0x6009_9000`, PMU `0x600B_0000`,
LP_CLKRST `0x600B_0400`, LP_TIMER `0x600B_0C00`, LP_AON `0x600B_1000`,
LP_WDT `0x600B_1C00`, LPPERI `0x600B_2800`, LP_TEE `0x600B_3400`, LP_APM
`0x600B_3800`, TRACE `0x600C_0000`, INTPRI `0x600C_5000`, CACHE (EXTMEM rename)
`0x600C_8000` — all in `soc/esp32c61/register/soc/reg_base.h:9-65`. The CPU
interrupt controller is a **CLIC** on the C61 (`soc_caps.h:132-133`), not the
C6's PLIC — the cloned PLIC/INTPRI front-end is kept and the CLIC model is
deferred (below); the C6 `cpu_sub` window at 0x20001000 is kept cloned.
There is no USB-OTG on either chip (no `SOC_USB_OTG` in either caps file;
only USB-Serial/JTAG, `soc_caps.h:29`).

## Deferred-unverified (cloned-from-C6, needs C61 work)

| Area | Status / why deferred | Source for the real C61 value |
|---|---|---|
| CLIC interrupt front-end | **Biggest known divergence.** C61 is a CLIC chip; the clone keeps the C6 PLIC (0x20001000) + INTPRI model with renumbered sources. IDF's CLIC driver (`intr_matrix_route` programming CLIC IDs at `DR_REG_CLINT_M_BASE 0x20000000`) will not drive this model correctly. Port the `esp32c5` CLIC/ClintM pattern (`esp32c5/src/periph.rs`) to the C61 map as follow-up | `soc_caps.h:132-133`; `reg_base.h:63` (CLINT_M 0x20000000); `soc/esp32c61/include/soc/clic_reg.h` / `clint_reg.h` |
| GDMA version 2, 2 pairs | Model cloned (AHB v1, 3 pairs). C61 has GDMA v2 with 2 pairs/group and PSRAM support — channel count, register detail and ETM wiring are not re-audited; routes beyond 2 pairs keep cloned behaviour | `soc_caps.h:151` (`SOC_AHB_GDMA_VERSION 2U`), `:153` (`SOC_GDMA_PAIRS_PER_GROUP_MAX 2`), `:156` (PSRAM support); `reg_base.h:29` (base unchanged) |
| PSRAM backing | `SOC_SPIRAM_SUPPORTED`/`SOC_SPIRAM_XIP_SUPPORTED` are set and MMU bit 9 marks SPIRAM pages, but no PSRAM backing store is modelled: SPIRAM MMU entries resolve through the cloned flash path and `SpiMem::has_psram` stays false, as on C6 | `soc_caps.h:68,339-340`; `ext_mem_defs.h:49` |
| ETM event/task numbering | `soc_etm_source.h` is **not** identical to the C6 file (237 vs 337 lines; MCPWM/RMT/PCNT events gone, others renumbered), so `EtmLayout::C6` numbering is kept cloned unverified. ETM group/channel counts match (`SOC_ETM_GROUPS 1U`, 50 channels) | `soc_caps.h:61,160-162`; `soc/esp32c61/include/soc/soc_etm_source.h` |
| PCR remaining gaps | Offsets for SYSCLK/FREQ_QUERY/PLL_DIV/BUS_CLK_UPDATE/ETM are applied (above), with C6 seed values kept. Still open: (1) no READY-bit model (the H2 clone ORs sourced READY masks per block — needs a per-offset audit of C61 `pcr_reg.h`); (2) PCR readback field defaults (XTAL_FREQ_VAL etc.) not re-derived for C61; (3) GPTimer/UART/SPI clock-source selection (PLL_F80M defaults) not modelled, as on C6 | `pcr_reg.h` (whole file) |
| EFUSE field layout | Only the block base is verified (moved). The word/bit seeding in `efuse_c61` (wafer/pkg/block-version/flash-cap, MAC words) is the C6 clone's, flagged in-code as unverified for the C61 | `reg_base.h:55` (base, verified moved); remaining C61 efuse field definitions not cross-checked |
| GPIO signal routing remaining | `ChipPins::C61`, the 30-pin count, `GpioLayout::C61` offsets, IO_MUX +0x0 pads, the native UART0/SPI2 tuples are applied. Still cloned: (1) individual peripheral signal numbers at route sites beyond those verified (I2CEXT0, RMT-absent sites, I2S, LEDC pins); (2) GPIO_STRAP sits at +0x0 on the C61 map (`gpio_reg.h:17`) — the shared model's canonical strap word (+0x38) is ENABLE_W1TS there, so the strap readback follows the C5 residual (parked, see `esp-periph` gpio.rs layout note); (3) FUNC_OUT_SEL reset fill 128 kept (C61 header default not verified) | `gpio_reg.h:17,2091-2094` (STRAP +0x0, SIG0_IN_SEL bit 8); `gpio_sig_map.h` |
| Wi-Fi MAC v3 / MODEM_BB detail | Wi-Fi MAC model + `ModemBb` kept from the clone; C61's MAC is version 3 (`soc_caps.h:523`) and MODEM_SYSCON moved (`reg_base.h` modem :8 `0x600A9C00`), PWDET_CONF is at `0x600A0808` (`reg_base.h:64`, C6: 0x600A0810). Register-level detail not re-audited. 802.15.4 caps define is commented out in IDF 5.5.4 (`soc_caps.h:28`) while ZB_MAC=12 and `SOC_PHY_COMBO_MODULE` (Wi-Fi/BLE/15.4, :541) exist — radio model kept cloned | `soc_caps.h:28,523,541`; `reg_base.h:64`; modem `reg_base.h:8` |
| 802.15.4 / BLE radio detail | Radio model + `IEEE802154_REG_BASE` kept from the clone; BLE virtual-controller hooks cloned with their IDF-version gate, as on C6/C5. C61 marks BLE 5.0 + CTE (`soc_caps.h:530,536`) — register detail not re-audited | `soc_caps.h:527-538`; `interrupts.h` ZB_MAC/BLE sources |
| Analog comparator (ANA_CMPR) | Supported on C61 but **not modelled**: no device carved out of GPIO_EXT, no host seam. The C5 crate has a model; porting it to the C61 register offsets is follow-up work | `soc_caps.h:21,221-223` (`SOC_ANA_CMPR_SUPPORTED`, NUM 1U, ETM support); `reg_base.h:36` (GPIO_EXT base) |
| ECDSA engine | Register storage only (Applied): START-type writes have no effect and no completion interrupt is ever raised by the block; firmware polling ECDSA DONE will not complete | `reg_base.h:33`; `soc_caps.h:67` |
| USB-Serial/JTAG | Base `0x6000_F000` and supported flag verified (above); the shared `UsbSerialJtag` model is the C6/C3 one — register/bit-level differences, if any, not audited for the C61 | `soc_caps.h:29`; `reg_base.h:21` |
| Cache / GDMA / ETM register detail | Bases verified (above); register-level behaviour beyond the C6 clone's modelled subset (cache ACS/fail interrupt registers, GDMA v2 sleep-retention, ETM channel detail) is not re-audited | `soc_caps.h:151-162`; `cache_reg.h`; `ahb_dma_reg.h` |
| LP peripheral detail | LP_AON/LP_WDT/LP_TIMER/LP_CLKRST/LPPERI register models cloned (bases verified above); the LP-timer HP interrupt renumbered (LP_TIMER still source 7, LP_WDT 18->16). **LP SRAM window kept cloned (16 KB at 0x50000000)**: C61 `soc.h` defines no `SOC_RTC_IRAM_HIGH` — with no LP core the window is retention RAM at most; confirm against the C61 TRM before trusting it. LP_TEE/LP_APM bases exist on C61 (`reg_base.h:51-52`) but no device is modelled (as on C6, misc RAM) | `soc.h` (no RTC_IRAM defines); `reg_base.h:44-54` |
| CPU detail | `SOC_CPU_HAS_CSR_PC` absent on C61 (`soc_caps.h` — C6:152 has it): IDF's `esp_cpu_get_cycle_count` may not take the CSR_PC path on C61. The shared core aliases PCCR regardless; not re-audited. PMP granularity 128 (vs C6's 4, `soc_caps.h:143`) and 3 breakpoints/watchpoints (:137-138) are not modelled | `soc_caps.h:130-145` |
| Boards | `waveshare-c61-lcd147` / `xiao-esp32c61` are the C6 boards renamed; their pin wiring (BOOT/LED/RF-switch/LCD pins) is **not** sourced for any real C61 board. Treat as bare-module stand-ins until a C61 board is defined | — (no source; rename only) |
| Comment citations | Most in-code `soc/esp32c6/…:NNN` citations were renamed to `soc/esp32c61/…` with the C6 line numbers. Only citations added/edited for the Applied rows above were re-verified against the C61 headers; the rest are pointers to the corresponding C61 file, not verified line numbers | — |

## Verification (2026-12-15, this worktree)

- `cargo test -p esp32c61` (debug, JOBS=2): **178 passed, 0 failed, 3 ignored**
  (lib 95 + integration suites incl. the hermetic boot proof). Lib delta vs
  the C6 clone's 106: −11 removed-device tests (10 PARLIO/AES-gather + 1 PCNT
  in `bus.rs`, plus integration-file drops: `rmt`, `rmt_rx`, `twai`,
  `aes_dma`, `pwm`, `lp_core`, `lp_peri` and the GDMA-AES test in `wifi.rs`;
  2 SPI2-DMA tests were restored from the PARLIO module into
  `gdma_spi2_dma_tests`).
- `cargo test -p esp32sim-wasm --lib`: **65 passed** (incl. the new
  `c61_kind_attaches_and_round_trips_gpio` route test).
- `cargo clippy -p esp32c61 -p esp32sim-wasm --all-targets -- -D warnings`:
  clean (one pre-existing manifest warning for the unused
  `esp32sim-wasm-jit` dependency, untouched by this lane).
- Regression spots: `esp32c6 --lib` **106 passed** (unchanged),
  `esp32c5 --lib` **120 passed**, shared `gpio_feedback` suites on C6/C5
  **8 passed** each (the shared-test edit only adds the C61 layout to the
  C5-map conditions).
- CLI: `cargo check -p esp32sim` clean; `--chip esp32c61` routes to
  `setup_c61` (no wasm binary rebuilt in this lane, per task).

## Boot proof

- Hermetic (no ROM/firmware): `esp32c61/tests/boot_proof.rs::
  boot_sequence_registers_and_uart0_output` — SocBus construction at the C61
  map (320 KB HP SRAM, 256 KB ROM window, 512-entry MMU), EFUSE readback at
  the moved base `0x600B4800`, C61 interrupt matrix (UART0 = source 40,
  status at +0x108, ECDSA = last map at +0x104), MMU entry 511, PCR readbacks
  (BUS_CLK_UPDATE self-clear at +0x120), ROM-stack boot entry, synthetic SRAM
  program printing `C61\n` on UART0.
- Mask ROM: `external_c61_mask_rom_boots_to_serial` (ignored, `external_*`)
  needs `esp32c61_rev0_rom.elf`. **No local copy exists** (checked
  2026-12-15: `~/.espressif/tools/esp-rom-elfs/20241011/` contains only
  `esp32c6_rev0_rom.elf` for this family) and no C61 ROM ELF was fetched for
  this lane (disk-bounded). Sourcing step when a rev appears: download the
  `esp32c61_rev0_rom.elf` from the esp-rom-elfs release matching the IDF
  version (≤2 MB) into `~/.espressif/tools/esp-rom-elfs/<rev>/` or stage it
  under `ESP32SIM_ROM_DIR`, then run the ignored test. Until then the ROM
  banner is **unproven** for C61 — no banner text is claimed here.

## Sibling soc dirs identified (not cloned in this lane)

`esp32h21/` and `esp32h4/` exist in the same IDF v5.5.4 tree
(`~/esp-idf-v5.5.4/components/soc/`) as **distinct, incomplete chips in
development** — not variants of the H2 and not empty stubs:

- Both carry full header sets (`soc_caps.h` 571/565 lines, `interrupts.h`,
  `clk_tree_defs.h`, register files) with **most capability defines commented
  out behind TODO IDF tickets** (e.g. H21 `soc_caps.h:19-27` ADC/BT/802.15.4/
  USB-Serial-JTAG all `// #define … //TODO: [ESP32H21] IDF-11589` etc.; H4
  `soc_caps.h:26-86` similar with `IDF-12xxx` tickets). The enabled subset is
  small (UART/GDMA/GPTimer/systimer/SPI-flash/EFUSE…).
- They are electrically distinct from the H2: H21 has a 32 MHz XTAL
  (`SOC_XTAL_SUPPORT_32M`, APB 32 MHz) and RTC fast/SRAM memory; H4 has its
  own CLIC/CLINT register files (`clic_reg.h`, `clint_reg.h` in its soc dir)
  and 40 MHz XTAL.
- Neither is cloneable to the H2 standard yet: with radios/USB/ADC caps
  commented out, the honest clone would be a mostly-absent shell. Revisit
  when the IDF TODOs land.
