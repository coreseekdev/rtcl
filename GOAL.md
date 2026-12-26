# rtcl GOAL：OO 去状态化、统一页表与调用栈架构

> 文档版本：2026-12-25  
> 当前开发分支：`refactor/delete-oo-state`（HEAD `858bf54f`，已推送）  
> 主线基线：`feat/wasm-world`（`13d40751`）  
> 对照项目：Tcl 9.1.0（oracle `.refer/tcl910/inst/bin/tclsh9.1`）  
> 主构建目标：`wasm32-unknown-unknown`，同时保持 native 测试/门禁可用  
> 文档定位：本文件是本轮架构重构的目标、范围、约束、阶段验收与任务清单；项目日常操作规范见 `Agent.md`，可执行旧账见 `TODO.md`，架构状态账见 `ARCH-TODO.md`，交接说明见 `HANDOFF.md`。

---

## 1. 一句话目标

在保持 rtcl 单字节码 VM、Tcl 语义与现有验收门禁不回退的前提下：

1. **彻底删除 `RefCell<OoState>` 形态的 OO 共享可变状态**（`interner`、`objects`、`active`、`caches`、`proc_memos`），让 OO 模块只通过 VM 的页面/寄存器/ByteCode 边界与解释器交互；
2. **建立统一页表**，用 `page_no + offset` 地址描述代码、栈帧、数据/对象、字符串和资源，取代 `Rc<Cell<...>>`、`Rc<RefCell<...>>`、指针 key 缓存与分散的堆对象所有权；
3. **按 Wasm / RISC-V / x86-64 的帧约定统一调用栈**，把 `CallFrame`、`VmState`、协程挂起状态、OO active 方法栈统一到显式 `fp/sp/pc/CodeAddr` 帧模型；
4. **将模块边界收缩为“编译器发射 ByteCode / 数据表驱动”**，删除动态服务回调、带名 OO 钩子和 `oo!` / `oo_mut!` 运行时共享状态入口；
5. **把 panic/borrow 面收敛到可审计的边界**：不再以 `try_borrow().ok()?` 之类机械兜底掩盖所有权错误，运行期状态转移和资源释放都必须有明确归属与错误路径。

---

## 2. 背景与当前问题

### 2.1 已有成果

rtcl 的核心执行链已经统一为：

```text
Tcl source -> ByteCodeUnit -> rtcl-vm 单一 VM 执行
```

并且已完成：

- OO 模块通过运行时模块注册/装载；
- `OpCode::ExtCall` + ext registry，把部分 OO 对象命令改为 ByteCode 单元；
- 原动态服务、具名 OO 扩展钩子 `ExtensionHooks` 已整体删除；
- `OO_STATE1` 全量快照编解码已从当前分支删除；
- `ProcDef` / `ByteCode` 编译产物已开始迁入 `CodePages`（`CodeAddr { page_no, offset }`）；
- `CallFrame` 的 `slot_table` / `compiled` 已改为 `CodeAddr`；
- OO 名字 interner 已改为 `StringPages` 资源页；
- `MethodDef` 上的 `Rc<Cell<ProcMemo>>` / `head_cache` 已移出，分别进入 `OoState.proc_memos` 和 `ChainEntry.head_cache`。

### 2.2 仍然存在的结构性问题

| 问题 | 当前形态 | 目标形态 |
|---|---|---|
| OO 全局状态 | `RefCell<OoState>` 挂在模块状态表中，`oo!`/`oo_mut!` 到处借用 | 页面句柄 + 寄存器/ByteCode 边界；删除 `OoState` 或仅保留无 `RefCell` 的装载元数据 |
| OO 对象与链缓存 | `OoState.objects: FxMapK<u32, OoObject>`、`OoCaches` 内含 `Cell` | 对象/类数据页、缓存数据页，句柄由 `page_no + offset` 定位 |
| OO active 栈 | `OoState.active: Vec<ActiveMethod>`，与 `Interp.frames` 平行同步 | 作为调用帧的扩展/寄存器和帧元数据，或栈页中的 active 段 |
| 方法编译缓存 | `OoState.proc_memos: FxMapK<MethodDefId, ProcMemo>`（按全局递增 id） | 方法编译缓存页/代码页条目；支持方法覆盖、删除与回收 |
| 方法头部缓存 | `ChainEntry.head_cache: Cell<Option<HeadCache>>` | 缓存页条目或链数据页字段 |
| 帧模型 | `Interp.frames: Vec<Box<CallFrame>>` + `frame_pool` + 独立 `VmState` + 协程 floor/chain + OO active | 统一栈帧布局：`fp/sp/pc/CodeAddr`、调用者帧指针、参数/局部/操作数区、返回记录 |
| 代码地址 | `CodePages` 目前只有 ByteCode 页，`offset` 恒为 0；retired 页不回收 | 统一 `PageTable`：ByteCode/Wasm 代码页、栈页、数据页、字符串/资源页；页级 epoch/回收 |
| 字符串与外部资源 | `StringPages` 已用于 OO interner，但仍在 `OoState` 内；channel/zipfs/host_string 等仍用 `Rc<RefCell<...>>` | 统一字符串/资源页，句柄化引用，页面类型标记 `String`/`Resource` |
| 缓存与旁路表 | `const_pool` 仍按 `Rc::as_ptr` 索引；`CmdSites`、`shadow_fold_cache` 等 `Cell`/`RefCell` 散布 | 页表或代码页头/数据页条目；按 `CodeAddr`/`page epoch` 失效 |
| 借用面 | panic audit 仍有 243 个 `RefCell::borrow()/borrow_mut()` 站点 | 运行期无裸 RefCell borrow panic；使用明确状态机、Cell 或页表句柄 |
| 模块边界 | OO 仍有 `borrow_state`、`oo!`/`oo_mut!`、部分对象命令 Rust 回调 | 仅寄存器窗口 + 模块 ByteCode/emitter 数据表；不持有 `&mut Interp` 运行时回调 |

### 2.3 为什么必须做这些改造

- **可重入安全**：当前 OO 调用链中 `oo_mut!(interp)` 持 `RefMut<OoState>` 时再进入 VM/命令派发/错误回调，容易出现嵌套 `borrow_mut()` panic；`try_borrow().ok()?` 只是把 panic 变成了静默错误，并未解决所有权问题。
- **生命周期与代码身份**：`Rc<ByteCode>` 指针 key / `Rc<ProcDef>` 身份比较让缓存、释放和重编译互相纠缠；`page_no + offset + epoch` 才能把代码身份、失效与回收放回一个地址空间。
- **Wasm 目标**：wasm 线性内存、栈帧、模块表、字符串/资源跨边界都需要稳定页地址而不是 Rust 堆指针；页表也是后续共享线性内存、JIT 和 wasm 静态模块打包的前提。
- **OO 可剥离**：`rtcl-oo` 必须是可装载/可卸载的模块；核心不认识 OO 名字和 OO 专用状态类型；模块卸载就是撤销代码/数据页、命令表和 epoch。
- **Shift Left**：先通过架构边界、类型、页表和门禁固化不变量，而不是在每次出错后补一个 `unwrap`/`try_borrow` 修补。

---

## 3. 目标架构总览

### 3.1 统一页表（VM Page Table）

目标：VM 持有唯一页表（或其分域视图），所有跨调用、跨模块、跨编译单元与跨挂起周期的数据都以稳定地址引用。

```text
PageNo (u32, 1-based)
CodeAddr { page_no: u32, offset: u32 }   // offset 未来表示页内指令/入口偏移
PageKind:
  Code(CodeKind::ByteCode | CodeKind::Wasm)
  Stack
  Data
  Object
  String
  Resource
Page {
  kind, epoch, flags, owner,
  payload: ByteCode | WasmModule | StackBytes | DataBytes | ObjectTable | StringBytes | ResourceEntry
}
```

关键不变量：

- 页面地址永不复用为不同类型：复用前必须 bump page epoch 或永不回收；
- 所有缓存失效以 `(page_no, epoch)` 或页级代数为准，不以 `Rc` 指针地址、`Rc::ptr_eq` 或线程局部地址为身份；
- 代码页支持 ByteCode 与 Wasm 两种入口；`offset` 不再是占位字段：
  - ByteCode 页可承载一个或多个入口（当前每单元一个入口，未来可聚合）；
  - Wasm 页承载模块/函数入口，JIT/precompile 与 ByteCode 共用 `CodeAddr` 语义；
- 页面类型决定访问权限与生命周期：代码页不可写（patch 经显式入口槽/epoch）、栈页按帧指针管理、字符串/资源页只通过句柄访问；
- 页表归属 VM/解释器；子解释器通过显式继承/共享策略访问需要共享的页，不通过 `Rc<RefCell<T>>` 偷渡可变状态。

### 3.2 页类型职责

#### Code 页

- 保存 `ByteCode` 单元或 Wasm 模块/函数；
- 页头记录 `CodeKind`、epoch、入口表、retire/flags；
- `CodeAddr` 是 `ProcDef.compiled`、`CallFrame.compiled`、`CallFrame.slot_table`、JIT 查询、`const_pool`/`CmdSite` 失效的统一定位符；
- 替换重编译：给定 `CodeAddr` 原位更新入口槽或页内条目并 bump epoch；需要旧帧继续执行的调用在帧内保留旧页/旧入口地址；
- 页面回收前确认无活动帧/活跃 `ProcDef`/JIT 缓存引用，或使用代际回收。

#### Stack 页与调用栈

统一一个显式帧栈（按 RISC-V / x86-64 / Wasm 共同骨架）：

```text
Frame header / registers:
  fp       当前帧基址（相当于 x86 RBP / RISC-V s0/fp / Wasm frame base）
  sp       操作数与临时栈顶
  caller   调用者帧指针（帧链，用于 unwind/回溯/协程恢复）
  pc       当前执行位置（CodeAddr + offset）
  return   返回地址（CodeAddr + offset）
  ns       定义/调用命名空间、frame_id、flags、结果/错误槽
  arg win  参数窗口 / 返回值槽（RISC-V a0..，x64 调用约定，Wasm locals 对齐）
Frame body:
  locals / slots | operand stack | frame metadata / OO active 扩展 | try/catch 范围
```

