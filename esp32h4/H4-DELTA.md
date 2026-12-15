# ESP32-H4 audit + delta checklist (C5 clone -> H4)

Audit performed 2026-12-15 against the locally installed IDF v5.5.4 headers
(`~/esp-idf-v5.5.4/components/soc/esp32h4/…`), **before** cloning.
**Applied** = changed in this crate with a citation (filled in by the clone
commit). **Deferred-unverified** = still cloned-from-C5 behaviour; do not
treat as H4 silicon truth. No register value below was invented: anything not
sourced stayed cloned and is listed as deferred.

## Identity verdict (what ESP32-H4 is in IDF v5.5.4)

**ESP32-H4 is a preview-target scaffold, not a defined shipping chip in
IDF v5.5.4.** Evidence:

- IDF lists it under `PREVIEW_TARGETS = ['linux', 'esp32h21', 'esp32h4']`
  (`~/esp-idf-v5.5.4/tools/idf_py_actions/constants.py:55`), not in the
  supported `TARGETS` list above it.
- `soc_caps.h` is explicitly verify-code-inherited: "TODO: [ESP32H4] …
  inherit from verify code, need check" recurs at `clk_tree_defs.h:12`,
  `reg_base.h:79-80`, `soc.h:140,155`, `ext_mem_defs.h` header TODO
  (IDF-12305), and most capability lines are commented out with TODO ticket
  IDs (IDF-12251…12518).
- There is **no mask-ROM ELF** for H4 anywhere checked (see Boot proof):
  not in the local `~/.espressif/tools/esp-rom-elfs/20241011/` (12 elfs,
  none h4), not in the latest upstream release `20260528` tarball
  (4,902,355 bytes, sha256 `caa463d3…`, 17 elfs listed — `esp32h4_*`
  absent), and IDF itself ships only ROM headers + linker scripts under
  `components/esp_rom/esp32h4/` (`ld/esp32h4.rom.beta5.systimer.ld` — a
  *beta5* ROM script name). Without a ROM there is nothing to boot-proof
  against; the crate lands as an honestly-labelled scaffold (construct /
  loader hermetic tests only, boot row Deferred).

Classification rules used throughout (per the H2 precedent):

- **Defined** (uncommented `#define … 1`): silicon claim the headers stand
  behind (dual-core, CLIC, GDMA, GPIO count, …).
- **Commented** (`// #define … 1 // TODO IDF-…`): **Deferred** — planned,
  unverified; never claimed present. This covers every radio
  (`SOC_BT_SUPPORTED`/`SOC_IEEE802154_SUPPORTED`/`SOC_BLE_SUPPORTED`
  `soc_caps.h:40-41,557-565`), ADC-supported, TWAI, ETM, PARLIO, USB
  Serial/JTAG-supported, SPIRAM, LP core/ULP, secure-boot-supported, most
  per-peripheral caps sections.
- **Defined-0** (`#define … 0`): absent silicon — PLIC (`soc_caps.h:151`),
  APB backup DMA (`:138`), FPU EXT_ILL bug (`:156`).
- **Wholly absent lines** (no define, commented or not): `SOC_WIFI_SUPPORTED`
  does not exist in the H4 caps file at all (C6 `soc_caps.h:38`, C5 `:36`
  define it 1), and neither do `SOC_SDIO_SLAVE_SUPPORTED` (C6 `:62`, C5
  `:75`), `SOC_USB_OTG_SUPPORTED` (P4 `:44`), `SOC_MODEM_CLOCK_SUPPORTED`,
  `SOC_TOUCH_SUPPORTED`, `SOC_UART_LP_NUM`. Absence of a line is *not*
  evidence of presence: the Wi-Fi/BT/802.15.4 interrupt sources in
  `interrupts.h:19-34` and the PMU wakeup caps (`soc_caps.h:515-529`
  beacon/BT wakeup, MAC_BB PD) are template inheritance from the verify-code
  base, listed as hints for a future radio class — the radio is **Deferred
  wholesale** (no device mounted, host attach errors via trait defaults),
  exactly as H2 precedent removed the Wi-Fi MAC (H2-DELTA row 40).

What *is* defined describes a dual-core RV32IMACF C5-class chip: 2 HP cores
(`soc_caps.h:148,166`), standard CLIC (`:151-152`), 32 MHz XTAL only
(`:85`, `clk_tree_defs.h:114`) with a 96 MHz PLL CPU point
(`clk_tree_defs.h:77`), AHB GDMA v2 with 5 pairs/group (`:184-186`), C5-style
GPIO matrix (below), 512-entry MMU (`ext_mem_defs.h:45-46,64`), 40 GPIOs
(`soc_caps.h:198`), 2 HP UARTs (`:488-489`), 3 SPI (`:387`), 2×1 timer
groups (`:439-444`), systimer (`:424-431`), EFUSE (`:49`, base
`reg_base.h:64`), flash encryption + secure-boot-v2 bits (`:66,469-473`),
and a completely redrawn peripheral map (`reg_base.h:9-80`, below) that
includes blocks no RISC-V sibling has together: dual INTMTX
(`reg_base.h:50-51`), USB-OTG-FS cores+PHY (`:39-41`), TWAIFD (`:26`),
ASRC/ZERO_DET (`:37-38`), TOUCH_SENS/AON (`:76-77`), HUK/KEYMNG/LP_TEE
(`:56,62-63`), CPU_APM (`:54`), and no RSA/DS/modem/SDIO bases at all.

## Sibling choice: clone `esp32c5` (not C6, not H2, not P4)

Correction to the lane brief first: its premise "if sibling dual-core (C6)"
is factually wrong — **C6 and C5 are both single-core**
(`SOC_CPU_CORES_NUM (1U)`: C6 `soc_caps.h:148`, C5 `:160`); the only
dual-core RISC-V crate in this repo is `esp32p4` (`CORES: usize = 2`,
`esp32p4/src/soc.rs:110`). Scoring the four candidates on *defined* H4
traits:

