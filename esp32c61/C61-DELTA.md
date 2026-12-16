# ESP32-C61 delta checklist (C6 clone -> C61)

This crate was cloned from `esp32c6/` (crate/package/board strings renamed
`esp32c6`->`esp32c61`, `C6`->`C61` where they denote the chip; shared
`esp-periph`/`esp-soc` API names such as `UartLayout::C6`, `AhbLayout::C6`,
`LedcLayout::C6` and `GdmaH2::map_c6` keep their C6 spelling
because those crates expose no C61 variant — `ChipPins::C61`,
`GpioLayout::C61`, `EtmLayout::C61` and a `SarAdc` C61 channel table were added
additively, see the Applied table).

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
| MMU entry bits | VALID bit 9 (`1<<9`), page field `& 0x1ff` | VALID bit 10 (`1<<10`); bit 9 is `SOC_MMU_ACCESS_SPIRAM` (resolves into the fitted PSRAM array — see the PSRAM backing row below) | `ext_mem_defs.h:49-50` |
| PSRAM backing | `has_psram=false` forced, `run_spi` passed a throwaway empty Vec, and `resolve()` mapped every valid MMU entry into flash ignoring bit 9 | `SocBus::psram` backing (empty = none fitted) with inherent `SocBus::set_psram_size` (0 unfits; >64 MiB refused; flips `SpiMem::has_psram` on both engines and sizes the octal MR2 field, mirroring the C5 bus sizing call); `resolve()` bit 9 (`MMU_PSRAM`) resolves read/write/fetch into the array and faults where none is fitted; guest window stores go through `psram_window_store` (valid PSRAM entries only, window code version moved); `run_spi` executes SPI1 commands against the real array (dirty flash-or-PSRAM ranges invalidate the window); `flash_off` refuses PSRAM entries so BLE flash patching cannot alias them. The generic `esp_soc::SocBus::set_psram_size` trait override (in `soc.rs`) delegates to that inherent sizing, and `reboot()` re-arms presence/MR2 on the fresh SPI engines while the array in `SocBus::psram` survives untouched (mirroring the C5/S3); GDMA OUT walks HP SRAM plus valid PSRAM window entries through the bus-local `PsramOut` `OutMemory` seam (descriptor write-back moves the window code version), and GDMA IN scatters through the `Bus` into `psram_window_store`, so SPI2/PARLIO/SHA OUT and SPI2/I2S IN buffers in the window round-trip when sized and fault (`OUT_DSCR_ERR`) where unfitted. CLI `--psram-mb` and the WASM C61 arm size it like the C5 arms. Default off: nothing fitted at power-on, existing behaviour unchanged | `soc/esp32c61/include/soc/soc_caps.h:68` (`SOC_SPIRAM_SUPPORTED 1`), `:340` (`SOC_PSRAM_DMA_CAPABLE 1`), `:156` (`SOC_AHB_GDMA_SUPPORT_PSRAM 1`), `:352` (`SOC_SPI_MEM_PSRAM_FREQ_AXI_CONSTRAINED`); `soc/esp32c61/include/soc/ext_mem_defs.h:49-50,68` (PSRAM bit 9, valid bit 10, 512 entries); `components/esp_psram/esp32c61/Kconfig.spiram` (the SPIRAM_MODE choice is QUAD only, default 40M — the shared `SpiMem` engine's CS1 quad commands run against the slice; device init `device/esp_psram_impl_ap_quad.c` connected-check/DEVICE_ID/reset/QPI sequence, quad 2/4/8 MiB densities in `esp_quad_psram_defs_ap.h:21-61`); page size is guest-selectable here (`register/soc/spi_mem_c_reg.h:3227-3259` `SPI_MMU_PAGE_SIZE[4:3]`, `hal/esp32c61/include/hal/mmu_ll.h:74-81` 64/32/16/8 KB — unlike the C5's fixed 64 KB, the resolve uses the bus's existing `page_shift()`) |
| Interrupt source numbering | C6 table (WIFI_MAC=0 … ECC=76, COUNT=77) | C61 table (66 sources, COUNT=66): WIFI_MAC 0, WIFI_MAC_NMI 1, WIFI_PWR 2, WIFI_BB 3, BT_MAC 4, BT_BB 5, BT_BB_NMI 6, LP_TIMER 7, COEX 8, BLE_TIMER 9, BLE_SEC 10, I2C_MST 11, ZB_MAC 12, PMU 13, EFUSE 14, LP_RTC_TIMER 15, LP_WDT 16, LP_PERI_TIMEOUT 17, LP_APM_M0 18, FROM_CPU0..3 19..22, ASSIST_DEBUG 23, TRACE 24, CACHE 25, CPU_PERI_TIMEOUT 26, GPIO_PRO 27, GPIO_EXT 28, PAU 29, HP_PERI_TIMEOUT 30, MODEM_PERI_TIMEOUT 31, HP_APM_M0..M3 32..35, CPU_APM_M0/M1 36/37, MSPI 38, I2S0 39, UART0 40, UART1 41, UART2 42, LEDC 43, USB_SERIAL_JTAG 44, I2C_EXT0 45, TG0_T0/T1/WDT 46/47/48, TG1_T0/T1/WDT 49/50/51, SYSTIMER_T0..T2 52..54, APB_ADC 55 (= TEMPERATURE_SENSOR), SLC0 56, SLC1 57, DMA_IN_CH0/1 58/59, DMA_OUT_CH0/1 60/61, GSPI2 62, SHA 63, ECC 64, ECDSA 65, MAX 66. Removed vs C6: LP_UART 16, LP_I2C 17, LP_APM0, UHCI0, TWAI0/1, RMT, MCPWM0 61, PCNT, PARL_IO, SLC (old name), DMA_IN/OUT_CH2, AES, RSA. New vs C6: UART2, CPU_APM_M0/M1, SLC1, ECDSA, split GPIO_PRO/GPIO_EXT | `soc/esp32c61/include/soc/interrupts.h:19-86` (implicit enum order; `ETS_UART2_INTR_SOURCE` :61, `ETS_APB_ADC_INTR_SOURCE` :74, `ETS_SLC1_INTR_SOURCE` :77, `ETS_ECDSA_INTR_SOURCE` :85) |
| Interrupt-matrix status regs | `+0x134..=0x13c` (77*4) | `+0x108..=0x110` region (STATUS_REG_0 at +0x108); CLOCK_GATE at +0x128; last map (ECDSA) at +0x104 | `soc/esp32c61/register/soc/interrupt_matrix_reg.h:1271` (STATUS_REG_0 +0x108), `:1385` (CLOCK_GATE +0x128), `:1252` (ECDSA map +0x104) |
| UART2 (third HP UART) | UART0/1 at blocks 0x00/0x01, LP UART in console slot 3 | UART2 mounted at block 0x06 (`0x6000_6000`, the slot RMT occupied on C6), source UART2=42; console slot 3 now carries UART2 (no `[lp] ` tag — the LP UART device is removed, below) | `soc/esp32c61/register/soc/reg_base.h:14` (`DR_REG_UART2_BASE 0x60006000`); `soc_caps.h:424` (`SOC_UART_HP_NUM (3)`, no `SOC_UART_LP_NUM`) |
| EFUSE base | `0x600B_0800` | `0x600B_4800` (device-set delta moved; the LP-domain aliasing at block 0xb0 is reworked accordingly) | `reg_base.h:55` (`DR_REG_EFUSE0_BASE 0x600B4800`) |
| EFUSE security fields | C6-clone `EFUSE_SEC_LAYOUT_4BIT`: CNT [20:18]@+0x34, SB_EN bit20@+0x38, KP0 [27:24]@+0x34 | **Additive `EFUSE_SEC_LAYOUT_C61`** in `esp-periph` (crypt word offset + KP position table + aggressive field generalised, other layouts byte-identical): CNT [25:23]@RD_REPEAT_DATA0 +0x30, SB_EN bit26 + AGGRESSIVE bit27 @RD_REPEAT_DATA1 +0x34, KEY_PURPOSE_0..5 packed [3:0]+4k @+0x34; `secure_boot_aggressive_revoke_enabled()` helper added | `soc/esp32c61/register/soc/efuse_reg.h:162` (word +0x30), `:275-282` (CNT), `:318` (word +0x34), `:319-360` (KEY_PURPOSE), `:368-382` (SB_EN/AGGRESSIVE); `hal/esp32c61/include/hal/efuse_ll.h:35,55` |
| GPIO_EXT base | `0x6009_1F00` | `0x6009_1E00` (device-set block moved) | `reg_base.h:36` (`DR_REG_GPIO_EXT_BASE 0x60091E00`) |
| ECDSA register block | No device model, no interrupt source (on C6) | Modelled at `0x6008_E000` (block 0x8e, source ECDSA=65): HAL state FSM (START→LOAD, LOAD_DONE→IDLE/GET, GET_DONE→IDLE) + FIPS 186-4 verify over Z/R/S/QAX/QAY (`ecdsa.rs`). Register storage alone hung `ecdsa_hal_verify_signature` (evidence E2). Remaining gaps in the deferred ECDSA row (SHA-peri z path, sign-generate key source) | `reg_base.h:33` (`DR_REG_ECDSA_BASE`); `soc_caps.h:67` (`SOC_ECDSA_SUPPORTED`); `interrupts.h:85`; `ecdsa_reg.h` (whole file) |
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
| GPIO strap / boot mode | C6 clone: no strap seeding; the shared GPIO model's canonical strap word (+0x38) is ENABLE_W1TS on the C61 map, so `GPIO_STRAP_REG` (+0x0) read register RAM 0 and the rev100 ROM took USB download (`boot:0x0 (USB_BOOT)`) in both the wasm factory and the CLI | **Strap presented at the C61 offset and seeded by default**: `GPIO_STRAP_REG` (0x6009_1000+0x0) presents the seeded strap field on the bus (`bus.rs` periph_read intercept, like the C5 GPIO_IN hook; bits 15:0 per the header field); the field is latched from pad levels (`periph::strap_word_from_levels`: bit0 MTMS/GPIO3, bit1 MTDI/GPIO4, bit2 GPIO8, bit3 GPIO9) at construction and re-latched in `reboot()` after `restore_external`, and the host `set_strap` seam drives the same pads so the CLI `--strap` value and pad-level drives agree. Unbonded pads resolve high in this model → word 0xf → `decode_boot_mode` = SpiFlash. `decode_boot_mode` mirrors the rev100 mask ROM's own masks/strings (`main` at 0x4001cf3e: bit3 SPI_FAST_FLASH_BOOT, `(S&15)==2` UART0_BOOT, `(S&15)==0` USB_BOOT, `(S&12)==4 && (S&15)==6` DOWNLOAD(USB/UART0/SDIO_REI_FEO), `(S&15)` in {7,4,5} the other DOWNLOAD(USB/UART0/SDIO_*) strings, `(S&15)==1` SDIO_REI_FEO_V1_BOOT, `(S&15)==3` assert) and `soc/boot_mode.h` (`IS_1XXX` bit3 = `ETS_IS_FAST_FLASH_BOOT`). The C6 ROM decodes identically but reads the strap at +0x38 (`lw a5,56(s1)` in `esp32c6_rev0_rom.elf` `main`) — the shared model's 0x0f default at +0x38 is why C6 SPI-boots by accident while C61 did not. GPIO7 (JTAG select, `io_mux_reg.h:156`) has no named strap bit in the C61 header and is not latched here. Because the seeding lives in `Peripherals::new`/`machine()`, both the wasm factory and the CLI `setup_c61` inherit it with no per-path `set_strap` (the S31-style explicit call is only needed there because its default differs) | `register/soc/gpio_reg.h:17` (STRAP +0x0), `:18-24` (GPIO_STRAPPING [15:0]); `register/soc/reg_base.h:35` (GPIO base); `register/soc/io_mux_reg.h:135,141,162,168` (boot-select pads 0-3); `include/soc/boot_mode.h:13,42,51`; ESP32-C61 datasheet boot-mode table (GPIO9=1 SPI boot any GPIO8 — the datasheet-default pull-up strap pin — GPIO8=1/GPIO9=0 joint download, matching the ROM `(S&12)==4` mask); mask-ROM disassembly of `esp32c61_rev100_rom.elf` `main` at 0x4001cf3e (`lw` 0x60091000+0, `andi 8`; flash-bootloader gate at 0x4001d17e) and `esp32c6_rev0_rom.elf` `main` (`lw` +0x38) for contrast (riscv32-esp-elf-objdump, IDF v5.5.4 toolchain) |
| SARADC channels | 7 accepted (`pin <= 6` host seam; shared table ch0..6 -> GPIO0..6) | 4 channels: host seam accepts only GPIO1/3/4/5 (the C61 ADC1 pins); the shared `SarAdc` channel table gains an additive C61 entry (unit 0, ch0..3 -> GPIO1/3/4/5) | `soc_caps.h:80-81` (`SOC_ADC_PERIPH_NUM (1U)`, `SOC_ADC_MAX_CHANNEL_NUM (4)`); `soc/esp32c61/include/soc/adc_channel.h:8-19` (ADC1 ch0..3 = GPIO1/3/4/5); C6 caps/ adc_channel.h for contrast |
| LP_TIMER update latch bit | Bit 28 (`1 << 28`, the C6/H2 encoding) | **Bit 27** in `LpSys`: MAIN_TIMER_UPDATE latches on `1 << 27` | `soc/esp32c61/register/soc/lp_timer_reg.h:83` (`LP_TIMER_MAIN_TIMER_UPDATE (BIT(27))`) |
| PMU sleep offsets + deep/light discriminator | C6 map: CNTL0 +0x120, CNTL2 +0x128, STATUS0 +0x140, INT_RAW +0x15c (ST/ENA/CLR/LP/PWR/COMM +0x160..+0x184); deep flag read from LP_AON_STORE9 +0x24 | **C61 map (+4 from CNTL0 on)**: CNTL0 +0x124 SLEEP_REQ (bus hook), CNTL2 +0x12c WAKEUP_ENA, STATUS0 +0x144, INT_RAW +0x160 (ST +0x164, ENA +0x168, CLR +0x16c; LP_RAW +0x170, ST +0x174, ENA +0x178, CLR +0x17c; LP_CPU_PWR0 +0x180, PWR1 +0x184, HP_LP_CPU_COMM +0x188, bits unchanged); deep/light flag is LP_AON_STORE8 bit0 at +0x20 (`RTC_SLEEP_MODE_REG`), not STORE9. C61-crate-local (`Pmu`/`sleep.rs`/`bus.rs`/`soc.rs`), other chips untouched | `soc/esp32c61/register/soc/pmu_reg.h:2360` (CNTL0), `:2391` (CNTL2), `:2491` (STATUS0), `:2631` (INT_RAW), `:2671,:2711,:2751` (HP ST/ENA/CLR), `:2791,:2880,:2969,:3058` (LP RAW/ST/ENA/CLR), `:3147,:3215,:3234` (PWR0/PWR1/COMM); `hal/esp32c61/include/hal/pmu_ll.h:465,481,501,526`; `esp_rom/esp32c61/include/esp32c61/rom/rtc.h:75` (`RTC_SLEEP_MODE_REG` = STORE8); `soc/esp32c61/register/soc/lp_aon_reg.h:113` (STORE8 +0x20) |
| Cache controller DATE | C6 extmem DATE `0x2207_0400` at +0x3fc | DATE `36774432` at +0x3fc. The five modelled operation registers (FREEZE_CTRL +0x2c, LOCK_CTRL +0x88, SYNC_CTRL +0x98, PRELOAD_CTRL +0xd8, AUTOLOAD_CTRL +0x134) are kept cloned (offsets not re-audited for C61 — see Deferred) | `soc/esp32c61/register/soc/cache_reg.h:1217,1220` (CACHE_DATE default 36774432) |
| SDIO slave kept | SDIO slave device (HINF/SLC/SLCHOST blocks, source SLC0) | **Kept, sourced for C61**: `SOC_SDIO_SLAVE_SUPPORTED`, HINF/SLC/HOST bases at the same addresses (HOST is the SLCHOST rename), sources SLC0=56/SLC1=57. The cloned model's CIS_CONF word-to-address mapping follows the workspace's existing C61 TRM citation (ESP32-C61 TRM v1.0, Register 31.4) | `soc_caps.h:62`; `reg_base.h:25-27` (HINF 0x60016000, SLC 0x60017000, HOST 0x60018000); `interrupts.h` SLC0/SLC1; `esp32/src/periph.rs:1658-1659` (TRM Reg 31.4 citation style reused in `sdio.rs`) |
| Wi-Fi / BLE / 802.15.4 kept | Wi-Fi MAC device + full virtual station/AP link; BLE virtual controller; 802.15.4 radio (ZB_MAC) | **Kept**: Wi-Fi 6 (`SOC_WIFI_SUPPORTED`, `SOC_WIFI_HE_SUPPORT`) with MAC version 3 (model detail deferred), BLE 5.0, and the 802.15.4 radio model (ZB_MAC source exists). The `SOC_IEEE802154_SUPPORTED` caps define is commented out in IDF 5.5.4 — noted, not acted on (see Deferred) | `soc_caps.h:33` (WIFI), `:522` (HE), `:523` (MAC v3), `:527,530` (BLE 5.0); `soc_caps.h:28` (IEEE802154 commented), `:541` (`SOC_PHY_COMBO_MODULE` Wi-Fi/BLE/15.4); `interrupts.h` ZB_MAC=12 |
| Pin routing (`ChipPins::C61` / `UartPins::C61`) | `ChipPins::C6` (31 pins) and C6 native UART0 tuple (TX16/RX17) at route sites | Additive `esp_soc` entries: `ChipPins::C61` (30 pins, mux_base 0 — see GPIO row) used at this crate's route sites. `UartPins::C61` native (TX GPIO11, RX GPIO10); SPI2 native tuple (func 2, CLK GPIO6, MOSI GPIO7, MISO GPIO2, CS GPIO8 — note CS moved from the C6's GPIO16) | `soc/esp32c61/include/soc/uart_pins.h:15-16` (`U0RXD_GPIO_NUM 10`, `U0TXD_GPIO_NUM 11`); `soc/esp32c61/include/soc/spi_pins.h:22-26` (SPI2 MISO2/HD3/WP4/CLK6/MOSI7/CS8 at :26) |
| Crate identity | `esp32c6`, `C6`, ROM `esp32c6_rev0_rom.elf` | `esp32c61`, `C61`, ROM `esp32c61_rev100_rom.elf` (`Soc::NAME`/`ROM_ELF`, corrected 2026-12-15 from the clone's stale `rev0` name — no `esp32c61_rev0_rom.elf` exists upstream) | Published ELF name in esp-rom-elfs releases 20260313/20260528; fetched from 20260528 on 2026-12-15 (see Boot proof) |
| Board names (strings only) | `waveshare-c6-lcd147`, `xiao-esp32c6` | `waveshare-c61-lcd147`, `xiao-esp32c61` (pinouts cloned, see deferred) | renaming per task; no C61 board pinout sourced — see deferred |
| Wasm / CLI routing | C6 factory arms | `MachineKind::C61` variant + `new_impl` arm (bare `esp32c61`/`c61` and the board names, board wrapped + attached exactly like the C6 arm) + `attach_devices` arm + bridge allowlist; CLI `--chip esp32c61|c61` with a cloned `setup_c61` | mechanical mirror of the C6/C5/H2 arms in `wasm/src/lib.rs`/`machine.rs` and `cli/src/lib.rs` |
| CPU interrupt controller: CLIC | PLIC at `0x2000_1000` (`Intc::plic_*`, `Soc::irqs` = arbitrated line, INTPRI PLIC-mirror regs) | Standard CLIC at `0x2080_0000` (ctrl `0x2080_1000`, 48 IDs): shared `esp_periph::clic::ClicCore` byte-lane control words (IP/IE/ATTR/CTL, priority CTL[7:5] with NLBITS 3), level follows input, edge latches until taken/IP-ack; INTMTX map value **is** the CLIC ID (masked 6 bits; IDF `intr_matrix_route` stores line + 16, `components/riscv/interrupt_clic.c:17`, so external lines route as IDs 16..47 and 0 = `ETS_INVALID_INUM` is unrouted); core runs `clic`+`clic_std` (mtvec mode 3 + mtvt, `mintthresh` CSR 0x347 / `mintstatus` 0xFB1 gate delivery); INTPRI keeps only the `FROM_CPU` latches. The memory-mapped threshold mirror storage stays 0 — firmware drives the CSR on this standard-CLIC chip. `Soc::irqs` presents the candidate (ID ≥ 16) as `line \| level<<8 \| SHV<<16` (`interrupt_taken` completes edge IDs); core-local IDs 3/7 are presented flagged-literal, see the CLINT_M row below. The C61 `clic_reg.h` is identical to the C5's (diff-verified except copyright/`#include`), and IDF names the C61 alongside the C5 as a standard-CLIC target — the C5 pattern applies without field changes | `soc/esp32c61/register/soc/clic_reg.h:13-19,45,66,74` (`NLBITS` 3, `CLIC_EXT_INTR_NUM_OFFSET` 16, bases, config/info/thresh, `CLIC_INT_CTRL_REG`); `soc_caps.h:132-133` (`SOC_INT_PLIC_SUPPORTED` 0, `SOC_INT_CLIC_SUPPORTED` 1); `components/hal/include/hal/interrupt_clic_ll.h:22,25,46` (`RV_TOTAL_INT_COUNT` 48, `RV_INT_MASK` 63); `components/riscv/include/esp_private/interrupt_clic.h:60-66` (C61 standard CLIC); `soc.h:211,224` (`ETS_MAX_INUM` 31, `ETS_INVALID_INUM` 0); `soc/esp32c61/register/soc/interrupt_matrix_reg.h:1252-1258` (map field `[5:0]`) |
| CLINT_M internal interrupts (CLIC IDs 3/7) | `cpu_sub` RegRam storage in the first 4 KB at `0x2000_0000` only: no msip/mtimecmp model, no MTIP/MSIP delivery, `Soc::irqs` filtered IDs < 16 out | `ClintM` (`periph.rs`) over the full 64 KB window, `CLINT_END 0x2001_0000`: msip (+0x0) level bit feeds CLIC ID 3 input, and the 64-bit mtime/mtimecmp pair feeds ID 7 (`mtip = mtime >= mtimecmp`) — pending folds into the `ClicCore` input in `refresh_lines`, so CLIC IE/level/SHV and the `mintthresh` CSR arbitrate IDs 3/7 like any external ID (de-assert by clearing MSIP, or IE[7], or writing mtimecmp ahead). mtimectl EN resets set, OVF sets at counter MAX and clears on a write of 0, SAM half-latches reads; mtimeload pair writes load the full counter — those four details are carried from the esp32c5 `ClintM` pattern (its TRM §2.8.3) and are **not** re-sourced from a C61 TRM (see Deferred). `mtime` advances in the bus device tick at modelled `MTIME_HZ = CPU_HZ` (160 MHz, 1:1 with bus cycles — no separate timer-counter rate is published in the C61 `clint_reg.h`, so the absolute rate is unverified; expiry/deadline honoured in CPU cycles). `Soc::irqs` presents IDs 3/7 with the `CLIC_IRQ_INTERNAL` flag (literal ID in bits 4:0) and `interrupt_taken` recovers the ID. The C61 `clint_reg.h` is identical to the C5's (diff-verified) | `soc/esp32c61/register/soc/clint_reg.h:14,22,30,38,58,66`; `soc/esp32c61/register/soc/reg_base.h:63` (`DR_REG_CLINT_M_BASE` 0x20000000) |
| PCR READY readbacks | No READY-bit model: every `*_CONF` word read back its stored value (READY bits 0) | RO `*_READY` bits ORed at readback on all 22 CONF blocks that define them (UART0/1/2, MSPI bit 3, LEDC, TG0/TG1, SYSTIMER, I2S, USB_DEVICE, INTMTX, SPI2, AES, SHA, RSA, ECC, DS, HMAC, ECDSA, TCM/PSRAM_MEM_MONITOR, ETM), audited from the C61 header (offsets differ from the C5's — e.g. MSPI_CONF is +0x24 here, +0x18 on the C5). Without this the mask ROM's `uart_hal_init_reset` polls `PCR_UART0_READY` forever after its reset pulse (the first stall after the CLIC window, 2026-12-15) | `soc/esp32c61/register/soc/pcr_reg.h` READY fields: UART0:32, UART1:120, UART2:208, MSPI:303, LEDC:428, TG0:495-512, TG1:579-596, SYSTIMER:663, I2S:710,717, USB_DEVICE:993, INTMTX:1019, SPI2:1132, AES:1187, SHA:1213, RSA:1239, ECC:1291, DS:1343, HMAC:1369, ECDSA:1395, TCM_MEM_MONITOR:1462, PSRAM_MEM_MONITOR:1488, ETM:2137 (all RO, default 1) |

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
C6's PLIC — the CLIC/CLINT front-end is ported from `esp32c5` (Applied table
below); the C6 `cpu_sub` window at 0x20001000 is gone (no PLIC window exists).
There is no USB-OTG on either chip (no `SOC_USB_OTG` in either caps file;
only USB-Serial/JTAG, `soc_caps.h:29`).

| GDMA version 2, 2 pairs | Model cloned as AHB v1 (`AhbLayout::C6`, 3 pairs): IDF's v2 LINK_ADDR writes landed in storage and the low LINK control bits never started a channel, so no `running && peri_sel` channel existed for I2S/SHA/etc. | **Applied: `AhbLayout::C61`** — v2 LINK/LINK_ADDR (+0x3ac/0x3b8), FIFO status and interrupts at the C5's offsets/fields (verified register-by-register against both IDF v5.5.4 headers), 2 channel pairs only (pair-2 offsets are plain storage), DONE_DES_ADDR in-block at IN +0x40 / OUT +0x40 instead of the C5's 0x410 block. Legacy C6-style LINK programming (never-written LINK_ADDR) still accepted, as on `AhbLayout::C5`. PSRAM-window buffers/descriptors resolve through the bus's `PsramOut` seam (see Applied PSRAM row) | `soc_caps.h:151` (`SOC_AHB_GDMA_VERSION 2U`), `:153` (`SOC_GDMA_PAIRS_PER_GROUP_MAX 2`); `register/soc/ahb_dma_reg.h` (LINK_ADDR_CH0 +0x3ac, OUTLINK_START_CH0 bit 1, DONE_DES_ADDR_CH0 +0xb0); `reg_base.h:29` (base 0x60080000 unchanged) |

| ETM event/task numbering + GPIO_EXT bindings | `EtmLayout::C6` numbering cloned (dispatch 48+g / 50+c / 89+i, MCPWM fired at 61..) and GPIO ETM bindings decoded only at the canonical C6 words — a real IDF GPTimer→GPIO guest installed cleanly but never toggled (c61-sec fixture E4) | **Applied: `EtmLayout::C61`** — TG alarms 49+2g (timer0 only fired, `TIMER_LL_ETM_EVENT_TABLE` [2][1]), SYSTIMER 53+c, ADC thresholds 57+i, TG tasks 81+10g+5t, ADC tasks 101..104, GDMA starts 125/126/128/129; MCPWM defines no ids on this chip so its counters drain unfired. DATE 36737361 at +0x1f4, EVT_ST0..3/TASK_ST0..4 at +0x1a8/+0x1c8, 7-bit event fields. GPIO task/event bindings decode the C61 GPIO_EXT map (`GpioLayout::etm_ext`: EVENT +0xf18 6-bit sel, TASK +0xf58 five pins/word 6-bit fields) — numbering alone left the fixture at `count=0`; with bindings it prints `C61_ETM_TOGGLES count=1 level=1 alarm_cb=1` (see `docs/evidence/c61-sec-fixture/README.md` E4 resolution; `alarm_cb=1` is the guest poll exiting at the first autoreload wrap, not a dispatch bug) | `soc/esp32c61/include/soc/soc_etm_source.h:57-68,191-236`; `hal/esp32c61/include/hal/timer_ll.h:45-52`; `soc/esp32c61/register/soc/soc_etm_reg.h:1398,1410,2597,4689,7097,7111-7112`; `soc/esp32c61/register/soc/gpio_ext_reg.h:57,209` (`reg_base.h:35-36`); `hal/esp32c61/include/hal/gpio_etm_ll.h` (5-pin groups) |

## Deferred-unverified (cloned-from-C6, needs C61 work)

| Area | Status / why deferred | Source for the real C61 value |
|---|---|---|
| GDMA version 2 register detail (Applied above) | The v2 layout is applied; still not re-audited: ETM wiring for GDMA, sleep-retention registers, and the split WEIGHT_EN_TX/RX + ARB_TIMEOUT_TX/RX storage registers (+0x3cc..0x3d8, plain storage). PSRAM-window descriptors/buffers resolve through the `PsramOut` gather/SHA seam and the Bus IN scatter (Applied PSRAM row); I2S DMA stays SRAM-only (see Deferred PSRAM residuals) | `soc_caps.h:151-156`; `ahb_dma_reg.h` |
| PSRAM backing residuals | Backing store applied (see Applied PSRAM row). Still unmodelled: (1) PSRAM ECC (`CONFIG_SPIRAM_ECC_ENABLE`, off by default in `Kconfig.spiram` — the MSPI ECC/PMS region registers are plain storage, no ECC transform); (2) the shared engine's quad `DEVICE_ID` encodes only 2/4/8 MiB densities, so a >8 MiB array answers 0xff on CS1 DEVICE_ID and IDF quad init sizes it 0 (same limit as the C5 model); (3) I2S TX/RX DMA stays SRAM-only (its bus seams read `sram_bytes`/`sram_store` directly, unlike the `gather_dma_out`/SHA `PsramOut` seam); (4) MSPI timing tuning at SPIRAM_SPEED_80M/120M writes its delay/calibration registers to storage and sweeps CS1 sync reads — the engine answers exact bytes regardless of delay, so the sweep passes trivially, but no timing fidelity is claimed | `soc_caps.h:339-352`; `components/esp_psram/esp32c61/Kconfig.spiram` (SPIRAM_ECC_ENABLE, speeds); `device/esp_psram_impl_ap_quad.c` (timing-tuning call site) |
| ETM remaining ids | Numbering + GPIO bindings applied (above). Still unmodelled: LEDC events (29..48) / tasks (25..80) — the shared LEDC model has no ETM counters and the C61 glue no LEDC ETM tasks; ZERO_DET (25..28, no ana_cmpr model — see its row); GDMA/REGDMA/I2S/RTC/TMPSNSR/PMU events (no counters). Channels wired there warn once as unmodelled | `soc/esp32c61/include/soc/soc_etm_source.h:33-48,64-110,135-190` |
| PCR remaining gaps | Offsets for SYSCLK/FREQ_QUERY/PLL_DIV/BUS_CLK_UPDATE/ETM and the READY readbacks are applied (above), with C6 seed values kept. Still open: (1) PCR readback field defaults (XTAL_FREQ_VAL etc.) not re-derived for C61; (2) GPTimer/UART/SPI clock-source selection (PLL_F80M defaults) not modelled, as on C6. Also: four `ClintM` details (mtimeload pair, SAM latching, OVF clear-on-0, MTIME_EN reset) are carried from the esp32c5 pattern/TRM, not re-sourced from a C61 TRM — the C61 `clint_reg.h` offsets they hang on are identical to the C5's, but the bit semantics are unverified for C61 silicon | `pcr_reg.h` (whole file); `clint_reg.h` (mtimeload pair absent) |
| EFUSE field layout (non-security) | Block base verified (moved) and security fields applied (Applied rows). The remaining word/bit seeding in `efuse_c61` (wafer/pkg/block-version/flash-cap, MAC words) is the C6 clone's, flagged in-code as unverified for the C61 | `reg_base.h:55` (base, verified moved); remaining C61 efuse field definitions not cross-checked |
| GPIO signal routing remaining | `ChipPins::C61`, the 30-pin count, `GpioLayout::C61` offsets, IO_MUX +0x0 pads, the native UART0/SPI2 tuples are applied, and the strap/boot-mode residual is resolved (Applied GPIO strap row: the bus presents the latched strap word at `GPIO_STRAP_REG` +0x0). Still cloned: (1) individual peripheral signal numbers at route sites beyond those verified (I2CEXT0, RMT-absent sites, I2S, LEDC pins); (2) GPIO7's JTAG-select strap bit (no per-bit name in the C61 `gpio_reg.h` [15:0] field) is not latched — it reads 0 as before; (3) FUNC_OUT_SEL reset fill 128 kept (C61 header default not verified) | `gpio_reg.h:17,2091-2094` (STRAP +0x0, SIG0_IN_SEL bit 8); `gpio_sig_map.h` |
| Wi-Fi MAC v3 / MODEM_BB detail | Wi-Fi MAC model + `ModemBb` kept from the clone; C61's MAC is version 3 (`soc_caps.h:523`) and MODEM_SYSCON moved (`reg_base.h` modem :8 `0x600A9C00`), PWDET_CONF is at `0x600A0808` (`reg_base.h:64`, C6: 0x600A0810). Register-level detail not re-audited. 802.15.4 caps define is commented out in IDF 5.5.4 (`soc_caps.h:28`) while ZB_MAC=12 and `SOC_PHY_COMBO_MODULE` (Wi-Fi/BLE/15.4, :541) exist — radio model kept cloned | `soc_caps.h:28,523,541`; `reg_base.h:64`; modem `reg_base.h:8` |
| 802.15.4 / BLE radio detail | Radio model + `IEEE802154_REG_BASE` kept from the clone; BLE virtual-controller hooks cloned with their IDF-version gate, as on C6/C5. C61 marks BLE 5.0 + CTE (`soc_caps.h:530,536`) — register detail not re-audited | `soc_caps.h:527-538`; `interrupts.h` ZB_MAC/BLE sources |
| Analog comparator (ANA_CMPR) | Supported on C61 but **not modelled**: no device carved out of GPIO_EXT, no host seam. The C5 crate has a model; porting it to the C61 register offsets is follow-up work | `soc_caps.h:21,221-223` (`SOC_ANA_CMPR_SUPPORTED`, NUM 1U, ETM support); `reg_base.h:36` (GPIO_EXT base) |
| ECDSA engine (residual) | FSM + verify modelled (Applied row above). Still open: (1) SHA-peripheral z path (MESSAGE_MEM + SHA_START/CONTINUE) is storage only, SHA_BUSY reads idle — verify reads Z_MEM (the USER_PROVIDED path); (2) sign-generate/export need the eFuse private key `configure_ecdsa_periph` selects, not sourced — those modes complete the FSM with RESULT=0 and untouched R/S instead of fabricating a signature | `ecdsa_reg.h:284-334` (SHA sub-block); `ecdsa_hal.c:28-70,77-102` |
| ECC_MULT CONF layout | C6 clone applied: WORK_MODE[7:5], VERIFICATION_RESULT bit 8. C61 silicon is WORK_MODE[7:4], SECURITY_MODE[8], VERIFICATION_RESULT[29] — the clone decoded IDF mode 3 as mode 1 and never asserted INT_RAW, hanging HW-ECC genkey's pubkey check (evidence E1). Fixed in `ecc.rs` (modes 0/2/3); Jacobian (4/6/7) and mod-op (8-11) modes remain unmodelled and never assert INT_RAW | `ecc_mult_reg.h:103-138` (C61) vs C6 `ecc_mult_reg.h:110,117` |
| USB-Serial/JTAG | Base `0x6000_F000` and supported flag verified (above); the shared `UsbSerialJtag` model is the C6/C3 one — register/bit-level differences, if any, not audited for the C61 | `soc_caps.h:29`; `reg_base.h:21` |
| Cache / GDMA / ETM register detail | Bases verified (above); register-level behaviour beyond the C6 clone's modelled subset (cache ACS/fail interrupt registers, GDMA v2 sleep-retention, ETM channel detail) is not re-audited | `soc_caps.h:151-162`; `cache_reg.h`; `ahb_dma_reg.h` |
| LP peripheral detail | LP_AON/LP_WDT/LP_TIMER/LP_CLKRST/LPPERI register models cloned (bases verified above); the LP-timer HP interrupt renumbered (LP_TIMER still source 7, LP_WDT 18->16). **LP SRAM window kept cloned (16 KB at 0x50000000)**: C61 `soc.h` defines no `SOC_RTC_IRAM_HIGH` — with no LP core the window is retention RAM at most; confirm against the C61 TRM before trusting it. LP_TEE/LP_APM bases exist on C61 (`reg_base.h:51-52`) but no device is modelled (as on C6, misc RAM) | `soc.h` (no RTC_IRAM defines); `reg_base.h:44-54` |
| CPU detail | `SOC_CPU_HAS_CSR_PC` absent on C61 (`soc_caps.h` — C6:152 has it): IDF's `esp_cpu_get_cycle_count` may not take the CSR_PC path on C61. The shared core aliases PCCR regardless; not re-audited. PMP granularity 128 (vs C6's 4, `soc_caps.h:143`) and 3 breakpoints/watchpoints (:137-138) are not modelled | `soc_caps.h:130-145` |
| Boards | `waveshare-c61-lcd147` / `xiao-esp32c61` are the C6 boards renamed; their pin wiring (BOOT/LED/RF-switch/LCD pins) is **not** sourced for any real C61 board. Treat as bare-module stand-ins until a C61 board is defined | — (no source; rename only) |
| Comment citations | Most in-code `soc/esp32c6/…:NNN` citations were renamed to `soc/esp32c61/…` with the C6 line numbers. Only citations added/edited for the Applied rows above were re-verified against the C61 headers; the rest are pointers to the corresponding C61 file, not verified line numbers | — |

