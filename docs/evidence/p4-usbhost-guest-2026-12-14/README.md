# P4 USB-host guest enumeration stall — guest-side root cause, engine correct

Base: esp32sim `md` d4dfa6d7 (worktree branch `agent/p4-gaps`). No engine
change. The sweep-5 stall reproduces natively with a real guest, traces to
the guest sketch's event-loop usage, and disappears with the IDF-prescribed
call. The P4 DWC2 host path (DescDMA QTDs included) then enumerates and
echoes end to end.

## Guest image and harness (exact)

- Sketch: `usbhost_p4.ino` in this directory (sha256
  `ba4c7ad785eab7ce4f74d8e4b0d7d67a5e852d5f730db2d6b64e1462078c1254`),
  the sweep-5 sketch plus the one-line loop fix described below.
- Build: `arduino-cli compile --fqbn esp32:esp32:esp32p4:FlashSize=2M,PartitionScheme=minimal`
  with arduino-cli 1.5.1, core `esp32:esp32` 3.3.10 (IDF 5.5.x prebuilt libs).
  Output `usbhost_p4.ino.merged.bin` (2 MiB, sha256
  `4059d44776e6c607e0f1a2465e2da44d2f14a2aec0b3c7567f5f46502908ae86`),
  app 375396 bytes.
- Boot: native `esp32p4::machine` (RevLt3), `LoadKind::Flash` merged image,
  ROM `esp32p4_rev0_rom.elf` via `esp_soc::rom::require`,
  `CdcGadgetPeer::new(0x303a, 0x4001, 64, Speed::Full)` attached before
  `boot_rom()` — the native shape of the wasm fixture
  `usb_host_peer_enumerates_and_echoes_through_the_p4_bridge_machine`.
- Harness: `esp32p4/tests/usbhost_guest_repro.rs`
  (`external_p4_usbhost_guest_enumerates_cdc_gadget`, ignored/external_*;
  image path via `USBHOST_P4_BIN`). Release run: PASS in 340M insns
  (~0.94 guest-s at 360 MHz), test wall time 0.95 s.

```
USBHOST_NEW_DEV addr=1
USBHOST_ENUM:303a:4001
USBHOST_CDC outEp=1 inEp=1
USBHOST_SUBMITTED
USBHOST_CTRL_DONE ctx=3 bytes=13
USBHOST_ECHO:USBHOSTCELL42
USBHOST_CTRL_DONE ctx=1 bytes=15
```

## Symptom (sweep-5, pin f09555bf)

Runner attach rc=0 (FS+HS), guest prints `P4_USBHOST_READY`,
`USBHOST_INSTALL:0`, `USBHOST_CLIENT:0`, then silence — no NEW_DEV/ENUM in
180 s of browser wall time. Reproduced natively (release build, 8e9 insns ≈
22 guest-s): identical serial, then `USBHOST_NO_DEVICE` at the sketch's
20 guest-s mark — so the guest loop is alive; only USB processing stops.

## Register trace with the stalling sketch (verbatim highlights)

MMIO log from boot to the stall (DWC2 window writes, guest PCs hex):

```
pc=0x40021394 W GAHBCFG  = 0x00000020
pc=0x4002139c W GOTGCTL  = 0x00010000
pc=0x400213a8 W PCGCCTL  = 0x00000000
pc=0x400213b0 W GAHBCFG  = 0x00000020
pc=0x400213b8 W GUSBCFG  = 0x00001400
pc=0x400213ce W GUSBCFG  = 0x00001405
pc=0x400213d6 W GUSBCFG  = 0x0000140d
pc=0x400213e8 W GINTMSK  = 0x00000000
pc=0x400213f4 W GINTMSK  = 0x20000000
pc=0x400213f8 W GINTSTS  = 0x00000000
pc=0x40021400 W GAHBCFG  = 0x00000021
pc=0x40021406 W GUSBCFG  = 0x2000140d
pc=0x4001c320 W HAINTMSK = 0x00000000
pc=0x4001c328 W GINTMSK  = 0xa3000000
pc=0x4001c334 W HPRT     = 0x00001000
pc=0x40021b94 W GINTSTS  = 0x01000001
pc=0x40021ba4 W HPRT     = 0x00001403
pc=0x40021c12 W GINTMSK  = 0x82000000
```