| Trait (H4 source) | C5 | C6 | H2 | P4 |
|---|---|---|---|---|
| CPU interrupt controller CLIC, PLIC=0 (`soc_caps.h:151-152`) | **CLIC** (`:164`) | PLIC (`:151`) | PLIC (`:167`) | CLIC (`:181`) |
| GDMA AHB v2 (`soc_caps.h:184`) | **v2** (`:193`) | v1 (`:175`) | v1 (`:197`) | v2 (`:221`) |
| GPIO matrix: IN_SEL at +0x2d4, bit 8, OUT default 256 (`gpio_reg.h:3656,3687,8025`) | **identical layout** (`GpioLayout::C5`) | canonical +0x154/bit7/128 | canonical (C6) | own layout |
| IO_MUX GPIO0 pad at +0x0 (`io_mux_reg.h:192`) | **+0x0** (`mux_base` 0) | +0x4 | +0x4 | own |
| MMU 512 entries, VALID BIT(10), PSRAM BIT(9) (`ext_mem_defs.h:45-46,64`) | **identical** | 256/BIT(9) | 256/BIT(9) | 1024 own |
| Flash window 32 MB `0x42000000..0x44000000` (`soc.h:141-142`) | **32 MB** | 16 MB | 16 MB | own windows |
| Interrupt enum starts WIFI_MAC=0, WiFi-class sources (`interrupts.h:19+`) | yes (WiFi `:36` defined) | yes | **no** (starts PMU=0) | no radio at all |
| CLIC encoding machinery in crate (ID=line+16, CLINT_M IDs 3/7, `mintthresh`) | **present** (`esp32c5/src/soc.rs:66-87`, `periph.rs` ClintM) | PLIC machinery | PLIC machinery | present, per-core |
| Dual HP cores (`soc_caps.h:148`) | no (1) | no (1) | no (1) | **yes (2)** |
| CPU point 96 MHz / 32 MHz XTAL (`clk_tree_defs.h:77,114`) | 240 MHz / 40+48 | 160 MHz / 40 | 96 MHz / 32 | 400 MHz / own |

C5 wins on every machinery axis that exists in the headers (CLIC, GDMA v2,
GPIO layout/bits, IO_MUX base, MMU, flash window, CLIC-in-crate); H4's
headers are visibly derived from the C5 verify-code template (same
`ext_mem_defs.h` TODO shape, same `interrupt_clic_ll.h` 48-ID routing at
`components/hal/include/hal/interrupt_clic_ll.h:22,41-46`).
P4 is the only dual-core crate but cloning it means deleting MIPI/EMAC/ISP/
JPEG-class phantom devices and rewriting the bus around its unified-L2MEM
map — far more invented churn than C5's single `CORES` adaptation.
H2 fits only the clock point (96 MHz/32 MHz) and loses CLIC/GDMA/MMU/GPIO.

**Hart2 semantics (chosen-sibling path):** the C5 crate is single-core, so
per the lane rule hart2 bring-up is a **Deferred row — not faked SMP**.
Concretely the clone sets `CORES = 2` (the *defined* cap, `soc_caps.h:148`)
so a second `Cpu` exists in the machine held in reset (`core_held` for
`i > 0`) exactly as a real H4 sits before ROM releases hart1; `boot_core`
loads core 0 only, `irqs()` presents only the core-0 CLIC candidate
(`out[1]` stays `None`). No claim is made that hart1 can run: INTMTX1
(`reg_base.h:51`), the per-core CLIC candidate split, and ROM hart-release
are Deferred (no ROM exists to release it with).

## Caps table: H4 vs C5 (chosen) vs C6 / H2

Lines are IDF v5.5.4 `soc/<chip>/include/soc/soc_caps.h` unless noted.
`—` = wholly absent line. Commented H4 lines are Deferred, never "present".

