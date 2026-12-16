# esp-emulator parity audit (engine lane) — 2026-12-16

Audit of this engine (`md` tip f4c7f3d1) against Espressif esp-emulator
releases 0.51.0–1.5.0, as listed in the lane brief. Reference semantics were
checked against the upstream repo (github.com/espressif/esp-emulator,
shallow sparse fetch of `docs/`, `esp-emu-relay/`, `esp-part/`, `proto/`,
`tools/`, `test_apps/`, `examples/` — reference only, deleted after the
audit; no upstream code is copied) and against IDF v5.5.4 headers on disk
(`~/esp-idf-v5.5.4/components/soc/...`). Verdicts:

- **PRESENT** — behaviour exists here; evidence cited (file:line / test /
  FEATURES.md matrix cell).
- **PARTIAL** — a related model exists but the named behaviour is missing,
  unverified, or slice-granularity.
- **ABSENT** — no model/behaviour found.
- **N/A-arch** — upstream mechanism (cosim-tcp bus, relay infra, slirp
  user-net, esp-part SDK) has no counterpart in this architecture
  (in-engine models + bridge/components + gateway); the *guest-visible*
  behaviour may still be covered another way, noted per row.

Implemented items are marked **IMPLEMENTED** as their commits land, with
hermetic pre/post test evidence and profiling (RSS peak, user CPU,
emulated-seconds/wall-second) recorded in the row.

## 1.5.0

