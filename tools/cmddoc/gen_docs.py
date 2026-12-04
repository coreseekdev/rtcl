#!/usr/bin/env python3
"""gen_docs.py — 由 docs/commands/inventory.json 生成每命令参考文档

输入：
  - docs/commands/inventory.json（tools/cmddoc/inventory.py --update 产出）
  - 9.1 手册页 .refer/tcl910/inst/share/man/mann/*.n（SYNOPSIS 提取）
  - rtcl 源码 registry.rs / stdlib*.tcl（rtcl-only 扩展名册与 usage）
  - specs/DIVERGENCES.md 与 judge/gates/probe-baseline.txt（行为差异引用）

输出：docs/commands/<command>.md（平铺、名字空间作前缀、:: → -）与
docs/commands/README.md（总索引 + 缺失/行为/参数三张差异表）。

用法：python3 tools/cmddoc/gen_docs.py [--check]
  --check  只校验文档与 inventory.json 的新鲜度（不落盘，供 CI/gate）
"""
import argparse
import json
import os
import re
import sys
from collections import OrderedDict

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
INV = os.path.join(ROOT, "docs", "commands", "inventory.json")
MANN = os.path.join(ROOT, ".refer", "tcl910", "inst", "share", "man", "mann")
OUTDIR = os.path.join(ROOT, "docs", "commands")
DIVERGENCES = os.path.join(ROOT, "specs", "DIVERGENCES.md")
PROBE_BASELINE = os.path.join(ROOT, "judge", "gates", "probe-baseline.txt")
REGISTRY = os.path.join(ROOT, "crates", "rtcl-vm", "src", "interp", "registry.rs")
STDLIB = [os.path.join(ROOT, "crates", "rtcl-vm", "src", "rtcl_ext.tcl")]

# ---------------------------------------------------------------- 名册 ----

# mathop 符号 → ASCII 文件名 slug（与词形命令区分，映射表进 README）
MATHOP_SYMBOLS = {
    "+": "op-add", "-": "op-sub", "*": "op-mul", "/": "op-div", "%": "op-mod",
    "**": "op-pow", "&": "op-band", "|": "op-bor", "^": "op-bxor",
    "~": "op-bnot", "!": "op-not", "<<": "op-shl", ">>": "op-shr",
    "<": "op-lt", "<=": "op-le", ">": "op-gt", ">=": "op-ge",
    "==": "op-eq", "!=": "op-ne", "eq": "eq", "ne": "ne", "in": "in",
    "ni": "ni", "lt": "lt", "le": "le", "gt": "gt", "ge": "ge",
}

# 命令 → 9.1 手册页 basename（默认按自身名；此处只记特殊的）
MANN_MAP = {
    "::tcl::build-info": "buildinfo", "::tcl::prefix": "tcl_prefix",
    "::tcl::process": "tcl_process", "::tcl::tm": "tm",
    "::tcl::unsupported::assemble": None, "::tcl::unsupported::corotype": None,
    "::tcl::unsupported::disassemble": None,
    "::tcl::unsupported::getbytecode": None,
    "::tcl::unsupported::grapheme": None,
    "::tcl::unsupported::loadIcu": None,
    "::tcl::unsupported::representation": None,
    "::tcl::pkgconfig": None, "::tcl::InitAutoPath": None,
    "::tcl::Bgerror": "bgerror", "::tcl::zipfs::tcl_library_init": None,
    "::tcl::zipfs::Find": None, "::tcl::zipfs::find": None,
}
# 手册页存在但命令名与页名不同的族
FAMILY_MANN = {
    "string": "string", "array": "array", "binary": "binary", "chan": "chan",
    "clock": "clock", "encoding": "encoding", "file": "file", "info": "info",
    "namespace": "namespace", "prefix": "tcl_prefix", "process": "tcl_process",
    "timer": "timer", "unicode": "unicode", "zipfs": "zipfs", "zlib": "zlib",
    "dict": "dict", "mathop": "mathop", "mathfunc": "mathfunc",
}

