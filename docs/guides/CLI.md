# CLI reference (generated-style)

This page is the exhaustive index of every long flag accepted by the parser in
[`cli/src/lib.rs`](../../cli/src/lib.rs) (`parse()`, on branch `md`, checked 2027-01-02 against the
`target/release/esp32sim` binary reporting `esp32sim 0.4.0`). The prose reference with examples
and edge cases is [../cli.md](../cli.md); this table only promises that each flag listed here
exists in the parser and says what the code does with it.

- There is **no `--gdb` flag** and **no `--strap-mode` flag** in this CLI. The raw strap is
  `--strap`; GDB-style debugging uses `--trace`/`--break`/`--watch`/`--regtrace` instead (see
  [../guides/debug-firmware](../../skills/debug-firmware/SKILL.md)).
- Short forms: `-h`/`--help`, `-V`/`--version`.
- Flags that are repeatable say so. Boolean flags take no value; `--ble` optionally consumes the
  literal `full` as its next token.
- Exit statuses: `0` for a normal stop or an `--exit-on` match; `1` when `--exit-on` never matches
  or a flash save fails; `2` for a usage/setup error; `124` from `--timeout`; `130` after a handled
  SIGINT/SIGTERM that saved `--flash-file`.

## Every flag

### Images, boot and flash

| Flag | Argument | What it does today |
| --- | --- | --- |
| `--chip` | `CHIP` | Chip to emulate (default `s3`). Aliases accepted: `esp32`; `s3`/`esp32s3`; `c3`/`esp32c3`; `c6`/`esp32c6`; `c5`/`esp32c5`; `h2`/`esp32h2`; `c61`/`esp32c61`; `h21`/`esp32h21`; `h4`/`esp32h4`; `p4`/`esp32p4`; `s31`/`esp32s31`. The `esp32sim-c3/c5/c6/p4/s31` binaries preset the matching chip. |
| `--rom` | `FILE` | Chip mask-ROM ELF; defaults to `$ESP32SIM_ROM_DIR`, then `~/.espressif/tools/esp-rom-elfs/*/`. `tools/fetch-rom-elfs.sh DIR` downloads all of them. |
| `--boot` | `rom|app` | `rom` starts at the mask-ROM reset vector (real boot chain); `app` loads app segments and jumps to the app entry at 0x10000. Chip default depends on ROM_BOOT_DEFAULT (the RISC-V chips default to rom). |
| `--bootloader` | `FILE` | Second-stage bootloader image, written to flash offset 0x0. |
| `--ptable` | `FILE` | Partition table, written to flash offset 0x8000. |
| `--app` | `FILE` | Application image, written to flash offset 0x10000. |
| `--elf` | `FILE` | ELF with symbols used by logs, traces and profiles; repeatable (app + bootloader ELFs). Must be an actual ELF, not the `.bin`. |
| `--flash-image` | `FILE` | A whole flash dump written at offset 0; also accepts Intel HEX (content-detected, checksum-verified). |
| `--flash-file` | `FILE` | Persistent flash array file: loaded when it already holds an image, written back atomically at exit and on handled SIGINT/SIGTERM; exactly `--flash-mb` bytes (shorter padded with 0xff). |
| `--flash-out` | `FILE` | Write the whole flash array as the run left it, one-shot; does not change what was loaded. |
| `--flash-at` | `OFFSET=FILE` | Write FILE into flash at the given hex offset (e.g. a data partition); repeatable. |
| `--flash-mb` | `N` | Flash size in MiB. Defaults: 8 on S3, 16 on P4 and mosaico S31, 2 on bare S31, 4 on the other chips and classic ESP32. |
| `--psram-mb` | `N` | PSRAM size in MiB (chip-specific). Classic ESP32 accepts only 0 or 4; several chips have no PSRAM and refuse the flag. |
| `--flash-octal` | — | Model an octal SPI flash part (ESP32-S3-WROOM-2); S3 only. |
| `--mac` | `AA:BB:CC:DD:EE:FF` | Base/MAC address reported by the emulated eFuses. |
| `--strap` | `HEX` | Raw GPIO_STRAP register value at reset (not a chip-independent mode enum). Download-mode values: 0x2 on S3/C3/C6/P4, 0x3 on classic ESP32; S31 defaults to 0x10 (SPI flash boot) when omitted. |
| `--reset-cause` | `HEX` | Raw reset-cause value the ROM/software reads. |
| `--efuse-regs` | `FILE` | Load an eFuse register dump (`hexaddr: hexword...` lines) into the eFuse model at boot; the host-side way to reproduce provisioned state. Not an espefuse burn. |
| `--regs-init` | `FILE` | Initialize peripheral registers from a file (differential-testing aid); unavailable on several chips. |
| `--no-reboot` | — | Stop at the first chip reset instead of rebooting from the ROM (or re-entering the app in app-boot mode). |

