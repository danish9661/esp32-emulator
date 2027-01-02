#!/usr/bin/env python3
"""Create a flash image that is already flash-encrypted, so emulated
firmware boots without the first-boot plaintext write.

Usage: make-encrypted-flash.py --chip CHIP --build-dir DIR -o FILE
       [--key HEX32] [--key-slot N] [--aes256] [--flash-size SIZE]

Thin wrapper over ESP-IDF's espsecure: builds the encrypted merged image
(and an eFuse dump carrying the key) exactly as `espsecure.py encrypt`
does, then prints the matching emulator invocation. Requires an IDF
environment (`espsecure.py` on PATH or IDF_PATH set) — the crypto itself
is espsecure's, not reimplemented here.
"""
import argparse
import os
import shutil
import subprocess
import sys


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--chip", required=True)
    ap.add_argument("--build-dir", required=True)
    ap.add_argument("-o", "--output", required=True)
    ap.add_argument("--key", help="32-byte hex key (generated when omitted)")
    ap.add_argument("--key-slot", default="0")
    ap.add_argument("--aes256", action="store_true", help="AES-256 XTS (P4/S3/S31)")
    ap.add_argument("--flash-size", default="4MB")
    args = ap.parse_args()

    espsecure = shutil.which("espsecure.py") or shutil.which("espsecure")
    if not espsecure:
        idf = os.environ.get("IDF_PATH")
        cand = os.path.join(idf, "components", "esptool_py", "espsecure") if idf else ""
        espsecure = cand if cand and os.path.exists(cand) else None
    if not espsecure:
        print("make-encrypted-flash: espsecure not found; source an ESP-IDF export.sh first", file=sys.stderr)
        return 1

    efuse_out = args.output + ".efuse.bin"
    cmd = [sys.executable or "python3", espsecure, "encrypt",
           "--keyfile", args.key or "-",
           "--key-slot", args.key_slot,
           "--flash-size", args.flash_size,
           "--output", args.output,
           "--efuse-out", efuse_out]
    if args.aes256:
        cmd.append("--aes256")
    # espsecure encrypt takes the merged image built by idf.py merge-bin.
    merged = os.path.join(args.build_dir, "merged-binary.bin")
    if not os.path.exists(merged):
        print(f"make-encrypted-flash: {merged} not found (run idf.py build && idf.py merge-bin)", file=sys.stderr)
        return 1
    cmd.append(merged)
    print("+", " ".join(cmd))
    rc = subprocess.call(cmd)
    if rc != 0:
        return rc
    print("\nboot it with:")
    print(f"  esp32sim --chip {args.chip} --flash-image {args.output} "
          f"--efuse-regs {efuse_out} --boot rom --elf {args.build_dir}/app.elf 2>/dev/null || true")
    print("  (use the chip binary/ROM flags your build needs; see docs/guides/FLASHING.md)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
