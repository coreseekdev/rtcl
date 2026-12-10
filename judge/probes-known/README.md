# known-divergent probes — 归档定调清单

这个目录的探针**刻意**钉住与 tclsh 8.6.17 的已知分歧（设计差异 /
无有效 oracle / 理论边界），逐项在 specs/DIVERGENCES.md 的
2026-11-22 / 2026-11-22b 节有定调条目（日期 + 根因 + 处置理由）。它们**不是**
回归目标，也不是"洗白的真分歧"——每一项都标注了重新开放的
条件（依赖哪一面基建落地）。

`judge/probes.sh` 的口径：
- `judge/probes/*.tcl`（active 集）必须**全绿**，任何 DIFF 都是回归；
- 本目录的探针单独展示（KNOWN 段），不计入 fail 口径。

| 探针 | 族 | 定调一句话 |
| --- | --- | --- |
| c5_dis / cmp_unsupported / cmp_unsupported2 | disassemble | 成功 case 的 ByteCode dump = rtcl 自有指令集格式，与 tclsh 内部指令文本逐字节不兼容（错误面已全对齐） |
| oo1 / oo4 / trv_p10 | ns order | 唯一差异 = `namespace children ::` 含 rtcl 扩展命名空间 `::rtcl`（oo1 `a4`、oo4 `x1`、trv_p10 两行）；其余逐字节同 |
| oo2 | var/trace | r4 行 var 物化序（tcl_order **投入产出比**边界——技术上可修、成本否决）——auto_index 首建已修（2026-11-22b 2912c81，桶位一致）；残差仅 e/errorCode ghost-insert 序一行 |
| probe7 | unicode | D-27【策略级】码元 vs 码点（len/index 对 astral 字符）+ `string byterange` 为 rtcl 有意扩展（STRING_EXTRA_SUBCMDS，8.6 无此子命令） |
| utf_U_parsehex | unicode | D-27【策略级】：surrogate U+D842 在 tclsh 8.6 可存为单码元，rtcl（Rust char）替换为 U+FFFD |

已修复移出（2026-11-22b，探针移回 judge/probes/）：trv_d13/trv_p10
（9ef6f88 ns delete 两阶段拆除）、pidx（9d9e971 词首引号纪律）、
we5（378d980 err_pending_top 单元相对行）。

已修复移出（2026-11-22c，探针移回 judge/probes/）：globprobe
（引文终点 = EOF 时最深未闭合 `[` 的 opener——parse_cmd_sub 开
opener 栈钉定，白盒对照 tclParse.c ParseTokens bracket 分支逐命令
循环 + term 上浮语义；known 12→11）。

已同形移出（2026-12-10，逐文件 oracle 双跑 SAME）：cases / cases2 /
probe_round3 / smallface_p24_open / trv_p11 / dbg_basic——进入 active
集成为回归门；known 15→9。9 名 DIFF 已逐一裁定（上表 + 既有条目）。
