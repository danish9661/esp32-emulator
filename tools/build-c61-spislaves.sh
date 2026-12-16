#!/bin/sh
# Build the ESP32-C61 bridge SPI-slave stimulus app (tools/c61-spislaves/:
# GP-SPI2 spi_master vs MCP3008/MFRC522/NRF24/CC1101 bridge slaves) from
# source with ESP-IDF v5.5.4, pin 735507283d5b2f9fb363a1901172dbd9e847945d,
# target esp32c61, and place app + merged images in esp32c61/firmware/ as
# c61-spislaves.bin / c61-spislaves-merged.bin. Merged offsets and flash
# settings are read from this build's flasher_args.json and verified
# present before merging; SHA-256 are printed. Adapted from
# tools/build-c61-media-fixtures.sh (single fixture) with the lane disk
# gate (abort BLOCKED-disk below 3 GiB free) and the lane RAM gate
# (MemAvailable >=4096 MiB twice + PSI memory full avg10 <=2, bounded
# 30 min poll; load1 logged honestly, never gated).
#   . $IDF_PATH/export.sh        (~/esp-idf-v5.5.4)
#   tools/build-c61-spislaves.sh
# Builds run under .tmp-vitest/projects/ with ninja -j2; the build dir
# is deleted after the merge (tight-disk lane), logs kept.
set -eu
cd "$(dirname "$0")/.."
IDF_COMMIT=735507283d5b2f9fb363a1901172dbd9e847945d
OUTDIR=esp32c61/firmware
FIX=c61-spislaves

: "${IDF_PATH:?source ESP-IDF v5.5.4 export.sh first}"
got=$(git -C "$IDF_PATH" rev-parse HEAD)
[ "$got" = "$IDF_COMMIT" ] || { echo "IDF_PATH is at $got, need $IDF_COMMIT (v5.5.4)" >&2; exit 1; }
mkdir -p "$OUTDIR" .tmp-vitest/projects .tmp-vitest/logs

# Disk gate (lane rule): abort BLOCKED-disk at build start if <3 GiB
# free; re-checked before and after the build, preserving prior outputs.
disk_gate() {
  free_mb=$(df -P . | awk 'NR==2 {print int($4/1024)}')
  echo "disk avail MiB: $free_mb"
  [ "$free_mb" -ge 3072 ] || { echo "BLOCKED-disk: disk avail ${free_mb}MiB < 3072MiB (3G)" >&2; exit 1; }
}
disk_gate

# RAM gate (lane memory rule, user-corrected): poll (bounded 30 min,
# 45 s cadence) until >=4096 MiB available on two consecutive readings
# with PSI memory full avg10 <=2. load1 is logged honestly but not
# gated (parallel lanes may exceed guidance). Hard floor 2048 MiB:
# never proceed below (the wait covers the whole <4096 band).
waited=0
ok_readings=0
while :; do
  avail=$(free -m | awk 'NR==2 {print $7}')
  load1=$(awk '{print $1}' /proc/loadavg)
  psi_full=$(awk '/^full / {v=$2; sub("avg10=", "", v); print v}' /proc/pressure/memory)
  echo "ram avail MiB: $avail load1: $load1 psi_full_avg10: $psi_full"
  if [ "$avail" -ge 2048 ] && [ "$avail" -ge 4096 ] && awk -v p="$psi_full" 'BEGIN{exit !(p<=2)}'; then
    ok_readings=$((ok_readings + 1))
    [ "$ok_readings" -ge 2 ] && break
  else
    ok_readings=0
  fi
  [ "$waited" -ge 1800 ] && { echo "BLOCKED-env: RAM avail ${avail} MiB load1 ${load1} psi ${psi_full} after 30 min wait" >&2; exit 1; }
  sleep 45; waited=$((waited + 45))
done

# esptool 4.x spells the operation merge_bin with --flash_mode
# options, 5.x merge-bin with dashed --flash-mode; probe once.
if esptool.py merge_bin --help >/dev/null 2>&1; then
  ESPTOOL_MERGE=underscore
else
  ESPTOOL_MERGE=dashed
fi
echo "esptool merge spelling: $ESPTOOL_MERGE"

disk_gate
B=.tmp-vitest/projects/$FIX
rm -rf "$B"; mkdir -p .tmp-vitest/projects
cp -R "tools/$FIX" "$B"
rm -rf "$B/build" "$B/sdkconfig" "$B/sdkconfig.old" "$B/managed_components"
log="$PWD/.tmp-vitest/logs/$FIX-build.log"
: >"$log"
(cd "$B" && idf.py set-target esp32c61 >>"$log" 2>&1 && ninja -j2 -C build >>"$log" 2>&1)
app=$(printf '%s' "$FIX" | tr - _).bin
cp "$B/build/$app" "$OUTDIR/$FIX.bin"
echo "built $OUTDIR/$FIX.bin"
sha256sum "$B/build/$app" "$OUTDIR/$FIX.bin" "$B/build/bootloader/bootloader.bin" "$B/build/partition_table/partition-table.bin"
# Read merged offsets (and flash settings) from this build's
# flasher_args.json; assert bootloader/ptable/app are all present.
set -- $(python3 - "$B/build/flasher_args.json" "$app" <<'PYEOF'
import json, sys
args = json.load(open(sys.argv[1]))
files = args.get("flash_files", {})
def off_for(name):
    for off, f in files.items():
        if f.endswith(name):
            return off
    raise SystemExit(f"flasher_args missing entry ending {name}: {files}")
offs = [off_for("bootloader.bin"), off_for("partition-table.bin"), off_for(sys.argv[2])]
fs = args.get("flash_settings", {}) or {}
mode = fs.get("flash_mode", "dio")
freq = fs.get("flash_freq", "80m")
size = fs.get("flash_size", "4MB")
print(" ".join(offs + [mode, freq, size]))
PYEOF
)
echo "flasher_args offsets OK: bootloader $1 partition-table $2 app $3 (mode $4 freq $5 size $6)"
if [ "$ESPTOOL_MERGE" = underscore ]; then
  esptool.py --chip esp32c61 merge_bin --flash_mode "$4" --flash_freq "$5" --flash_size "$6" \
    --output "$OUTDIR/$FIX-merged.bin.fix" \
    "$1" "$B/build/bootloader/bootloader.bin" \
    "$2" "$B/build/partition_table/partition-table.bin" \
    "$3" "$B/build/$app" >/dev/null
else
  esptool.py --chip esp32c61 merge-bin --flash-mode "$4" --flash-freq "$5" --flash-size "$6" \
    --output "$OUTDIR/$FIX-merged.bin.fix" \
    "$1" "$B/build/bootloader/bootloader.bin" \
    "$2" "$B/build/partition_table/partition-table.bin" \
    "$3" "$B/build/$app" >/dev/null
fi
mv "$OUTDIR/$FIX-merged.bin.fix" "$OUTDIR/$FIX-merged.bin"
echo "merged $OUTDIR/$FIX-merged.bin"
sha256sum "$OUTDIR/$FIX-merged.bin"
# Tight-disk lane: the merged/app bins above are the deliverables;
# drop this fixture's build tree.
rm -rf "$B"
disk_gate