### Boards, displays and board sensors

| Flag | Argument | What it does today |
| --- | --- | --- |
| `--board` | `NAME` | Board model name; chip-specific list printed by `--help`. Also accepts `socket:PATH` or `tcp:HOST:PORT` for a board in another process (classic ESP32, S3 and C6); `none`/`custom` where supported. |
| `--device` | `SPEC` | With `--board custom` (S3 only), wire one device onto the bare module, e.g. `0:0x76:bmp280`, `0:0x3c:sh1106`, `8:12:ws2812` or an SPI panel spec; repeatable. Full model list in `--help` and `../boards.md`. |
| `--imu-motion` | `N` | Scripted IMU motion: 0 at rest, 1 the shared 30 s tilt/flip/shake script (supported preset boards and custom IMU devices). |
| `--rtc-epoch` | `SECONDS` | Start the board RTC at this Unix time (custom board PCF85063A and other modelled RTCs). |
| `--display-rotate` | `DEGREES` | Rotate the panel view (and touch mapping) by 0/90/180/270 degrees. |
| `--cam-image` | `FILE` | Still image for an emulated DVP camera board (BMP/PPM/JPEG; baseline JPEG fed verbatim). |
| `--cam-stream` | `PATH|-` | Live RGB24 camera source file or stdin; requires `--board waveshare-cam` and `--cam-size`. |
| `--cam-size` | `WxH` | Dimensions of `--cam-stream` frames (must be paired with it). |
| `--cam-fps` | `N` | Camera frame delivery rate (default 10). |

### SD card, USB host and P4 co-processor

| Flag | Argument | What it does today |
| --- | --- | --- |
| `--sd` | `IMAGE` | Attach IMAGE as an SD card with copy-on-write storage (file never modified). |
| `--sd-rw` | `IMAGE` | Attach IMAGE as an SD card with write-through storage. |
| `--sd-prg-us` | `N` | Card program/erase time in emulated microseconds (default 0 = instant). |
| `--sd-serial` | `HEX` | Card CID serial number (default derived from image size). |
| `--sd-timing` | — | Model SD/SDIO bus transfer timing instead of completing instantly (P4). |
| `--usb-host` | `FILE` | Act as a USB host on the USB-OTG port and run the command script FILE (S3/P4/S31); commands documented in `../cli.md`. |
| `--coproc` | `c6:KEY=V,...` | P4 only: attach an ESP32-C6 co-processor on SDIO and run both in lock-step (`bootloader=`, `ptable=`, `app=`, `elf=`, `stub=`, `rom=`, `mac=`, `slice-us=`, `console=`, `fault=...`). |

### Wi-Fi and networking

