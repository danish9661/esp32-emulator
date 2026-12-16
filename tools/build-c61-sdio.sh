#!/bin/sh
# Build the ESP32-C61 SDIO-slave packet-echo IDF fixture (tools/c61-sdio/)
# from source with ESP-IDF v5.5.4, pin
# 735507283d5b2f9fb363a1901172dbd9e847945d, target esp32c61, and place
# app + merged images in esp32c61/firmware/ as c61-sdio.bin /
# c61-sdio-merged.bin. Merged offsets (bootloader / partition table /
# app) are read from the build's flasher_args.json and verified
# present before merging; bootloader/ptable/app SHA-256 are printed.
#   . $IDF_PATH/export.sh
#   tools/build-c61-sdio.sh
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

# Disk gate: abort if <2560 MiB (2.5 GiB) free; re-checked after the
# build. This lane ran at ~3.3-3.9 GiB free, below the 6 GiB gate of
# build-c61-sec.sh; the scratch build tree is deleted after merge.
disk_gate() {
  free_mb=$(df -P . | awk 'NR==2 {print int($4/1024)}')
  echo "disk avail MiB: $free_mb"
  [ "$free_mb" -ge 2560 ] || { echo "BLOCKED-disk: disk avail ${free_mb}MiB < 2560MiB (2.5G)" >&2; exit 1; }
}
disk_gate

# RAM gate (lane memory rule): wait (bounded 20 min) until
# MemAvailable >=4096 MiB on two consecutive readings with PSI full
# avg10 <=2, logging each check (load1 logged honestly; parallel
# storms may exceed the <=12 guidance and do not block launch when
# memory/PSI pass). Hard floor 2048 MiB (never proceed below), wait
# in the 2048-4096 band.
waited=0
ok_readings=0
while :; do
  avail=$(free -m | awk 'NR==2 {print $7}')
  load1=$(awk '{print $1}' /proc/loadavg)
  psi_full=$(awk '/^full/{print $2}' /proc/pressure/memory | sed 's/avg10=//')
  echo "ram avail MiB: $avail load1: $load1 psi_full_avg10: $psi_full"
  if [ "$avail" -ge 4096 ] && awk -v p="$psi_full" 'BEGIN{exit !(p<=2)}'; then
    ok_readings=$((ok_readings + 1))
    [ "$ok_readings" -ge 2 ] && break
  else
    ok_readings=0
  fi
  [ "$avail" -lt 2048 ] && { echo "BLOCKED-env: RAM avail ${avail} MiB below 2048MiB hard floor" >&2; exit 1; }
  [ "$waited" -ge 1200 ] && { echo "BLOCKED-env: RAM avail ${avail} MiB load1 ${load1} psi ${psi_full} after 20 min wait" >&2; exit 1; }
  sleep 10; waited=$((waited + 10))
done

B=.tmp-vitest/projects/c61-sdio
rm -rf "$B"; mkdir -p .tmp-vitest/projects
cp -R tools/c61-sdio "$B"
rm -rf "$B/build" "$B/sdkconfig" "$B/sdkconfig.old" "$B/managed_components"
log="$PWD/.tmp-vitest/logs/c61-sdio-build.log"
: >"$log"
echo "build log: $log"
(cd "$B" && idf.py set-target esp32c61 >>"$log" 2>&1 && ninja -j2 -C build >>"$log" 2>&1)
app=c61_sdio.bin
cp "$B/build/$app" "$OUTDIR/c61-sdio.bin"
echo "built $OUTDIR/c61-sdio.bin"
sha256sum "$B/build/$app" "$OUTDIR/c61-sdio.bin" "$B/build/bootloader/bootloader.bin" "$B/build/partition_table/partition-table.bin"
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
    --output "$OUTDIR/c61-sdio-merged.bin.fix" \
    "$1" "$B/build/bootloader/bootloader.bin" \
    "$2" "$B/build/partition_table/partition-table.bin" \
    "$3" "$B/build/$app" >/dev/null
else
  esptool.py --chip esp32c61 merge-bin --flash-mode "$4" --flash-freq "$5" --flash-size "$6" \
    --output "$OUTDIR/c61-sdio-merged.bin.fix" \
    "$1" "$B/build/bootloader/bootloader.bin" \
    "$2" "$B/build/partition_table/partition-table.bin" \
    "$3" "$B/build/$app" >/dev/null
fi
mv "$OUTDIR/c61-sdio-merged.bin.fix" "$OUTDIR/c61-sdio-merged.bin"
echo "merged $OUTDIR/c61-sdio-merged.bin"
sha256sum "$OUTDIR/c61-sdio-merged.bin"
# Tight-disk lane: the merged/app bins above are the deliverables;
# drop the build tree.
rm -rf "$B"
disk_gate
