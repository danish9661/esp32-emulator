# Networking guide

Short, code-accurate routing page for networking firmware. The deep prose is
[../networking-howto.md](../networking-howto.md), the flag semantics are in
[../cli.md](../cli.md), and per-chip radio status is in [../../FEATURES.md](../../FEATURES.md).
For the step-by-step test workflow and an exact CI-ready command, see the
[`test-network-firmware` skill](../../skills/test-network-firmware/SKILL.md).

## Virtual network model

`--wifi SPEC` attaches a virtual access point **and** the network behind it — nothing else to turn
on. The station receives:

- address **10.0.2.15/24**, gateway **10.0.2.2**, DNS **10.0.2.3**
- DHCP, ARP, ICMP, SNTP answered by the emulator
- outbound TCP/UDP relayed through the host's sockets under `--net nat` (the default; `user` alias)
- `--net none` refuses non-answered traffic; `--net nat,epoch=<unix>` fixes SNTP time

Repeat `--wifi` for multiple access points (up to 8). Spec keys:
`ssid`, `psk`/`password`/`pass`, `chan`/`channel`, `bssid`,
`mode=wpa2-psk|wpa3-psk|wpa2-wpa3-psk|wpa2-ent|wpa3-ent`.

## Verified example (C6 station)

```sh
target/release/esp32sim-c6 --boot rom \
  --rom web/wasm/fw/esp32c6_rev0_rom.elf \
  --bootloader web/wasm/fw/public/c6-wifi-bootloader.bin \
  --ptable web/wasm/fw/public/c6-wifi-ptable.bin \
  --app web/wasm/fw/public/c6-wifi_station.bin \
  --wifi ssid=esp32sim,psk=esp32sim-pass \
  --console both --pcap .tmp-vitest/run.pcap --max-seconds 25
```

On branch `md` this printed `SCAN` → `CONNECTED` →
`GOT_IP ip=10.0.2.15 ... gw=10.0.2.2`, and the report counted one DHCP lease and five pings.

## Common tasks

| Task | Flags |
| --- | --- |
| Capture frames | `--pcap run.pcap` (needs `--wifi` or `--wifi-sta`); read with `tcpdump -r` |
| Publish a guest server | `--hostfwd tcp:127.0.0.1:8080-:80` (repeatable; nat) |
| Test SoftAP firmware | `--wifi-sta ssid=AP,psk=...` (virtual client joins the guest AP) |
| Networks the guest can scan but not join | `--wifi-nearby ssid=Home,chan=6,rssi=-70` |
| Enterprise Wi-Fi | `--wifi ...,mode=wpa2-ent` + `--wifi-radius H:P,secret=S` |
| CSI injection | `--csi-replay f.txt [--csi-replay-loop]` (needs `--wifi`) |
| Reproducible TLS dates | `--net nat,epoch=1727176181` (or `epoch=` in the `--wifi` spec) |
| Watch the exchange | `--debug wifi-frames,net` |
| CI assertion | `--exit-on "GOT_IP" --timeout 90s` (0 hit, 1 miss, 124 timeout) |

## Chip coverage (from `cli/src/lib.rs` validation and FEATURES.md)

- Wi-Fi runs on classic ESP32, S3, C3, C6, C5 (2.4 + 5 GHz), C61 and S31.
- H2, H21 and H4 have no Wi-Fi; the parser refuses `--wifi*` on them.
- The P4 has no own Wi-Fi: use `--coproc c6:…` so the C6 co-processor owns the radio, and pass
  `--wifi` on that cosim run (see [../cli.md](../cli.md) "Co-processor (P4)").
- ESP-NOW rides the same Wi-Fi link queues; Ethernet is a classic-ESP32/S31/P4 path with a relay
  seam rather than `--wifi`.

## Where the model stops

The virtual AP/NAT is a functional network peer, not a full radio-channel emulator: WPA3/SAE-only
or PMF-required guests are refused by the virtual station, timing is modeled rather than physical,
and browser networking goes through the frontend gateway instead of these CLI flags. For the
browser path see [BROWSER.md](BROWSER.md) and [../wasm.md](../wasm.md).
