# ESP32-C6 Thread + Zigbee: real IDF guest firmware boots in esp32sim

Question: the FE browser cells for Thread/Zigbee are blocked because the
Arduino-ESP32 core ships no Thread/Zigbee guest stacks. Can the real
ESP-IDF example firmware build for esp32c6 from the local tree
(`~/esp-idf-v5.5.4`, IDF v5.5.4) and boot on the native `esp32sim-c6` CLI,
driven over UART0?

## Verdicts

| Item | Verdict |
| --- | --- |
| Thread `ot_cli` build (esp32c6) | PASS |
| Thread boot to ESP console prompt, `ot state` / `ot dataset active` / `ot version` answer | PASS |
| Thread single-node partition formation (`ot state` -> `leader`) | PASS (with CCA caveat below) |
| Zigbee `HA_on_off_switch` build (esp32c6) | PASS |
| Zigbee boot, ZBOSS init + network formed + steering, no boot loop | PASS |
| Engine changes | none (clean tree at md `56536022` plus the test + this doc) |

## Inventory (local IDF tree, no downloads beyond the component registry)

`examples/thread/` does not exist in IDF v5.5.4; the Thread examples are
`examples/openthread/` (`ot_cli`, `ot_br`, `ot_rcp`, `ot_sleepy_device`,
`ot_trel`). Smallest with an interactive proof surface is `ot_cli`
(supported targets ESP32-C5/C6/H2 in its README; `ot_br` needs a WiFi border
router setup). `examples/zigbee/light_sample/` holds `HA_on_off_light`
(end device, pulls `led_strip`) and `HA_on_off_switch` (coordinator, no LED
dependency) — the switch is the smaller build and forms a network alone,
which is the stronger boot proof.

Managed components (from each `main/idf_component.yml`, resolved in
`dependencies.lock`; network check before the Zigbee build:
`curl -sI https://components.espressif.com` -> HTTP 200, so nothing was
BLOCKED-network):

| Example | Managed components resolved |
| --- | --- |
| `ot_cli` | `espressif/esp_ot_cli_extension 2.0.3`, `espressif/iperf 1.0.4`, `espressif/iperf-cmd 1.0.4`, `espressif/led_strip 2.5.5`; in-tree `ot_led`, `ot_examples_common`, `cmd_system` |
| `HA_on_off_switch` | `espressif/esp-zboss-lib 1.6.9` (113 MB on disk), `espressif/esp-zigbee-lib 1.6.9` (28 MB); in-tree `examples_utils` |

## Builds

Copies of the two example directories under
`<worktree>/.tmp-vitest/src/` (component paths in their manifests are
`${IDF_PATH}`-relative, so the copies build against the local tree).
`TMPDIR=<worktree>/.tmp-vitest/tmp`, `IDF_PATH=~/esp-idf-v5.5.4`,
`. $IDF_PATH/export.sh`, then per example:

```
idf.py set-target esp32c6
ninja -C build -j2
```

Gates recorded at command time: disk ≥6G free and RAM available ≥4096 MiB
before each phase. ot_cli: gate pass at 5099 MiB available / 11G disk free;
the first ninja run was cut at `[1242/1269]` by an app crash and resumed
(9224 MiB / 11G) to exit 0. zb_switch: 8205 MiB / 9.5G free, exit 0. Key
build lines: `esp_ot_cli.bin binary size 0x124de0 bytes. Smallest app
partition is 0x140000 bytes` and `light_switch.bin binary size 0x94c30
bytes. Smallest app partition is 0xe1000 bytes`, `Bootloader binary size
0x57c0 bytes` for both.

## Images

Offsets are each build's `flasher_args.json` (bootloader `0x0`, partition
table `0x8000`, app `0x10000`), the same split the C6 goldens boot
(`cli/tests/goldens.rs` `hello_world_c6`: separate `--bootloader` /
`--ptable` / `--app`). Merged images are the three parts placed at those
offsets in an `0xFF` image (recipe in the lane report; files in scratch).