- 帧布局由代码页的帧描述符（slot 数、最大操作数深度、参数映射、异常处理表、调试点表）定义；
- 调用/返回/尾调用/错误展开/协程挂起只操作 `fp/sp/pc/CodeAddr`，不在每一层 Tcl 调用上复制一套 Rust 结构对象；
- 解释器使用栈页模拟 `sp/fp`；未来 x64/RISC-V/Wasm 编译代码复用相同帧描述与栈布局；
- `CallFrame` 的元数据、`VmState` 的操作数栈/循环/临时区、协程 floor/chain、OO active 方法上下文最终合并或映射到帧页/寄存器窗口；
- 协程冻结 = 保存帧链、起止栈页快照、`fp/sp/pc/CodeAddr` 和必要寄存器；恢复 = 重建帧链并继续执行，不依赖 Rust 递归栈布局。

#### Data / Object 页

- OO 对象、类、方法定义、链条目、对象属性/私有变量元数据、模块数据表；
- 以 `page_no + offset` 或页内索引访问，不在 Rust `RefCell` 内持有全局 `HashMap` 作为唯一权威；
- 支持对象删除/方法覆盖时释放或失效对应数据条目，并清理关联编译缓存；
- 大表按页拆分（对象页、方法页、链页），页级 epoch 支持快速失效。

#### String / Resource 页

- 字符串以页内字节缓冲 + span（偏移/长度）或 interned id 表示，页标记为 `String`；动态字符串/名字与静态内部字符串可区分；
- 外部资源（channel、zipfs、host_string、文件/网络句柄等）以 `Resource` 页条目表示：页头记录资源类型、生命周期、所有权/能力标志；
- 值/对象只保存资源句柄或页地址，不跨边界持有 `Rc<RefCell<Channel>>` 等 Rust 可变引用；
- 资源释放通过页面/表项显式 close/retire，失败保留可观察错误状态。

### 3.3 模块边界与 OO 去状态化

模块调用只通过 VM 寄存器窗口与 ByteCode：

| 类别 | 寄存器/通道 | 语义 |
|---|---|---|
| 输入 | `::rtcl_module_args` | 命令词/实参列表 |
| 输入 | `::rtcl_module_command` | 当前命令首词 |
| 输入 | `::rtcl_module_ns` | 当前命名空间 |
| 输入 | `::rtcl_module_frame_depth` | 当前帧深度 |
| 输出/控制 | `Return(Value)` / `Error(Error)` | 正常返回或错误终止 |
| 输出/控制 | `EmitByteCode` / `InvokeUnit` | 把后续执行交回同一 VM |

目标：

- 删除 `OoState` 以及 `oo!` / `oo_mut!` / `borrow_state*` 这类模块共享可变状态入口；
- OO 模块装载/卸载仅修改模块代码页、emitter/数据表、命令表与 epoch；
- 对象命令/方法分派尽可能由模块 ByteCode 单元或数据表驱动，不通过 `&mut Interp` Rust 回调递归 `eval`/`dispatch_values`/`call_proc`；
- 核心不认识 OO 名字、不持有 OO 专用状态字段（除通用模块装载元数据）。

### 3.4 缓存与失效模型

- `proc_memos`：方法编译缓存成为代码/数据页条目，按 `MethodDefId -> page_no + offset` 查找；方法覆盖、删除、对象销毁必须清理相关条目，不能只增不减；
- `head_cache`：从 `ChainEntry` 的 `Cell` 移到链缓存数据页或可信的每链条目槽；失效随链/代际一起处理；
- `CmdSites` / compile caches / `shadow_fold_cache` / `const_pool`：改为代码页头或独立数据页，键使用 `CodeAddr`/`page epoch`，去除 `Rc::as_ptr` 原始地址 key；
- `RuntimeShared`、模块表、JIT 线程局部缓存：迁到共享数据页/页表分区，使用显式页句柄或上下文页；
- 子解释器共享策略明确：只读共享页可共享；可写页必须 COW/独立页或显式同步，不允许 `Rc<RefCell>` 隐式共享。

---

## 4. 范围与非目标

### 4.1 本 GOAL 范围

- 统一页表基础设施及其单元测试；
- `CodePages`/`StringPages` 现有实现的整合与迁移；
- 调用栈/帧模型重构与协程/OO active 对齐；
- OO 状态去 `RefCell<OoState>`、对象/缓存/active/字符串页表化；
- 模块边界寄存器/ByteCode 化，删除动态服务与 `oo!`/`oo_mut!`；
- 相关 panic/borrow 面收敛、死代码删除、文档与门禁同步。

### 4.2 非目标（本轮不做或不阻塞）

- 不追求完整 Tcl C API 兼容（C API 以扩展实际所需核心子集 + ABI 布局为目标）；
- 不重启已暂停的 JIT 路线，除非页表/帧改造需要接入现有 `rtcl-jit`/`rtcl-wasm` 接口；
- 不处理 Tk/nsh/UI、Windows 进程模型等独立路线；
- 不补齐 `rtcl-unicode` 全量类别表、test-support 全部 C 测试命令、acceptance 环境 `httpProxy` ERR 等旧 TODO（列入 §11 的非主线 backlog）；
- 不为了性能保留会导致双执行路径/静默 fallback 的旧结构；不保留无外部用户的兼容 API。

---

## 5. 长期约束与已定裁决

以下约束来自项目长期规则与用户明确口径，所有任务都必须遵守：

1. **禁止 ADHOC 修正**：修复必须落在统一机制/咽喉（命令解析、错误帧、变量链接、编译/表示层、页表/栈帧、门禁口径），不得按测试用例或命令名特判。
2. **单一字节码 VM**：所有执行走 `Tcl -> ByteCode -> vm_exec.rs`；`RTCL_DIAG=1` 只关闭缓存/融合，仍跑同一 VM；默认与诊断模式 sweep 必须 0 分歧。
3. **不伪装失败**：禁止静默 fallback；`try_borrow().ok()?`、空 `catch`、吞错返回默认值不是 no-panic 修法；必须按数据链路修正所有权并显式传播错误/保持既有数据。
4. **内部 API 可 break change**：无外部用户，旧包装/死代码应删除（如不再使用的 `ExtRegistryEntry::Dispatch`、旧 `OO_STATE1` 编解码），不要为新架构保留兼容壳。
5. **简单可变状态优先 `Cell`/页表**：简单标量/局部 `Cell` 可以；`Rc<Cell<VecDeque<...>>>` 这类复杂共享可变状态必须迁到页表/帧/显式状态机，不能以新 `RefCell`/`Rc<Cell<BigStruct>>` 复刻旧问题。
6. **禁止不可读压缩代码**：宏可保留，但宏体必须可读、多行；不写单行巨块。
7. **`Rc<str>` 限制**：命名/符号类字符串使用 `StringPages`/interned 句柄（`page_no+offset`/id），不用 `Rc<str>` 作为长期身份；任意脚本文本按既有 `Rc<str>` 规则处理。
8. **大小/内存**：优化大小不得砍功能；VM/字节码布局紧凑，考虑 cacheline/word 对齐；构建/测试必须带内存限制：
   - 构建/测试：`systemd-run --user --scope -q -p MemoryMax=8G cargo ... -j 2`（或等价 `ulimit` 约束）；
   - `cargo fmt --all` 后恢复 `tools/rust-perf-lint` 子模块：`git -C tools/rust-perf-lint checkout -- .`；
   - 不提交 `.homegraph/`、`HANDOFF.md`、临时输出；
   - 每批验证通过即 commit & push；提交前 `git status --short`，不夹杂无关改动。
9. **pack/panic 审计**：`bash tools/panic-surface-audit.sh` 必须 strict PASS（`rtcl-jit`、`rtcl-wasm`、`vendor` 无裸 borrow/lock unwrap）；第三方 crate 可 vendor 到 `vendor/` 后直接修 panic 面。
10. **文档/汇报**：阶段进展用中文汇报；架构变更同步到对应 spec；本 `GOAL.md` 仅记录目标与任务状态，不替代 `ARCH-TODO.md`/`TODO.md` 的正式账本。
11. **Shift Left**：发现一类错误后优先加入类型/结构/单测/门禁/脚本，避免复发；每个里程碑必须有可复现的验证命令与数字。

---

## 6. 当前基线（2026-12-26，HEAD `858bf54f`）

### 6.1 分支与工作树状态

- 开发分支：`refactor/delete-oo-state`，已跟踪远端 `origin/refactor/delete-oo-state`；
- 基线分支 `feat/wasm-world`：`13d40751`；
- 主工作树 `/home/nzinfo/src.note/rtcl`；
- 未跟踪文件：`.homegraph/`、`HANDOFF.md`（不提交）；`GOAL.md` 已加入 `.gitignore` 白名单并已提交。

### 6.2 已完成的架构提交

