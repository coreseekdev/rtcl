# KNOWN-STUBS — 显式立案的桩面与已知分歧（ARCH-TODO E 节处理原则）

> ARCH-TODO §E 的处理原则：桩只许四种形态——实现 / 显式不支持 /
> feature 门控 / 立案为已知分歧（本清单）。本清单是「立案」形态的
> 账本：每条写明 oracle 行为、rtcl 行为、差异根因、解除条件。
> 机器核对：`judge/probes/` 里各矩阵探针钉住下列条目的 rtcl 侧行为；
> 本文件与探针同步更新。

| # | 面 | oracle | rtcl | 根因 / 解除条件 | 守卫探针 |
|---|---|---|---|---|---|
| K1 | `::tcl::unsupported::icu::converters` | 系统 ICU 转换器名册（本机 232 项，随 ICU 构建变） | 报 `not supported by rtcl: no system ICU bindings` | rtcl 无系统 ICU 绑定是事实；伪造名册 = 恒值桩（E2 裁定不许）。解除：宿主经 dynmod 注入真实 ICU 面 | [icu_load_matrix.tcl](../judge/probes/icu_load_matrix.tcl)（仅钉 arity 形） |
| K2 | `::tcl::unsupported::icu::aliases` | ICU 转换器别名表 | 同上显式不支持 | 同 K1 | 同上 |
| K3 | `icu::convertto/convertfrom` 编码名册 | ICU 转换器（`unicode` → `U_FILE_ACCESS_ERROR` 族） | 委托 `encoding convertto/from`（rtcl 编码名册，95 名） | 语义同位（编码转换），名册不同。解除：K1 | （无——名册差不可钉） |
| K4 | `icu::detect` 多字节探测 | `Shift_JIS` 等（按 ICU 探测器族） | 恒 `UTF-8` | rtcl 值域 = 合法 UTF-8（H2：无非法 UTF-8 字节串表示），域内陈述恒真非特判；oracle 的多字节判定无对位输入。解除：Value 层获得字节串表示（与 H2 testbytestring 同一项目） | icu_load_matrix.tcl |
| K5 | `clock configure -max-jdn` 上限强制 | scan/format 的 JDN 上限（ClockScanCommit） | 存取闭环，不参与扫描 | 深语义未移植（E3 范围 = 存取 + -validate 接入）。解除：扫描提交路径接 maxJDN | （无） |
| K6 | `clock configure -setup-tz` 归一化 | NormTimezoneObj 装载 tz 名册后回规范名 | 恒等返回所设值 | tz 名册装载面未移植。解除：ClockGetTZData 等价面 | clock_configure_matrix.tcl |
| K7 | `clock configure -clear` | 失效 tz/locale 缓存（ClockConfigureClear） | 无操作（查询期直查无可失效缓存） | rtcl 无缓存面。解除：如引入缓存 | 同上 |
| K8 | `clock configure -current-locale` 初始值 | 全环境 `en_us`（clock.tcl 初始化链） | 空（无初始化链） | 环境面：rtcl 的 clock.tcl 装载不带 mclocale 链。SET/GET 闭环已对齐。解除：clock.tcl 初始化链移植 | 同上（探针只在 SET 后钉） |
| K9 | `::tcl::clock::ConvertLocalToUTC` 的 `:localtime` | rowc==0 → mktime（ConvertLocalToUTCUsingC） | 空 TZData 表报 localseconds-not-found | bare 环境 TZData(:localtime) 缺席先报数组错误（两引擎同形）；在席空表的 mktime 路径未移植。解除：mktime 面 | clock_helper_matrix.tcl（钉缺席形） |
| K10 | `clock scan -format` 的 ambiguous year/ambiguous day | iso8601 年与 mmdd-vs-ddd 双路径对照（ClockValidDate） | 不校验 | 需 %G/%u ISO 周字段与双历法重算。解除：scan 解析器获得 ISO 周字段 | clock_scan_validate_matrix.tcl（钉已移植七形） |
| K11 | `clock scan -format` day-of-week 一致性 | `%a` 与日期不符 → invalid day of week | `%a` 解析即忽略（先于 E3 的既有形） | 同上解析器项。解除：同 K10 | （无） |
| K12 | `clock scan -format` 时区空洞 / maxJDN | `invalid time (does not exist in this time-zone)`、maxJDN 超限 | 不校验（stage-2） | 需本地↔UTC 双向转换对照。解除：tz 转换面收口 | （无） |
| K13 | `clock scan` 自由格式（无 -format）校验 | ClockFreeScan 路径同走 ClockValidDate | 不校验 | 自由格式解析器独立（scan_free）。解除：free 面接校验 | （无） |
| K14 | `namespace children ::tcl::unsupported` | `::tcl::unsupported::clock ::tcl::unsupported::grapheme`（clock/grapheme 为子命名空间） | 空（rtcl 二者为平注册命令名） | A1/A3 域（注册面 namespace 布局）。解除：§5 统一命令表 | （无） |
| K15 | `::tcl::unsupported::assemble` 完整指令面 | 全量汇编器：`bad instruction` must-be = 156 名全量候选清单（tclAssembly.c 名册，"or yield" 收尾）+ 全量执行语义（add/dup/jumpFalse 等均可执行） | 显式不支持面：小栈机 10 条指令（11 拼写 push/pop/swap/over/nop/invokeStk/jump/jump4/beginCatch/endCatch/label）；must-be 清单 = 诚实实现集（与 oracle 文案必然不同） | advertise 超出实现 = 恒值桩（E4 裁定不许；2026-12-06 诚实化）。完整汇编器（tclAssembly.c 移植）= 独立项目。解除：汇编器移植时清单并入实现面 | [assemble_honest_matrix.tcl](../judge/probes/assemble_honest_matrix.tcl)（段 A 共同面字节一致 + 段 B 引擎自钉清单） |