| Item | Verdict | Evidence / note |
|---|---|---|
| Serial NAND on SPI every chip (`--nand FILE,cs=PIN[,chip=NAME]`, GD5F1GM7 default / W25N01GV, page+spare file image, persists, no bad-block/ECC) | PARTIAL | Command-level W25N01GV only, RAM pages, S31 Mosaico board host 3 only: `esp32s31/src/spi_nand.rs:18`, dispatch `esp32s31/src/board.rs:186`. No CLI `--nand` (grep cli/ 0 hits), no file persistence, no GD5F1GM7 (its JEDEC/params are not in the on-disk IDF 5.5.4 tree). Upstream semantics: `docs/guides/CLI.md` §SPI NAND Flash (file created if absent; refuses a file that is not an image of the chosen device; page 2048+128 for the default chip; answers only when the SPI driver controls CS via `spics_io_num`). |
| Touch S31 `esp_driver_touch_sens` (continuous scan, one-shot, active/inactive callbacks; pad touched = held low externally; filters/proximity/waterproof/wake not modelled upstream) | PARTIAL | One-shot measurement on START_FORCE write only, ACTIVE/INACTIVE raw bits, host seam by pad index: `esp32s31/src/analog_sensors.rs:458ff` (`measure()`). No continuous/FSM scan re-measurement (no tick hook on `TouchS31`, bus dispatch `esp32s31/src/bus.rs:1372,1752`); pad state is a host bool, not the pad level. Continuous-scan field semantics need IDF 6.1 `touch_aon_reg.h`, not on disk here → follow-up lane. |
| PSRAM+PM interrupt-watchdog hang fix (S31/P4) | PARTIAL | Power/PM models exist (`esp32s31/src/power.rs`, `pmu_policy.rs`; FEATURES S31 line), but no PM/DFS × watchdog × PSRAM interaction test found in this audit pass. Upstream's bug was in their idle-block fast-forward; ours uses deadline-driven idle skip (`esp-soc` machine `next_deadline`). Unverified either way. |
| DVP camera multi-frame restart P4/S31 (stop/start RX channel per frame) | PARTIAL | Capture restarts on VSYNC edges (`esp32s3/src/bus/dma_tests.rs:292` camera_vsync_starts_capture_and_streams_partial_descriptors); no per-frame RX-channel stop/start modelling found on S3/P4/S31 (`esp32s3/src/bus/dma.rs`). Guest driver restarts itself; multi-frame streaming works via repeated VSYNC. |
| Camera VSYNC pulses at start S3/P4/S31 before first sensor reg write | PARTIAL | No VSYNC stimulus in `esp32s3/src/board/` (grep 0). Browser camera parts (frontend lane) pulse VSYNC; engine-native guest SCCB-then-capture flow depends on the board part. |
| LP UART C5 baud-rate hang (UART2; esp-modbus reaches IDF clock-source check) | PARTIAL | C5 mounts 2 HP UARTs on the C6 layout (`esp32c5/src/periph.rs:1611`) plus the cloned LP_UART register block; there is no UART2 on C5 silicon and no LP-UART-as-UART2 mapping. The upstream hang was in their LP-UART model; ours has no evidence of the IDF clock-source check failing, and no esp-modbus-on-C5 proof. |
| `--net user` freeze on unanswered TCP (emulated time frozen ~2 min, timeout didn't fire) GH95 | N/A-arch | Ours has no slirp user-net; CLI networking is the socket NAT/gateway path (`--net nat` default, `cli/src/lib.rs` Opts::net). Timeout behaviour of that path is a separate, unverified question. |
| IllegalInstruction panic, deep call chain, ESP32/S3 GH96 | PARTIAL | Unimplemented Xtensa opcodes trap in-model (`xtensa-lx7/src/exec.rs:846` `Trap::Unimplemented`) and surface as machine/WASM run errors (`wasm/src/lib.rs:561` codes), not host panics, by construction. No deep-call-chain (nested exception unwind) fidelity test found. |
| SDIO on cosim bus (host side P4/S3/S31, slave side C5/C6) | N/A-arch | Cosim-tcp tooling has no counterpart; our SDIO slave/host models are in-engine (classic SLC + shared `esp-periph/src/sdio.rs`, C6/C5 mounts; FEATURES limitation #20). S3 SDIO remains BLOCKED-unsourced there. |

## 1.4.0

| Item | Verdict | Evidence / note |
|---|---|---|
| TWAI every chip (classic ×1 ESP32/C3/S3/H2, ×2 C6, ×3 P4; FD ×2 C5/S31; loopback/self-test unconnected) | PRESENT | Shared models `esp-periph/src/twai.rs:102`, `esp-periph/src/twaifd.rs:29`; mounts: C6 `[Twai;2]` `esp32c6/src/periph.rs:635`, C5 `TwaiFd` `esp32c5/src/periph.rs:1332`, S31 `TwaiFd` `esp32s31/src/periph.rs:495`; FEATURES matrix TWAI row ✅ all chips. Loopback/self-reception modelled (`twai.rs:277`, `twaifd.rs:358`). |
| ESP32 peripherals: LEDC both groups+fades | PRESENT | `esp32/src/ledc.rs:7` `groups: [Ledc<true>; 2]`; fades via shared `Ledc` step_fades. |
| ESP32 RMT | PRESENT | `esp32/src/rmt.rs` ClassicRmt; FEATURES RMT rows ✅. |
| ESP32 PCNT | PRESENT | FEATURES PCNT row ✅ ESP32; `esp-periph/src/pcnt.rs:1` (classic named with unit offsets). |
| ESP32 MCPWM | PRESENT | MCPWM0/1 mounts `esp32/src/periph.rs:2110`, `[Mcpwm;2]` at `:2295`; FEATURES MCPWM ✅. |
| ESP32 I2S std+PDM (+wav in/out flags) | PRESENT | FEATURES I2S rows; CLI `--wav` record / `--mic-wav` play (`cli/src/lib.rs` Opts wav, mic_wav); PDM seam `esp-periph/src/i2s.rs:51`. |
| ESP32 SPI2/3 part-or-SD answers | PRESENT | Synchronous in-engine bridge slaves + SD card (FEATURES.md SPI/SD sections, native proofs cited there). |
| ESP32 adc_oneshot part voltage+cali | PRESENT | Host-solved pin voltage (FEATURES ADC section); calibration is guest-library over eFuse storage (see 1.3 ADC cali rows). |
| ESP32 light sleep timer wake + GPIO light wake | PRESENT | `esp32/src/sleep.rs:123` ext0_wake + RTC timer; test `:487` ext0_wakes_light_sleep_at_the_active_level. |
| ESP32 `esp_wifi_set_csi` | **IMPLEMENTED** | CSI records reach the guest through its own RX path: `hal_mac_set_csi`'s register bit (bit 23 of the MAC CSI register on every chip, IDF v5.5.4 `libpp.a` disassembly) gates a channel-estimate dump placed behind the RX control header where each chip's `get_sublen_offset`/`wdev_csi_len_align` reads it, so the stock library calls `wifi_csi_cb_t` itself. Synthetic flat channel by default, `--csi-replay`/`--csi-replay-loop` recordings via `esp_soc::wifi::csi`; native-proven on ESP32/S3/C3/C6/C5/C61 with the stock guest fixture (`tools/wifi-csi`, tokens `CSI n=1 len=128 rssi=-30 first=00 20 00 20`), S31/H4 frame-safe byte-43 form unverified. Receipt: `docs/evidence/wifi-csi-fixture/README.md`. |
| ESP32 real RSSI | PRESENT | `esp-soc/src/wifi.rs:402` BeaconAp.rssi (host-set nearby APs), RX ctrl rssi from the matched beacon `:610`. Modelled, not measured RF. |
| ESP32 NOT modelled upstream: continuous ADC, DAC, touch, SPI slave, EXT0/EXT1/touch/ULP wake | PRESENT (ours ahead) | Continuous ADC + DAC loopback + touch + guest SPI slave all modelled on classic (FEATURES ADC/DAC/Touch rows, limitation #21); EXT0 wake present (above), EXT1/touch/ULP wake partial via ULP WAKE (`esp32/src/ulp.rs`, FEATURES Low power). |
| eFuse 3/4 coding schemes + write/read-protect ESP32 | PRESENT | `esp-periph/src/efuse.rs:91` hardware_key coding decode (3/4/repeat), RD_DIS masking `:445`, burn + WR_DIS test `:686`; classic mount in `esp32/src/periph.rs`. Storage-level: guest ROM decodes as on silicon. |
| Secure Boot V1 first-boot enable + ROM check ESP32 | PRESENT | Enable bit + boot-path use `esp32/src/periph.rs:922,2234`; V1 digest derivation modelled (FEATURES Security). The ROM check itself executes natively. |
| Arduino-ESP32 1.0.x / IDF3 ESP32 boot + old I2C driver IRQ | PARTIAL | No IDF3/Arduino-1.0.x boot proof found in this audit (grep docs/ 0 hits for IDF3). Generic ROM→bootloader→app path is chip-version-agnostic; old-driver IRQ behaviour unverified. |
| SD eject/insert runtime (CLI control + browser `sd_eject`) | ABSENT | Static attach only: `--sd/--sd-rw` at startup (`cli/src/lib.rs:273`); no CLI control channel exists in this tree; no `sd_eject` wasm export (grep 0). Needs a runtime control surface → follow-up lane. |
| ETM MCPWM tasks (sync/trip/capture/gen-stop) | PRESENT | `esp-periph/src/etm.rs:396ff` task decode; `esp-periph/src/mcpwm.rs:62ff` etm_gen_stop/etm_sync/etm_period_up/etm_cmpr_up with tests (`:349`). |
| ETM DMA IN_DONE event | **IMPLEMENTED** | Counters were already counted in the GDMA model (`esp-periph/src/gdma.rs` GdmaOutCh/GdmaInCh `etm_fires`) but undecoded and undrained on C6/H2/C5, and OUT_TOTAL_EOF was never counted there (S31 already counted it). Now: `EtmEvent::Gdma{InDone,InSucEof,OutDone,OutEof,OutTotalEof}` decode arms (C6/H2 ids 138–158, C5 ids 117–137, IDF v5.5.4 `soc_etm_source.h`); `etm_dispatch` drains on C6/H2/C5 firing 150+c/153+c/156+c and 138+c/141+c (C5: 129/132/135, 117/120); TOTAL_EOF counter incremented at all six bus completion sites (mirroring `esp32s31/src/bus.rs:436`). FIFO empty/full stay undecoded (no counters), as upstream's own list omits them from the modelled set. Pre-fix FAIL: `gdma_done_events_set_gpio_and_drain_counters` failed (pins unset, counters undrained). Post: esp32c6 --lib 107 passed (new test included), esp32h2 --lib 91, esp32c5 --lib 121, esp-periph decode test green; clippy -D warnings clean on the four crates. Profiling (c6 targeted run): RSS peak 487660 kB pre-fix attempt vs 236220 kB post-fix run (both compile-inclusive; test exec 0.05 s) — the drain is three `mem::take`s per dispatch and fires only on counted completions, no idle cost. |
| ETM unmodelled-channel WARNING (not silent ESP_OK) | PRESENT | `esp-periph/src/etm.rs:590` warn-once eprintln; test `unmodelled_channel_warns_once_and_rearms_on_disable` `:1001`. |
| ADC ETM trigger S31 (sample/stop tasks; ADC's own ETM events not modelled) | PRESENT | `esp32s31/src/bus.rs:954` etm_fires/etm_start_fires drain; S31 ADC task decode in `etm.rs` (AdcSample/AdcStart/AdcStop). S31 ADC threshold events are the unmodelled remainder, matching upstream. |
| ETM exact-time execution/capture GH58 | PARTIAL | Tasks dispatch at drain points per bus slice (`etm_dispatch` in each chip's periph), not at the event's exact cycle. Slice-capped runners bound the error; device-side exact-cycle dispatch (upstream) not modelled. |
| UART rx-timeout fires all chips GH20 + baud-rate line timing on tcp/part bytes | PRESENT | `esp-periph/src/uart.rs:18` RXFIFO_TOUT level model + test `:427` short_message_raises_rx_timeout; queued host/TCP bytes released at baud (`advance()` `:111`, `pace_input` `:225`). (Upstream notes rx-timeout not on ESP32 in theirs; ours is level-modelled on the shared model incl. classic wrapper.) |
| UART TX→RX loopback overflow / timeout-after-last-byte | **IMPLEMENTED** | Was ABSENT: TX writes went only to `tx_out`, CONF0 LOOPBACK stored but ignored. Now: `UartLayout::loopback` (S3/C3/classic CONF0 bit 14, C6-family CONF0_SYNC bit 12 — IDF v5.5.4 `uart_reg.h` per chip; S31 0=unsourced) and TX writes feed `wire_input` while the bit is set (`esp-periph/src/uart.rs` write 0x0), so a full FIFO overruns with RXFIFO_OVF and RXFIFO_TOUT follows the drained tail. Pre-fix FAIL (verbatim): `loopback_tx_byte_is_received_and_times_out_after_the_last_byte` panicked `assertion left == right failed: and arrives in the own RX FIFO, left: 0, right: 1` (288 passed, 3 failed). Post: `cargo test -p esp-periph --lib` 291 passed. Profiling: RSS peak 405284 kB, user 5.76 s (compile-cached run; test exec 0.83 s); the loopback check is one predictable branch on the TXFIFO write path, no per-tick cost. |
| ADC S31 IDF6.1 pattern-bit codes fix GH82 | PARTIAL | Pattern decode reads HAL item layout at the pinned rev (`esp32s31/src/analog_sensors.rs:850` item0 [23:18]…; `:41` adc_ll.h citation). IDF 6.1 headers are not on disk in this workspace, so the 6.1 bit-code change could not be verified/applied here → follow-up with the header tree. |
| I2C-to-part speed ESP32 (30×) + post-timeout failed transfer C3/S3 GH84 | PARTIAL | Parts are synchronous in-engine (no wire-time), so the 30× figure does not apply (N/A-arch flavour); `--sd-timing`/`--spi2-timing` pace SD/SPI wires only. `INT_TIMEOUT` exists (`esp-periph/src/i2c.rs:32`) but no timeout tick fires it and no post-timeout failed-transfer status is modelled → that half is ABSENT, follow-up lane. |
| USB-Serial/JTAG input >64B whole GH86 | PRESENT | `esp-periph/src/usb_serial_jtag.rs:71` host_input chunks into 64-byte USB packets, one SERIAL_OUT_RECV_PKT per packet, remainder queued (bounded, counted drops `:88`). |
| Light sleep returns C5/C6/P4/S31 | PRESENT | Sleep-entry models per chip (`esp32c5/src/sleep.rs:96` test; `esp32c6/src/sleep.rs`; `esp32s31/src/sleep.rs`; P4 `esp32p4/src/sleep.rs`); FEATURES Low power. Wake sources per chip vary (LP-timer wired broadly; GPIO per chip). |
| GPTimer crystal-clock 2× S3 | PRESENT | `esp-periph/src/timg.rs:137` USE_XTAL doubles APB ticks per step (XTAL = APB/2, asserted `:54`). |
| MCPWM capture prescaler S3 | ABSENT | No capture path in the shared MCPWM model (grep capture 0 hits in `esp-periph/src/mcpwm.rs`); S31 has a capture *task* decode (`etm.rs` McpwmCap) only. Follow-up lane. |
| UART autobaud edges + PM baud mismeasure ESP32 | PRESENT | Autobaud edge counting + pulse synthesis `esp-periph/src/uart.rs:169ff`, test `:382`; classic baud/pulse `classic_baud()` `:163` + `ClassicUart::pulse_width` (`esp32/src/periph.rs:619`). |
| LEDC channel-move-to-other-timer duty ends | PRESENT | `step_fades` follows the channel's *current* timer_sel each wrap (`esp-periph/src/ledc.rs:222` `regs.read(off) & 3 != n continue`), so moving a channel mid-fade continues the fade on the new timer. |
| Bluedroid init ESP32/C3/S3 GH80 (classic fixed cf6dc559) | PARTIAL | Classic: fixed (`cf6dc559`, FEATURES #17 evidence chain). S3: native BLE suite passes (FEATURES Wireless). C3: virtual controller path. Remaining browser-compiled Bluedroid cells are the FE lane; no additional engine-side C3/S3 init failure found in this audit. |
| ebreak/break raise exception (not emulator stop) RISC-V+Xtensa GH85/GH91 | PRESENT | RISC-V: `riscv-rv32/src/exec.rs:387` traps BREAKPOINT to the guest. Xtensa: `xtensa-lx7/src/exec.rs:548` BREAK/BREAKN raise_debug(1<<3) → guest debug-exception vector (`:35`). |
| S3 double-exception panic print | PARTIAL | Double exceptions deliver through the guest vector natively; no engine-side panic *print* feature found. Guest ROM prints, as on silicon. |
| run_until after GPIO wake C3/ESP32 GH90 | PARTIAL | Sleep/wake models present (C3 `esp32c3/src/sleep.rs:66` gpio_wake; classic ext0), but no test found that a `run_until` target stops at a GPIO wake mid-sleep. Unverified interaction → follow-up. |

## 1.3.0

| Item | Verdict | Evidence / note |
|---|---|---|
| ESP32 chip | PRESENT | FEATURES matrix ESP32 column; boot ✅. |
| Flash-enc first-boot keygen+encrypt-in-place ESP32 | PRESENT | `SpiEncrypt` peripheral `esp32/src/periph.rs:1170ff` (encrypt direction, documented scope cut) + shared `esp-periph/src/flash_encrypt.rs` espsecure vectors. |
| SBV2 ROM check ESP32 | PRESENT | SBV2 RSA-PSS verify with pinned vectors (`esp-periph/src/efuse.rs`, FEATURES Security). |
| PSRAM 4M ESP32 WROVER (`--psram-size`) | PRESENT | CLI `--psram-mb` restricted to 0\|4 on classic: `cli/src/lib.rs:890`; `esp32/src/psram.rs:119` configure_psram. |
| ETM basics | PRESENT | `esp-periph/src/etm.rs` (all layouts); mounts C6/C5/P4/S31/C61/H2. |
| USB-OTG FIFO slave mode S3/P4/S31 (TinyUSB default; ROM USB CDC S3) | PRESENT | DWC2 slave/FIFO host datapath `esp-periph/src/usb_otg.rs` (FEATURES USB section, 63 tests); TinyUSB CDC browser cell passes there. |
| Continuous ADC S31 + per-sample pad timing in frame | PRESENT | Paced SCAN pattern pass with per-unit trigger (`esp32s31/src/analog_sensors.rs:195` comment + `digi_pattern_pass_fifo_and_eof` test `:690`). |
| UART baud pacing UART1+ | PRESENT | `pace_input` releases every port at its own baud (`esp-periph/src/uart.rs:225`). |
| UART XON/XOFF | ABSENT | No XON/XOFF handling in `esp-periph/src/uart.rs` (grep 0); flow-control registers are storage. Follow-up (low: software flow control is guest-visible only with a peer that honours it). |
| UART RTS/CTS | PARTIAL | STATUS reads TXD/RTSN/DSRN idle levels (`uart.rs:195`); no CTS-gated TX or RTS-gated RX flow behaviour. |
| UART autobaud | PRESENT | See 1.4.0 autobaud row. |
| UART loopback-RX receives own TX | **IMPLEMENTED** | Same change as the 1.4.0 loopback row (shared `Uart` model; ClassicUart forwards FIFO writes to it). S31 excluded (no cited LOOPBACK bit on disk). |
| GPIO wake C3 deep+light GH75 | PRESENT | `esp32c3/src/sleep.rs:66` gpio_wake (deep GPIO_WAKEUP + light), test `:126`. |
| LP-AHB second DMA S31 (`gdma_new_lp_ahb_channel` moves data) | PRESENT | LP DMA engine mounted beside AHB (`esp32s31/src/bus.rs:347` `lp_dma: AhbDmaV2`); SARADC DIGI drains via LP-AHB PDMA trigger 0 (FEATURES ADC section). |
| SM2 ECC curve C5/S31 | ABSENT | ECC model is P-192/P-256 point multiplication (`esp32c6/src/ecc.rs:59` KEY_LENGTH 0/1); no SM2 (sm2p256v1) parameter set sourced in this tree → follow-up, needs the curve parameters from a citable header/datasheet first. |
| UART2+ install hang P4/S31/S3 | PRESENT | Port counts match silicon: S3 ×3 `esp32s3/src/periph.rs:294`, P4 ×2 `esp32p4/src/periph.rs:1561`, S31 own layout `esp32s31/src/periph.rs:654`. Nothing in the mount path blocks install. |
| UART reset values + update handshake (all) | PARTIAL | REG_UPDATE reads 0 so the C6-family spin clears (`uart.rs:196`); S31 seeds v6.1 defaults (`esp32s31/src/periph.rs:654ff`). General per-chip reset-value tables are not systematically modelled (RegRam zeros elsewhere). |
| UART loopback HW-flow overflow | PARTIAL | Loopback implemented this lane with FIFO-overflow flagging; HW RTS flow gating of looped bytes is not modelled (see RTS/CTS row). |
| MCPWM deadtime edges | ABSENT | `generator_output` returns None when dead-time registers are set (`esp-periph/src/mcpwm.rs:101` comment + gate), so deadtime guests get no output snapshot at all. Register map is sourced (IDF `mcpwm_struct.h` dt_cfg/dt_fed_cfg/dt_red_cfg) but edge-delay semantics in a duty-snapshot API need care → follow-up lane. |
| MCPWM capture prescaler | ABSENT | See 1.4.0 capture row. |
| MCPWM RC_FAST group clock C6/H2/S31 | PARTIAL | Per-instance `source_hz` field exists (`esp-periph/src/mcpwm.rs:13`); mounts set timer source rates per chip. Full PCR RC_FAST group-clock selection modelling not verified in this pass. |
| MCPWM timer count after sync GH72 | PRESENT | `etm_sync` restarts counter at zero (`esp-periph/src/mcpwm.rs:68`); guest sync writes go through the same phase. |
| ADC cali H2 eFuse bits GH77; ADC cali C3 12dB accuracy GH76 | PARTIAL | No engine-side calibration computation exists to be inaccurate: guest `adc_cali` libraries compute over eFuse storage reads, which are modelled. Accuracy therefore tracks the guest library + stored words; no strip-level evidence either way. |
| Dedicated GPIO RISC-V readback | ABSENT | No dedicated-GPIO block found on S3/P4 mounts (grep dedicated 0 in both periph files). Follow-up lane (register map in IDF `gpio_dedicated_reg.h`). |
| TAP ARP/MAC station fixes | N/A-arch | No TAP backend; networking is gateway/NAT. |
| 4-extra-bytes Wi-Fi frame fix GH69 | PARTIAL | Guest-visible frame formats are modelled at the link-queue level (`esp-soc/src/wifi.rs`); no specific 4-byte FCS/length discrepancy reproduced in this audit. Unverified. |
| ESP-Hosted SDIO idle latency GH70 | N/A-arch | No ESP-Hosted bridge in-engine (see 1.1.0 hosted row); latency is a bridge/transport property. |
| USB host over cosim S3/P4/S31 GH51 | N/A-arch | Cosim transport N/A; the underlying DWC2 host model + peer slot are PRESENT engine-side (FEATURES USB section). |
| Analog waveforms ADC parts GH56 | PRESENT (engine) | GPIO/ADC waveform-at-cycle engine exists (`tests/gpio_waveform.rs`, wasm host_bridge waveform hooks `:1065`); part playback content is the frontend lane. |
| NTC thermistor gradual | N/A-arch (engine) | Thermistor is a bridge/front-end part; engine exposes ADC voltage stimulus. No engine-side gradual-approach model to add. |
| Cosim pin-claim gating / clock-holder deadlock GH71; cosim time through sleep C3/C6 GH75 | N/A-arch | Cosim-tcp/bus tooling. (Our socket-board/coproc paths are separate mechanisms.) |

## 1.2.0

| Item | Verdict | Evidence / note |
|---|---|---|
| MIPI CSI P4 (link up, test pattern `--csi-fps`, ISP optional, `--csi-frame` PPM dump) | ABSENT | CSI appears only as an IRQ-source name (`esp32p4/src/periph.rs:1649`); no CSI receiver model, no test-pattern source, no PPM dump. Follow-up lane (large). |
| CSI sensor probe SCCB (SC2336/OV2710/OV5647/SC202CS) P4 | ABSENT | No SCCB sensor responders on P4 I2C (bridge regfile slaves are the mechanism; no CSI sensor IDs modelled). |
| CSI cosim consumer + camera .wasm parts DVP(S3/P4/S31)/CSI(P4) | N/A-arch | Cosim/.wasm-part SDK differs; DVP camera parts exist browser-side (frontend lane). |
| Part video-in (JPEG/folder/MJPEG/ffmpeg stream) | N/A-arch | Frontend part runtime; engine loads camera pictures (`LoadKind::CameraPicture`, `esp-soc/src/load.rs:73`). |
| ISP full pixel pipeline P4 | ABSENT | PPA exists (`esp-periph/src/ppa.rs:1`) but ISP (BLC/LSC/YUV pipeline) is a different block; not modelled. |
| H.264 encoder P4 (HW path, DXA DMA, Annex-B dump) | ABSENT | H264 named only in the P4 IRQ table (`esp32p4/src/periph.rs:1645`); no encoder, no dump flag. Follow-up lane (large). |
| DVP frames from files (`--camera-frames/--camera-format/--camera-fps`; `--camera-mjpeg/--camera-png` dumps; browser push/drain) | PARTIAL | CLI `--cam-image/--cam-stream/--cam-size/--cam-fps` exist (Opts in `cli/src/lib.rs`); upstream's named multi-format sequence looping + mjpeg/png dump flags are not present under those names. Browser picture load PRESENT (above). |
| esp_video DVP VSYNC pad pulse + GDMA BF0/BF1 sizes | PARTIAL | DVP DMA/FIFO models exist (`esp32/src/camera_dma.rs`, S3 lcd_cam); GDMA BF0/BF1 descriptor-size behaviour and VSYNC pad pulsing not specifically modelled/verified. |
| Camera YUV422→RGB565 conversion + warn unacted CAM_CTRL | PARTIAL | Camera DMA streams sensor bytes as delivered; no engine-side YUV422→RGB565 conversion or CAM_CTRL warn found. Conversion on silicon is sensor/driver-side, so guest-visible impact is limited to parts that deliver YUV. |
| i80/RGB LCD completion S3/S31/P4 (i80 bus never returned; RGB VSYNC/frame events; APLL RGB P4) | PRESENT | S3 i80 end-to-end (FEATURES LCD section, `esp32s3/tests/lcd_i80.rs`); S31 `esp32s31/src/lcdcam.rs`; RGB VSYNC interrupt native proof cited in FEATURES. P4 APLL RGB clocking unverified in this pass. |
| SPI slave via cosim all chips GH67 (not spi_slave_hd/.wasm master) | PRESENT (engine) | Guest GP-SPI slave modelled classic + S3/C3/C6 with DMA streaming (FEATURES limitation #21); cosim master framing N/A-arch. |
| Clock-hold TimeClaim GH59 | N/A-arch | Cosim clock-hold protocol; our deadline/idle machinery is the analogue. |
| Wi-Fi CSI C3/C5/C6/S3 (not S31) GH47 | **IMPLEMENTED** | See 1.4.0 `esp_wifi_set_csi` row; native proof on C3/C5/C6/S3 (and classic/C61) in `docs/evidence/wifi-csi-fixture/README.md`. S31 carries the frame-safe form only (IDF 6.x library not on disk), matching upstream's exclusion. |
| BLE esp-hal/esp-radio Rust firmware C3/C5/C6/H2 GH44 | PRESENT (by execution) | No engine BLE feature is required: guest firmware executes on the modelled CPU/radios. Nothing to add engine-side. |
| adc_oneshot voltage P4/S3 + cali 3mV | PRESENT | P4 SAR model + host stimulus (FEATURES ADC section: "host stimulus also live on P4"); S3 one-shot host-solved. Cali accuracy: see 1.3 cali rows. |
| Continuous ADC S3/P4 per-sample voltage | PRESENT | Shared `SarAdc` pattern/FIFO streaming with per-conversion host voltage (`esp-periph/src/analog/stream.rs` convert path); S3 DIGI drain proven (FEATURES ADC). |
| RMT receiver hears pin (part/consumer/GPIO/RMT-TX) GH66 | PRESENT | RMT RX modelled with matrix-routed inputs (FEATURES RMT section; classic/C6/C3 bus proofs, S3 next-tick caveat noted there). |
| Part waveform play (whole waveform one message, ≤256 msgs/poll) + on_edges read | PRESENT (engine) | Waveform-at-cycle engine + gpio_waveform tests (see 1.3 GH56 row); message/poll packaging is the front-end part transport. |

## 1.1.0

| Item | Verdict | Evidence / note |
|---|---|---|
| SD card `--sd` image SDMMC P4/S3/S31 + SPI any chip + cosim-board sdcard | PRESENT | CLI `--sd/--sd-rw` (`cli/src/lib.rs:273`), `attach_sd_card` trait impls (e.g. `esp32s31/src/soc.rs:1111`, `esp32p4/src/soc.rs:353`); SPI-mode card in-engine (FEATURES SD section). Cosim-board JSON form N/A-arch. |
| SDMMC host S3/S31 empty-slot answers | PRESENT | SDMMC host model `esp-periph/src/sdmmc.rs`; S31 IDMAC proof + S3 browser cell (FEATURES SD). Empty-slot timeout behaviour is the model's no-card state. |
| MIPI-DSI P4 panel-as-part | ABSENT | No DSI model (name only in IRQ table, `esp32p4/src/periph.rs:1649`). Follow-up lane. |
| PPA+JPEG P4/S31 (jpeg YUV420 decode unsupported upstream) | PARTIAL | PPA PRESENT (`esp-periph/src/ppa.rs`); JPEG codec ABSENT (grep jpeg 0 hits in esp-periph/esp32p4). |
| ESP-Hosted slave C5 (`--hosted bridge:slave`) | PARTIAL | SDIO slave core mounted on C5 (`esp32c5/src/sdio.rs` over `esp-periph/src/sdio.rs`); the ESP-Hosted protocol/bridge transport is guest+front-end territory, no `--hosted` flag here. |
| EN pin part/control/browser reset | PARTIAL | Engine reset exists at machine/WASM level; a runtime EN-pin control surface (CLI control channel / browser part) is front-end lane. |
| run_until browser + cycles() dual-core truth | PRESENT | WASM `cycles()` (`wasm/src/machine.rs:102,183`); run-until-cycle plumbing in machine/network (`wasm/src/network.rs:119`). |
| Panic reports browser (faulted/fault_report/set_panic_intercept) | PARTIAL | Run outcomes surface as error codes (`wasm/src/lib.rs:561`); no `fault_report`/`set_panic_intercept` export (grep 0). Dedup of pristine faulting ELFs is FEATURES limitation #17's open browser cell, not engine code. |
| SPI >32KiB segmented flush IDF6.2 | PARTIAL | GP-SPI DMA staging is descriptor-length driven (`esp-periph/src/gpspi.rs:155`); classic slave DMA caps at 64 KiB (FEATURES #21). No >32 KiB segment-flush-specific evidence found; guest drivers segment themselves. |
| Idle-block zero cost + MCPWM gen idle cost + MCPWM callback delivery | PARTIAL | Idle skip is deadline-driven (no per-cycle idle work in the machine loop by construction); MCPWM ETM counters drain per dispatch (callback-equivalent delivery inside `etm_dispatch`). The specific perf regressions upstream fixed have no counterpart measurement here — profiling numbers for this lane's items are recorded per implemented row. |
| FPU C++ ctor panic S3 GH60 | PARTIAL | LX7 FPU modelled with dedicated tests (FEATURES Cores/FPU); the ctor-panic symptom was upstream's FPU-state bug — no equivalent failure reproduced here. Unverified beyond model presence. |
| Undriven pull-down input reads LOW all chips | PRESENT | `esp-periph/src/gpio.rs:209` passive-level compose: pull-down without pull-up/external drive resolves LOW (`resolve()`), with the simultaneous-pulls-retain-HIGH choice documented at `:208`. |
| I2S WS flood gating GH52 | PARTIAL | No WS-flood-specific gating found in `esp-periph/src/i2s.rs` audit (grep flood 0). Unverified; likely moot where WS is generated by the modelled clock dividers rather than host edges. |
| P4 pre-v3 silicon rev0 lock illegal-insn | PRESENT | Rev-gated image check `esp32p4/src/soc.rs:44` (rev<3 model rejects rev≥3 images and vice versa, tests `:542`); rev0 ROM executes natively, so its illegal-instruction locks fault as on silicon. |
| Nested high-priority interrupts S3 | PRESENT | Xtensa PIE delivery picks highest-priority unmasked (`xtensa-lx7/src/exec.rs:55`); PS nesting modelled in core state. |
| Systimer alarm ≤1 tick late GH50 | PRESENT | Fires at first tick with `now >= target` (`esp-periph/src/systimer.rs:42`) and `next_deadline` wakes the core at the exact tick count (`:99`), so lateness is bounded by device-tick granularity, not a full tick period beyond target. |

## 1.0.0

| Item | Verdict | Evidence / note |
|---|---|---|
| DMA completion/descriptor-handback chain fixes all chips | PRESENT | GDMA models + per-chip suites (FEATURES DMA mentions; completion interrupts in `esp-periph/src/gdma.rs`). No specific upstream bug reproduced. |
| SHA/AES DMA channel-id confusion P4/S31 | PRESENT | S31 bus test: AES OUT channel untouched by SHA (`esp32s31/src/bus.rs:2654`); channel-id separation is structural in the models. |
| ESP-TEE pending DMA IRQ C6/H2 | PARTIAL | DMA IRQ machinery modelled; ESP-TEE itself is guest firmware (IDF esp_tee examples run as guest code). No engine TEE-isolation fault semantics beyond APM models on S31. |
| Flash ≥8MiB ROM-driver write offset GH42 | PRESENT | 4-byte-address opcodes decoded (`esp-periph/src/spi_mem.rs:373` 0x13; PP4B/SE4B past-16MiB tests `:658`). |
| Second-core ROM boot stack S3/P4/S31 | PRESENT | CPU boot ✅ all chips (FEATURES matrix); dual-core boot proofs pass natively. |
| Edge IRQ semantics C3/C6/H2; CLIC edge/level C5/P4/S31 | PRESENT | PLIC-style delivery C3/C6 (`esp32c6` intc) + standard CLIC `esp-periph/src/clic.rs` on C5 (FEATURES Interrupt routing, CLIC delivery PASS). |
| CSR-trap semantics C5/P4/S31; S31 panic exception names | PRESENT | `riscv-rv32` semantics suite (reserved insn/CSR traps, `tests/semantics.rs:179,245`); S31 panic naming is guest-ROM-side. |
| RTC/clocks at firmware clock (bootloader/DFS cases) | PARTIAL | Per-chip clock trees modelled; C5 PCR is a partial model (FEATURES C5 paragraph, C5-DELTA.md), S31 has startup_clocks. DFS-rate tracking not systematically verified. |
| Systimer fractional-tick alarm | PRESENT | Delivered-tick accounting with remainder (e.g. `esp32c6/src/periph.rs` tick comment "a slow clock never drifts"); systimer tick() takes whole ticks from that accounting (`esp-periph/src/systimer.rs:25`). |
| SPI wire-time + S3 SPI3 model | PARTIAL | S3 SPI3 mounted (`esp32s3/src/periph.rs:310`); wire-time pacing exists only for SD/SPI-timing flags (`--sd-timing`, `--spi2-timing` in CLI Opts), not general SPI. |
| I2C NACK completes + `--i2c-dev` EEPROM override | PARTIAL | NACK completes: `resp_rec`/nack status in `esp-periph/src/i2c.rs:122`. `--i2c-dev` CLI flag ABSENT (grep cli 0); EEPROM-style devices come from bridge regfiles instead. Follow-up (small CLI surface, see ranked lanes). |
| GPIO matrix >31 S3/P4/S31 + pad counts/unbonded reads | PRESENT | 64-pin storage with per-chip valid masks (`esp-periph/src/gpio.rs:105` func arrays sized 256/64); S31 bonded-pin readback noted in FEATURES GPIO. |
| `--rmt-loopback` survives reset | ABSENT | No `--rmt-loopback` flag (grep cli 0). TX→RX internal wiring convenience; RMT RX itself is modelled (guest can wire TX pin to RX pin via matrix/board). Follow-up (small). |
| `--elf` stripped ELF accepted | PARTIAL | `--elf` symbols load via `esp_soc::elf::parse` (`cli/src/lib.rs:1412`); a stripped ELF parses to no symbols rather than erroring the run. Upstream's descriptor-matched stripped-ELF recognition (with warning) is not implemented. |
| `--skip-rom` MMU page from app desc S31/C6/H2 | PARTIAL | No `--skip-rom`: this engine always executes the mask ROM (by design, FEATURES "starts the way a real chip does"). The MMU-page-from-app-descriptor behaviour is therefore N/A here; the flag itself would be a boot-mode addition. |
| Hardware breakpoints/watchpoints stopchip | PRESENT | Observer breakpoints/watchpoints (`esp-soc/src/observers/breakpoints.rs:7`) + CLI `--break/--watch` (Opts breaks/watch) + S3 machine tests (`esp32s3/tests/machine.rs:635`). Semantics differ from QEMU stopchip (ours pause the machine) — guest-visible stop behaviour is the point. |
| `--timeout` parses 6.5s/500ms, rejects garbage | PRESENT | `cli/src/lib.rs:82` duration() + test `cli/src/tests.rs:566` timeout_durations_and_inject_escapes_parse_as_documented. |
| Intel HEX firmware input | **IMPLEMENTED** | Was ABSENT (no ihex handling in the flash loader). Now: `esp_soc::load::flash_bytes` detects Intel HEX from the contents (first non-blank byte `:`), verifies record checksums, places types 00/02/04 over an 0xFF image, stops at EOF, and refuses records past the 128 MiB ceiling before allocating; raw images pass through. Wired into `LoadKind::Flash` (native + WASM) and CLI `--flash-image` (upstream: `--firmware` raw or `esptool merge-bin --format hex`, `docs/guides/CLI.md`). Pre-fix FAIL: `error[E0425]: cannot find function 'flash_bytes'`. Post: `cargo test -p esp-soc --lib` 649 passed (4 new HEX tests); clippy -D warnings clean on esp-soc. Profiling: RSS peak 793532 kB for the full esp-soc lib run incl. compile (user 29.17 s, test exec 1.99 s) — the parser walks the input once at load time only; no per-tick cost. Native-guest proof: the atech merged image (bootloader+ptable+app) converted to Intel HEX boots under `--flash-image` with identical instruction counts to the raw image (core0 5799088 + core1 19937916 insns, 12661 exceptions, `--max-seconds 1`). |
| `--log-file` separation | **IMPLEMENTED** | Was ABSENT (no such flag). Now: `--log-file F` appends by dup2-ing fd 2 onto F after argument validation (`redirect_stderr_to`, `cli/src/lib.rs`), so `[emu]` diagnostics land in the file while the guest console stays on stdout; usage errors (pre-redirect) stay on stderr. One documented divergence from upstream: fatal mid-run diagnostics also land in the file instead of stderr. Hermetic proof: `cli/tests/log_file.rs` (`external_log_file_redirects_diagnostics_from_stderr`, `#[ignore]`d per repo convention — needs the ROM ELF + atech fixture) run manually with `--include-ignored`: 1 passed (stderr carries no `[emu]` line, the file does). Profiling: that run's process RSS peak 597408 kB incl. build (user 14.51 s); the redirect itself is one open + dup2 at startup, zero per-tick cost. Pre-existing breakage noted, not this lane's: `cli/src/tests.rs` does not compile on this tip (`rtc_epoch`/`load_action_script` absent from lib.rs at HEAD) and cli lib clippy shows 10 pre-existing unreachable-pattern errors at `cli/src/lib.rs:486-494` with or without this change. |

## 0.51.0

| Item | Verdict | Evidence / note |
|---|---|---|
| LP core C6 `ulp_lp_core` (LP RAM 16MHz, LP UART printf, LP timer in deep sleep; LP IO/I2C not modelled) | PRESENT | `esp32c6/src/bus.rs:213` pump_lp at 16 MHz (LP_HZ `:28`), LP UART TX to console (`esp32c6/src/soc.rs:251`); integration suite `esp32c6/tests/lp_core.rs`. LP IO/I2C gaps match upstream's own unmodelled list. |
| Deep/light sleep C6 wake causes (DEEPSLEEP_RESET reason, slept-time readback) | PRESENT | `esp32c6/src/sleep.rs:107` WAKEUP_CAUSE, `:128` cause survives deep reboot test. |
| HW stack guard C3/P4/S31 | ABSENT (engine) | No stack-guard device found (grep 0). On silicon much of this is ROM/library PMP setup executing as guest code; an engine-side guard-region model is a follow-up if a guest is shown to need it. |
| GDB dual-core threads S3/P4/S31 | ABSENT | No GDB server in CLI (grep gdb cli/ 0 hits). Follow-up lane (large). |
| read-region control channel | N/A-arch | No control channel in this architecture (see SD eject row). |
| S3 16KB data-cache boot hang #32 | PRESENT | S3 boots to app in native proofs (FEATURES CPU boot ✅); approximate-cache model does not hang boot. |
| S3 ROM strcpy/strlen NUL-stop #40 | PRESENT | Mask ROM executes instruction-by-instruction natively; string ops stop at NUL as on silicon. |
| Soft-AP crawl fix #39 | PARTIAL | Perf-class upstream bug (their AP model); our Wi-Fi AP/gateway path has no equivalent known crawl. Unmeasured here. |
| `--uart-tcp` stays UART0 under USB console | PARTIAL | `--uart-tcp` bridges UART0 independently of `--console usb\|uart0\|both\|none` selection (`cli/src/lib.rs:45,1453ff`); the exact upstream interaction (USB console active ⇒ UART0 stays socket) is approximated by the console-source selection, not cycle-verified. |
| GPIO IRQ at raising write (≤256 insn delay bug; memcpy GDMA C3) | PRESENT | Dedicated IRQ-at-write tests `esp32/src/gpio_irq_tests.rs`; FEATURES GPIO section (cycle-stamped edges). |
| Self-modifying RAM code coherence (P4/S31 cache writeback+icache inv) | PARTIAL | S31 cache is write-through with no retained lines (`esp32s31/src/cache.rs:85`), coherent by construction; P4 cache fidelity not specifically verified in this pass. |
| `esp_cpu_reset` C3/C5/C6/H2; `esp_cpu_stall` P4/S31 | PARTIAL | These are guest ROM/library functions executing natively; no engine-side stall/reset semantics beyond the machine's own halt/reset paths. No failure reproduced. |
| HW loops survive preemption P4/S31 | PRESENT | HWLP state in `riscv-rv32/src/hwlp.rs` + differential block tests incl. preemption-shaped cases (`riscv-rv32/tests/blocks_differential.rs:207` hwlp_state across blocks). |
| Systimer separate units C5/C6/P4/S31 | PRESENT | Shared 2-unit model (`esp-periph/src/systimer.rs:6`) mounted per chip (P4 via its SystimerP4 wrapper, `esp32p4/src/periph.rs:1561`). |
| BLE NimBLE assert3131 S31 IDF6.1 | PARTIAL | S31 guest BLE transport is a documented unsourced seam (FEATURES S31 BLE note; `esp32s31/src/ble.rs`). The assert3131 symptom cannot occur/been shown here because the transport is host-driven only. |
| S3 edge IRQ once-per-edge | PRESENT | Edge ack on INTCLEAR (`xtensa-lx7/src/exec.rs:159` clears EDGE type) + level re-evaluation in exec `:55`. |
| C5 XTAL_48M_SEL eFuse follow (48 vs 40MHz) | PRESENT | FEATURES C5 paragraph: EFUSE_XTAL_48M_SEL seeded in the clock model. |
| CPU trap fidelity (reserved insn, CSR traps, lr/sc C3 no-A, mret U-mode, C3 User mode) | PRESENT | `riscv-rv32/tests/semantics.rs` suite (header `:3` lists ebreak/mret/RV32A/FPU-lazy cases; `:179` FS-Off illegal insn). |
| USB secondary console without primary | PARTIAL | USB-Serial/JTAG model accepts console input/output independent of UART0 (`esp-periph/src/usb_serial_jtag.rs`); CLI `--console` source selection arbitrates printing. The specific secondary-without-primary ROM-selector case is not separately proven. |

## Counts

Pre-implementation: PRESENT 58, PARTIAL 34, ABSENT 14, N/A-arch 11 (117 rows;
multi-part upstream bullets were split into rows where verdicts differ).

Post-implementation: PRESENT 58, PARTIAL 33, ABSENT 10, N/A-arch 11,
IMPLEMENTED 5 rows (UART loopback ×2 rows as one item, ETM GDMA IN_DONE
family, Intel HEX, `--log-file`).

Emu-rate (atech script1, `--max-seconds 5` = 5.0 emulated s, 319,615,977
insns both builds): baseline binary 6.59/7.99/7.85 s wall = 0.76/0.63/0.64×
realtime, RSS 27.8–28.3 MB; final binary 6.1/7.5/5.8 s wall =
0.82/0.67/0.86×, RSS 27.8–28.4 MB. Same workload (identical insn counts);
difference within sibling-load noise — no implemented item slowed the
workload (none of the four code paths is exercised by it beyond a gated
branch / startup-time parse).

## Follow-up lanes (ranked, not implemented here)

1. **Serial NAND generic attach** (1.5.0 headline): file-backed page store
   (page+spare image, create-if-absent, refuse foreign files), GD5F1GM7
   parameter set from a citable source, CS-by-pin dispatch on every chip's
   GP-SPI (driver-controlled CS only), CLI `--nand FILE,cs=PIN[,chip=NAME]`.
   Engine core exists for W25N01GV on S31-Mosaico only.
2. **Wi-Fi CSI** (`esp_wifi_set_csi`, all Wi-Fi chips): synthetic channel
   generation + replay-file delivery through the guest RX-ctrl path.
3. **S31 touch continuous scan**: FSM re-measurement + ACTIVE/INACTIVE
   interrupt cadence; needs IDF 6.1 `touch_aon_reg.h` field semantics
   (WORK_TIME/SLEEP_TIME/SCAN_CTRL) sourced on disk first; pad-touched =
   pad held low joins the existing host seam.
4. **MCPWM deadtime edges + capture (prescaler)**: edge-delay application
   in the generator snapshot (or a pin-edge waveform output), capture
   timestamp registers; register maps sourced in IDF `mcpwm_struct.h`.
5. **SD runtime eject/insert**: needs a runtime control surface (today:
   no CLI control channel, no wasm sd_eject). Design choice first
   (stdin commands vs socket), then attach/detach on the live bus.
6. **I2C timeout firing + post-timeout failed-transfer status** (GH84):
   tick the timeout counter while a transfer is active; latch the failed
   status the IDF driver reads. Plus 30× part-speed pacing if a wire-time
   model for parts is wanted (architecture decision).
7. **P4 media blocks**: MIPI CSI receiver + SCCB sensor probe + ISP,
   H.264 encoder, MIPI DSI, JPEG codec — each a block-sized lane; PPA is
   the only one present today.
8. **CLI conveniences**: `--i2c-dev` EEPROM override, `--rmt-loopback`
   (reset-surviving), GDB server (dual-core threads), `--skip-rom` boot
   mode, stripped-ELF descriptor matching for `--elf`.
9. **UART residuals**: XON/XOFF, RTS/CTS flow gating (incl. loopback
   HW-flow overflow), systematic per-chip reset values.
10. **SM2 ECC curve** for C5/S31: source the sm2p256v1 parameters and the
    ECC_MULT key-length encoding from a citable header first.
11. **Dedicated GPIO** block on S3/P4 (register map in IDF
    `gpio_dedicated_reg.h`), **HW stack guard** engine regions.
12. **ADC S31 pattern-bit codes vs IDF 6.1** (GH82): re-verify the item
    layout when an IDF 6.1 header tree is on disk; same tree unblocks (3).
13. **Sleep × run_until GPIO-wake stop** (GH90) and **PSRAM+PM watchdog**
    interaction tests: write the failing native proofs first; both may
    already pass.