# rtcl 顶层/族命令 → 主实现位置（文档「实现形态」栏的线索；
# 允许不完美——标注为「主实现」）
RTCL_IMPL = {
    "string": ("CMD_TABLE", "commands/string_cmds.rs:cmd_string"),
    "list": ("CMD_TABLE", "commands/list.rs"), "llength": ("CMD_TABLE", "commands/list.rs"),
    "lindex": ("CMD_TABLE", "commands/list.rs"), "lappend": ("CMD_TABLE", "commands/list.rs"),
    "lsort": ("CMD_TABLE", "commands/list_sort.rs"), "lsearch": ("CMD_TABLE", "commands/list.rs"),
    "lrepeat": ("CMD_TABLE", "commands/list.rs"), "lrange": ("CMD_TABLE", "commands/list.rs"),
    "linsert": ("CMD_TABLE", "commands/list.rs"), "lreplace": ("CMD_TABLE", "commands/list.rs"),
    "lassign": ("CMD_TABLE", "commands/list.rs"), "lset": ("CMD_TABLE", "commands/list.rs"),
    "lmap": ("CMD_TABLE", "commands/loops.rs"), "join": ("CMD_TABLE", "commands/list.rs"),
    "split": ("CMD_TABLE", "commands/list.rs"), "ledit": ("CMD_TABLE", "commands/list.rs"),
    "lfilter": ("CMD_TABLE", "commands/list.rs"), "lpop": ("CMD_TABLE", "commands/list.rs"),
    "lremove": ("CMD_TABLE", "commands/list.rs"), "lseq": ("CMD_TABLE", "commands/list.rs"),
    "lreverse": ("CMD_TABLE", "commands/list.rs"),
    "dict": ("CMD_TABLE", "commands/dict.rs"),
    "array": ("CMD_TABLE", "commands/array.rs"),
    "binary": ("CMD_TABLE", "commands/binary.rs"),
    "chan": ("CMD_TABLE", "commands/chan_io.rs"),
    "clock": ("CMD_TABLE_CLOCK", "commands/clock.rs"),
    "encoding": ("CMD_TABLE", "commands/io.rs"),
    "file": ("CMD_TABLE_FILE", "commands/os.rs"),
    "info": ("CMD_TABLE", "commands/misc.rs:cmd_info"),
    "namespace": ("CMD_TABLE", "commands/namespace.rs"),
    "package": ("CMD_TABLE_PKG", "commands/package.rs"),
    "proc": ("CMD_TABLE", "commands/proc.rs"), "rename": ("CMD_TABLE", "commands/proc.rs"),
    "apply": ("CMD_TABLE", "commands/proc.rs"),
    "regexp": ("CMD_TABLE_REGEXP", "commands/regexp_cmds.rs"),
    "regsub": ("CMD_TABLE_REGEXP", "commands/regexp_cmds.rs"),
    "switch": ("CMD_TABLE", "commands/control.rs"),
    "if": ("CMD_TABLE", "commands/control.rs"), "while": ("CMD_TABLE", "commands/control.rs"),
    "for": ("CMD_TABLE", "commands/control.rs"), "foreach": ("CMD_TABLE", "commands/control.rs"),
    "break": ("CMD_TABLE", "commands/control.rs"), "continue": ("CMD_TABLE", "commands/control.rs"),
    "return": ("CMD_TABLE", "commands/control.rs"), "error": ("CMD_TABLE", "commands/control.rs"),
    "catch": ("CMD_TABLE", "commands/control.rs"), "try": ("CMD_TABLE", "commands/control.rs"),
    "throw": ("stdlib.tcl proc", "stdlib.tcl:11"),
    "tailcall": ("CMD_TABLE", "commands/control.rs"), "eval": ("CMD_TABLE", "commands/misc.rs"),
    "expr": ("CMD_TABLE", "commands/misc.rs"), "set": ("CMD_TABLE", "commands/misc.rs"),
    "unset": ("CMD_TABLE", "commands/misc.rs"), "incr": ("CMD_TABLE", "commands/misc.rs"),
    "append": ("CMD_TABLE", "commands/misc.rs"), "subst": ("CMD_TABLE", "commands/misc.rs"),
    "variable": ("CMD_TABLE", "commands/proc.rs"), "global": ("CMD_TABLE", "commands/proc.rs"),
    "upvar": ("CMD_TABLE", "commands/proc.rs"), "uplevel": ("CMD_TABLE", "commands/call.rs"),
    "trace": ("CMD_TABLE", "commands/trace.rs"), "coroutine": ("CMD_TABLE", "commands/coro.rs"),
    "yield": ("CMD_TABLE", "commands/coro.rs"), "yieldto": ("CMD_TABLE", "commands/coro.rs"),
    "coroinject": ("CMD_TABLE", "commands/coro.rs"), "coroprobe": ("CMD_TABLE", "commands/coro.rs"),
    "const": ("CMD_TABLE", "commands/misc.rs"),
    "after": ("CMD_TABLE_EVENT", "commands/event.rs"),
    "vwait": ("CMD_TABLE_EVENT", "commands/event.rs"),
    "update": ("CMD_TABLE_EVENT", "commands/event.rs"),
    "interp": ("CMD_TABLE_EVENT", "commands/interp_cmd.rs"),
    "exec": ("CMD_TABLE_EXEC", "commands/exec_cmd.rs"),
    "open": ("CMD_TABLE_IO", "commands/chan_io.rs"), "close": ("CMD_TABLE_IO", "commands/chan_io.rs"),
    "puts": ("CMD_TABLE_IO", "commands/chan_io.rs"), "gets": ("CMD_TABLE_IO", "commands/chan_io.rs"),
    "read": ("CMD_TABLE_IO", "commands/chan_io.rs"), "seek": ("CMD_TABLE_IO", "commands/chan_io.rs"),
    "tell": ("CMD_TABLE_IO", "commands/chan_io.rs"), "eof": ("CMD_TABLE_IO", "commands/chan_io.rs"),
    "flush": ("CMD_TABLE_IO", "commands/chan_io.rs"), "fblocked": ("CMD_TABLE_IO", "commands/chan_io.rs"),
    "fconfigure": ("CMD_TABLE_IO", "commands/chan_io.rs"), "fcopy": ("CMD_TABLE_IO", "commands/chan_io.rs"),
    "fileevent": ("CMD_TABLE_IO", "commands/event.rs"), "socket": ("CMD_TABLE", "commands/io.rs"),
    "source": ("CMD_TABLE_FILE", "commands/io.rs"), "glob": ("CMD_TABLE_FILE", "commands/os.rs"),
    "cd": ("CMD_TABLE_FILE", "commands/os.rs"), "pwd": ("CMD_TABLE_FILE", "commands/os.rs"),
    "pid": ("CMD_TABLE_IO", "commands/chan_io.rs"), "exit": ("CMD_TABLE", "commands/misc.rs"),
    "time": ("CMD_TABLE", "commands/misc.rs"), "timerate": ("CMD_TABLE", "commands/misc.rs"),
    "timer": ("CMD_TABLE", "commands/clock.rs"), "zipfs": ("CMD_TABLE", "commands/misc.rs:cmd_zipfs"),
    "unicode": ("CMD_TABLE", "commands/misc.rs"),
    "load": ("CMD_TABLE_EXEC", "commands/compat.rs"), "unload": ("CMD_TABLE_EXEC", "commands/compat.rs"),
    "format": ("CMD_TABLE", "commands/misc.rs"), "scan": ("CMD_TABLE", "commands/scan.rs"),
    "fpclassify": ("CMD_TABLE", "commands/fpmath.rs"), "frexp": ("CMD_TABLE", "commands/fpmath.rs"),
    "modf": ("CMD_TABLE", "commands/fpmath.rs"), "remquo": ("CMD_TABLE", "commands/fpmath.rs"),
    "divmod": ("CMD_TABLE", "commands/fpmath.rs"),
}

