#!/usr/bin/env python3
"""Option coverage probe: which documented command options never appear in a
`when:` script?

For every global command, ask the tclsh 9.1 oracle for its option menu by
passing a bogus `-option` (and, for ensembles, a bogus option after each
subcommand). Any option listed in the resulting "must be ..." / "bad option"
message but never exercised by a rule is reported.

This is a heuristic: a menu only exists for commands that validate options
this way, and an option may be legitimately covered without the literal
token appearing. Treat the output as a review queue, not a bug list.

Usage:
    python3 specs/scripts/options-91.py
    python3 specs/scripts/options-91.py --cmd lsearch
    TCLSH_91=/path/to/tclsh9.1 python3 specs/scripts/options-91.py
"""
import argparse
import os
import re
import subprocess
import sys
from collections import defaultdict
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SPECS = REPO / "specs"
TCL = os.environ.get("TCLSH_91", str(REPO / ".refer/tcl910/inst/bin/tclsh9.1"))

# Ensembles whose subcommands have their own option menus.
ENSEMBLES = [
    "after", "array", "binary", "chan", "clock", "dict", "encoding", "file",
    "info", "interp", "namespace", "package", "string", "tcl::prefix",
    "timer", "unicode", "zipfs",
]

BAD = "-__bogus_option__"
MENU_RE = re.compile(r"must be (.*?)(?:\.|$)", re.S)
OPT_RE = re.compile(r"(?<![\w-])--?[A-Za-z][A-Za-z0-9-]*")


def oracle(script: str) -> str:
    try:
        r = subprocess.run([TCL], input=script, text=True, capture_output=True, timeout=5)
    except subprocess.TimeoutExpired:
        return ""
    return r.stdout


def all_commands() -> list[str]:
    return [c for c in oracle("puts [join [lsort [info commands]] \\n]").split() if c]


def subcommands(ens: str) -> list[str]:
    out = oracle("catch {%s %s} m; puts $m" % (ens, BAD))
    m = MENU_RE.search(out.strip())
    if not m:
        return []
    body = m.group(1).replace("or ", "")
    return [p.strip().strip('"') for p in body.split(",") if p.strip() and " " not in p.strip()]


def options_for(cmdline: str) -> list[str]:
    out = oracle("catch {%s %s} m; puts $m" % (cmdline, BAD))
    if "must be" not in out and "bad option" not in out and "bad switch" not in out:
        return []
    m = MENU_RE.search(out)
    if not m:
        return []
    opts = []
    for tok in OPT_RE.findall(m.group(1)):
        if tok in ("-", "--") or tok.startswith("--"):
            continue
        opts.append(tok)
    return opts


def when_scripts() -> list[str]:
    scripts = []
    for p in SPECS.glob("*.allium"):
        for line in p.read_text().splitlines():
            s = line.strip()
            if s.startswith("when:") and "Evaluates(" in s:
                scripts.append(s)
    return scripts


def covered(scripts, cmd, sub, opt):
    for s in scripts:
        if not re.search(r"(?<![\w:])" + re.escape(cmd) + r"(?![\w:])", s):
            continue
        if sub and not re.search(r"(?<![\w:])" + re.escape(cmd) + r"\s+" + re.escape(sub) + r"(?![\w-])", s):
            continue
        if re.search(r"(?<![\w-])" + re.escape(opt) + r"(?![\w-])", s):
            return True
    return False


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--cmd", help="only this command")
    ap.add_argument("--all", action="store_true", help="also report covered options")
    args = ap.parse_args()

    if not Path(TCL).exists():
        print(f"oracle not found: {TCL}", file=sys.stderr)
        return 2

    scripts = when_scripts()
    cmds = [args.cmd] if args.cmd else all_commands()
    gaps = {}
    total = 0
    for cmd in cmds:
        wanted = options_for(cmd)
        if wanted:
            miss = [o for o in wanted if not covered(scripts, cmd, None, o)]
            total += len(wanted)
            if miss:
                gaps[cmd] = (wanted, miss)
        if cmd in ENSEMBLES:
            for sub in subcommands(cmd):
                wanted = options_for(f"{cmd} {sub}")
                if not wanted:
                    continue
                miss = [o for o in wanted if not covered(scripts, cmd, sub, o)]
                total += len(wanted)
                if miss:
                    gaps[f"{cmd} {sub}"] = (wanted, miss)

    print(f"commands={len(cmds)} option-faces={total} gaps={len(gaps)}")
    for name in sorted(gaps):
        wanted, miss = gaps[name]
        print(f"  {name}: {len(miss)}/{len(wanted)} missing -> {' '.join(miss)}")
        if args.all:
            print(f"      known: {' '.join(wanted)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
