#!/usr/bin/env python3
"""Perf snapshot harness: ABAB(/ABBA) timed runs via /usr/bin/time -p (CONTRIBUTING method).

Modes:
  calib  --demo D --seconds S          one run per side, prints scale + insns
  timed  --demo D --seconds S --runs N [--include-pocket handled as a demo]
Env inputs (paths may be absolute in scratch; evidence normalizes to repo-relative):
  PERF_MAIN   main tree root (cwd for runs; fw paths relative to it)
  PERF_MD     dir holding md binaries (esp32sim, esp32sim-c3, esp32sim-c6)
  PERF_BASE   dir holding baseline binaries
  PERF_MODEL  absolute path to pocket-tank model (pocket demo only, optional)
Output: JSONL records to stdout (timed) + summary JSON line; human lines to stderr.
"""
import argparse, hashlib, json, os, re, statistics, subprocess, sys, time

MAIN = os.environ["PERF_MAIN"]
TIME_BIN = "/usr/bin/time"

FW = "web/wasm/fw"
PUB = f"{FW}/public"

def demo_args(demo, seconds, model=None):
    if demo == "classic":
        return "esp32sim", ["--chip", "esp32", "--rom", f"{FW}/esp32_rev300_rom.elf",
            "--board", "esp32dev", "--boot", "rom", "--no-dump", "--console", "uart0",
            "--flash-mb", "16", "--bootloader", f"{PUB}/classic-hello-bootloader.bin",
            "--ptable", f"{PUB}/classic-hello-ptable.bin",
            "--app", f"{PUB}/classic-hello_world.bin", "--max-seconds", str(seconds)]
    if demo == "s3hello":
        return "esp32sim", ["--rom", f"{FW}/esp32s3_rev0_rom.elf",
            "--board", "none", "--boot", "rom", "--no-dump", "--console", "uart0",
            "--bootloader", f"{PUB}/hello-bootloader.bin",
            "--ptable", f"{PUB}/hello-ptable.bin",
            "--app", f"{PUB}/hello_world.bin", "--max-seconds", str(seconds)]
    if demo == "c3hello":
        return "esp32sim-c3", ["--rom", f"{FW}/esp32c3_rev3_rom.elf",
            "--boot", "rom", "--flash-mb", "4", "--mac", "3c:84:27:b6:a7:1c",
            "--reset-cause", "0x15", "--strap", "0xd", "--no-dump",
            "--bootloader", f"{PUB}/c3-hello-bootloader.bin",
            "--ptable", f"{PUB}/c3-hello-ptable.bin",
            "--app", f"{PUB}/c3-hello_world.bin", "--max-seconds", str(seconds)]
    if demo == "c6hello":
        return "esp32sim-c6", ["--rom", f"{FW}/esp32c6_rev0_rom.elf",
            "--boot", "rom", "--flash-mb", "4", "--mac", "dc:1e:d5:6e:8c:dc",
            "--reset-cause", "0x15", "--strap", "0x6e", "--no-dump",
            "--bootloader", f"{PUB}/c6-hello-bootloader.bin",
            "--ptable", f"{PUB}/c6-hello-ptable.bin",
            "--app", f"{PUB}/c6-hello_world.bin", "--max-seconds", str(seconds)]
    if demo == "pocket":
        if not model:
            raise SystemExit("pocket demo needs PERF_MODEL")
        return "esp32sim", ["--rom", f"{FW}/esp32s3_rev0_rom.elf",
            "--board", "waveshare-amoled18-v2", "--boot", "rom", "--no-dump",
            "--flash-mb", "16", "--psram-mb", "8",
            "--bootloader", f"{PUB}/pocket-tank-bootloader.bin",
            "--ptable", f"{PUB}/pocket-tank-ptable.bin",
            "--app", f"{PUB}/pocket-tank.bin",
            "--flash-at", f"0x290000={model}", "--max-seconds", str(seconds)]
    raise SystemExit(f"unknown demo {demo}")