| Part | Offset | Size | sha256 |
| --- | --- | --- | --- |
| OT bootloader | 0x0 | 22464 | `2ca87d76c20ceb430bcea9ee8e749937aaa0dbb96e839ecb8f916417efcef5e3` |
| OT partition table | 0x8000 | 3072 | `64b0450eb90ab040cf6ba74f734a47dad4a5b792df61eb6633565eaad7480a8c` |
| OT app `esp_ot_cli.bin` | 0x10000 | 1199584 | `8d4b77b5ff59bb69df728ea8c7843e58d49c6083dfbb0bb4894dc79329007b9d` |
| OT merged | — | 1265120 | `7e706bca7ac7971144909259e21e6db30767bc0285a001da92bdda1c50358c93` |
| ZB bootloader | 0x0 | 22464 | `d77856fb1af633fb62b1a1089bc07f7c65c5e9f610a6c02abea4182611d0d8de` |
| ZB partition table | 0x8000 | 3072 | `67a52bddd066e1e5ead947dcce8b53279b0fdd4e2494bc8dedf349674a44c03b` |
| ZB app `light_switch.bin` | 0x10000 | 609328 | `b3875cdd7bb7dfcb4a8c46658ad768ab989f41e03a7ff8a3c60af9423b4f1b24` |
| ZB merged | — | 674864 | `da14c0d9a9f09cc6a6832e09cebea6318bb41a6a4256691814f07b94bd710d08` |

Neither image is committed to `web/wasm/fw/public/`: the OT app alone is
over the 1 MB line `web/wasm/fw/README.md` sets for this tree, so both stay
in scratch (`.tmp-vitest/boot/*_merged.bin`,
`.tmp-vitest/src/{ot_cli,zb_switch}/build/`) and the test below reads
them from the environment. A main-lane follow-up can fetch-pin them like
the P4 images if wanted.

OT ELF sha256 `6424cff050442f9af48c7defb0664ad4c2e74fc7cf99d3bb3aa4c0d193505704`;
ZB ELF sha256 `ccfcce9ae120b7e171ba2fff032716c752d0483c5f4c281a12f01ed59b7d3093` (build log header agrees: `ELF file SHA256: ccfcce9ae...`).

## Boot runs (native CLI)

Binary: shared main-tree `target/release/esp32sim-c6` (md `56536022`, the
worktree base; the worktree has no engine diffs). ROM:
`~/.espressif/tools/esp-rom-elfs/20241011/esp32c6_rev0_rom.elf`.
Pattern per `hello_world_c6` in `cli/tests/goldens.rs` and
`docs/evidence/c6-802154-arduino-boot/`:

```
esp32sim-c6 --boot rom --rom <rom> --flash-mb 4 \
  --bootloader <build>/bootloader/bootloader.bin \
  --ptable <build>/partition_table/partition-table.bin \
  --app <build>/<app>.bin --elf <build>/<app>.elf \
  --max-seconds <n> --console uart0 [drive flags]
```

Thread is driven three ways: plain boot to the prompt; `--inject-on` /
`--inject` chain (`ot state`, `ot dataset active`, `ot version`); and a
`--script` timed `uart0` sequence that forms a partition
(`dataset init new` -> `commit active` -> `ifconfig up` -> `thread start`
-> `state` at 15s and 25s). Zigbee needs no input.

### Thread plain boot (12 emulated s) — verbatim stdout

