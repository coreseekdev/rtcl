# OO 可剥离架构：Bytecode Emitter 路线（2026-12-18）

> 状态：S0–S4 已实施（2026-12-19 收口：ExtensionHooks 删除、方法与 next ProcBody 单元、OO 模块字节码单元装载 + AOT oo.bootstrap、释放/卸载可逆）。
> 关联：`specs/RUNTIME-MODULE-ARCH-2026-12.md`（模块装载/服务 ABI）、
> `specs/BYTECODE-SPEC-2026-12.md`（统一执行链）、`specs/oo.allium`（行为）。

## 0. 2026-12-22 方向修正：寄存器/控制寄存器 → ByteCode 边界

> 本节覆盖下文 S1–S4 中仍保留的 `ExtCall(Service)` / `module_state` /
> `RefCell<OoState>` 过渡形态；它们是当前实现的遗留，不是目标架构。

- **解释器边界**：模块与解释器只通过 VM 的**寄存器 / 控制寄存器**交互：
  - 输入寄存器：命令词、命名空间/帧/行上下文（只读视图）；
  - 控制寄存器：模块写入 `EmitByteCode(Rc<ByteCode>)` / `InvokeUnit` /
    `Return(Value)` / `Error(Error)` / 控制流结果，VM 在当前调用帧执行。
- **OO 职责**：`rtcl-oo` 只负责把收到的 cmd 转为 ByteCode（或登记
  emitter/ByteCodeUnit 表项），由同一 VM 执行；不得通过 `&mut Interp`
  回调递归 `eval`/`dispatch_values`/`call_proc`，不得以
  `module_state("oo")` + `RefCell<OoState>` 共享可变状态。
- **删除目标**：`oo_object_ext_dispatch`（`ExtRegistryEntry::Service`）、
  OO 的 31 个 `register_dynamic_service` / 4 个
  `register_dynamic_query_service` 调用、`oo.my`/`oo.myclass` 虚拟命令
  回调、`RuntimeModuleDef` native install/uninstall、`borrow_state*` /
  `oo!` / `oo_mut!`。OO 卸载 = 撤销模块 ByteCodeUnit/emitter/命令表 +
  epoch bump。
- **迁移顺序**：先定义契约与映射表 → 纯查询/define-word 垂直切片 →
  对象命令 emitter → 状态迁出 `OoState` → 删除动态服务与 native 模块路径。
  行为以现有 `rtcl-oo` 23/0、VM 970/0、OO 探针与 oracle 为回归门。
- **no-panic 约束**：模块边界不得引入新的 `RefCell::borrow()` /
  `borrow_mut()` 运行时 panic；JIT/wasm 宿主状态使用 `try_borrow*` +
  显式 fallback 或三段式 detached 调用（见 `tools/panic-surface-audit.sh`）。

### 0.1 寄存器文件（x64 / RISC-V / Wasm 类比）

模块调用不是 Tcl 全局变量裸奔，而是一次带寄存器窗口的 VM 调用：

| 类别 | 寄存器 | 含义 |
|---|---|---|
| 输入 | `::rtcl_module_args` | 命令词/实参列表（RISC-V `a0..` / x64 `RDI,RSI` 的角色） |
| 输入 | `::rtcl_module_command` | 当前命令词（首词） |
| 输入 | `::rtcl_module_ns` | 当前命名空间 |
| 输入 | `::rtcl_module_frame_depth` | 当前 VM frame 深度（frame push/pop 后的栈指针） |
| 控制 | `Return(Value)` / `Error(Error)` | 命令终止（对应 `ret` / trap） |
| 控制 | `EmitByteCode(Rc<ByteCode>)` / `InvokeUnit` | 把后续执行交回同一 VM（类似 `call`/间接跳转） |

调用边界保存并恢复整个寄存器窗口（成功/错误都恢复），模块不能看到宿主
的旧寄存器；这也让嵌套/重入调用不会串寄存器。frame push/pop 的深度变化
通过 `frame_depth` 暴露，后续 frame tick/active-method 查询以它和模块自己的
数据表为准，而不是读取核心内部栈。

