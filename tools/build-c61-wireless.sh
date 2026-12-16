#!/bin/sh
# Build the ESP32-C61 wireless IDF fixtures (tools/c61-wifi,
# tools/c61-ble, tools/c61-espnow) from source with ESP-IDF v5.5.4,
# pin 735507283d5b2f9fb363a1901172dbd9e847945d, target esp32c61, and
# place app + merged images in esp32c61/firmware/ as
# c61-{wifi,ble,espnow}{,-merged}.bin (plus c61-ble-symbols.elf).
# Merged offsets (bootloader / partition table / app) are read from
# each build's flasher_args.json and verified present before
# merging; bootloader/ptable/app SHA-256 are printed.
#   . $IDF_PATH/export.sh       (IDF_PATH must be the v5.5.4 tree)
#   tools/build-c61-wireless.sh [wifi|ble|espnow|all]
# Builds run under .tmp-vitest/projects/ with ninja -j2; each build
# dir is deleted after its merge (tight-disk lane), logs kept in
# .tmp-vitest/logs/, and the BLE app ELF is kept at
# .tmp-vitest/c61-ble.elf for nm evidence.
set -eu
cd "$(dirname "$0")/.."
IDF_COMMIT=735507283d5b2f9fb363a1901172dbd9e847945d
OUTDIR=esp32c61/firmware
WHICH=${1:-all}

: "${IDF_PATH:?source ESP-IDF v5.5.4 export.sh first}"
got=$(git -C "$IDF_PATH" rev-parse HEAD)
[ "$got" = "$IDF_COMMIT" ] || { echo "IDF_PATH is at $got, need $IDF_COMMIT (v5.5.4)" >&2; exit 1; }
mkdir -p "$OUTDIR" .tmp-vitest/projects .tmp-vitest/logs

# Disk gate: abort below 3.5 GiB free; re-checked after each fixture.
disk_gate() {
  free_mb=$(df -P . | awk 'NR==2 {print int($4/1024)}')
  echo "disk avail MiB: $free_mb"
  [ "$free_mb" -ge 3584 ] || { echo "BLOCKED-disk: disk avail ${free_mb}MiB < 3584MiB (3.5G)" >&2; exit 1; }
}
disk_gate

# RAM gate (lane memory rule, user-corrected): start heavy phases
# only at MemAvailable >=4096 MiB on two readings with memory PSI
# full avg10 <=2; load1 is logged honestly but does NOT gate (sibling
# lanes push load1 to 20-30 while the box still has RAM headroom).
# Hard floor 2048 MiB: never start below it; wait bounded 20 min.
mem_gate() {
  waited=0
  ok_readings=0
  while :; do
    avail=$(free -m | awk 'NR==2 {print $7}')
    load1=$(awk '{print $1}' /proc/loadavg)
    psi=$(awk '/^full/ {print $2}' /proc/pressure/memory | sed 's/avg10=//')
    echo "ram avail MiB: $avail load1: $load1 psi-full-avg10: $psi"
    if [ "$avail" -ge 4096 ] && awk -v p="$psi" 'BEGIN{exit !(p<=2)}'; then
      ok_readings=$((ok_readings + 1))
      [ "$ok_readings" -ge 2 ] && break
    else
      ok_readings=0
    fi
    [ "$waited" -ge 1200 ] && { echo "BLOCKED-env: RAM avail ${avail} MiB psi ${psi} after 20 min wait" >&2; exit 1; }
    sleep 10; waited=$((waited + 10))
  done
}

build_one() {
  fix=$1
  mem_gate
  disk_gate
  B=.tmp-vitest/projects/c61-$fix
  rm -rf "$B"; mkdir -p .tmp-vitest/projects
  cp -R "tools/c61-$fix" "$B"
  rm -rf "$B/build" "$B/sdkconfig" "$B/sdkconfig.old" "$B/managed_components"
  log="$PWD/.tmp-vitest/logs/c61-$fix-build.log"
  : >"$log"
  (cd "$B" && idf.py set-target esp32c61 >>"$log" 2>&1 && ninja -j2 -C build >>"$log" 2>&1)
  app="c61_${fix}.bin"
  elf="c61_${fix}.elf"
  cp "$B/build/$app" "$OUTDIR/c61-$fix.bin"
  echo "built $OUTDIR/c61-$fix.bin"
  sha256sum "$B/build/$app" "$OUTDIR/c61-$fix.bin" "$B/build/bootloader/bootloader.bin" "$B/build/partition_table/partition-table.bin"
  if [ "$fix" = ble ]; then
    cp "$B/build/$elf" .tmp-vitest/c61-ble.elf
    NM=$(command -v riscv32-esp-elf-nm || true)
    if [ -n "$NM" ]; then
      echo "== nm (NimBLE transport/controller symbols in $elf) =="
      "$NM" "$B/build/$elf" | grep -E "esp_bt_controller_(init|enable|get_status|disable|deinit|mem_release)|esp_bt_mem_release|hci_transport_host_callback_register|r_ble_hci_trans_buf_(alloc|free)|ble_transport_to_ll_(cmd|acl)_impl|npl_freertos_funcs_(init|get)|esp_register_npl_funcs|npl_freertos_mempool_init|nimble_port_get_dflt_eventq|npl_freertos_eventq_init|r_os_(mempool_init|mbuf_pool_init|msys_register|msys_get_pkthdr|mbuf_append|mbuf_free_chain)|esp_ble_tx_power_(get|set)|xTaskCreatePinnedToCore|vTaskDelay|esp_app_desc" || true
    fi
    # Symbol-only ELF for the FE runner and the native --ble boot:
    # the --c6 list is the hook set esp32c61/src/ble.rs enable()
    # requires (C61 model = C6 native NimBLE transport), plus the
    # 160-byte esp_app_desc payload its idf_ver v5.5.x gate reads.
    python3 tools/make-ble-symbols-elf.py --c6 "$B/build/$elf" "$OUTDIR/c61-ble-symbols.elf"
    sha256sum "$OUTDIR/c61-ble-symbols.elf"
  fi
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
      --output "$OUTDIR/c61-$fix-merged.bin.fix" \
      "$1" "$B/build/bootloader/bootloader.bin" \
      "$2" "$B/build/partition_table/partition-table.bin" \
      "$3" "$B/build/$app" >/dev/null
  else
    esptool.py --chip esp32c61 merge-bin --flash-mode "$4" --flash-freq "$5" --flash-size "$6" \
      --output "$OUTDIR/c61-$fix-merged.bin.fix" \
      "$1" "$B/build/bootloader/bootloader.bin" \
      "$2" "$B/build/partition_table/partition-table.bin" \
      "$3" "$B/build/$app" >/dev/null
  fi
  mv "$OUTDIR/c61-$fix-merged.bin.fix" "$OUTDIR/c61-$fix-merged.bin"
  echo "merged $OUTDIR/c61-$fix-merged.bin"
  sha256sum "$OUTDIR/c61-$fix-merged.bin"
  ls -l "$OUTDIR/c61-$fix.bin" "$OUTDIR/c61-$fix-merged.bin"
  # Tight-disk lane: the merged/app bins above are the deliverables;
  # drop this fixture's build tree.
  rm -rf "$B"
  disk_gate
}

case "$WHICH" in
  wifi) build_one wifi ;;
  ble) build_one ble ;;
  espnow) build_one espnow ;;
  all) build_one wifi; build_one ble; build_one espnow ;;
  *) echo "usage: tools/build-c61-wireless.sh [wifi|ble|espnow|all]" >&2; exit 2 ;;
esac
echo "done: $WHICH"