STOP_RE = re.compile(r"^\[(?:emu|c6)\] stop: (\S+).*?— (.*?) insns in ", re.M)

def parse_insns(stderr_text):
    m = STOP_RE.search(stderr_text)
    if not m:
        return None, None, None
    reason, tail = m.group(1), m.group(2)
    toks = tail.split()
    if "core0" in toks:
        try:
            total = int(toks[toks.index("core0") + 1]) + int(toks[toks.index("core1") + 1])
        except (ValueError, IndexError):
            return reason, None, tail
        return reason, total, tail
    try:
        return reason, int(toks[0]), tail
    except (ValueError, IndexError):
        return reason, None, tail

def parse_time(stderr_text):
    out = {}
    for line in stderr_text.splitlines():
        parts = line.split()
        if len(parts) == 2 and parts[0] in ("real", "user", "sys"):
            try: out[parts[0]] = float(parts[1])
            except ValueError: pass
    return out

def env_sample():
    load1 = float(open("/proc/loadavg").read().split()[0])
    mem_avail_kb = None
    for line in open("/proc/meminfo"):
        if line.startswith("MemAvailable:"):
            mem_avail_kb = int(line.split()[1]); break
    def psi(path, which):
        for line in open(path):
            p = line.split()
            if p and p[0] == which:
                for tok in p[1:]:
                    if tok.startswith("avg10="):
                        return float(tok.split("=")[1])
        return None
    return {"load1": load1, "mem_avail_mib": (mem_avail_kb / 1024.0 if mem_avail_kb else None),
            "psi_mem_full_avg10": psi("/proc/pressure/memory", "full"),
            "psi_cpu_some_avg10": psi("/proc/pressure/cpu", "some"),
            "epoch": time.time()}

def quiet_ok(s):
    return (s["mem_avail_mib"] is not None and s["mem_avail_mib"] >= 4096
            and (s["psi_mem_full_avg10"] or 0) <= 2 and s["load1"] <= 12)