### 0.2 2026-12-25 实施状态（`refactor/delete-oo-state`）

已完成（均在 `b0fb76b6`–`5b1454fe` 一带提交并由测试覆盖）：

- `OoState` 类型、`oo!` / `oo_mut!` / `borrow_state*`、`RefCell<OoState>` 模块
  状态全部删除；`rg` 不再命中 `OoState`（注释除外）。
- OO 数据全部进入统一 `Interp.pages: PageTable` typed 页，并由 `OoPages`
  模块根页持有句柄：`interner_page`（String 页内嵌 `StringPages`）、
  `objects_page`（Object 页）、`active_page`（Data 页 `Vec<ActiveMethod>`）、
  `proc_memo_page`（Data 页 `MethodCacheData { memos, heads }`）、
  `caches_page`（Data 页 `OoCaches`）、`method_ids_page`（`Cell<u64>` 序列）。
- `RuntimeModuleState.module_root_pages` 保存模块根页；install 分配根页、
  unload 清空/retire 数据页并移除根页；`MethodDefId` 由进程 AtomicU64
  改为模块页内序列，卸载重置。
- OO 侧符号查找统一经 `Interp::{sym_lookup,sym_eq,sym_str,sym_intern,
  sym_intern_shared}`，`rtcl-vm`/`rtcl-oo` 模块内裸 `.syms.borrow()` 基本收敛。
- `frame_stack.rs` 提供 `FrameDesc`/`FrameHeader`/`FrameStack` 原型与
  push/pop/tailcall/unwind/snapshot 单测；`PageTable` 增 `PageData::Released`
  与 `release_retired`/`reclaim_retired`，retired payload 可显式释放。

仍待完成（不掩盖的剩余耦合）：

- `oo.internal` 的 info/namespace/coro/bytecode/rename 分支
  仍经 `&mut Interp` 回调，需改造成模块 ByteCode 单元/emitter 数据表。
- **已收口（2026-12-26）**：`my`/`myclass` 由 `oo.my`/`oo.myclass` 虚拟命令
  改为对象命名空间内实体 builtin 命令（`materialize_my_commands` 维护
  对象命名空间表项、`TBL_MY_COMMANDS`/`TBL_MYCLASS_COMMANDS`、类型回退与重命名/删除）。
- **已收口（2026-12-26）**：`ext.ensemble.target_override`/`ext.info.subcommands`
  改为只读模块数据表（不再执行 Tcl 查询单元）；内部虚拟桥接命令
  `::oo::internal` 对执行 trace（enter/leave/enterstep/leavestep 与
  ensemble 改写步事件）透明。
- **已收口（2026-12-25）**：对象命令分派不再经 `oo.internal object_dispatch`
  Rust 回调；`ExtRegistryEntry::TransparentBytecode` 以无 `BeginCmd` 的
  `{*}$::rtcl_module_args` 单元直接在 VM 中重分派原命令（错误归因外层
  命令、无 trampoline errorInfo 帧、无 `dispatch_values` 递归）；
  `oo.internal` 内部虚拟命令错误归因透明化。
- 对象命名空间默认 `namespace path`：实例/普通对象为 `::oo::Helpers`，
  类对象为 `::oo::Helpers ::oo`（仅首次种子，用户设置优先）；`self`/
  `next`/`nextto`/`classvariable` 经普通命名空间路径解析，删除虚拟表
  与 `ext.virtual.fallback`/`ext.namespace.helper_command_name` 兜底。
- `rtcl-oo` 仍以 `RuntimeModuleDef` native install/uninstall 注册模块
  （含 `register_module_bytecode_service("oo.info")`、服务单元表）；后续
  迁到 `RuntimeModuleBytecode` 或等价数据表装载路径。
