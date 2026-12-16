#!/usr/bin/env python3
"""Heavy-firmware emu-rate profiling for esp32sim (2026-12-16 lane).

Per workload: uncapped --max-seconds 20 x3 + --realtime --max-seconds 10 x2,
each under /usr/bin/time -v (user/sys/elapsed/maxRSS). Emu-rate = emulated
seconds (from the [emu] stop line) / wall seconds (time -v elapsed).
Determinism: total insns + SHA-256 of guest stdout per run.

Env: PERF_BINS (required, dir with esp32sim*), ROMDIR (default
~/.espressif/tools/esp-rom-elfs/20260528), FE_FIRMWARE (default
../OpenHW-studio-frontend/public/firmware rel. to cwd), PERF_SCRATCH
(default .tmp-vitest/heavyperf-scripts), PERF_GATE_TIMEOUT_S (default 900).

Usage (from worktree root):
  python3 perf-heavy-harness.py smoke  --workload esp32-eth,c3-wifi,...
  python3 perf-heavy-harness.py timed  --workload c3-wifi --out results-c3.json
"""
import argparse, hashlib, json, os, re, statistics, subprocess, sys, time

ROOT = os.getcwd()
BINS = os.environ['PERF_BINS']
ROMDIR = os.path.expanduser(os.environ.get('ROMDIR', '~/.espressif/tools/esp-rom-elfs/20260528'))
FE = os.path.normpath(os.environ.get('FE_FIRMWARE', os.path.join(ROOT, '..', 'OpenHW-studio-frontend', 'public', 'firmware')))
SCRATCH = os.environ.get('PERF_SCRATCH', os.path.join(ROOT, '.tmp-vitest', 'heavyperf-scripts'))
FW = 'web/wasm/fw/public'
WIFI = 'ssid=esp32sim,psk=esp32sim-pass'

os.makedirs(SCRATCH, exist_ok=True)
SCRIPTS = {
    'mosaico-demo.txt': "4.5 touch 300 200 1\n4.8 touch 300 200 0\n5.0 press ai 150\n5.5 press boot 150\n6.5 press boot 150\n",
    'scintilla.txt': "4.5 touch 290 160 1\n5.1 touch 290 160 0\n6.0 touch 23 179 1\n6.0 touch 23 179 0\n",
    'ot-form.txt': "2.0 uart0 ot dataset init new\n3.0 uart0 ot dataset commit active\n4.0 uart0 ot ifconfig up\n5.0 uart0 ot thread start\n15.0 uart0 ot state\n",
}
for name, text in SCRIPTS.items():
    p = os.path.join(SCRATCH, name)
    if not os.path.exists(p):
        open(p, 'w').write(text)