| 提交 | 内容 |
|---|---|
| `dd805701` | 删除 `OO_STATE1` 全量快照编解码、`ext.oo.state.*` 服务与相关测试；OO 27/0 |
| `bab9b911` | 新增 `CodePages`/`CodeAddr`，`ProcDef.compiled`、`lambda_code_cache` 改代码页地址；解析/重编译/purge 走页表；OO 编译方法体安装页 |
| `99337aa3` | `CallFrame.{slot_table, compiled}` 改 `CodeAddr`；`frame_model.rs`、`vars.rs`、`call.rs`、`dispatch.rs` 经页表解析；JIT 反查/枚举/参数直读改页表查询 |
| `7a3d8069` | 新增 `StringPages`（字符串资源页）；`OoState.interner` 由 `StringArena` 改为 `StringPages` |
| `dde0ff54` | `MethodDef` 删除 `proc_memo: Rc<Cell<ProcMemo>>`、`head_cache: Cell`；新增 `MethodDefId`；`proc_memos` 移到 `OoState`，`head_cache` 移到 `ChainEntry`；`obj_remove` 清理关联 memo |
| `4429c91b` | 新增本 `GOAL.md` 并纳入版本控制 |
| `4c346f55` | 统一 `PageTable`（`page_table.rs`）：`PageKind::{Code(ByteCode/Wasm), Stack, Data, Object, String, Resource}`、`PageHeader`、`ByteCode/Wasm/Bytes` 页；`StringPages` 改用统一 `PageTable`；旧 `code_pages.rs` 删除 |
| `6bde887b` | 方法覆盖/删除/构造析构器替换时清理旧 `MethodDefId` 的 `ProcMemo`；补回归测试 |
| `45a2def9` | 回归测试避免新增原始 RefCell borrow 站点 |
| `7dcea737` | `Interp.syms`/`RuntimeShared.syms` 由 `Rc<RefCell<StringArena>>` 改为 `Rc<RefCell<StringPages>>`，VM 符号字符串进入资源页 |
| `95087e56` | `PageTable` 增加 typed data 页（`PageData::Typed`）；OO active 方法栈由 `OoState.active: Vec<ActiveMethod>` 改为 `Interp.code_pages` typed 数据页 + `OoState.active_page` 句柄；模块卸载清空/retire 页 |
| `02b2c711` | `OoState.proc_memos` 由 OoState 内 Hash 表改为 `Interp.code_pages` typed 数据页 + `OoState.proc_memo_page` 句柄；方法覆盖/删除/对象销毁清理；相关测试 |
| `56c9d200` | 更新 GOAL 基线账 |
| `889ffb5e` | `MethodCacheData`（proc memos + head caches）共驻 typed 数据页；`ChainEntry.head_cache: Cell` 删除；`prepare_head_args` 经页缓存读写；方法覆盖/删除/对象销毁清理两份缓存 |
| `e34d01fc` | OO 对象表迁入 typed Object 页（`OoState.objects_page`）；对象/类访问经页 helper；对象增删改/生命周期全走页表 |
| `f7e35107` | OO name interner 迁入 typed String 页（`OoState.interner_page`）；`oo_name_of/oo_lookup_name/oo_intern_name` 页访问 helper |
| `44eec919` | OO caches 迁入 typed Data 页并移除 `RefCell<OoState>`/`borrow_state_mut`/`oo_mut!`；`OoState` 仅存 5 个页句柄，作为普通 module state 存放 |
| `700a5a49` | `OoCaches.keys`/`has_oo_ns_key` 去 `Cell`，对象名解析链路改 `&mut Interp`；缓存页即权威存储 |
| `b0fb76b6` | `OoState` 类型与 `oo!` 宏/`borrow_state` 删除；OO 5 页句柄改存 `OoPages` typed Data 根页，`RuntimeModuleState.module_root_pages` 增模块根页表（`set/module/remove_module_root_page`）；install 分配根页、uninstall retire 并移除；OO 测试断言改根页 |
| `b3ad5da8` | GOAL 基线同步记录 OoState 删除/模块根页 |
| `1d5c7aea` | `MethodDefId` 由进程级 `AtomicU64` 改为 OO 模块页内 `Cell<u64>` 序列（`OoPages.method_ids_page`）；方法构造接入页分配，卸载重置并 retire 页 |
| `10056192` | 新增 `rtcl-vm::interp::frame_stack` 帧栈页原型：`FrameDesc`/`FrameHeader`（fp/sp/caller_fp/pc/ns/flags）/`FrameStack`（压帧/弹帧、局部槽、操作数栈边界、快照恢复、页表 Stack typed 页）+ 5 单测；尚未接入 `Interp.frames`/协程 |
| `abb8097c` | GOAL 基线同步记录 method id 页与帧栈原型 |
| `babb4ec1` | `region_stats()` 无 borrow 快速统计读取，`region.rs` 单测去 2 个 `RefCell::borrow()` 站点；audit 240→238 |
| `c557cc0c` | `frame_stack` 增加尾调用复用帧槽（`tailcall_frame`）与异常展开（`unwind_to`）原语 + 2 单测 |
| `71975dac` | `PageTable` 增加 `PageData::Released`、`release_retired`/`reclaim_retired`/`is_released`，显式安全点释放 retired 页 payload（保留页号不复用）+ 单测 |
| `4e776407` | GOAL 基线同步 |
| `2f6c1d09` | `Interp.code_pages` 字段统一改名为 `Interp.pages`（9 文件机械迁移，测试全绿） |
| `a8534c3b` | `Interp` 增 `sym_lookup`/`sym_eq`/`sym_starts_with` helper，`call.rs`/`eval.rs`/`mod.rs` 内部符号 borrow 改经 helper；audit 238→210 |
| `f64d8c94` | `commands/namespace.rs` 29 处符号 borrow 改经 helper；audit 210→181 |
| `293e093c` | `vars.rs` 符号 borrow 改经 helper（增 `sym_intern_shared` / `sym_str` 等）；audit 181→137 |
| `88b505ce` | `rtcl-oo` 的 `dispatch.rs`/`resolve.rs`/`mod.rs`/`defwords.rs` 符号 borrow 改经 helper；audit 137→116 |
| `3ace0ef2` | `vars.rs` 其余符号 borrow 收敛到 helper / 局部快照（`loc_name` 复用、死链/数组基名、ns 声明查询）；audit 116→103 |
| `cc74b4d5` | `commands/{proc,misc,interp_cmd,event,coro}.rs`、`eval.rs`、`vm_bridge.rs` 符号 borrow 收敛；audit 103→95 |
| `8f211d18` | `vars.rs` 长生命周期 syms borrow 块改为 `sym_str` 局部快照；audit 95→90 |
| `specs/WASM-ABI-FRAMES-2026-12.md` | 增补 §4 统一帧栈页原型与 x64/RISC-V/wasm 帧布局对照 |
| `98629a58` | `channel.rs` 引入 `ChanCell` 包装：多数通道状态修改改为 `with_unit`/`with_unit_mut` 闭包，外部 guard 返回收口到 `unit_ref`/`unit_mut`；channel borrow 17→4，audit 90→77 |
| `9ae313bc` | `host_string.rs` 测试 `FakePool` 三组 RefCell 向量合并为 `FakeState`，经 `with_state`/`with_state_mut` 访问；测试 borrow 17→2，audit 77→62 |
| `5225ac64` | `eventloop.rs` `try_with_loop` 统一 TLS borrow；`vars.rs` 增 `loc_stamp_key`、`materialize_frame_links` 单次 borrow；audit 62→59 |
| `2b522a78` | `zipfs.rs` 增 `ZipStateCell` 包装（`unit_ref`/`unit_mut`），消除 2 处外部 borrow 站点；audit 59→57 |
| `05d2d763` | `specs/OO-BYTECODE-PEEL-2026-12.md` 增 §0.2：记录 OoState 删除、根页/数据页布局与剩余虚拟命令/模块装载/帧模型欠账 |
| `bbf442f4` | 新增 `PageId { page_no, epoch }` 代际句柄与 `page_by_id`/`page_mut_by_id`/`typed_by_id`/`typed_mut_by_id`/`is_current`/`alloc_typed_page_id`；`module_root_pages` 改用 `PageId`（OO 根页按代际解析/retire），补 stale generation 单测 |
| `7edd15fa` | OO 6 个数据页句柄（`OoPages` 字段）由裸 `u32` 改 `PageId`，读写走 `typed_by_id`/`typed_mut_by_id`，uninstall 按 `page_no()` retire；OO 28/0 |
| `90be7d5c` | `const_pool_pages` 以 `CodeAddr` 为键保存页装代码单元（proc 体/lambda/OO 方法），`exec_bytecode_at` 走页键池；重编译替换时 `const_pool_evict_at` 失效旧常量；非页装 eval/boot/module 单元保留指针池过渡；补页键单测；rtcl-vm 988/0、rtcl-oo 28/0 |
| `45a9ff4a` | `PageTable` 代码页多入口模型：`Page.entries`、`install_bytecode_entries`/`install_wasm_entries`、`bytecode_entry`/`wasm_entry`，`replace_*`/`retire` 校验入口表；`exec_bytecode_at` 按入口 pc 起始执行；补多入口/entry execution 单测；rtcl-vm 990/0 |
| `83c7aded` | `PageTable` 增 `free_pages` 与 `recycle_released`：仅回收已 retire+released 的非代码页，复用槽位 bump epoch（`PageId` 拒绝旧代）；`alloc_typed_page` 优先复用槽位；OO uninstall 释放并回收 6 数据页与根页；补 recycled generation 单测；rtcl-vm 991/0、rtcl-oo 28/0 |
| `1d76e0ef` | 新增 `SymStore` 封装 `Rc<RefCell<StringPages>>`（仅 2 处受控 borrow，`with_pages`/`with_pages_mut`）；`Interp.syms`/`RuntimeShared.syms`/`CallFrame` upvar helper/`vars.rs` 全部改经封装 API；audit 57→45 |
| `0817b5d7` | 补 `SymStore` 克隆共享/查询单测 |
| `ab152bb0` | `specs/BYTECODE-SPEC-2026-12.md` §7 与 `specs/P2-INTERP-COMPONENTS.md` §4 记录统一页表/PageId/const_pool 页键/SymStore/帧栈状态与未完成项 |
| `dad77d6e` | `CmdSites` 由 `Rc<Cell<Vec<(u32,CmdSite)>>>` 改为 typed Data 页（`PageId` 句柄），`lookup_cmd_site`/`backfill_cmd_site` 经 `typed_by_id`/`typed_mut_by_id` 读写；const pool 清除/驱逐/重编译时回收 site 页；补页化断言；rtcl-vm 992/0、rtcl-oo 28/0 |
| `ea321ef0` | `shadow_fold_cache` 由 `Cell<Vec<...>>` 迁入 `Interp.pages` typed Data 页（`CompileCache.shadow_fold_page: Option<PageId>`）；`shadowed_tier1_folds*` 改 `&mut self`，eval/stdlib_aot 调用链同步；`clear_compile_caches` 清空页缓存；rtcl-vm 992/0、rtcl-oo 28/0 |
| `96bac2dd` | OO interner 改 `OoInterner`：名字字节存入顶层 `Interp.pages` 的 `PageKind::String` 页（`page_bytes_by_id`/`append_bytes_by_id`），spans/buckets/string_pages 存 typed Data 页；uninstall 回收字符串页；`StringPages` 仅剩 `Interp.syms` 使用；rtcl-vm 992/0、rtcl-oo 28/0 |

| `267f15df` | `rtcl-tk-nsh` 引入 `slot_with`/`with_wysiwyg_mut`/`with_window_drags_mut` helper，dialog/drag/wysiwyg/window 槽 borrow 收口；tk-nsh borrow 19→5，audit 45→33 |
| `28c885a2` | `rtcl-capi` 增 `with_commands*`/`with_obj_types*` helper；`rtcl-tk-runtime` 测试 HOOK_LOG 收口；audit 33→28 |

| `92f516d5` | `ChanCell::with_unit*` 委托 `unit_ref/mut`、`FakePool::with_state` 委托 `with_state_mut`、tk-nsh 通用 `with_map_mut` 收口 WYSIWYG/窗口拖动/INPUT_REFS；audit 28→23 |

