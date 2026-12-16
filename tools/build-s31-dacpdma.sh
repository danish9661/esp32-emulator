#!/bin/sh
# Build the ESP32-S31 DAC PDMA streaming fixture (s31-dacpdma) from
# source with ESP-IDF v6.1 pin fff9895c82d744c7237be8847347bdd1b07c6643
# (same pin as tools/build-s31-btc.sh) and place the app + merged
# images in DIR (default esp32s31/firmware/). The guest is a
# raw-register replication of the IDF master generic DAC-DMA driver
# sequence (that driver does not exist at the v6.1 pin); see
# tools/s31-dacpdma/main/main.c for citations.
#   Manual env (proven recipe, docs/evidence/s31-btc-fixture):
#   export IDF_PATH=<idf-v6.1-tree> \
#     IDF_PYTHON_ENV_PATH=$HOME/.espressif/python_env/idf6.1_py3.14_env \
#     ESP_IDF_VERSION=6.1 ESP_ROM_ELF_DIR=$HOME/.espressif/tools/esp-rom-elfs/20241011
#   export PATH=$IDF_PYTHON_ENV_PATH/bin:$HOME/.espressif/tools/riscv32-esp-elf/esp-15.2.0_20251204/riscv32-esp-elf/bin:$IDF_PATH/tools:$PATH
#   sh tools/build-s31-dacpdma.sh [DIR]
# Builds run under .tmp-vitest/projects/ with ninja -j2; the build
# dir is deleted after merging, logs and the app ELF are kept under
# .tmp-vitest/ for the native-boot proof.
set -eu
cd "$(dirname "$0")/.."
DIR=${1:-esp32s31/firmware}
IDF_COMMIT=fff9895c82d744c7237be8847347bdd1b07c6643
FIX=s31-dacpdma

: "${IDF_PATH:?source ESP-IDF v6.1 export.sh or the manual env first}"
got=$(git -C "$IDF_PATH" rev-parse HEAD)
[ "$got" = "$IDF_COMMIT" ] || { echo "IDF_PATH is at $got, need $IDF_COMMIT (v6.1)" >&2; exit 1; }
mkdir -p "$DIR" .tmp-vitest/projects .tmp-vitest/logs

disk_gate() {
  free_mb=$(df -P . | awk 'NR==2 {print int($4/1024)}')
  echo "disk avail MiB: $free_mb"
  [ "$free_mb" -ge 3072 ] || { echo "BLOCKED-disk: disk avail ${free_mb}MiB < 3072MiB (3G)" >&2; exit 1; }
}
disk_gate

# Memory rule (2026-12-16): start heavy phases only at MemAvailable
# >= 4096 MiB (two readings) with PSI full avg10 <= 2; load is logged
# for honesty but does not gate when memory+PSI pass.
memavail_kb() { awk '/MemAvailable/ {print $2}' /proc/meminfo; }
psi_full10() { awk '/^full/ {for (i=1;i<=NF;i++) if ($i~/^avg10=/) {sub("avg10=","",$i); print int($i)}}' /proc/pressure/memory; }
waited=0
while :; do
  a1=$(memavail_kb); p1=$(psi_full10); l1=$(awk '{print $1}' /proc/loadavg)
  echo "ram avail KiB: $a1 load1: $l1 psi_full_avg10: $p1"
  if [ "$a1" -ge 4194304 ] && [ "$p1" -le 2 ]; then
    sleep 5
    a2=$(memavail_kb); p2=$(psi_full10); l2=$(awk '{print $1}' /proc/loadavg)
    echo "ram avail KiB (2nd): $a2 load1: $l2 psi_full_avg10: $p2"
    if [ "$a2" -ge 4194304 ] && [ "$p2" -le 2 ]; then break; fi
  fi
  [ "$waited" -ge 1200 ] && { echo "BLOCKED-env: MemAvailable/PSI gate unmet after 20 min wait" >&2; exit 1; }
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
esptool.py --chip esp32s31 merge-bin --flash-mode dio --flash-freq 80m --flash-size 2MB \
  --output "$DIR/$FIX-merged.bin.fix" \
  0x2000 "$B/build/bootloader/bootloader.bin" \
  0x8000 "$B/build/partition_table/partition-table.bin" \
  0x10000 "$B/build/$app" >/dev/null
mv "$DIR/$FIX-merged.bin.fix" "$DIR/$FIX-merged.bin"
echo "merged $DIR/$FIX-merged.bin"
sha256sum "$DIR/$FIX-merged.bin"
disk_gate
