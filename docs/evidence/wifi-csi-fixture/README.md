# Wi-Fi CSI fixture — engine lane receipt (2026-12-16)

`esp_wifi_set_csi` / Wi-Fi CSI delivery (esp-emulator parity, the 1.4.0
`esp_wifi_set_csi` row and the 1.2.0 "Wi-Fi CSI C3/C5/C6/S3 (not S31)" row in
`docs/evidence/esp-emulator-parity-engine/README.md`): **IMPLEMENTED** for
ESP32, ESP32-S3, ESP32-C3, ESP32-C6, ESP32-C5 and ESP32-C61, native-proven per
chip below. ESP32-S31 and ESP32-H4 carry the same frame-safe encoding
hermetically (scope note below). Upstream semantics were taken from esp-emulator
1.2.0+ `docs/guides/NETWORKING.md` §Wi-Fi CSI and `docs/guides/CLI.md`
(checked 2026-12-16): synthetic flat channel by default (HT20's 64 subcarriers,
128 bytes of int8 (imaginary, real) pairs of (0, 32), RSSI -30 dBm, noise
-95 dBm); `--csi-replay FILE` records as `RSSI NOISE_FLOOR HEX` lines, one per
received frame, `#` comments; `--csi-replay-loop` restarts the recording; an
exhausted recording carries no CSI; a frame is never cut short to carry CSI.

## Mechanism (how the stock guest receives CSI in this engine)

No firmware change and no symbol hooks. The closed guest Wi-Fi library
(`libpp.a`/`libnet80211.a`, IDF v5.5.4) stores the CSI callback in its own
`.bss` (`g_wdev_csi_rx`/`g_wdev_csi_rx_ctx`, set by `wdev_set_csi_rx_cb`) and
its RX path (`wDev_ProcessRxSucData` → `wdev_csi_rx_process`) calls it whenever
the received frame's buffer carries a channel-estimate dump whose length field
is non-zero. The hardware side of that contract is therefore the engine's job:
place the dump behind the RX control header, set the length field, and report
the frame exactly where the library's `get_sublen_offset` /
`wdev_csi_len_align` computes it. The engine learns that the guest wants CSI
from the same register the silicon MAC would be programmed through:

- `esp_wifi_set_csi(true)` (IDF v5.5.4
  `components/esp_wifi/include/esp_wifi.h:1292`, callback type at `:1238`,
  config at `:1266`) reaches `hal_mac_set_csi`, which sets **bit 23** of one
  MAC register — C6/C5/C61: MAC+0x98 (`0x600a4098`, loaded with `lui 0x800`,
  i.e. 0x800 << 12); S3/C3: MAC+0x9c (`0x6003309c`, S3 by `slli 23`, C3 by
  `lui 0x800`); classic ESP32: `0x3ff7309c` bit 23. `hal_mac_set_csi_filter`
  writes the same bit from a config's first field on the HE chips.
  `WifiMac::csi_enabled()` in each chip's MAC model reads that bit
  (shared S3/C3 model: `esp-soc/src/wifi/mac.rs`).