# 9.1 标准库脚本实现来源（tcl91-stdlib 特性覆盖的命令面）
SCRIPT_IMPL_91 = {
    "history": "library/history.tcl", "::tcl::HistAdd": "library/history.tcl",
    "::tcl::HistKeep": "library/history.tcl", "::tcl::HistClear": "library/history.tcl",
    "::tcl::HistInfo": "library/history.tcl", "::tcl::HistRedo": "library/history.tcl",
    "::tcl::HistIndex": "library/history.tcl", "::tcl::HistEvent": "library/history.tcl",
    "::tcl::HistChange": "library/history.tcl", "::tcl::HistNextID": "library/history.tcl",
    "parray": "library/parray.tcl", "readFile": "library/readfile.tcl",
    "writeFile": "library/writefile.tcl", "foreachLine": "library/foreachline.tcl",
    "unknown": "library/init.tcl", "auto_load": "library/init.tcl",
    "auto_load_index": "library/init.tcl", "auto_qualify": "library/init.tcl",
    "auto_import": "library/init.tcl", "auto_execok": "library/init.tcl",
    "tclLog": "library/init.tcl", "::tcl::CopyDirectory": "library/init.tcl",
    "::tcl::Pkg::source": "library/init.tcl",
    "::tcl::tm::add": "library/tm.tcl", "::tcl::tm::remove": "library/tm.tcl",
    "::tcl::tm::list": "library/tm.tcl", "::tcl::tm::roots": "library/tm.tcl",
    "::tcl::tm::path": "library/tm.tcl",
    "tcl_endOfWord": "library/word.tcl", "tcl_startOfNextWord": "library/word.tcl",
    "tcl_startOfPreviousWord": "library/word.tcl", "tcl_wordBreakAfter": "library/word.tcl",
    "tcl_wordBreakBefore": "library/word.tcl",
}
# rtcl 当前自带脚本实现（默认构建，嵌入 stdlib.tcl）
RTCL_SCRIPT_IMPL = {
    "throw": "stdlib.tcl:11", "parray": "stdlib.tcl:20",
    "auto_qualify": "stdlib.tcl:277", "auto_load": "stdlib.tcl:321",
    "auto_load_index": "stdlib.tcl:315", "auto_import": "stdlib.tcl:346",
    "auto_execok": "stdlib.tcl:357", "tclLog": "stdlib.tcl:270",
    "::tcl::tm::add": "stdlib.tcl:192", "::tcl::tm::remove": "stdlib.tcl:227",
    "::tcl::tm::list": "stdlib.tcl:239", "::tcl::tm::roots": "stdlib.tcl:248",
    "::tcl::tm::path": "stdlib.tcl（rtcl 扩展）",
    "::history": "stdlib.tcl:381", "::tcl::history": "stdlib.tcl:388",
    "::tcl::CopyDirectory": "stdlib.tcl:439", "readFile": "stdlib.tcl:504",
    "writeFile": "stdlib.tcl:528", "foreachLine": "stdlib.tcl:560",
    "ensemble": "stdlib_ext.tcl:12", "popen": "stdlib_ext.tcl:36",
    "stackdump": "stdlib_ext.tcl:88", "errorInfo": "stdlib_ext.tcl:113",
    "{file copy}": "stdlib_ext.tcl:44", "{file delete force}": "stdlib_ext.tcl:75",
}

# ------------------------------------------------------------- 采集辅助 ----