```
ESP-ROM:esp32c6-20220919
Build:Sep 19 2022
rst:0x1 (POWERON),boot:0xf (SPI_FAST_FLASH_BOOT)
SPIWP:0xee
mode:DIO, clock div:2
load:0x40875730,len:0x16f4
load:0x4086b910,len:0xed0
load:0x4086e610,len:0x319c
entry 0x4086b91a
I (5) boot: ESP-IDF v5.5.4 2nd stage bootloader
I (5) boot: compile time Dec 14 2026 15:12:17
I (5) boot: chip revision: v0.1
I (5) boot: efuse block revision: v0.3
I (6) boot.esp32c6: SPI Speed      : 80MHz
I (6) boot.esp32c6: SPI Mode       : DIO
I (6) boot.esp32c6: SPI Flash Size : 2MB
I (6) boot: Enabling RNG early entropy source...
I (6) boot: Partition Table:
I (6) boot: ## Label            Usage          Type ST Offset   Length
I (7) boot:  0 nvs              WiFi data        01 02 00009000 00006000
I (7) boot:  1 phy_init         RF data          01 01 0000f000 00001000
I (7) boot:  2 factory          factory app      00 00 00010000 00140000
I (7) boot: End of partition table
I (8) esp_image: segment 0: paddr=00010020 vaddr=420d8020 size=3899ch (231836) map
I (25) esp_image: segment 1: paddr=000489c4 vaddr=40800000 size=07654h ( 30292) load
I (28) esp_image: segment 2: paddr=00050020 vaddr=42000020 size=d6110h (876816) map
I (93) esp_image: segment 3: paddr=00126138 vaddr=40807654 size=0ec84h ( 60548) load
I (103) boot: Loaded app from partition at offset 0x10000
I (103) boot: Disabling RNG early entropy source...
I (103) cpu_start: Unicore app
I (111) cpu_start: GPIO 17 and 16 are used as console UART I/O pins
I (111) cpu_start: Pro cpu start user code
I (111) cpu_start: cpu freq: 160000000 Hz
I (112) app_init: Application information:
I (112) app_init: Project name:     esp_ot_cli
I (112) app_init: App version:      v0.4.0-648-g56536022
I (112) app_init: Compile time:     Dec 14 2026 15:09:19
I (112) app_init: ELF file SHA256:  6424cff05...
I (112) app_init: ESP-IDF:          v5.5.4
I (112) efuse_init: Min chip rev:     v0.0
I (112) efuse_init: Max chip rev:     v0.99 
I (112) efuse_init: Chip rev:         v0.1
I (112) heap_init: Initializing. RAM available for dynamic allocation:
I (112) heap_init: At 4081F000 len 0005D610 (373 KiB): RAM
I (113) heap_init: At 4087C610 len 00002F54 (11 KiB): RAM
I (113) heap_init: At 50000000 len 00003FE8 (15 KiB): RTCRAM
I (113) spi_flash: detected chip: generic
I (113) spi_flash: flash io: dio
W (113) spi_flash: Detected size(4096k) larger than the size in the binary image header(2048k). Using the size in the binary image header.
I (114) sleep_gpio: Configure to isolate all GPIO pins in sleep state
I (114) sleep_gpio: Enable automatic switching of GPIO sleep configuration
I (114) coexist: coex firmware version: 093e3d2
I (114) coexist: coexist rom version 5b8dcfa
I (114) main_task: Started on CPU0
I (114) main_task: Calling app_main()
[5n

Type 'help' to get the list of commands.

Use UP/DOWN arrows to navigate through command history.

Press TAB when typing command name to auto-complete.



Your terminal application does not support escape sequences.

Line editing and history features are disabled.

On Windows, try using Windows Terminal or Putty instead.

esp32c6> I (1114) OPENTHREAD: Host connection mode none
I (1114) phy_init: phy_version 343,b513b46,Nov 14 2025,16:34:12
W (1114) phy_init: failed to load RF calibration data (0x1102), falling back to full calibration
I (1114) phy: error: chgp_cal no done!!!
error: pll_cal exceeds 2ms!!!
error: pll_cal exceeds 2ms!!!
error: pll_cal exceeds 2ms!!!
I (1144) phy_init: Saving new calibration data due to checksum failure or outdated calibration data, mode(2)
I (1154) phy: libbtbb version: c493933, Nov 14 2025, 16:34:25
I(1154) OPENTHREAD:[I] CslTxScheduler: Set frame request ahead: 20000 usec
I(1154) OPENTHREAD:[I] ChildSupervsn-: Timeout: 0 -> 190
I (1154) OPENTHREAD: OpenThread attached to netif
> I (1154) main_task: Returned from app_main()
```

### Thread driven commands — verbatim stdout (15 emulated s)

