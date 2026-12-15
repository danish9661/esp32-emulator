#!/bin/sh
# Build the ESP32-S31 FIXEDBIN stimulus apps #7 (USJ register-TX /
# USB-OTG TinyUSB CDC device / corrected camcap)
# from source with ESP-IDF v6.1, pin
# fff9895c82d744c7237be8847347bdd1b07c6643 (same pin as
# fixtures#3/#4/#5; task pin pair f055aa28/fff9895c), and
# place app + merged images in esp32s31/firmware/. Merged offsets
# (bootloader 0x2000, partition table 0x8000, app 0x10000) are verified
# against each build's flasher_args.json before merging; every build's
# bootloader/ptable SHA-256 is printed.
#   . $IDF_PATH/export.sh        (or the manual env from
#   docs/evidence/s31-fixtures5/README.md when tool versions are absent)
#   tools/build-s31-fixtures7.sh [DIR]      default esp32s31/firmware
#   ONLY=s31-usj tools/build-s31-fixtures7.sh   # one fixture
# NOTE: s31-usbcdc's managed component (espressif/esp_tinyusb) is
# fetched by the component manager into the per-fixture build dir
# and deleted with it after merge.
# Boots: camcap2 needs a PSRAM board (--board coreboard1); usj/
# usbcdc boot on --board none (see docs/evidence/s31-fixtures7).
# Builds run under .tmp-vitest/projects/ with ninja -j2; each fixture's
# build dir is deleted after its merge (tight-disk lane), logs kept.
set -eu
cd "$(dirname "$0")/.."
DIR=${1:-esp32s31/firmware}
IDF_COMMIT=fff9895c82d744c7237be8847347bdd1b07c6643

: "${IDF_PATH:?source ESP-IDF v6.1 export.sh first}"
got=$(git -C "$IDF_PATH" rev-parse HEAD)
[ "$got" = "$IDF_COMMIT" ] || { echo "IDF_PATH is at $got, need $IDF_COMMIT (v6.1)" >&2; exit 1; }
mkdir -p "$DIR" .tmp-vitest/projects .tmp-vitest/logs

# Disk gate (fixtures#5 lane instruction): abort at fetch/build start
# if <6 GiB free; re-checked before EACH fixture, preserving prior
# outputs.
disk_gate() {
  free_mb=$(df -P . | awk 'NR==2 {print int($4/1024)}')
  echo "disk avail MiB: $free_mb"
  [ "$free_mb" -ge 6144 ] || { echo "BLOCKED-disk: disk avail ${free_mb}MiB < 6144MiB (6G)" >&2; exit 1; }
}
disk_gate

# RAM gate (lane memory rule): wait (bounded 20 min) until >=4096 MiB
# available twice in a row with load1 <=12, logging each check; hard
# floor 2048 MiB (never proceed below), wait in the 2048-4096 band.
# (Fixtures#7 lane inherits fixtures#5's script gate verbatim.)
waited=0
ok_readings=0
while :; do
  avail=$(free -m | awk 'NR==2 {print $7}')
  load1=$(awk '{print $1}' /proc/loadavg)
  echo "ram avail MiB: $avail load1: $load1"
  if [ "$avail" -ge 4096 ] && awk -v l="$load1" 'BEGIN{exit !(l<=12)}'; then
    ok_readings=$((ok_readings + 1))
    [ "$ok_readings" -ge 2 ] && break
  else
    ok_readings=0
  fi
  [ "$waited" -ge 1200 ] && { echo "BLOCKED-env: RAM avail ${avail} MiB / load1 ${load1} after 20 min wait" >&2; exit 1; }
  sleep 10; waited=$((waited + 10))
done

FIXTURES="s31-usj s31-usbcdc s31-camcap2"
[ -n "${ONLY:-}" ] && FIXTURES=$ONLY

for fix in $FIXTURES; do
  disk_gate
  B=.tmp-vitest/projects/$fix
  rm -rf "$B"; mkdir -p .tmp-vitest/projects
  cp -R "tools/$fix" "$B"
  rm -rf "$B/build" "$B/sdkconfig" "$B/sdkconfig.old" "$B/managed_components"
  log="$PWD/.tmp-vitest/logs/$fix-build.log"
  (cd "$B" && idf.py --preview set-target esp32s31 >/dev/null && ninja -j2 -C build >"$log" 2>&1)
  app=$(printf '%s' "$fix" | tr - _).bin
  mkdir -p "$DIR"
  cp "$B/build/$app" "$DIR/$fix.bin"
  echo "built $DIR/$fix.bin"
  sha256sum "$B/build/$app" "$DIR/$fix.bin" "$B/build/bootloader/bootloader.bin" "$B/build/partition_table/partition-table.bin"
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
    --output "$DIR/$fix-merged.bin.fix" \
    0x2000 "$B/build/bootloader/bootloader.bin" \
    0x8000 "$B/build/partition_table/partition-table.bin" \
    0x10000 "$B/build/$app" >/dev/null
  mv "$DIR/$fix-merged.bin.fix" "$DIR/$fix-merged.bin"
  echo "merged $DIR/$fix-merged.bin"
  sha256sum "$DIR/$fix-merged.bin"
  # Tight-disk lane: the merged/app bins above are the deliverables;
  # drop this fixture's build tree before the next phase.
  rm -rf "$B"
  disk_gate
done
