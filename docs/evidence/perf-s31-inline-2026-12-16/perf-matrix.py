#!/usr/bin/env python3
"""Native P4/S31 speed matrix (2026-12-16, s31-inline lane).
Per workload: uncapped x3, --realtime x2, --speed 2 x2, under /usr/bin/time -v.
Gate samples (MemAvail/PSI/load1) recorded before every run; runs are never
gated out in-script (labelled instead) so a batch completes under sibling load.
Env: PERF_BINS dir, ROMDIR (default ~/.espressif/tools/esp-rom-elfs/20260528).
Usage: python3 perf-matrix.py --bins DIR --out OUT.json --workloads s31-mosaico,... [--mode matrix|abba]
matrix: emu seconds from workload table; abba: same table (caller orders runs).
"""
import argparse, hashlib, json, os, re, statistics, subprocess, sys, time

ROOT = os.getcwd()
ROMDIR = os.path.expanduser(os.environ.get('ROMDIR', '~/.espressif/tools/esp-rom-elfs/20260528'))
SCRATCH = os.path.join(ROOT, '.tmp-vitest', 'heavyperf-scripts')
os.makedirs(SCRATCH, exist_ok=True)
FW = 'web/wasm/fw/public'
for name, text in {
    'mosaico-demo.txt': "4.5 touch 300 200 1\n4.8 touch 300 200 0\n5.0 press ai 150\n5.5 press boot 150\n6.5 press boot 150\n",
    'scintilla.txt': "4.5 touch 290 160 1\n5.1 touch 290 160 0\n6.0 touch 23 179 1\n6.0 touch 23 179 0\n",
}.items():
    p = os.path.join(SCRATCH, name)
    if not os.path.exists(p): open(p, 'w').write(text)

def R(n): return os.path.join(ROMDIR, n)
def S(n): return os.path.join(SCRATCH, n)

# name -> (binary, argv-without-max-seconds/mode, emu_seconds, firmware files)
W = {
 's31-mosaico': ('esp32sim-s31',
   ['--rom', R('esp32s31_rev0_rom.elf'), '--boot', 'rom', '--board', 'mosaico', '--no-dump',
    '--bootloader', f'{FW}/s31-mosaico-demo-bootloader.bin', '--ptable', f'{FW}/s31-mosaico-demo-ptable.bin', '--app', f'{FW}/s31-mosaico-demo.bin',
    '--script', S('mosaico-demo.txt'), '--imu-motion', '1'], 10,
   [f'{FW}/s31-mosaico-demo-bootloader.bin', f'{FW}/s31-mosaico-demo-ptable.bin', f'{FW}/s31-mosaico-demo.bin']),
 's31-hello': ('esp32sim-s31',
   ['--rom', R('esp32s31_rev0_rom.elf'), '--boot', 'rom', '--flash-mb', '16', '--console', 'uart0', '--no-dump',
    '--bootloader', 'esp32s31/firmware/s31-hello-bootloader.bin', '--ptable', 'esp32s31/firmware/s31-hello-ptable.bin', '--app', 'esp32s31/firmware/s31-hello_world.bin'], 10,
   ['esp32s31/firmware/s31-hello-bootloader.bin', 'esp32s31/firmware/s31-hello-ptable.bin', 'esp32s31/firmware/s31-hello_world.bin']),
 's31-wifi': ('esp32sim-s31',
   ['--rom', R('esp32s31_rev0_rom.elf'), '--boot', 'rom', '--board', 'mosaico', '--console', 'usb', '--no-dump',
    '--bootloader', 'esp32s31/firmware/s31-wifi-bootloader.bin', '--ptable', 'esp32s31/firmware/s31-wifi-ptable.bin', '--app', 'esp32s31/firmware/s31-wifi_station.bin',
    '--wifi', 'ssid=esp32sim,psk=esp32sim-pass', '--net', 'none'], 10,
   ['esp32s31/firmware/s31-wifi-bootloader.bin', 'esp32s31/firmware/s31-wifi-ptable.bin', 'esp32s31/firmware/s31-wifi_station.bin']),
 'p4-scintilla': ('esp32sim-p4',
   ['--rom', R('esp32p4_rev300_rom.elf'), '--board', 'waveshare-p4-lcd35', '--flash-mb', '16', '--psram-mb', '32', '--no-dump',
    '--bootloader', f'{FW}/p4-scintilla-lcd35-bootloader.bin', '--ptable', f'{FW}/p4-scintilla-lcd35-ptable.bin', '--app', f'{FW}/p4-scintilla-lcd35.bin',
    '--script', S('scintilla.txt')], 30,
   [f'{FW}/p4-scintilla-lcd35-bootloader.bin', f'{FW}/p4-scintilla-lcd35-ptable.bin', f'{FW}/p4-scintilla-lcd35.bin']),
 'p4-hello': ('esp32sim-p4',
   ['--rom', R('esp32p4_rev0_rom.elf'), '--flash-mb', '2', '--no-dump',
    '--bootloader', f'{FW}/p4-hello-bootloader.bin', '--ptable', f'{FW}/p4-hello-ptable.bin', '--app', f'{FW}/p4-hello_world.bin'], 10,
   [f'{FW}/p4-hello-bootloader.bin', f'{FW}/p4-hello-ptable.bin', f'{FW}/p4-hello_world.bin']),
}

