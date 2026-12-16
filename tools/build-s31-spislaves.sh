#!/bin/sh
# Build the ESP32-S31 FIXEDBIN bridge SPI-slave stimulus app
# (s31-spislaves: GP-SPI2 spi_master vs MCP3008/MFRC522/NRF24/CC1101
# bridge slaves) from source with ESP-IDF v6.1, pin
# fff9895c82d744c7237be8847347bdd1b07c6643 (same pin as
# tools/build-s31-fixtures3.sh..6.sh), and place app + merged images
# in esp32s31/firmware/. Merged offsets (bootloader 0x2000, partition
# table 0x8000, app 0x10000) are verified against the build's
# flasher_args.json before merging; bootloader/ptable SHA-256 printed.
# Adapted from tools/build-s31-fixtures6.sh (gate changes below).
#   . $IDF_PATH/export.sh        (or the manual env from
#   docs/evidence/s31-fixtures3/README.md when tool versions are absent)
#   tools/build-s31-spislaves.sh [DIR]      default esp32s31/firmware
#   ONLY=s31-spislaves tools/build-s31-spislaves.sh   # one fixture
# Builds run under .tmp-vitest/projects/ with ninja -j2; the fixture's
# build dir is deleted after its merge (tight-disk lane), logs kept.
set -eu
cd "$(dirname "$0")/.."
DIR=${1:-esp32s31/firmware}
IDF_COMMIT=fff9895c82d744c7237be8847347bdd1b07c6643

: "${IDF_PATH:?source ESP-IDF v6.1 export.sh first}"
got=$(git -C "$IDF_PATH" rev-parse HEAD)
[ "$got" = "$IDF_COMMIT" ] || { echo "IDF_PATH is at $got, need $IDF_COMMIT (v6.1)" >&2; exit 1; }
mkdir -p "$DIR" .tmp-vitest/projects .tmp-vitest/logs

# Disk gate (adapted): abort at build start if <2560 MiB free;
# re-checked before the fixture, preserving prior outputs. The 6 GiB
# fixtures#6 gate assumed a fresh IDF fetch; this lane reuses a
# surviving pin tree read-only (no fetch), so the build dir is the
# only scratch. Raise back to 6144 for a fetch-from-scratch rebuild.
disk_gate() {
  free_mb=$(df -P . | awk 'NR==2 {print int($4/1024)}')
  echo "disk avail MiB: $free_mb"
  [ "$free_mb" -ge 2560 ] || { echo "BLOCKED-disk: disk avail ${free_mb}MiB < 2560MiB" >&2; exit 1; }
}
disk_gate

# RAM gate (lane memory rule, user-corrected): wait (bounded 20 min)
# until >=4096 MiB available twice in a row AND PSI memory full avg10
# <=2; load1 is logged honestly but not gated (parallel lanes may
# exceed the <=12 guidance). Hard floor 2048 MiB: never proceed below.
waited=0
ok_readings=0
while :; do
  avail=$(free -m | awk 'NR==2 {print $7}')
  load1=$(awk '{print $1}' /proc/loadavg)
  psi_full=$(awk '/^full/ {for (i=1;i<=NF;i++) if ($i ~ /^avg10=/) {sub("avg10=","",$i); print $i}}' /proc/pressure/memory)
  echo "ram avail MiB: $avail load1: $load1 psi-memory-full-avg10: $psi_full"
  if [ "$avail" -ge 4096 ] && awk -v p="$psi_full" 'BEGIN{exit !(p<=2)}'; then
    ok_readings=$((ok_readings + 1))
    [ "$ok_readings" -ge 2 ] && break
  else
    ok_readings=0
  fi
  [ "$waited" -ge 1200 ] && { echo "BLOCKED-env: RAM avail ${avail} MiB load1 ${load1} psi ${psi_full} after 20 min wait" >&2; exit 1; }
  sleep 10; waited=$((waited + 10))
done

FIXTURES="s31-spislaves"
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