- The dump sits between the fixed RX control words and the sig_len word, the
  slot each library reads:
  - C6: 84 fixed bytes, dump length in bytes 33..34 bits 9:0
    (`get_sublen_offset`, C6 `libpp.a` `wdev.o`), frame at 84 + aligned length
    + 8. Byte 39's low nibble carries the HT reception format the library's
    CSI gate reads; the record's RSSI/noise replace the header's.
  - C5/C61: 56 fixed bytes; the dump length in bytes 38..39 with byte 37's
    high nibble as the `wDev_IndicateFrame` callback gate (the
    `get_sublen_offset` second path, gated on MAC+0x98 bit 23; the caller's
    length output is zero-initialised and only the byte-43 path sets it, so
    bytes 38..39 are both the offset length and the callback's `len`).
  - S3/C3: 44 fixed bytes, dump length in word 7 (+28) bits 17:8
    (`wdev_csi_len_align`), HT reported as `sig_mode` 1 (word 0 bits 15:14).
  - classic ESP32: 24 fixed bytes, dump length in word 5 (+20) bits 17:8, and
    the sig_len word duplicated into bits 23:12 while a dump is present —
    `wdev_csi_hw_bug_check` discards the frame as an "unknown csi bug"
    otherwise (observed live first; found by disassembling the check).
- `wifi_csi_info_t` itself (`esp_wifi_types_native.h:119-130` in IDF v5.5.4:
  `rx_ctrl`, `mac`, `dmac`, `first_word_invalid`, `buf`, `len`, `hdr`,
  `payload`, `payload_len`, `rx_seq`) is filled by the stock library from the
  receive buffer the engine writes, which is why the A/B bit-23 mistake showed
  up as "APIs ESP_OK, association fine, callback never fires" rather than a
  crash: with the enable bit misread, no dump was placed at all.
- Records come from `esp_soc::wifi::csi` (`StationLink::take_csi`): synthetic
  by default; `--csi-replay` loads a recording through `SocBus`
  (`set_wifi_csi_replay`, after `attach_wifi`). A record that does not fit
  beside its frame is not consumed; the frame goes in bare, byte-identical to
  CSI-off behaviour, and consumes no guest instructions beyond the engine's
  own bookkeeping.

## Per-chip scope

| Chip | Dump placement | Enable bit read by | Native guest proof |
|---|---|---|---|
| ESP32-C6 | byte 33..34 len, HT in byte 39 | MAC+0x98 bit 23 (`esp32c6/src/wifi.rs`) | yes (below) |
| ESP32-C5 | bytes 38..39 len, byte 37 gate | MAC+0x98 bit 23 (`esp32c5/src/wifi.rs`) | yes |
| ESP32-C61 | as C5 (libpp instruction-identical here) | MAC+0x98 bit 23 | yes |
| ESP32-S3 | word 7 bits 17:8 | MAC+0x9c bit 23 (shared model) | yes |
| ESP32-C3 | word 7 bits 17:8 | MAC+0x9c bit 23 (shared model) | yes |
| ESP32 (classic) | word 5 bits 17:8, duplicated sig_len | 0x3ff7309c bit 23 | yes |
| ESP32-S31 | byte-43 form, capped 128 B | MAC+0x98 bit 23 (assumed) | **no** — no IDF 5.5.4 S31 target on disk; see below |
| ESP32-H4 | byte-43 form, capped 128 B | MAC+0x98 bit 23 (assumed) | no (no SocBus `attach_wifi`; not in parity scope) |

S31/H4 note (honest scope limit): both use the byte-43 encoding only
(byte 43 bit 7 set, low 7 bits the length, byte 42 bit 5 the eighth bit for
128). That is the form every reading of this family's
`get_sublen_offset` agrees on for locating the frame, so a guest library that
wants the bytes-38..39 form still finds its frames and simply never gets a
callback — unlike the double-encoding alternative, which would mislocate
frames and break association. The S31's IDF 6.x guest library is not on disk
in this workspace, so neither its enable register nor its callback gate could
be verified; upstream esp-emulator likewise excludes S31. If an IDF 6.1/6.2
tree lands, re-check `hal_mac_set_csi` and the `wDev_IndicateFrame` gate for
S31 and, if it matches C5, switch S31 to the bytes-38..39 form.

## Native guest proof (verbatim)

Fixture: `tools/wifi-csi` (stock IDF station: `esp_wifi_set_csi_rx_cb` +
`esp_wifi_set_csi_config` + `esp_wifi_set_csi(true)` before connect, prints
`CSI n=…` per callback and `CSI-OK` at n=3), built per chip by
`tools/build-wifi-csi.sh <chip>` (IDF v5.5.4, commit
735507283d5b2f9fb363a1901172dbd9e847945d). Boot commands used
`--wifi ssid=esp32sim --console both --exit-on CSI-OK --max-seconds 30` with
the per-chip binary (`esp32sim-c6`, `esp32sim-c3`, `esp32sim-c5`, generic
`esp32sim --chip esp32s3|esp32|esp32c61`), plus `--boot rom` on S3/classic/C61
and `--rom esp32c5_rev100_rom.elf` on C5 (its rev0 ROM illegal-instructions
the rev1.0 image). Every chip printed the setup line and three callbacks,
e.g. C6:

```text
CSI-SETUP cb=0 cfg=0 en=0
I (133) wifi-csi-fixture: CSI-SETUP cb=0 cfg=0 en=0
CSI n=1 len=128 rssi=-30 mac=02:53 first=00 20 00 20
CSI n=2 len=128 rssi=-30 mac=02:53 first=00 20 00 20
CSI n=3 len=128 rssi=-30 mac=02:53 first=00 20 00 20
CSI-OK count=3
```

The same three callback lines (len=128, rssi=-30, first bytes `00 20 00 20`)
were captured on S3 (t=0.173s), C3 (0.197s), classic ESP32 (0.293s, uart0),
C5 (0.300s) and C61 (0.229s). RISC-V stop lines report `0 exceptions`;
Xtensa stop lines count interrupts as exceptions (17,395 on S3, 16,533 on
classic — the same accounting as the CSI-free control boots, no panic).
Replay proof on C6 with a two-record file
(`-42 -95 0a1f0b1e` / `-43 -94 1122334455667788`) and `--csi-replay-loop`:

```text
[emu] CSI replay: 2 records from …/test-replay.csi (looping)
CSI n=1 len=4 rssi=-42 mac=02:53 first=0a 1f 0b 1e
CSI n=2 len=8 rssi=-43 mac=02:53 first=11 22 33 44
CSI n=3 len=4 rssi=-42 mac=02:53 first=0a 1f 0b 1e
CSI-OK count=3
```

(n=3 is the loop wrap.)

Merged-image SHA-256 (app / merged), rebuildable with
`tools/build-wifi-csi.sh <chip>`:

- esp32: `c250f3957e793bc16b5fa930c74bdb8bc0eb68b2631e3c21e6039ecb10a2e5a0` /
  `e5ab0979b3b6de64cd8f5b6b931c289275b17f4374fe82801e5524699c0ed19b`
- esp32s3: `a16d2f595316bc874476b18d127bee6cf20499333428b94f2586d52d077d2d31` /
  `0197e32c3257144283d5957da9088d62e4b3cb41e15ef6853519004083debe63`
- esp32c3: `566fedbbdf26ca80488affe41ace11c874191dc3f4eaa10b303373382c205b04` /
  `34c872848fce02f359e3ef05b35c80b1e0cc46032fc6d637b60e1015efc15cd1`
- esp32c6: `845eb7373ffbf7fcc6e899c26bf849bec7926cb20801aab3c9e073a742f10638` /
  `5a5bf3893320f8432c83904fc703610e44cef2ea3727c1b5df5fa46d528d960a`
- esp32c5: `9ceef42b5bda69858e9576b9a10e2df2adf6f7794b3b2a3bf6dcf68fc54ca54a` /
  `be2eeb951789780909b562e848bd0ab7b5fc330c67c8a0b149daafa182d67af0`
- esp32c61: `a53bbd6208c4fec83d813d560705a8efc8f840c1d0ea83c4a7bd5018e9924769` /
  `f2b8411849973185195af9d8f0295690ae2bc25f64cba416aad76323f6bd9124`

Two live bugs were found and fixed by this proof, both recorded in their
commits: (1) the enable bit is 23, not 11 — `lui 0x800` is 0x800 << 12, and
the first native boot showed the guest setting bit 23 of MAC+0x98
(`0x08800101`) while the model read bit 11, so no dump was ever placed;
(2) classic frames were discarded by `wdev_csi_hw_bug_check`
("unknown csi bug!") until the sig_len duplication above.

## Disabled-path regression (CSI never enabled by the guest)

The committed C6 Wi-Fi station (`web/wasm/fw/public/c6-wifi_station.bin`,
which never calls the CSI APIs) booted for 14 emulated seconds with the
golden harness's exact arguments (`--rom …/esp32c6_rev0_rom.elf --boot rom
--flash-mb 4 --console usb --no-dump --net none`): md-tip (adf8cd26) and
this branch's binaries produced **byte-identical guest consoles** and the
identical stop/report lines:

```text
[emu] stop: Halted — 2240000000 insns … 0 exceptions, 2363 interrupts
[emu] wifi: 46 frames sent by the station, 165 received (0 dropped: no descriptor); AP: 136 beacons, 17 probe responses, 14 data frames from the station, state Associated
[emu] net: 1 DHCP leases, 1 ARP replies, 0 DNS answers, 0 NTP answers, 0 TCP refused, 5 pings, 0 frames ignored
```

2240000000 insns matches `tests/golden/wifi-station-c6.insns`. The golden
report's 2359 interrupts (and a PHY-calibration console line) differ on
**both** binaries with the locally installed `esp-rom-elfs/20260528` ROM —
a pre-existing ROM-version environmental delta, present at md tip before
this lane, not a CSI change (the divergence is at 94 ms of PHY calibration,
before the first RX delivery).

## Hermetic tests and gates

- `esp-soc/src/wifi/csi.rs`: synthetic determinism/length, replay parsing
  (comments, malformed-line refusals), walk/stop/loop, oversized-record
  non-consumption. `esp-soc/src/wifi/mac.rs`: enable-bit read.
  `esp32c6/tests/wifi.rs`: synthetic placement + replay substitution/exhaustion
  (assignment: enable via the bus write `hal_mac_set_csi` makes).
  `esp32/src/wifi.rs`: classic placement, duplicated sig_len, enable/clear.
- Runs (isolated worktree target, `CARGO_BUILD_JOBS=2`, memory-gated):
  `esp-soc --lib` 659 passed; `esp32 --lib` 345 passed; `esp32c6 --test wifi`
  9, `esp32c5 --test wifi` 6, `esp32c61 --test wifi` 9, `esp32c3 --test wifi`
  10 passed; `esp32s3 --lib wifi` 3 passed (filtered), `esp32s31 --lib wifi`
  6 passed (filtered).
- Clippy `-D warnings --all-targets` clean on esp-soc, esp32, esp32c3,
  esp32c5, esp32c6, esp32c61, esp32s3, esp32s31, esp32h4. The CLI lib keeps
  its 10 pre-existing unreachable-pattern errors at md tip (verified
  unchanged: no error mentions the new CSI lines).
- Profiling note: with the enable bit clear the delivery path adds one
  register read and a length computation per frame; the A/B above shows no
  guest-visible change (identical consoles/insns). Memory gates were polled
  per the lane rule (>= 4096 MiB available ×2, PSI full avg10 ≤ 2); sibling
  lanes caused mid-lane dips (available fell to ~0.2 GiB with PSI full ≈ 33
  once, during which no cargo ran), and load1 reached ~18 under sibling
  builds — reported, not gated, per the corrected rule.

## FE follow-up recipe (browser)

No new WASM exports are needed for the synthetic channel: it is the
StationLink default, the guest enables it through its own register writes,
and the browser's existing `--wifi` attach path (`attach_wifi` →
`SocBus::attach_wifi`) already puts the link on the air. A browser cell that
boots `tools/wifi-csi` (or ESPectre) against the virtual AP should see the
callbacks with no FE change. Only replay in the browser would need a new
export mirroring `SocBus::set_wifi_csi_replay` (records + loop flag) if the
FE lane wants it; the engine side is ready.