```
ESP-ROM:esp32c6-20220919
Build:Sep 19 2022
rst:0x1 (POWERON),boot:0xf (SPI_FAST_FLASH_BOOT)
SPIWP:0xee
mode:DIO, clock div:2
load:0x40875730,len:0x16f4
load:0x4086b910,len:0xed0
load:0x4086e610,len:0x319c
entry 0x4086b91a
I (5) boot: ESP-IDF v5.5.4 2nd stage bootloader
I (5) boot: compile time Dec 14 2026 15:12:17
I (5) boot: chip revision: v0.1
I (5) boot: efuse block revision: v0.3
I (6) boot.esp32c6: SPI Speed      : 80MHz
I (6) boot.esp32c6: SPI Mode       : DIO
I (6) boot.esp32c6: SPI Flash Size : 2MB
I (6) boot: Enabling RNG early entropy source...
I (6) boot: Partition Table:
I (6) boot: ## Label            Usage          Type ST Offset   Length
I (7) boot:  0 nvs              WiFi data        01 02 00009000 00006000
I (7) boot:  1 phy_init         RF data          01 01 0000f000 00001000
I (7) boot:  2 factory          factory app      00 00 00010000 00140000
I (7) boot: End of partition table
I (8) esp_image: segment 0: paddr=00010020 vaddr=420d8020 size=3899ch (231836) map
I (25) esp_image: segment 1: paddr=000489c4 vaddr=40800000 size=07654h ( 30292) load
I (28) esp_image: segment 2: paddr=00050020 vaddr=42000020 size=d6110h (876816) map
I (93) esp_image: segment 3: paddr=00126138 vaddr=40807654 size=0ec84h ( 60548) load
I (103) boot: Loaded app from partition at offset 0x10000
I (103) boot: Disabling RNG early entropy source...
I (103) cpu_start: Unicore app
I (111) cpu_start: GPIO 17 and 16 are used as console UART I/O pins
I (111) cpu_start: Pro cpu start user code
I (111) cpu_start: cpu freq: 160000000 Hz
I (112) app_init: Application information:
I (112) app_init: Project name:     esp_ot_cli
I (112) app_init: App version:      v0.4.0-648-g56536022
I (112) app_init: Compile time:     Dec 14 2026 15:09:19
I (112) app_init: ELF file SHA256:  6424cff05...
I (112) app_init: ESP-IDF:          v5.5.4
I (112) efuse_init: Min chip rev:     v0.0
I (112) efuse_init: Max chip rev:     v0.99 
I (112) efuse_init: Chip rev:         v0.1
I (112) heap_init: Initializing. RAM available for dynamic allocation:
I (112) heap_init: At 4081F000 len 0005D610 (373 KiB): RAM
I (113) heap_init: At 4087C610 len 00002F54 (11 KiB): RAM
I (113) heap_init: At 50000000 len 00003FE8 (15 KiB): RTCRAM
I (113) spi_flash: detected chip: generic
I (113) spi_flash: flash io: dio
W (113) spi_flash: Detected size(4096k) larger than the size in the binary image header(2048k). Using the size in the binary image header.
I (114) sleep_gpio: Configure to isolate all GPIO pins in sleep state
I (114) sleep_gpio: Enable automatic switching of GPIO sleep configuration
I (114) coexist: coex firmware version: 093e3d2
I (114) coexist: coexist rom version 5b8dcfa
I (114) main_task: Started on CPU0
I (114) main_task: Calling app_main()
[5n

Type 'help' to get the list of commands.

Use UP/DOWN arrows to navigate through command history.

Press TAB when typing command name to auto-complete.



Your terminal application does not support escape sequences.

Line editing and history features are disabled.

On Windows, try using Windows Terminal or Putty instead.

esp32c6> I (1114) OPENTHREAD: Host connection mode none
I (1114) phy_init: phy_version 343,b513b46,Nov 14 2025,16:34:12
W (1114) phy_init: failed to load RF calibration data (0x1102), falling back to full calibration
I (1114) phy: error: chgp_cal no done!!!
error: pll_cal exceeds 2ms!!!
error: pll_cal exceeds 2ms!!!
error: pll_cal exceeds 2ms!!!
I (1144) phy_init: Saving new calibration data due to checksum failure or outdated calibration data, mode(2)
I (1154) phy: libbtbb version: c493933, Nov 14 2025, 16:34:25
I(1154) OPENTHREAD:[I] CslTxScheduler: Set frame request ahead: 20000 usec
I(1154) OPENTHREAD:[I] ChildSupervsn-: Timeout: 0 -> 190
I (1154) OPENTHREAD: OpenThread attached to netif
> I (1154) main_task: Returned from app_main()
ot state
disabled

Done

esp32c6> ot dataset active
Error 23: NotFound

esp32c6> ot version
openthread-esp32/73550728-a12ff0d0f; esp32c6;  2026-12-14 09:38:07 UTC

Done

esp32c6> ```