| Flag | Argument | What it does today |
| --- | --- | --- |
| `--wifi` | `SPEC` | Attach a virtual access point plus a virtual network with DHCP/DNS/NTP and NAT, e.g. `ssid=demo,psk=secret,chan=6`; repeatable for multiple APs (up to 8). |
| `--wifi-sta` | `SPEC` | Virtual station that joins the guest's own SoftAP: `ssid=NAME[,psk=PASS][,mac=..]`; at most one. Refused on P4 and with `--net` alone. |
| `--wifi-nearby` | `SPEC` | A beacon network the guest can scan but not join, e.g. `ssid=Home,chan=1,rssi=-60,secure=1`; repeatable (up to 32); needs `--wifi`. |
| `--wifi-radius` | `HOST:PORT,secret=S` | RADIUS authenticator for an enterprise (`mode=wpa2-ent`/`wpa3-ent`) `--wifi` AP. |
| `--csi-replay` | `FILE` | Play CSI records (`RSSI NOISE HEX` per line) into a guest that enabled CSI; needs `--wifi`. |
| `--csi-replay-loop` | — | Restart the `--csi-replay` recording when it ends. |
| `--net` | `MODE[,epoch=S][,station=A.B.C.D]` | Network policy behind `--wifi`: `nat` (default; `user` alias; outbound TCP/UDP relayed through host sockets) or `none`; `epoch` fixes network time, `station` sets the leased address. |
| `--hostfwd` | `SPEC` | Publish a guest port on the host: `tcp|udp:HOST:HOSTPORT-GUEST:GUESTPORT`, e.g. `tcp:127.0.0.1:8080-:80`; repeatable (up to 8); needs `--wifi` (nat) or `--wifi-sta`. |
| `--pcap` | `FILE` | Write the station's Ethernet frames, both directions, to a classic pcap (linktype Ethernet, emulated-microsecond timestamps); needs `--wifi` or `--wifi-sta`. |

### Bluetooth LE

| Flag | Argument | What it does today |
| --- | --- | --- |
| `--ble` | `[full]` | Enable the virtual BLE controller/peer stack (requires matching `--elf` symbols on S3/C3/C6/classic). `--ble full` is the experimental C3 register-level controller and is mutually exclusive with plain `--ble`. |
| `--ble-scan` | — | In `--ble full` mode, run an active scanner that sends SCAN_REQ and observes SCAN_RSP. |
| `--ble-observe` | — | In `--ble full` mode, log every PDU passively with timestamps, channel, type, AdvA and decoded AD. |
| `--ble-nearby` | `SPEC` | A non-connectable BLE advertiser around the guest, e.g. `name=Thermo,rssi=-60`; repeatable (up to 32); needs `--ble`. |

### Run control, console and host I/O

| Flag | Argument | What it does today |
| --- | --- | --- |
| `--max-insns` | `N` | Scheduler-work cap across all reboots (not retired instructions); prefer `--max-seconds` for a predictable stop. |
| `--max-seconds` | `S` | Stop after S emulated seconds, including reboots (the help recommends always giving a bound). |
| `--timeout` | `DURATION` | Stop after DURATION of wall-clock time (`500ms`, `5s`, `6.5s`, `2m`, `1h`; bare number = seconds); exits 124 like coreutils timeout. |
| `--exit-on` | `TEXT` | End the run with status 0 as soon as a console prints TEXT (matched across fragments); a run that ends without a match exits 1. |
| `--script` | `FILE` | Timed host-action script: button/encoder/GPIO/touch/ADC/UART lines and `waituart0` waits; syntax in `../cli.md`. |
| `--script-uart-crlf` | — | End scripted `uart0`/`uart1` lines with CRLF instead of LF (serial actions unchanged). |
| `--serial` | `TEXT` | Bytes delivered to the USB-Serial/JTAG console before the run starts. |
| `--inject` | `DATA` | Inject DATA into UART0 at start, or paired with `--inject-on`; supports `\n \r \t \\ \xNN` escapes; repeatable. |
| `--inject-on` | `TEXT` | Hold the paired `--inject` until UART0 prints TEXT; pairs by position; repeatable; incompatible with `--script`. |
| `--uart-tcp` | `HOST:PORT` | Bridge UART0 bytes raw over TCP (one client). Stock esptool/espefuse connect via `socket://HOST:PORT` (use `--strap` for download mode). Port 0 picks a free port; implies realtime; UART0 leaves stdout. |
| `--uart1-tcp` | `HOST:PORT` | The same raw TCP bridge for UART1 (e.g. a host-modelled serial peripheral); address must differ from UART0's. |
| `--console` | `MASK` | Which consoles print: `usb`, `uart0`, `both`, `all` or `none`. |
| `--console-prefix` | — | Prefix console lines with their source (`[p4] ` etc. in co-processor runs). |
| `--realtime` | — | Pace emulated time to wall-clock time without the web UI. |
| `--speed` | `X` | Run at X emulated seconds per wall second (2 = 2x fast-forward, 0.5 = slow motion); implies realtime; capped by engine throughput. |
| `--web` | `PORT` | Serve the embedded board UI and its WebSocket at `http://127.0.0.1:PORT/`; implies realtime. In this checkout the static directory contains the WASM runtime; `/` maps to `run.html`, which is not committed here. |
| `--web-dir` | `DIR` | Static directory served by `--web` (default auto-detected `web/` next to the binary tree). |
| `--log-file` | `FILE` | Append emulator diagnostics (our `[emu]` lines) to FILE instead of stderr; the guest console stays on stdout. |