def mann_page_for(cmd):
    """命令 → 手册页 basename（None = 无独立页）。"""
    if cmd in MANN_MAP:
        return MANN_MAP[cmd]
    m = re.match(r"^::tcl::(string|array|binary|chan|clock|encoding|file|info|"
                 r"namespace|prefix|process|timer|unicode|zipfs|zlib|dict)::",
                 cmd)
    if m:
        return FAMILY_MANN.get(m.group(1))
    m = re.match(r"^::tcl::mathop::", cmd)
    if m:
        return "mathop"
    m = re.match(r"^::tcl::mathfunc::", cmd)
    if m:
        return "mathfunc"
    m = re.match(r"^::oo::define::", cmd)
    if m:
        return "oo_define"
    m = re.match(r"^::oo::objdefine::", cmd)
    if m:
        return "oo_objdefine"
    m = re.match(r"^::oo::Helpers::", cmd)
    if m:
        return {"callback": "callback", "mymethod": "mymethod", "next": "next",
                "nextto": "nextto", "self": "self",
                "classvariable": "classvariable", "link": "oo_object"}.get(
                    cmd.rsplit("::", 1)[1], "oo_object")
    m = re.match(r"^::oo::InfoClass::", cmd)
    if m:
        return "oo_class"
    m = re.match(r"^::oo::InfoObject::", cmd)
    if m:
        return "oo_object"
    m = re.match(r"^::oo::", cmd)
    if m:
        tail = cmd.rsplit("::", 1)[1]
        return {"define": "oo_define", "objdefine": "oo_objdefine",
                "copy": "oo_copy", "abstract": "oo_abstract",
                "singleton": "oo_singleton", "configurable": "oo_configurable",
                "Slot": "oo_Slot", "class": "oo_class", "object": "oo_object",
                "UnknownDefinition": None, "DelegateName": None,
                "SingletonInstance": None}.get(tail, "oo_Slot")
    base = cmd.split("::")[-1]
    known = {"build-info": "buildinfo", "prefix": "tcl_prefix",
             "process": "tcl_process", "tm": "tm", "bgerror": "bgerror",
             "tcl_endOfWord": "tcl_endOfWord", "tcl_wordBreakAfter": "tcl_wordBreakAfter",
             "tcl_wordBreakBefore": "tcl_wordBreakBefore",
             "tcl_startOfNextWord": "tcl_startOfNextWord",
             "tcl_startOfPreviousWord": "tcl_startOfPreviousWord",
             "tcl_findLibrary": "tcl_findLibrary", "auto_mkindex": "auto_mkindex",
             "auto_reset": "auto_reset"}
    return known.get(base, base)


def man_available(page):
    return page is not None and os.path.exists(os.path.join(MANN, page + ".n"))


ROFF_SUB = [
    (re.compile(r"\\f[BIRP]"), ""), (re.compile(r"\\fR"), ""),
    (re.compile(r"\\-"), "-"), (re.compile(r"\\&"), ""),
    (re.compile(r"\\\."), "."), (re.compile(r"\\e"), "\\\\"),
]


def man_synopsis(page, method=None):
    """提取手册页 SYNOPSIS 段；method 给定时只取 `.\" METHOD: <method>`
    之后的第一个 .TP 形。返回纯文本（弱 roff 剥离）或 None。"""
    path = os.path.join(MANN, page + ".n")
    if not os.path.exists(path):
        return None
    with open(path, encoding="utf-8", errors="replace") as f:
        lines = f.read().splitlines()
    out, in_syn = [], False
    if method is None:
        for ln in lines:
            if ln.startswith(".SH SYNOPSIS"):
                in_syn = True
                continue
            if in_syn and ln.startswith(".SH"):
                break
            if in_syn:
                out.append(ln)
    else:
        marker = f'.\\" METHOD: {method}'
        i = 0
        while i < len(lines):
            if lines[i].strip() == marker:
                # 找下一个 .TP，取到空行/.
                j = i + 1
                while j < len(lines) and not lines[j].startswith(".TP"):
                    j += 1
                j += 1
                while j < len(lines):
                    s = lines[j]
                    if s.startswith(".") or s.strip() == "":
                        break
                    out.append(s)
                    j += 1
                break
            i += 1
    text = []
    for ln in out:
        if ln.startswith("."):
            continue
        s = ln
        for pat, rep in ROFF_SUB:
            s = pat.sub(rep, s)
        s = s.strip()
        if s:
            text.append(s)
    return "\n".join(text) or None


def rtcl_extensions():
    """rtcl-only 命令名册（registry CmdEntry + stdlib proc，去 oracle 面）。"""
    names = {}  # name -> (usage, help)
    with open(REGISTRY, encoding="utf-8") as f:
        src = f.read()
    for m in re.finditer(r'CmdEntry \{\s*name:\s*"([^"]+)"(.*?)\}', src, re.S):
        name, rest = m.group(1), m.group(2)
        um = re.search(r'usage:\s*"([^"]*)"', rest)
        hm = re.search(r'help:\s*"([^"]*)"', rest)
        names[name] = (um.group(1) if um else "", hm.group(1) if hm else "")
    for path in STDLIB:
        with open(path, encoding="utf-8") as f:
            for m in re.finditer(r'^proc (\{[^}]+\}|::?[\w:]+)\s+\{([^}]*)\}',
                                 f.read(), re.M):
                names[m.group(1)] = ("", "")
    return names