# CAM host frame (160x120 P6 gradient, byte-identical to cli/tests/classic_camera.rs)
_cam_ppm = os.path.join(SCRATCH, 'cam-160x120.ppm')
if not os.path.exists(_cam_ppm):
    _d = bytearray(b'P6\n160 120\n255\n')
    for _p in range(160 * 120):
        _d.extend(bytes([_p % 256, (_p // 160) % 256, ((_p * 7) % 256)]))
    open(_cam_ppm, 'wb').write(bytes(_d))

def R(n): return os.path.join(ROMDIR, n)
def F(n): return os.path.join(FE, n)
def S(n): return os.path.join(SCRATCH, n)

# workload -> (binary, base argv without --max-seconds/--realtime, description, [firmware files for sha])
def workloads():
    w = lambda b, a, d, files: (b, a, d, files)
    return {
        'esp32-eth': w('esp32sim',
            ['--chip', 'esp32', '--flash-image', 'esp32/firmware/esp32-eth-classic-merged.bin', '--flash-mb', '2',
             '--boot', 'rom', '--rom', R('esp32_rev300_rom.elf'), '--board', 'none', '--console', 'uart0', '--no-dump'],
            'classic ESP32 ethernet DHCP fixture (only committed merged image in esp32/firmware)',
            ['esp32/firmware/esp32-eth-classic-merged.bin']),
        's3-wifi': w('esp32sim',
            ['--rom', R('esp32s3_rev0_rom.elf'), '--boot', 'rom', '--board', 'none', '--console', 'usb', '--no-dump',
             '--bootloader', f'{FW}/s3-wifi-bootloader.bin', '--ptable', f'{FW}/s3-wifi-ptable.bin', '--app', f'{FW}/s3-wifi_station.bin',
             '--wifi', WIFI, '--net', 'none'],
            'ESP32-S3 wifi_station (scan/join/DHCP/ping, STATUS every 5s)',
            [f'{FW}/s3-wifi-bootloader.bin', f'{FW}/s3-wifi-ptable.bin', f'{FW}/s3-wifi_station.bin']),
        'c3-wifi': w('esp32sim-c3',
            ['--rom', R('esp32c3_rev3_rom.elf'), '--boot', 'rom', '--flash-mb', '4', '--console', 'usb', '--no-dump',
             '--bootloader', f'{FW}/c3-wifi-bootloader.bin', '--ptable', f'{FW}/c3-wifi-ptable.bin', '--app', f'{FW}/c3-wifi_station.bin',
             '--wifi', WIFI, '--net', 'none'],
            'ESP32-C3 wifi_station (cpu_pairs.py argv)',
            [f'{FW}/c3-wifi-bootloader.bin', f'{FW}/c3-wifi-ptable.bin', f'{FW}/c3-wifi_station.bin']),
        'c6-wifi': w('esp32sim-c6',
            ['--rom', R('esp32c6_rev0_rom.elf'), '--boot', 'rom', '--flash-mb', '4', '--console', 'usb', '--no-dump',
             '--bootloader', f'{FW}/c6-wifi-bootloader.bin', '--ptable', f'{FW}/c6-wifi-ptable.bin', '--app', f'{FW}/c6-wifi_station.bin',
             '--wifi', WIFI, '--net', 'none'],
            'ESP32-C6 wifi_station (cpu_pairs.py argv)',
            [f'{FW}/c6-wifi-bootloader.bin', f'{FW}/c6-wifi-ptable.bin', f'{FW}/c6-wifi_station.bin']),
        'c61-wifi': w('esp32sim',
            ['--chip', 'c61', '--rom', R('esp32c61_rev100_rom.elf'), '--boot', 'rom', '--board', 'none', '--flash-mb', '4', '--no-dump',
             '--flash-image', 'esp32c61/firmware/c61-wifi-merged.bin', '--wifi', WIFI, '--net', 'none'],
            'ESP32-C61 wifi fixture merged (scan/join/DHCP to DONE, then idle loop)',
            ['esp32c61/firmware/c61-wifi-merged.bin']),
        'c5-thread': w('esp32sim-c5',
            ['--rom', R('esp32c5_rev100_rom.elf'), '--boot', 'rom', '--board', 'none', '--flash-mb', '4', '--no-dump',
             '--flash-image', F('esp32sc-c5-thread-otcli.bin'), '--script', S('ot-form.txt')],
            'ESP32-C5 OpenThread ot_cli merged (FE), script-driven formation to leader; rev100 ROM (genuine rev0 veneer gap, docs/evidence/c5h2-thread-zigbee-boot)',
            [F('esp32sc-c5-thread-otcli.bin')]),
        's31-mosaico': w('esp32sim-s31',
            ['--rom', R('esp32s31_rev0_rom.elf'), '--boot', 'rom', '--board', 'mosaico', '--no-dump',
             '--bootloader', f'{FW}/s31-mosaico-demo-bootloader.bin', '--ptable', f'{FW}/s31-mosaico-demo-ptable.bin', '--app', f'{FW}/s31-mosaico-demo.bin',
             '--script', S('mosaico-demo.txt'), '--imu-motion', '1'],
            'ESP32-S31 mosaico demo (CO5300 LVGL, touch/keys/motor script, golden argv minus --tft-png)',
            [f'{FW}/s31-mosaico-demo-bootloader.bin', f'{FW}/s31-mosaico-demo-ptable.bin', f'{FW}/s31-mosaico-demo.bin']),
        'p4-scintilla': w('esp32sim-p4',
            ['--rom', R('esp32p4_rev300_rom.elf'), '--board', 'waveshare-p4-lcd35', '--flash-mb', '16', '--psram-mb', '32', '--no-dump',
             '--bootloader', f'{FW}/p4-scintilla-lcd35-bootloader.bin', '--ptable', f'{FW}/p4-scintilla-lcd35-ptable.bin', '--app', f'{FW}/p4-scintilla-lcd35.bin',
             '--script', S('scintilla.txt')],
            'ESP32-P4 scintilla synth (LVGL/ST7796/FT5x06/ES8311, golden argv minus --wav/--tft-png)',
            [f'{FW}/p4-scintilla-lcd35-bootloader.bin', f'{FW}/p4-scintilla-lcd35-ptable.bin', f'{FW}/p4-scintilla-lcd35.bin']),
        'esp32-cam': w('esp32sim',
            ['--chip', 'esp32', '--board', 'ai-thinker-cam', '--boot', 'rom', '--rom', R('esp32_rev300_rom.elf'), '--no-dump',
             '--bootloader', 'esp32/tests/fixtures/classic-camera/bootloader/bootloader.bin',
             '--ptable', 'esp32/tests/fixtures/classic-camera/partition_table/partition-table.bin',
             '--app', 'esp32/tests/fixtures/classic-camera/classic_camera.bin',
             '--cam-image', S('cam-160x120.ppm')],
            'CAM: classic ESP32 + ai-thinker-cam board, DVP capture fixture (2 frames + SHA, then 1s-delay loop)',
            ['esp32/tests/fixtures/classic-camera/bootloader/bootloader.bin',
             'esp32/tests/fixtures/classic-camera/partition_table/partition-table.bin',
             'esp32/tests/fixtures/classic-camera/classic_camera.bin']),
        'esp32-eth-camboard': w('esp32sim',
            ['--chip', 'esp32', '--flash-image', 'esp32/firmware/esp32-eth-classic-merged.bin', '--flash-mb', '2',
             '--boot', 'rom', '--rom', R('esp32_rev300_rom.elf'), '--board', 'ai-thinker-cam', '--console', 'uart0', '--no-dump'],
            'CAM parity cross-check: esp32-eth fixture under ai-thinker-cam board (vs --board none)',
            ['esp32/firmware/esp32-eth-classic-merged.bin']),
        'h2-thread': w('esp32sim',
            ['--chip', 'h2', '--rom', R('esp32h2_rev0_rom.elf'), '--boot', 'rom', '--board', 'none', '--flash-mb', '4', '--no-dump',
             '--flash-image', F('esp32sc-h2-thread-otcli.bin'), '--script', S('ot-form.txt')],
            'ESP32-H2 OpenThread ot_cli merged (FE), same formation script as C5',
            [F('esp32sc-h2-thread-otcli.bin')]),
    }

def sha256(path):
    h = hashlib.sha256()
    with open(path, 'rb') as f:
        for chunk in iter(lambda: f.read(1 << 20), b''):
            h.update(chunk)
    return h.hexdigest()

def sample():
    mem_avail_mib = None
    for line in open('/proc/meminfo'):
        if line.startswith('MemAvailable:'):
            mem_avail_mib = int(line.split()[1]) / 1024.0
    psi_full = None
    for line in open('/proc/pressure/memory'):
        if line.startswith('full'):
            m = re.search(r'avg10=([\d.]+)', line)
            psi_full = float(m.group(1)) if m else None
    return {'t': time.strftime('%H:%M:%S'), 'mem_available_mib': round(mem_avail_mib, 1),
            'psi_mem_full_avg10': psi_full, 'load1': os.getloadavg()[0]}

def gate_ok(s):
    return s['mem_available_mib'] >= 4096 and s['psi_mem_full_avg10'] <= 2 and s['load1'] <= 12

def wait_quiet(timeout_s):
    samples, need, t0 = [], 2, time.time()
    while True:
        s = sample(); samples.append(s)
        print(f"  gate {s['t']} MemAvail={s['mem_available_mib']}MiB PSI={s['psi_mem_full_avg10']} load1={s['load1']:.2f} ok={gate_ok(s)}", file=sys.stderr, flush=True)
        if gate_ok(s):
            need -= 1
            if need == 0:
                return True, samples
        else:
            need = 2
        if time.time() - t0 > timeout_s:
            return False, samples
        time.sleep(20)

def parse_elapsed(s):
    # /usr/bin/time -v: "0:01.23" or "1:02:03.4"
    parts = s.strip().split(':')
    return sum(float(p) * (60 ** i) for i, p in enumerate(reversed(parts)))

def parse_stop(err):
    out = {}
    m = re.search(r'core0 (\d+) \+ core1 (\d+) insns', err)
    if m:
        out['insns'] = int(m.group(1)) + int(m.group(2)); out['insns_cores'] = [int(m.group(1)), int(m.group(2))]
    else:
        m = re.search(r'(\d+) insns', err)
        if m: out['insns'] = int(m.group(1))
    m = re.search(r'emulated ([\d.]+)s', err)
    if m: out['emulated_s'] = float(m.group(1))
    else:
        m = re.search(r'ran ([\d.]+)s of ([\d.]+)s', err)
        if m: out['emulated_s'] = float(m.group(1))
    m = re.search(r'in ([\d.]+)s wall = ([\d.]+) Minsn/s', err)
    if m: out['internal_wall_s'] = float(m.group(1)); out['internal_minsn_s'] = float(m.group(2))
    m = re.search(r'\[(\w+)\] stop:', err)
    if m: out['stop_tag'] = m.group(1)
    line = [l for l in err.splitlines() if 'stop:' in l]
    out['stop_line'] = line[-1] if line else None
    return out

GEN_CODE = ("import hashlib\n"
            "d = b'heavyperf-gen' + bytes(4096)\n"
            "while True:\n"
            "    d = hashlib.sha256(d).digest() + d\n"
            "    if len(d) > 8192: d = d[:4096]\n")

def gen_pids():
    p = subprocess.run(['pgrep', '-f', 'heavyperf-gen'], capture_output=True, text=True)
    return [int(x) for x in p.stdout.split()] if p.returncode == 0 else []

def spawn_generators(n):
    procs = []
    for i in range(n):
        core = 2 + (i % 12)
        procs.append(subprocess.Popen(
            ['nice', '-n', '10', 'taskset', '-c', str(core), 'python3', '-c', GEN_CODE],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True))
    return procs

def kill_generators(procs):
    for p in procs:
        try: os.killpg(p.pid, 15)
        except Exception: pass
    for p in procs:
        try: p.wait(timeout=5)
        except Exception:
            try: os.killpg(p.pid, 9)
            except Exception: pass
            try: p.wait(timeout=5)
            except Exception: pass
    time.sleep(1)
    return gen_pids()

def timed_run(binary, args, emu_s, realtime, timeout_s=600, loaded=False):
    exe = os.path.join(BINS, binary)
    prefix = ['taskset', '-c', '0,1'] if loaded else []
    full = prefix + [exe] + args + ['--max-seconds', str(emu_s)] + (['--realtime'] if realtime else [])
    t0 = time.time()
    try:
        p = subprocess.run(['/usr/bin/time', '-v'] + full, capture_output=True, timeout=timeout_s)
        # (full already includes the taskset prefix when loaded)
        rc, timed_out = p.returncode, False
        stdout, err = p.stdout, p.stderr.decode(errors='replace')
    except subprocess.TimeoutExpired as e:
        rc, timed_out = None, True
        stdout = e.stdout or b''; err = (e.stderr or b'').decode(errors='replace')
    wall = time.time() - t0
    rec = {'prefix': prefix, 'argv': [binary] + args + ['--max-seconds', str(emu_s)] + (['--realtime'] if realtime else []),
           'exit': rc, 'timeout': timed_out, 'harness_wall_s': round(wall, 3),
           'stdout_sha256': hashlib.sha256(stdout).hexdigest(), 'stdout_bytes': len(stdout)}
    m = re.search(r'User time \(seconds\): ([\d.]+)', err)
    if m: rec['user_s'] = float(m.group(1))
    m = re.search(r'System time \(seconds\): ([\d.]+)', err)
    if m: rec['sys_s'] = float(m.group(1))
    m = re.search(r'Elapsed \(wall clock\) time \(h:mm:ss or m:ss\): ([\d:.]+)', err)
    if m: rec['wall_s'] = parse_elapsed(m.group(1))
    m = re.search(r'Maximum resident set size \(kbytes\): (\d+)', err)
    if m: rec['maxrss_mb'] = round(int(m.group(1)) / 1024.0, 1)
    rec.update({k: v for k, v in parse_stop(err).items()})
    if 'emulated_s' in rec and 'wall_s' in rec and rec['wall_s'] > 0:
        rec['emu_rate_wall'] = round(rec['emulated_s'] / rec['wall_s'], 4)
    if 'emulated_s' in rec and 'user_s' in rec and rec['user_s'] > 0:
        rec['emu_rate_user'] = round(rec['emulated_s'] / rec['user_s'], 4)
    rec['stderr_tail'] = err[-1200:]
    rec['stdout_head'] = stdout[:600].decode(errors='replace')
    rec['stdout_tail'] = stdout[-600:].decode(errors='replace')
    return rec

def normalized_argv(args):
    out = []
    for a in args:
        a = a.replace(ROMDIR, '$ROMS').replace(FE, '$FE_FIRMWARE').replace(SCRATCH, '$SCRATCH').replace(BINS, '$BINS')
        out.append(a)
    return out

def summarize(runs):
    walls = sorted(r['wall_s'] for r in runs if 'wall_s' in r)
    users = sorted(r['user_s'] for r in runs if 'user_s' in r)
    rates = sorted(r['emu_rate_wall'] for r in runs if 'emu_rate_wall' in r)
    rss = sorted(r['maxrss_mb'] for r in runs if 'maxrss_mb' in r)
    return {
        'n': len(runs),
        'insns_all': sorted({r.get('insns') for r in runs}),
        'stdout_sha256_all': sorted({r['stdout_sha256'] for r in runs}),
        'identical': len({r.get('insns') for r in runs}) == 1 and len({r['stdout_sha256'] for r in runs}) == 1,
        'wall_s_median': statistics.median(walls) if walls else None,
        'user_s_median': statistics.median(users) if users else None,
        'emu_rate_wall_median': statistics.median(rates) if rates else None,
        'emu_rate_wall_range': [min(rates), max(rates)] if rates else None,
        'maxrss_mb_median': statistics.median(rss) if rss else None,
        'emulated_s': runs[0].get('emulated_s') if runs else None,
    }

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('mode', choices=['smoke', 'timed', 'single'])
    ap.add_argument('--workload', required=True)
    ap.add_argument('--out')
    ap.add_argument('--emu', type=float, default=6)
    ap.add_argument('--realtime', action='store_true')
    ap.add_argument('--loaded', action='store_true', help='low-end proxy: taskset emulator to cores 0,1 + nice CPU generators on cores 2-15 per run')
    ap.add_argument('--gate-timeout', type=int, default=int(os.environ.get('PERF_GATE_TIMEOUT_S', '900')))
    a = ap.parse_args()
    table = workloads()
    names = a.workload.split(',')
    bin_shas = {}
    for b in sorted({table[n][0] for n in names}):
        p = os.path.join(BINS, b)
        bin_shas[b] = {'sha256': sha256(p), 'bytes': os.path.getsize(p)} if os.path.exists(p) else {'error': 'missing'}
    result = {'mode': a.mode, 'started': time.strftime('%Y-%m-%dT%H:%M:%S%z'), 'binaries': bin_shas,
              'romdir': '$ROMS', 'fe_firmware': '$FE_FIRMWARE', 'workloads': {}}
    for name in names:
        binary, args, desc, files = table[name]
        fw_shas = {}
        for f in files:
            try: fw_shas[os.path.basename(f)] = {'sha256': sha256(f), 'bytes': os.path.getsize(f)}
            except FileNotFoundError: fw_shas[os.path.basename(f)] = {'error': f'missing: {f}'}
        rec = {'binary': binary, 'description': desc, 'firmware': fw_shas,
               'argv_template': normalized_argv([binary] + args), 'runs': []}
        print(f'== {name} ({binary}): {desc}', file=sys.stderr, flush=True)
        if a.mode == 'single':
            r = timed_run(binary, args, a.emu, a.realtime)
            rec['runs'].append(r)
            print(f"  single emu={r.get('emulated_s')} wall={r.get('wall_s')} user={r.get('user_s')} rate={r.get('emu_rate_wall')} insns={r.get('insns')} exit={r.get('exit')}", file=sys.stderr, flush=True)
            print('--- stdout head ---'); print(r['stdout_head']); print('--- stdout tail ---'); print(r['stdout_tail'])
            print('--- stderr tail ---'); print(r['stderr_tail'])
        elif a.mode == 'smoke':
            r = timed_run(binary, args, a.emu, False)
            r['mode'] = 'smoke-uncapped'
            rec['runs'].append(r)
            print(f"  smoke emu={r.get('emulated_s')} wall={r.get('wall_s')} user={r.get('user_s')} rate={r.get('emu_rate_wall')} insns={r.get('insns')} exit={r.get('exit')} sha={r['stdout_sha256'][:12]}", file=sys.stderr, flush=True)
            print(f"  stdout_head: {r['stdout_head'][:400]!r}", file=sys.stderr, flush=True)
        else:
            rec['loaded'] = bool(a.loaded)
            aborted = False
            if a.loaded:
                leftover = gen_pids()
                rec['loaded_leftover_before'] = leftover
                print(f"  loaded: leftover generators before batch: {leftover}", file=sys.stderr, flush=True)
            else:
                ok, samples = wait_quiet(a.gate_timeout)
                rec['gate_ok'] = ok; rec['gate_samples'] = samples
                print(f"  gate_ok={ok} after {len(samples)} samples", file=sys.stderr, flush=True)
                warm = timed_run(binary, args, 3, False)
                rec['warmup'] = {k: warm[k] for k in ('wall_s', 'user_s', 'insns', 'emulated_s', 'exit') if k in warm}
                print(f"  warmup wall={warm.get('wall_s')} insns={warm.get('insns')} exit={warm.get('exit')}", file=sys.stderr, flush=True)
            def run_one(mode_label, emu_s, rt):
                nonlocal aborted
                if aborted: return
                if not a.loaded:
                    r = timed_run(binary, args, emu_s, rt)
                else:
                    pre = sample()
                    if pre['mem_available_mib'] < 3072:
                        print(f"  loaded ABORT: MemAvailable {pre['mem_available_mib']}MiB < 3072MiB", file=sys.stderr, flush=True)
                        rec.setdefault('loaded_aborts', []).append(pre); aborted = True; return
                    n_gen = 0 if pre['load1'] >= 20 else max(0, min(12, round(24 - pre['load1'])))
                    procs = spawn_generators(n_gen)
                    try:
                        time.sleep(3)
                        mid = sample()
                        r = timed_run(binary, args, emu_s, rt, timeout_s=900, loaded=True)
                        r['loaded'] = {'n_generators': n_gen, 'sample_pre': pre, 'sample_mid': mid,
                                       'sample_post': sample(),
                                       'generator_cmd': "nice -n 10 taskset -c <2..13> python3 -c <sha256 busy loop 'heavyperf-gen'>",
                                       'emulator_prefix': 'taskset -c 0,1'}
                    finally:
                        r_leftover = kill_generators(procs)
                    r['loaded']['leftover_after_kill'] = r_leftover
                    print(f"  loaded gens={n_gen} pre_load1={pre['load1']:.2f} mid_load1={mid['load1']:.2f} mid_mem={mid['mem_available_mib']} leftover={r_leftover}", file=sys.stderr, flush=True)
                r['mode'] = mode_label
                rec['runs'].append(r)
                print(f"  {mode_label} emu={r.get('emulated_s')} wall={r.get('wall_s')} user={r.get('user_s')} rate={r.get('emu_rate_wall')} rss={r.get('maxrss_mb')} insns={r.get('insns')} sha={r['stdout_sha256'][:12]} exit={r.get('exit')}", file=sys.stderr, flush=True)
            for i in range(3): run_one('uncapped', 20, False)
            for i in range(2): run_one('realtime', 10, True)
            rec['loaded_aborted'] = aborted
            rec['loaded_leftover_end'] = gen_pids() if a.loaded else []
            rec['summary_uncapped'] = summarize([r for r in rec['runs'] if r['mode'] == 'uncapped'])
            rec['summary_realtime'] = summarize([r for r in rec['runs'] if r['mode'] == 'realtime'])
            rec['all_identical'] = summarize(rec['runs'])['identical'] if rec['runs'] else False
            rec['end_sample'] = sample()
            print(f"  summary uncapped_rate={rec['summary_uncapped']['emu_rate_wall_median']} rt_rate={rec['summary_realtime']['emu_rate_wall_median']} identical_all={rec['all_identical']} aborted={aborted}", file=sys.stderr, flush=True)
        rec['end_sample'] = sample()
        result['workloads'][name] = rec
        if a.out:
            result['finished'] = time.strftime('%Y-%m-%dT%H:%M:%S%z')
            with open(a.out, 'w') as f: json.dump(result, f, indent=1)
    result['finished'] = time.strftime('%Y-%m-%dT%H:%M:%S%z')
    if a.out:
        with open(a.out, 'w') as f: json.dump(result, f, indent=1)
    else:
        print(json.dumps(result, indent=1))

main()