- **已收口（2026-12-26）**：OO `run_define_script` 的命名空间求值作用域走核心统一 Stack 页帧栈（`Interp::ns_push_frame`/`ns_pop_frame`，页载荷 `Vec<NsEvalFrame>` 统一 ns 名/frame id/level0/call_text）。
- `OoPages.active_page` 已改统一页表 `PageKind::Stack` typed 页，载荷
  `ActiveMethodStack`（Deref 到 `Vec<ActiveMethod>`，测试断言 Stack 页存在），
  尚未并入 `FrameStack` 帧扩展区；`CallFrame.frames`/`VmState`/协程
  floor/chain 尚未切到统一帧页模型；`FrameStack` 已增按需增长操作数帧
  （`FrameDesc::growable`）及 19 个单测，为无静态 `max_stack` 的
  ByteCode 帧接入准备。
- `channel`/`zipfs`/`host_string` 测试等仍有收口后的少量 RefCell 站点；
  `RuntimeShared.syms` 仍经共享 `Rc<RefCell<StringPages>>`。

## 1. 问题：为什么现在还不能在字节码层剥掉 OO

TclOO 已经作为独立 crate（`crates/rtcl-oo`）和运行时模块存在，但核心仍被
两类耦合拖住：

1. **命令面耦合（回调扇出）**：`rtcl-vm/src/interp/extensions.rs` 的
   `ExtensionHooks` 为 OO 预留了 40+ 个具名函数指针槽（namespace 虚拟化、
   命令解析/类型/usage/hidden、rename 生命周期、frame/error 标签、info/
   namespace 入口、协程上下文、bytecode 查询）。核心每个调用点都要判空并
   理解这些扩展语义；OO 卸载后核心仍携带这些类型与分支，且任何新模块都
   被迫适配同一张具名表。
2. **执行面耦合（方法/对象命令是 Rust 回调）**：`rtcl-oo` 的方法体虽经
   `compile_proc_body_cl` 编成 `ProcBody` 单元，但方法查找/对象命令分派/
   `oo::define` 解释器仍是 `CommandFunc` 回调（`rtcl-oo/src/oo/dispatch.rs`），
   对象命令注册为函数指针表条目；每个 OO 交互都从字节码 `CALL` 落回
   Rust 解释器再重新 `eval/exec`。这不是“command == bc emitter”，而是
   “command == Rust callback + 内部再编译”。

目标：**OO 模块只在装载时向数据表登记字节码产物/少量通用服务；卸载 = 撤销
表项 + epoch 失效；核心不认识 OO 名字、不持有 OO 专用类型/分支。** 执行
仍严格是 `source → ByteCodeUnit → VM`。

## 2. 核心机制：Command Emitter 表 + 通用 ExtCall

### 2.1 `CommandEmitter` 数据契约（核心侧，零 OO 知识）

编译器（`rtcl-parser`）对首词为字面量命令的编译分派保持现有 Tier-1
折叠表；在此之后、通用 `CALL` 之前增加一次**数据表查询**：

```text
CompileContext.emitters: &EmitterTable   // name -> EmitterId
EmitterTable:
  entry { name: InternedName, emitter_id: u16, kind: Op | ExtCall, payload_ref: u32? }
```

- 表是编译期只读映射，由 `Interp` 的运行时模块注册表在装载/卸载时维护；
  未装载模块时表为空。
- `EmitterId` 的发射实现只有两类：
  1. `Op(OpCode...)`：核心内建 emitter（Tier-1 命令，现有硬编码 match 的
     等价数据化形态，可逐步迁移）；
  2. `ExtCall { ext_id }`：**唯一**的模块扩展发射形，产出
     `OpCode::ExtCall { ext_id, argc }`（新 opcode；或复用 DynCall 的扩展
     子空间，推荐新 opcode 以便 census/opspec 单一表生成）。
- `ExtCall` 的执行语义：从操作数栈取 `argc` 个值组成调用帧，查
  `Interp.ext_registry[ext_id]`；表项只有两种形式：
  - `Bytecode(Rc<ByteCode>)`：把该单元作为普通 ByteCodeUnit 在同一 VM
    上执行（参数压栈/槽绑定与 proc 体同源），**无 Rust 回调**；
  - `Service(ServiceHandler)`：仅状态机必须由模块 Rust 状态承载时的单一
    通用入口（通过既有 `runtime_modules::ServiceHandler` 动态服务）。
