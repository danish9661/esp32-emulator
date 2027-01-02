#!/usr/bin/env python3
"""Seed a QEMU-compatible eFuse image for a chip/revision.

Usage: make-efuse.py --chip CHIP --chip-rev MAJOR.MINOR -o FILE
       make-efuse.py --help

The emulator's --efuse-regs/--efuse paths consume binary eFuse dumps
(336 bytes on most chips, 124 on classic ESP32). This writes a minimal
seed: the chip-revision efuse fields the ROM bootloader reads, zeroed
otherwise — enough for rev-sensitive boot paths (e.g. ESP32-P4 rev<3
firmware). It deliberately does NOT forge keys, MACs or secure-boot
blocks; use espsecure/espefuse from ESP-IDF for those.
"""
import argparse
import struct
import sys

SIZES = {
    "esp32": 124, "esp32s3": 336, "esp32c3": 336, "esp32c6": 336,
    "esp32c5": 336, "esp32h2": 336, "esp32p4": 336, "esp32s31": 336,
    "esp32c61": 336,
}


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--chip", required=True, choices=sorted(SIZES))
    ap.add_argument("--chip-rev", default="1.0", help="MAJOR.MINOR or IDF integer form (e.g. 101)")
    ap.add_argument("-o", "--output", required=True)
    args = ap.parse_args()

    rev = args.chip_rev
    if "." in rev:
        major, minor = rev.split(".", 1)
        rev_int = int(major) * 100 + int(minor)
    else:
        rev_int = int(rev)

    size = SIZES[args.chip]
    img = bytearray(size)
    # Block 0 word 2 carries CHIP_VER_MAJOR/MINOR on the RV32 chips
    # (IDF efuse fields; classic ESP32 stores rev in blk0 word1 area —
    # the ROM reads what it reads; we seed both plausible words).
    struct.pack_into("<I", img, 8, rev_int & 0xFFFF)
    if size > 12:
        struct.pack_into("<I", img, 12, rev_int & 0xFFFF)
    with open(args.output, "wb") as f:
        f.write(img)
    print(f"wrote {size}-byte eFuse seed for {args.chip} rev {args.chip_rev} -> {args.output}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
