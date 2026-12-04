# rtcl ↔ Tcl 9.1 命令参考（docs/commands）

> 对标 oracle：tclsh **9.1.0**（`.refer/tcl910/inst/bin/tclsh9.1`，
> `bash tools/setup-tcl91.sh` 备齐参考树）。每命令一个文件，名字空间
> 作前缀（`::` → `-`）：`string.md`、`oo-define-method.md`、
> `tcl-mathop-op-add.md`。状态徽章：
> ✅ 两端一致 ｜ 🧪 在册但有已知差异记录 ｜ ❌ rtcl 缺失 ｜ ➕ rtcl 扩展。

## 统计（boot 清单面，实测口径）

| 状态 | 数量 |
|---|---|
| ✅ | 526 |
| 🧪 | 5 |
| ❌ | 4 |
| ➕ | 44 |
| 合计 | 579 |

双端一致面：顶层命令 117/117、`::tcl::mathop` 27、`::tcl::dict` 22、
`::oo` 全家（14+18+12+7+15+14）、`patchlevel` 9.1.0。

## ① 缺失（oracle 在册、rtcl 缺面）

归属 TODO.md「T10 清单对齐」逐项台账；按族聚合：

| 族 | 数量 |
|---|---|
| `::tcl::unsupported::*` | 4 |

最大族明细（`::tcl::*` 平行拆分命令形态，如 `::tcl::string::length`）：


## ② 行为差异（在册，有台账记录）

来源：`judge/gates/probe-baseline.txt`（当前 4 项基线 DIFF）、
`specs/DIVERGENCES.md`（D-x 台账）、TODO.md T1-T10 工作组。
涉及命令（🧪）：

`regsub`、`return`、`string`、`try`、`unknown`

## ③ 参数面差异

每命令文件含 9.1 手册 SYNOPSIS（METHOD 锚定到子命令级）与 rtcl
`info usage` 并排，可直接人工比对；规则化 diff 未自动化——已知
参数面条目见 TODO T1（format/scan size 修饰符）、T4（子命令面）、
PRODUCTION.md D-1（占位形式 wrong # args）。待补：逐命令 synopsis
→ usage 结构化比对器。

## ④ rtcl-only（➕）

`*`、`+`、`-`、`/`、`alias`、`case`、`collect`、`debug`、`defer`、`disassemble`、`env`、`exists`、`finalize`、`getref`、`job`、`json`、`json::decode`、`json::encode`、`kill`、`local`、`loop`、`lsubst`、`pack`、`rand`、`range`、`readdir`、`ref`、`setref`、`sleep`、`stacktrace`、`taint`、`tcl::process`、`tcl_endOfWord`、`tcl_startOfNextWord`、`tcl_startOfPreviousWord`、`tcl_wordBreakAfter`、`tcl_wordBreakBefore`、`unpack`、`untaint`、`upcall`、`wait`、`xtrace`、`{file copy}`、`{file delete force}`

## ⑤ 名字空间与包面差异

- `children ::tcl`：oracle 多 0 个（`::tcl::Pkg/array/binary/chan/clock/encoding/file/info/mathfunc/namespace/prefix/process/string/timer/unicode/zipfs/zlib`），rtcl 多 `::tcl::tm`（eager）。
- `package names`：oracle 6 项内建 provide（Tcl 9.1.0 / tcl 9.1.0 / tcl::tommath 9.1.0 / TclOO 1.3.1 / tcl::oo 1.3.1 / tcl::zlib 2.0.1），rtcl 空表。
- 顶层 `info procs` 形态：oracle `unknown`（init.tcl proc）/rtcl `throw`（stdlib proc）；见 T10。

## 文件名映射

- `::` → `-`；空格/花括号去除（`{file copy}` → `file-copy.md`）。
- mathop 符号：`+ → tcl-mathop-op-add`、`* → op-mul`、`/ → op-div`、`% → op-mod`、`** → op-pow`、`& → op-band`、`| → op-bor`、`^ → op-bxor`、`~ → op-bnot`、`! → op-not`、`<< → op-shl`、`>> → op-shr`、`< <= > >= → op-lt/le/gt/ge`、`== != → op-eq/ne`；词形（eq/ne/in/ni/lt/le/gt/ge）直用原名。
- 个别名字串产生同文件（别名收敛，如 `::history` → `history.md`）。

## 再生成

```bash
bash tools/setup-tcl91.sh            # 备齐 .refer/tcl910（幂等）
python3 tools/cmddoc/inventory.py --update   # 实测清单 → inventory.json
python3 tools/cmddoc/gen_docs.py     # 本目录全部 md
```