def sha256(p):
    h = hashlib.sha256()
    with open(p, 'rb') as f:
        for c in iter(lambda: f.read(1<<20), b''): h.update(c)
    return h.hexdigest()

def sample():
    mem = next(int(l.split()[1])/1024.0 for l in open('/proc/meminfo') if l.startswith('MemAvailable:'))
    psi = None
    for l in open('/proc/pressure/memory'):
        if l.startswith('full'):
            m = re.search(r'avg10=([\d.]+)', l); psi = float(m.group(1)) if m else None
    return {'t': time.strftime('%H:%M:%S'), 'mem_available_mib': round(mem,1), 'psi_mem_full_avg10': psi, 'load1': round(os.getloadavg()[0],2)}

def gate_ok(s): return s['mem_available_mib'] >= 4096 and (s['psi_mem_full_avg10'] or 0) <= 2 and s['load1'] <= 12

def parse_stop(err):
    out = {}
    m = re.search(r'core0 (\d+) \+ core1 (\d+) insns', err)
    if m: out['insns'] = int(m.group(1))+int(m.group(2)); out['insns_cores'] = [int(m.group(1)), int(m.group(2))]
    else:
        m = re.search(r'(\d+) insns', err)
        if m: out['insns'] = int(m.group(1))
    m = re.search(r'emulated ([\d.]+)s', err) or re.search(r'ran ([\d.]+)s of', err)
    if m: out['emulated_s'] = float(m.group(1))
    out['stop_line'] = ([l for l in err.splitlines() if 'stop:' in l] or [None])[-1]
    m = re.search(r'jit: (\d+) compiled, (\d+) regions, (\d[\d,]*)[^ ]* code bytes', err) or re.search(r'(\d+) compiled', err)
    if m: out['jit_line'] = m.group(0)
    jl = [l.strip() for l in err.splitlines() if 'jit' in l.lower() and ('compiled' in l or 'regions' in l)]
    if jl: out['jit_lines'] = jl[-3:]
    return out

def parse_elapsed(s):
    return sum(float(p)*(60**i) for i,p in enumerate(reversed(s.strip().split(':'))))

def run_one(bins, name, mode):
    binary, args, emu_s, _ = W[name]
    extra = {'uncapped': [], 'realtime': ['--realtime'], 'speed2': ['--speed', '2']}[mode]
    argv = [os.path.join(bins, binary)] + args + ['--max-seconds', str(int(emu_s))] + extra
    pre = sample()
    t0 = time.time()
    try:
        p = subprocess.run(['/usr/bin/time', '-v'] + argv, capture_output=True, timeout=900)
        rc, to, stdout, err = p.returncode, False, p.stdout, p.stderr.decode(errors='replace')
    except subprocess.TimeoutExpired as e:
        rc, to, stdout, err = None, True, (e.stdout or b''), (e.stderr or b'').decode(errors='replace')
    rec = {'workload': name, 'mode': mode, 'emu_requested_s': emu_s, 'exit': rc, 'timeout': to,
           'harness_wall_s': round(time.time()-t0,3), 'stdout_sha256': hashlib.sha256(stdout).hexdigest(),
           'stdout_bytes': len(stdout), 'gate_pre': pre, 'gate_ok_pre': gate_ok(pre),
           'argv': argv}
    for pat, key, conv in [(r'User time \(seconds\): ([\d.]+)', 'user_s', float),
                           (r'System time \(seconds\): ([\d.]+)', 'sys_s', float),
                           (r'Elapsed \(wall clock\) time \(h:mm:ss or m:ss\): ([\d:.]+)', 'wall_s', parse_elapsed),
                           (r'Maximum resident set size \(kbytes\): (\d+)', 'maxrss_mb', lambda v: round(int(v)/1024.0,1))]:
        m = re.search(pat, err)
        if m: rec[key] = conv(m.group(1))
    rec.update(parse_stop(err))
    if 'emulated_s' in rec and rec.get('wall_s'): rec['emu_rate_wall'] = round(rec['emulated_s']/rec['wall_s'],4)
    rec['gate_post'] = sample()
    rec['stderr_tail'] = err[-1500:]
    print(f"  {name} {mode}: rate={rec.get('emu_rate_wall')} wall={rec.get('wall_s')} user={rec.get('user_s')} rss={rec.get('maxrss_mb')} insns={rec.get('insns')} sha={rec['stdout_sha256'][:12]} gate_ok={rec['gate_ok_pre']} exit={rc}", file=sys.stderr, flush=True)
    return rec

