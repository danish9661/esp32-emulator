# Thread / 802.15.4 / Zigbee guide

There is **no Thread-specific CLI flag**: Thread and Zigbee are guest firmware behavior running on
the modelled IEEE 802.15.4 radio. You boot the firmware normally on a chip with that radio and use
the radio debug area or the Cooja lock-step mode when you need host integration. What is modelled
per chip is tracked in [../../FEATURES.md](../../FEATURES.md); this page only lists the paths that
exist in this tree today and the exact commands the repo itself records.

## Which chips

Per the FEATURES.md support matrix, 802.15.4/Thread/Zigbee radio support is present on:

- **ESP32-C6** — the proven native path (below); also the Cooja external-mote target.
- **ESP32-C5** — C6-clone radio (5 GHz Wi-Fi plus 802.15.4).
- **ESP32-H2** — 802.15.4 + BLE only, no Wi-Fi (Wi-Fi flags are refused by the parser).
- **ESP32-S31** — 802.15.4 radio at its own base; Thread/Zigbee cells are still ⏳ in FEATURES.md.

Classic ESP32, S3, C3, P4 and the preview H21/H4 do not have this radio path (the parser does not
provide one).

## Run real OpenThread CLI firmware on the C6

`examples/thread-ot/` is the in-repo proof recipe (read its README for the exact ESP-IDF v5.5.4
build and the historical proof record). The OT CLI firmware binaries are **not committed**; build
them from ESP-IDF (`examples/openthread/ot_cli`, target `esp32c6`). Then:

```sh
examples/thread-ot/run-ot-cli.sh <idf-build-dir> 90 .tmp-vitest/ot-leader.log
```

or the equivalent invocation the script generates:

```sh
target/release/esp32sim-c6 --boot rom \
  --rom "$ESP32SIM_ROM_DIR/esp32c6_rev0_rom.elf" \
  --bootloader <idf-build-dir>/bootloader/bootloader.bin \
  --ptable <idf-build-dir>/partition_table/partition-table.bin \
  --app <idf-build-dir>/esp_ot_cli.bin \
  --elf <idf-build-dir>/esp_ot_cli.elf \
  --script <ot-actions.txt> \
  --max-seconds 90 --debug ieee802154 --log-periph --console uart0
```

The scripted UART lines are the OT CLI sequence: `ot factoryreset`, `ot dataset init new`,
`ot dataset commit active`, `ot ifconfig up`, `ot thread start`, then `ot state` / `ot ipaddr`.
The README records a single node reaching **Leader** and the expected addresses; a two-node attach
proof used an external (non-committed) Rust harness putting two `Machine`s on one medium — there is
no committed multi-node CLI command today.

`--debug ieee802154` narrates radio commands, events and DMA (the radio's `dbg` switch in
`esp32c6/src/radio.rs`); `--log-periph` reports first touches of unmodelled radio offsets.

## Zigbee

Zigbee rides the same radio. The native frame-transit proof is
`esp32c6/tests/zigbee_frame.rs` (run with `cargo test -p esp32c6 --release zigbee_frame`); APS/ZCL
behavior is guest firmware. FEATURES.md records a browser multi-node Zigbee transit proof
(coordinator + light, GPIO-bound) through the frontend's radio relay.

## Cooja-NG external mote (C6 only)

For the Contiki/Cooja ecosystem, the C6 can run as a Cooja-NG external mote over NDJSON on
stdin/stdout:

```sh
target/release/esp32sim-c6 --chip c6 --cooja \
  --boot rom --max-seconds 60 \
  --bootloader … --ptable … --app …
```

Cooja flags (all verified in the parser):

- `--cooja` — enable the protocol; the run requires `--max-seconds` (not `--max-insns`) and is
  C6-only.
- `--cooja-slice-us N` — lock-step slice (default 100 µs).
- `--cooja-verbose` — narrate the exchange on stderr.
- `--cooja-rx-timing start|end` — whether an `rx` timestamp marks frame start (default) or end.

`--exit-on`, `--timeout`, `--inject`, `--uart-tcp` and `--uart1-tcp` are refused with `--cooja`.
Details: [../cli.md](../cli.md) "Cooja-NG lock-step" and [../esp32c6.md](../esp32c6.md).

## Browser / multi-mote relay

The WASM build exports an 802.15.4 frame relay (`esp32sim_radio154_receive`, `..._take`,
`..._ptr`, `..._len`, `..._chan`, `..._set_pending`) so a page can pump frames between C6
instances or act as a virtual node; see [BROWSER.md](BROWSER.md) and
[../wasm.md](../wasm.md) "802.15.4 frames (ESP32-C6 Thread/Contiki)". This is a page-level relay —
the native CLI has no equivalent `--radio`/`--thread` switch (there is no such flag).

## Honest limits

- The engine models the radio/MAC (enhanced ACKs, pending bit, energy detect/CCA, channel
  filtering, security offload registers); the Thread stack itself is OpenThread in the guest.
- Committed proof is strongest for a **single C6 OT node**; multi-node native orchestration is not
  shipped as a CLI subcommand.
- C5/H2/S31 radio cells are less proven than C6 — check the current status in FEATURES.md before building a workflow on them.