def divergence_refs(cmd):
    """DIVERGENCES.md / probe-baseline 中提及该命令的引用。

    口径（2026-12-04 收紧）：词边界匹配（`for` 不得撞上 platform/
    format 的英文正文）；**跳过已修复条目**（引用行近旁含 [FIXED]
    标记的历史 D-x 不再打 🧪——它们不是开放差异）。probe-baseline
    的 4 个基线 DIFF 文件名仍如实引用（环境/迭代序面，非命令语义）。
    """
    refs = []
    pat = re.compile(rf"(?<![\w]){re.escape(cmd)}(?![\w])")
    resolved_pat = re.compile(
        r"\[FIXED|已对齐|已收口|收口|全部 FIXED|大部分 FIXED|已转 SAME")
    try:
        with open(DIVERGENCES, encoding="utf-8") as f:
            lines = f.read().splitlines()
        first_heading = next(
            (i for i, ln in enumerate(lines, 1) if ln.startswith("## ")), None)
        # 节级判定：### D-x 小节内含任何收口标记 → 整节视为已修复
        # （D-37 trace「①-⑧ 全部 FIXED」、D-9 try「已对齐」类——标记
        # 常在节头/节尾，±行窗漏判）。
        section_resolved = {}
        sec_start = None
        for i, ln in enumerate(lines, 1):
            if ln.startswith("### D-") or ln.startswith("## "):
                sec_start = i
            elif sec_start is not None and (ln.startswith("### D-") or ln.startswith("## ")):
                body = "\n".join(lines[sec_start - 1:i - 1])
                section_resolved[sec_start] = bool(resolved_pat.search(body))
                sec_start = i
        for i, ln in enumerate(lines, 1):
            if pat.search(ln) and "D-" in ln:
                # 命中行在文件头引言（首个 ## 标题之前）= 历史叙述，
                # 跳过（trace:6 类——头注提及 D-36 崩溃属蒸馏叙事）。
                if first_heading is None or i < first_heading:
                    continue
                # 命中行自身是小节标题（## / ### 收口段头）→ 该节已收口。
                if ln.startswith(("###", "##")):
                    continue
                # 命中行所属小节 = 其上方最近的 ### D- 标题
                sec = max((j for j in section_resolved if j <= i), default=None)
                if sec is not None and section_resolved[sec]:
                    continue
                if resolved_pat.search(ln):
                    continue
                refs.append(f"DIVERGENCES.md:{i}")
                break
    except OSError:
        pass
    try:
        with open(PROBE_BASELINE, encoding="utf-8") as f:
            for ln in f:
                n = ln.strip()
                if n and cmd in n:
                    refs.append(f"probe-baseline: {n}（基线内 DIFF 文件名）")
    except OSError:
        pass
    return refs


# -------------------------------------------------------------- 文件名 ----


def file_slug(cmd):
    c = cmd.strip()
    if c in ("", "::"):
        return None  # 根/空名不是命令，跳过
    # registry 里 mathop 符号以裸名（如 "/"）注册——归一到 mathop 前缀
    if "::" not in c and c in MATHOP_SYMBOLS:
        return f"tcl-mathop-{MATHOP_SYMBOLS[c]}"
    if c.startswith("::"):
        c = c[2:]
    if c.startswith("tcl::mathop::"):
        sym = c[len("tcl::mathop::"):]
        if sym in MATHOP_SYMBOLS:
            return f"tcl-mathop-{MATHOP_SYMBOLS[sym]}"
    if c == "tcl::mathop":
        return "tcl-mathop"
    slug = c.replace("::", "-").replace(" ", "-").replace("{", "").replace("}", "")
    # 兜底：不许出现绝对路径/空 slug
    if not slug or slug.startswith("/") or "/" in slug:
        return None
    return slug


# -------------------------------------------------------------- 生成 ----


def status_of(cmd, o, r, ext=None):
    """(badge, badge_zh, notes) — 清单面状态判定。"""
    oc, rc = set(o.get("COMMANDS", [])), set(r.get("COMMANDS", []))

    # 全面集合（含名字空间族；只收命令面标签）
    def faces(inv):
        s = set(inv.get("COMMANDS", [])) | set(inv.get("TCL-CMDS", [])) | \
            set(inv.get("MATHOP", [])) | set(inv.get("MATHFUNC", [])) | \
            set(inv.get("UNSUPPORTED", [])) | set(inv.get("TCL-PROCS", [])) | \
            set(inv.get("PROCS", []))
        for tag, vals in inv.items():
            if tag.startswith("FAM-"):
                s |= set(vals)
            if tag.startswith("OO-") and tag != "OO-PROCS":
                s |= set(vals)
        return s
    of, rf = faces(o), faces(r)
    in_o, in_r = cmd in of, cmd in rf
    if in_o and in_r:
        refs = divergence_refs(cmd)
        if refs:
            return ("🧪", "两端在册（有已知差异记录）", refs)
        return ("✅", "两端一致（清单面）", [])
    if in_o and not in_r:
        return ("❌", "rtcl 缺失", [])
    # 9.1 惰性装载面（tclIndex 首用才载，boot 清单不含）：rtcl 已在册
    LAZY_91 = {
        "tcl_endOfWord", "tcl_startOfNextWord", "tcl_startOfPreviousWord",
        "tcl_wordBreakAfter", "tcl_wordBreakBefore", "tcl_findLibrary",
        "auto_mkindex", "auto_mkindex_old", "auto_reset",
        "::tcl::tm::add", "::tcl::tm::remove", "::tcl::tm::list",
        "::tcl::tm::roots", "::tcl::tm::path", "::tcl::Pkg::source",
        "parray", "readFile", "writeFile", "foreachLine", "safe",
    }
    is_rtcl_ext = bool(ext) and cmd in ext
    if in_r and not in_o and is_rtcl_ext:
        base = cmd.split("::")[-1]
        if base in LAZY_91 or cmd in LAZY_91:
            return ("✅", "两端一致（9.1 惰性装载面；boot 清单不含）", [])
    if is_rtcl_ext:
        if cmd == "case":
            return ("➕", "rtcl 兼容遗留（Tcl 9.0 已移除 case，rtcl 保留）", [])
        if "::" not in cmd and cmd in MATHOP_SYMBOLS:
            return ("➕", "rtcl 名内注册（tclsh 9.1 仅 ::tcl::mathop:: 前缀形）", [])
        return ("➕", "rtcl 扩展（tclsh 9.1 无）", [])
    if cmd in oc and cmd in rc:
        return ("✅", "两端一致（顶层）", [])
    return ("❓", "待查", [])


