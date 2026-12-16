#!/bin/sh
# Build the ESP32-C5 / P4 / S31 LP-core FIXEDBIN fixtures from the IDF
# lp_core/lp_timer_interrupt example (tools/lp-c5, tools/lp-p4,
# tools/s31-lp: HP prints LP5_BOOT_<chip>, the example banner
# "LP core loaded with firmware and running successfully", each new
# "Interrupt count: N" once, LP5_DONE_<chip> at N>=6; LP program is the
# example's own lp_timer increment in shared RAM).
#   C5/P4: ESP-IDF v5.5.4 (~/esp-idf-v5.5.4), riscv esp-14.2.0_20260121.
#   S31:   ESP-IDF v6.1 pin fff9895c82d744c7237be8847347bdd1b07c6643
#          (--preview esp32s31), riscv esp-15.2.0_20251204.
# Env is manual (precedent tools/build-s31-fixtures5.sh): export
# IDF_PATH / IDF_PYTHON_ENV_PATH / ESP_ROM_ELF_DIR and put the idf
# python env + riscv toolchain bin + $IDF_PATH/tools on PATH first.
#   ONLY=lp-c5  sh tools/build-lp-fixtures.sh
#   ONLY=lp-p4  sh tools/build-lp-fixtures.sh
#   ONLY=s31-lp sh tools/build-lp-fixtures.sh
# Outputs: esp32{c5,p4,s31}/firmware/lp-{c5,p4,s31}.bin and
# lp-{c5,p4,s31}-merged.bin (offsets verified against flasher_args.json).
# Builds run under .tmp-vitest/projects/ with ninja -j2; each build
# tree is deleted after its merge (tight-disk lane), logs kept.
set -eu
cd "$(dirname "$0")/.."
: "${IDF_PATH:?set IDF_PATH (manual env, see header)}"
: "${ONLY:?set ONLY=lp-c5|lp-p4|s31-lp}"
mkdir -p .tmp-vitest/projects .tmp-vitest/logs

disk_gate() {
  free_mb=$(df -P . | awk 'NR==2 {print int($4/1024)}')
  echo "disk avail MiB: $free_mb"
  [ "$free_mb" -ge 6144 ] || { echo "BLOCKED-disk: disk avail ${free_mb}MiB < 6144MiB (6G)" >&2; exit 1; }
}
disk_gate

# Lane memory rule: wait in the 2048-4096 MiB band; proceed at
# >=4096 MiB twice. load1>12 (parallel lanes) is advisory only when
# MemAvailable>=4096 twice AND PSI memory-full avg10 <=2 (the lane's
# pause conditions); the C5/P4 launches satisfied load1<=12 as well.
waited=0
ok_readings=0
while :; do
  avail=$(free -m | awk 'NR==2 {print $7}')
  load1=$(awk '{print $1}' /proc/loadavg)
  psi_full=$(awk '/^full/{print $2}' /proc/pressure/memory | sed 's/avg10=//')
  echo "ram avail MiB: $avail load1: $load1 psi_mem_full_avg10: $psi_full"
  if [ "$avail" -ge 4096 ] && awk -v p="$psi_full" 'BEGIN{exit !(p<=2)}'; then
    ok_readings=$((ok_readings + 1))
    [ "$ok_readings" -ge 2 ] && break
  else
    ok_readings=0
  fi
  [ "$waited" -ge 1200 ] && { echo "BLOCKED-env: RAM avail ${avail} MiB / load1 ${load1} psi_full ${psi_full} after 20 min wait" >&2; exit 1; }
  sleep 10; waited=$((waited + 10))
done