def summarize(runs):
    if not runs: return {}
    def med(k):
        v = sorted(r[k] for r in runs if k in r); return statistics.median(v) if v else None
    def rng(k):
        v = sorted(r[k] for r in runs if k in r); return [min(v), max(v)] if v else None
    return {'n': len(runs), 'insns_all': sorted({r.get('insns') for r in runs}),
            'stdout_sha256_all': sorted({r['stdout_sha256'] for r in runs}),
            'identical': len({r.get('insns') for r in runs})==1 and len({r['stdout_sha256'] for r in runs})==1,
            'all_gate_ok_pre': all(r['gate_ok_pre'] for r in runs),
            'emu_rate_wall_median': med('emu_rate_wall'), 'emu_rate_wall_range': rng('emu_rate_wall'),
            'user_s_median': med('user_s'), 'wall_s_median': med('wall_s'), 'maxrss_mb_median': med('maxrss_mb'),
            'emulated_s': runs[0].get('emulated_s')}

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--bins', required=True); ap.add_argument('--out', required=True)
    ap.add_argument('--workloads', required=True)
    ap.add_argument('--modes', default='uncapped,realtime,speed2')
    ap.add_argument('--counts', default='')  # e.g. uncapped:3,realtime:2,speed2:2 overrides
    ap.add_argument('--label', default='')
    a = ap.parse_args()
    counts = {'uncapped':3, 'realtime':2, 'speed2':2}
    if a.counts:
        for kv in a.counts.split(','):
            k,v = kv.split(':'); counts[k] = int(v)
    os.makedirs(os.path.dirname(os.path.abspath(a.out)), exist_ok=True)
    bins = {}
    for b in sorted({W[n][0] for n in a.workloads.split(',')}):
        p = os.path.join(a.bins, b); bins[b] = {'sha256': sha256(p), 'bytes': os.path.getsize(p)}
    result = {'label': a.label, 'started': time.strftime('%Y-%m-%dT%H:%M:%S%z'), 'bins': bins,
              'romdir': '$ROMS', 'workloads': {}}
    # ABBA-friendly: modes outer loop per workload keeps pairs close in time
    for name in a.workloads.split(','):
        _, _, emu_s, files = W[name]
        fw = {}
        for f in files:
            try: fw[os.path.basename(f)] = {'sha256': sha256(f), 'bytes': os.path.getsize(f)}
            except FileNotFoundError: fw[os.path.basename(f)] = {'error': 'missing'}
        rec = {'emu_s': emu_s, 'firmware': fw, 'runs': []}
        for mode in a.modes.split(','):
            for i in range(counts.get(mode,1)):
                r = run_one(a.bins, name, mode); r['repeat_index'] = i; rec['runs'].append(r)
        for mode in ('uncapped','realtime','speed2'):
            sub = [r for r in rec['runs'] if r['mode']==mode]
            if sub: rec[f'summary_{mode}'] = summarize(sub)
        rec['summary_all'] = summarize(rec['runs'])
        result['workloads'][name] = rec
        result['finished'] = time.strftime('%Y-%m-%dT%H:%M:%S%z')
        json.dump(result, open(a.out,'w'), indent=1)
    print(json.dumps(result, indent=1)[:2000])

main()