- 表项不存在（模块卸载）→ `ExtCall` 在装载/执行前由 epoch/单元校验拒绝，
  返回 Tcl 命令未定义类错误；不会调用悬垂指针。
- 编译期 epoch：`EmitterTable` 变更 bump `tier1_epoch`（与现有遮蔽失效
  同一单源），旧 `ByteCode` 带旧 epoch 失效重编译，符合 BYTECODE-SPEC
  I6/epoch 纪律。

### 2.2 “command == bc emitter” 的统一解释

任何命令的编译形态 = 表驱动 emitter 的产物：

| 命令来源 | emitter | 产物 |
|---|---|---|
| Tier-1 内建 | 核心内建 emitter（数据表/opspec 生成） | 专用 opcode 序列 |
| 用户 proc | 核心 proc emitter | `CallProc`/`Call` 到 ProcDef 单元 |
| 模块命令（OO 等） | 模块登记的 `ExtCall(ext_id)` | `ExtCall` op → 模块单元或单一服务入口 |
| 动态/未知命令 | 通用 `DynCall` | 名称分派（保持现有语义） |

这样剥离一个模块 = 删除它的 crate/字节码包 + 清空它的 `EmitterTable`
条目与 `ext_registry` 表项 + epoch bump；核心无须 `cfg(feature = "oo")`
分支，也不增加每个命令的 OO 判断。

## 3. TclOO 的字节码化映射

### 3.1 命令面

| 当前 OO 写入口 | 目标形态 |
|---|---|
| `oo::class` / `oo::define` / `oo::objdefine` / `oo::copy` | 模块字节码包内的脚本单元（或 `ExtCall` 到单一 `oo.dispatch` 服务） |
| 类/对象方法调用（对象命令） | 对象命令在命令表中登记为 `ExtCall` descriptor（对象 id + dispatch id 在模块数据表）；执行直接进入模块方法单元，不经过 Rust per-method 回调 |
| 方法体 / constructor / destructor | 现有 `compile_proc_body_cl` 已产 `ProcBody` 单元；继续由核心编译器公开 API 编译/由模块 AOT 预编译，执行走同一 `exec_bytecode` |
| `my` / `next` / `self` 等 | 模块字节码单元或核心通用 `ExtCall` 到单一 `oo.invoke` 服务（调用链在模块状态中，VM 只执行其返回的单元） |
| `info object` / `info class` | 通过通用命令表/服务注册的 `ExtCall` 单元或 `info` 扩展表项（不再让核心持有 `bytecode_member_body` 等 OO 专属钩子） |

关键点：**对象命令的记录不是函数指针，而是 `CmdEntry` 数据**
`{ kind: ExtCall(ext_id), payload: ... }`。模块卸载时只清模块拥有的
`CmdEntry`/对象表/命名空间；核心返回“命令不存在”的标准路径。

### 3.2 方法执行热路径

```text
Tcl call site --(compiled ExtCall/InvokeMethod op)--> VM
  -> runtime_module ext_registry lookup (data table, O(1))
  -> method ByteCodeUnit (ProcBody, epoch-checked)
  -> exec_bytecode on same VM (same frames/sites/errorInfo/TIP280)
```

- 方法单元沿用 `ProcDef` 局部槽布局与 `params_aligned` 校验；OO 只提供
  “哪个类链上的哪个方法”解析结果（数据），不接管执行循环。
- `next` 只是模块 dispatch 状态给出的下一方法单元；VM 的普通 proc 帧/
  错误帧机制即可承载，无需 OO 专用 `ActiveMethod` 回调栈嵌在 VM 热帧里。
- 对必须由模块状态完成的部分（类/对象表、mixin C3、生命周期），压缩成
  尽量少的 `oo.dispatch` 单入口服务；服务调用也经 `ExtCall` 统一 op，
  不在核心增加具名 hook。

### 3.3 剥离线与 AOT

- **无条件 boot AOT 仍只包含语言核心脚本**（init/history/zipfs_procs/
  rtcl_ext）；OO 相关 stdlib 包（`msgcat`、`cookiejar`、`auto_mkindex`
  OO 解析钩子等）不进入核心 AOT。