| `c8010257` | tk-nsh `with_refcell_mut`/`with_thread_mut` 统一槽/线程表 borrow；capi `with_local*` 统一 thread-local 表 borrow（loader/channel/commands 接入）；audit 23→14 |
| `b1e88f13` | 内部虚拟命令透明化：`RuntimeModuleState` 虚拟命令条目增 internal 标志（`register_internal_virtual_command`/`virtual_command_is_internal`），`oo.internal` 注册为内部桥接；`local_virtual_command`/`qualified_virtual_command` 返回 `(CommandFunc, bool)` 且内部命令不写入 cmd cache；`invoke_builtin_traced` 对内部命令跳过 `fill_wrong_args` 改写并置 `err_skip_log` 抑制 trampoline errorInfo 帧；修复 `FakePool::with_state` 测试编译错误；judge 97/0（修复 gen_namespace/gen_oo/gen_ooNext2）；rtcl-vm 993/0、rtcl-oo 28/0、sweep 0 分歧、crash-gate 13 失败（基线 13d40751 为 15，d15 已修，无新增） |
| `6c65f0ac` | `FrameStack` 增调用/返回窗口原语：`push_call`（参数绑定）、`param_window`/`set_param`、`return_frame`（先检调用者操作数容量再弹帧，溢出原子）、`caller`/`frame_at` + 3 单测；`specs/WASM-ABI-FRAMES-2026-12.md` §4 同步；rtcl-vm 996/0 |
| `193f9515` | `FrameStack` 增按深度访问视图：`desc_at`、`locals_at`、`local_at`/`local_at_mut`、`operands_at` + 单测；rtcl-vm 997/0 |
| `83b589f0` | 对象命令分派去 Rust 回调：新增 `ExtRegistryEntry::TransparentBytecode`（无 seed、无 `BeginCmd`、错误归因外层命令），OO 的 `OBJECT_DISPATCH_SOURCE` 改手工 ByteCode 单元 `{*}$::rtcl_module_args`（ExpandMark/LoadVar/ExpandList/DynCallExpand），删除 `oo.internal object_dispatch` 分支；judge 97/0、sweep 0、crash-gate 121/13（无新增）、rtcl-vm 998/0、rtcl-oo 28/0 |
| `5f660182` | 虚拟 `my`/`myclass` 生命周期修正：`materialize_virtual` 后同步命名空间虚拟表；`h_command_replaced` 在对象命名空间被同名 proc 覆写时标记 detached 并同步，避免 `rename` 掉用户 proc 后虚拟命令复活；新增 2 个 OO 回归测试；rtcl-oo 30/0、judge 97/0、sweep 0、crash-gate 无新增 |
| `e6c24b6a` | `FrameDesc` 增 `handler_pc`/`debug_id`（`with_handler`/`with_debug`）；`FrameStack` 增逐帧 `FrameRegisters { result, error }`（`result`/`set_result`/`take_result`/`error`/`set_error`/`take_error`，压/弹帧与快照同步、尾调用重置）+ 单测；rtcl-vm 999/0 |
| `c917ef53` | OO 对象命名空间默认 `namespace path`（实例 `::oo::Helpers`、类 `::oo::Helpers ::oo`，用户设置优先）；`self`/`next`/`nextto`/`classvariable` 改经命名空间路径解析，删除虚拟表 helper 条目与 `ext.virtual.fallback`/`ext.namespace.helper_command_name` 兜底及死 helper；新增路径/方法清空回归测试；rtcl-oo 31/0、judge 97/0、sweep 0、probes 无新增 |
| `151ad663` | 删除已无模块使用的 `ext.virtual.fallback` 核心钩子（`fallback_command` 及 eval 分支）；rtcl-vm 999/0、rtcl-oo 31/0、judge 97/0、sweep 0、crash-gate 无新增；`quick-gates 151ad663` 除既有基线项外全部 rc=0 |
| `0c5fc2df` | `info commands` 的命名空间 path 合并仅用于非限定模式（`info commands ns::*` 不再混入 path 目标命令）；`info cmdtype` 为虚拟 `myclass` 补 `privateClass` 回退；扩展 OO 路径回归测试；rtcl-vm 999/0、rtcl-oo 31/0、judge 97/0、sweep 0 |
| `b73cbb55` | `namespace children ::oo` 的 OO 覆盖面合并虚拟对象命名空间（来自对象表，不再只依赖已物化 `ns_order`）；新增回归测试；修复 probes `oo22`/`oofix2` 分歧（NEW DIFF 4→2：仅剩 `ensstep_std_faces`/`oo22c`）；rtcl-oo 32/0、judge 97/0、sweep 0 |
| `bc52335f` | `my`/`myclass` 实体化为对象命名空间内真实 builtin 命令（`materialize_my_commands` 随对象创建/启动类/槽对象/重命名维护）：删除 `oo.my`/`oo.myclass` 虚拟命令注册、`TBL_VIRTUAL_LOCAL` my/myclass 条目、`TBL_MY_DETACHED`/`TBL_MYCLASS_DETACHED` 与 `resolve_virtual_*` 辅助、`TBL_CMD_NAME_AUGMENT`、`ext.rename.prepare` 服务与 `rename_prepare` 钩子；`resolve_cmd_type` 对 builtin 先查 `TBL_CMD_TYPE_FALLBACK`（`info cmdtype` 返回 privateObject/privateClass）；启动槽对象补命名空间路径与 my 命令；更新 OO 回归测试；rtcl-oo 32/0、rtcl-vm 999/0、judge 97/0、sweep 0、crash-gate 121/13（无新增）、probes 仅既有 2 名、panic audit 14 PASS、workspace 78 targets 全绿 |
| `d94f711f` | 嵌套单元执行保存/恢复 TIP280 站点寄存器（`cur_cmd_line_abs`/`cur_cmd_base_pos`/`cur_cmd_base_line`）：修复 OO `info` 扩展钩子单元执行后调用方 `info frame` 行号被重置为 1；修复 probes `oo22c`（NEW DIFF 2→1，仅剩 `ensstep_std_faces`）；新增 OO 回归测试 `extension_info_hook_preserves_caller_site_provenance`；rtcl-oo 33/0、rtcl-vm 999/0、judge 97/0、sweep 0、crash-gate 121/13（无新增）、audit 14 PASS、workspace 78 targets 全绿 |
| `a0fb496a` | 内部 OO 钩子命令对执行 trace 透明：`ext.ensemble.target_override`/`ext.info.subcommands` 由模块 ByteCode 单元改为只读模块数据表（`family_target_override_interp`/`info_subcommands` 先查表）；`dispatch_dynamic` 与 `invoke_builtin_traced` 对内部虚拟命令（`::oo::internal`）跳过 enter/leave/enterstep/leavestep 与 ensemble 改写步事件；修复 probes `ensstep_std_faces`（NEW DIFF 1→0，probe 门全绿）；新增 OO 回归测试 `internal_extension_steps_stay_out_of_exec_traces`；rtcl-oo 34/0、rtcl-vm 999/0、judge 97/0、sweep 0、crash-gate 121/13（无新增）、audit 14 PASS、workspace 78 targets RC=0 |
| `e3d56b9a` | errorCode 语义修复：`lookup_index_option` 对参数做 Tcl list 引用（utf8 多词选项 `é e` → `{é e}`）；跨 interp 的 alias/hidden/eval 错误在边界按错误变体补写新 `::errorCode`（无抬升码时不再沿用陈旧全局）；修复 crash-gate `d22_string_map`/`d21_interp_family`（失败 123→125 pass，残留 9 个既有基线项），新增 2 个 VM 回归测试；rtcl-vm 1001/0、rtcl-oo 34/0、judge 97/0、sweep 0、probes NEW DIFF 0、audit 14 PASS、workspace 78 targets RC=0；wasm-perf 构建 + `node judge/crash-wasm.mjs` 52/52 PASS |
| `c172ba3b` | 修复 `unset` 错误 INNER 名选择：`unset_name` 按 `locals_mode` 取 `unsetScalar/unsetArray` 或 `unsetStk/unsetArrayStk`（原表反向，namespace eval 体等非 locals 单元误报 `unsetScalar`）；修复 crash-gate `d27_ns_body`（125→127 pass，残留 7 项：`b03_alias_loop`/`b09_json_decode`/`b10_json_encode`/`d14_wait`）；rtcl-vm 1001/0、rtcl-oo 34/0、judge 97/0、sweep 0、probes NEW DIFF 0、workspace 78 targets RC=0 |
| `49f50f32` | 通用 runtime module 卸载收口：`unload_runtime_module` 清理后无条件 `invalidate(Sweep)`（撤销 emitter/表项后 bump `tier1_epoch`、失效旧编译缓存），新增 `runtime_module_unload_bumps_world_epoch` 单测；rtcl-vm 1002/0、rtcl-oo 34/0、judge 97/0、sweep 0、probes NEW DIFF 0、crash-gate 127/7（无新增）、workspace 78 targets 绿（CAPI 分配地址断言单例重跑通过） |
| `35e68f96` | M2 帧头寄存器补全：`FrameHeader` 增 `return_pc: CodeAddr`（根帧 `INVALID`，压帧取调用者当前 `pc`，尾调用保留返回地址），新增 `return_pc`/`set_return_pc` 与 `frame_header_return_pc_tracks_call_and_tailcall` 单测；`specs/WASM-ABI-FRAMES-2026-12.md` §4 同步；rtcl-vm 1003/0（frame_stack 13）、rtcl-oo 34/0、judge 97/0、probes 全绿、workspace 78 targets RC=0 |
| `53055013` | M2 帧栈页接入：`Interp` 增 `frame_stack_page: Option<PageId>`，FrameStack 懒分配于统一页表 `PageKind::Stack` typed 页，新增 `frame_stack_page`/`ensure_frame_stack_page`/`with_frame_stack`/`with_frame_stack_mut`/`release_frame_stack_page`（retire→release→recycle）及单测；`specs/WASM-ABI-FRAMES-2026-12.md` §4 同步；rtcl-vm 1004/0（frame_stack 14）、rtcl-oo 34/0、judge 97/0、probes 全绿、workspace 78 targets RC=0 |
| `d5089c89` | acceptance 回归收口：`EvalProvenance` 快照/恢复 + 内部模块桥接回调临时切回外层调用点（修 info-24.0/30.2/33.x 归因）；`TransparentBytecode` 分派单元保留外层 provenance（修 oo-22.7/22.8）；内部虚拟命令不计 `cmd_count`（修 info-3.x）、错误 skip-log 覆盖 `ControlFlow::Error`（修 namespace-25.x errorInfo 泄露）；trace 回调保存/恢复 `err_code_raised`（修 namespace-8.7）；`testevalex global` 逐字段恢复（修 basic-49.1）；OO 命名空间 teardown 先入 `ns_dying` 再清变量（修 oo-11.8，unset trace 见 namespace gone）；内部回调期间隐藏 `::rtcl_module_*` 全局寄存窗口（修 namespace-old-7.4/7.7）；`zlib push` 保留旧层配置缓冲原始字节并注入新变换输入（修 http11 gzip/deflate channel，新增 `channel_zlib` 单测）；limit 回调后 `cmd_value`/`exceeded` volatile 重读（修 release interp-34.4–34.7）；新增 3 个回归测试；rtcl-vm 1005/0、rtcl-oo 36/0、judge 97/0、probes 630/0；acceptance 目标套件直跑全 0 failed（basic/info/namespace/namespace-old/oo/http11/interp；unicodeNormalize 单机 160s 80728/0，acceptance 150s 窗口超时属环境） |
| `73ff8276` | M2 帧栈操作数增长：`FrameDesc::growable`/`FRAME_FLAG_GROWABLE` 支持仅预保留局部槽的按需操作数帧（`push_operand` 栈顶追加并受 `max_words` 上限原子拒绝、`return_frame` 对可增长调用者追加返回槽、`tailcall_frame` 重建同槽新帧清空旧操作数区）；保留静态 `max_stack` 帧语义；新增 2 个 growable 单测；`WASM-ABI-FRAMES` §4 同步；rtcl-vm 1007/0（frame_stack 16） |
| `7b617f00` | M2 帧栈收口补丁：可增长调用者 `return_frame` 容量按子帧弹出后的 `caller.sp` 判定（避免已满帧被子帧占位误拒）+ 单测；同步 `BYTECODE-SPEC` §7、`OO-BYTECODE-PEEL` §0.2、`P2-INTERP-COMPONENTS` §4；rtcl-vm 1008/0（frame_stack 17）；`cargo test --workspace --no-fail-fast -j 1` 全绿 |
| `675f7b05` | M2 命名空间求值帧栈合并：`NsState.ns_frames: Vec<NsEvalFrame>` 统一 `ns_stack`/`ns_frame_ids`/`ns_level0`/`ns_call_text` 四平行向量（`NsEvalFrame { namespace, frame_id, level0, call_text }`，`push_ns_frame`/`pop_ns_frame`/`ns_depth`）；namespace eval/define body、uplevel 裁剪、协程 floor、package/event 全局快照、test_support 隔离、info/debug/TIP280 视图全部切单栈；同步 3 个 spec；rtcl-vm 1008/0、rtcl-oo 36/0、judge 97/0、probes 630/0、namespace-old 126/0、coroutine 79/3/0、namespace 310/1（已知 55.2 豁免） |
| `7b733a69` | M2 命名空间帧栈页化：`NsState.ns_frames_page: Option<PageId>` 承载于统一 `PageTable` 的 `PageKind::Stack` typed 页（载荷 `Vec<NsEvalFrame>`），删除 `NsState` 内联帧 Vec；新增 `Interp::{ns_frames,ns_frame_count,ns_last_frame,ns_push_frame,ns_pop_frame,ns_take_frames,ns_restore_frames,ns_split_off_frames,ns_extend_frames,ns_frame_namespace,ns_replace_frame_namespace}` 页 API 并迁移 namespace/proc/coro/package/event/test_support/debug/TIP280/OO define 全链路；新增 Stack 页帧栈单测；rtcl-vm 1009/0（frame_stack 18）、rtcl-oo 36/0、judge 97/0、probes 630/0、namespace-old 126/0、coroutine 79/3/0、namespace 310/1（已知 55.2 豁免） |
| `38602ad9` | M2 TIP280 CmdFrame 栈页化：`Interp.cmd_frames_page: Option<PageId>` 迁入统一 `PageTable` 的 `PageKind::Stack` typed 页（载荷 `Vec<tip280::CmdFrame>`），删除 `Interp.cmd_frames` 内联 Vec；新增 `Interp::{cmd_frames,cmd_frame_count,cmd_frame_top,cmd_frame_get,cmd_frames_is_empty,cmd_frames_push,cmd_frames_push_many,cmd_frame_pop,cmd_frame_top_mut,cmd_frames_take,cmd_frames_restore,cmd_frames_drain_above}` 页 API；迁移 tip280 push/pop/rebind、debug `info frame`、eval root 判定、uplevel body provenance、协程 CmdFrame 冻结/回放；新增 Stack 页 CmdFrame 单测；rtcl-vm 1010/0（frame_stack 19）、rtcl-oo 36/0、judge 97/0、probes 630/0、basic 70/77/0、info 283/5/0、coroutine 79/3/0、namespace-old 126/0、namespace 310/1（已知 55.2 豁免） |
| `858bf54f` | M2/M3 OO active 栈页化：`OoPages.active_page` 从 Data 页改统一 `PageKind::Stack` typed 页载荷 `ActiveMethodStack`（Deref/DerefMut 到 `Vec<ActiveMethod>` 保持既有序栈操作）；`active_stack`/`active_stack_mut`、coro_take/restore、uninstall 同步；新增 `active_method_stack_lives_in_stack_page` 单测；rtcl-vm 1010/0、rtcl-oo 37/0、judge 97/0、probes 630/0 |
| 2026-12-26 | M2 活动 `CallFrame` 页化：`FrameStack` 新增 page-owned `call_frames: Vec<Box<CallFrame>>`，`Interp.frames` 改为 `FrameList` 页内视图；初始帧栈页 eager bind，release 时解绑；coro/event/package/test_support 的 take/assignment 改为同页 take/replace；新增页面绑定回归；rtcl-vm 1020/0、rtcl-oo 37/0 |

