#!/usr/bin/env python3
"""inventory.py — rtcl vs tclsh 9.1 双端命令清单采集与差异

对两个解释器各采集：
  - 顶层 `lsort [info commands]`（-c/stdin 口径，history 在位）
  - `namespace children ::` 及 ::tcl / ::oo 的 children
  - `info commands ::tcl::*` / ::tcl::mathop / ::tcl::mathfunc / ::oo::*
  - ::oo::define / ::oo::objdefine / ::oo::Helpers / ::oo::InfoClass /
    ::oo::InfoObject 词表（经各自命令的 ensemble 消息面回显）
  - `package names`
  - `info procs ::tcl::*`
  - 每命令实现形态（proc 与否）、usage/args（rtcl: info usage/proc 形参）

产出 docs/commands/inventory.json（机器可读，gen_docs.py 的输入）与
stdout 差异摘要。可复跑：相同环境输出逐字节稳定（除绝对路径外不落盘）。

用法：python3 tools/cmddoc/inventory.py [--update]
  --update  把结果写回 docs/commands/inventory.json（默认只打印差异）
"""
import argparse
import json
import os
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
ORACLE = os.environ.get("JUDGE_ORACLE") or os.path.join(
    ROOT, ".refer", "tcl910", "inst", "bin", "tclsh9.1")
RTCL = os.environ.get("RTCL_BIN") or os.path.join(ROOT, "target", "release", "rtcl")
OUT = os.path.join(ROOT, "docs", "commands", "inventory.json")

# 一条探针脚本回显全部清单面。标记行便于逐段截取。
# ::tcl::<ensemble>::* 平行族（9.1 把全局 ensemble 同时注册成名字空间
# 拆分命令形态，如 ::tcl::string::length）逐一采集。
PROBE = r"""
puts "@PATCHLEVEL\t[info patchlevel]"
puts "@COMMANDS\t[lsort [info commands]]"
puts "@PROCS\t[lsort [info procs]]"
puts "@CHILDREN-ROOT\t[lsort [namespace children ::]]"
puts "@CHILDREN-TCL\t[lsort [namespace children ::tcl]]"
puts "@CHILDREN-OO\t[lsort [namespace children ::oo]]"
puts "@TCL-CMDS\t[lsort [info commands ::tcl::*]]"
puts "@MATHOP\t[lsort [info commands ::tcl::mathop::*]]"
puts "@MATHFUNC\t[lsort [info commands ::tcl::mathfunc::*]]"
foreach fam {array binary chan clock encoding file info namespace prefix \
                 process string timer unicode zipfs zlib dict} {
    puts "@FAM-$fam\t[lsort [info commands ::tcl::${fam}::*]]"
}
puts "@UNSUPPORTED\t[lsort [info commands ::tcl::unsupported::*]]"
puts "@OO-CMDS\t[lsort [info commands ::oo::*]]"
puts "@OO-DEFINE\t[lsort [info commands ::oo::define::*]]"
puts "@OO-OBJDEFINE\t[lsort [info commands ::oo::objdefine::*]]"
puts "@OO-HELPERS\t[lsort [info commands ::oo::Helpers::*]]"
puts "@OO-INFOCLASS\t[lsort [info commands ::oo::InfoClass::*]]"
puts "@OO-INFOOBJECT\t[lsort [info commands ::oo::InfoObject::*]]"
puts "@PKG-NAMES\t[lsort [package names]]"
puts "@TCL-PROCS\t[lsort [info procs ::tcl::*]]"
puts "@OO-PROCS\t[lsort [info procs ::oo::*]]"
"""


def run(interp, script, stdin_mode):
    """跑一段探针脚本，返回 stdout 文本。stdin_mode=True 走 stdin（oracle），
    False 走 -c（rtcl）。两者对 tclsh 的 history 自动装载语义同形。"""
    if stdin_mode:
        p = subprocess.run([interp], input=script, capture_output=True,
                           text=True, timeout=60)
    else:
        p = subprocess.run([interp, "-c", script], capture_output=True,
                           text=True, timeout=60)
    if p.returncode != 0:
        print(f"!! {interp} rc={p.returncode}: {p.stderr[:500]}", file=sys.stderr)
    return p.stdout


def parse(text):
    """把 @TAG\t行解析成 dict[str, list[str]]。"""
    out = {}
    for line in text.splitlines():
        if line.startswith("@"):
            tag, _, val = line.partition("\t")
            out[tag[1:]] = val.split() if val else []
    return out