- OO 模块自带字节码包（`rtcl-package v1` / runtime module payload）：装载
  时挂载模块单元表并登记 `EmitterTable`/`ext_registry`；卸载时释放。
- 启用 `oo` 模块时，OO 包字节码可由同一 `ByteCodeUnit v1` /
  `RTBS` 容器 AOT 预编译；剥离 OO 时核心二进制不含这些单元/包引用。

## 4. 数据耦合与模块边界

1. **核心只保留通用机制**：`OpCode::ExtCall`、`ext_registry`（表项 =
   单元或服务）、`EmitterTable`（编译期数据）、`ServiceDescriptor`
   （已有）。删除 `ExtensionHooks` 中的 OO 语义槽：调用点改为
   - 数据查询（例如命令类型/usage/category 从 `CmdMeta` 扩展字段读，
     namespace 虚拟性/隐藏来自命名空间条目数据，frame 标签来自
     `CmdSite`/frame 数据或模块服务）；
   - 或通用 `ExtCall`（不再是核心函数指针表）。
2. **避免“回调污染”**：模块不向核心注入 40+ 个具名 fn 指针；核心只维护
   两张表（编译器 emitter 表、运行时 ext 表）+ 既有动态服务表。任一
   模块卸载/替换只影响自己的表项；核心本地路径保持 no-op 快分支
   （一次表是否为空判断）。
3. **状态归属**：OO 状态继续放模块槽（`module_state_ptr`）；核心只经
   `ExtCall`/服务 ABI 间接访问，不定义 `OoObject`/`MethodKind` 等类型。
4. **测试/门禁属性**：
   - 核心构建（无 `rtcl-oo`）不含 OO 符号/字节码包；`info commands`
     与 judge 核心面一致；
   - `rtcl-oo` 独立 crate 单测与 oo 套件 372/0、`load/unload oo` 可逆；
   - 编译/装载 `EmitterTable` 失配由 epoch 重编译覆盖；
   - `ExtCall` 表项缺失明确报 standard unknown command（不 panic/不悬垂）。

## 5. 迁移阶段（可与现有 P3–P6 并行）

