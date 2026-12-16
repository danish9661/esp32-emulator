#!/bin/sh
# Build the ESP32-C61 ADC continuous (DIGI/DMA) IDF fixture
# (tools/c61-adccont/) from source with ESP-IDF v5.5.4, pin
# 735507283d5b2f9fb363a1901172dbd9e847945d (same pin as
# tools/build-c61-fixture.sh), target esp32c61, and place app +
# merged images in esp32c61/firmware/ as c61-adccont.bin /
# c61-adccont-merged.bin. Merged offsets (bootloader / partition
# table / app) are read from the build's flasher_args.json and
# verified present before merging; bootloader/ptable/app SHA-256
# are printed.
#   . $IDF_PATH/export.sh
#   tools/build-c61-adccont.sh
# Builds run under .tmp-vitest/projects/ with ninja -j2; the build
# dir is deleted after the merge (tight-disk lane), logs kept in
# .tmp-vitest/logs/.
set -eu
cd "$(dirname "$0")/.."
IDF_COMMIT=735507283d5b2f9fb363a1901172dbd9e847945d
OUTDIR=esp32c61/firmware

: "${IDF_PATH:?source ESP-IDF v5.5.4 export.sh first}"
got=$(git -C "$IDF_PATH" rev-parse HEAD)
[ "$got" = "$IDF_COMMIT" ] || { echo "IDF_PATH is at $got, need $IDF_COMMIT (v5.5.4)" >&2; exit 1; }
mkdir -p "$OUTDIR" .tmp-vitest/projects .tmp-vitest/logs

# Disk gate: abort if <3 GiB free; re-checked after the build.
disk_gate() {
  free_mb=$(df -P . | awk 'NR==2 {print int($4/1024)}')
  echo "disk avail MiB: $free_mb"
  [ "$free_mb" -ge 3072 ] || { echo "BLOCKED-disk: disk avail ${free_mb}MiB < 3072MiB (3G)" >&2; exit 1; }
}
disk_gate

# RAM gate (lane memory rule): proceed only at MemAvailable
# >=4096 MiB on two consecutive readings with PSI memory full
# avg10 <=2; load1 is logged honestly on every reading (guidance
# <=12, but a pass on memory+PSI proceeds regardless of load).
# Hard floor 2048 MiB (never proceed below), wait in the
# 2048-4096 band. Bounded 20 min, then BLOCKED-env.
waited=0
ok_readings=0
while :; do
  avail=$(free -m | awk 'NR==2 {print $7}')
  load1=$(awk '{print $1}' /proc/loadavg)
  psi_full=$(awk '/^full/ {for (i=1; i<=NF; i++) if ($i ~ /^avg10=/) {split($i, a, "="); print a[2]}}' /proc/pressure/memory)
  echo "ram avail MiB: $avail load1: $load1 psi_full_avg10: $psi_full"
  if [ "$avail" -ge 4096 ] && awk -v p="$psi_full" 'BEGIN{exit !(p<=2)}'; then
    ok_readings=$((ok_readings + 1))
    [ "$ok_readings" -ge 2 ] && break
  else
    ok_readings=0
  fi
  [ "$waited" -ge 1200 ] && { echo "BLOCKED-env: RAM avail ${avail} MiB / PSI full ${psi_full} after 20 min wait" >&2; exit 1; }
  sleep 10; waited=$((waited + 10))
done

B=.tmp-vitest/projects/c61-adccont
rm -rf "$B"; mkdir -p .tmp-vitest/projects
cp -R tools/c61-adccont "$B"
rm -rf "$B/build" "$B/sdkconfig" "$B/sdkconfig.old" "$B/managed_components"
log="$PWD/.tmp-vitest/logs/c61-adccont-build.log"
: >"$log"
(cd "$B" && idf.py set-target esp32c61 >>"$log" 2>&1 && ninja -j2 -C build >>"$log" 2>&1)
app=c61_adccont.bin
cp "$B/build/$app" "$OUTDIR/c61-adccont.bin"
echo "built $OUTDIR/c61-adccont.bin"
sha256sum "$B/build/$app" "$OUTDIR/c61-adccont.bin" "$B/build/bootloader/bootloader.bin" "$B/build/partition_table/partition-table.bin"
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
# esptool 4.x spells the operation merge_bin with --flash_mode
# options, 5.x merge-bin with dashed --flash-mode; probe and match.
if esptool.py merge_bin --help >/dev/null 2>&1; then
  esptool.py --chip esp32c61 merge_bin --flash_mode "$4" --flash_freq "$5" --flash_size "$6" \
    --output "$OUTDIR/c61-adccont-merged.bin.fix" \
    "$1" "$B/build/bootloader/bootloader.bin" \
    "$2" "$B/build/partition_table/partition-table.bin" \
    "$3" "$B/build/$app" >/dev/null
else
  esptool.py --chip esp32c61 merge-bin --flash-mode "$4" --flash-freq "$5" --flash-size "$6" \
    --output "$OUTDIR/c61-adccont-merged.bin.fix" \
    "$1" "$B/build/bootloader/bootloader.bin" \
    "$2" "$B/build/partition_table/partition-table.bin" \
    "$3" "$B/build/$app" >/dev/null
fi
mv "$OUTDIR/c61-adccont-merged.bin.fix" "$OUTDIR/c61-adccont-merged.bin"
echo "merged $OUTDIR/c61-adccont-merged.bin"
sha256sum "$OUTDIR/c61-adccont-merged.bin"
# Tight-disk lane: the merged/app bins above are the deliverables;
# drop the build tree.
rm -rf "$B"
disk_gate