Answers: `ot state` -> `disabled`/`Done`;
`ot dataset active` -> `Error 23: NotFound` (correct: nothing committed);
`ot version` -> `openthread-esp32/73550728-a12ff0d0f; esp32c6; ...`.

### Thread partition formation — verbatim stdout from `ot dataset init new` (35 emulated s)

```
ot dataset init new
Done

esp32c6> ot dataset commit active
Done

esp32c6> ot ifconfig up
Done

I (4054) OT_STATE: netif up
esp32c6> ot thread start
I(5054) OPENTHREAD:[N] Mle-----------: Role disabled -> detached
Done

esp32c6> I(5604) OPENTHREAD:[N] Mle-----------: Attach attempt 1, AnyPartition reattaching with Active Dataset
I(6994) OPENTHREAD:[N] MeshForwarder-: Failed to send IPv6 UDP msg, len:84, chksum:dbbf, ecn:no, to:0xffff, sec:no, error:ChannelAccessFailure, prio:net
I(6994) OPENTHREAD:[N] MeshForwarder-:     src:[fe80:0:0:0:cc2f:fac7:4381:fe07]:19788
I(6994) OPENTHREAD:[N] MeshForwarder-:     dst:[ff02:0:0:0:0:0:0:2]:19788
I(8434) OPENTHREAD:[N] MeshForwarder-: Failed to send IPv6 UDP msg, len:84, chksum:c0ee, ecn:no, to:0xffff, sec:no, error:ChannelAccessFailure, prio:net
I(8434) OPENTHREAD:[N] MeshForwarder-:     src:[fe80:0:0:0:cc2f:fac7:4381:fe07]:19788
I(8434) OPENTHREAD:[N] MeshForwarder-:     dst:[ff02:0:0:0:0:0:0:2]:19788
I(9864) OPENTHREAD:[N] MeshForwarder-: Failed to send IPv6 UDP msg, len:84, chksum:b818, ecn:no, to:0xffff, sec:no, error:ChannelAccessFailure, prio:net
I(9864) OPENTHREAD:[N] MeshForwarder-:     src:[fe80:0:0:0:cc2f:fac7:4381:fe07]:19788
I(9864) OPENTHREAD:[N] MeshForwarder-:     dst:[ff02:0:0:0:0:0:0:2]:19788
I(11304) OPENTHREAD:[N] MeshForwarder-: Failed to send IPv6 UDP msg, len:84, chksum:375a, ecn:no, to:0xffff, sec:no, error:ChannelAccessFailure, prio:net
I(11304) OPENTHREAD:[N] MeshForwarder-:     src:[fe80:0:0:0:cc2f:fac7:4381:fe07]:19788
I(11304) OPENTHREAD:[N] MeshForwarder-:     dst:[ff02:0:0:0:0:0:0:2]:19788
I(12174) OPENTHREAD:[N] RouterTable---: Allocate router id 13
I(12174) OPENTHREAD:[N] Mle-----------: RLOC16 fffe -> 3400
I(12174) OPENTHREAD:[N] Mle-----------: Role detached -> leader
I(12174) OPENTHREAD:[N] Mle-----------: Partition ID 0x1b171037
I(12754) OPENTHREAD:[N] MeshForwarder-: Failed to send IPv6 UDP msg, len:84, chksum:3ce0, ecn:no, to:0xffff, sec:no, error:ChannelAccessFailure, prio:net
I(12754) OPENTHREAD:[N] MeshForwarder-:     src:[fe80:0:0:0:cc2f:fac7:4381:fe07]:19788
I(12754) OPENTHREAD:[N] MeshForwarder-:     dst:[ff02:0:0:0:0:0:0:2]:19788
I(14174) OPENTHREAD:[N] MeshForwarder-: Failed to send IPv6 UDP msg, len:84, chksum:dcdb, ecn:no, to:0xffff, sec:no, error:ChannelAccessFailure, prio:net
I(14174) OPENTHREAD:[N] MeshForwarder-:     src:[fe80:0:0:0:cc2f:fac7:4381:fe07]:19788
I(14174) OPENTHREAD:[N] MeshForwarder-:     dst:[ff02:0:0:0:0:0:0:2]:19788
ot state
leader

Done

esp32c6> I(15544) OPENTHREAD:[N] MeshForwarder-: Failed to send IPv6 UDP msg, len:96, chksum:891f, ecn:no, to:0xffff, sec:no, error:ChannelAccessFailure, prio:net
I(15544) OPENTHREAD:[N] MeshForwarder-:     src:[fe80:0:0:0:cc2f:fac7:4381:fe07]:19788
I(15544) OPENTHREAD:[N] MeshForwarder-:     dst:[ff02:0:0:0:0:0:0:1]:19788
I(16994) OPENTHREAD:[N] MeshForwarder-: Failed to send IPv6 UDP msg, len:90, chksum:976b, ecn:no, to:0xffff, sec:no, error:ChannelAccessFailure, prio:net
I(16994) OPENTHREAD:[N] MeshForwarder-:     src:[fe80:0:0:0:cc2f:fac7:4381:fe07]:19788
I(16994) OPENTHREAD:[N] MeshForwarder-:     dst:[ff02:0:0:0:0:0:0:1]:19788
I(18294) OPENTHREAD:[N] MeshForwarder-: Failed to send IPv6 UDP msg, len:90, chksum:77ea, ecn:no, to:0xffff, sec:no, error:ChannelAccessFailure, prio:net
I(18294) OPENTHREAD:[N] MeshForwarder-:     src:[fe80:0:0:0:cc2f:fac7:4381:fe07]:19788
I(18294) OPENTHREAD:[N] MeshForwarder-:     dst:[ff02:0:0:0:0:0:0:1]:19788
I(19704) OPENTHREAD:[N] MeshForwarder-: Failed to send IPv6 UDP msg, len:90, chksum:2c43, ecn:no, to:0xffff, sec:no, error:ChannelAccessFailure, prio:net
I(19704) OPENTHREAD:[N] MeshForwarder-:     src:[fe80:0:0:0:cc2f:fac7:4381:fe07]:19788
I(19704) OPENTHREAD:[N] MeshForwarder-:     dst:[ff02:0:0:0:0:0:0:1]:19788
ot state
leader

Done

esp32c6> I(28144) OPENTHREAD:[N] MeshForwarder-: Failed to send IPv6 UDP msg, len:90, chksum:717c, ecn:no, to:0xffff, sec:no, error:ChannelAccessFailure, prio:net
I(28144) OPENTHREAD:[N] MeshForwarder-:     src:[fe80:0:0:0:cc2f:fac7:4381:fe07]:19788
I(28144) OPENTHREAD:[N] MeshForwarder-:     dst:[ff02:0:0:0:0:0:0:1]:19788
```

