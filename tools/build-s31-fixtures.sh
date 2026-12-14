#!/bin/sh
# Build the ESP32-S31 FIXEDBIN stimulus apps (SDMMC / SD-over-SPI / LCD) from source
# with ESP-IDF v6.1, pin fff9895c82d744c7237be8847347bdd1b07c6643 (same pin as
# tools/fetch-s31-firmware.sh), and place the app images in esp32s31/firmware/.
# The bootloader and partition table are the s31-hello set's (byte-for-byte reuse,
# like the BOARD/SOFTAP sets in fetch-s31-firmware.sh); this script prints their
# SHA-256s from each build so a divergence fails loudly instead of being reused.
#   . $IDF_PATH/export.sh
#   tools/build-s31-fixtures.sh [DIR]      default esp32s31/firmware
# Builds run under .tmp-vitest/projects/ with ninja -j2.
set -eu
cd "$(dirname "$0")/.."
DIR=${1:-esp32s31/firmware}
IDF_COMMIT=fff9895c82d744c7237be8847347bdd1b07c6643

: "${IDF_PATH:?source ESP-IDF v6.1 export.sh first}"
got=$(git -C "$IDF_PATH" rev-parse HEAD)
[ "$got" = "$IDF_COMMIT" ] || { echo "IDF_PATH is at $got, need $IDF_COMMIT (v6.1)" >&2; exit 1; }
mkdir -p "$DIR" .tmp-vitest/projects .tmp-vitest/logs

# RAM gate: wait (bounded 20 min) until >=5120 MiB available, logging each check.
waited=0
while :; do
  avail=$(free -m | awk 'NR==2 {print $7}')
  echo "ram avail MiB: $avail"
  [ "$avail" -ge 5120 ] && break
  [ "$waited" -ge 1200 ] && { echo "BLOCKED-env: RAM avail ${avail} MiB < 5120 after 20 min wait" >&2; exit 1; }
  sleep 10; waited=$((waited + 10))
done

for fix in s31-sdmmc s31-sdspi s31-lcd; do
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
done