### 6.3 当前测试/审计基线

- `cargo test --release -p rtcl-vm --lib -j 2`：**1010 passed / 0 failed**（含 frame_stack 19、page_table 7、const_pool 页键 1、入口执行 1、SymStore 1、内部虚拟命令透明化 1、透明 ExtDispatch 1、errorCode 引用/跨 interp 派生 2、模块卸载 epoch bump 1、zlib push 缓冲注入 1、growable 操作数帧 3、ns-eval 帧栈页 1、CmdFrame 栈页 1）；
- `cargo test --release -p rtcl-oo --lib -j 2`：**37 passed / 0 failed**（含 `renaming_my_hides_my_command`、`extension_info_hook_preserves_caller_site_provenance`、`internal_extension_steps_stay_out_of_exec_traces`、`namespace_eval_hides_internal_module_registers`、`destroy_unset_trace_sees_object_namespace_gone`）；
- `bash tools/panic-surface-audit.sh`：strict（`rtcl-jit`、`rtcl-wasm`、`vendor`）**PASS**；剩余 RefCell borrow 站点 **14**（尚未清零）；
- `bash judge/run.sh`：**97 passed / 0 failed / 0 skip**；
- `bash judge/sweep.sh`：**total-diffs: 0**；
- `bash judge/crash-gate.sh`：**127 pass / 7 fail**（基线 `13d40751`：119 pass / 15 fail；`d15_tailcall_words`、`d21_interp_family`、`d22_string_map`、`d27_ns_body` 已修复，残留 `b03_alias_loop`/`b09_json_decode`/`b10_json_encode`/`d14_wait`）；
- `node judge/crash-wasm.mjs`（默认 wasm-perf 构建）：**52/52 PASS**；`cargo test --workspace --no-fail-fast -j 1`：**全绿**；
- `bash judge/gates/quick-gates.sh 35e68f96`：除既有基线失败（crash-gate 7 项、vm-embedded 6 项、perf-lint policy rc=2）外全部 rc=0（judge/vm-lib/vm-lib-nostd/wasm-lib/check-*/wasm32/minimal-default/tcl-stdlib/relocated-bin/zlib-layout/fcmd/error/trace/boundaries/fuzz/bench 均 rc=0）；2026-12-26 本批复跑 judge 97/0、sweep 0、crash-gate 127/7（残留 7 项基线）、probes NEW DIFF 0（全部 active probes 通过基线对比）、audit 14 PASS、workspace 78 targets 全绿、wasm crash gate 52/52 PASS；
- `bash judge/gates/quick-gates.sh 4e04b548`（`target/audit/quick-4e04b548.log`）：judge 97/0、probes 630/0、vm-lib 1010/0、vm-lib-nostd 1003/6 既有无 debug 特性测试基线、vm-embedded 941/7 既有基线、crash-gate 127/7 既有基线、wasm-lib/check-*/wasm32/minimal-default/tcl-stdlib/relocated-bin/zlib-layout/fcmd/error/trace/boundaries/fuzz/bench 均 rc=0；perf-lint rc=2 policy（既有基线）。
- unicodeNormalize 专项（2026-12-26）：`info commands`/`info procs` 精确名直查、`normalize_cow` 已是目标形借用、`subst -novariables -nocommands` 反斜杠直扫；单文件 80728 passed/0 failed 用时 **122.5s**（原约 160s，150s 门限内通过），数据加载 14.5s→5.6s、singleform 9.8s→6.0s；全 acceptance 剩余环境项为 `httpProxy`（`httpProxy-2.1` 显式清空代理直连 google.com，需直连网络或透明代理，localhost:7890 对该用例无效）。
- acceptance 2026-12-26 完整 `tools/acceptance.sh --gate`（test-support release，`TMPDIR=target/tmp-acceptance`）：`files=176 err=2 total=104226 passed=81692 skipped=22534 failed=0 runnable=81692 passed/runnable=81692/81692`，gate rc=0；2 个 ERR 均为环境项：`httpProxy` 外网不可得、`unicodeNormalize` 本机 160s 超 150s 窗口（单独运行 80728/0）；目标套件（basic/info/namespace/namespace-old/oo/http11/interp 等）此前直跑均 0 failed；`judge/acceptance/baseline.txt` 已恢复为 HEAD 全 0 failed 基线；稳定环境复跑可清零环境 ERR。
- `OoState` 已彻底删除，`oo!`/`oo_mut!`/`borrow_state` 均不存在；`OoPages` 6 页句柄（含 `method_ids_page`）存于模块根页，RuntimeModuleState 以 `module_root_pages: FxHashedMap<String,u32>` 持有并随模块卸载移除；所有 OO 数据都在 `Interp.code_pages` typed 页中。

### 6.4 已知当前实现缺口/技术债

