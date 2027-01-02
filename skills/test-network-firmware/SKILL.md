---
name: test-network-firmware
description: Test Wi-Fi/IP networking firmware in esp32sim from the CLI — virtual AP with DHCP/DNS/NTP/NAT (--wifi/--net), a virtual station for SoftAP firmware (--wifi-sta), nearby networks (--wifi-nearby), pcap capture (--pcap), host port forwarding (--hostfwd), CSI replay, and CI assertions with --exit-on/--timeout. Includes the exact C6 station command verified end-to-end today (SCAN→CONNECTED→GOT_IP, DHCP lease and pings). Covers chip limits (H2/H4 have no Wi-Fi, P4 needs --coproc) and points at the full networking how-to.
---

# Test network firmware

The CLI models the network the radio sees, so an unmodified station firmware can scan, associate,
run WPA2, take DHCP, do DNS/NTP and open real TCP/UDP connections through the host. Full prose:
`docs/networking-howto.md`, `docs/cli.md` ("`--wifi`" and friends) and `FEATURES.md`.

## 1. The one flag that turns networking on

`--wifi SPEC` attaches **both** a virtual access point and the virtual network behind it:
DHCP/ARP/ICMP/DNS/SNTP, station address **10.0.2.15**, gateway **10.0.2.2**, resolver
**10.0.2.3**, and NAT to the host's own network (`--net nat`, the default; `user` is an alias).

```sh
target/release/esp32sim-c6 --boot rom \
  --rom web/wasm/fw/esp32c6_rev0_rom.elf \
  --bootloader web/wasm/fw/public/c6-wifi-bootloader.bin \
  --ptable web/wasm/fw/public/c6-wifi-ptable.bin \
  --app web/wasm/fw/public/c6-wifi_station.bin \
  --wifi ssid=esp32sim,psk=esp32sim-pass \
  --console both --max-seconds 25
```

Verified on branch `md` today: the example firmware printed

```
station: SCAN 1 ssid="esp32sim" channel=6 rssi=-40 auth=WPA2 bssid=02:53:49:4d:00:01
station: CONNECT attempt=1 ssid="esp32sim" ESP_OK
station: CONNECTED channel=6 bssid=02:53:49:4d:00:01
station: GOT_IP ip=10.0.2.15 mask=255.255.255.0 gw=10.0.2.2
```

and the end-of-run report showed `1 DHCP leases, 1 ARP replies, …, 5 pings`. Note
`--console both`: this prebuilt routes the application logs to a console that plain `uart0`
masking hides; ROM/bootloader lines appear either way.

Spec keys: `ssid`, `psk` (`password`/`pass` aliases), `chan`/`channel`, `bssid`, and
`mode=wpa3-psk|wpa2-wpa3-psk|wpa2-ent|wpa3-ent`. Repeat `--wifi` for multiple APs (up to 8);
their SSIDs and BSSIDs must differ. An open network is `--wifi ssid=open`.

## 2. Assert on the result (CI)

```sh
… --wifi ssid=esp32sim,psk=esp32sim-pass --console both \
  --exit-on "GOT_IP" --timeout 90s
```

`--exit-on` match → exit 0; timeout → 124; a run that ends before the text appears → 1. Use
distinctive log strings from your firmware (`MQTT_CONNECTED`, `HTTP 200`, …). `--timeout` is
wall-clock; `--max-seconds` bounds emulated time — use both in CI.

## 3. Capture packets

```sh
… --wifi ssid=esp32sim,psk=esp32sim-pass --pcap .tmp-vitest/run.pcap
tcpdump -r .tmp-vitest/run.pcap -n | head
```

The pcap is classic format, linktype Ethernet, microsecond emulated timestamps, flushed per frame;
both directions and — with `--wifi-sta` — both the 10.0.2.0/24 network and the guest's own SoftAP
network are in one file. `--pcap` requires `--wifi` or `--wifi-sta`.

## 4. Expose a guest server to the host

```sh
… --wifi ssid=esp32sim,psk=esp32sim-pass \
  --hostfwd tcp:127.0.0.1:8080-:80 \
  --hostfwd udp::5353-:3333
```

Syntax: `tcp|udp:HOST:HOSTPORT-GUEST:GUESTPORT`; empty HOST binds 127.0.0.1, empty GUEST means
10.0.2.15 (or the SoftAP server when using `--wifi-sta`). Up to 8 forwards. With plain `--wifi`
they require `--net nat` (the default). Then `curl http://127.0.0.1:8080/` reaches a server on
guest port 80.

## 5. SoftAP firmware (guest is the access point)

If the firmware itself runs `WIFI_MODE_AP`, add a virtual station that joins it:

```sh
… --wifi-sta ssid=MyDeviceAP,psk=12345678
```

The virtual station authenticates, does WPA2, takes a lease from the guest DHCP server
(typically 192.168.4.2), answers ARP and keeps the association alive. Beside `--wifi` the guest
can be AP+STA simultaneously; `--hostfwd` then lands through the virtual station at the guest AP.
`--wifi-sta` cannot be combined with `--net` alone (it configures the network behind `--wifi`);
it is refused on the P4 (no own Wi-Fi). See `examples/wifi-softap` and `examples/wifi-apsta`.

## 6. Surrounding conditions

- `--wifi-nearby ssid=Home,chan=6,rssi=-70,secure=1` — beacons the guest scans but cannot join
  (repeatable, up to 32; needs `--wifi`).
- `--wifi-radius 127.0.0.1:1812,secret=testing` — external RADIUS for an enterprise AP
  (`mode=wpa2-ent`/`wpa3-ent`).
- `--csi-replay records.txt` (plus `--csi-replay-loop`) — feed CSI lines
  (`RSSI NOISE HEX` per received frame) to firmware that enabled CSI; needs `--wifi`.
- `--net none` refuses non-answered traffic; `--net nat,epoch=1727176181` fixes the network/SNTP
  clock for reproducible TLS-cert-date tests.
- Debug the exchange with `--debug wifi-frames,net` (handshake drops show as
  `MISMATCH: dropped`).

## 7. Chip limits (do not fight the parser)

- Wi-Fi exists on classic ESP32, S3, C3, C6, C5, C61, S31 (and the classic camera board).
- **H2, H21 and H4 refuse `--wifi*`**: their silicon has no Wi-Fi (H2 is 802.15.4/BLE only).
- **P4 has no Wi-Fi of its own**: run the C6 co-processor path with
  `--coproc c6:app=network_adapter.bin,…` and put `--wifi` on that run (see `docs/cli.md`
  "Co-processor (P4)").
- C6 is 2.4 GHz only despite the shared 5 GHz channel parser; C5 models 5 GHz.

## 8. A repeatable test recipe

1. Script the workload (associate → open socket → HTTP/MQTT transaction → print `TEST_OK`).
2. Run with `--exit-on TEST_OK --timeout 90s --pcap run.pcap` and a fixed `--net …,epoch=…`.
3. Assert on exit status and the pcap/console; archive the console, pcap and command line.
4. For host-reachable services add `--hostfwd` and drive them from the test script; for SoftAP
   firmware use `--wifi-sta`.
