# rtcl HANDOFF（2026-12-19）

> 交给下一个 Agent 的交接。本文自包含；先读本文件 + 文末索引，即可接手，无需会话历史。
> 仓库：`/home/nzinfo/src.note/rtcl`，当前分支 `feat/wasm-world`（HEAD `c262b588`），**工作树有未提交改动**（见 §2）。
> 项目一句话：Rust 实现的 Tcl 解释器，主目标 wasm32-unknown-unknown VM，语义对标 Tcl 9.1.0（oracle `.refer/tcl910/inst/bin/tclsh9.1`）。

## 1. 长期约束与已定裁决（必须先读）

- **不追求完整兼容 Tcl 9.1**：C API 以扩展实际所需的核心子集 + ABI 布局对齐为目标；仅为兼容存在的旧包装/专用 API 可删除或不支持，**不伪造实现**（未实现的 stub 槽位保持 null）。
- 修正禁止 ADHOC：修复落在统一机制/咽喉，不按测试名或命令名特判。
- 单一字节码 VM：所有执行走 `Tcl → ByteCode → vm_exec.rs`；双引擎 sweep 必须 0 分歧。
- 文档分工：`ARCH-TODO.md` 架构账 / `TODO.md` 可执行任务 / `specs/DIVERGENCES.md` 语义分歧 / `specs/BYTECODE-SPEC-2026-12.md` / `Agent.md` 操作规程。
- 内存纪律：构建/测试加内存限制（`systemd-run --user --scope -q -p MemoryMax=8G` 或 `ulimit -v`），`CARGO_BUILD_JOBS=4` / `-j 2`；不修改 `.refer/`、vendored stdlib、Tcl 9.1 测试。
- 主检出是多代理共享工作树：绿色里程碑立即 commit；不要动/回滚别人的改动。

## 2. 刚完成的工作（未提交，待提交）

**C API 语义对齐批次（P1/P2 修复）**，改动文件：
- `crates/rtcl-capi/src/lib.rs`（`TclObjBox` 缓存、`TclInterp.var_objs`、`bytes_to_value_string/value_string_to_bytes` 字节安全编解码等）
- `crates/rtcl-capi/src/commands.rs`（新）：唯一命令 token、`Tcl_CmdInfo`、Find/Get/Set/Delete/FullName
- `crates/rtcl-capi/src/dict.rs`（新）：dict 迭代/嵌套键路径/shared 保护/epoch 检测
- `crates/rtcl-capi/src/errors.rs`（新）：errorCode/errorInfo/errorLine/return options/eval 返回码映射
- `crates/rtcl-capi/src/hash.rs`：4 倍扩容/重哈希、完整 `Tcl_HashStats`
- `crates/rtcl-capi/src/extras.rs`、`int_plat.rs`、`substubs.rs`：字节安全与平台 API
- `crates/rtcl-capi/include/tcl.h`、`tclStubs.h`：`Tcl_CmdInfo`/`Tcl_DictSearch` 等声明
- `crates/rtcl-capi/tests/capi_e2e.rs`、`c_host.c`、`c_sample_ext.c`：语义/ABI 覆盖
- `specs/TCL-CAPI-PROTOTYPE-2026-12.md`：已完成批次与残余架构项（§「尚未覆盖」）

**验证结果（2026-12-19 实跑）**：
- `cargo test -p rtcl-capi -j 2`：27 单元 + 6 集成全部通过；C smoke `c_abi_smoke` 输出 `C ABI smoke: all passed (Tcl_Obj=48, Tcl_ObjType=112)`。
- `cargo test --workspace --no-fail-fast`：其余 76 个测试目标通过，**仅 `rtcl-jit` 5 个既有失败**（与本批 C API 改动无关，见 §3）。

**已完成语义点摘要**：对象身份/internalRep 缓存、list/dict 元素与变量绑定原指针、DuplicateObj 共享元素、命令 token/删除回调/自省、变量 flags（APPEND/LIST/LEAVE_ERR_MSG）、EvalEx 返回码与错误选项、任意字节无损边界、dict shared（返回 TCL_ERROR，不 panic）/epoch 安全中止、哈希扩容统计、内置 ObjType、scratch 生命周期清理。

**动作**：已提交 `1ec266c0`（C API 批次，已 push）。

## 3. rtcl-jit 既有失败：已修复（`c0fd6259`，未 push）