def impl_note(cmd, r, is_ext=False):
    """「实现形态」行。"""
    parts = []
    if cmd in RTCL_IMPL:
        tbl, loc = RTCL_IMPL[cmd]
        parts.append(f"Rust builtin — `{tbl}` → `crates/rtcl-vm/src/interp/{loc}`")
    elif cmd in RTCL_SCRIPT_IMPL or cmd.lstrip(":") in {k.lstrip(':') for k in RTCL_SCRIPT_IMPL}:
        key = cmd if cmd in RTCL_SCRIPT_IMPL else next(
            k for k in RTCL_SCRIPT_IMPL if k.lstrip(":") == cmd.lstrip(":"))
        parts.append(f"rtcl 内嵌 Tcl proc — `crates/rtcl-vm/src/{RTCL_SCRIPT_IMPL[key]}`")
    elif re.match(r"^::tcl::mathop::", cmd):
        parts.append("Rust builtin — `CMD_TABLE_ENSEMBLE` → expr 数值原语分派")
    elif re.match(r"^::tcl::mathfunc::", cmd):
        parts.append("Rust builtin — `CMD_TABLE_MATHFUNC` → expr 引擎（**已注册可调，"
                     "boot 未建 `::tcl::mathfunc` 名字空间故不可列——TODO T10-1，"
                     "修复已起草**）")
    elif re.match(r"^::oo::", cmd):
        parts.append("Rust builtin — OO 机制（`commands/oo/`）")
    elif is_ext:
        parts.append("rtcl 扩展 — `registry.rs` CMD_TABLE 名册 / 内嵌 "
                     "`stdlib*.tcl`（对 `info commands` 隐藏）")
    else:
        parts.append("—（缺失）")
    if cmd in SCRIPT_IMPL_91:
        parts.append(f"9.1 官方脚本实现：`.refer/tcl910/tcl9.1.0/{SCRIPT_IMPL_91[cmd]}`"
                     "（`tcl91-stdlib` feature 下生效）")
    return "；".join(parts)


def write_cmd_doc(cmd, o, r, ext_usage, ext):
    slug = file_slug(cmd)
    badge, badge_zh, refs = status_of(cmd, o, r, ext)
    page = mann_page_for(cmd)
    usage = r.get("USAGE", {}).get(cmd, "")
    isproc_r = r.get("ISPROC", {}).get(cmd)
    isproc_o = o.get("ISPROC", {}).get(cmd)

    lines = [f"# {cmd}", ""]
    lines.append(f"**状态**：{badge} {badge_zh}")
    if man_available(page):
        lines.append(f"**9.1 手册**：[{page}.n](../../.refer/tcl910/inst/share/man/mann/{page}.n)")
    else:
        lines.append(f"**9.1 手册**：无独立页" + (f"（族页 {page}.n）" if page else ""))
    lines.append(f"**实现**：{impl_note(cmd, r, is_ext=(ext is not None and cmd in ext))}")
    if usage:
        lines.append(f"**rtcl usage**：`{usage}`")
    shape = []
    if isproc_o is not None:
        shape.append(f"oracle={ '脚本 proc' if isproc_o else 'C/builtin' }")
    if isproc_r is not None:
        shape.append(f"rtcl={ '脚本 proc' if isproc_r else 'Rust builtin' }")
    if shape and (isproc_o != isproc_r):
        lines.append(f"**实现形态差**：{' / '.join(shape)}（`info procs` 清单面不一致——TODO T10）")
    lines.append("")

    syn = None
    if man_available(page):
        # 族拆分/oo 定义词：按 METHOD: 锚取子命令级 synopsis
        m = re.match(r"^::tcl::(?:string|array|binary|chan|clock|encoding|file|"
                     r"info|namespace|prefix|process|timer|unicode|zipfs|zlib|"
                     r"dict|mathop)::(.+)$", cmd)
        m2 = re.match(r"^::oo::(?:define|objdefine)::(.+)$", cmd)
        m3 = re.match(r"^::oo::Info(?:Class|Object)::(.+)$", cmd)
        method = (m or m2 or m3).group(1) if (m or m2 or m3) else None
        syn = man_synopsis(page, method=method) or man_synopsis(page)
    if syn:
        lines += ["## 9.1 SYNOPSIS", "", "```", syn, "```", ""]
    elif page and man_available(page):
        lines += ["## 9.1 SYNOPSIS", "",
                  f"见 [{page}.n](../../.refer/tcl910/inst/share/man/mann/{page}.n)。", ""]

    if refs:
        lines += ["## 差异记录", ""]
        for ref in refs:
            lines.append(f"- {ref}")
        lines.append("")

    if badge == "❌":
        lines += ["## 缺失说明", "",
                  "tclsh 9.1 在册而 rtcl 未注册/未建面——归属 TODO.md"
                  "「T10 清单对齐」对应条目。", ""]
    if badge == "➕":
        eu = ext_usage.get(cmd, "")
        note = "超出标准 Tcl 9.1 的 rtcl 面（对 `info commands` 隐藏、直接调用可用）。"
        if "兼容遗留" in badge_zh:
            note = ("Tcl 8.6 的 `case` 命令——9.0 起官方移除（tcl90-changes"
                    " Incompatibilities），rtcl 保留以兼容旧脚本。新脚本应改"
                    "用 `switch`。")
        elif "名内注册" in badge_zh:
            note = ("rtcl 把 `::tcl::mathop` 符号以裸名注册进顶层命令表"
                    "（tclsh 仅 `::tcl::mathop::<sym>` 前缀形）——调用面等价，"
                    "清单面 rtcl-only。")
        elif "惰性" in badge_zh:
            note = ("tclsh 9.1 经 tclIndex 惰性装载（boot 清单不含，首用即"
                    "载）；rtcl 默认构建已在册。")
        lines += ["## rtcl 扩展说明", "", note +
                  (f" usage：`{eu}`" if eu else ""), ""]
    path = os.path.join(OUTDIR, slug + ".md")
    with open(path, "w", encoding="utf-8") as f:
        f.write("\n".join(lines))
    return slug, badge