USAGE_PROBE_TMPL = r"""
foreach c {%(names)s} {
    if {[catch {info usage $c} u]} { set u {} }
    puts "U\t$c\t$u"
}
"""


def collect_usage(interp, names):
    """rtcl 专有：info usage 逐命令 usage 串（builtin 元数据表）。"""
    if not names:
        return {}
    script = USAGE_PROBE_TMPL % {"names": " ".join(names)}
    out = run(interp, script, stdin_mode=False)
    usage = {}
    for line in out.splitlines():
        if line.startswith("U\t"):
            _, name, u = line.split("\t", 2)
            usage[name] = u
    return usage


ISPROC_PROBE_TMPL = r"""
foreach c {%(names)s} {
    set w [namespace which -command $c]
    if {$w ne ""} {
        puts "P\t$c\t[expr {[info procs $w] ne "" ? 1 : 0}]"
    }
}
"""


def collect_isproc(interp, names, stdin=False):
    """逐命令标记是否 proc（脚本）实现——喂 SCRIPT_IMPL_CMDS 与文档
    「实现形态」栏。"""
    if not names:
        return {}
    script = ISPROC_PROBE_TMPL % {"names": " ".join(names)}
    out = run(interp, script, stdin_mode=stdin)
    isproc = {}
    for line in out.splitlines():
        if line.startswith("P\t"):
            _, name, flag = line.split("\t")
            isproc[name] = bool(int(flag))
    return isproc


def lstrip(names):
    """去掉 :: 前缀便于并排比较（保留原名在 raw 里）。"""
    return [n[2:] if n.startswith("::") else n for n in names]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--update", action="store_true")
    args = ap.parse_args()

    o = parse(run(ORACLE, PROBE, stdin_mode=True))
    r = parse(run(RTCL, PROBE, stdin_mode=False))

    # rtcl 侧逐命令元数据：usage（rtcl 扩展面）+ 是否 proc 实现。
    # 只对顶层规范 117 + 两端一致的族采集；缺失命令自然跳过。
    r["USAGE"] = collect_usage(RTCL, r.get("COMMANDS", []))
    r["ISPROC"] = collect_isproc(RTCL, r.get("COMMANDS", []))
    o["ISPROC"] = collect_isproc(ORACLE, o.get("COMMANDS", []), stdin=True)

    inv = {"oracle": o, "rtcl": r, "diff": {}}
    diffs = inv["diff"]
    for tag in sorted(set(o) | set(r)):
        ov, rv = o.get(tag, []), r.get(tag, [])
        if ov != rv:
            diffs[tag] = {
                "oracle_only": [n for n in ov if n not in rv],
                "rtcl_only": [n for n in rv if n not in ov],
                "same": [n for n in ov if n in rv],
            }
        elif tag not in ("PATCHLEVEL",):
            # 记录一致面，供 gen_docs 使用
            pass

    # —— 摘要打印 ——
    def show(tag):
        d = diffs.get(tag)
        if not d:
            print(f"  = {tag}: 一致（{len(o.get(tag, []))} 项）")
            return
        print(f"  ! {tag}: oracle {len(o.get(tag, []))} / rtcl {len(r.get(tag, []))}")
        if d["oracle_only"]:
            print(f"      oracle-only: {d['oracle_only']}")
        if d["rtcl_only"]:
            print(f"      rtcl-only:   {d['rtcl_only']}")

    print(f"patchlevel: oracle={o.get('PATCHLEVEL')} rtcl={r.get('PATCHLEVEL')}")
    for tag in ("COMMANDS", "PROCS", "CHILDREN-ROOT", "CHILDREN-TCL", "CHILDREN-OO",
                "TCL-CMDS", "MATHOP", "MATHFUNC", "OO-CMDS", "OO-DEFINE",
                "OO-OBJDEFINE", "OO-HELPERS", "OO-INFOCLASS", "OO-INFOOBJECT",
                "PKG-NAMES", "TCL-PROCS", "OO-PROCS", "UNSUPPORTED"):
        show(tag)
    for fam in ("array", "binary", "chan", "clock", "encoding", "file", "info",
                "namespace", "prefix", "process", "string", "timer", "unicode",
                "zipfs", "zlib", "dict"):
        show(f"FAM-{fam}")

    if args.update:
        os.makedirs(os.path.dirname(OUT), exist_ok=True)
        with open(OUT, "w", encoding="utf-8") as f:
            json.dump(inv, f, ensure_ascii=False, indent=1, sort_keys=True)
            f.write("\n")
        print(f"inventory: 写 {OUT}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
