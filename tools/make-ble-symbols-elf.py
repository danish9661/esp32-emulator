#!/usr/bin/env python3
"""Extract the BLE hook symbols from an application ELF into a tiny ELF32.

esp32sim's `esp32sim_ble_virtual` only uses the ELF symbol table and (on C6)
the `esp_app_desc` version bytes (see esp-soc/src/elf.rs), not its code or debug
sections. A browser runner that has a firmware image but a large ELF can
therefore ship this ~1 KiB symbol-only ELF alongside the image and still
install the virtual BLE controller.

  tools/make-ble-symbols-elf.py INPUT.elf OUTPUT.elf
  tools/make-ble-symbols-elf.py --c6 INPUT.elf OUTPUT.elf

The extracted addresses are the ones the matching firmware calls; a symbol ELF
from a different build would install hooks at the wrong addresses and is not
supported. C6's native NimBLE transport hooks a different symbol set and its
`Ble::enable` checks `esp_app_desc.idf_ver`, so --c6 copies that PROGBITS
payload too. MIT, like this repository.
"""
import struct
import sys

NEEDED = [
    'esp_bt_controller_init', 'esp_bt_controller_enable', 'esp_bt_controller_get_status',
    'esp_vhci_host_register_callback', 'esp_vhci_host_check_send_available',
    'esp_vhci_host_send_packet', 'xTaskCreatePinnedToCore', 'vTaskDelay',
    '_bt_controller_bss_start', '_bt_controller_bss_end',
]

# esp32c6/src/ble.rs `Ble::enable` uses the chip's native NimBLE transport
# (hci_transport_* / r_ble_hci_trans_* / ble_transport_to_ll_*), not the
# esp_vhci_host_* trio used by the S3/C3 VHCI controller.
NEEDED_C6 = [
    'esp_bt_controller_init', 'esp_bt_controller_enable',
    'hci_transport_host_callback_register', 'r_ble_hci_trans_buf_alloc',
    'r_ble_hci_trans_buf_free', 'ble_transport_to_ll_cmd_impl',
    'ble_transport_to_ll_acl_impl', 'npl_freertos_funcs_init',
    'npl_freertos_funcs_get', 'esp_register_npl_funcs',
    'npl_freertos_mempool_init', 'nimble_port_get_dflt_eventq',
    'npl_freertos_eventq_init', 'calloc', 'malloc', 'free',
    'r_os_mempool_init', 'r_os_mbuf_pool_init', 'r_os_msys_register',
    'r_os_msys_get_pkthdr', 'r_os_mbuf_append', 'r_os_mbuf_free_chain',
    'xTaskCreatePinnedToCore', 'vTaskDelay', 'esp_app_desc',
]


def u16(d, o):
    return struct.unpack_from('<H', d, o)[0]


def u32(d, o):
    return struct.unpack_from('<I', d, o)[0]


def sections(d):
    shoff, shentsize, shnum, shstrndx = u32(d, 32), u16(d, 46), u16(d, 46 + 2), u16(d, 46 + 4)
    return [d[shoff + i * shentsize: shoff + (i + 1) * shentsize] for i in range(shnum)], shstrndx


def data(d, s):
    return d[u32(s, 16): u32(s, 16) + u32(s, 20)]


def payload_at(d, addr, length):
    """Copy `length` bytes at virtual address `addr` from PROGBITS sections or PT_LOAD."""
    secs, _ = sections(d)
    for s in secs:
        flags, at, size = u32(s, 8), u32(s, 12), u32(s, 20)
        if u32(s, 4) == 1 and flags & 2 and size and at <= addr and addr + length <= at + size:
            return data(d, s)[addr - at: addr - at + length]
    phoff, phent, phnum = u32(d, 28), u16(d, 42), u16(d, 44)
    for i in range(phnum):
        p = d[phoff + i * phent: phoff + (i + 1) * phent]
        if u32(p, 0) == 1 and u32(p, 16) >= length:
            vaddr, off = u32(p, 8), u32(p, 4)
            if vaddr <= addr and addr + length <= vaddr + u32(p, 16):
                return d[off + addr - vaddr: off + addr - vaddr + length]
    raise SystemExit(f'cannot find {length} bytes at {addr:#x} in the source ELF')


