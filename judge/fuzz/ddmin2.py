#!/usr/bin/env python3
"""delta-debug a replayable op list until minimal: the same state-dump key still diverges."""
import subprocess, sys, os, tempfile
O = '/home/nzinfo/src.note/rtcl/.refer/tcl910/inst/bin/tclsh9.1'
R = '/home/nzinfo/src.note/rtcl/target/release/rtcl'
import importlib.util
F = '/tmp/rtcl-review2/probes/fuzz_vars2.tcl'
OPS = {'set','get','unset','exists','names','size','unsets','append','relink','set','unset','get','exists'}
DESC = {}
def describe(line):
    if '|' in line and len(line.split('|')) == 4:
        op, name, new, pat = line.split('|'); op = int(op)
        return {0: f'proc {name}', 1: f'rename {name} -> {new}', 2: f'rename {name} -> {{}}', 3: f'interp hide {{}} {name}',
                4: f'interp expose {{}} {name}', 5: f'interp alias {{}} {name} -> {new}', 6: f'namespace import -force {pat}',
                7: f'namespace import {pat}', 8: f'namespace forget {pat}', 9: f'proc ns::[tail {name}]', 10: f'trace add execution {name}',
                11: f'trace remove execution {name}', 12: 'namespace delete ns2; recreate', 13: f'proc [tail {name}]', 14: f'ns: rename [tail {name}] -> [tail {new}]',
                15: f'ns: interp hide {{}} [tail {name}]', 16: f'auto_qualify {name}', 17: f'namespace origin {name}'}[op]
    op, name, other, act, gact, sact, p1, p2, p3, p4 = line.split('|'); op = int(op)
    return {0: f'set {name} V', 1: f'set {name}', 2: f'unset {name}', 3: f'info exists {name}',
         4: f'upvar1 {name} -> t; t {act}', 5: f'global {name}; {gact}', 6: f'upvar0 {name}->x, {other}->y; act {sact}',
         7: f'namespace eval ns [list variable {name}]', 8: f'array unset arr {p1}', 9: f'array set arr {{k V {p2} V}}',
         10: f'incr {name}', 11: 'array get arr', 12: f'array exists {name}', 13: f'trace add variable {name} {p3}',
         14: f'trace remove variable {name} {p4}', 15: f'trace info variable {name}', 16: f'upvar #0 {name} -> u; set u 5',
         17: 'array names arr', 18: 'info vars', 19: 'namespace delete ns; recreate', 20: 'array names {}', 21: f'lappend {name} V'}[op]
def run(b, path, env):
    e = dict(os.environ); e.update(env)
    f = globals()['F']
    p = subprocess.run([b] + (['-f', f] if b == R else [f]), capture_output=True, text=True, errors='replace', env=e, timeout=60)
    return p.stdout, p.stderr, p.returncode
def compare(lines, seed):
    path = f'/tmp/rtcl-review2/tools/_ops_{os.getpid()}.txt'
    open(path, 'w').write('\n'.join(lines) + '\n')
    env = {'SEED': str(seed), 'OPSFILE': path, 'EXCLUDE': os.environ.get('EXCLUDE', '')}
    oo, oe, orc = run(O, path, env)
    ro, re, rrc = run(R, path, env)
    if 'panicked' in ro + re:
        raise SystemExit('oracle panicked?! ' + (oe + re)[:300])
    if orc != 0:
        raise SystemExit(f'oracle rc={orc}: {(oe)[:300]}')
    if 'panicked' in re:
        return ('PANIC', re.split('panicked at')[1].strip().splitlines()[0][:80])
    a, b = oo.splitlines(), ro.splitlines()
    if len(a) != len(b):
        return ('SHAPE', f'{len(a)} vs {len(b)}')
    keys = tuple(x.split(' ', 2)[0:2][0] + ' ' + (x.split(' ', 2)[1] if x.startswith(('V ', 'TR ')) else '')
                 for x, y in zip(a, b) if x != y)
    return ('DIFF', keys) if keys else ('SAME', ())
def minimize(lines, seed, want):
    """want: signature predicate on compare() result."""
    def ok(ls):
        try: r = compare(ls, seed)
        except SystemExit: return None
        return r if want(r) else None
    cur = lines
    r = ok(cur)
    if r is None: raise SystemExit('initial sequence does not reproduce')
    changed = True
    while changed:
        changed = False
        i = 0
        while i < len(cur):
            cand = cur[:i] + cur[i+1:]
            if cand and ok(cand) is not None:
                cur = cand; changed = True
            else:
                i += 1
    return cur, ok(cur)
if __name__ == '__main__':
    seed = int(sys.argv[1]); src = sys.argv[2]
    if len(sys.argv) > 3: F = sys.argv[3]
    if len(sys.argv) > 4: OPS = None
    lines = [l for l in open(src).read().split('\n') if l]
    full = compare(lines, seed)
    print('full:', full[0], full[1] if full[0] == 'PANIC' else full[1][:6], f'({len(lines)} ops)')
    if full[0] == 'SAME': raise SystemExit
    if full[0] == 'PANIC':
        want = lambda r: r[0] == 'PANIC'
    else:
        key = full[1][0]
        want = lambda r: r[0] == 'DIFF' and key in r[1]
        print('target key:', key)
    cur, r = minimize(lines, seed, want)
    print(f'minimal: {len(cur)} ops ->', r[0], r[1] if r[0] == 'PANIC' else r[1])
    for i, l in enumerate(cur): print(f'  {i}: {describe(l)}')
    open(f'/tmp/rtcl-review2/min-{seed}.txt', 'w').write('\n'.join(cur) + '\n')