| Cap | H4 | C5 | C6 / H2 |
|---|---|---|---|
| `SOC_CPU_CORES_NUM` | **2** `:148` | 1 `:160` | 1 / 1 (`:148` / `:164`) |
| PLIC / CLIC | **0 / 1** `:151-152` | — / 1 `:164` | 1/— / 1/— |
| `SOC_CPU_HAS_FPU` | 1 `:155` | (C5 core runs `new_rv32imac` + CLIC flags in crate) | — |
| `SOC_UART_SUPPORTED` / `SOC_UART_NUM` | 1 `:31` / 2 HP `:488-489` | 1 / 3 `:594` | 1/3 / 1/2 |
| `SOC_GDMA_SUPPORTED`, AHB v2, pairs | 1 `:32-33`, **v2**, **5** `:184-186` | 1, v2 `:193`, 3 `:195` | v1, 3 / v1, 3 |
| `SOC_GPTIMER_SUPPORTED` | 1 `:34` | 1 | 1 / 1 |
| `SOC_SYSTIMER_SUPPORTED` | 1 `:58`, 2 counters/3 alarms `:424-425`, fixed ÷2.5 on XTAL `:428` | 1 | 1 / 1 |
| `SOC_PCNT_SUPPORTED` | commented `:35` (IDF-12338) | 1 | 1 / 1 |
| `SOC_MCPWM_SUPPORTED` | commented `:36` (IDF-12380); caps commented `:329-341` (1 group×3×3) | 1 | 1 / 1 |
| `SOC_TWAI_SUPPORTED` | commented `:37` (IDF-12352); TWAIFD base `reg_base.h:26`, TWAI0+TIMER sources `interrupts.h:69-70` | 1 (2 ctrl) | 1 / 1 (1 ctrl) |
| `SOC_ETM_SUPPORTED` | commented `:38` (IDF-12355) | 1 | 1 / 1 |
| `SOC_PARLIO_SUPPORTED` | commented `:39` (IDF-12345/47) | 1 | 1 / 1 |
| `SOC_ADC_SUPPORTED` / channels | commented `:28` (IDF-12368/70) / **1 unit, 7 ch** `:104-105` | 1 / 6 `:116` | 1/7 / 1/5 |
| `SOC_BT_SUPPORTED`, `SOC_IEEE802154_SUPPORTED`, BLE caps | **commented** `:40-41,557-565` | 1 `:88`, 1 `:62`, 1 `:708` | 1/1/1 both |
| `SOC_WIFI_SUPPORTED` | **— absent** | 1 `:36` | 1 `:38` / — |
| `SOC_COEXISTENCE` support | commented `:59`; HW PTI defined `:504`, ext-coex `:507` | 1 | 1 / 1 |
| `SOC_USB_SERIAL_JTAG_SUPPORTED` | commented `:43` (IDF-12396); base `reg_base.h:27`, source `interrupts.h:71` | 1 | 1 / 1 |
| `SOC_USB_OTG_SUPPORTED` | — absent; OTG-FS bases `reg_base.h:39-41`, source USB_OTG11 `interrupts.h:88` | — (SerJtag only) | — / — |
| `SOC_TEMP_SENSOR_SUPPORTED` | commented `:44` (IDF-12404) | 1 | 1 / 1 |
| `SOC_SDIO_SLAVE_SUPPORTED` | — absent (no HINF/SLC bases) | 1 `:75` | 1 `:62` / — |
| `SOC_SPIRAM_SUPPORTED` | commented `:82` (IDF-12351); `SOC_AHB_GDMA_SUPPORT_PSRAM` 1 `:189`, MMU PSRAM bit `ext_mem_defs.h:45` | 1 `:87` | — / — |
| `SOC_LP_CORE_SUPPORTED` / `SOC_ULP_SUPPORTED` | commented `0` `:46-47` | 1 / 1 `:38-39` | 1/1 / — |
| `SOC_EFUSE_SUPPORTED` | 1 `:49` (IDF-12268); `DIS_USB_JTAG`/`DIS_PAD_JTAG`/`DIS_DIRECT_BOOT` 1 `:460-462` | 1 | 1 / 1 |
| `SOC_FLASH_ENC_SUPPORTED` / XTS-AES-128 | 1 `:66` / 1 `:476-478` | 1 | 1 / 1 |
| `SOC_SECURE_BOOT_SUPPORTED` / V2 RSA+ECC | commented `:67` / **1/1** `:469-470`, 3 digests `:471` | 1 | 1 / 1 |
| `SOC_AES_SUPPORTED` | commented `0` `:60`; AES caps defined `:89-95` (DMA, 128+256) | 1 | 1 / 1 |
| `SOC_SHA_SUPPORTED` | commented `:62` (IDF-12263) | 1 | 1 / 1 |
| `SOC_MPI/RSA`, `SOC_HMAC`, `SOC_DIG_SIGN` | commented `:61,63-64`; RSA caps commented `:358`; **no RSA/DS base, no RSA interrupt** | 1 | 1 / 1 |
| `SOC_ECC_SUPPORTED` / ECDSA | commented `:65` / base+source `reg_base.h:61`, `interrupts.h:107` | 1 / 1 | 1 / 1 |
| `SOC_GPIO_PIN_COUNT` | **40** `:198`, in/out max 39 `:216-217`, deepsleep-wake GPIO0-5 `:219` | 29 `:209` | 31 / 28 |
| `SOC_I2C_SUPPORTED` / num | commented `:57` (IDF-12357/59); "2 I2C" comment `:247`, bases `reg_base.h:19-20` | 1 / 2 | 1 / 2 |
| `SOC_I2S_SUPPORTED` / num | commented `:52` (IDF-12385); caps `:272-280` (1, v2) | 1 | 1 / 1 |
| `SOC_RMT_SUPPORTED` | commented `:53` (IDF-12402); caps `:313-326` (1 group, 4 ch) | 1 | 1 / 1 |
| `SOC_LEDC_SUPPORTED` / channels | commented `:56` (IDF-12343); caps `:285-290` (6 ch, 20-bit) | 1 | 1 / 1 |
| `SOC_SDM_SUPPORTED` | commented `:54` (IDF-12348); caps `:381-384` (4 ch) | 1 | 1 / 1 |
| `SOC_GPSPI_SUPPORTED` / SPI periph num | commented `:55` (IDF-12362/64/66) / **3** `:387`, CS 2/6/3 `:388` | 1 / 3 | 1 / 3(`:387` C6) |
| `SOC_SPI_MEM_SUPPORT_*` | defined `:410-421` (auto-resume/idle/sw-suspend/wrap) | 1 | 1 / 1 |
| `SOC_TIMER_GROUPS` × per-group | 2×1 `:439-440`, 54-bit `:441` | 2×1 `:508-509` | 2×1 / 2×1 |
| `SOC_ANA_CMPR_SUPPORTED` | commented `:29` ("big change!!" IDF-12395) | 1 | — / 1 |
| `SOC_DEDICATED_GPIO_SUPPORTED` | commented `:30` (IDF-12401) | 1 | 1 / — |
| `SOC_ASYNC_MEMCPY_SUPPORTED` | 1 `:42` | 1 | 1 / 1 |
| `SOC_PM_SUPPORT_*` (beacon/BT/ext1/touch/CPU/modem PD…) | **defined** `:515-529` (template-inherited, see verdict) | 1 | 1 / 1 |
| `SOC_MODEM_CLOCK_IS_INDEPENDENT` | 1 `:543` | 1 | 1 / 1 |
| `SOC_PHY_DIG_REGS_MEM_SIZE` | 21×4 `:511` (radio PHY exists as register-space hint) | — | — |
| `SOC_XTAL_SUPPORT_32M` only | 1 `:85` | (40/48M options) | 40M / 32M |

## Memory map (defined, `soc/soc.h`)

| Region | H4 | C5 | C6/H2 |
|---|---|---|---|
| HP SRAM | `0x40810000..0x40860000` (320 KB) `:151-154` | `0x40800000..0x40860000` (384 KB) | 512 KB / 320 KB from `0x40800000` |
| ROM mask window | `0x40000000..0x40050000` (320 KB) `:147-148` | 320 KB-class `:149+` (C5-DELTA) | 320 KB / 128 KB |
| Flash window | `0x42000000..0x44000000` (32 MB) `:141-142` (TODO IDF-12518 `:140`, check-address) | 32 MB | 16 MB / 16 MB |
| RTC SRAM | `0x50000000..0x50004000` (16 KB) `:155-160` (TODO inherit `:155`) | 16 KB | 16 KB / 4 KB |
| ROM stack start | `0x4085d350`, size 0x2000 `:197-198` | `0x4085e5a0` | `0x4087e610` / `0x4084f380` |
| MMU | 512 entries, VALID BIT(10), PSRAM BIT(9), page 64 KB (`ext_mem_defs.h:21,45-46,64`; page-size-configurable commented `soc_caps.h:293`) | identical | 256/BIT(9) both |
| APB / XTAL macros | `APB_CLK_FREQ` 40 MHz, `XTAL_CLK_FREQ` 40 MHz `soc.h:128,131` — **stale C6-template values contradicting** `SOC_XTAL_SUPPORT_32M` (`soc_caps.h:85`) + `clk_tree_defs.h` 32 MHz; treated as template residue, not silicon (see clock row) | — | — |

## Peripheral bases and interrupts