5 个失败已全部转绿，全 workspace `cargo test --no-fail-fast` EXIT=0。
根因与修法：`CanonExpr(158)` 不在 `classify` 白名单，且 `alloc_locals`
缺少通用 1→1 读写映射（`CanonExpr` 的 `writes` 为 None）。修复为
`BinOp::Canon = 24` + `ops_shared` 分派 `canonicalize_result`，归一化
到 `binary_op` 宿主路径；`alloc_locals` 补 1→1 通用臂并登记失败点。
原复现命令保留如下（现应全绿）。

## §3.1（原节，保留供回溯）

### 复现

```bash
cd /home/nzinfo/src.note/rtcl
cargo test -p rtcl-jit --lib -j 2
cargo test -p rtcl-jit --test golden -j 2   # assemble_section_layout
```

### 失败清单（5 个）

| 测试 | 报错 |
|---|---|
| `bundle::tests::compile_fn_produces_valid_wasm_with_manifest` | `Unsupported("CANON_EXPR")` |
| `bundle::tests::debug_variant_emits_name_and_source_map_sections` | `Unsupported("CANON_EXPR")` |
| `bundle::tests::compile_module_packs_multiple_procs_with_dispatch` | `Unsupported("module '::math' has no compilable units")`（成员均因 CANON_EXPR 被拒） |
| `bundle::tests::compile_app_packs_top_level_and_procs_into_one_wasm` | 日志 `[gate] reject: params_aligned=None`，最终 `entries.len()==0 != 1` |
| `golden::assemble_section_layout` | `Unsupported("CANON_EXPR")` |

### 已定位线索

- **CanonExpr**：`crates/rtcl-ir/src/opspec.rs:430` 定义 `CANON_EXPR = 158`，`OpClass::Pure`，栈效应 1→1。
  - 生成点：`crates/rtcl-parser/src/compiler.rs:3825`：非条件 expr 编译成功后发射 `OpCode::CanonExpr`（`cond == false` 时）；编译器 expr 路径产出该指令。
  - VM 语义：`crates/rtcl-vm/data/op_hot_lane.inc:94`：弹出栈顶值，`crate::types::expr::canonicalize_result(v)` 后压回。
  - JIT 缺口：`crates/rtcl-jit/src/pass/mod.rs:71` `classify()` 的接受白名单为 `0..=11 | 17 | 31..=36 | 42..=43 | 45 | 48 | 65..=87 | 96 | 98 | 102..=103 | 106..=107 | 135..=141 | 145..=146`，**不包含 158（CanonExpr）**；`crates/rtcl-jit/src` 全文无 CanonExpr 处理。需补分类 + L1/L2/L3 降低/发射（或经宿主 call 实现 canonicalize 语义），并同步 check/golden 期望。
  - 注意：`compile_module` 的 "no compilable units" 是成员 lowering 被 CanonExpr 拒绝后的聚合报错，修掉 CanonExpr 后应一并消失。
- **params_aligned=None**：`crates/rtcl-parser/src/compiler.rs:1468` 仅在 `locals_mode` 且所有参数按序通过 `slot_candidate` 时设置 `params_aligned=Some(len)`；`crates/rtcl-jit/src/pass/assemble.rs:1137` 的 fast 闸（`fast_gate_inner`）遇到 None 直接拒绝并打 `[gate] reject: params_aligned=None`。
  - bundle 测试实际使用的是 `Compiler::compile_unit_locals`（`bundle.rs:1054` 辅助 `proc_bc`），需查为何顶层/成员单元的 `params_aligned` 为 None（编译路径/参数名/调用 `compile_unit` 与 `compile_unit_locals` 的差异），确认是编译器应设置还是测试/闸口语义已变。
- **架构要求（用户指示，已实施 B1–B3；P4 延后）**：计划见
  `specs/JIT-SINGLE-PATH-WASM-ONLY-2026-12.md`，落地 commit
  `8a844b26`。
  1. **单一构造路径**：`Module` 只在 `pass/assemble.rs` (`assemble::run`)
     与 `bundle.rs` (`finish_module`) 构造，二者共用
     `emit_unit_bodies`/`build_types`/`build_imports`/`finish_module`；
     `rtcl-compiler-module` 经 `aot`→`bundle`/`emit` 复用同一管线。
     回归证明 = `bundle::tests::single_unit_and_bundle_share_function_bodies`
     （比较两条路径的 code 段函数体字节）。
  2. **wasm-only 运行时**：`rtcl-jit`/`rtcl-wasm` 在 native 目标误开
     `wasm-host`/`jit-wasm` 直接 `compile_error!`。生产运行时只在 wasm；
     `jit-exec`/`jit-native` 保留为 dev/oracle（jitsh/judge/bench）。
     **P4（物理移除 native 运行时引擎）按用户指示留待专门分支**，需先
     定义 judge/bench 的替代差分执行体。

