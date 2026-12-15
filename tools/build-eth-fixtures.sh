#!/bin/sh
# Build the IDF Ethernet (`examples/ethernet/basic`) guest fixtures for
# classic ESP32 EMAC (eth-classic) and ESP32-P4 GMAC (eth-p4) from the
# pristine ESP-IDF v5.5.4 example, pin
# 735507283d5b2f9fb363a1901172dbd9e847945d, with only the per-target
# sdkconfig.defaults in tools/eth-{classic,p4}/ overlaid (LAN87xx PHY —
# see those READMEs), and place app + merged images in
# esp32/firmware/ resp. esp32p4/firmware/. Merged offsets are read
# from each build's flasher_args.json (bootloader / partition-table /
# app entries) and verified present before merging; every build's
# bootloader/ptable SHA-256 is printed.
#   . $IDF_PATH/export.sh        (or the manual env in
#   docs/evidence/eth-fixtures/README.md)
#   tools/build-eth-fixtures.sh
#   ONLY=eth-p4 tools/build-eth-fixtures.sh   # one fixture
# Builds run under .tmp-vitest/projects/ with ninja -j2; each
# fixture's build dir is deleted after its merge (tight-disk lane),
# logs kept in .tmp-vitest/logs/.
set -eu
cd "$(dirname "$0")/.."
IDF_COMMIT=735507283d5b2f9fb363a1901172dbd9e847945d

: "${IDF_PATH:?source ESP-IDF v5.5.4 export.sh first}"
got=$(git -C "$IDF_PATH" rev-parse HEAD)
[ "$got" = "$IDF_COMMIT" ] || { echo "IDF_PATH is at $got, need $IDF_COMMIT (v5.5.4)" >&2; exit 1; }
mkdir -p .tmp-vitest/projects .tmp-vitest/logs

# Disk gate: re-check before EACH build phase; abort that phase
# BLOCKED-disk if <6 GiB free, preserving prior outputs.
disk_gate() {
  free_mb=$(df -P . | awk 'NR==2 {print int($4/1024)}')
  echo "disk avail MiB: $free_mb"
  [ "$free_mb" -ge 6144 ] || { echo "BLOCKED-disk: disk avail ${free_mb}MiB < 6144MiB (6G)" >&2; exit 1; }
}
disk_gate

# RAM/load gate (fixtures#4 precedent, 5120 MiB): wait bounded 20 min
# until >=5120 MiB available and load1 <= 12, logging each check.
waited=0
while :; do
  avail=$(free -m | awk 'NR==2 {print $7}')
  load1=$(awk '{print int($1)}' /proc/loadavg)
  echo "ram avail MiB: $avail load1: $load1"
  [ "$avail" -ge 5120 ] && [ "$load1" -le 12 ] && break
  [ "$waited" -ge 1200 ] && { echo "BLOCKED-env: RAM avail ${avail} MiB load1 ${load1} after 20 min wait" >&2; exit 1; }
  sleep 10; waited=$((waited + 10))
done

FIXTURES="eth-classic eth-p4"
[ -n "${ONLY:-}" ] && FIXTURES=$ONLY

for fix in $FIXTURES; do
  case "$fix" in
    eth-classic) target=esp32;   outdir=esp32/firmware;   outname=esp32-eth-classic ;;
    eth-p4)      target=esp32p4; outdir=esp32p4/firmware; outname=esp32-eth-p4 ;;
    *) echo "unknown fixture $fix" >&2; exit 1 ;;
  esac
  disk_gate
  B=.tmp-vitest/projects/$fix
  rm -rf "$B"; mkdir -p .tmp-vitest/projects
  cp -R "$IDF_PATH/examples/ethernet/basic" "$B"
  cp "tools/$fix/sdkconfig.defaults" "$B/sdkconfig.defaults"
  rm -rf "$B/build" "$B/sdkconfig" "$B/sdkconfig.old" "$B/managed_components" "$B/sdkconfig.ci."*
  log="$PWD/.tmp-vitest/logs/$fix-build.log"
  : >"$log"
  (cd "$B" && idf.py set-target "$target" >>"$log" 2>&1 && ninja -j2 -C build >>"$log" 2>&1)
  app=ethernet_basic.bin
  mkdir -p "$outdir"
  cp "$B/build/$app" "$outdir/$outname.bin"
  echo "built $outdir/$outname.bin"
  sha256sum "$B/build/$app" "$outdir/$outname.bin" "$B/build/bootloader/bootloader.bin" "$B/build/partition_table/partition-table.bin"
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
size = fs.get("flash_size", "2MB")
print(" ".join(offs + [mode, freq, size]))
PYEOF
)
  echo "flasher_args offsets OK: bootloader $1 partition-table $2 app $3 (mode $4 freq $5 size $6)"
  # esptool 4.x spells the operation merge_bin with --flash_mode
  # options, 5.x merge-bin with dashed --flash-mode; probe and match.
  if esptool.py merge_bin --help >/dev/null 2>&1; then
    esptool.py --chip "$target" merge_bin --flash_mode "$4" --flash_freq "$5" --flash_size "$6" \
      --output "$outdir/$outname-merged.bin.fix" \
      "$1" "$B/build/bootloader/bootloader.bin" \
      "$2" "$B/build/partition_table/partition-table.bin" \
      "$3" "$B/build/$app" >/dev/null
  else
    esptool.py --chip "$target" merge-bin --flash-mode "$4" --flash-freq "$5" --flash-size "$6" \
      --output "$outdir/$outname-merged.bin.fix" \
      "$1" "$B/build/bootloader/bootloader.bin" \
      "$2" "$B/build/partition_table/partition-table.bin" \
      "$3" "$B/build/$app" >/dev/null
  fi
  mv "$outdir/$outname-merged.bin.fix" "$outdir/$outname-merged.bin"
  echo "merged $outdir/$outname-merged.bin"
  sha256sum "$outdir/$outname-merged.bin"
  # Tight-disk lane: the merged/app bins above are the deliverables;
  # drop this fixture's build tree before the next phase.
  rm -rf "$B"
  disk_gate
done
