#!/bin/sh
# Build the ESP32-C61 security/advanced IDF fixture v2
# (tools/c61-sec/, AES stage added) from source with ESP-IDF v5.5.4,
# pin 735507283d5b2f9fb363a1901172dbd9e847945d, target esp32c61, in
# two variants:
#   stock  (sdkconfig.defaults as committed, SPIRAM off)
#          -> esp32c61/firmware/c61-sec2.bin / c61-sec2-merged.bin
#   psram  (scratch sdkconfig.defaults += CONFIG_SPIRAM=y +
#           QUAD/40M, the esp32c61 Kconfig.spiram defaults in
#           components/esp_psram/esp32c61/Kconfig.spiram:1-38; the
#           mode the engine PSRAM lane (E6, md 93fa06df) models)
#          -> esp32c61/firmware/c61-sec2-psram.bin /
#             c61-sec2-psram-merged.bin
# The committed v1 images (c61-sec.bin / c61-sec-merged.bin) are
# never overwritten. Merged offsets (bootloader / partition table /
# app) are read from each build's flasher_args.json and verified
# present before merging; SHA-256 are printed for app/bootloader/
# ptable/merged per variant.
#   . $IDF_PATH/export.sh
#   tools/build-c61-sec2.sh [stock|psram|all]   (default all)
# Builds run under .tmp-vitest/projects/ with ninja -j2; each build
# dir is deleted after its merge (tight-disk lane), logs kept in
# .tmp-vitest/logs/.
set -eu
cd "$(dirname "$0")/.."
IDF_COMMIT=735507283d5b2f9fb363a1901172dbd9e847945d
OUTDIR=esp32c61/firmware
VARIANT=${1:-all}

: "${IDF_PATH:?source ESP-IDF v5.5.4 export.sh first}"
got=$(git -C "$IDF_PATH" rev-parse HEAD)
[ "$got" = "$IDF_COMMIT" ] || { echo "IDF_PATH is at $got, need $IDF_COMMIT (v5.5.4)" >&2; exit 1; }
mkdir -p "$OUTDIR" .tmp-vitest/projects .tmp-vitest/logs

# Disk gate: abort if <3 GiB free; re-checked after each build.
disk_gate() {
  free_mb=$(df -P . | awk 'NR==2 {print int($4/1024)}')
  echo "disk avail MiB: $free_mb"
  [ "$free_mb" -ge 3072 ] || { echo "BLOCKED-disk: disk avail ${free_mb}MiB < 3072MiB (3G)" >&2; exit 1; }
}
disk_gate

# RAM gate (lane memory rule): poll (bounded ~30 min at 45 s) until
# MemAvailable >=4096 MiB on two consecutive readings with PSI full
# avg10 <=2, logging each check (load1 logged honestly; the <=12
# load guidance does not block when memory/PSI pass). Never proceed
# below the 2048 MiB hard floor (the 4096 MiB target subsumes it).
ram_gate() {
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
    [ "$waited" -ge 1800 ] && { echo "BLOCKED-env: RAM avail ${avail} MiB load1 ${load1} psi ${psi_full} after ~30 min wait" >&2; exit 1; }
    sleep 45; waited=$((waited + 45))
  done
}

build_variant() {
  name=$1; psram=$2; outapp=$3; outmerged=$4
  echo "=== c61-sec2 variant: $name (psram=$psram) ==="
  ram_gate
  B=.tmp-vitest/projects/c61-sec2-$name
  rm -rf "$B"; mkdir -p .tmp-vitest/projects
  cp -R tools/c61-sec "$B"
  rm -rf "$B/build" "$B/sdkconfig" "$B/sdkconfig.old" "$B/managed_components"
  if [ "$psram" = y ]; then
    cat >> "$B/sdkconfig.defaults" <<'EOF'
# v2 PSRAM variant only (injected by tools/build-c61-sec2.sh; the
# committed sdkconfig.defaults stays SPIRAM-off). Quad/40M are the
# esp32c61 Kconfig.spiram defaults, stated explicitly here.
CONFIG_SPIRAM=y
CONFIG_SPIRAM_MODE_QUAD=y
CONFIG_SPIRAM_SPEED_40M=y
EOF
    echo "psram variant: appended CONFIG_SPIRAM=y/QUAD/40M to scratch sdkconfig.defaults"
  fi
  log="$PWD/.tmp-vitest/logs/c61-sec2-$name-build.log"
  : >"$log"
  echo "build log: $log"
  (cd "$B" && idf.py set-target esp32c61 >>"$log" 2>&1 && ninja -j2 -C build >>"$log" 2>&1)
  if grep -q '^CONFIG_SPIRAM=y' "$B/sdkconfig"; then spiram_state=y; else spiram_state=n; fi
  echo "variant $name: CONFIG_SPIRAM in generated sdkconfig = $spiram_state"
  if [ "$spiram_state" != "$psram" ]; then
    echo "BLOCKED-config: variant $name SPIRAM mismatch (want psram=$psram, got $spiram_state)" >&2; exit 1
  fi
  app=c61_sec.bin
  cp "$B/build/$app" "$OUTDIR/$outapp"
  echo "built $OUTDIR/$outapp"
  sha256sum "$B/build/$app" "$OUTDIR/$outapp" "$B/build/bootloader/bootloader.bin" "$B/build/partition_table/partition-table.bin"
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
      --output "$OUTDIR/$outmerged.fix" \
      "$1" "$B/build/bootloader/bootloader.bin" \
      "$2" "$B/build/partition_table/partition-table.bin" \
      "$3" "$B/build/$app" >/dev/null
  else
    esptool.py --chip esp32c61 merge-bin --flash-mode "$4" --flash-freq "$5" --flash-size "$6" \
      --output "$OUTDIR/$outmerged.fix" \
      "$1" "$B/build/bootloader/bootloader.bin" \
      "$2" "$B/build/partition_table/partition-table.bin" \
      "$3" "$B/build/$app" >/dev/null
  fi
  mv "$OUTDIR/$outmerged.fix" "$OUTDIR/$outmerged"
  echo "merged $OUTDIR/$outmerged"
  sha256sum "$OUTDIR/$outmerged"
  # Tight-disk lane: the merged/app bins above are the deliverables;
  # drop the build tree.
  rm -rf "$B"
  disk_gate
}

case "$VARIANT" in
  stock) build_variant stock n c61-sec2.bin c61-sec2-merged.bin ;;
  psram) build_variant psram y c61-sec2-psram.bin c61-sec2-psram-merged.bin ;;
  all)
    build_variant stock n c61-sec2.bin c61-sec2-merged.bin
    build_variant psram y c61-sec2-psram.bin c61-sec2-psram-merged.bin
    ;;
  *) echo "usage: tools/build-c61-sec2.sh [stock|psram|all]" >&2; exit 2 ;;
esac
echo "c61-sec2 builds done ($VARIANT)"