`Role detached -> leader` at 12174 ms guest time; both later `ot state`
answers are `leader`. Repeated `ChannelAccessFailure` on multicast sends
is flagged below; it did not stop leader election on the single node.

### Zigbee coordinator boot (25 emulated s) — verbatim stdout

```
ESP-ROM:esp32c6-20220919
Build:Sep 19 2022
rst:0x1 (POWERON),boot:0xf (SPI_FAST_FLASH_BOOT)
SPIWP:0xee
mode:DIO, clock div:2
load:0x40875730,len:0x16f4
load:0x4086b910,len:0xed0
load:0x4086e610,len:0x319c
entry 0x4086b91a
I (5) boot: ESP-IDF v5.5.4 2nd stage bootloader
I (5) boot: compile time Dec 14 2026 15:14:17
I (5) boot: chip revision: v0.1
I (5) boot: efuse block revision: v0.3
I (6) boot.esp32c6: SPI Speed      : 80MHz
I (6) boot.esp32c6: SPI Mode       : DIO
I (6) boot.esp32c6: SPI Flash Size : 2MB
I (6) boot: Enabling RNG early entropy source...
I (6) boot: Partition Table:
I (6) boot: ## Label            Usage          Type ST Offset   Length
I (7) boot:  0 nvs              WiFi data        01 02 00009000 00006000
I (7) boot:  1 phy_init         RF data          01 01 0000f000 00001000
I (7) boot:  2 factory          factory app      00 00 00010000 000e1000
I (7) boot:  3 zb_storage       Unknown data     01 81 000f1000 00004000
I (8) boot:  4 zb_fct           Unknown data     01 81 000f5000 00000400
I (8) boot: End of partition table
I (8) esp_image: segment 0: paddr=00010020 vaddr=42078020 size=0e1c8h ( 57800) map
I (13) esp_image: segment 1: paddr=0001e1f0 vaddr=40800000 size=01e28h (  7720) load
I (14) esp_image: segment 2: paddr=00020020 vaddr=42000020 size=73644h (472644) map
I (49) esp_image: segment 3: paddr=0009366c vaddr=40801e28 size=0e9ach ( 59820) load
I (55) esp_image: segment 4: paddr=000a2020 vaddr=408107e0 size=02bech ( 11244) load
I (60) boot: Loaded app from partition at offset 0x10000
I (60) boot: Disabling RNG early entropy source...
I (60) cpu_start: Unicore app
I (68) cpu_start: GPIO 17 and 16 are used as console UART I/O pins
I (68) cpu_start: Pro cpu start user code
I (69) cpu_start: cpu freq: 160000000 Hz
I (69) app_init: Application information:
I (69) app_init: Project name:     light_switch
I (69) app_init: App version:      v0.4.0-648-g56536022
I (69) app_init: Compile time:     Dec 14 2026 15:13:56
I (69) app_init: ELF file SHA256:  ccfcce9ae...
I (69) app_init: ESP-IDF:          v5.5.4
I (69) efuse_init: Min chip rev:     v0.0
I (69) efuse_init: Max chip rev:     v0.99 
I (69) efuse_init: Chip rev:         v0.1
I (69) heap_init: Initializing. RAM available for dynamic allocation:
I (69) heap_init: At 40818340 len 000642D0 (400 KiB): RAM
I (70) heap_init: At 4087C610 len 00002F54 (11 KiB): RAM
I (70) heap_init: At 50000000 len 00003FE8 (15 KiB): RTCRAM
I (70) spi_flash: detected chip: generic
I (70) spi_flash: flash io: dio
W (70) spi_flash: Detected size(4096k) larger than the size in the binary image header(2048k). Using the size in the binary image header.
I (70) sleep_gpio: Configure to isolate all GPIO pins in sleep state
I (71) sleep_gpio: Enable automatic switching of GPIO sleep configuration
I (71) coexist: coex firmware version: 093e3d2
I (71) coexist: coexist rom version 5b8dcfa
I (71) main_task: Started on CPU0
I (71) main_task: Calling app_main()
I (71) phy_init: phy_version 343,b513b46,Nov 14 2025,16:34:12
W (71) phy_init: failed to load RF calibration data (0x1102), falling back to full calibration
I (71) phy: error: chgp_cal no done!!!
error: pll_cal exceeds 2ms!!!
error: pll_cal exceeds 2ms!!!
error: pll_cal exceeds 2ms!!!
I (101) phy_init: Saving new calibration data due to checksum failure or outdated calibration data, mode(2)
I (101) phy: libbtbb version: c493933, Nov 14 2025, 16:34:25
I (111) ESP_ZB_ON_OFF_SWITCH: ZDO signal: ZDO Config Ready (0x17), status: ESP_FAIL
I (111) ESP_ZB_ON_OFF_SWITCH: Initialize Zigbee stack
I (111) ESP_ZB_ON_OFF_SWITCH: Deferred driver initialization successful
I (111) ESP_ZB_ON_OFF_SWITCH: Device started up in  factory-reset mode
I (111) ESP_ZB_ON_OFF_SWITCH: Start network formation
I (111) main_task: Returned from app_main()
W (261) ESP_ZB_ON_OFF_SWITCH: Network(0x171c) closed, devices joining not allowed.
I (261) ESP_ZB_ON_OFF_SWITCH: Formed network successfully (Extended PAN ID: dc:1e:d5:ff:fe:6e:8c:dc, PAN ID: 0x171c, Channel:13, Short Address: 0x0000)
I (861) ESP_ZB_ON_OFF_SWITCH: Network(0x171c) is open for 180 seconds
I (861) ESP_ZB_ON_OFF_SWITCH: Network steering started
```

