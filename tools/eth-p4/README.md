# eth-p4 — ESP32-P4 GMAC guest config

Pristine ESP-IDF v5.5.4 (`735507283d5b2f9fb363a1901172dbd9e847945d`)
`examples/ethernet/basic` (`ethernet_basic`), built for `esp32p4`
with only `sdkconfig.defaults` in this directory overlaid. No
`main.c` or other source patch: `tools/build-eth-fixtures.sh`
copies the example from `$IDF_PATH` into scratch and drops this
file in as `sdkconfig.defaults`. In IDF v5.5 the P4's internal
EMAC is driven by the same `esp_eth` EMAC driver as classic
(`CONFIG_ETH_USE_ESP32_EMAC`, RMII physical interface — see
`sdkconfig.ci.defaults_esp32p4` for the target, which sets only
target + `ETH_ENABLED`/`ETH_USE_ESP32_EMAC` and takes the rest
from example defaults).

Why LAN87xx, not the example/CI default IP101: the engine's P4
GMAC PHY model is the same named LAN8720A choice as classic
(`esp32p4/src/eth.rs`: PHYID1/2 `0x0007`/`0xc0f1`), and the IDF
`lan87xx` driver's OUI/model check (OUI `0x1F0`, model `0x0F`) is
what the engine's driver-sequence tests replicate
(`driver_init_sequence_mdio_link_tx_rx`,
`driver_sequence_idf_rmw_phy_writes_and_link_tx_rx`). The IP101
driver would reject this PHY ID (`wrong chip ID`).

Pins are the example's ESP32-P4 defaults (Kconfig in
`examples/ethernet/basic/main/Kconfig.projbuild`, IDF
`ETH_ESP32_EMAC_DEFAULT_CONFIG` for P4): MDC 31, MDIO 52, PHY
reset 51, PHY address 1, RMII data plane as in the IDF default
config. The engine answers Clause-22 PHYID reads at any PHY
address, so address 1 is not load-bearing. There is no
`ETH_RMII_CLK_INPUT` choice for the P4 (that Kconfig symbol
depends on `IDF_TARGET_ESP32` only); the P4 default config clocks
RMII externally at GPIO50, which emulation does not gate on.

Output: `esp32p4/firmware/esp32-eth-p4.bin` (app) and
`esp32-eth-p4-merged.bin` (bootloader/ptable/app merged at the
offsets in the build's `flasher_args.json`).
Boot/native proof and hashes: `docs/evidence/eth-fixtures/README.md`.
