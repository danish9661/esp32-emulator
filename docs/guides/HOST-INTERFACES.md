# Host interfaces guide

How the emulator connects to programs, scripts and files on the machine running it. Every
interface below is a CLI flag or a documented file format; the exhaustive flag list is
[CLI.md](CLI.md).

## UART and TCP

- `--uart-tcp HOST:PORT` — UART0 bytes both ways over one raw TCP connection (port `0` picks a free
  port; the chosen address is printed and implies `--realtime`). UART0 leaves stdout; the
  USB-Serial/JTAG console still prints. Primary consumer: esptool via `socket://` — see
  [FLASHING.md](FLASHING.md).
- `--uart1-tcp HOST:PORT` — the same bridge for UART1, so a host program can model a GPS/modem
  peripheral wired to UART1 while UART0 stays on stdout. The two addresses must differ unless both
  use `:0`.
- `--serial TEXT` injects bytes into the USB-Serial/JTAG console before the run; `--inject` /
  `--inject-on` inject into UART0 (escapes supported); `--script` has `uart0`/`uart1`/`serial`
  actions and `waituart0` synchronization. CRLF for scripted UART lines: `--script-uart-crlf` (requires `--script`).

More: [../uart.md](../uart.md).

## Timed action scripts

`--script FILE` runs host actions at emulated times: button/encoder/GPIO presses, touch
coordinates, UART lines, ADC voltages/waveforms, waits and `stop`. Format and all actions:
[../cli.md](../cli.md) "Action scripts". Buttons/encoder are active-low. The web UI exposes the same
input model over its WebSocket; `hw/wsdrive.py` drives it from a host script.

## Embedded web server

`--web PORT [--web-dir DIR]` starts the built-in HTTP + WebSocket server (and implies real time):

- static files are served from the auto-detected `web/` directory (or `--web-dir`); `/` maps to
  `run.html`. In this checkout `web/` contains the WASM runtime and `fw/`, while the full board page
  is developed in the frontend integration — `/` can 404 here, but `/wasm/esp32sim.wasm` is served
  (verified 200, ~10 MB).
- the WebSocket carries console, display frames, input and (with `--wifi`) live network frames;
  the protocol is documented in [../web-ui.md](../web-ui.md).

This is the **native** server. The in-browser build is a separate artifact — see
[BROWSER.md](BROWSER.md).

## Socket boards and external simulators

`--board socket:PATH` or `--board tcp:HOST:PORT` connects the emulated board to a board model in
another process (classic ESP32, S3 and C6 today). The peer completes a `hello` handshake; several
on-board flags are refused in this mode because the peer owns those devices. The
`waveshare-ros-driver,sim=HOST:PORT` board links a physics simulation and also implies realtime.

Protocol and peer wiring: [../socket-board.md](../socket-board.md).

## Host networking

- `--hostfwd tcp|udp:HOST:HOSTPORT-GUEST:GUESTPORT` publishes a guest port on the host (repeatable,
  up to 8); needs `--wifi` nat or `--wifi-sta`.
- `--pcap FILE` gives a standard packet capture host tools can read live (frames flushed per packet).
- `--wifi-radius H:P,secret=S` points enterprise auth at a host RADIUS server.

See [NETWORKING.md](NETWORKING.md).

## USB host scripting

`--usb-host FILE` turns the S3/P4/S31 USB-OTG port into a host running the commands in FILE
(`attach`, `msc`, `mount`, `ls`, `fat-write`, `cdc`, `reset`, …). The command table and fault
injection are in [../cli.md](../cli.md) "USB host"; an example script is
[../../examples/usb_msc-p4/host.txt](../../examples/usb_msc-p4/host.txt).

## Files the host reads and writes

| Artifact | Flag | Direction |
| --- | --- | --- |
| Firmware/ROM/ELF | `--bootloader`, `--ptable`, `--app`, `--flash-image`, `--rom`, `--elf` | host → emulator |
| Persistent flash | `--flash-file` (load + atomic save), `--flash-out` (snapshot) | both |
| Data partition images | `--flash-at OFFSET=FILE` | host → flash |
| SD card image | `--sd` (copy-on-write), `--sd-rw` (write-through) | both |
| Camera still/stream | `--cam-image`, `--cam-stream` + `--cam-size` | host → guest |
| Microphone audio | `--mic-wav [PORT:]F`, `--i2s-tone P:H:A` | host → guest |
| Display / audio captures | `--tft-png`, `--gram-png`, `--wav` | guest → host |
| Bus / waveform / traces | `--buslog`, `--vcd`, `--trace` redirect, `--regtrace`, `--regstat`, `--coverage-file`, `--pcap` | guest → host |
| Diagnostics | `--log-file F` (stderr redirect; guest console stays on stdout) | emulator → host |

## Process control

- `--timeout DUR` ends a wall-clock-bounded run with status 124; `--max-seconds S` bounds emulated
  time; `--exit-on TEXT` ends on a console match (0/1).
- SIGINT/SIGTERM stop a run cleanly; with `--flash-file` the handler saves flash before exit
  (status 130). A second signal kills immediately.
- `--realtime` / `--speed X` pace guest time; `--speed` cannot exceed host throughput.
