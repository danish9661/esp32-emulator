# Espressif RainMaker on esp32sim

RainMaker is a cloud device-management layer on top of normal ESP-IDF
Wi-Fi/BLE firmware — to the emulator it is ordinary guest networking:
the firmware associates to the emulated AP (`--wifi`), takes a DHCP
lease, resolves `*.espressif.com` through the NAT DNS, and speaks TLS
to the RainMaker cloud. The engine needs no RainMaker-specific code.

## Run it

```sh
esp32sim --chip esp32s3 --rom esp32s3_rev0_rom.elf --boot rom \
  --bootloader bl.bin --ptable pt.bin --app app.bin \
  --wifi ssid=esp32sim,psk=esp32sim-pass --net nat \
  --elf app.elf            # BLE provisioning interception, when used
```

- Provisioning: BLE (virtual controller, `--ble` + `--elf`) or
  SoftAP (`--wifi` is itself a SoftAP the guest app can also join) —
  both are the stock IDF paths, emulated as on hardware.
- TLS: the guest's mbedTLS runs against the host network through the
  NAT; certificates and time (the NAT answers NTP) behave as with any
  cloud firmware. Long-lived MQTT sessions ride the NAT connection
  tracking like any other TCP flow.
- Claims/reset flows that write NVS work through `--flash-file` so the
  claim state persists across runs exactly as flash would on a board.

## Browser

In the OpenHW studio page the same firmware reaches the cloud through
the `:5030` gateway's NAT/DNS when the board is network-enabled. Use a
scratch RainMaker account/app for testing; never commit real claim
tokens into fixtures.
