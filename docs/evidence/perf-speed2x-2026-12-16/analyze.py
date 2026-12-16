#!/usr/bin/env python3
"""Summarize runs.jsonl -> summary.json (medians, achieved incl-startup, steady @2x two-point)."""
import json, statistics, sys, collections

path = sys.argv[1] if len(sys.argv) > 1 else '.tmp-vitest/runs.jsonl'
rows = [json.loads(l) for l in open(path) if l.strip()]
groups = collections.defaultdict(list)
for r in rows:
    if r.get('error') or r.get('rc') != 0 or not r.get('insns'):
        print('BAD RUN', r.get('chip'), r.get('cell'), r.get('error'), r.get('rc'), file=sys.stderr)
        continue
    groups[(r['chip'], r['cell'], r['seconds_arg'])].append(r)

def med(rs, k):
    return statistics.median(r[k] for r in rs)

summary = {}
for (chip, cell, secs), rs in sorted(groups.items()):
    walls = [r['wall_s'] for r in rs]
    ach = [r['emulated_s'] / r['wall_s'] for r in rs]
    summary.setdefault(chip, {})[f'{cell}@{secs:g}'] = {
        'n': len(rs), 'walls': walls, 'wall_median': round(statistics.median(walls), 3),
        'achieved_incl_median': round(statistics.median(ach), 4),
        'achieved_incl_runs': [round(a, 4) for a in ach],
        'user_median': round(med(rs, 'user_s'), 3), 'rss_mib_median': round(med(rs, 'rss_kib') / 1024, 1),
        'insns_set': sorted({tuple(r['insns']) for r in rs}),
        'load1_max': max(max(r['load_before']['load1'], r['load_after']['load1']) for r in rs),
        'batch_noisy': rs[0]['batch_noisy'],
    }

# steady @2x two-point: (emu_long - emu_short) / (wall_long_med - wall_short_med)
for chip, cells in summary.items():
    short = cells.get('speed2@10') or cells.get('speed2@30') or cells.get('speed2@7.5')
    long_ = cells.get('speed2_long@20') or cells.get('speed2_long@60')
    if short and long_:
        demu = long_['wall_median'] * 0 + (20 if 'speed2_long@20' in cells else 60) - (10 if 'speed2@10' in cells else 30 if 'speed2@30' in cells else 7.5)
        dwall = long_['wall_median'] - short['wall_median']
        cells['speed2_steady'] = round(demu / dwall, 4) if dwall > 0 else None
    unc = cells.get('uncapped@10') or cells.get('uncapped@30') or cells.get('uncapped@7.5')
    if unc:
        cells['uncapped_achieved'] = round((10 if 'uncapped@10' in cells else 30 if 'uncapped@30' in cells else 7.5) / unc['wall_median'], 4)

# insns determinism across all cells at same seconds_arg per chip
det = {}
for chip in summary:
    by_secs = collections.defaultdict(set)
    for r in rows:
        if r.get('chip') == chip and r.get('insns'):
            by_secs[r['seconds_arg']].add(tuple(r['insns']))
    det[chip] = {f'{s:g}': [list(x) for x in v] for s, v in sorted(by_secs.items())}

out = {'cells': summary, 'insns_by_chip_seconds': det,
       'gates': {r['chip']: {'noisy': r['batch_noisy'], 'samples': r['gate_samples']} for r in rows}}
with open('.tmp-vitest/summary.json', 'w') as f:
    json.dump(out, f, indent=1)
for chip, cells in summary.items():
    print(f'== {chip}')
    for k, v in cells.items():
        if isinstance(v, float):
            print(f'  {k}: {v}')
        else:
            print(f"  {k}: n={v['n']} wall_med={v['wall_median']} ach_incl={v['achieved_incl_median']} user={v['user_median']} rssMiB={v['rss_mib_median']} load1max={v['load1_max']} noisy={v['batch_noisy']}")