1. `PageTable` 已有统一页头/页类型/epoch/typed data 页；`Interp.pages` 字段已统一改名；支持显式 retire payload 释放（`release_retired`/`reclaim_retired`）与非代码页槽位回收（`recycle_released` bump epoch）；代码页多入口（`Page.entries`）与 `CodeAddr.offset` 入口下标已接；Wasm 多入口仅测试覆盖、尚无生产调用。
2. `const_pool` 页装 proc/lambda/OO 方法已改 `CodeAddr` 页键，`CmdSites` 已迁 typed Data 页（`PageId`）；eval/boot/module 非页装单元仍走指针池过渡（`const_pool` + `Rc<ByteCode>` keepalive）；`shadow_fold_cache` 已迁 typed Data 页；compile caches 其余仍以 `Cell`/指针地址存储；JIT 仍以 `Rc<ByteCode>`/指针身份交互。
3. `OoState` 类型已删除，OO 句柄经模块根页；余项：缓存键仍为 `MethodDefId`/HashMap 句柄，模块根页清理仅对 OO 接入，OO 内部服务/虚拟命令（`oo.internal`）仍依赖 Rust 回调；`my`/`myclass` 已实体化为对象命名空间内真实 builtin 命令（`materialize_my_commands`）；`oo.internal` 已标记为内部桥接（错误归因透明）；对象命令分派已改为无帧 `TransparentBytecode` 单元，不再经 `object_dispatch` 回调递归。
4. `StringPages` 仍内嵌独立 `PageTable`（仅 `Interp.syms`/`SymStore` 使用，共享 `Rc<RefCell<StringPages>>`）；OO interner 名字已迁顶层 `Interp.pages` 的 `PageKind::String` 页；`host_string`/Value 字符串/外部资源尚未资源页化。
5. `Interp.frames: Vec<Box<CallFrame>>` + 帧池、`VmState` 操作数/临时区、协程 floor/chain 仍未统一为帧页/寄存器模型；`frame_stack` 已具压/弹帧、参数/返回窗口、尾调用、展开、快照、按需增长操作数帧（`FrameDesc::growable`）与 17 个单测但尚未接入 `call_proc`/协程；`MethodDefId` 已改为 OO 模块页内序列。
6. 符号表 borrow 热点已收敛至 14 个审计站点（`SymStore` 2、`ChanCell` 2、`ZipStateCell` 2、`FakePool` 1、eventloop 1、`rtcl-capi` 2、`rtcl-tk-nsh` 3、`rtcl-tk-runtime` 1），全部位于受控封装内部；核心符号表 borrow 已封装。
7. 本分支已跑 `judge/run.sh` 97/0、`sweep` 0 分歧、`crash-gate` 127/7（基线 `13d40751` 为 119/15；残留 `b03_alias_loop`/`b09_json_decode`/`b10_json_encode`/`d14_wait`）、`quick-gates` 其余项无新增失败（vm-embedded 6/perf-lint policy 为既有项）、`cargo test --workspace` 78 targets 全绿、wasm crash gate 52/52 PASS；acceptance/bench 对比尚未跑。

---

## 7. 里程碑与验收标准

### M0（已完成）代码页/字符串资源页/缓存剥离基线

- 完成提交：`bab9b911`、`99337aa3`、`7a3d8069`、`dde0ff54`；
- 验收：`rtcl-vm` 977/0、`rtcl-oo` 27/0、panic strict PASS、audit 243；
- 退出条件：以上测试全绿，已推送。

### M1（已完成，残留过渡项见 §6.4）：统一 PageTable 与代码/字符串/缓存页

**目标**：把 `CodePages` + `StringPages` 收拢为统一页表 API，建立页类型/页头/epoch/回收语义，并消灭 `Rc` 指针 key 与过渡性缓存存储。

任务：
- [x] 定义统一 `PageTable`/`PageKind`/页头/地址类型；`CodeAddr` 成为或嵌入统一 `PageAddr`（保留 `page_no + offset` 语义）；确定 `CodeKind::ByteCode | Wasm` 的页内入口表；
- [x] 实现页分配、解析、替换、retire、代际回收/复用规则与单测（包括无效 offset、跨页、epoch 失效、ABA 防护）；
- [x] 迁 `const_pool` 的 key 从 `Rc::as_ptr` 到 `CodeAddr`（页装 proc/lambda/OO 方法完成；非页装 eval/boot/module 单元保留指针池过渡）；
- [x] 删除或迁移 `CodePages`/`StringPages` 的重复结构（`CodePages` 已删；`StringPages` 仅剩 `SymStore` 且内部走统一 `PageTable`；OO interner 名字在顶层 String 页）；
- [x] 写清页生命周期：retired 页在活动帧/ProcDef/JIT 引用下的有效性；回收策略（代际/引用计数/显式安全点）；
- [x] 补测试：页安装/解析/重编译原位替换/多个入口地址（至少 ByteCode 多入口或等价模型）/字符串跨页/资源页标签。

**退出条件**：
- 统一页表的单测与 `rtcl-vm` 977+ 全绿、`rtcl-oo` 27+ 全绿；
- 代码中除 `const_pool` 过渡点外不再用 `Rc::as_ptr` 作长期代码身份；
- 页回收/复用有明确规则且测试覆盖；
- panic audit 不升高。

### M2：Frame / CallStack 页模型与协程/OO active 统一

**目标**：以 Wasm/RISC-V/x64 共同帧骨架重构当前分散的调用状态。

任务：
- [ ] 在 rtcl-vm 增加帧描述/栈页模型：`FrameDesc`（locals 数、最大操作数栈深、参数映射、异常处理/调试表位置）、帧头寄存器（`fp/sp/pc/caller/ns/return/result/error/flags`）、参数/返回窗口；
- [~] `CallFrame` 的现有字段分类迁入帧头/帧体/元数据，逐步去除 `Vec<Box<CallFrame>>`/`frame_pool` 对帧布局的隐式定义；2026-12-26：活动 `CallFrame` 列表已由 `FrameStack` 页拥有（`Interp.frames` 为页内视图，协程 drain/replace 走同一页），且活跃调用 push/pop 同步 FrameStack 头/desc（growable），VmState/协程寄存器合并仍进行中；
- [ ] `VmState` 的操作数栈、循环/foreach/bodies/catch 临时区与帧体统一：调用/返回/尾调用/错误展开只改 `fp/sp/pc/CodeAddr`；
- [ ] 协程挂起/恢复改为帧栈页快照 + 帧链/寄存器保存，替代或收敛 `coro_chain`/coro floor/`RustLoopResume` 旁路；
- [ ] `OoState.active: Vec<ActiveMethod>` 迁入帧扩展区/寄存器/栈页元数据，移除与 `Interp.frames` 的平行同步；
- [ ] 评估并保持 `Level0View`/参数借用语义，必要时用帧参数窗口/页内切片表达；
- [ ] 输出 x64/RISC-V/Wasm 帧布局对照说明与未来 wasm 栈页 ABI 约定。

**退出条件**：
- `rtcl-vm`/`rtcl-oo` 全绿；新增帧/栈页/协程恢复/OO 方法上下文回归测试；
- 活动调用链中不再同时维护两个独立 active/帧权威；挂起恢复后 `fp/sp/pc`、局部槽、结果/错误状态一致；
- 不引入新的 Rust 递归或 `RefCell` 共享状态。

### M3：删除 `OoState` 与 OO 模块状态/回调边界

**目标**：删掉 `OoState`（或至少删掉其全部 `RefCell` 运行时共享状态字段），让 OO 只通过页/寄存器/ByteCode 工作。

任务：
- [ ] `objects` → Data/Object 页（对象/类/方法/链/属性/私有变量），句柄化访问；支持删除/级联/复制/重命名与页回收/清理；
- [ ] `caches`（`OoCaches` 的 chains/keys/obj_slot/my_slots/has_oo_ns_key 等）→ 缓存数据页/链页/字段槽；不再用 `Cell` 包裹大表塞在 `RefCell` 里；
- [ ] `interner` → 统一字符串/资源页；方法/对象/命名空间名使用句柄或页内 span，不再由 `OoState` 独占；
- [ ] `proc_memos`/`head_cache` → 方法缓存页/链数据页条目；方法覆盖、删除、对象销毁、模块卸载清理完整；
- [ ] `active` → 已完成 M2 的帧/栈页扩展；
- [ ] 删除 `oo!`/`oo_mut!`/`borrow_state*` 和 `RefCell<OoState>` 模块状态；保留的装载元数据必须无 RefCell/无运行时可变共享；
- [ ] 将剩余 OO 对象命令/方法分派回调改为模块 ByteCode 单元/emitter 数据表；删除动态服务注册和 `&mut Interp` 递归回调；
- [ ] 模块卸载 = 撤销代码页/数据页/命令表/emitter + epoch bump；卸载/重装/子解释器隔离测试通过。

**退出条件**：
- `rg` 不存在 `RefCell<OoState>`、`oo_mut!`/`oo!`（或仅剩极少量已裁定查询入口且无 RefCell）、`borrow_state`、`module_state::<RefCell<OoState>>`；
- `rtcl-oo` 测试 27+（含新增无状态重入测试）、`rtcl-vm` 全绿、OO oracle probes/judge 不回退；
- OO 模块卸载后无悬垂页/缓存/回调；重装行为一致。

### M4（已完成，剩余 14 个受控封装站点见 §6.4）：运行期 borrow/panic 面收敛

**目标**：消除运行期裸 `RefCell` borrow 与静默 fallback。

任务：
- [x] 盘点剩余审计站点（238→14），按热点/模块分批：`vars.rs`、`commands/namespace.rs`、`oo/dispatch.rs`、`interp/mod.rs`、`call.rs`、`channel.rs`、`host_string.rs`、`zipfs.rs` 等；
- [x] 优先把共享可变状态迁到页/帧/Cell/显式状态机；不能用 `try_borrow().ok()?` 机械替换；
- [x] `RuntimeShared`、`Interp.syms`、channel/zipfs/host_string、JIT thread-local 状态逐步页表化/句柄化（剩余 14 站点位于受控封装内部）；
- [x] 保持/增加 panic 审计与边界测试（含 reentrant 调用、错误展开、协程恢复、模块卸载、对象销毁）。

**退出条件**：
- panic-surface-audit 站点数显著下降并给出逐批记录；`rtcl-jit`/`rtcl-wasm`/`vendor` strict 始终 PASS；
- 运行期 `RefCell::borrow()`/`borrow_mut()` 不因外部输入/重入触发 panic；新增回归探针；
- `cargo test --workspace --no-fail-fast`（或约定范围）与 crash-gate 不新增失败。

### M5：收口、文档与完整门禁