## Verification (2026-12-15, CLIC worktree `wt-esp32-c61clic`)

- `cargo test --release -p esp32c61 --lib --tests` (JOBS=2, shared target):
  **190 passed, 0 failed, 3 ignored** (lib 99 + integration suites incl. the
  hermetic boot proof, the new `clic` (2) and `clint` (5) suites, and the
  CLIC-adapted `irq_read`/`irq_tick`/`pin_transport`). Lib delta vs the
  pre-CLIC 95: +4 `clic_tests` (claim/threshold/edge/config-info).
- `cargo clippy --release -p esp32c61 --all-targets -- -D warnings`: clean.
- Mask ROM: `external_c61_mask_rom_boots_to_serial` **passes** (see Boot
  proof) and CLI `--chip c61 --boot rom --max-seconds 1` prints the same
  banner with `0 exceptions, 0 interrupts` (pre-CLIC: `159999983
  exceptions`, fetch loop at pc=0). No wasm/FE/FEATURES changes in this lane.

## Verification: PSRAM backing (2026-12-16, worktree `wt-esp32-c61psram`)

- Hermetic: `esp32c61/tests/psram.rs` (6 tests, mirroring the C5 suite plus
  the C61 variable page size: sized window/CS1/trait sizing, reboot re-arm,
  unfitted faults + CS1-absent cleanliness, quad init sequence over every
  64 KiB page of 8 MiB) and one `bus.rs` GDMA-gather unit test (window
  buffer gathers when fitted, `OUT_DSCR_ERR` when unfitted). Pre-fix the
  suite failed to compile (23 errors: no `MMU_PSRAM`/`psram`/
  `set_psram_size`); post-fix all pass.