One `rst:0x1 (POWERON)`, `Initialize Zigbee stack`, `Formed network
successfully (Extended PAN ID: dc:1e:d5:ff:fe:6e:8c:dc, PAN ID: 0x171c,
Channel:13, Short Address: 0x0000)`, steering started, then idle (it waits
for a light to join / BOOT presses). PAN ID is ZBOSS-chosen per run.

## Engine gaps flagged (not fixed in this lane)

1. **PHY calibration fallback (both firmwares).** The guest prints
   `phy: error: chgp_cal no done!!!` and `pll_cal exceeds 2ms!!!` (x3),
   falls back to full calibration and saves cal data, then proceeds. The
   calibration-done status the IDF phy library polls never completes
   against the modelled modem/PHY register blocks (same family as the
   unmounted MODEM_SYSCON noted in `c6-802154-arduino-boot`); not
   pinpointed to one register in this lane.
2. **Thread multicast CCA failures.** In the formation run, MLE multicast
   sends repeatedly fail with `ChannelAccessFailure` while the node still
   reaches leader. Suspect: `Ieee802154::cca_busy()` ED branch
   (`esp32c6/src/radio.rs:706`) comparing the synthetic default
   `level_dbm` scene (`radio.rs:577`, several channels at −45…−68 dBm)
   against the guest-programmed CCA threshold. Needs a radio-lane look;
   single-node leader election itself works.

