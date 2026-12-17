# C6 Zigbee association: the plain ACK pending bit comes from PENDING_CFG

**Question.** In the two-instance C6 relay (HA_on_off_switch coordinator +
HA_on_off_light end-device, native and in-browser), frames flow both ways
but the end-device never joins: steering fails repeatedly, no association.
Why?

**Answer.** For a plain (version 0/1) auto-ACK, hardware sets the
frame-pending bit from the `PENDING_CFG.pending` register (0x6c bit 0),
which the driver's RX_DONE ISR programs inside the 192 µs turnaround via
`ieee802154_ack_config_pending_bit`. The model built the ACK frame without
that bit, so association data-requests never reported pending data and the
join stalled. The fix applies the register bit at ACK start for non-guest
plain v0/v1 ACKs (`esp32c6/src/radio.rs`); version 2 ACKs are untouched —
the guest generates those and carries its own pending bit.

## Silicon behaviour (IDF 5.5.4, esp32c6)

- `components/ieee802154/driver/esp_ieee802154_ack.c:125`
  `ieee802154_ack_config_pending_bit` — decides the pending bit for the
  received frame; line 139: "Only set the HW pending bit for the frames
  with version 0b00 or 0b01."
- `components/ieee802154/driver/esp_ieee802154_dev.c:524-531` — RX_DONE:
  ack-required + version ≤ 1 + auto-ack → compute pending
  (`ieee802154_ack_config_pending_bit`, line 528) → `STATE_TX_ACK`. The
  computed bit lands in the hardware register the ACK generator consults.
- `components/soc/esp32c6/register/soc/ieee802154_struct.h:154-159` —
  `pending_cfg` at 0x6c: `pending: 1` (bit 0), reserved 15, then
  `pending_timeout: 16` (bits 16-31).

## Fix and unit proof

- `esp32c6/src/radio.rs`: at ACK start, for a non-guest plain ACK
  (FCF type ACK, version ≤ 1), set FCF byte 0 bit 4 from
  `ram.read(0x6c) & 1`.
- `esp32c6/tests/radio_thread.rs::radio_thread_plain_ack_pending_bit_comes_from_pending_cfg`.
- Verified 2026-12-17: `cargo test -p esp32c6 --test radio_thread`
  (26 passed); `cargo clippy -p esp32c6 --all-targets -- -D warnings`
  clean. Bridge rebuilt: `wasm/esp32sim-bridge.wasm` 10,353,830 B,
  sha256 `bfc7817eda7d21e665bd55c69b2d7704487c4bc1b5ff8a05afa0b75e39e0c70e`
  (repin-31 on the FE side).

## Native two-instance proof

Clean HA_on_off_light ED fixture (IDF v5.5.4 `examples/zigbee/light_sample`,
`ZB_ED_ROLE`; merged 570,144 B, sha256
`703a3dd748a66d585f5fdcaa8549fb69c2f956901737693172b1ae31182e1be9`) against
the stocked coordinator (`esp32sc-c6-zigbee-switch.bin`, sha256
`da14c0d9a9f09cc6a6832e09cebea6318bb41a6a4256691814f07b94bd710d08`), relayed
frame-for-frame, GPIO9 pressed via the bridge after bind:

```
BOUND at guest 6.103
JOINED at guest 6.14
PRESS pin9 low at 7.104
RELEASE pin9 at 7.255
TOGGLE SEEN at guest 7.271
```

Switch serial: `Send 'on_off toggle' command` I (7321) — 66 ms after
release; light: `Light sets to On`. Slice sensitivity (the relay quantum
matters): joins at 32k-cycle (0.2 ms) and 64k-cycle (0.4 ms) slices,
fails at 1M-cycle (6.25 ms) slices — the ACK turnaround cannot survive a
6 ms relay hop, which is why the browser cell needs the FE fine-quantum
lockstep (`radioQuantumMs` attr, 0.2 ms).

## Browser proof (FE thread-transit Zigbee leg, 2026-12-17)

`tests/e2e/esp32sim-thread-transit.spec.js` (TRANSIT_ONLY=zigbee), bridge
pin `bfc7817e…`, both boards `radioQuantumMs: 0.2`, BOOT button behind an
external 10k pull-up (measured necessity: without it the host solver holds
GPIO9 LOW from boot — 429k `setGpioInput(9,false)` calls before the press —
and the press makes no edge; the engine ignores the guest's internal
pull-up), press → brief hold → release → wait (the toggle lands after
release, as natively). Verbatim merged-stream lines (tap duplication
removed):

```
I (251) ESP_ZB_ON_OFF_SWITCH: Formed network successfully (Extended PAN ID: 02:00:00:ff:fe:00:00:01, PAN ID: 0x4b54, Channel:13, ...
I (6111) ESP_ZB_ON_OFF_SWITCH: New device commissioned or rejoined (short: 0xdbdf)
I (6131) ESP_ZB_ON_OFF_SWITCH: Bound successfully!
I (6173) ESP_ZB_ON_OFF_LIGHT: Joined network successfully (Extended PAN ID: 02:00:00:ff:fe:00:00:01, PAN ID: 0x4b54, Channel:13, Short Address: 0xdbdf)
I (6711) ESP_ZB_ON_OFF_SWITCH: Send 'on_off toggle' command
I (6703) ESP_ZB_ON_OFF_LIGHT: Light sets to On
```

## Limitations

- The pending-bit fix covers the plain auto-ACK path only; the version-2
  enhanced-ACK pending bit is guest-generated and was already modelled.
- Browser association additionally depends on the FE relay quantum
  (0.2 ms attr) — a host-side scheduling property, not engine behaviour;
  at the default 8 ms lockstep quantum the same firmware does not join in
  the browser (native 1M-cycle slice failure above).
- Full-workspace release tests and the wasm32 clippy step run in CI
  (`.github/workflows/ci.yml`); locally re-verified for this change:
  esp32c6 radio_thread tests + clippy (above), cli lib tests after the
  `--rtc-epoch` wiring fix (separate commit).
