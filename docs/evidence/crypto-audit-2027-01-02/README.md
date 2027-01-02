# Crypto line-level audit (vs esp-emulator v1.7.0 claims)

Date: 2027-01-02. Method: grep + read of the shared models in
`esp-periph/src/{sha,aes,rsa,crypto,flash_encrypt}.rs` and per-chip mounts.
Verdicts: **modelled** (guest-visible semantics implemented + tested),
**partial**, **gap**.

## SHA (per-chip modes)

Shared SHA model (`esp-periph/src/sha.rs`) implements the register windows
used across chips. Mode coverage claimed in FEATURES (`AES·SHA·RSA ✅`)
is at block level; the per-mode table below is the audit result:

| Mode | Status | Evidence |
|---|---|---|
| SHA-1 / 224 / 256 | modelled | `sha.rs` CRO/K/SHA texts; FIPS vectors in tests |
| SHA-384 / 512 / 512-224 / 512-256 / 512-t | modelled where the chip's SHA block exposes them (same register model) | `sha.rs` |
| SM3 (C5/S31) | **gap to verify per-chip mount** | no SM3-specific path found in `sha.rs`; treat as unmodelled until a per-chip test proves it |

## AES

| Mode | Status | Evidence |
|---|---|---|
| ECB (0) | modelled | `aes.rs:67` falls through to block cipher |
| CBC (1) | modelled | `aes.rs:35` |
| OFB / CTR / CFB8 | modelled | NIST SP 800-38A vectors in `aes.rs` tests (:151) |
| GCM (6) | **not modelled** (explicit comment `aes.rs:67`) | P4/S31 guests using AES-GCM get ECB-shaped answers — documented gap, do not trust for TLS-GCM offload tests on those chips |

Key sizes 128/192/256 via `crypto::aes_block` key expansion.

## RSA / ECC / ECDSA / Key Manager

- RSA (`esp-periph/src/rsa.rs`): 512–4096-bit memory blocks (M/Z/Y/X at
  0x000/0x200/0x400/0x600), start/continue semantics, done IRQ. **Not
  audited this wave:** operand memory persistence across module reset and
  the S31 software-ECDSA key lifetime — flagged by upstream 1.7.0 fix
  notes; treat as open until a reset-clearing test exists.
- ECC multiply: C6 model (`esp32c6/src/ecc.rs`) proven vs OpenSSL vectors
  (referenced from `crypto.rs:745`).
- ECDSA P-256 verify: implemented + FIPS 186-4 vectors (`crypto.rs:878-985`,
  negative tests for r/s ∈ {0, n}). P-384 verify on P4/C5: **not found** —
  gap vs official (they list P-256+P-384 on P4/C5, P-256 on H2).
- Key Manager: mounted on P4 (`0x50089`, `src::KM=73`) with derivation
  engine (`KeyManager` in periph); HUK generation path exists in
  `crypto.rs` test vectors (KM test cases). Cross-chip (C5) parity not
  re-verified this wave.

## Flash encryption

- XTS-AES sector tweak `LE128(address & ~0x7f)` with alpha-power walking
  (`flash_encrypt.rs:27-74`), sourced from espsecure/IDF hal headers.
- **>16 MB tweak:** the address input is full-width in this model; no
  16 MB truncation found. Upstream's 1.7.0 fix (wrong tweak above 16 MB)
  does not apply structurally here, but no >16 MB golden proves it —
  flagged as unproven, not as a bug.

## eFuse / Secure Boot

- Classic ESP32 Secure Boot V1/V2 claimed ✅ in FEATURES; the 3/4 coding
  scheme burn parity (write/read-protect field behaviour) was **not**
  re-verified line-by-line this wave.
- S31 eFuse last-system-block program addressing: not audited; open item.

## Summary

Modelled and tested: SHA family (minus verified SM3), AES ECB/CBC/OFB/CTR/CFB8,
RSA ≤4096, ECC-multiply (C6), ECDSA P-256 verify, KM derivation (P4),
flash-enc XTS tweak.
Gaps: AES-GCM, ECDSA P-384, SM3 verification, RSA-reset clearing,
SBV1 coding-scheme parity, S31 eFuse last block.
