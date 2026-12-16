#!/bin/sh
# Build the Wi-Fi CSI fixture (tools/wifi-csi) for one chip with ESP-IDF
# v5.5.4 and place app + merged images in .scratch-csi/firmware/ as
# <chip>-csi{,-merged}.bin. Merged offsets come from the build's
# flasher_args.json. The build tree is deleted after the merge
# (tight-disk lane); logs stay in .scratch-csi/logs/.
#   . $IDF_PATH/export.sh       (IDF_PATH must be the v5.5.4 tree)
#   tools/build-wifi-csi.sh <esp32|esp32s3|esp32c3|esp32c6|esp32c5|esp32c61>
set -eu
cd "$(dirname "$0")/.."
CHIP=${1:?"usage: tools/build-wifi-csi.sh <chip>"}
case "$CHIP" in
  esp32|esp32s3|esp32c3|esp32c6|esp32c5|esp32c61) ;;
  *) echo "unsupported chip $CHIP" >&2; exit 2 ;;
esac
: "${IDF_PATH:?source ESP-IDF v5.5.4 export.sh first}"
got=$(git -C "$IDF_PATH" rev-parse HEAD)
want=735507283d5b2f9fb363a1901172dbd9e847945d
[ "$got" = "$want" ] || { echo "IDF_PATH is at $got, need $want (v5.5.4)" >&2; exit 1; }

disk_gate() {
  free_mb=$(df -P . | awk 'NR==2 {print int($4/1024)}')
  echo "disk avail MiB: $free_mb"
  [ "$free_mb" -ge 3072 ] || { echo "BLOCKED-disk: disk avail ${free_mb}MiB < 3072MiB (3G)" >&2; exit 1; }
}
mem_gate() {
  waited=0; ok=0
  while :; do
    avail=$(free -m | awk 'NR==2 {print $7}')
    load1=$(awk '{print $1}' /proc/loadavg)
    psi=$(awk '/^full/ {print $2}' /proc/pressure/memory | sed 's/avg10=//')
    echo "ram avail MiB: $avail load1: $load1 psi-full-avg10: $psi"
    if [ "$avail" -ge 4096 ] && awk -v p="$psi" 'BEGIN{exit !(p<=2)}'; then
      ok=$((ok + 1)); [ "$ok" -ge 2 ] && break
    else ok=0; fi
    [ "$waited" -ge 1200 ] && { echo "BLOCKED-env: RAM avail ${avail} MiB after 20 min" >&2; exit 1; }
    sleep 10; waited=$((waited + 10))
  done
}
mem_gate
disk_gate
# IDF 5.5.4's export.sh only puts the Xtensa toolchain on PATH when its
# tools.json version dir exists; a newer installed dir needs this.
for xt in "$HOME"/.espressif/tools/xtensa-esp-elf/*/xtensa-esp-elf/bin; do
  [ -x "$xt/xtensa-esp32s3-elf-gcc" ] && PATH="$xt:$PATH"
done
export PATH

OUT=.scratch-csi/firmware
mkdir -p "$OUT" .scratch-csi/logs .scratch-csi/projects
B=.scratch-csi/projects/wifi-csi-$CHIP
rm -rf "$B"; mkdir -p "$B"
cp -R tools/wifi-csi/. "$B/"
rm -rf "$B/build" "$B/sdkconfig" "$B/sdkconfig.old" "$B/managed_components"
log="$PWD/.scratch-csi/logs/wifi-csi-$CHIP-build.log"
: >"$log"
(cd "$B" && idf.py set-target "$CHIP" >>"$log" 2>&1 && ninja -j2 -C build >>"$log" 2>&1)
app="wifi-csi.bin"
cp "$B/build/$app" "$OUT/$CHIP-csi.bin"
echo "built $OUT/$CHIP-csi.bin"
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
print(" ".join(offs + [fs.get("flash_mode", "dio"), fs.get("flash_freq", "80m"), fs.get("flash_size", "4MB")]))
PYEOF
)
echo "flasher_args offsets OK: bootloader $1 partition-table $2 app $3 (mode $4 freq $5 size $6)"
if esptool.py merge_bin --help >/dev/null 2>&1; then
  esptool.py --chip "$CHIP" merge_bin --flash_mode "$4" --flash_freq "$5" --flash_size "$6" \
    --output "$OUT/$CHIP-csi-merged.bin.fix" \
    "$1" "$B/build/bootloader/bootloader.bin" \
    "$2" "$B/build/partition_table/partition-table.bin" \
    "$3" "$B/build/$app" >/dev/null
else
  esptool.py --chip "$CHIP" merge-bin --flash-mode "$4" --flash-freq "$5" --flash-size "$6" \
    --output "$OUT/$CHIP-csi-merged.bin.fix" \
    "$1" "$B/build/bootloader/bootloader.bin" \
    "$2" "$B/build/partition_table/partition-table.bin" \
    "$3" "$B/build/$app" >/dev/null
fi
mv "$OUT/$CHIP-csi-merged.bin.fix" "$OUT/$CHIP-csi-merged.bin"
echo "merged $OUT/$CHIP-csi-merged.bin"
sha256sum "$OUT/$CHIP-csi.bin" "$OUT/$CHIP-csi-merged.bin"
ls -l "$OUT/$CHIP-csi.bin" "$OUT/$CHIP-csi-merged.bin"
rm -rf "$B"
disk_gate