def run_once(bin_path, args, timeout_s):
    t0 = time.time()
    try:
        p = subprocess.run([TIME_BIN, "-p", bin_path, *args], cwd=MAIN,
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                           timeout=timeout_s)
        rc, out, err = p.returncode, p.stdout, p.stderr
        timed_out = False
    except subprocess.TimeoutExpired as e:
        rc, out, err, timed_out = None, (e.stdout or b""), (e.stderr or b""), True
    err_text = err.decode("utf-8", "replace")
    tm = parse_time(err_text)
    reason, insns, tail = parse_insns(err_text)
    stops = [l for l in err_text.splitlines() if "] stop:" in l]
    return {"rc": rc, "timeout": timed_out, "wall_harness_s": round(time.time() - t0, 3),
            "user_s": tm.get("user"), "sys_s": tm.get("sys"), "real_s": tm.get("real"),
            "insns": insns, "insns_tail": tail, "stop_reason": reason,
            "stop_line": stops[0] if stops else None,
            "stdout_sha256": hashlib.sha256(out).hexdigest(),
            "stdout_bytes": len(out),
            "stdout_head": out[:400].decode("utf-8", "replace")}

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("mode", choices=["calib", "timed"])
    ap.add_argument("--demo", required=True)
    ap.add_argument("--seconds", required=True)
    ap.add_argument("--runs", type=int, default=15)
    ap.add_argument("--timeout", type=int, default=600)
    ap.add_argument("--no-quiet-gate", action="store_true")
    a = ap.parse_args()
    bins = {"md": os.environ["PERF_MD"], "base": os.environ["PERF_BASE"]}
    model = os.environ.get("PERF_MODEL")
    binname, args = demo_args(a.demo, a.seconds, model)
    paths = {s: os.path.join(d, binname) for s, d in bins.items()}

    if a.mode == "calib":
        for side in ("md", "base"):
            r = run_once(paths[side], args, a.timeout)
            print(json.dumps({"mode": "calib", "demo": a.demo, "seconds": a.seconds,
                              "side": side, "bin": binname, **r}))
        return 0

    # timed: quiet-window preflight (2 consecutive ok samples >=10s apart, <=15min)
    gate_samples = []
    if not a.no_quiet_gate:
        deadline = time.time() + 900
        ok_streak = 0
        while time.time() < deadline:
            s = env_sample(); gate_samples.append(s)
            print(f"[gate] {s}", file=sys.stderr, flush=True)
            ok_streak = ok_streak + 1 if quiet_ok(s) else 0
            if ok_streak >= 2:
                break
            time.sleep(10)
        else:
            print(json.dumps({"mode": "timed", "demo": a.demo, "blocked_env": True,
                              "gate_samples": gate_samples, "seconds": a.seconds,
                              "bin": binname}))
            return 3

    records = []
    seq = 0
    # warmup: one untimed run per side (page-cache / JIT-cache warm), recorded separately
    for side in ("md", "base"):
        w = run_once(paths[side], args, a.timeout)
        rec = {"demo": a.demo, "seconds": a.seconds, "bin": binname, "side": side,
               "kind": "warmup", "seq": seq, **w}
        seq += 1
        records.append(rec)
        print(json.dumps(rec)); sys.stdout.flush()

    # ABBA pairs: odd pairs md->base, even pairs base->md
    for i in range(1, a.runs + 1):
        order = ("md", "base") if i % 2 == 1 else ("base", "md")
        for side in order:
            r = run_once(paths[side], args, a.timeout)
            rec = {"demo": a.demo, "seconds": a.seconds, "bin": binname, "side": side,
                   "kind": "timed", "pair": i, "seq": seq, **r}
            seq += 1
            records.append(rec)
            print(json.dumps(rec)); sys.stdout.flush()
            if r["user_s"] is None or r["rc"] != 0 or r["timeout"]:
                print(f"[warn] bad run {rec}", file=sys.stderr, flush=True)

    end_env = env_sample()
    timed = [r for r in records if r["kind"] == "timed"]
    summary = {"mode": "timed", "demo": a.demo, "seconds": a.seconds, "bin": binname,
               "runs_per_side": a.runs, "gate_samples": gate_samples, "end_env": end_env}
    for side in ("md", "base"):
        us = sorted(r["user_s"] for r in timed if r["side"] == side and r["user_s"] is not None)
        rs = [r["real_s"] for r in timed if r["side"] == side and r["real_s"] is not None]
        summary[side] = {"n": len(us), "user_s": us,
                         "median_user_s": statistics.median(us) if us else None,
                         "min_user_s": min(us) if us else None,
                         "max_user_s": max(us) if us else None,
                         "median_real_s": statistics.median(rs) if rs else None}
    mu, bu = summary["md"]["median_user_s"], summary["base"]["median_user_s"]
    summary["delta_pct_md_vs_base"] = ((mu - bu) / bu * 100.0) if (mu is not None and bu) else None
    insn_sets = {s: sorted({r["insns"] for r in timed if r["side"] == s}) for s in ("md", "base")}
    sha_sets = {s: sorted({r["stdout_sha256"] for r in timed if r["side"] == s}) for s in ("md", "base")}
    summary["insns_by_side"] = insn_sets
    summary["stdout_sha_by_side"] = sha_sets
    all_insns = set(insn_sets["md"]) | set(insn_sets["base"])
    all_sha = set(sha_sets["md"]) | set(sha_sets["base"])
    summary["insns_equal"] = (len(all_insns) == 1 and None not in all_insns)
    summary["stdout_equal"] = (len(all_sha) == 1)
    summary["valid"] = bool(summary["insns_equal"] and summary["stdout_equal"]
                            and all(r["rc"] == 0 and not r["timeout"] and r["user_s"] is not None
                                    for r in timed))
    print(json.dumps({"summary": summary}))
    return 0

if __name__ == "__main__":
    raise SystemExit(main())