| 阶段 | 内容 | 门禁 |
|---|---|---|
| S0（已落，2026-12-18） | `OpCode::ExtCall { ext_id, argc }`（opspec 单源/census/display/stack-effect/编解码路径）+ `ext_registry`（`Bytecode`/`Service` 两项，owner=loading 模块，卸载自动清表）+ VM `EXT_CALL` 执行/brace/charge_step + 缺表项报 unknown id；**编译期 `CommandEmitter` 表**（`register_command_emitter`，名字→ext_id，bump epoch；eval/proc/方法体编译路径全体透传；无名命中回 DynCall） | opspec census/编解码往返、ext_registry 单测（含 ExtCall 编译/执行与 proc 体）、judge/sweep |
| S1（部分已落，2026-12-18） | **已落**：对象命令（`reg_obj`/`attach_object`/rename）登记精确 guarded `CommandEmitter`，并在模块安装登记 4 条 **前缀 emitter 规则**（`::oo::`/`oo::`/`::tcl::oo::`/`tcl::oo::`，守卫 = 当前名解析为 Object/Builtin facet）覆盖 OO 静态内建；`oo` 模块拥有、卸载清表；编译期按名字 O(1)/规则数查询（`CommandEmitterSource`，不扫表/不复制）；统一编译为 `ExtCall` → 单一 `oo` 扩展服务 `dispatch_values` 重解析当前命令（销毁/改名/被 proc 覆盖/已卸载后缓存不悬垂）；方法体仍为 `ProcBody` 单元；**续（2026-12-19）**：方法体与 `next` 链每个方法实现已由 `compile_method_proc` 产出 `UnitKind::ProcBody` 单元并经 `call_proc` 执行（`method_and_next_bodies_are_procbody_units` 测试钉形）；保留的单一 `oo` 扩展服务（`ExtCall` Service 项 `oo_object_ext_dispatch`）已收敛，方法/next 体经 `ProcBody` 单元执行 | oo crate 21/21（含 guarded emitter/前缀测试）、OO 探针 39/39、judge/sweep、unload 可逆 |
| S2（部分已落，2026-12-18） | **已落**：`bytecode_resolve_type` / `bytecode_member_body` / `bytecode_ctor_dtor_body` + `rename_prepare` / `rename_claim` / `command_replaced` + `rename_detach_aux` / `rename_attach_aux` 共 29 个具名槽移除（新增 `namespace_children_override`/`info_entry`/`namespace_entry` + 命令元数据/隐藏面数据表化：`command_usage/help/category` 从 Object facet 派生、`hidden_keys` 入 CommandTable、`command_type_fallback`/`command_name_augment`/`family_target_override`/`info_subcommands` 改 `ext.*` 服务），改由 `oo` 安装 `ext.*` 通用动态服务（`service/unload` 自动撤销；令牌/结果经 Value 列表），核心经 `has_dynamic_service`/`call_dynamic_service` 或命令表数据查询；`ExtensionHooks` 余 **4** 具名槽（coro 快照 4）**待清**。**续（2026-12-19）**：新增只读动态查询服务表（`register_dynamic_query_service`，`&Interp` handler）与不落命令表的虚拟命令 token 表（`register_virtual_command`，owner 卸载清理）；namespace 虚拟性 3 槽迁 `ext.namespace.*`，虚拟命令解析 3 槽迁 `ext.virtual.{local,qualified,fallback}`（返回 `[1, target]`，核心查 token/builtin）；**续（2026-12-19）**：coro 4 槽迁 `ext.coro.{take,restore,suspend,resume}` 动态服务 + OO 模块 token 状态表（核心只跨挂起携带 token 字符串）；`ExtensionHooks` 结构/安装面已整体删除（核心不再有具名 hook 表） | judge/sweep、oo 21/21、39 OO 探针 0 diff、unload 可逆、wasm build |
| S3 | **续（2026-12-19）**：核心新增模块字节码单元表（`register_module_bytecode_unit`/`module_bytecode_unit`/`eval_module_bytecode_unit`，owner 卸载清理、fork_child 复制）；OO 的 `oo::version`/`oo::patchlevel` 初始化脚本由 `rtcl-oo/build.rs` 构建期 AOT 编译为 RTBC 并内嵌，模块装载直接 decode 为 `oo.bootstrap` ByteCodeUnit 执行（不再运行期编译）。OO 其余全部为 Rust 内建 + 方法体 `ProcBody` 单元；核心无条件 boot AOT 仍只含语言核心脚本 | stdlib AOT 启动/体积、crash-gate、wasm 三轨 |
| S4（已落，2026-12-19） | 核心删除 `ExtensionHooks` 表/安装面、动态服务/虚拟 token/模块字节码单元为唯一扩展面；coro 扩展状态字段去 OO 命名；文档与 ARCH-TODO 收口；wasm-perf 尺寸档 opt 3,447,108 B / gzip 1,374,989 B（core 无 OO wasm 实际构建并经 Node 运行验证 `::oo` 不存在、`oo::class` invalid，且 `parray` 等 general AOT stdlib 可用；std-track OO 改为 register-only 动态增加：`loadRuntimeModule("oo")`/`::rtcl::module load oo`/autoload 装载、`unloadRuntimeModule("oo")` 完整撤销后可重装，`core,oo` 组合可编译）（低于 3,540,753 B 基线）与 native bench 8 项 OK 记档 | quick-gates + rest-gates、judge 97/0、sweep 0、crash-wasm 52/52、`rtcl-wasm` 5 测试、`test.js` 49/49 |

## 6. 验收指标

- 核心（无 OO 模块）不链接 OO 代码/数据，`ExtensionHooks` 不再出现 OO
  专用槽；`rtcl-oo` 可独立装载/卸载，卸载后 `oo::*` 与对象命令全消失。
- OO 方法调用热路径不落入“Rust 命令回调→内部 `eval`”二次编译；方法
  单元一次编译/AOT，直接 `exec_bytecode`。
- 归档量：`rtcl-oo` 单独包体积、核心二进制与 wasm opt/gzip 对比；OO
  卸载态启动/命令行面不变。
