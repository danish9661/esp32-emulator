#!/usr/bin/env python3
"""Achieved-speed measurements for the native --speed throttle (evidence lane).

Per chip batch: quiet gate (2 samples >=10s apart: MemAvailable>=4096MiB, load1<=12,
PSI cpu some avg10<=2; bounded 420s poll, batch labelled noisy if never met), then
cells interleaved rep-major. Each run: /usr/bin/time -v; wall by monotonic clock,
user+RSS from time(1), insns+emulated from the [emu] stop line. JSONL out, flushed per run.

Usage: measure.py --chips esp32,s3 --out runs.jsonl [--reps 3] [--gate-max-wait 420]
"""
import argparse, hashlib, json, os, re, subprocess, sys, time

WT = '/home/danish1075/Documents/simulator/wt-esp32-speed2x'
B = os.path.join(WT, '.tmp-vitest/cargo-target/release')
R = os.path.expanduser('~/.espressif/tools/esp-rom-elfs/20260528')
FW = 'web/wasm/fw/public'
S31FW = 'esp32s31/firmware'
MOSAICO_SCRIPT = '4.5 touch 300 200 1\n4.8 touch 300 200 0\n5.0 press ai 150\n5.5 press boot 150\n6.5 press boot 150\n'


def img(prefix, app):
    return ['--bootloader', f'{prefix}-bootloader.bin', '--ptable', f'{prefix}-ptable.bin', '--app', app, '--no-dump']


def rom(name):
    return ['--rom', f'{R}/{name}']


def chips():
    c = {}
    c['esp32'] = ('esp32sim', 10.0, ['--chip', 'esp32'] + rom('esp32_rev300_rom.elf') +
                  ['--board', 'esp32dev', '--boot', 'rom', '--no-dump', '--console', 'uart0', '--flash-mb', '16'] +
                  img(f'{FW}/classic-hello', f'{FW}/classic-hello_world.bin'))
    c['s3'] = ('esp32sim', 10.0, rom('esp32s3_rev0_rom.elf') +
               ['--board', 'none', '--boot', 'rom', '--no-dump', '--console', 'uart0'] +
               img(f'{FW}/hello', f'{FW}/hello_world.bin'))
    c['c3'] = ('esp32sim-c3', 10.0, rom('esp32c3_rev3_rom.elf') +
               ['--boot', 'rom', '--flash-mb', '4', '--mac', '3c:84:27:b6:a7:1c', '--reset-cause', '0x15', '--strap', '0xd'] +
               img(f'{FW}/c3-hello', f'{FW}/c3-hello_world.bin'))
    c['c6'] = ('esp32sim-c6', 10.0, rom('esp32c6_rev0_rom.elf') +
               ['--boot', 'rom', '--flash-mb', '4', '--mac', 'dc:1e:d5:6e:8c:dc', '--reset-cause', '0x15', '--strap', '0x6e'] +
               img(f'{FW}/c6-hello', f'{FW}/c6-hello_world.bin'))
    # No c61 hello_world exists in-tree; the c61-core fixture is the steady c61 workload.
    c['c61'] = ('esp32sim', 10.0, ['--chip', 'c61'] + rom('esp32c61_rev100_rom.elf') +
                ['--boot', 'rom', '--board', 'none', '--console', 'uart0', '--no-dump',
                 '--flash-image', 'esp32c61/firmware/c61-core-merged.bin'])
    c['s31'] = ('esp32sim-s31', 30.0, rom('esp32s31_rev0_rom.elf') +
                ['--boot', 'rom', '--flash-mb', '16', '--console', 'uart0'] +
                img(f'{S31FW}/s31-hello', f'{S31FW}/s31-hello_world.bin'))
    c['p4'] = ('esp32sim-p4', 30.0, rom('esp32p4_rev0_rom.elf') +
               ['--boot', 'rom', '--flash-mb', '2'] +
               img(f'{FW}/p4-hello', f'{FW}/p4-hello_world.bin'))
    script = os.path.join(WT, '.tmp-vitest/mosaico-script.txt')
    c['s31-mosaico'] = ('esp32sim-s31', 7.5, rom('esp32s31_rev0_rom.elf') +
                        ['--boot', 'rom', '--board', 'mosaico', '--script', script, '--imu-motion', '1'] +
                        img(f'{FW}/s31-mosaico-demo', f'{FW}/s31-mosaico-demo.bin'))
    return c


def sample():
    mem = None
    with open('/proc/meminfo') as f:
        for line in f:
            if line.startswith('MemAvailable:'):
                mem = int(line.split()[1]) // 1024
    psi = None
    try:
        with open('/proc/pressure/cpu') as f:
            psi = float(f.readline().split('avg10=')[1].split()[0])
    except Exception:
        pass
    return {'mem_avail_mib': mem, 'load1': round(os.getloadavg()[0], 2), 'psi_cpu_avg10': psi}


