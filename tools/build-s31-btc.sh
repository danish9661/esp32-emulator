#!/bin/sh
# Build the ESP32-S31 Classic BR/EDR (Bluedroid/SPP over VHCI) FIXEDBIN
# fixture (s31-btc) from source with ESP-IDF v6.1, pin
# fff9895c82d744c7237be8847347bdd1b07c6643 (same pin as
# tools/build-s31-ble.sh and the engine's esp32s31/src/ble.rs sourcings;
# the upstream bt_spp_acceptor example lists ESP32-S31 at this pin),
# and place the app image and merged flash image in esp32s31/firmware/.
# Merged offsets (bootloader 0x2000, partition table 0x8000, app
# 0x10000) are verified against the build's flasher_args.json before
# merging; every build's bootloader/ptable SHA-256 is printed.
#   . $IDF_PATH/export.sh        (or the manual env from
#   docs/evidence/s31-ble-fixture/README.md when tool versions are absent)
#   tools/build-s31-btc.sh [DIR]      default esp32s31/firmware
# Builds run under .tmp-vitest/projects/ with ninja -j2; the build dir is
# deleted after merging (tight-disk lane), logs and the app ELF are kept
# under .tmp-vitest/ for the native-boot proof and nm evidence.
# No symbols-only ELF is produced: the native boot uses the full app ELF
# (copied to .tmp-vitest/s31-btc.elf, scratch, not committed).
set -eu
cd "$(dirname "$0")/.."
DIR=${1:-esp32s31/firmware}
IDF_COMMIT=fff9895c82d744c7237be8847347bdd1b07c6643
FIX=s31-btc

: "${IDF_PATH:?source ESP-IDF v6.1 export.sh first}"
got=$(git -C "$IDF_PATH" rev-parse HEAD)
[ "$got" = "$IDF_COMMIT" ] || { echo "IDF_PATH is at $got, need $IDF_COMMIT (v6.1)" >&2; exit 1; }
mkdir -p "$DIR" .tmp-vitest/projects .tmp-vitest/logs

# Disk gate: re-check before the build phase; abort BLOCKED-disk below
# 2.5 GiB free (lane hard guard), preserving prior outputs.
disk_gate() {
  free_mb=$(df -P . | awk 'NR==2 {print int($4/1024)}')
  echo "disk avail MiB: $free_mb"
  [ "$free_mb" -ge 2560 ] || { echo "BLOCKED-disk: disk avail ${free_mb}MiB < 2560MiB (2.5G)" >&2; exit 1; }
}
disk_gate

# RAM/load gate (lane memory rule): start only at MemAvailable >= 4096 MiB
# (two readings) with PSI full avg10 <= 2 and load1 <= 12; wait bounded
# 20 min, logging each check.
memavail_kb() { awk '/MemAvailable/ {print $2}' /proc/meminfo; }
load1() { awk '{print int($1)}' /proc/loadavg; }
psi_full10() { awk '/^full/ {for (i=1;i<=NF;i++) if ($i~/^avg10=/) {sub("avg10=","",$i); print int($i)}}' /proc/pressure/memory; }
waited=0
while :; do
  a1=$(memavail_kb); l1=$(load1); p1=$(psi_full10)
  echo "ram avail KiB: $a1 load1: $l1 psi_full_avg10: $p1"
  if [ "$a1" -ge 4194304 ] && [ "$l1" -le 12 ] && [ "$p1" -le 2 ]; then
    sleep 5
    a2=$(memavail_kb); l2=$(load1); p2=$(psi_full10)
    echo "ram avail KiB (2nd): $a2 load1: $l2 psi_full_avg10: $p2"
    if [ "$a2" -ge 4194304 ] && [ "$l2" -le 12 ] && [ "$p2" -le 2 ]; then break; fi
  fi
  [ "$waited" -ge 1200 ] && { echo "BLOCKED-env: MemAvailable/load/PSI gate unmet after 20 min wait" >&2; exit 1; }
  sleep 10; waited=$((waited + 10))
done

disk_gate
B=.tmp-vitest/projects/$FIX
rm -rf "$B"; mkdir -p .tmp-vitest/projects
cp -R "tools/$FIX" "$B"
rm -rf "$B/build" "$B/sdkconfig" "$B/sdkconfig.old" "$B/managed_components"
log="$PWD/.tmp-vitest/logs/$FIX-build.log"
(cd "$B" && idf.py --preview set-target esp32s31 >/dev/null && ninja -j2 -C build >"$log" 2>&1)
app=$(printf '%s' "$FIX" | tr - _).bin
elf=$(printf '%s' "$FIX" | tr - _).elf
mkdir -p "$DIR"
cp "$B/build/$app" "$DIR/$FIX.bin"
cp "$B/build/$elf" ".tmp-vitest/$FIX.elf"
echo "built $DIR/$FIX.bin"
sha256sum "$B/build/$app" "$DIR/$FIX.bin" "$B/build/bootloader/bootloader.bin" "$B/build/partition_table/partition-table.bin"
# VHCI symbol evidence: the merged firmware must export the guest-transport
# symbols the emulator hooks (esp_vhci_host_* trio + lifecycle).
NM=$(command -v riscv32-esp-elf-nm || true)
if [ -n "$NM" ]; then
  echo "== nm (VHCI/controller/bredr symbols in $elf) =="
  "$NM" "$B/build/$elf" | grep -E "esp_bt_controller_(init|enable|get_status)|esp_vhci_host_|esp_bredr_tx_power|esp_spp_|_bt_controller_bss_(start|end)" || true
fi
# Verify merged offsets against this build's flasher args before merging.
python3 - "$B/build/flasher_args.json" "$app" <<'PYEOF'
import json, sys
args = json.load(open(sys.argv[1]))
want = {"0x2000": "bootloader.bin", "0x8000": "partition-table.bin", "0x10000": sys.argv[2]}
files = args.get("flash_files", {})
for off, name in want.items():
    got = files.get(off, "")
    assert got.endswith(name), f"flasher_args {off} -> {got!r}, want ...{name}"
print("flasher_args offsets OK:", ", ".join(f"{o}={files[o]}" for o in sorted(want)))
PYEOF
esptool.py --chip esp32s31 merge-bin --flash-mode dio --flash-freq 80m --flash-size 2MB \
  --output "$DIR/$FIX-merged.bin.fix" \
  0x2000 "$B/build/bootloader/bootloader.bin" \
  0x8000 "$B/build/partition_table/partition-table.bin" \
  0x10000 "$B/build/$app" >/dev/null
mv "$DIR/$FIX-merged.bin.fix" "$DIR/$FIX-merged.bin"
echo "merged $DIR/$FIX-merged.bin"
sha256sum "$DIR/$FIX-merged.bin"
ls -l "$DIR/$FIX.bin" "$DIR/$FIX-merged.bin"
# Tight-disk lane: merged/app bins above are the deliverables; drop this
# fixture's build tree before exit (logs + app ELF kept in scratch).
rm -rf "$B"
disk_gate