Equilibrium afterwards (sampled every 100M insns, unchanged for 8e9 insns):
`gusbcfg=0x2000140d gahbcfg=0x21 hprt=0x1401 hcfg=0x0 haint=0x0
gintsts=0x1 gintmsk=0x82000000`, zero further DWC2 writes.
Decoded: host mode forced, DMA on, port powered (`HPRT.PWR`) and connected
(`CONNSTS`, LnSts=J), debounce lock engaged (`GINTMSK` PRTINT|DISCONNINT
masked off by `debounce_lock_enable`, leaving WKUPINT|HCHINT = 0x82000000),
port never reset (`HCFG` still 0, `PRTENA` 0). The DWC2 ISR demonstrably
ran: the GINTSTS write-back, HPRT W1C clear and debounce-lock GINTMSK write
come from `usb_dwc_hal_decode_intr` (guest PCs 0x40021b94/0x40021ba4/
0x40021c12 in the 3.3.10-built ELF).

## Root cause (guest side; IDF v5.5.4 tree citations)

1. `usb_host_install()` synchronously powers the root port
   (`hub_root_start()` → `hcd_port_command(POWER_ON)`, usb_host.c:587,
   hub.c:634) — the HPRT write above. The connect interrupt then fires in
   install context.
2. The ISR (`usb_dwc_hal_decode_intr`, hal/usb_dwc_hal.c:451+) decodes
   CONN, locks debounce, and via the port callback
   (`root_port_callback` → `proc_req_callback`, usb_host.c:272) sets
   `PROCESS_REQUEST_PENDING_FLAG_HUB` and gives the library event semaphore
   (`_unblock_lib`, usb_host.c:208).
3. That pending work — `hub_process()` → `_port_debounce()` (100 ms
   `vTaskDelay`, then debounce-lock release) → `HCD_PORT_CMD_RESET` →
   enumeration — runs **only** inside `usb_host_lib_handle_events()`
   (usb_host.c:661). Its header doc (include/usb/usb_host.h:204ff):
   "This function handles all of the USB Host Library's processing and
   should be called repeatedly in a loop."
4. `usb_host_client_handle_events()` (usb_host.c:913) does **not** call it:
   it only waits on the client's own semaphore and drains client callbacks.
   The IDF async test app drives `usb_host_lib_handle_events(portMAX_DELAY)`
   from its main loop for exactly this reason
   (test_apps/usb_host/main/test_usb_host_async.c:65).
5. The sweep-5 sketch calls only `usb_host_client_handle_events(gClient, 20)`.
   So the HUB pending flag and the lib semaphore are given by the ISR and
   never consumed; the port stays in debounce-lock forever. This is
   chip-independent: the same sketch stalls identically on a native ESP32-S3
   machine (1.5e9 insns, `USBHOST_INSTALL:0`/`CLIENT:0` then silence), so
   the earlier "S3 works" evidence was the register-level fixture
   (`esp32s3/tests/dwc2_host_peer.rs`), not guest enumeration.

Guest fix (in `usbhost_p4.ino` here, one line in `loop()`):

```cpp
if (gClient) { usb_host_lib_handle_events(20, nullptr); usb_host_client_handle_events(gClient, 0); }
```

With it, the trace continues `GINTMSK=0xa3000000` (debounce release),
HPRT reset, port enable, DescDMA control enumeration and CDC echo — all on
the unmodified engine. No UTMI/PHY-clock/clock-gate divergence was found:
the guest's LP_CLKRST/UTMI clock-enable writes land in register RAM as on
the S3 path and nothing polls a PHY status bit.

## Consequence for the sweep lane

The FE sweep sketch needs the same one-line loop change; then un-skip the
P4 USB-host cell. Browser re-proof happens at the next repin (not run here).
FS gadget on the HS port is the proven shape; an HS-speed gadget is covered
only by the engine register fixture's attach acceptance, not by this guest
run.

## Commands (release, JOBS=2, shared target dir)

```
arduino-cli compile --fqbn esp32:esp32:esp32p4:FlashSize=2M,PartitionScheme=minimal \
  --output-dir <build> <sketch dir>
USBHOST_MAX_INSNS=3000000000 cargo test --release -p esp32p4 --test usbhost_guest_repro \
  external_p4_usbhost_guest_enumerates_cdc_gadget -- --ignored --nocapture
```