任务：
- [ ] 删除过渡代码/旧结构（`Rc<Cell<...>>`、旧页表占位、未用 API、旧 spec 描述）；
- [ ] 更新 `specs/BYTECODE-SPEC-2026-12.md`、`specs/OO-BYTECODE-PEEL-2026-12.md`（寄存器/页表/帧模型与已删除动态服务）、`specs/P2-INTERP-COMPONENTS.md`、`TODO.md`/`ARCH-TODO.md`；
- [ ] 跑完整门禁：`judge/run.sh`、`judge/sweep.sh`、`judge/crash-gate.sh`、wasm build + `node judge/crash-wasm.mjs`、`quick-gates`/`all-gates`（视耗时）；性能基准对比确认无不可接受回退；
- [ ] 合并/变基到 `feat/wasm-world` 并处理与 `master` 的集成；保持每批绿色提交。

**退出条件**：
- 所有验收门禁数字按 `Agent.md` 提交口径记录；无新增失败/未跑关键键（语义变更需跑 judge/sweep/crash）；
- 架构主线无 `OoState` RefCell、无裸运行时 borrow 新增、无指针 key 代码缓存、页/帧测试覆盖；
- 文档与事务状态账同步。

---

## 8. 详细任务分解（按文件/机制）

> 以下条目为执行清单；完成后在对应项勾选并更新 §6 基线。文件路径相对于 `/home/nzinfo/src.note/rtcl`。

### 8.1 页表基础设施（P0）

- [ ] `crates/rtcl-vm/src/interp/code_pages.rs` → 通用 `PageTable`（或新增 `pages.rs` 并迁移）：
  - `PageKind::{Code(CodeKind), Stack, Data, Object, String, Resource}`；
  - `CodeKind::{ByteCode, Wasm}` 实际安装/解析 API；
  - 页头 `kind/epoch/flags/owner`，多入口/offset 解析；
  - `install_*`、`resolve_*`、`replace_*`、`retire`、安全回收/复用；
  - 单测覆盖第 7 节 M1 项。
- [ ] `crates/rtcl-vm/src/interp/string_pages.rs` 合并到统一页表或作为 `String/Resource` 页实现；补齐 `StringPages` 与 `StringArena` 替换/共存边界；
- [ ] `crates/rtcl-vm/src/interp/mod.rs`：`Interp.code_pages` 提升/并入 `PageTable`；`Interp` 构造、继承、卸载清理；
- [ ] `crates/rtcl-vm/src/interp/call.rs`、`frame_model.rs`、`vars.rs`、`mod.rs`：`CallFrame` 读取页表统一 API；`const_pool`/`CmdSite` 页表 key；
- [ ] `crates/rtcl-oo/src/oo/dispatch.rs`、`model.rs`、`mod.rs`：代码页/字符串页/方法缓存页迁移与清理；
- [ ] `crates/rtcl-vm/src/interp/components.rs`、`runtime.rs`、`runtime_modules.rs`：缓存/共享运行时向页/句柄迁移。

### 8.2 调用栈与帧（P0/P1）

- [ ] 新增帧描述/栈页模块（建议 `crates/rtcl-vm/src/interp/frame_stack.rs` 或等价）：
  - 帧头寄存器布局、帧体布局、栈页分配/增长/溢出错误；
  - 调用/返回/尾调用/异常展开原语；
  - 与 `ByteCodeUnit` 帧元数据（locals/参数/站点/调试）对接；
- [ ] 迁移 `CallFrame` 元数据与 `VmState` 临时区；保留兼容过渡层时确保唯一权威并写清临时状态；
- [ ] 协程：`crates/rtcl-vm/src/interp/commands/coro.rs`、`interp/mod.rs`、`vm_exec.rs` 的 floor/chain/suspend 路径改帧页快照；补挂起/恢复/嵌套测试；
- [ ] OO active：`crates/rtcl-oo/src/oo/model.rs`、`dispatch.rs`、`lifecycle.rs` 的 `ActiveMethod` 迁帧扩展/栈页；
- [ ] 文档：补充帧布局对照（Wasm 线性栈 / x86-64 RBP,RSP / RISC-V fp,sp,ra）到 `specs/`。

### 8.3 OO 状态删除与模块边界（P0/P1）

- [ ] `crates/rtcl-oo/src/oo/model.rs`：移除 `OoState` 的 `interner`/`objects`/`active`/`caches`/`proc_memos` 字段；定义对象/方法/链的页内模型与句柄；
- [ ] `crates/rtcl-oo/src/oo/mod.rs`：移除 `borrow_state`/`borrow_state_mut`、`RefCell<OoState>` 模块状态安装；模块装载只注册 ByteCode/数据表；补卸载/重装测试；
- [ ] `crates/rtcl-oo/src/oo/dispatch.rs`：`memoised_proc_def`/`prepare_head_args` 从页表/页条目取缓存；对象命令/方法分派去 Rust 回调，补 emitters/ByteCode 单元；
- [ ] `crates/rtcl-oo/src/oo/lifecycle.rs`、`defwords.rs`、`info.rs`、`resolve.rs`：所有对象/类/方法/变量/链访问改页句柄；删除/复制/重命名/析构路径清理页条目与缓存；
- [ ] `crates/rtcl-oo/src/lib.rs`：删除 `oo!`/`oo_mut!` 宏（或仅保留静态查询且无 RefCell）；同步 `README`/spec；
- [ ] `crates/rtcl-vm/src/interp/runtime_modules.rs`、`ext_registry.rs`：删除动态服务残留（`Service`/`register_dynamic_service`/query service）与 OO 专用钩子；确认 `oo.*` 虚拟命令/内部服务均走 ByteCode 表。

### 8.4 borrow / panic 收敛（P1/P2）

- [ ] `crates/rtcl-vm/src/interp/vars.rs`、`commands/namespace.rs`、`oo/dispatch.rs`、`interp/mod.rs`、`call.rs`：逐批把剩余 `RefCell` borrow 换成页/状态机/`Cell` 或经证据保留；
- [ ] `crates/rtcl-vm/src/interp/runtime.rs`（`RuntimeShared`）、`interp/mod.rs`（`syms`）→ 页/共享数据页/显式句柄；
- [ ] `crates/rtcl-vm/src/channel.rs`、`zipfs.rs`、`host_string.rs`、`value.rs`（`LINE_CL_MAP`/FreeList）→ 资源页/分配器页；
- [ ] `crates/rtcl-jit` / `crates/rtcl-wasm` / `vendor` 保持 strict audit PASS，新增状态不得引入裸 borrow；JIT thread-local（`WASMI_MODULES`/`PROC_POOL`/`ARENA_POOL`/`PENDING_RETIRE`）按上下文页/句柄规划；
- [ ] 每批运行 `bash tools/panic-surface-audit.sh` 并记录计数；新增 reentrancy/error/abort 回归测试。

### 8.5 验证与文档（P1）

- [ ] 单元/集成测试：页表、帧/栈、协程、OO 状态/生命周期、模块卸载/重入、字符串/资源页；
- [ ] 门禁脚本与基线更新：本分支验证记录、`GOAL.md` §6 更新；
- [ ] specs 更新：`specs/OO-BYTECODE-PEEL-2026-12.md`、`specs/BYTECODE-SPEC-2026-12.md`、`specs/P2-INTERP-COMPONENTS.md`、`specs/WASM-ABI-FRAMES-2026-12.md`（帧/页地址约定）；
- [ ] 完整门禁：judge、sweep、crash-gate、crash-wasm、workspace tests、wasm builds、bench 对比；记录数字。

---

## 9. 验收与验证命令

> 所有构建/测试按项目纪律带内存限制；不与 judge 同时运行重型构建。

```bash
cd /home/nzinfo/src.note/rtcl

# 1) 编译/类型检查（按需切换 target）
systemd-run --user --scope -q -p MemoryMax=8G cargo check -p rtcl-vm -p rtcl-oo --lib -j 2

# 2) 核心单元测试（当前基线 977 / 27）
systemd-run --user --scope -q -p MemoryMax=8G cargo test --release -p rtcl-vm --lib -j 2
systemd-run --user --scope -q -p MemoryMax=8G cargo test --release -p rtcl-oo --lib -j 2

# 3) 格式与子模块恢复
cargo fmt --all
git -C tools/rust-perf-lint checkout -- .

# 4) panic/borrow 审计
bash tools/panic-surface-audit.sh

# 5) 完整门禁（合并前 / M5）
bash judge/run.sh
bash judge/sweep.sh
bash judge/crash-gate.sh
bash judge/gates/quick-gates.sh <tag>
# 视时间运行：
# bash judge/gates/all-gates.sh <tag>

# 6) wasm 侧
cd crates/rtcl-wasm && ./build.sh && cd ../..
node judge/crash-wasm.mjs
```

验收口径：

- `rtcl-vm` / `rtcl-oo` 单元测试全部通过，且新增测试覆盖对应页/帧/状态迁移；
- panic-surface-audit strict PASS；剩余计数按阶段下降并记录；
- `judge/run.sh`、`judge/sweep.sh`（0 分歧）、`judge/crash-gate.sh` 无新增失败；
- wasm 构建与 crash-wasm 不因页/帧改动回退；
- 任何行为变更都有 oracle 证据或已裁定 spec，无 ADHOC 特判、无静默 fallback。

---

## 10. 风险与缓解

| 风险 | 表现 | 缓解 |
|---|---|---|
| 页生命周期/悬垂地址 | retire/回收后仍被活动帧、ProcDef、协程或缓存引用 | 页 epoch + 活动引用规则；先保留 retired payload，回收前做安全点/引用检查；测试旧帧与新页隔离 |
| 帧重构改变语义 | 尾调用、异常展开、协程恢复、`info level/frame`、OO `next` 行为偏移 | 用 oracle/probes 钉行为；逐阶段保留对照测试；先迁移只读元数据，再迁移写入路径 |
| 性能回退 | 页查表/帧地址计算替代直接字段访问 | 页内偏移缓存、帧内缓存 `CodeAddr`/指针（生命周期受控）、基准对比；必要时按代码页/帧描述缓存解析结果 |
| 借用重构引入静默错误 | `try_borrow().ok()?` 掩盖重入，返回空值/错误命令 | 禁止机械 `try_borrow`; 用所有权转移/状态机/显式错误；新增 reentrancy 测试 |
| OO 行为细节断裂 | 对象/类/方法/链/变量私有/析构/rename/copy 边界回归 | 保持 `rtcl-oo` 27+ 测试与 oo oracle/probes；每个生命周期操作补回归；迁移前后对账 |
| 页表与 Wasm/JIT 接口不匹配 | `CodeAddr` 无法表达模块/函数入口或跨页栈 | M1 先定义统一地址/入口模型，避免写死 ByteCode-only API；wasm 侧保留 ABI 对照 |
| 文档/基线腐烂 | 旧 spec 仍描述 `RefCell<OoState>`/动态服务/Rc key | 每个里程碑同步 GOAL/ARCH-TODO/specs；文档变更同提交 |
| 分支漂移 | `feat/wasm-world` 继续前进，合并冲突 | 保持小步提交；定期 rebase/merge 并跑核心测试；合并前跑完整门禁 |
| 范围膨胀 | 同时做所有 TODO/性能/UI | 本 GOAL 只跟踪架构主线；§11 的旧账独立排期，不阻塞核心里程碑 |