### Captures, stimuli and observations

| Flag | Argument | What it does today |
| --- | --- | --- |
| `--wav` | `FILE` | Write captured I2S audio to a WAV file at the end. |
| `--tft-png` | `FILE` | Save the visible display frame (scaled) as PNG. |
| `--gram-png` | `FILE` | Save the raw display GRAM as PNG. |
| `--mic-wav` | `[PORT:]FILE` | Play a 16-bit PCM WAV (mono/stereo, resampled) once into I2S RX controller PORT (default 0); repeatable. |
| `--i2s-tone` | `PORT:HZ:AMPLITUDE` | Feed a continuous sine tone into I2S RX, e.g. `0:1000:0.5`; repeatable. |
| `--no-dump` | — | Skip the register dump printed at exit. |
| `--pwm` | `PIN` | Report LEDC/MCPWM frequency (Hz) and duty (%) on GPIO PIN at exit; repeatable. |
| `--adc` | `PIN` | Report the last completed ADC conversion (raw 12-bit count and generation) on PIN at exit; repeatable. |
| `--adc-raw` | `PIN=COUNT` | Place a post-attenuation 12-bit count (0..4095) on an ADC pad before the first instruction; repeatable. |

### Debugging, tracing and analysis

| Flag | Argument | What it does today |
| --- | --- | --- |
| `--trace` | — | Print a per-instruction trace (address, disassembly, registers) to stderr. |
| `--trace-from` | `N` | Start the instruction trace at instruction count N (implies `--trace`). |
| `--break` | `PC` | Stop at PC (hex); repeatable. |
| `--watch` | `ADDR` | Stop when the 32-bit word at ADDR changes from its initial value. |
| `--peek` | `ADDR[,N]` | Dump N 32-bit words (default 8) at ADDR before and after the run; repeatable. |
| `--disasm` | `ADDR[,N]` | Disassemble N instructions (default 16) at ADDR in the end-of-run report; repeatable. |
| `--profile` | — | Add the PC histogram observer: top 12 PCs by instruction count (single-steps; idle cores still step, so `waiti` may dominate). |
| `--profile-blocks` | — | Add block/function profiler: top 20 functions by time from the block path at full speed; `--elf` gives names. |
| `--coverage` | — | Report block starts reached, grouped per symbol, at exit. |
| `--coverage-file` | `FILE` | Like `--coverage`, and write one `addr symbol` line per reached block start to FILE. |
| `--irq-latency` | — | Report cycles from an interrupt line appearing at a core to the core taking it, per line, with min/mean/max. |
| `--vcd` | `FILE` | Write GPIO edges and interrupt lines to a VCD waveform (1 ps units). |
| `--buslog` | `FILE` | Write a bounded, readable text log of GPIO edges and decoded bit-banged bus transactions to FILE. |
| `--regstat` | `FILE` | Write per-register access statistics (count, PC, symbol) for reverse engineering. |
| `--regtrace` | `FILE` | Write a register trace in the format consumed by `hw/compare.py`. |
| `--regtrace-max` | `N` | Maximum entries in the `--regtrace` file. |
| `--regtrace-from-pc` | `PC` | Start register tracing only when execution reaches PC (hex). |
| `--stub` | `SYMBOL[=VALUE]` | When execution reaches SYMBOL (or a 0x address), return VALUE immediately (default 0); repeatable. |
| `--trace-fn` | `PREFIX` | Log every call to a function whose name starts with PREFIX, with args and caller; append `$` for an exact name; repeatable. |
| `--stop-after-exceptions` | `N` | Stop after N CPU exceptions. |
| `--log-periph` | — | Log the first access to every unknown peripheral register. |
| `--no-jit` | — | Run blocks in the interpreter instead of the JIT; the correctness oracle when a JIT result looks wrong. |
| `--debug` | `AREAS` | Enable subsystem debug output (`spi`, `i2c`, `wifi`, `wifi-frames`, `net`, `ieee802154`, `gdma`, `usb`, `sdmmc`, `sdio`, `aes`, `rsa`, `rom`, `mmio`, `rt`, ...); comma/space separated, repeatable. Also `ESP_EMU_DEBUG=a,b`. |