def ok(s):
    return s['mem_avail_mib'] >= 4096 and s['load1'] <= 12 and (s['psi_cpu_avg10'] is None or s['psi_cpu_avg10'] <= 2)


def gate(label, maxwait):
    samples, t0 = [], time.time()
    while time.time() - t0 < maxwait:
        s = sample(); samples.append(s)
        print(f'gate[{label}] {s}', file=sys.stderr, flush=True)
        if ok(s):
            time.sleep(11)
            s2 = sample(); samples.append(s2)
            print(f'gate[{label}] {s2}', file=sys.stderr, flush=True)
            if ok(s2):
                return samples, False
        time.sleep(15)
    return samples, True


STOP = re.compile(r'stop: .*?(?:core0 (\d+) \+ core1 (\d+)|(\d+)) insns')
EMU = re.compile(r'emulated ([\d.]+)s \((\d+) cycles\)')


def one_run(binname, args, seconds, mode, timeout_s):
    before = sample()
    env = {k: v for k, v in os.environ.items() if k not in ('ESP32SIM_VQ', 'ESP32SIM_BB', 'ESP32SIM_ROM_DIR')}
    argv = ['/usr/bin/time', '-v', os.path.join(B, binname)] + args + ['--max-seconds', f'{seconds:g}'] + mode
    t0 = time.monotonic()
    try:
        p = subprocess.run(argv, capture_output=True, env=env, cwd=WT, timeout=timeout_s)
        wall, err, rc = time.monotonic() - t0, p.stderr.decode(errors='replace'), p.returncode
        stdout_sha = hashlib.sha256(p.stdout).hexdigest()
    except subprocess.TimeoutExpired:
        return {'error': 'timeout', 'load_before': before}
    after = sample()
    m = STOP.search(err); e = EMU.search(err)
    user = re.search(r'User time \(seconds\): ([\d.]+)', err)
    rss = re.search(r'Maximum resident set size \(kbytes\): (\d+)', err)
    rec = {'rc': rc, 'wall_s': round(wall, 3), 'user_s': float(user.group(1)) if user else None,
           'rss_kib': int(rss.group(1)) if rss else None,
           'insns': [int(g) for g in m.groups() if g] if m else None,
           'emulated_s': float(e.group(1)) if e else None, 'cycles': int(e.group(2)) if e else None,
           'stdout_sha256': stdout_sha, 'load_before': before, 'load_after': after}
    if rc != 0 or not m:
        rec['stderr_tail'] = err[-1200:]
    return rec


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--chips', required=True)
    ap.add_argument('--out', required=True)
    ap.add_argument('--reps', type=int, default=3)
    ap.add_argument('--gate-max-wait', type=int, default=420)
    a = ap.parse_args()
    with open(os.path.join(WT, '.tmp-vitest/mosaico-script.txt'), 'w') as f:
        f.write(MOSAICO_SCRIPT)
    allc = chips()
    out = open(a.out, 'a')
    for name in a.chips.split(','):
        binname, S, base = allc[name]
        samples, noisy = gate(name, a.gate_max_wait)
        print(f'{name}: batch noisy={noisy} gate_samples={samples}', file=sys.stderr, flush=True)
        cells = []  # (cell_id, seconds, mode_args, reps, timeout)
        if name == 's31-mosaico':
            cells = [('uncapped', S, [], 1, 600), ('speed2', S, ['--speed', '2'], a.reps, 600)]
        else:
            cells = [('uncapped', S, [], 2, 600),
                     ('speed1', S, ['--speed', '1'], a.reps, 600),
                     ('speed2', S, ['--speed', '2'], a.reps, 600),
                     ('speed4', S, ['--speed', '4'], a.reps, 600),
                     ('speed2_long', 2 * S, ['--speed', '2'], a.reps, 600)]
            if name == 'esp32':
                cells.append(('realtime_only', S, ['--realtime'], a.reps, 600))
        # rep-major interleave so load drift spreads across cells
        jobs = []
        for rep in range(max(r for *_, r, _t in [(c[0], c[1], c[2], c[3], c[4]) for c in cells])):
            for cid, secs, mode, reps, to in cells:
                if rep < reps:
                    jobs.append((cid, secs, mode, to))
        for cid, secs, mode, to in jobs:
            rec = one_run(binname, base, secs, mode, to)
            rec.update({'chip': name, 'cell': cid, 'seconds_arg': secs, 'mode': mode,
                        'bin': binname, 'batch_noisy': noisy, 'gate_samples': samples})
            out.write(json.dumps(rec) + '\n'); out.flush()
            print(f"{name} {cid}@{secs:g}s wall={rec.get('wall_s')} insns={rec.get('insns')} rc={rec.get('rc')}", file=sys.stderr, flush=True)
    out.close()


if __name__ == '__main__':
    main()