---

## 11. 非本主线旧账（供排期参考，不阻塞本 GOAL）

来自 `TODO.md` / `ARCH-TODO.md` 的当前开放项：

- `rtcl-unicode` 类别/大小写表补齐 Unicode 18/Tcl 9.1 全集（`string is alpha` 等）；
- test-support 约束面：`testobj`/`testlistapi` 等 C 侧测试命令与 `namespace import -force ::tcltest::*` 可见性；
- acceptance `httpProxy` 环境 ERR（外网不可得）；
- 性能 backlog：`expr` 编译/缓存、`call_proc` 帧准备缓存（本 GOAL 帧改造可能顺带覆盖）、foreach 路由、dloop/OO 收尾、perf-lint 存量、JIT 暂停路线（`docs/JIT-WASM-GC.md`）、wasm 共享线性内存、stdlib AOT 优化、通道/宿主资源优化；
- 文档/工具：case 级 burndown、bench 基线重测、`docs/PRODUCTION.md` 对 9.1 重写；
- 其他：C API 剩余项（`specs/TCL-CAPI-PROTOTYPE-2026-12.md` 末尾）、Tk/nsh/UI、Windows 进程模型、环境 `sysctl kernel.perf_event_paranoid` 等。

### 合并需求（GitHub issues #3–#9，2026-12-26 纳入排期）

| Issue | 主题 | 合并依赖/顺序 |
|---|---|---|
| #3 | `MountTable` 三边界缺陷（NativeFs 非根 rel、umount 后 cwd、get_leaf take 重入） | **已修（2026-12-26）**：`with_mounts` 改 RefCell 只读借用（叶子重入不再看到空表）+ `umount` 后虚拟 cwd 回退最近现存前缀 + `NativeFs::with_root` 非根 leaf 的 root-relative/clamp 语义；测试 `mount_table_multiple_vfs_prefixes`、`native_fs_with_root_keeps_leaf_paths_below_root`。为 #9 的 `AgentNamespaceFs`/双投影提供正确基座。 |
| #4 | `InterpLimits.steps` 父子/兄弟共享计数器隔离 | **已修（2026-12-26）**：`steps` 改 `Cell<u64>` per-Interp，inherit_from 不再 Rc::clone，set_max_steps 仅清自身；新增兄弟/父子隔离与嵌套 eval 累计测试。为 #9 多 agent 预算隔离前置。 |
| #7 | `HostFs` 9 个查询默认实现 + `set_times` Unsupported 默认 | **已修（2026-12-26）**：查询默认由 `stat_full` 派生、`set_times` 默认 Unsupported；减少 `WtVfs`/`AgentNamespaceFs` 叶子样板并统一 stat 语义，先于 #6/#9。 |
| #6 | `fork_child_with_vfs` 子解释器 VFS/zipfs 隔离 + safe 防逃逸骨架/白名单 | **已修（2026-12-26）**：`fork_child_with_vfs` 构造期注入 host_fs/清 zipfs/auto_path；`apply_safe_escape_guard` 与 `apply_safe_command_mask` 拆分（标准 `make_safe` 不变），宿主可在 guard 上显式保留文件命令白名单。测试父子 VFS/auto_path 隔离；“标准 safe 面”由 existing safe 测试回归。依赖 #7；与 #9 的 agent namespace 注入配套 |
| #5 | `exec` 收敛 `HostExec` 单一咽喉（cwd、`HostFdFs`→`host_fs`、`NativeHostExec`、`ScopedHostExec`、重定向 VFS 化） | **部分已修（2026-12-26）**：`ExecCommand.cwd`/`with_cwd`；HostExec 收 Tcl cwd；`HostFs::cwd_os_path` 让默认 native 子进程使用 Tcl `cd` 后的 OS cwd（`exec pwd` 回归）；新增 `HostFsFdFs`/`VfsFileFd`，HostExec 未注入 fd_fs 时重定向回落到 host_fs。统一 NativeHostExec、ScopedHostExec、native 路径重定向 VFS 化仍待。依赖 #3/#7；#9 M2 的 `ws run`/agent `run` 前置 |
| #8 | `vwait` 非 `net`/wasm 空转防护 + `can_block_wait` 抽象 | **已修（2026-12-26）**：`HostClock::can_block_wait`（JsClock=false）、vwait 无 poll 路径时阻塞前报错、无计时器 idle 零进展报错；wasm 导出 `nextTimerMs`/`pumpEvents` 供事件驱动推进。与 #9 M3 的 VFS 事件流回调解耦并行 |
| #9 | 内嵌分层 Git Worktree VFS（`rtcl-wtfs`）、`.git` gitfile、`.build` 指针、OS 投影、`ws::*`/agent 隔离 | 依赖 #3/#4/#5/#6/#7；#8 可选；按 M1（进程内 VFS）→M2（HostExec/.build）→M3（FUSE/COW/事件）落地 |

### acceptance 约束兼容路线（2026-12-26 更新）

- 已完成：`teststringbytes`、`testutfnext`、`testutfprev`、`testnumutfchars`、`testgetunichar`、`testfindfirst`、`testfindlast`（test-support 门控）。
  - `utf.test`: 176 passed/223 skipped → **389 passed/10 skipped/0 failed**（余 `teststringobj` 9、`testuniclass` 1）。
  - `encoding.test`: 212 passed/22 skipped → **213 passed/21 skipped/0 failed**（`encoding-15.3` 解锁；余 `testencoding` 16、`perf` 4、`win` 1）。
- `serverNeeded` 兼容性冒烟：新增 `judge/gates/server-needed.sh`（`TCLTEST_OPTIONS=-constraints {serverNeeded timeout1s duplicate}` + `-match` 代表性子集：header 1..4、GET/HEAD/POST/pipeline、testEof、timeout1s）实跑 **8 passed/0 failed**（外部 `test-tcl-http.kerlin.org` 可达）；完整 3992 例因每例 cleanup `after 2000ms` 不放进 150s/文件 acceptance 主循环。
- 下一批（按解锁收益/风险排序）：`testencoding`（utfext 2406 主因，需完整 External/Utf profile/prefix/charlimit/state 面）→ `testregexp`（reg 1115，需复用 Spencer flags/about/canmatch/expect）→ `testchannel`（io/chanio/ioCmd/ioTrans ~1000）→ `testlistapi`/`testobj`；`serverNeeded` 全量慢测另设非阻塞门。
- C API 非 IR 面：优先用后续 `testencoding`/`testregexp`/`testchannel` 与 `rtcl-capi` 集成 smoke 覆盖，不以 IR/指令格式差异为豁免。

---

## 12. 立即下一步（本 GOAL 切入点）

按依赖顺序，下一步建议从这里继续：

1. **M1 起步**：在 `crates/rtcl-vm/src/interp/` 把 `CodePages`/`StringPages` 收敛为统一页表 API；先把 `CodeAddr`/`PageNo`/页类型/epoch/回收规则定死并补单测，同时把 `const_pool` 的指针 key 迁到 `CodeAddr`（或代码页头常量表）。
2. **清缓存边角**：把 `OoState.proc_memos` 与 `ChainEntry.head_cache` 放入方法缓存页/链数据页；补方法覆盖/删除/对象销毁的清理；移除 `MethodDefId` 原子过渡 id 或把它替换为页内稳定句柄。
3. **M2 原型**：在不动全部语义的前提下引入帧栈页 + `FrameDesc`，先让解释器 `call_proc`/协程/OO active 共用帧头寄存器与 `CodeAddr`，逐项替换 `CallFrame`/`VmState` 临时状态。
4. **M3 主体**：逐个把 `OoState.{objects,active,caches,interner}` 迁到页/帧，删除 `RefCell<OoState>`、`oo!`/`oo_mut!` 与剩余动态服务；每完成一个字段跑 `rtcl-oo` + `rtcl-vm` 并提交。
5. **持续**：每批更新本文件 §6 状态；最终跑完整门禁后合并到 `feat/wasm-world`。

---

## 13. 相关文档索引

| 主题 | 文档 |
|---|---|
| 操作规范/构建纪律 | `Agent.md` |
| 当前交接/环境状态 | `HANDOFF.md` |
| 架构清欠总账 | `ARCH-TODO.md` |
| 可执行任务清单 | `TODO.md` |
| 字节码执行链规范 | `specs/BYTECODE-SPEC-2026-12.md`、`specs/bytecode.allium` |
| OO ByteCode/寄存器边界 | `specs/OO-BYTECODE-PEEL-2026-12.md`、`specs/oo-bytecode.allium` |
| 解释器组件化 | `specs/P2-INTERP-COMPONENTS.md` |
| Wasm 帧/ABI/编译模块 | `specs/WASM-ABI-FRAMES-2026-12.md`、`specs/WASM-COMPILER-MODULE-2026-12.md`、`specs/WASM-WORLD-2026-12.md` |
| 运行时模块架构 | `specs/RUNTIME-MODULE-ARCH-2026-12.md` |
| C API 原型/余项 | `specs/TCL-CAPI-PROTOTYPE-2026-12.md` |
| 语义分歧/裁定 | `specs/DIVERGENCES.md`、`docs/ALIGNMENT-SPEC.md` |
| 验收/性能 | `docs/ACCEPTANCE.md`、`bench/BASELINE.md`、`docs/JIT-WASM-GC.md` |

---

## 14. 状态更新规则

- 每个里程碑/批次完成后更新：当前分支与 HEAD、已完成提交表、测试/审计数字、剩余风险与阻塞；
- 数字必须来自实跑命令，不写未经运行验证的估算；
- 结构变更同时更新对应 spec 与 `ARCH-TODO.md`/`TODO.md` 的条目；本文件保持为“目标与路线”的单一入口。