### S3 approximate timing model

| Flag | Argument | What it does today |
| --- | --- | --- |
| `--approximate-timing` | — | Enable the S3 approximate timing/cost model (accuracy unvalidated; needs `--boot rom` for memory modelling). |
| `--approximate-memory` | `CYCLES` | Approximate memory model with CYCLES added to external flash/PSRAM accesses; implies `--approximate-timing`. |
| `--memory-contention` | — | Model memory-bus contention; requires `--approximate-memory`. |
| `--approximate-cache` | — | Model approximate data-cache fill/writeback costs (tunable via `ESP32SIM_CACHE_FILL` / `ESP32SIM_CACHE_WRITEBACK`). |

### Other model switches and Cooja

| Flag | Argument | What it does today |
| --- | --- | --- |
| `--spi2-timing` | — | Enable SPI2 transfer timing modelling. |
| `--measured-te` | — | Use the measured TE signal model on `waveshare-amoled18-v2` (S3). |
| `--cooja` | — | Run as a Cooja-NG external mote over NDJSON on stdin/stdout; ESP32-C6 only; console becomes Cooja log events. |
| `--cooja-slice-us` | `N` | Cooja lock-step slice length in microseconds (default 100). |
| `--cooja-verbose` | — | Narrate the Cooja NDJSON exchange on stderr. |
| `--cooja-rx-timing` | `start|end` | Whether a Cooja `rx` timestamp marks the frame start (default) or its complete end. |
| `-h, --help` | — | Print the usage summary to stderr and exit 0 (usage errors exit 2). |
| `-V, --version` | — | Print `esp32sim <workspace version>` and exit 0. |

## Environment variables read by the CLI

- `ESP32SIM_ROM_DIR` — directory searched for the chip's mask-ROM ELF before the default `~/.espressif` location.
- `ESP_EMU_DEBUG` (comma/space list) — same areas as `--debug`; older `ESP_EMU_DEBUG_*`, `ESP_EMU_LOG_ALL`, `ESP_EMU_RT_LOG` aliases still work.
- `RV32_JIT=0` — interpret the RISC-V chips' decoded blocks; `RV32_JIT_HOT=N` changes the JIT compile threshold.
- `XTENSA_DIS_FILES=a.dis:b.dis` — feeds the Xtensa decoder equivalence test.
- `ESP32SIM_CACHE_FILL`, `ESP32SIM_CACHE_WRITEBACK` — cycle counts for `--approximate-cache`.
- `ESP32SIM_VQ`, `ESP32SIM_BB` — override P4/S31 virtual-quantum / block-batching defaults.

The full prose manual remains [../cli.md](../cli.md); networking specifics live in
[NETWORKING.md](NETWORKING.md), flashing in [FLASHING.md](FLASHING.md) and host interfaces in
[HOST-INTERFACES.md](HOST-INTERFACES.md).
