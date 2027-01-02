# Matter over Thread on esp32sim

Matter runs on the Thread-capable chips (ESP32-C5, ESP32-C6, ESP32-H2,
ESP32-S31) through the same 802.15.4 radio the OpenThread `ot_cli` cells
use. There is no Matter-specific engine code: the guest firmware brings
the whole Matter stack; the emulator provides the radio, IP networking
(CLIs `--wifi`/`--net nat`, or the studio gateway in the browser) and the
border-router path (`ot_br` on C6).

## Run a Matter-over-Thread node

1. Build Matter firmware for the target chip (ESP-Matter `all-clusters`
   example works as a smoke target) and boot it normally, e.g. C6:

   ```sh
   esp32sim-c6 --rom esp32c6_rev0_rom.elf --boot rom \
     --bootloader bl.bin --ptable pt.bin --app app.bin --elf app.elf
   ```

2. Commissioning uses the chip's own BLE/Wi-Fi onboarding exactly as on
   hardware — BLE works through the virtual controller (`--ble` needs the
   app ELF for symbol interception) and Thread attaches via the guest's
   OpenThread stack. Two emulators can form one Thread network through
   the gateway room (browser) or relayed frames (native two-instance
   proof, `esp32c6/tests/radio_thread.rs`).

## Networking notes

- mDNS: the NAT backend (`--net nat`) answers mDNS queries for
  commissioning discovery inside the emulated LAN; cross-subnet mDNS
  (a phone on the host LAN discovering the node) needs the TAP backend
  on Linux (`--net tap,ifname=…`) so broadcast domains match.
- IPv6: the guest network is IPv6-capable through the gateway; Matter
  commissioning over IPv6 link-local works inside the emulated mesh.

## Browser

In the OpenHW studio page, attach the C6 Thread board and the Matter
firmware; commissioning flows (BLE onboarding, Thread attach, mDNS
discovery inside the studio network) run in-page through the
`:5030` gateway, the studio's relay in place of a standalone relay binary.

## Known gaps

S31 Thread works at the radio/OT level (see THREAD.md); full Matter
commissioning on S31 follows the same path once firmware is built for
it. Sleepy-end-device behaviour depends on the guest's poll timing
against the relay quantum — keep the fine lockstep quanta (`radioQuantumMs`
0.2) for association-heavy flows.