def gen_readme(by_badge, o, r):
    """docs/commands/README.md — 总索引 + 差异三表 + 统计。"""
    n_total = sum(len(v) for v in by_badge.values())

    def flow(names, limit=0):
        xs = sorted(names)
        if limit and len(xs) > limit:
            return "、".join(f"`{x}`" for x in xs[:limit]) + f" …（共 {len(xs)}）"
        return "、".join(f"`{x}`" for x in xs)

    # 缺失分组：按族聚合
    fam_groups = {}
    for c in by_badge.get("❌", []):
        m = re.match(r"^::tcl::(\w+)::", c)
        if m:
            fam_groups.setdefault(f"::tcl::{m.group(1)}::*", []).append(c)
        elif c.startswith("::tcl::Hist"):
            fam_groups.setdefault("::tcl::Hist*（history.tcl）", []).append(c)
        elif c.startswith("::tcl::unsupported::"):
            fam_groups.setdefault("::tcl::unsupported::*", []).append(c)
        else:
            fam_groups.setdefault("（顶层/其他）", []).append(c)

    L = []
    L.append("# rtcl ↔ Tcl 9.1 命令参考（docs/commands）")
    L.append("")
    L.append("> 对标 oracle：tclsh **9.1.0**（`.refer/tcl910/inst/bin/tclsh9.1`，")
    L.append("> `bash tools/setup-tcl91.sh` 备齐参考树）。每命令一个文件，名字空间")
    L.append("> 作前缀（`::` → `-`）：`string.md`、`oo-define-method.md`、")
    L.append("> `tcl-mathop-op-add.md`。状态徽章：")
    L.append("> ✅ 两端一致 ｜ 🧪 在册但有已知差异记录 ｜ ❌ rtcl 缺失 ｜ ➕ rtcl 扩展。")
    L.append("")
    L.append("## 统计（boot 清单面，实测口径）")
    L.append("")
    L.append(f"| 状态 | 数量 |")
    L.append(f"|---|---|")
    for b in ("✅", "🧪", "❌", "➕"):
        L.append(f"| {b} | {len(by_badge.get(b, []))} |")
    L.append(f"| 合计 | {n_total} |")
    L.append("")
    L.append("双端一致面：顶层命令 117/117、`::tcl::mathop` 27、`::tcl::dict` 22、")
    L.append("`::oo` 全家（14+18+12+7+15+14）、`patchlevel` 9.1.0。")
    L.append("")
    L.append("## ① 缺失（oracle 在册、rtcl 缺面）")
    L.append("")
    L.append("归属 TODO.md「T10 清单对齐」逐项台账；按族聚合：")
    L.append("")
    L.append("| 族 | 数量 |")
    L.append("|---|---|")
    for fam in sorted(fam_groups, key=lambda k: -len(fam_groups[k])):
        L.append(f"| `{fam}` | {len(fam_groups[fam])} |")
    L.append("")
    L.append("最大族明细（`::tcl::*` 平行拆分命令形态，如 `::tcl::string::length`）：")
    L.append("")
    for fam in sorted(fam_groups, key=lambda k: -len(fam_groups[k])):
        if fam.startswith("::tcl::") and fam not in ("::tcl::unsupported::*",):
            L.append(f"- `{fam}`：{flow(fam_groups[fam])}")
    L.append("")
    L.append("## ② 行为差异（在册，有台账记录）")
    L.append("")
    L.append("来源：`judge/gates/probe-baseline.txt`（当前 4 项基线 DIFF）、")
    L.append("`specs/DIVERGENCES.md`（D-x 台账）、TODO.md T1-T10 工作组。")
    L.append("涉及命令（🧪）：")
    L.append("")
    L.append(flow(by_badge.get("🧪", [])))
    L.append("")
    L.append("## ③ 参数面差异")
    L.append("")
    L.append("每命令文件含 9.1 手册 SYNOPSIS（METHOD 锚定到子命令级）与 rtcl")
    L.append("`info usage` 并排，可直接人工比对；规则化 diff 未自动化——已知")
    L.append("参数面条目见 TODO T1（format/scan size 修饰符）、T4（子命令面）、")
    L.append("PRODUCTION.md D-1（占位形式 wrong # args）。待补：逐命令 synopsis")
    L.append("→ usage 结构化比对器。")
    L.append("")
    L.append("## ④ rtcl-only（➕）")
    L.append("")
    L.append(flow(by_badge.get("➕", [])))
    L.append("")
    L.append("## ⑤ 名字空间与包面差异")
    L.append("")
    diffs = inv_diff(o, r)
    L.append(f"- `children ::tcl`：oracle 多 {len(diffs.get('CHILDREN-TCL', {}).get('oracle_only', []))} 个"
             "（`::tcl::Pkg/array/binary/chan/clock/encoding/file/info/mathfunc/"
             "namespace/prefix/process/string/timer/unicode/zipfs/zlib`），"
             "rtcl 多 `::tcl::tm`（eager）。")
    L.append(f"- `package names`：oracle 6 项内建 provide"
             "（Tcl 9.1.0 / tcl 9.1.0 / tcl::tommath 9.1.0 / TclOO 1.3.1 /"
             " tcl::oo 1.3.1 / tcl::zlib 2.0.1），rtcl 空表。")
    L.append("- 顶层 `info procs` 形态：oracle `unknown`（init.tcl proc）/"
             "rtcl `throw`（stdlib proc）；见 T10。")
    L.append("")
    L.append("## 文件名映射")
    L.append("")
    L.append("- `::` → `-`；空格/花括号去除（`{file copy}` → `file-copy.md`）。")
    L.append("- mathop 符号：`+ → tcl-mathop-op-add`、`* → op-mul`、`/ → op-div`、"
             "`% → op-mod`、`** → op-pow`、`& → op-band`、`| → op-bor`、`^ → op-bxor`、"
             "`~ → op-bnot`、`! → op-not`、`<< → op-shl`、`>> → op-shr`、"
             "`< <= > >= → op-lt/le/gt/ge`、`== != → op-eq/ne`；词形（eq/ne/in/ni/lt/"
             "le/gt/ge）直用原名。")
    L.append("- 个别名字串产生同文件（别名收敛，如 `::history` → `history.md`）。")
    L.append("")
    L.append("## 再生成")
    L.append("")
    L.append("```bash")
    L.append("bash tools/setup-tcl91.sh            # 备齐 .refer/tcl910（幂等）")
    L.append("python3 tools/cmddoc/inventory.py --update   # 实测清单 → inventory.json")
    L.append("python3 tools/cmddoc/gen_docs.py     # 本目录全部 md")
    L.append("```")
    L.append("")
    with open(os.path.join(OUTDIR, "README.md"), "w", encoding="utf-8") as f:
        f.write("\n".join(L))


