# ESP32-H2 delta checklist (C6 clone -> H2)

This crate was cloned from `esp32c6/` (crate/package/board strings renamed
`esp32c6`->`esp32h2`, `C6`->`H2` where they denote the chip; shared
`esp-periph`/`esp-soc` API names such as `UartLayout::C6`, `AhbLayout::C6`,
`LedcLayout::C6`, `PcntLayout::C6`, `EtmLayout::C6` and `GdmaH2::map_c6` keep
their C6 spelling because those crates expose no H2 variant —
`ChipPins::H2`, `UartPins::H2` and a `SarAdc` H2 channel table were added
additively, see the Applied table).

Sources are the locally installed IDF v5.5.4 headers
(`~/esp-idf-v5.5.4/components/soc/esp32h2/…`), verified present 2026-12-14.
**Applied** = changed in this crate with a citation. **Deferred-unverified** =
still cloned-from-C6 behaviour; do not treat as H2 silicon truth. No register
value below was invented: anything not sourced stayed cloned and is listed
as deferred.

## Applied

| Area | C6 clone | H2 applied | Source (IDF v5.5.4) |
|---|---|---|---|
| HP SRAM size | 512 KB, high `0x4088_0000` | 320 KB, high `0x4085_0000` (`bus::SRAM_HIGH`, resolve range `0x4084_FFFF`) | `soc/esp32h2/include/soc/soc.h:161,163` (`SOC_IRAM_HIGH`/`SOC_DRAM_HIGH` 0x40850000) |
| ROM window | `0x4000_0000..0x4005_0000` (320 KB) | `0x4000_0000..0x4002_0000` (128 KB, `ROM_HIGH`, resolve `0x4001_FFFF`); the rev0 ROM ELF's ROM segments end at 0x4001fb58 | `soc/esp32h2/include/soc/soc.h:157` (`SOC_IROM_MASK_HIGH 0x40020000`); `esp32h2_rev0_rom.elf` PT_LOADs (local copy, sha256 `f3aa0a03…`) |
| LP (RTC) SRAM size | 16 KB, high `0x5000_4000`, resolve `0x5000_3FFF` | 4 KB, high `0x5000_1000`, resolve `0x5000_0FFF` | `soc.h:165` (`SOC_RTC_IRAM_HIGH 0x50001000`) |
| ROM boot stack | `0x4087_E000` | `0x4084_F380` (`soc.rs` `boot_core`, exact `SOC_ROM_STACK_START`) | `soc.h:206` |
| Interrupt source numbering | C6 table (WIFI_MAC=0 … ECC=76, COUNT=77) | H2 table: PMU=0, EFUSE=1, LP_RTC_TIMER=2, LP_BLE_TIMER=3, LP_WDT=4, LP_PERI_TIMEOUT=5, LP_APM_M0=6, FROM_CPU0..3=7..10, ASSIST_DEBUG=11, TRACE=12, CACHE=13, CPU_PERI_TIMEOUT=14, BT_MAC=15, BT_BB=16, BT_BB_NMI=17, COEX=18, BLE_TIMER=19, BLE_SEC=20, ZB_MAC=21, GPIO=22, GPIO_NMI=23, PAU=24, HP_PERI_TIMEOUT=25, HP_APM_M0..M3=26..29, MSPI=30, I2S0=31, UHCI0=32, UART0=33, UART1=34, LEDC=35, TWAI0=36, USB_SERIAL_JTAG=37, RMT=38, I2C_EXT0=39, I2C_EXT1=40, TG0_T0=41, TG0_WDT=42, TG1_T0=43, TG1_WDT=44, SYSTIMER_T0..T2=45..47, APB_ADC=48, MCPWM0=49, PCNT=50, PARLIO_TX=51, PARLIO_RX=52, DMA_IN_CH0..2=53..55, DMA_OUT_CH0..2=56..58, GSPI2=59, AES=60, SHA=61, RSA=62, ECC=63, ECDSA=64, COUNT=65. Wi-Fi sources 0..6 of the C6 do not exist; the LP-timer HP source is LP_RTC_TIMER (2), there is no ETS_LP_TIMER | `soc/esp32h2/include/soc/interrupts.h:18-87` (enum order; `ETS_APB_ADC_INTR_SOURCE = 48` at :69, `ETS_MCPWM0_INTR_SOURCE = 49` at :71, PARLIO split :73-74, ECDSA :86) |
| Interrupt-matrix status regs | `+0x134..=0x13c` (77*4) | `+0x104..=0x10c` (65*4); CLOCK_GATE at +0x110 | `soc/esp32h2/register/soc/interrupt_matrix_reg.h:797` (`INT_STATUS_REG_0` +0x104), `:833` (CLOCK_GATE +0x110), `:17` (PMU map +0x0), `:785` (ECDSA map +0x100) |
| Peripheral bases: the shifted block | I2C0 `0x6000_4000`, UHCI0 `…5000`, RMT `…6000`, LEDC `…7000`, TIMG0 `…8000`, TIMG1 `…9000`, SYSTIMER `…A000`, TWAI0 `…B000`, I2S `…C000`, TWAI1 `…D000` | I2C_EXT0 `0x6000_4000`, I2C_EXT1 `…5000` (no device, see deferred), UHCI0 `…6000` (no device, as on C6), RMT `…7000`, LEDC `…8000`, TIMG0 `…9000`, TIMG1 `…A000`, SYSTIMER `…B000`, TWAI `…C000` (single controller), I2S `…D000` (`device_set!` block numbers 0x07/0x08/0x09/0x0a/0x0b/0x0c/0x0d resp.) | `soc/esp32h2/register/soc/reg_base.h:11-20` |
| Peripheral bases: removed blocks | ATOMIC `0x6001_1000`, HINF/SLC/SLCHOST `0x6001_6000..8000`, MODEM_BB (block 0xa0), WIFI_MAC (block 0xa4) devices | No device mounted at 0x11/0x16/0x17/0x18/0xa4 (ATOMIC/SDIO slave/Wi-Fi MAC absent, below); MODEM_BB at 0xa0 is mounted since the divergence-3 fix (row 40 — the original row wrongly listed it as removed); block names updated | `reg_base.h` (whole file: no ATOMIC/HINF/SLC/WIFI_MAC macro; C6 has them at its reg_base.h:35-37 etc.); MODEM_BB correction: `reg_base.h:71` (`PWDET_CONF_REG 0x600A0810`) + evidence divergence 3 |
| I2C analog master | `0x600AF800` (block 0xaf +0x800) | `0x600AD800` (block 0xad +0x800, device-set entry moved) | `reg_base.h:53` (`DR_REG_I2C_ANA_MST_BASE 0x600AD800`) |
| ECDSA register block | No device model; no interrupt source | `RegRam` storage at `0x6008_E000` (block 0x8e), source ECDSA=64 wired in the device set. Engine not modelled (storage only, START has no effect — named in deferred) | `reg_base.h:37` (`DR_REG_ECDSA_BASE`); `soc_caps.h:77` (`SOC_ECDSA_SUPPORTED`); `interrupts.h:86` |
| CPU clock 96 MHz + PCR readbacks | 160 MHz clone point (`PLL_F160M`), C6 `Pcr` values at C6 offsets (XTAL 40 in `SYSCLK_CONF` at +0x110, AHB seed `0x300` at +0x11c, PLL 480/FOSC 20 in `SYSCLK_FREQ_QUERY_0` at +0x124) | **96 MHz default point**: `CPU_HZ` 96 MHz (`SOC_CPU_CLK_SRC_PLL`, the 32 MHz XTAL ×3 PLL); device-set ratios reworked with it so peripheral rates are the H2 nominal ones (systimer 16 MHz ÷6 = XTAL÷2 fixed, APB 32 MHz ÷3, RTC slow ~136 kHz ÷706). PCR readbacks at the H2 offsets: `SYSCLK_CONF` +0x10c CLK_XTAL_FREQ 32 (HS_DIV_NUM keeps the guest/header default 2), `CPU_WAITI_CONF` +0x110 `\|0x5` (CPUPERIOD_SEL 1=default, PLL_FREQ_SEL 1=default), `SYSCLK_FREQ_QUERY_0` +0x120 PLL 96 / FOSC 8 (header defaults), `PLL_DIV_CLK_EN` +0x124 seeded `0x3f` (bits 0..5 each default 1), DATE `35717248`. `AHB_FREQ_CONF`: the H2 field is AHB_DIV_NUM bits[7:0] default 0, so nothing is seeded (the C6 `0x300` seed at +0x11c dropped with its offset) | `soc/esp32h2/include/soc/clk_tree_defs.h:75` (PLL_CLK 96 MHz); `soc.h:137,143` (APB/XTAL 32 MHz); `soc_caps.h:458` (systimer fixed ÷2 on XTAL); `clk_tree_defs.h:48` (RC_SLOW ≈136000); `register/soc/pcr_reg.h:1837,1846,1860,1871-1879,1960-1968,1979,2337` |
| PCR READY bits | Not modelled (RegRam read 0; C6 ROM does not poll them) | Every modelled block's RO `*_READY` bits read 1 at their H2 conf-register offsets (UART0/1, MSPI, I2C0/1, UHCI, RMT, LEDC, TG0/TG1 (WDT bit2, TIMER0 bit3, TIMER1 bit4 — the TIMER1 bit is a reset-ready query bit kept as in the C5 row), SYSTIMER, TWAI0, I2S RX/TX, USB_DEVICE, INTMTX, PCNT, ETM, PWM, PARL_IO, SPI2, AES, SHA, RSA, ECC, DS, HMAC, ECDSA, MEM_MONITOR): `Pcr::read` ORs the sourced mask per offset, so a guest reset pulse (CLK_EN/RST_EN write) cannot clear it | `register/soc/pcr_reg.h` READY fields, e.g. UART0_READY bit2 default 1 at :32, TG0_TIMER1_READY bit4, MSPI_READY bit5, I2S_TX_READY bit3 (all IDF v5.5.4) |
| PCR-dependent hooks (periph.rs) | LEDC reset/clock at PCR +0x34/+0x38, LEDC clock sel 1 = 80 MHz; MCPWM clock sel 1 = 160 MHz | LEDC_CONF at +0x3c / LEDC_SCLK_CONF at +0x40, sel 1 mapped to 96 MHz (the header's "80MHz" text is a stale C6 template — clk_tree_defs makes PLL_F96M the LEDC PLL source; named in deferred). MCPWM: PWM_CONF +0x9c / PWM_CLK_CONF +0xa0 (offsets unchanged from C6), sel 2 mapped to PLL_F96M 96 MHz and sel 0 to XTAL 32 MHz per `hal/esp32h2/include/hal/mcpwm_ll.h:131-135` (the earlier C6-style sel-1 mapping read the IDF default source as XTAL and ran a programmed 50 Hz servo timer at 16.67 Hz; header text "160MHz" is a stale C6 template). ETM_CONF +0x98 and the UART/I2C0 SCLK conf offsets (+0x4/+0x10 stride 12, I2C0 +0x24) verified unchanged | `pcr_reg.h` LEDC_CONF :0x3c, LEDC_SCLK_CONF :0x40, PWM_CONF :0x9c, PWM_CLK_CONF :0xa0, ETM_CONF :0x98; `clk_tree_defs.h` LEDC/MCPWM source enums (PLL_F96M) |
| PCR BUS_CLK_UPDATE self-clear | RegRam storage: a written 1 stuck forever (the C6 clone has no `PCR_BUS_CLK_UPDATE` register at all, so nothing cleared it) | Bit 0 cleared on write at `+0x148` (`v & !1`): written 1 to apply the pending `SYSCLK_CONF`/`CPU_FREQ_CONF`/`AHB_FREQ_CONF` writes, hardware (WTC) clears it when the update lands. Without this the 2nd-stage bootloader's CPU-clock switch (`clk_ll_bus_update`) polls `PCR+0x148` bit 0 forever — the ROM→app stall (`entry 0x4083c2d0` then silence, stall pc `0x40841a2e`); see Boot proof. | `register/soc/pcr_reg.h:2237-2241` (`PCR_BUS_CLK_UPDATE_REG +0x148`, `PCR_BUS_CLOCK_UPDATE` R/W/WTC bit 0); `components/hal/esp32h2/include/hal/clk_tree_ll.h:340-343` (`clk_ll_bus_update` writes 1, polls until 0) (both IDF v5.5.4) |
| Timer groups: one timer per group | Shared `TimerGroup` kept two timers/group (`with_wdt_int_bit(1)`; C6 caps also say 1 but the clone kept the 2-timer window) | `TimerGroup::with_timers_per_group(1, 1)` in both groups: the T1 window reads 0 / writes ignored, T1 never ticks, INT mask is T0\|WDT, ETM GPTimer tasks refuse timer 1 (bounds-checked, guest ids never index unchecked). WDT INT bit stays 1 (H2 register bit) | `soc_caps.h:470` (`SOC_TIMER_GROUP_TIMERS_PER_GROUP (1U)`); `register/soc/timer_group_reg.h:428-434` (`TIMG_WDT_INT_ENA` BIT(1), beside `TIMG_T0_INT_ENA` BIT(0)); `interrupts.h:59-62` (TG sources T0/WDT only) |
| GPIO count | 31 pins accepted (`pin > 30` refused in `gpio_state`; `ChipPins::C6`) | 28 pins (`pin > 27`; `ChipPins::H2` additive in `esp-soc`: valid `(1<<28)-1`, IN_SEL bit 7, OUT_SEL mask 0x1ff, mux_base 4; `Gpio::with_layout(28, GpioLayout::C6)` — the canonical C6 offsets are the H2 offsets, verified register-by-register) | `soc_caps.h:211,233` (`SOC_GPIO_PIN_COUNT 28`, `SOC_GPIO_IN_RANGE_MAX 27`); `register/soc/gpio_reg.h` (ENABLE +0x20 :77, STRAP +0x38 :113, IN +0x3c :125, STATUS +0x44, PCPU_INT +0x5c, PIN0 +0x74, FUNC_IN_SEL +0x154 :2109, FUNC_OUT_SEL +0x554 :4458 — no offset differs from C6 for common registers); `io_mux_reg.h:186` (GPIO0 pad at +0x4) |
| GPIO matrix electricals | `func_out_sel` reset fill 128, IN_SEL bit 7 | Kept, now sourced for H2: OUT_SEL default/SIG_GPIO_OUT = 128, SIGn_IN_SEL bit 7 with IN_SEL bits[5:0] | `gpio_reg.h:4458-4462` (OUT_SEL default 128), `:2109-2137` (FUNC0_IN_SEL, SIG0_IN_SEL BIT(7)); `soc/gpio_sig_map.h:253` (`SIG_GPIO_OUT_IDX 128`) |
| SARADC channels | 7 accepted (`pin <= 6` host seam; shared table ch0..6 -> GPIO0..6) | 5 channels: host seam accepts GPIO1..=5; shared `SarAdc` gains an additive H2 channel table (unit 0, ch0..4 -> GPIO1..5, other channels unmapped) | `soc_caps.h:119-121` (`SOC_ADC_PERIPH_NUM (1U)`, `SOC_ADC_CHANNEL_NUM (5)`); `soc/esp32h2/include/soc/adc_channel.h:8-19` (ADC1 ch0..4 = GPIO1..5); C6 caps `SOC_ADC_CHANNEL_NUM (7)` for contrast |
| Wi-Fi MAC absent; MODEM_BB mounted | Wi-Fi MAC device at block 0xa4 (source 0) + MODEM_BB at 0xa0 answering register RAM, full virtual station/AP link | **Wi-Fi MAC still absent** (no phantom MAC: accesses fall to misc RAM like any unmodelled block); the `esp_soc::SocBus` Wi-Fi trait methods are not overridden, so host Wi-Fi attach calls error with the trait default "this chip has no WiFi". **MODEM_BB mounted** (corrected 2026-12-14): the original row removed it on the strength of the missing `DR_REG_MODEM0_BASE` macro, but the H2 silicon's modem baseband registers at `0x600A0000` are real and driven by the closed PHY library — `pwdet_tone_start` sets PWDET_CONF (`0x600A0810`, `reg_base.h:71`) bit 0 then spins on `+0x814` bits [16:14] == 7, and `iq_est_enable` sets `+0x474` bit 1 then polls `+0x4A0` bit 16 (libphy disassembly in `docs/evidence/c5h2-thread-zigbee-boot/README.md` divergence 3; both H2 IDF guests hung there with nothing mounted). `wifi.rs` now carries the C6-generation `ModemBb` (channel switch, PWDET readback, IQ-estimate done) mounted at block 0xa0 — modem-BB only, no Wi-Fi MAC added, so Wi-Fi-less paths are unchanged. 802.15.4 radio and BLE (below) are kept | `soc_caps.h`: no `SOC_WIFI_SUPPORTED` define anywhere in the H2 file (C6: `soc_caps.h:38` has it); `reg_base.h` has no WIFI_MAC base (whole-file read); MODEM_BB: `reg_base.h:71` (`PWDET_CONF_REG 0x600A0810`), `:72` (`IEEE802154_REG_BASE 0x600A3000`), `soc_caps.h:94` (`SOC_MODEM_CLOCK_SUPPORTED 1`) — all IDF v5.5.4 |
| SDIO slave absent | SDIO slave device (HINF/SLC/SLCHOST blocks 0x16-0x18, source SLC0) | **Device removed** with its `sdio` module; blocks fall to misc RAM | `soc_caps.h`: no `SOC_SDIO_SLAVE_SUPPORTED` (C6: `soc_caps.h:62`); `reg_base.h` has no HINF/SLC/SLCHOST macro |
| LP UART absent | LP UART device at LP block 0xb1 +0x400, console slot 3 | **Device removed**; console slot 3 (`console_take`) is always empty (the `[lp] ` tagging, kept in shape, never fires). LPPERI interrupt_source bit 2 (LP UART) has no source | `soc_caps.h:533` (`SOC_UART_NUM (2)`, HP only; no `SOC_UART_LP_NUM`/`SOC_HAS_LP_UART` — C6 caps define both); `reg_base.h`: no LP_UART base (C6: 0x600B1400 at reg_base.h LP block) |
| LP core / ULP absent | LP core hart pumped from the bus tick (PMU HP/LP triggers, LP timer wake), `lp_core`/`lp_peri` behaviour | **Pump disabled**: `pump_lp` never instantiates the LP hart (the LP SRAM and the always-on LP register blocks — LP_CLKRST/LP_AON/LP_TIMER/LP_WDT/PWR — stay modelled; `lp_core.rs`/`lp_peri.rs` integration tests dropped, see the commit notes). There is no LP ROM/RAM program a H2 guest can run | `soc_caps.h`: no `SOC_ULP_SUPPORTED` and no `SOC_LP_CORE_SUPPORTED` (C6: `soc_caps.h:40-41`); `soc/esp32h2/include/soc/soc_ulp.h` is 0 bytes |
| TWAI: one controller | TWAI0+TWAI1 devices (blocks 0x0b/0x0d, sources 46/47) | Single TWAI device at `0x6000_C000` (source TWAI0=36); the second cloned instance is unmounted (block 0x0d is I2S now) | `soc_caps.h:483` (`SOC_TWAI_CONTROLLER_NUM 1U`); `reg_base.h:19` (`DR_REG_TWAI_BASE 0x6000C000`) |
| Second HP I2C (I2C_EXT1) | Block `0x6000_5000` fell to misc RAM; board bus 1 devices were dropped at attach | Second `I2c` instance mounted at `0x6000_5000` (block 0x05, source I2C_EXT1=40), PCR I2C1_SCLK_CONF (+0x2c) clock sync and EXT1 pin sync (SDA 56/SCL 55 at CTR `0x60005004`) mirrored from EXT0; `attach_board_devices` routes bus 1 to it | `soc_caps.h:267` (`SOC_HP_I2C_NUM (2U)`); `reg_base.h:12`; `gpio_sig_map.h:105-108`; `interrupts.h:58`; `pcr_reg.h:309,330` (I2C1 conf/sclk) |
| PARLIO interrupt split | One PARLIO source (63) | TX source wired (PARLIO_TX=51); the model asserts only its TX bit. RX source (52) named in deferred | `interrupts.h:73-74` (PARL_IO_TX/RX separate); `reg_base.h:27` (base unchanged 0x60015000); `soc_caps.h:368-372` (1 group; width 8 — deferred) |
| Cache controller DATE | C6 extmem DATE `0x2207_0400` at +0x3fc | DATE `35680848` at +0x3fc. The five modelled operation registers (FREEZE_CTRL +0x2c, LOCK_CTRL +0x88, SYNC_CTRL +0x98, PRELOAD_CTRL +0xd8, AUTOLOAD_CTRL +0x134) verified at the same offsets on H2, DONE-bit behaviour kept (SYNC_DONE bit 4; the H2 SYNC_CTRL also carries WRITEBACK bits 2/3 under the same DONE — storage only, as on C6) | `register/soc/cache_reg.h:752,1408,1483,1831,2347,6224` |
| Pin routing (`ChipPins::H2` / `UartPins::H2`) | `ChipPins::C6` (31 pins) and C6 native tuples at every route call site (SPI2 native CLK6/MOSI7/MISO2/CS16.., UART0 native TX16/RX17) | Additive `esp_soc` entries: `ChipPins::H2` (28 pins, mux_base 4 — see GPIO row) used at this crate's route sites with unchanged signal numbers where the sigmap agrees (RMT out0 = 71, U0TXD/U0RXD = 6, I2CEXT0 SCL/SDA = 45/46); `UartPins::H2` native (TX GPIO24, RX GPIO23, function 0); SPI2 native tuple (func 2, CLK GPIO4, MOSI GPIO5, MISO GPIO0, CS [GPIO1]) | `soc/esp32h2/include/soc/gpio_sig_map.h:21-22,85-90,105,132-133`; `soc/uart_pins.h:15-16` (`U0RXD_GPIO_NUM 23`, `U0TXD_GPIO_NUM 24`); `soc/spi_pins.h:20-25` (SPI2 MISO0/HD3/WP2/CLK4/MOSI5/CS1) |
| I2S write hook address | `0x6000_C024` (I2S TX_CONF at the C6 base) | `0x6000_D024` (TX_CONF at the H2 base, same +0x24 offset) | `reg_base.h:20` (`DR_REG_I2S_BASE 0x6000D000`) |
| Crate identity | `esp32c6`, `C6`, ROM `esp32c6_rev0_rom.elf` | `esp32h2`, `H2`, ROM `esp32h2_rev0_rom.elf` (`Soc::NAME`/`ROM_ELF`) | ROM ELF name as shipped in IDF esp-rom-elfs (`~/.espressif/tools/esp-rom-elfs/20241011/esp32h2_rev0_rom.elf`, present locally; sha256 `f3aa0a0325947c4dfe886d7c342b84682b54c3374324fec08c7347d3cb1f0bde`) |
| Board names (strings only) | `waveshare-c6-lcd147`, `xiao-esp32c6` | `waveshare-h2-lcd147`, `xiao-esp32h2` (pinouts cloned, see deferred) | renaming per task; no H2 board pinout sourced — see deferred |
| Wasm / CLI routing | C6 factory arms | `MachineKind::H2` variant + `new_impl` arm (bare `esp32h2`/`h2` and the board names, board wrapped + attached exactly like the C6 arm) + `attach_devices` arm + bridge allowlist; CLI `--chip esp32h2|h2` with a cloned `setup_h2` that refuses `--wifi*` (trait defaults would error anyway; the refusal is up front, mirroring the P4 arm) | mechanical mirror of the C6/C5 arms in `wasm/src/lib.rs`/`machine.rs` and `cli/src/lib.rs` |

Register bases verified unchanged (kept cloned, cited): UART0/1
`0x6000_0000/0x6000_1000`, SPIMEM0/1 `0x6000_2000/0x6000_3000`, I2C_EXT0
`0x6000_4000`, APB_SARADC `0x6000_E000`, USB-Serial/JTAG `0x6000_F000`,
INTMTX `0x6001_0000`, PCNT `0x6001_2000`, SOC_ETM `0x6001_3000`, MCPWM
`0x6001_4000`, PARL_IO `0x6001_5000`, PVT_MONITOR `0x6001_9000`, AHB_GDMA
`0x6008_0000`, SPI2 `0x6008_1000`, AES/SHA/RSA/ECC_MULT/DS/HMAC
`0x6008_8000..0x6008_D000`, IO_MUX `0x6009_0000`, GPIO `0x6009_1000`,
GPIO_EXT `0x6009_1F00`, MEM_MONITOR `0x6009_2000`, PAU `0x6009_3000`,
HP_SYSTEM `0x6009_5000`, PCR `0x6009_6000`, TEE `0x6009_8000`, HP_APM
`0x6009_9000`, MISC `0x6009_F000`, IEEE802154 `0x600A_3000`, PWDET
`0x600A_0810`, PMU `0x600B_0000`, LP_CLKRST `0x600B_0400`, EFUSE
`0x600B_0800` (**same base as the C6** — the one base the task brief
expected to move does not), LP_TIMER `0x600B_0C00`, LP_AON `0x600B_1000`,
LP_WDT `0x600B_1C00`, LP_IO `0x600B_2000`, LPPERI `0x600B_2800`,
LP_ANALOG_PERI `0x600B_2C00`, LP_APM `0x600B_3800`, TRACE `0x600C_0000`,
ASSIST_DEBUG `0x600C_2000`, INTPRI `0x600C_5000`, CACHE `0x600C_8000` —
all in `soc/esp32h2/register/soc/reg_base.h:7-72` (EFUSE at :57). The
MMU is also the C6's: 256 entries, valid bit 9, guest-selectable page
size (`soc/esp32h2/include/soc/ext_mem_defs.h:19,43,61`;
`soc_caps.h:179-183`), and the flash window stays 16 MB
(`soc.h:152-153` SOC_IROM_HIGH = 0x42000000 + (64K<<8)). The CPU
interrupt controller is the PLIC as on the C6 (`soc_caps.h:167`
`SOC_INT_PLIC_SUPPORTED`; CLINT bases `register/soc/clint_reg.h:12-14`
0x20001800/0x20001C00 — the C6 `cpu_sub` window at 0x20001000 kept).
`soc_etm_source.h` is byte-identical to the C6 file (diff empty), so
`EtmLayout::C6` event/task numbering is kept as verified. GDMA is
AHB version 1 as on the C6 (`soc_caps.h:197` vs C6 :175), three
channels (`soc_caps.h:199`), so `AhbLayout::C6` is kept. There is no
USB-OTG on either chip (no `SOC_USB_OTG` in either caps file; only
USB-Serial/JTAG, `soc_caps.h:53`) and no SPIRAM/PSRAM in either caps
file, so `has_psram = false` is kept as sourced parity, not a guess.

## Deferred-unverified (cloned-from-C6, needs H2 work)

| Area | Status / why deferred | Source for the real H2 value |
|---|---|---|
| Clock tree / PCR remaining gaps | The 96 MHz point, the PCR readbacks at H2 offsets, the PLL_DIV_CLK_EN seed and the READY bits are applied (Applied table). Still open: (1) the LEDC clock-select *header text* ("80MHz") contradicts clk_tree_defs (PLL_F96M is the PLL source on H2); the applied LEDC mapping follows the HAL encoding (see periph.rs) and the header text is treated as a stale C6 template. MCPWM is resolved the same way via its ll macros (Applied row above; sel 2 = PLL_F96M); (2) FOSC_FREQ reads the header default 8 while clk_tree_defs gives RC_FAST ≈8.5 MHz (the query register is MHz-granular; 8 is the sourced default); (3) the APB decrease-divider's dynamic idle-drop is not modelled (fields store as written; needs a runtime divider in the shared `ClockTree`); (4) GPTimer/UART/SPI clock-source selection (PLL_F48M defaults on H2) is not modelled — the shared devices tick on the model's nominal APB/systimer domains, as on the C6 | `pcr_reg.h` LEDC_SCLK_SEL/PWM_CLKM_SEL texts vs `clk_tree_defs.h` (LEDC/MCPWM enums); `clk_tree_defs.h:44` (RC_FAST 8.5 MHz approx); `pcr_reg.h` APB_FREQ_CONF decrease field |
| EFUSE field layout | Only the block base is verified (unchanged). The word/bit seeding in `efuse_h2` (wafer/pkg/block-version/flash-cap, MAC words) is the C6 clone's, flagged in-code as unverified for the H2 | `reg_base.h:57` (base, verified same); remaining H2 efuse field definitions not cross-checked |
| GPIO signal routing remaining | `ChipPins::H2`, the 28-pin count, the canonical matrix offsets, IO_MUX +0x4 pads, the 128 fill and the SPI2/UART native tuples are applied (Applied table). Still cloned: (1) individual peripheral signal numbers at route sites beyond those verified (RMT out0 71, UART0 6, I2CEXT0 45/46 verified in the sigmap; PARLIO data/clock signals — PARLIO is 8 data lines on H2 vs 16 on C6, `soc_caps.h:371-372`, so DATA8..15 routes in the cloned model have no H2 signal and the inserted I2CEXT1/CTE signals at 55..62 were not re-audited); (2) the TWAI signals are a single controller's (RX/TX 73) — the cloned two-controller routing is unmounted (Applied TWAI row) but the signal numbers at the bus sites were not re-derived | `soc_caps.h:371-378` (PARLIO width 8); `gpio_sig_map.h:89-114,132-138` (PARL/I2CEXT1/CTE/TWAI) |
| 802.15.4 / BLE radio detail | Radio model + `IEEE802154_REG_BASE 0x600A3000` kept from the clone; source ZB_MAC renumbered 12 -> 21 (Applied). H2 marks the radio `SOC_IEEE802154_BLE_ONLY`, i.e. the one combo radio serves BLE and 802.15.4 — the cloned model's register-level detail (and the CTE antenna signals at sigmap 57..62/106..111) is not re-audited for H2. BLE virtual-controller hooks cloned with their IDF-version gate, as on C5 | `soc_caps.h:51-52,49` (`SOC_IEEE802154_SUPPORTED`, `..._BLE_ONLY`, `SOC_BT_SUPPORTED`); `reg_base.h:72`; `interrupts.h:39` |
| PARLIO RX interrupt + width | TX interrupt wired (Applied); RX source 52 unwired because the cloned PARLIO model asserts only its TX bit. Data width: the model accepts the C6's 16-bit transactions; H2 hardware is 8-bit (`soc_caps.h:371-372`) — transactions wider than 8 bits are not clamped | `interrupts.h:74`; `soc_caps.h:371-372` |
| Analog comparator (ANA_CMPR) | Supported on H2 (interrupt shares the GPIO interrupt) but **not modelled**: no device carved out of GPIO_EXT, no host seam. The C5 crate has a model (carved from `gpio_ext_reg.h`); porting it to the H2 register offsets is follow-up work | `soc_caps.h:38,261-262` (`SOC_ANA_CMPR_SUPPORTED`, `SOC_ANA_CMPR_INTR_SHARE_WITH_GPIO`); `reg_base.h:43` (GPIO_EXT base, same as C6) |
| ECDSA engine | Register storage only (Applied): START-type writes have no effect and no completion interrupt is ever raised by the block; firmware polling ECDSA DONE will not complete | `reg_base.h:37`; `soc_caps.h:77,526-529` (ECDSA caps) |
| USB-Serial/JTAG | Base `0x6000_F000` and supported flag verified (above); the shared `UsbSerialJtag` model is the C6/C3 one — register/bit-level differences, if any, not audited for the H2 | `soc_caps.h:53`; `reg_base.h:22` |
| GDMA / cache / ETM detail | Bases, versions and (for ETM) the source-header identity are verified (paragraph above); register-level behaviour beyond the C6 clone's modelled subset (cache ACS/fail interrupt registers, GDMA sleep-retention, ETM channel detail) is not re-audited | `soc_caps.h:197-201`; `cache_reg.h`; `soc_etm_source.h` (identical to C6) |
| Boards | `waveshare-h2-lcd147` / `xiao-esp32h2` are the C6 boards renamed; their pin wiring (BOOT/LED/RF-switch/LCD pins) is **not** sourced for any real H2 board. Treat as bare-module stand-ins until an H2 board is defined | — (no source; rename only) |
| LP peripheral detail | LP_AON/LP_WDT/LP_TIMER/LP_CLKRST/LPPERI register models cloned (bases verified above); the LP-timer HP interrupt renumbered to LP_RTC_TIMER=2 (Applied). Blocks that exist only on the C6 (LP_UART applied-removed; LP_I2C, LP_TEE) have no H2 base macro and fall to misc RAM. No LP-core wake behaviour exists to model (Applied LP-core row) | `reg_base.h:55-64` (H2 LP block list; no LP_UART/LP_I2C/LP_TEE) |
| Comment citations | Most in-code `soc/esp32c6/…:NNN` citations were renamed to `soc/esp32h2/…` with the C6 line numbers. Only citations added/edited for the Applied rows above were re-verified against the H2 headers; the rest are pointers to the corresponding H2 file, not verified line numbers | — |

## Boot proof

- Hermetic (no ROM/firmware): `esp32h2/tests/boot_proof.rs::
  boot_sequence_registers_and_uart0_output` — SocBus construction at the H2
  map (320 KB HP SRAM, 128 KB ROM window, 4 KB LP SRAM), EFUSE readback at
  the verified-same base `0x600B0800`, H2 interrupt matrix (UART0 = source
  33, status at +0x104, ECDSA = last map at +0x100), 256-entry MMU entry
  255, PCR readbacks (XTAL 32 at +0x10c, PLL 96/FOSC 8 at +0x120, UART0
  READY), ROM-stack boot entry, synthetic SRAM program printing `H2\n` on
  UART0.
- Mask ROM: `external_h2_mask_rom_boots_to_serial` (ignored, `external_*`)
  needs `esp32h2_rev0_rom.elf` (present locally under
  `~/.espressif/tools/esp-rom-elfs/20241011/`, sha256
  `f3aa0a0325947c4dfe886d7c342b84682b54c3374324fec08c7347d3cb1f0bde` at the
  time of writing). **Passes** (release, 0.97 s in the harness; also via the
  CLI `--chip esp32h2` with the ELF staged under `ESP32SIM_ROM_DIR`). Serial
  captured verbatim from the rev0 ROM on both paths:

  ```
  ESP-ROM:esp32h2-20221101
  Build:Nov  1 2022
  rst:0x1 (POWERON),boot:0xf (SPI_FAST_FLASH_BOOT)
  ```

  After the banner the ROM tries the (blank, 0xff) flash, prints
  `invalid header: 0xffffffff` in a loop and parks in `ets_vprintf` — with
  no app image supplied that is the expected no-firmware end state, not a
  boot failure (the banner + `SPI_FAST_FLASH_BOOT` selection are the proof).
- ROM-to-app: `external_h2_rom_to_app_boots_to_serial` (ignored, `external_*`)
  needs the rev0 ROM ELF plus a merged H2 flash image in
  `ESP32SIM_H2_MERGED_BIN` (bootloader@0x0, ptable@0x8000, app@0x10000 —
  `default.csv` app0@0x10000, `Soc::BOOTLOADER_OFFSET` 0). Built locally
  2026-12-14 with `arduino-cli compile --fqbn esp32:esp32:esp32h2` (core
  3.3.10) from a sketch whose `setup()` prints `H2_HELLO_START` after a
  500 ms delay and whose `loop()` repeats `H2_HELLO_LOOP` every second;
  merged bin sha256
  `af03b60168662ec3910231863be266601332d74b511fe380c559807b1cf58710`
  (4 MiB). **Passes** (release, 0.97 s; also via the CLI `--chip esp32h2`
  with `--flash-image` on the same merged bin: 200 Minsns in 4.7 s wall,
  `stop: MaxInsns`, 2064 interrupts delivered). Serial verbatim
  (deduplicated; the CLI prints UART0 twice under `--console both`):

  ```
  ESP-ROM:esp32h2-20221101
  Build:Nov  1 2022
  rst:0x1 (POWERON),boot:0xf (SPI_FAST_FLASH_BOOT)
  SPIWP:0xee
  mode:DIO, clock div:1
  load:0x408460f0,len:0x1214
  load:0x4083c2d0,len:0xe98
  load:0x4083efd0,len:0x2f6c
  entry 0x4083c2d0
  H2_HELLO_START
  boot ok
  H2_HELLO_LOOP
  H2_HELLO_LOOP
  ```

  **The stall it fixed (2026-12-14):** before the BUS_CLK_UPDATE row above,
  the same image stopped after `entry 0x4083c2d0` (200 Minsns, 0
  exceptions, 0 interrupts, core pc `0x40841a2e`): the bootloader's
  CPU-clock switch writes the new `CPU_FREQ_CONF`/`AHB_FREQ_CONF`/
  `SOC_CLK_SEL` (SPLL) values, sets `PCR+0x148` bit 0 and polls it —
  `lw a5,328(a4); andi a5,a5,1; bnez a5,…` at `0x40841a2e` with
  `a4 = 0x60096_000` (PCR) — and the cloned RegRam kept the written 1, so
  the poll never exited. Clearing bit 0 on write (instantaneous updates)
  is the whole engine fix; no other C5-class stall reproduces on H2
  (audit below).
  **ROM revision:** no rev-matched ROM is needed (contrast
  `esp32c5_rev100_rom.elf`): core 3.3.10's `esp32h2.rom.ld` header states
  "Compatible with ROM where ECO version equal or greater to 0", and all
  268 function assigns (282 total, 14 data) in the genuine rev0 ELF
  (sha256 `f3aa0a03…`, above) hold a `jal` at the veneer address landing
  exactly on the symbol's `nm` address — 268/268, zero missing, zero
  misdirected (checked 2026-12-14 over
  `~/.espressif/tools/esp-rom-elfs/20241011/esp32h2_rev0_rom.elf`).
  **C5 stall classes, audited on H2 (evidence decides):** (1) boot-mode
  strap: not a divergence — `GPIO_STRAP_REG` stays at the canonical
  `+0x38` (`register/soc/gpio_reg.h:110-114`, IDF v5.5.4) where the shared
  GPIO model presents the seeded strap word, and the ROM selects
  `boot:0xf (SPI_FAST_FLASH_BOOT)` above; (2) cycle counters: not needed —
  `SOC_CPU_HAS_CSR_PC` is 1 on H2 (`soc_caps.h:168`, as on the C6; the C5
  lacks it), so IDF's `esp_cpu_get_cycle_count` in M-mode reads
  `CSR_PCCR_MACHINE` 0x7e2 (`components/riscv/include/riscv/rv_utils.h:43,104-112`),
  which the model aliases to the advancing cycle count
  (`riscv-rv32` `state.rs:33,386` MPCCR/PCCR_U) regardless of
  `user_counters`; the bootloader entropy loop (`bootloader_random.c:52-55`)
  therefore advances and boot completes; (3) LP_TIMER update latch: H2's
  `LP_TIMER_MAIN_TIMER_UPDATE` is bit 28 (`register/soc/lp_timer_reg.h:49-55`,
  as on the C6, not the C5's bit 27) and the model already latches on
  `1 << 28` (`periph.rs:213,229` LpSys, `0xc10`); (4) interrupt-matrix routing:
  H2 is a PLIC chip (`soc_caps.h:167` `SOC_INT_PLIC_SUPPORTED`), not a
  CLIC chip, so there is no CLIC ID-vs-line encoding to get wrong — the
  CLI run above delivered 2064 interrupts (core0 int5 ← source 7
  FROM_CPU0 ×8, int8 ← source 45 SYSTIMER_T0 ×2056), i.e. the FreeRTOS
  yield and the systimer tick both fire and the scheduler runs the main
  task; (5) cache/MMU: the bootloader's flash segment loads and the app's
  flash-window code runs to `setup()` (serial above) on the cloned
  256-entry MMU. The hermetic `boot_sequence_registers_and_uart0_output`
  test now also regression-checks the BUS_CLK_UPDATE self-clear.