## 判例（已核实的非桩面，勿再追）

- `chan isbinary`：已按 tclIO.c:7593 判据实现（E6，2026-12-05）——
  encoding binary && 无输入 EOF 字符 &&（不可读‖输入翻译 LF）&&
  （不可写‖输出翻译 LF）；`-encoding binary` 在 9.1 已除名（oracle 与
  rtcl 同报 unknown encoding 错，非桩）。
- `::tcl::clock::ConvertLocalToUTC` 成功形/DST 收敛/七种失败形：已按
  tclClock.c:1401/1859/2007 移植（E1，2026-12-05）——TZData 缺失错误
  透传 get_var 原生形状（数组在席 = no such element in array）。
- `clock configure` 全 11 选项：存取闭环 + SET 形结果语义 + badOption
  ", or " 列举形（E3，2026-12-05）；-validate 接 `clock scan -format`
  七形校验（oracle 初始 = 开）。
- `::tcl::unsupported::assemble` must-be 清单（K15，E4，2026-12-06）：
  诚实化前 rtcl 逐字抄 oracle 156 名候选（`790a1c88`），实现只认 11
  拼写——advertise 与实现背离。实测分歧实例 `assemble {push 1; push 2;
  add; done}`：
  ```
  oracle: bad instruction "done": must be push, add, append, ...（add 被接受，报后面的 done）
  rtcl:   bad instruction "add": must be push, pop, swap, over, nop, invokeStk, jump, jump4, beginCatch, endCatch, or label
  ```
  诚实化后 rtcl 只 advertise 实现集；oracle 侧 `push 1; push 2; add`
  → 3、`push x; dup` → unbalanced depth=2，rtcl 均诚实拒绝（
  assemble_honest_matrix.tcl b3/b4）。errorCode `TCL LOOKUP INDEX
  instruction <名>` 两侧同形（段 a_bad_shape 钉）。getbytecode 字节
  模型面（cmp_assemble a_getbc）不受本条管辖——那是另一回事面。