- `cargo test --release -p esp32c61` (JOBS=2): **200 passed, 0 failed,
  3 ignored**. `cargo clippy --release -p esp32c61 --all-targets -- -D
  warnings`: clean. `esp32c5 --test psram` sanity: 8 passed (no shared
  esp-periph code changed). WASM lib clippy clean.
- Native (rev100 ROM, `--chip c61 --boot rom`): the committed
  `c61-sec-merged.bin` (built SPIRAM-off) boots token-identical with and
  without `--psram-mb 8` (`C61_PSRAM size=0 init=0 linked=0 ptr=0x0
  pattern=0`, 0 exceptions — `linked` is that build's link property).
  A SPIRAM=y QUAD/40M rebuild of the same fixture in scratch (merged
  sha256 `c6b53cd2…91e4`, committed bins untouched) with `--psram-mb 8`:
  `esp_psram: Found 8MB PSRAM device`, `Adding pool of 8192K of PSRAM
  memory to heap allocator`, `C61_PSRAM size=8388608 init=1 linked=1
  ptr=0x420609bc pattern=1`, `C61_PSRAM_OK`, 0 exceptions. The same
  SPIRAM=y build without `--psram-mb` aborts at startup
  (`quad_psram: PSRAM chip is not connected, or wrong PSRAM line mode`)
  — the clean no-device failure, no phantom mapping.
- Known pre-existing base breakage (untouched by this lane): on
  `bf5bc3b1` the cli crate's `-D warnings` clippy fails with 10
  unreachable-pattern errors in the chip dispatch match and its test
  target references `Opts::rtc_epoch`/`load_action_script`, which the
  base lib does not define. `cargo build -p esp32sim` succeeds (warnings
  only).

## Boot proof

- Hermetic (no ROM/firmware): `esp32c61/tests/boot_proof.rs::
  boot_sequence_registers_and_uart0_output` — SocBus construction at the C61
  map (320 KB HP SRAM, 256 KB ROM window, 512-entry MMU), EFUSE readback at
  the moved base `0x600B4800`, C61 interrupt matrix (UART0 = source 40,
  status at +0x108, ECDSA = last map at +0x104), MMU entry 511, PCR readbacks
  (BUS_CLK_UPDATE self-clear at +0x120), ROM-stack boot entry, synthetic SRAM
  program printing `C61\n` on UART0.
- Mask ROM: `external_c61_mask_rom_boots_to_serial` (ignored, `external_*`)
  needs `esp32c61_rev100_rom.elf`. **Fetched and wired 2026-12-15; banner
  reached and asserted verbatim after the CLIC front-end port (below).**
  - Provenance: `esp-rom-elfs-20260528.tar.gz` from
    `https://github.com/espressif/esp-rom-elfs/releases/download/20260528/esp-rom-elfs-20260528.tar.gz`
    (4,902,355 bytes, sha256
    `caa463d3cbef2430a5a35847c1d9f2f152403b17a802050927ff60c8da54fe46` —
    matches both the release checksum asset
    `esp-rom-elfs-20260528-checksum.sha256` and the `TARBALL_SHA` pin in
    `tools/fetch-rom-elfs.sh`). Only `esp32c61_rev100_rom.elf` was extracted
    (452,980 bytes, sha256
    `c4ee94d3a8e335da4ef5f30a8a1ebb9691e639f1c773f484e9ba721aa1557c2e`;
    entry `0x40000000`; highest ROM data LOAD ends at `0x4003fd18`, inside
    the already-applied 256 KB window); tarball and checksum were deleted after
    extraction. Staged for the test via
    `ESP32SIM_ROM_DIR=<worktree>/.tmp-vitest/c61rom/roms`; an identical copy
    was also placed in the frontend checkout at
    `public/firmware/esp32c61_rev100_rom.elf` (left **uncommitted** there for
    the main lane to commit, same sha256), and the ELF is now pinned in
    `tools/fetch-rom-elfs.sh`'s `ROMS` list.
  - Pre-CLIC run (2026-12-15, release, `CARGO_BUILD_JOBS=2`, shared target,
    `ESP32SIM_ROM_DIR` as above,
    `cargo test --release -p esp32c61 --test boot_proof external_c61_mask_rom_boots_to_serial -- --ignored --exact --nocapture`):
    **FAILED** — loader accepts the ELF (only noise is the benign
    `[emu] rom section .eh_frame @ 0x2fbc: load: address 0x00002fbc not mapped`
    section-loop log; its vaddr-0 PT_LOAD is already skipped like the
    C5/S31 ROMs), then:
    `mask ROM banner never reached UART0 (stop=Halted pc=0x0):` with an
    empty console. CLI corroboration (`--chip c61 --boot rom --rom <elf>`,
    1 emulated second): `160000000 insns`, `159999983 exceptions`,
    `last bus fault: read 0x00000000`. A 40-insn `--trace` run pinpoints
    it: insn 17 is `lw t1,0(t0)` at `0x400016ba` in `_init`'s
    `normal_boot`, with `t0 = 0x20800000` — `DR_REG_CLIC_BASE`
    (`soc/esp32c61/register/soc/clic_reg.h:16`; `CLIC_INT_CONFIG_REG` at
    +0x0, `:19`), which the ROM read-modify-writes *before* `csrw mtvec`
    at `0x400016da`. The cloned PLIC front-end has no CLIC window, so the
    fault vectors to `mtvec = 0` and fetch-faults there forever. Not a rev
    mismatch (entry, `_init` prologue and the preceding LP_WDT/PCR reads
    all execute correctly), not the ROM window (256 KB already applied and
    the ELF fits it), and not the boot stack (the ROM sets `sp` itself at
    `0x400016e4`).
  - Post-CLIC run (same command, 2026-12-15): **PASSED**. Two rungs, in
    order: (1) the CLIC/CLINT front-end (Applied table) gets `_init` past
    the config read-modify-write and into `uart_hal_init_reset`, stalled
    polling `PCR_UART0_READY` bit 2 at `0x40038a00` (ROM disassembly);
    (2) the PCR READY readbacks (Applied table) clear that poll. Verbatim
    UART0 output within the emulated second (the ROM prints it twice in
    the test harness's 160M-cycle run; once via CLI):
    ```
    ESP-ROM:esp32c61-eco3-20250228
    Build:Feb 28 2025
    rst:0x1 (POWERON),boot:0x0 (USB_BOOT)
    wait usb download
    ```
    `boot:0x0` is the strap word reading 0 through the shared GPIO model
    (the C61 GPIO_STRAP residual, Deferred GPIO row) — the ROM takes the
    USB download path in this model, so `SPI_FAST_FLASH_BOOT` is **not**
    claimed; the test asserts the two verbatim lines above. CLI
    corroboration (`--chip c61 --boot rom --rom <elf> --max-seconds 1`):
    same banner, then `[emu] stop: Halted — 160000000 insns … 0
    exceptions, 0 interrupts`, `pc=0x4001bf80 ets_delay_us+0x10`
    (the download-wait delay loop).
  - Post-strap-seeding run (2026-12-15, strap/boot Applied row above; same
    commands as the post-CLIC run): **PASSED** with the boot-mode token
    flipped. Verbatim UART0 output (CRLF line endings) within the emulated
    second — and nothing after the third line: with no C61 bootloader image
    in flash (flash reads back 0xff) the ROM enters `ets_run_flash_bootloader`
    and loops in `SPI_init`:
    ```
    ESP-ROM:esp32c61-eco3-20250228
    Build:Feb 28 2025
    rst:0x1 (POWERON),boot:0xf (SPI_FAST_FLASH_BOOT)
    ```
    No `USB_BOOT`, no `wait usb download`. CLI corroboration (`--chip c61
    --boot rom --rom <elf> --max-seconds 1`, built from this worktree): same
    three lines, then `[emu] stop: Halted — 160000000 insns … 0 exceptions,
    0 interrupts`, `pc=0x40027db4 SPI_init+0x3e`. The external test now
    asserts the `boot:0xf (SPI_FAST_FLASH_BOOT)` line and the absence of the
    USB download path; with a valid C61 merged flash image the ROM proceeds
    into the 2nd-stage bootloader from there (FE-side probe, not claimed
    here).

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
