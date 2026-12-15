# eth-classic — classic ESP32 EMAC guest config

Pristine ESP-IDF v5.5.4 (`735507283d5b2f9fb363a1901172dbd9e847945d`)
`examples/ethernet/basic` (`ethernet_basic`), built for `esp32` with
only `sdkconfig.defaults` in this directory overlaid. No `main.c` or
other source patch: `tools/build-eth-fixtures.sh` copies the example
from `$IDF_PATH` into scratch and drops this file in as
`sdkconfig.defaults`.

Why LAN87xx, not the example/CI default IP101: the engine's classic
EMAC PHY model is a named LAN8720A choice (`esp32/src/eth.rs`:
PHYID1/2 `0x0007`/`0xc0f1`), and the IDF `lan87xx` driver's
OUI/model check (OUI `0x1F0`, model `0x0F`) is exactly what the
engine's driver-sequence test replicates
(`driver_init_sequence_reset_mdio_link_tx_rx`). The IP101 driver
would reject this PHY ID (`wrong chip ID`). The generic 802.3
driver would also pass, but LAN87xx matches the modelled PHY.

Pins are the example defaults for ESP32 (ESP32-Ethernet-Kit style):
MDC 23, MDIO 18, PHY reset 5, PHY address 1. The engine answers
Clause-22 PHYID reads at any PHY address (phy-addr field ignored),
so address 1 is belt-and-braces, not load-bearing. RMII clock mode
is input-from-external (GPIO0), as in the example's
`sdkconfig.ci.default_generic`/`default_ip101`; in emulation no
RMII clock pin is driven, and the MAC model does not gate on it.

Output: `esp32/firmware/esp32-eth-classic.bin` (app) and
`esp32-eth-classic-merged.bin` (bootloader/ptable/app merged at the
offsets in the build's `flasher_args.json`).
Boot/native proof and hashes: `docs/evidence/eth-fixtures/README.md`.