case "$ONLY" in
  lp-c5)  TARGET=esp32c5;  OUTDIR=esp32c5/firmware;  OUT=lp-c5;  APP=lp_c5.bin;  PREVIEW="" ;;
  lp-p4)  TARGET=esp32p4;  OUTDIR=esp32p4/firmware;  OUT=lp-p4;  APP=lp_p4.bin;  PREVIEW="" ;;
  s31-lp) TARGET=esp32s31; OUTDIR=esp32s31/firmware; OUT=lp-s31; APP=lp_s31.bin; PREVIEW="--preview"
          got=$(git -C "$IDF_PATH" rev-parse HEAD)
          [ "$got" = "fff9895c82d744c7237be8847347bdd1b07c6643" ] || { echo "IDF_PATH is at $got, need v6.1 pin fff9895c" >&2; exit 1; } ;;
  *) echo "unknown ONLY=$ONLY" >&2; exit 1 ;;
esac

disk_gate
B=.tmp-vitest/projects/$ONLY
rm -rf "$B"; mkdir -p .tmp-vitest/projects
cp -R "tools/$ONLY" "$B"
rm -rf "$B/build" "$B/sdkconfig" "$B/sdkconfig.old" "$B/managed_components"
log="$PWD/.tmp-vitest/logs/$ONLY-build.log"
# shellcheck disable=SC2086
(cd "$B" && idf.py $PREVIEW set-target "$TARGET" >/dev/null && ninja -j2 -C build >"$log" 2>&1)
mkdir -p "$OUTDIR"
cp "$B/build/$APP" "$OUTDIR/$OUT.bin"
echo "built $OUTDIR/$OUT.bin"
sha256sum "$B/build/$APP" "$OUTDIR/$OUT.bin" "$B/build/bootloader/bootloader.bin" "$B/build/partition_table/partition-table.bin"
python3 - "$B/build/flasher_args.json" "$APP" <<'PYEOF'
import json, sys
args = json.load(open(sys.argv[1]))
files = args.get("flash_files", {})
want_names = ["bootloader.bin", "partition-table.bin", sys.argv[2]]
found = {}
for off, name in files.items():
    for w in want_names:
        if name.endswith(w):
            found[w] = off
assert set(found) == set(want_names), f"flasher_args {files!r}, want {want_names!r}"
print("flasher_args offsets OK:", ", ".join(f"{found[w]}={w}" for w in want_names))
with open(".tmp-vitest/logs/flasher-offsets.txt", "w") as fh:
    for w in want_names:
        fh.write(f"{found[w]} {w}\n")
PYEOF
BL_OFF=$(awk '$2=="bootloader.bin"{print $1}' .tmp-vitest/logs/flasher-offsets.txt)
PT_OFF=$(awk '$2=="partition-table.bin"{print $1}' .tmp-vitest/logs/flasher-offsets.txt)
APP_OFF=$(awk -v a="$APP" '$2==a{print $1}' .tmp-vitest/logs/flasher-offsets.txt)
esptool.py --chip "$TARGET" merge_bin --flash_mode dio --flash_freq 80m --flash_size 2MB \
  --output "$OUTDIR/$OUT-merged.bin.fix" \
  "$BL_OFF" "$B/build/bootloader/bootloader.bin" \
  "$PT_OFF" "$B/build/partition_table/partition-table.bin" \
  "$APP_OFF" "$B/build/$APP" >/dev/null 2>&1 \
  || esptool.py --chip "$TARGET" merge-bin --flash-mode dio --flash-freq 80m --flash-size 2MB \
  --output "$OUTDIR/$OUT-merged.bin.fix" \
  "$BL_OFF" "$B/build/bootloader/bootloader.bin" \
  "$PT_OFF" "$B/build/partition_table/partition-table.bin" \
  "$APP_OFF" "$B/build/$APP" >/dev/null
mv "$OUTDIR/$OUT-merged.bin.fix" "$OUTDIR/$OUT-merged.bin"
echo "merged $OUTDIR/$OUT-merged.bin (bootloader@$BL_OFF ptable@$PT_OFF app@$APP_OFF)"
sha256sum "$OUTDIR/$OUT.bin" "$OUTDIR/$OUT-merged.bin"
ls -l "$OUTDIR/$OUT.bin" "$OUTDIR/$OUT-merged.bin"
rm -rf "$B"
disk_gate
echo "OK $ONLY"
