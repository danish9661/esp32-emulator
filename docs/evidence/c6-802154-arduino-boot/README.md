# C6 Arduino esp_ieee802154 boot check (virt-2 item 4)

Question: the virt-2 browser cell (`esp32-virt-154.spec.js`, two C6 boards,
raw `esp_ieee802154` TX/RX sketches) reported the guest boot-looping before
`setup()` printed, while the backend compiled the sketch fine. Is the loop
in the md-tip engine's C6 radio/MAC init path?

## Sketches

The exact `TX_CODE` / `RX_CODE` from the FE spec, compiled locally with
arduino-cli 1.5.1 against esp32:esp32 core 3.3.10, FQBN
`esp32:esp32:esp32c6`: TX enables the radio, sets channel 11, PAN/short
address, then transmits a 15-byte PSDU every 2 s; RX enables, sets channel
11 + promiscuous, arms receive.

Artifact hashes (sha256 of the local builds):

- TX app bin `b81f52b6…79b7dc`, TX elf `1f011223…4c9124`
- RX app bin `0c414ae8…f6039d`, RX elf `83a8b382…c9a086`

## Commands (native, md branch tip + items 1/3/5 commits)

```
arduino-cli compile --fqbn esp32:esp32:esp32c6 --output-dir <build> <sketch>
CARGO_TARGET_DIR=<target> CARGO_BUILD_JOBS=2 cargo build -p esp32sim --bin esp32sim-c6
ESP32SIM_ROM_DIR=<roms> esp32sim-c6 --boot rom --rom <roms>/esp32c6_rev0_rom.elf \
  --bootloader <build>/sketch.ino.bootloader.bin \
  --ptable <build>/sketch.ino.partitions.bin \
  --app <build>/sketch.ino.bin --elf <build>/sketch.ino.elf \
  --max-seconds <15..25> --console uart0
```

## Outcomes

TX (25 emulated seconds): `rst:0x1 (POWERON)` once, no reset loop,
`RADIO_TX_READY`, `R154_EN:1`, `R154_CH:1`, `RADIO_TX_ARMED`, then
`R154_TX:1` repeating. RX (15 s): `RADIO_RX_READY`, `R154_EN:1`,
`R154_CH:1`, `R154_RX_ARM:1`. No boot-loop on either board at md tip.

Regression suites at the same tip: `esp32c6` `radio_thread` 25/25 and
`zigbee_frame` 2/2 pass.

## Audit notes (why nothing was changed)

- The IDF C6 clock-enable sequence (`ieee802154_clock_enable`:
  MODEM_SYSCON `clk_conf` ZB bits + `clk_conf1` FE/BT bits, MODEM_LPCON
  coex bit, all read-modify-write sets with no ready poll) runs against an
  unmounted MODEM_SYSCON block in the engine (reads 0, writes dropped).
  That loses the RMW bits but cannot hang the guest, and the native runs
  above confirm enable/transmit complete.
- The C6 `Ieee802154` MAC model itself is exercised by the Contiki/OT
  native images (`radio_thread` suite) and now by both Arduino sketches.

## Verdict

BLOCKED at md tip: not reproduced. Remaining suspects are outside this
tree's recorded build: the virt-2 browser pin
(`esp32sim-bridge.wasm` md5 `d806789b…`) is not the build recorded in
`wasm/openhw-bridge-exports.json` (md5 `cfdae5f0…`, the virt-4/main pin),
and the browser cell additionally exercises the dual-instance thread-room
pump. Re-run `esp32-virt-154.spec.js` at the repin (exports lineage +
items 1/3/5); if the loop persists there, capture the guest reset reason /
first faulting PC from the worker log to pinpoint the diverging path.