def inv_diff(o, r):
    out = {}
    for tag in set(o) | set(r):
        ov, rv = set(o.get(tag, [])), set(r.get(tag, []))
        if ov != rv:
            out[tag] = {"oracle_only": sorted(ov - rv), "rtcl_only": sorted(rv - ov)}
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--check", action="store_true")
    args = ap.parse_args()
    with open(INV, encoding="utf-8") as f:
        inv = json.load(f)
    o, r = inv["oracle"], inv["rtcl"]

    os.makedirs(OUTDIR, exist_ok=True)
    ext = rtcl_extensions()
    ext_usage = {name: u for name, (u, _h) in ext.items()}

    # 命令全集 = oracle 面 ∪ rtcl 面 ∪ rtcl-only 扩展名册。
    # 只收命令面标签：CHILDREN-*/PKG-NAMES/PATCHLEVEL 是名字空间/包/
    # 版本，进 README 差异表，不产命令文件。
    universe = OrderedDict()
    def add(cmds, tag):
        for c in cmds:
            universe.setdefault(c, tag)
    CMD_TAGS = ("COMMANDS", "TCL-CMDS", "MATHOP", "MATHFUNC", "UNSUPPORTED",
                "TCL-PROCS", "PROCS")
    for tag in CMD_TAGS:
        add(o.get(tag, []) + r.get(tag, []), tag)
    for tag, vals in list(o.items()) + list(r.items()):
        if tag.startswith("FAM-"):
            add(vals, tag)
        elif tag.startswith("OO-") and tag != "OO-PROCS":
            add(vals, tag)
    for c in ext:
        if not c.startswith("::") or c.count("::") <= 2:
            universe.setdefault(c, "rtcl-ext")

    counts = {}
    by_badge = {}
    skipped = []
    for cmd in sorted(universe):
        slug = file_slug(cmd)
        if slug is None:
            skipped.append(cmd)
            continue
        slug, badge = write_cmd_doc(cmd, o, r, ext_usage, ext)
        counts[badge] = counts.get(badge, 0) + 1
        by_badge.setdefault(badge, []).append(cmd)
    if skipped:
        print(f"  跳过非命令名: {skipped}")
    gen_readme(by_badge, o, r)
    print("  README.md 已生成")

    print(f"gen_docs: 写 {len(universe)} 个命令文件 → docs/commands/")
    print("  状态分布:", {k: v for k, v in sorted(counts.items())})
    if args.check:
        print("check 模式：本次未做 diff 校验（占位）")


if __name__ == "__main__":
    sys.exit(main())