Peripheral map is redrawn wholesale (`register/soc/reg_base.h:9-80`):
TRACE0/1 `0x60000000/1000`, BUS_MONITOR `…2000`, INTPRI `…5000`, CACHE
`…8000`, GPSPI2/3 `0x60010000/11000`, UART0/1 `…12000/13000`, UHCI0
`…14000`, I2C0/1 `…15000/16000`, I2S0 `…17000`, PARL_IO `…18000`,
MCPWM0/1 `…19000/1A000`, LEDC `…1B000`, TWAIFD `…1C000`,
USB_SERIAL_JTAG `…1D000`, RMT `…1E000`, AHB_DMA `…1F000`, PAU
`0x60020000`, SOC_ETM `…21000`, APB_SARADC `…22000`, SYSTIMER `…23000`,
MEM_MONITOR `…25000`, PVT `…26000`, PCNT `…27000`, ASRC `…28000`,
ZERO_DET `…29000`, USB_OTG_FS_CORE0 `0x60040000`, CORE1 `0x6007F000`,
PHY `0x60080000`, TIMERG0/1 `0x60090000/91000`, IO_MUX `…92000`, GPIO
`…93000`, GPIO_EXT `…93E00`, PCR `…94000`, SPIMEM0/1 `…98000/99000`,
INTMTX0/1 `…9A000/9B000`, HP_SYSTEM `…9C000`, HP_APM `…9D000`,
CPU_APM `…9E000`, TEE `…9F000`, KEYMNG `0x600A5000`, AES `…A6000`,
SHA `…A7000`, ECC `…A8000`, HMAC `…A9000`, ECDSA `…AA000`, HUK
`0x600B1000`, LP_TEE `…B1400`, EFUSE `…B1800` (`:64`), OTP_DEBUG
`…B1C00`, TRNG `…B2000`, PMU `…B2400`, LP_AON `…B2800`, LP_ANA_PERI
`…B2C00`, LP_CLKRST `…B3000`, LPPERI `…B3400`, LP_IO_MUX `…B3800`,
LP_GPIO `…B3C00`, LP_TIMER `…B5000`, LP_WDT `…B5400`, TOUCH_SENS
`…B5800`, TOUCH_AON `…B5C00`, I2C_ANA_MST `0x600AF800` (`:79`, TODO
IDF-12315), CLINT_M `0x20000000` (`:80`, TODO IDF-12303). **No** WIFI_MAC,
MODEM/PWDET, IEEE802154, HINF/SLC, RSA, DS bases exist in this file.
Nearly every block moves vs the C5 map (C5 bases in `C5-DELTA.md` "verified
unchanged" paragraph): UART0 `0x60000000`→`0x60012000`, PCR
`0x60096000`→`0x60094000`, EFUSE `0x600B4800`→`0x600B1800`, GDMA
`0x60080000`→`0x6001F000`, AES/SHA/RSA/ECC `0x60088000..`→`0x600A6000..`
(RSA gone), LP block `0x600Bxxxx` shifted by −0xC00…. The clone must remap
every `device_set!` entry; block numbers follow `(addr−0x60000000)>>12`.

Interrupts (`soc/interrupts.h:18-110`, enum order): 90 sources,
`ETS_MAX_INTR_SOURCE = 90` at `:109`. Head: WIFI_MAC 0, WIFI_MAC_NMI 1,
WIFI_PWR 2, WIFI_BB 3, BT_MAC 4, BT_BB 5, BT_BB_NMI 6, LP_TIMER 7, COEX 8,
BLE_TIMER 9, BLE_SEC 10, I2C_MST 11, ZB_MAC 12, MODEM_APB_TIMEOUT 13,
BT_MAC_INT1 14, PMU 15, EFUSE 16, LP_RTC_TIMER 17, LP_RTC_BLE_TIMER 18,
LP_WDT 19, TOUCH 20, HUK 21, FROM_CPU_0..3 22..25, BUS_MONITOR 26,
CORE0/1_TRACE 27/28, CACHE 29, CPU_PERI_TIMEOUT 30, GPIO_PRO 31,
GPIO_2 32 (note: **two** GPIO sources, no GPIO_NMI), PAU 33,
HP_PERI_TIMEOUT 34, HP_APM_M0..M4 35..39, CPU_APM_M0..M3 40..43,
MSPI 44, I2S 45, UHCI0 46, UART0/1 47/48, LEDC 49, TWAI0 50,
TWAI0_TIMER 51, USB_SERIAL_JTAG 52, RMT 53, I2C_EXT0/1 54/55,
TG0_T0/WDT 56/57, TG1_T0/WDT 58/59, SYSTIMER_T0..T2 60..62, APB_ADC 63,
PWM0/1 64/65, PCNT 66, PARL_IO_TX/RX 67/68, USB_OTG11 69,
ASRC_CHNL0/1 70/71, ZERO_DET 72, DMA_IN_CH0..4 73..77, DMA_OUT_CH0..4
78..82 (**5 pairs**, matching GDMA caps), GPSPI2/3 83/84, AES 85,
SHA 86, ECC 87, ECDSA 88, KM 89. vs C5: FROM_CPU moves 23→22 (TOUCH/HUK
inserted at 20/21 where C5 has LP_PERI_TIMEOUT/assist-debug-class entries),
GPIO splits PRO/2 (31/32) vs C5 GPIO/GPIO_EXT, PWM0+PWM1 and I2C_EXT1 and
USB_OTG11/ASRC/ZERO_DET/GPSPI3/DMA_CH3-4 are new positions, SLC0 (C5 69)
does not exist. INTMTX status registers at `+0x168` per core
(`register/soc/interrupt_matrix_reg.h:1726`, `DR_REG_INTERRUPT_BASE(i)`);
CLOCK_GATE `+0x188` (`:1840`). CLIC at `0x20800000`, ctrl `0x20801000`
(`soc/clic_reg.h:19-20`), 48 IDs, `RV_INT_MASK` 63
(`components/hal/include/hal/interrupt_clic_ll.h:22,25`) — identical
encoding to C5 (ID = line+16 per `:41-46`).

## Clock / EFUSE diffs (defined points)

- CPU: `SOC_CPU_CLK_SRC_PLL` = 32 MHz XTAL ×3 = **96 MHz**
  (`clk_tree_defs.h:77`), sources XTAL/PLL/RC_FAST(17.5 MHz `:49,78`).
  Module clocks PLL_F48M/64M(FLASH_PLL)/96M (`:132-134`). `SOC_CPU_CLK_SRC`
  default is not stated in the header (no `SOC_CPU_CLK_SRC_DEFAULT`); 96 MHz
  is the PLL point and the only sensible ROM-class default, sourced as the
  PLL frequency itself.
- PCR (`register/soc/pcr_reg.h`): SYSCLK_CONF `+0x114` (`:1994`),
  CLK_XTAL_FREQ default **32** bits[30:24] (`:2021`), FREQ_QUERY_0 `+0x128`
  (`:2129`), BUS_CLK_UPDATE `+0x148` bit0 R/W/WTC (`:2385-2386` — same
  offset/class as H2, self-clears), APB_FREQ_CONF `+0x124` (`:2103`),
  DATE `+0xffc` (`:3052`). `soc.h:128,131` APB/XTAL 40 MHz macros conflict
  with the 32 MHz-only XTAL cap and are treated as stale template (row in
  Deferred).
- EFUSE: base `0x600B1800` (`reg_base.h:64`); caps defined
  `DIS_PAD_JTAG=1, DIS_USB_JTAG=1, DIS_DIRECT_BOOT=1, DIS_DOWNLOAD_ICACHE=0,
  SOFT_DIS_JTAG=0, BLOCK9_KEY_PURPOSE_QUIRK=1, ECDSA_KEY=1`
  (`soc_caps.h:459-466`). Field layout not audited — seeding stays cloned
  (Deferred, H2 precedent row 91).
- Cache: FREEZE_CTRL `+0x30`, LOCK_CTRL `+0x8c`, SYNC_CTRL `+0x9c`,
  PRELOAD_CTRL `+0xac`, DATE `+0x3fc` (`register/soc/cache_reg.h:198,600,680,781,2577`)
  — all shifted vs C5 (`+0x28/+0x84/+0x94/+0xbc`).

## Applied

| Area | C5 clone | H4 applied | Source (IDF v5.5.4) |
|---|---|---|---|
| HP SRAM size | 384 KB from `0x4080_0000` | 320 KB, `0x4081_0000..0x4086_0000` (`SRAM_LOW`/`SRAM_HIGH`) | `soc/esp32h4/include/soc/soc.h:151-154` |
| ROM window | `0x4000_0000..0x4005_0000` | kept (320 KB, same) | `soc.h:147-148` |
| LP (RTC) SRAM | 16 KB `0x50004000` | kept (16 KB, same; header carries a TODO-inherit note) | `soc.h:155-158` |
| ROM boot stack | `0x4085_E5A0` | `0x4085_D350` (`soc.rs` `boot_core`) | `soc.h:197` |
| Flash window / MMU | 32 MB, 512 entries, VALID BIT(10), PSRAM BIT(9) | kept identical (same values on H4) | `soc.h:141-142`; `ext_mem_defs.h:45-46,64` |
| Bootloader offset | `0x2000` | kept, now sourced for H4 too | `components/bootloader/Kconfig.projbuild:11` (`IDF_TARGET_ESP32H4`) |
| Interrupt sources | C5 table (COUNT=84, SLC0=69, RSA=80…) | H4 table (COUNT=90): PMU=15, HUK=21, FROM_CPU0=22, GPIO=31/GPIO_2=32, MSPI=44, UART0/1=47/48, TWAI0=50, USB=52, RMT=53, I2C_EXT0=54, TG0_T0/WDT=56/57, TG1_T0/WDT=58/59, SYSTIMER=60..62, APB_ADC=63, PWM0=64, PCNT=66, PARLIO_TX=67, DMA_IN_CH0=73, DMA_OUT_CH0=78 (5 pairs), GPSPI2=83, AES=85, SHA=86, ECC=87, ECDSA=88, KM=89. No SLC0/RSA/TWAI1 sources exist | `soc/esp32h4/include/soc/interrupts.h:18-110` |
| Interrupt-matrix status | `+0x150..=0x158` | `+0x168..=0x170` (90×4, automatic) | `register/soc/interrupt_matrix_reg.h:1726` |
| CPU cores / hart1 | `CORES = 1` | **`CORES = 2`** (defined cap). Machine instantiates hart1 held in reset; `boot_core` loads core 0 only, `irqs()` presents only the core-0 CLIC candidate (`out[1]` stays `None`). No SMP claim — hart1 bring-up is Deferred below | `soc_caps.h:148,166`; `interrupts.h:41-44` (FROM_CPU_0..3) |
| Core profile | RV32IMAC + CLIC flags | RV32IMAFC profile (`new_esp32p4` base) + `clic_std`, `has_ext_ill = false`, `user_counters` kept | `soc_caps.h:155` (FPU=1), `:156` (EXT_ILL_BUG defined-0) |
| CPU clock | 240 MHz (`PLL_F240M`) | **96 MHz** (`SOC_CPU_CLK_SRC_PLL`, XTAL×3); clock domains: Systimer ÷6 (16 MHz — see Deferred for the ÷2.5 sourcing conflict), APB ÷3 (32 MHz), RTC slow ÷706 (~136 kHz), Cpu ÷1 | `clk_tree_defs.h:77,114,49-50`; `soc_caps.h:85` |
| PCR readbacks | C5 offsets (SYSCLK_CONF +0x110 XTAL 48, FREQ_QUERY +0x124 SPLL 480/FOSC 20, BUS_CLK_UPDATE +0x144, AHB seed 5 at +0x11c, PLL_DIV seed 0x1ff at +0x128, DATE C6-template) | H4 offsets/values: SYSCLK_CONF +0x114 (XTAL_FREQ 32, HS_DIV_NUM 2, guest SOC_CLK_SEL preserved), CPU_WAITI_CONF +0x118 (both cores' FORCE_ON bits 3,4 read 1), FREQ_QUERY_0 +0x128 (PLL 96, FOSC 8 header defaults), BUS_CLK_UPDATE +0x148 self-clears, PLL_DIV_CLK_EN +0x12c seeded 0x3f, DATE 37823024 at +0xffc; AHB seed dropped (AHB_DIV_NUM header default 0) | `register/soc/pcr_reg.h:1994,2003,2021,2040,2088-2089,2129,2130,2137,2149-2189,2385-2386,3052-3053` |
| Peripheral bases | C5 map (UART0 `0x6000_0000`, PCR `0x6009_6000`, GDMA `0x6008_0000`, AES… `0x6008_8000..`, EFUSE `0x600B_4800`, LP block `0x600B_0xxx`, INTMTX `0x6001_0000`, CACHE `0x600C_8000`) | Full remap to the H4 `reg_base.h` map (device-set block = (base−0x6000_0000)>>12): UART0/1 `0x6001_2000/3000`, GPSPI2 `0x6001_0000`, I2C0 `0x6001_5000`, I2S0 `0x6001_7000`, PARL_IO `…8000`, MCPWM0 `…9000`, LEDC `…B000`, TWAIFD `…C000`, USB-Serial/JTAG `…D000`, RMT `…E000`, AHB_DMA `…F000`, SOC_ETM `0x6002_1000`, APB_SARADC `…2000`, SYSTIMER `…3000`, PCNT `…7000`, TIMERG0/1 `0x6009_0000/1000`, IO_MUX `…2000`, GPIO `…3000`, GPIO_EXT `…3E00`, PCR `…4000`, SPIMEM0/1 `…8000/9000`, INTMTX0 `…A000`, KEYMNG `0x600A_5000`, AES/SHA/ECC/HMAC/ECDSA `…A6000..AA000`, HUK `0x600B_1000`, EFUSE `…1800`, TRNG `…2000`, PMU `…2400`, LP_AON `…2800`, LP_CLKRST `…3000`, LPPERI `…3400`, LP_TIMER `…5000`, LP_WDT `…5400`, I2C_ANA_MST `0x600A_F800`, INTPRI `0x6000_5000`, CACHE `0x6000_8000`. Functional address literals in `bus.rs`/`periph.rs` hooks (UART/USB/GPIO/ETM/I2S/PMU/PARLIO/GDMA/SHA triggers, MMU intercept at SPIMEM0, IO_MUX pad hook) moved with them | `register/soc/reg_base.h:9-80` (whole file) |
| EFUSE base | `0x600B_4800` | `0x600B_1800` (same in-block +0x800 shape) | `reg_base.h:64`; caps `:459-466` |
| GPIO count + layout | 29 pins, `GpioLayout::C5` | **40 pins**, additive `GpioLayout::H4` (identical low-block offsets to C5 — verified register-by-register; OUT table range derived from pin count, FUNC39_OUT at +0xb70) and additive `ChipPins::H4` (valid `(1<<40)-1`, IN_SEL bit 8, OUT mask 0x3ff, mux_base 0) | `soc_caps.h:198,216`; `gpio_reg.h:17,137,235,266,380,496,3656,3687,6971,8025,10013`; `io_mux_reg.h:192` |
| GPIO strap | STRAP at GPIO+0x0, addr `0x6009_1000` | Same offset class; addr `0x6009_3000` (decode/pads cloned — Deferred) | `gpio_reg.h:17` |
| Pin signals (verified subset) | C5 numbers | I2CEXT0 SCL/SDA = 49/50, RMT_SIG_OUT0 = 67, UART matrix signals 8/11 + native TX24/RX23 tuple (`UartPins::H4` additive) | `gpio_sig_map.h:18-25,85-88,122`; `uart_pins.h:15-21` |
| SARADC channels | 6 (`pin <= 5`) | 7 (`pin <= 6` host seam); device/channel table cloned (Deferred) | `soc_caps.h:104-105` |
| GDMA | AHB v2, 3 pairs, base `0x6008_0000` | v2 kept, **5 pairs** wired (OUT 78..82, IN 73..77), base `0x6001_F000`, SRAM base arg `0x4081_0000` | `soc_caps.h:184-186`; `interrupts.h:92-101`; `reg_base.h:29` |
| Timer groups | 2×1, WDT bit 2 | kept (same caps/registers on H4) | `soc_caps.h:439-440`; `timer_group_reg.h:492-495` |
| Cache DATE seed | C5 DATE `0x0231_2050` at +0x3fc | H4 DATE 37765696 at +0x3fc (other offsets/seeds cloned — Deferred) | `cache_reg.h:2577-2584` |
| LP system mounts | PMU `0x600B_0000`, LP_CLKRST/LP_AON/LP_TIMER/LP_WDT in blocks 0xb0/0xb1 | Remapped onto LpSys device offsets (CLKRST 0x000/AON 0x400/WDT 0x800/TIMER 0xc00): PMU `0x600B_2400` (delta −0x400), LP_AON `…2800`, LP_CLKRST `…3000`, LPPERI `…3400`, LP_TIMER `…5000`, LP_WDT `…5400`; sleep-entry hook at PMU+0x124 = `0x600B_2524`; LP_TIMER UPDATE bit 27 verified same | `reg_base.h:67-75`; `lp_timer_reg.h:84-87` |
| LP core pump | Pumped hart in LP SRAM | **Disabled** (`pump_lp` no-op, `lp_cpu` never instantiated; wake-check/new_lp_cpu removed) — LP register blocks stay modelled | `soc_caps.h:46-47` (commented 0 — Deferred, H2 precedent) |
| RMT clock | `Rmt::new(CPU_HZ)` (80 MHz APB assumption) | `new_with_clock(CPU_HZ, 32 MHz)` (APB = CPU÷3 domain) | device-set clock domains; `soc.h:128` APB macro is stale-template (Deferred) |
| LEDC/MCPWM XTAL rate | sel0 = 48 MHz | sel0 = **32 MHz** (XTAL rate); other sel rates cloned (Deferred) | `clk_tree_defs.h:65,114` |
| Radios absent | Wi-Fi MAC + MODEM_BB + IEEE802154 devices mounted | **Unmounted** (fields/modules kept inert; no device-set entries — accesses fall to misc RAM). BLE/Wi-Fi/PSRAM trait overrides **removed**: host attach takes esp-soc defaults ("this chip has no WiFi" / "BLE is unsupported" / "this chip has no PSRAM"); `temp_set` override removed likewise. `flash_patch` override kept (returns the always-`None` BLE original-flash slot) | `soc_caps.h:40-41,44,82,557` commented; no `SOC_WIFI_SUPPORTED` line; no radio/modem bases in `reg_base.h` |
| SDIO slave absent | SDIO device (HINF/SLC/SLCHOST) | **Unmounted + bus hook removed** (`sdio_slc_write` deleted with its only caller; device code retained, its bus-level tests dropped) | no `SOC_SDIO_SLAVE_SUPPORTED`; no HINF/SLC bases |
| RSA absent | RSA device at `0x6008_A000` | **Unmounted** (field kept inert) | no RSA base in `reg_base.h`; no RSA interrupt (`interrupts.h` AES/SHA/ECC/ECDSA/KM only); RSA caps commented `soc_caps.h:358` |
| LP_UART / LP_I2C absent | LP UART (console slot 3), LP_I2C devices | **Unmounted** (console slot 3 always empty, H2 precedent) | no LP_UART/LP_I2C bases in `reg_base.h`; `soc_caps.h:491` LP FIFO len only |
| Bitscrambler / ASSIST_DEBUG absent | Devices mounted | **Unmounted** (fields kept inert) | no bases in `reg_base.h` |
| PSRAM unfitted | C5 PSRAM machinery (fitted via trait) | `has_psram = false` kept; sizing override removed (above) | `soc_caps.h:82` commented |
| Crate identity | `esp32c5`, ROM `esp32c5_rev0_rom.elf` | `esp32h4`, `H4`, ROM_ELF `esp32h4_rev0_rom.elf` (name only — no such file exists upstream; the external test names it as its missing input) | — (sourcing gap, Boot proof) |
| Board names (strings only) | `waveshare-c5-lcd147`, `xiao-esp32c5` | `waveshare-h4-lcd147`, `xiao-esp32h4` (pinouts cloned — Deferred) | renaming; no H4 board sourced |
| Wasm routing | C5 factory arms | `MachineKind::H4` + `new_impl` arm (bare `esp32h4`/`h4` + board names, board wrapped + attached exactly like the H2 arm, **no PSRAM sizing**) + `attach_devices` arm + bridge allowlist; route test `h4_bridge_factory_and_pwm_snapshot` | mechanical mirror of the H2 arm in `wasm/src/lib.rs`/`machine.rs`/`host_bridge.rs` |
| CLI routing | `--chip c5` | `--chip h4|esp32h4` with cloned `setup_h4` refusing `--wifi*`/`--psram-mb` up front (H2 pattern), H4 EFUSE base for `--efuse-regs` | `cli/src/lib.rs` |

Bases/machinery verified unchanged (kept cloned, cited): CLIC at
`0x2080_0000` ctrl `0x2080_1000`, 48 IDs (`clic_reg.h:19-20`;
`interrupt_clic_ll.h:22,25`) with the C5 crate's ID=line+16 encoding and
CLINT_M at `0x2000_0000` (`reg_base.h:80`, TODO-inherited); MMU (above);
GPIO matrix electricals for the C5 layout (IN_SEL bit 8, OUT_SEL default
256 — `gpio_reg.h:3687,8025`, `gpio_sig_map.h:326`); GDMA AHB v2 register
layout (`AhbLayout::C5`); timer-group shape (above); bootloader_offset
(above). Shared-crate API names keep their C5 spelling where no H4 variant
exists (`GpioLayout::C5` is **not** used — `GpioLayout::H4` was added;
`AhbLayout::C5`, `LedcLayout::C5`, `EtmLayout::C5`, `PcntLayout::C6`,
`UartLayout::C6`, `EFUSE_SEC_LAYOUT_C5` keep C5/C6 spelling).

## Deferred-unverified (cloned-from-C5, needs H4 work or silicon)

| Area | Status / why deferred | Source for the real H4 value |
|---|---|---|
| Hart1 bring-up | `CORES = 2` with hart1 held in reset: no INTMTX1 device, no per-core CLIC candidate for core 1, no ROM hart-release to model. Firmware that releases hart1 will not run it. Not faked SMP | `reg_base.h:51` (INTMTX1); `interrupt_clic_ll.h:41-46` (CORE0/CORE1 bases) |
| Radios (Wi-Fi/BT/BLE/802.15.4/MODEM_BB) | Caps commented (`soc_caps.h:40-41,557-565`), no `SOC_WIFI_SUPPORTED` line, no radio bases in `reg_base.h`. Cloned `wifi.rs`/`radio.rs`/`ble.rs` code is inert (never mounted/enabled). Interrupt sources 0..14 and PMU beacon/BT caps (`:515-529`) are template hints only — presence never claimed | `soc_caps.h:40-41,557-565`; `interrupts.h:19-34` |
| SDIO slave | No cap, no bases. Device code retained unmounted; bus tests dropped | — |
| PSRAM | `SOC_SPIRAM_SUPPORTED` commented (`soc_caps.h:82`, IDF-12351) although the MMU PSRAM bit and `SOC_AHB_GDMA_SUPPORT_PSRAM` are defined (`ext_mem_defs.h:45`, `soc_caps.h:189`). Unfitted; CS1 commands answer via the shared unfitted guard | `soc_caps.h:82,189` |
| LP core / ULP | Commented `0` (`soc_caps.h:46-47`): pump disabled (Applied). LP register blocks modelled cloned | `reg_base.h:62-77` |
| USB-OTG-FS | Bases (CORE0 `0x60040000`, CORE1 `0x6007F000`, PHY `0x60080000`) + USB_OTG11 source (69) + register files exist, but no `SOC_USB_OTG_SUPPORTED` cap line and no device in the C5 clone — storage only (misc RAM) | `reg_base.h:39-41`; `interrupts.h:88` |
| RSA / DS / HMAC engines | RSA: no base/source (unmounted). HMAC: base `0x600A9000` exists (`reg_base.h:60`) but no device in the clone — storage only. DS: no base | `reg_base.h:57-61`; `soc_caps.h:63-64,358` |
| Second instances | INTMTX1 (above), GPSPI3 (`0x6001_1000`, source 84), MCPWM1 (`0x6001_A000`, source 65), I2C1 (`0x6001_6000`, source 55), TWAI1 (no second TWAIFD base): fields/storage only, unmounted | `reg_base.h:15,20,24`; `interrupts.h:74,84` |
| TWAIFD FD detail | Single cloned TWAI device at the TWAIFD base (source TWAI0=50); FD-mode registers/timing not modelled. `SOC_TWAI_SUPPORTED` commented | `reg_base.h:26`; `soc_caps.h:37,452-456` |
| PARLIO RX + width | TX source 67 wired; RX source 68 unwired (cloned model asserting only TX). Cap commented | `interrupts.h:86-87`; `soc_caps.h:39,347-351` |
| Blocks with bases but no device | TOUCH_SENS/AON (`reg_base.h:76-77`, source 20), ASRC (`:37`, 70/71), ZERO_DET (`:38`, 72), BUS_MONITOR (`:11`, 26), CPU_APM (`:54`, 40..43), OTP_DEBUG (`:65`), PAU (`:30`, 33): misc-RAM storage | bases as cited |
| PCR remaining gaps | (1) READY-bit masks at cloned C5 conf offsets (only the Applied readbacks were re-based); (2) LEDC/MCPWM PCR conf offsets (hooks at cloned +0x48/+0x4c/+0xa4/+0xa8/+0xb4 on the H4 PCR base) and clock-sel rates beyond sel0=XTAL (cloned 80/160 MHz encodings vs clk_tree PLL_F96M/F64M/F48M); (3) I2C0 SCLK conf read at cloned +0x24 (coincidentally the H4 offset — `pcr_reg.h:316` — but field packing unverified); (4) APB decrease-divider dynamic idle-drop not modelled | `pcr_reg.h` (H4); `clk_tree_defs.h:132-134` |
| Systimer rate | Model ticks systimer at 16 MHz (÷6). Header: fixed divider 2.5 on XTAL = 12.8 MHz — needs a rational divider in the shared ClockDomain | `soc_caps.h:428`; `clk_tree_defs.h:150-152` |
| APB rate | Model APB = CPU÷3 = 32 MHz. `soc.h:128` APB macro says 40 MHz but contradicts the 32 MHz-only XTAL cap — treated as stale template; PCR APB_FREQ_CONF reset fields not applied beyond storage | `soc.h:128,131` vs `soc_caps.h:85` |
| FOSC readback | FREQ_QUERY_0 FOSC_FREQ reads header default 8; RC_FAST is 17.5 MHz nominal (`clk_tree_defs.h:49`) — field unit/template unresolved | `pcr_reg.h:2130`; `clk_tree_defs.h:49` |
| Cache offsets | FREEZE/LOCK/SYNC/PRELOAD sit at +0x30/+0x8c/+0x9c/+0xac on the H4 (vs cloned +0x28/+0x84/+0x94/+0xbc/+0xd4); SYNC writeback bits, seeds (HRO/DEBUG_BUS/SYNC_MAP) cloned. Only DATE applied | `cache_reg.h:198,600,680,781,2577` |
| EFUSE field layout | Base verified; word/bit seeding (`efuse_h4`, cloned from `efuse_c5`, incl. MAC words and the EFUSE_SEC_LAYOUT_C5 security layout) unverified for the H4 | `reg_base.h:64`; `soc_caps.h:459-466` |
| GPIO signal routing remaining | Verified subset applied (I2CEXT0, RMT out0, UART native/matrix). All other peripheral signal numbers at route sites (SPI2, PARLIO data, LEDC/MCPWM channels, PCNT inputs…) are the C5 clone's, unverified against the H4 sigmap. Strap pads/decode cloned from C5 (only the +0x0 register offset is sourced) | `gpio_sig_map.h` (H4, full audit owed); `gpio_reg.h:17` |
| ADC channel table | 7 channels defined; no `adc_channel.h` exists for the H4 in IDF v5.5.4, so channel→GPIO mapping is the cloned C6 table. `SOC_ADC_SUPPORTED` itself commented | `soc_caps.h:28,104-105` |
| ANA_CMPR | Cap commented ("big change!!", IDF-12395). Cloned carve-out at GPIO_EXT+0xe58/+0xfd0 with C5 offsets, unverified on the H4 GPIO_EXT map; asserts GPIO_2 source 32 | `soc_caps.h:29`; `reg_base.h:46` |
| ETM / USB-Serial/JTAG detail | Bases+sources exist and cloned devices are mounted, but caps are commented (IDF-12355/12396): register-level differences not audited | `soc_caps.h:38,43`; `reg_base.h:27,31` |
| Core profile extras | `user_counters` on (cloned; H4 caps define no `SOC_CPU_HAS_CSR_PC` line — grep empty) and the P4 profile's hardware-loop extension are cloned, not sourced for the H4 | `soc_caps.h` (absence) |
| Boards | `waveshare-h4-lcd147` / `xiao-esp32h4` are the C5 boards renamed; pin wiring (BOOT/LED/RF-switch/LCD) unsourced for any real H4 board | — (rename only) |
| Comment citations | Most in-code `soc/esp32c5/…:NNN` citations were renamed to `soc/esp32h4/…` with C5 line numbers. Only citations added/edited for Applied rows were re-verified; the rest point at the corresponding H4 file, not verified lines | — |

## Boot proof

- **No genuine H4 ROM ELF exists to boot (sourcing gap, checked
  2026-12-15):** local `~/.espressif/tools/esp-rom-elfs/20241011/` holds 12
  elfs (c2/c3/c5/c6/h2/p4/s2/s3/classic), zero `*h4*`; upstream
  `espressif/esp-rom-elfs` release `20260528` tarball (4,902,355 bytes,
  sha256 `caa463d3cbef2430a5a35847c1d9f2f152403b17a802050927ff60c8da54fe46`,
  downloaded to scratch for a listing only, then deleted) holds 17 elfs —
  `esp32h4_*` absent. IDF v5.5.4 ships `components/esp_rom/esp32h4/`
  headers + `ld/esp32h4.rom.beta5.systimer.ld` but no ELF. **No banner is
  quoted anywhere in this crate — none is known.**
- Hermetic (no ROM/firmware): `esp32h4/tests/boot_proof.rs::
  boot_sequence_registers_and_uart0_output` — SocBus construction at the H4
  map (320 KB HP SRAM from `0x4081_0000`, 320 KB ROM window, 16 KB LP SRAM,
  2 cores), EFUSE readback at `0x600B_1800`, cloned strap word/decode,
  90-source INTMTX (UART0=47, KM=89 last map at +0x164, status at +0x168),
  512-entry MMU entry 511, PCR readbacks (XTAL 32/HS_DIV 2 at +0x114,
  WAIT bits at +0x118, PLL 96/FOSC 8 at +0x128, PLL_DIV 0x3f at +0x12c,
  BUS_CLK_UPDATE self-clear at +0x148), ROM-stack boot entry
  (`SOC_ROM_STACK_START` 0x4085d350, hart1 not booted), synthetic SRAM
  program printing `H4\n` on UART0 (at `0x6001_2000`).
  `rom_loader_skips_vaddr_zero_pt_load` covers the shared loader's
  vaddr-0 skip on a synthetic ELF; `tests/boot.rs` covers the SRAM window.
- Mask ROM: `external_h4_mask_rom_boots_to_serial` (ignored, `external_*`)
  needs a future `esp32h4_rev0_rom.elf` (`esp_soc::rom::require` names the
  missing input). **Deferred** until such an ELF ships; its banner assert
  must then be filled with the verbatim line from that ELF.
- Package suites after the clone (debug profile): `cargo test -p esp32h4`
  — **194 passed, 0 failed** (103 `--lib` unit tests + integration suites;
  2 ignored `external_*`). Per-test adjustments vs the C5 clone:
  address literals remapped block-wise to the H4 map (the one data-literal
  collision — T0CONFIG reset `0x6000_2000` — restored by hand); CPU-rate
  expectations rescaled 240→96 MHz (I2S frame count, systimer tick ÷6,
  radio-device µs deadlines kept in the `--lib` radio tests via the
  device's own CPU_HZ); PCR offset expectations rewritten to H4
  (`pcr_clock.rs`, incl. dropping the C5-only `EFUSE_XTAL_48M_SEL` test);
  cache DATE expectation → H4 header value; LEDC/MCPWM sel0 XTAL
  48→32 MHz; MCPWM interrupt source 65→64; RMT ticks via the 32 MHz APB
  clock; I2C/RMT/UART signal numbers → H4 sigmap values; shared
  `tests/gpio_feedback.rs` gained H4 branches (mux_base-0 pads, IO_MUX
  base by GPIO base); `sdio` bus-level unit tests dropped with the SDIO
  unmount. Dropped integration files (subject absent/deferred on the H4):
  `psram.rs`, `lp_core.rs`, `wifi.rs`, `wifi_band.rs`, `radio_thread.rs`,
  `radio_public_idle.rs`, `net.rs`, `analog_cmpr.rs`,
  `analog_cmpr_filter.rs`, plus the two bitscrambler tests inside
  `new_periphs.rs` and the `bus::radio154_tests` module inside `bus.rs`.
- Wasm route proof: `h4_bridge_factory_and_pwm_snapshot` (factory routing
  to `MachineKind::H4`, `attach_devices`, guest LEDC snapshot at
  1000 Hz/50%); `cargo test -p esp32sim-wasm --lib` — **65 passed**.
- Sibling regression spots (shared additive changes): `esp32c5 --lib`
  120 passed, `esp32h2 --lib` 91 passed, `gpio_feedback` suite green on
  C5/H2/C6/C3 (8 each); `cargo clippy -p esp32h4 --all-targets` and
  `-p esp32sim -p esp32sim-wasm -p esp-soc -p esp-periph` clean under
  `-D warnings` (one pre-existing manifest warning about the unused
  `esp32sim-wasm-jit` dependency on the wasm package, not from this crate).

## Boot proof (audit-time evidence, superseded by the section above)

The audit (commit 1) established: no H4 ROM ELF locally
(`~/.espressif/tools/esp-rom-elfs/20241011/`, 12 elfs, zero `*h4*`) or
upstream (`20260528` tarball listing, 17 elfs, zero `*h4*`); IDF ships
ROM headers + a beta5 systimer ld script but no ELF. Boot-mode strap,
cycle-counter and LP-timer-latch behaviour are therefore unauditable
against a ROM and remain Deferred rows above.