## 4. 相关文档索引

| 主题 | 读 |
|---|---|
| C API 完成账与残余项 | `specs/TCL-CAPI-PROTOTYPE-2026-12.md`（尤其末尾「尚未覆盖」） |
| wasm 编译器模块 / 单一路径 | `specs/WASM-COMPILER-MODULE-2026-12.md`、`specs/WASM-ABI-FRAMES-2026-12.md`、`specs/JIT-SINGLE-PATH-WASM-ONLY-2026-12.md` |
| JIT 设计与里程碑 | `docs/JIT-WASM-GC.md`、`TASK-JIT-WASM.md` |
| 架构账/任务 | `ARCH-TODO.md`、`TODO.md` |
| 操作纪律/门禁 | `Agent.md`、`judge/gates/quick-gates.sh` |
| 模块化/动态加载 | `specs/RUNTIME-MODULE-ARCH-2026-12.md`、`specs/OO-BYTECODE-PEEL-2026-12.md` |

## 5. 后继架构项（2026-12-20 已补 / 仍余）

**已补（见 `specs/TCL-CAPI-PROTOTYPE-2026-12.md` 续8）**：
- 预编译扩展 `Interp->stubTable` 布局：`TclInterp` 前 32 字节对齐
  Tcl 9.1 前缀，stubTable@24；C smoke 直接读 offset 24 断言。
- native `.so` 真实 loader：rtcl-vm `ExtensionLoader/Unloader` 接缝 +
  `rtcl-capi::loader` dlopen 实现；`load`/`unload`/reload 由 C smoke
  覆盖，句柄按解释器记账、DeleteInterp 统一 dlclose。
- `Tcl_Namespace` 核心子集（Create/Delete/Current/Global/Find +
  Export/Import/ForgetImport/AppendExportList，槽 506..514）。
- `Tcl_Channel` 核心子集（Open/GetChannel/GetStd/Name/Mode/CloseEx/
  Read/Write/Flush/Eof/Gets/Seek/Tell/Get|SetChannelOption + pending/
  blocked/buffersize/Register/Unregister）。
- `Tcl_DoOneEvent`（单步事件泵，`after 0` 验证）。
- 自定义通道后端：`Tcl_ChannelType` 驱动桥（CreateChannel/GetType/
  InstanceData/Handle/ChannelName + Create/DeleteCloseHandler），
  内存驱动已测。

**仍余**：
- 跨引擎脚本保持 `Tcl_Obj` 身份/自定义 internalRep（需 Value 层原生
  对象引用；C API 调用链内已保持，不在 C API 层伪造）。
- `Tcl_StackChannel` / reflected 通道（槽 null）。
- `Tcl_CreateEventSource`/`Tcl_QueueEvent`/`SetMaxBlockTime`（rtcl 泵为
  内建单步实现，无可插拔 source/queue；槽保持 null）。
- Windows：**check 级端口已通**（`cargo check --workspace --target
  x86_64-pc-windows-gnu` EXIT=0）；loader 已有 LoadLibrary 后端。exec/
  子进程命令族在 Windows 不编译（待进程模型与测试），非静默降级。

## 6. 敏感点/陷阱

- `.gitignore` 忽略 `*.md`，但 `HANDOFF.md` 有白名单；`specs/*.md` 已被追踪。
- 修改 C API include 后需同步 C smoke 的布局断言（`Tcl_Obj=48`、`Tcl_ObjType=112`、`Tcl_CmdInfo=80`、`Tcl_DictSearch=24`、stub 槽位非空）。
- `rtcl-jit` 的 `bundle.rs` 测试用 `ScriptUnit::parse` + `compile_unit_locals`，与生产编译入口可能不同；修 `params_aligned` 时先比对 `compile_unit_locals` 与 `compile_unit` / `compile_proc` 的参数处理。
- 全量测试前用 `-j 2`/内存限制；不要同时跑 judge 与构建。