def build(src, dst, c6=False):
    d = open(src, 'rb').read()
    assert d[:4] == b'\x7fELF' and d[4] == 1 and d[5] == 1, 'need ELF32 LE'
    needed = NEEDED_C6 if c6 else NEEDED
    secs, shstrndx = sections(d)
    found = {}
    for s in secs:
        if u32(s, 4) != 2:                       # SHT_SYMTAB
            continue
        entsize, strings = u32(s, 36), data(d, secs[u32(s, 24)])
        for rec in [data(d, s)[i:i + entsize] for i in range(0, len(data(d, s)), entsize)]:
            off = u32(rec, 0)
            name = strings[off:strings.find(b'\0', off)].decode()
            if name in needed and name not in found:
                found[name] = (u32(rec, 4), u32(rec, 8), rec[12])
    missing = [n for n in needed if n not in found]
    if missing:
        raise SystemExit(f'missing symbols: {", ".join(missing)}')

    appdesc = payload_at(d, found['esp_app_desc'][0], 160) if c6 else b''
    # New .strtab / .shstrtab and a 16-byte-per-entry .symtab with just our records.
    strtab = b'\0'
    offsets = {}
    for name in needed:
        offsets[name] = len(strtab)
        strtab += name.encode() + b'\0'
    shnames = [b'.symtab', b'.strtab', b'.shstrtab'] + ([b'.appdesc'] if c6 else [])
    shstrtab = b'\0' + b''.join(n + b'\0' for n in shnames)
    symi = shstrtab.index(b'.symtab')
    stri = shstrtab.index(b'.strtab')
    shstri = shstrtab.index(b'.shstrtab')
    appi = shstrtab.index(b'.appdesc') if c6 else 0
    symtab = b'\0' * 16
    for name in needed:
        value, size, info = found[name]
        symtab += struct.pack('<IIIBBH', offsets[name], value, size, info, 0, 1)
    body = symtab + strtab + shstrtab + appdesc
    sym_off = 52
    str_off = sym_off + len(symtab)
    shstr_off = str_off + len(strtab)
    app_off = shstr_off + len(shstrtab)
    shoff = (app_off + len(appdesc) + 3) & ~3
    hdr = bytearray(52)
    hdr[:16] = b'\x7fELF\x01\x01\x01' + b'\0' * 9
    count = 5 if c6 else 4
    struct.pack_into('<HHIIIIIHHHHHH', hdr, 16,
                     2, 243, 1, u32(d, 24), 0, shoff, u32(d, 36),
                     52, 0, 0, 40, count, 3)
    def sh(name, typ, off, size, link=0, entsize=0, addr=0, flags=0):
        return struct.pack('<IIIIIIIIII', name, typ, flags, addr, off, size, link, 0, 4, entsize)
    null = b'\0' * 40
    shdrs = (null + sh(symi, 2, sym_off, len(symtab), 2, 16)
             + sh(stri, 3, str_off, len(strtab))
             + sh(shstri, 3, shstr_off, len(shstrtab)))
    if c6:
        shdrs += sh(appi, 1, app_off, len(appdesc), addr=found['esp_app_desc'][0], flags=2)
    open(dst, 'wb').write(hdr + body + b'\0' * (shoff - len(hdr) - len(body)) + shdrs)
    print(f'{dst}: {shoff + len(shdrs)} bytes, {len(needed)} symbols'
          + (f', {len(appdesc)} app_desc bytes' if c6 else ''))


if __name__ == '__main__':
    argv = sys.argv[1:]
    is_c6 = '--c6' in argv
    argv = [a for a in argv if a != '--c6']
    build(argv[0], argv[1], is_c6)
