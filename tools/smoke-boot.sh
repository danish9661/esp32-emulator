#!/bin/sh
# Post-release / post-build boot smoke: one committed hello_world image per chip, booted from the
# mask ROM exactly as the hello_* tests in cli/tests/goldens.rs do, checking only that the boot
# reaches app_main and prints its marker. This is the fast (<10 min CI) smoke, not the golden
# suite: no console, instruction-count or audio comparisons.
#
# Usage:
#   tools/smoke-boot.sh CHIP [EMU_DIR [ROM_DIR]]
#     CHIP    esp32 | s3 | c3 | c6 | p4 | s31 | all
#     EMU_DIR directory containing the esp32sim* binaries
#             (default: target/release; a release tarball extracts to esp32sim-<ver>-<arch>/)
#     ROM_DIR directory with the esp32*_rom.elf files (default: $ESP32SIM_ROM_DIR)
#
# Exit status: 0 when every requested chip printed its marker, 1 otherwise.
# Logs of failed runs are printed (tail); full output is kept in a mktemp file.
set -u

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
ROOT=$(CDPATH= cd -- "$SCRIPT_DIR/.." && pwd)
FW="$ROOT/web/wasm/fw/public"
S31_FW="$ROOT/esp32s31/firmware"

if [ $# -lt 1 ] || [ "$1" = "-h" ] || [ "$1" = "--help" ]; then
  sed -n '2,19p' "$0"
  exit 2
fi

CHIP=$1
EMU_DIR=${2:-"$ROOT/target/release"}
ROM_DIR=${3:-"${ESP32SIM_ROM_DIR:-}"}

if [ "$CHIP" = "all" ]; then
  failed=0
  for c in esp32 s3 c3 c6 p4 s31; do
    "$0" "$c" "$EMU_DIR" "$ROM_DIR" || failed=1
  done
  exit "$failed"
fi

if [ -z "$ROM_DIR" ]; then
  echo "smoke[$CHIP]: ROM_DIR is empty; pass it as the third argument or set ESP32SIM_ROM_DIR" >&2
  exit 2
fi

BIN=""
ROM=""
BL=""
PT=""
APP=""
MARKER="Hello world!"
EXTRA=""

case "$CHIP" in
  esp32|classic)
    BIN="$EMU_DIR/esp32sim"
    ROM="$ROM_DIR/esp32_rev300_rom.elf"
    BL="$FW/classic-hello-bootloader.bin"
    PT="$FW/classic-hello-ptable.bin"
    APP="$FW/classic-hello_world.bin"
    # Mirrors hello_world_classic in cli/tests/goldens.rs (esp32dev board, UART0 console).
    set -- --chip esp32 --rom "$ROM" --board esp32dev --boot rom --no-dump --console uart0 \
      --bootloader "$BL" --ptable "$PT" --app "$APP" --max-seconds 3
    ;;
  s3|esp32s3)
    CHIP=s3
    BIN="$EMU_DIR/esp32sim"
    ROM="$ROM_DIR/esp32s3_rev0_rom.elf"
    BL="$FW/hello-bootloader.bin"
    PT="$FW/hello-ptable.bin"
    APP="$FW/hello_world.bin"
    # Mirrors hello_world_s3.
    set -- --rom "$ROM" --board none --boot rom --no-dump --console uart0 \
      --bootloader "$BL" --ptable "$PT" --app "$APP" --max-seconds 3
    ;;
  c3|esp32c3)
    CHIP=c3
    BIN="$EMU_DIR/esp32sim-c3"
    ROM="$ROM_DIR/esp32c3_rev3_rom.elf"
    BL="$FW/c3-hello-bootloader.bin"
    PT="$FW/c3-hello-ptable.bin"
    APP="$FW/c3-hello_world.bin"
    # Mirrors hello_world_c3, including the module's MAC / reset cause / straps.
    set -- --rom "$ROM" --boot rom --flash-mb 4 \
      --mac 3c:84:27:b6:a7:1c --reset-cause 0x15 --strap 0xd \
      --bootloader "$BL" --ptable "$PT" --app "$APP" --max-seconds 3
    ;;
  c6|esp32c6)
    CHIP=c6
    BIN="$EMU_DIR/esp32sim-c6"
    ROM="$ROM_DIR/esp32c6_rev0_rom.elf"
    BL="$FW/c6-hello-bootloader.bin"
    PT="$FW/c6-hello-ptable.bin"
    APP="$FW/c6-hello_world.bin"
    # Mirrors hello_world_c6.
    set -- --rom "$ROM" --boot rom --flash-mb 4 \
      --mac dc:1e:d5:6e:8c:dc --reset-cause 0x15 --strap 0x6e \
      --bootloader "$BL" --ptable "$PT" --app "$APP" --max-seconds 3
    ;;
  p4|esp32p4)
    CHIP=p4
    BIN="$EMU_DIR/esp32sim-p4"
    ROM="$ROM_DIR/esp32p4_rev0_rom.elf"
    BL="$FW/p4-hello-bootloader.bin"
    PT="$FW/p4-hello-ptable.bin"
    APP="$FW/p4-hello_world.bin"
    # Mirrors hello_world_p4 (ECO0 ROM, rev < 3 image; no explicit console flags there).
    set -- --rom "$ROM" --flash-mb 2 \
      --bootloader "$BL" --ptable "$PT" --app "$APP" --max-seconds 3
    ;;
  s31|esp32s31)
    CHIP=s31
    BIN="$EMU_DIR/esp32sim-s31"
    ROM="$ROM_DIR/esp32s31_rev0_rom.elf"
    BL="$S31_FW/s31-hello-bootloader.bin"
    PT="$S31_FW/s31-hello-ptable.bin"
    APP="$S31_FW/s31-hello_world.bin"
    # Mirrors hello_s31_flash_16mb: the S31 devkit's 16 MiB part and UART0 console.
    set -- --rom "$ROM" --boot rom --flash-mb 16 --console uart0 --no-dump \
      --bootloader "$BL" --ptable "$PT" --app "$APP" --max-seconds 2
    ;;
  *)
    echo "smoke: unknown chip '$CHIP' (expected esp32, s3, c3, c6, p4, s31 or all)" >&2
    exit 2
    ;;
esac

for f in "$BIN" "$ROM" "$BL" "$PT" "$APP"; do
  if [ ! -f "$f" ]; then
    echo "smoke[$CHIP]: missing required file: $f" >&2
    exit 2
  fi
done

LOG=$(mktemp "${TMPDIR:-/tmp}/esp32sim-smoke-$CHIP.XXXXXX.log" 2>/dev/null || mktemp)
# A hung emulator must not eat the CI job; --max-seconds bounds guest time, this bounds wall time.
if command -v timeout >/dev/null 2>&1; then
  timeout --kill-after=10 180 "$BIN" "$@" >"$LOG" 2>&1
  RC=$?
else
  "$BIN" "$@" >"$LOG" 2>&1
  RC=$?
fi

if [ "$RC" -eq 0 ] && grep -Fq "$MARKER" "$LOG"; then
  printf 'SMOKE PASS chip=%s marker="%s" log=%s\n' "$CHIP" "$MARKER" "$LOG"
  exit 0
fi

echo "SMOKE FAIL chip=$CHIP rc=$RC marker=$MARKER" >&2
# Surface the boot log tail in the CI annotation; keep the full log path for the artifacts.
tail -n 60 "$LOG" >&2
echo "full log: $LOG" >&2
exit 1