## Test

`cli/tests/thread_zigbee_boot.rs` (in `cli/tests`, not `esp32c6/tests`,
because it needs `CARGO_BIN_EXE_esp32sim-c6`, as in
`external_energy_scan_c6`): three `#[ignore]`d `external_*` tests reading
`ESP32SIM_OT_CLI_DIR` / `ESP32SIM_ZB_SWITCH_DIR` (project dirs, `build/`
inside) plus the C6 mask ROM, asserting the prompt + three command
answers, formation to `leader` (x2), and the Zigbee init/form/steering
lines with a single POWERON. Run with:

```
ESP32SIM_OT_CLI_DIR=<wt>/.tmp-vitest/src/ot_cli \
ESP32SIM_ZB_SWITCH_DIR=<wt>/.tmp-vitest/src/zb_switch \
ESP32SIM_ROM_DIR=~/.espressif/tools/esp-rom-elfs/20241011 \
TMPDIR=<wt>/.tmp-vitest/tmp CARGO_BUILD_JOBS=2 \
cargo test -p esp32sim --test thread_zigbee_boot -- --include-ignored
```

## Regression

All with `TMPDIR=<worktree>/.tmp-vitest/tmp`,
`CARGO_TARGET_DIR=<main tree>/target`, `CARGO_BUILD_JOBS=2`, no engine
source changes in this worktree:

- `cargo test -p esp32sim --test thread_zigbee_boot -- --include-ignored
  --test-threads=1` with the three env vars above: **5 passed** (the 3
  `external_*` boots above — run against the worktree-built
  `esp32sim-c6`, not just the prebuilt shared binary — plus the 2
  `tests/common.rs` known-answer tests the file includes).
- `cargo test -p esp32c6 --lib`: **97 passed**, 0 failed.
- `cargo test -p esp32c6 --test radio_thread --test zigbee_frame`:
  **25 passed** and **2 passed** (untouched, as recorded before this lane).
- `cargo clippy -p esp32sim --test thread_zigbee_boot -- -D warnings`:
  clean (one `ptr_arg` fix applied during the lane).
