# ESP32-C6 radio CCA/ED: Thread ChannelAccessFailure repeats traced and fixed

Question: the c6-thread-zigbee-boot evidence recorded repeated
`ChannelAccessFailure` on MLE multicast sends during single-node partition
formation (leader election still completed), flagging the ED branch of
`cca_busy()` (`esp32c6/src/radio.rs`) against the synthetic `level_dbm`
scene. Is the ED branch wrong, is the scene wrong, and is the PHY
calibration fallback (`chgp_cal no done`, `pll_cal exceeds 2ms` x3) a
bounded fix in the same area?

## Verdicts

| Item | Verdict |
| --- | --- |
| `cca_busy()` ED branch (`radio.rs`, `level > cca_threshold` per `ED_CFG.cca_mode`) | CORRECT as-is (no change) |
| Synthetic default scene levels | ROOT CAUSE — recalibrated (fix commit below) |
| Thread formation after fix | PASS — 0 `ChannelAccessFailure`, 0 CCA aborts, leader elected, `ot state` = `leader` x2 |
| PHY `chgp_cal` / `pll_cal` timeouts | BLOCKED — pinpointed below; not fixed (golden pins the lines, regenerating needs the owner's energy-scan firmware) |

## Reproduction (native, pre-fix)

Guest: the IDF v5.5.4 `ot_cli` build for esp32c6 staged by the
c6-thread-zigbee-boot lane (bootloader/ptable/app parts from its build dir;
merged image sha256 `7e706bca...50358c93` per that evidence), mask ROM
`esp32c6_rev0_rom.elf`, driven with the formation script (`dataset init
new` -> `commit active` -> `ifconfig up` -> `thread start` -> `ot state`
at 15 s and 25 s, `--max-seconds 35`), plus `--debug ieee802154`:

```
ChannelAccessFailure count (stdout): 11   (first at guest 6994 ms, last 28144 ms)
CCA busy aborts (stderr):            880  (80 CSMA retries per failed frame)
CCA busy lines, uniq:                carrier false, energy -51..-64 dBm, threshold -75 dBm
Role detached -> leader:             guest 12174 ms; ot state -> leader (twice)
```

A second scripted run queried the dataset after commit: `Channel: 18`
(random per `dataset init new`; deterministic for this boot sequence).

## Root cause (sourced)

- Guest programming: IDF 5.5.4 defaults are ED-only CCA at -75 dBm
  (`components/ieee802154/Kconfig`: `IEEE802154_CCA_ED` default,
  `IEEE802154_CCA_THRESHOLD` default -75; the built guest's `sdkconfig.h`
  lines 728-730 carry `CONFIG_IEEE802154_CCA_MODE 1` /
  `CONFIG_IEEE802154_CCA_THRESHOLD -75`). `ieee802154_pib_init`
  (`driver/esp_ieee802154_pib.c:43-44`) loads those into the PIB and
  `ieee802154_pib_update` (`:69-70`) writes them with
  `ieee802154_ll_set_cca_mode` / `ieee802154_ll_set_cca_threshold`
  (`components/esp_hal_ieee802154/include/hal/ieee802154_common_ll.h:347-355`,
  fields `cca_mode` bits 14-15 / `cca_threshold` bits 0-7 of `ED_CFG`
  0x54, `components/soc/esp32c6/register/soc/ieee802154_struct.h:96-108`;
  `ieee802154_ll_cca_mode_t` at `ieee802154_common_ll.h:125-132`).
  No override in the OpenThread port (`components/esp_openthread/`
  has no CCA call).
- Model: `cca_busy()` (`esp32c6/src/radio.rs:706-716` pre-fix) compares
  the scene level on the current channel against the int8 threshold,
  exactly the Kconfig semantics ("busy if the detected energy exceeds
  this threshold"). The trace proves the inputs: carrier false every
  time, energy -51..-64 dBm, threshold -75. The branch is right.
- Scene: initial levels (`radio.rs:577-578` pre-fix) put 13 of 16
  channels above -75 dBm (channel 18 at -45 dBm), and `scene_step`
  re-targets one WiFi network every 2.5 s to a peak of -44..-71 dBm
  with tails -6/0/-2/-9 dB — a centre WiFi-overlap channel (peak or
  peak-2) can never fall to -75 dBm, so ED CCA there is busy forever.
  The scene was built as the energy-scanner picture and only later
  became the CCA energy source (commit `7b788772`); as a default
  environment it is permanently hostile on most channels.

## Fix

Recalibrate the default scene to a quiet room (engine commit on this
branch): initial WiFi humps -86..-78 dBm (peaks on channels 12/17/22),
WiFi peaks -76..-89 dBm and bursts -76..-87 dBm in `scene_step`, tails
clamped at the -93 dBm floor. Every level/target now stays <= -76 dBm,
so ED CCA at the IDF-default -75 dBm clears on all sixteen channels;
`set_channel_dbm` still closes a channel on request (pinned by the
existing `radio_thread` CCA tests, which set levels explicitly).
New unit test `default_scene_stays_below_the_idf_ed_cca_threshold`
(2500 scene steps = 250 s, all channels, ED/-75 programmed).
`cca_busy()` itself is unchanged. No per-tick cost change: same
`scene_step` work, different constants; the idle-radio tick gating is
untouched.

The energy-scan golden (`tests/golden/energy-scan-c6.console.txt`)
prints no RSSI values and its counts are timing-driven, so no golden
changes; that external test needs the owner's firmware
(`ENERGY_SCAN_DIR`, absent here) and was not run.

## Post-fix formation (same run, same guest)

```
ChannelAccessFailure count (stdout): 0
CCA busy aborts (stderr):            0
CCA_TX_START commands:               11  (one per frame, first attempt)
Role detached -> leader:             guest 12204 ms; ot state -> leader (twice)
```

Zigbee coordinator boot (20 s, same binary): single POWERON,
`Formed network successfully`, `Network steering started` — unchanged.

## PHY calibration fallback — BLOCKED (pinpointed, not fixed)

Both guests print, then proceed and save calibration data:

```
phy: error: chgp_cal no done!!!
error: pll_cal exceeds 2ms!!!   (x3)
```

Disassembly of the IDF 5.5.4 esp32c6 `libphy.a` (`phy_rfpll.o`,
`rfpll_chgp_cal`) shows the guest's exact poll: after regi2c writes to
flat register 98 (0x62) on host 1 (`ram_get_i2c_hostid(98)` = 1 in
`phy_i2c.o`) — bit 6 <- 0, bit 5 <- 0, bit 5 <- 1 (start) — it polls
regi2c reg 98, width 14, bit 7 (via the `g_phyFuns`+0x5c read helper),
100 iterations x 20 us, expecting 1 (done); on timeout it prints the
error and still reads the result field (bits 4:0), computes
`code = min(31, v*7/6 + 9)`, writes the result and bit 6 <- 1. In the
model, `AnaMst` (`esp32c6/src/periph.rs:425-449`, `esp-periph/src/regi2c.rs`)
defaults this key to 0 (only block 0x63 defaults to 0xff, reg 0 to
0x5b), so bit 7 reads 0 forever and the timeout path runs every boot.
Synchronous done (bit 7 set after the start write, the `ModemBb`
pattern in `esp32c6/src/wifi.rs`) would skip the timeout and error
line with the same result-field readback (0) the timeout path uses.

`pll_cal` could not be pinpointed to the same standard:
`phy_bbpll_cal` (guest ELF 0x400013ac) and `wait_rfpll_cal_end`
(0x40001230) are mask-ROM symbols, undefined in every esp32c6 `libphy`
archive, and no IDF header sources their poll target. The model
already returns `ANA_CONF0.BBPLL_CAL_DONE`
(`components/soc/esp32c6/include/soc/regi2c_defs.h`, bit 24 of
0x600AF818; `periph.rs` offset 0x18), so the ROM routine polls
something else — likely regi2c BBPLL registers — which needs ROM ELF
disassembly at 0x400013ac to name responsibly.

Not fixed because: (1) the flat-reg-to-`AnaMst`-CTRL packing for
reg 98 was not verified end-to-end against the ROM helper packing, so
the exact model key is inferred, not proven; (2) the energy-scan
golden console pins these exact error lines (and its insns count), and
regenerating it needs the owner's firmware (`ENERGY_SCAN_DIR`), which
is not available in this lane — landing an unverifiable golden change
would break that external test silently.

## Checks (this lane)

All builds `CARGO_BUILD_JOBS=2`, shared target dir, gated at
>= 5120 MiB available RAM (`free -m`) immediately before each build:

- `cargo test -p esp32c6 --lib`: 98 passed (97 baseline + 1 new).
- `cargo test -p esp32c6 --test radio_thread --test zigbee_frame`: 25 + 2 passed.
- `cargo clippy -p esp32c6 --lib --tests -- -D warnings`: clean.
- `cargo test -p esp32sim --test thread_zigbee_boot -- --include-ignored`
  with `ESP32SIM_OT_CLI_DIR` / `ESP32SIM_ZB_SWITCH_DIR` /
  `ESP32SIM_ROM_DIR` staged from the c6-thread-zigbee-boot lane: 5 passed
  (OT answers, OT forms partition, ZB boots, + 2 harness known-answers).
- Direct native runs above (pre/post counts verbatim from stdout/stderr).

Sibling chips C5/H2/S31 carry manual copies of this radio model with
the same scene; this fix is C6-only per the lane scope and the copies
can follow separately.
