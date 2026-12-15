# eth-s31 — ESP32-S31 GMAC guest config (stretch)

Pristine ESP-IDF v6.1 (`fff9895c82d744c7237be8847347bdd1b07c6643`,
the s31-fixtures pin) `examples/ethernet/basic`, built for
`esp32s31` with only `sdkconfig.defaults` in this directory
overlaid. No source patch: `tools/build-eth-s31.sh` copies the
example from `$IDF_PATH` into scratch and drops this file in as
`sdkconfig.defaults`. In v6.1 the example is single-component
(`main/`), always uses the generic 802.3 PHY driver, and its
default interface for S31 is the header's RGMII board config
(`ETH_ESP32_EMAC_DEFAULT_CONFIG`: YT8531 Functional-Core Board).

Config rationale vs the engine model (`esp32s31/src/eth.rs`,
LAN8720A PHYID choice, Clause-22 at any address, BMSR link
seeded up, hermetic `lan87xx` driver-sequence test):

- PHY: the v6.1 example has no PHY-model choice (generic
  driver built in); generic init (detect/pwrctl/BMCR reset/
  autoneg) passes the modelled PHYID — no ID check in generic.
- `CONFIG_EXAMPLE_ETH_PHY_YT8531_INIT` **disabled**: that
  board-specific sequence (autoneg re-enable + RGMII delay
  extended-register RMW for the real YT8531) targets a PHY the
  engine does not model; the modelled PHY is the LAN8720A
  choice as on classic/P4.
- Pins: S31 example Kconfig defaults (MDC 5, MDIO 6, PHY RST
  7), spelled out here; PHY addr 1 (engine answers any addr;
  example default -1 auto-detect also works).
- Interface: left at the example default (RGMII header config);
  the engine GMAC models register-level interface/speed writes
  as storage and composes link from the host seam.

Output: `esp32s31/firmware/esp32-eth-s31.bin` (app) and
`esp32-eth-s31-merged.bin`. Boot proof and hashes:
`docs/evidence/eth-fixtures/README.md` (S31 stretch section).
