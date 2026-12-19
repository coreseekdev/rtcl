# 运行时扩展模块与动态服务架构（设计记录，待架构合并后实施）

> 状态：**已实施（native 后端与核心动态服务/模块装载器）；wasm 外部包第二阶段**。
> Phase 4 过渡原型（`6dfa64bc` 的 `ObjectSystem` 钩子 + `oo` feature）已在合并后
> 的 master 上按本文替换为 `runtime_modules` + `extensions::ExtensionHooks` +
> 动态服务注册表 + 独立 `crates/rtcl-oo`；CLI 宿主注册并按需装载 `oo`。
> 实施记录见文末「7. 实施结果」。

## 1. 目标与不变量

1. **核心解释器不含对象系统子系统**：`rtcl-vm` 中没有
   `interp/object_system.rs`、没有 `ObjectSystem` trait / `ObjectState` /
   `NoObjectSystem`、没有 `oo` Cargo feature、没有 `commands::oo`、没有
   `oo::*` 类型或命令。未装载模块时，核心既不分配 OO 状态，也不携带 OO
   代码体积。
2. **TclOO 是运行时可选外部模块**：独立 artifact（独立 crate / wasm 模块 /
   `rtcl-package` 包，`module_id=oo`，`kind=module`），由宿主按需装载；
   装载后创建自己的类/对象/方法/活跃方法帧状态，注册命令、扩展点与服务；
   卸载后全部撤销，缺失时核心扩展点安全 no-op。
3. **解释器服务 ABI 动态化**：核心不定义编译期固定的 OO host trait 或
   `rtcl_host_*` 函数清单。核心/宿主提供**动态 service registry**
   （命名服务 + 版本/能力描述 + 动态调用入口），模块装载时按名协商所需
   服务（解释器服务对其他模块也可用）；服务可运行时注册、替换、卸载。
   native 与 wasm 走同一动态契约；未装载模块时不暴露任何模块侧 ABI。
4. **热路径零额外开销**：所有扩展点默认空（`None`/空钩子表），核心代码
   只做一次“是否有扩展处理器”的分支；不引入 vtable 间接或 OO 语义分支。

## 2. 核心通用层（无任何 OO 语义）

### 2.1 `runtime_modules`：模块装载器

每解释器持有模块注册表与装载状态（宿主/内置模块目录可在解释器创建时
注册定义，但不自动安装）：

- `RuntimeModuleDef { name, install: fn(&mut Interp) -> Result<(), String>,
  uninstall: Option<fn(&mut Interp)>, requires: Vec<ServiceReq> }`
- `register_runtime_module(def)`：只登记，不执行。
- `load_runtime_module(name)`：幂等；按需调用 `install`，建立模块状态槽，
  记录 loaded；失败回滚已注册的钩子/命令/服务。
- `unload_runtime_module(name)`：调用 `uninstall`/自动摘除该模块注册的
  全部命令、扩展点处理器、动态服务、模块状态槽；支持依赖检查。
- `loaded_runtime_modules` / `runtime_module_loaded`。
- 装载触发方式：
  - 显式：Tcl `load <name>` / `::rtcl::module load <name>`；
  - Tcl 包：`package require TclOO` / `package require oo`；
  - 惰性按需：宿主可设置 `autoload` 映射（如 `oo::*`、`info class|object`
    首次访问触发装载）；无法同步完成的外部模块（wasm 异步实例化）由宿主
    预先 stage 或返回明确的“模块未加载”错误。
- 子解释器/树：模块装载状态与实例状态按“树继承/按需复制”规则处理（见
  §2.4）；`fork_child` 不重放模块安装脚本，而是复用模块 blueprint/state
  共享策略（由模块声明）。

### 2.2 `extension_hooks`：通用扩展点表

核心只定义**通用解释器扩展点**，名称与类型不出现 `oo`/`object` 字样；
处理器由运行时模块动态安装（默认为空）。建议最小扩展点集合：

- **namespace**：
  - `namespace_classify(ns) -> enum { Normal, Virtual, DelegateParent }`
  - `namespace_inserted(ns)` / `namespace_deleted(ns)`（生命周期通知）
  - `namespace_children_override(ns, existing) -> Option<Vec<String>>`
  - `namespace_has_delegate_child(ns) -> bool`
- **command lookup / lifecycle**：
  - `virtual_command_resolve(call_name) -> Option<VirtualCommand>`
    （虚拟命令名解析 + handler；`my`/`myclass` 等由模块提供）
  - `command_kind_hook(key) -> Option<CommandKindTag>`（对象命令分类/usage/
    help/category 查询）
  - `command_renamed(old_key, new_key)` / `command_deleted(key)`
  - `pre_command_rename(name)`（虚拟命令物质化钩子）
  - `hidden_command_filter(key) -> bool`
  - `command_injection_after_rename(old, new)`
- **frame / error / info**：
  - `frame_extra_keys(frame_index) -> Option<Vec<(String,String)>>`
  - `error_frame_tag(interp) -> Option<String>`
  - `frame_context_live() -> bool`
  - `define_body_active_at(frame_len) -> bool`
  - `info_subcommand(name, args) -> Option<Result<Value>>`（`info` 未识别
    子命令扩展；未装载模块时 `info class/object` 不存在）
  - `namespace_subcommand(name, args) -> Option<Result<Value>>`（如需要）
- **command / coroutine context**：
  - `coroutine_context_take() -> Box<dyn Any>` /
    `coroutine_context_restore(state)`（模块自持不透明上下文，随帧链冻结/
    恢复；core 不理解内容）
  - `call_busy_for_yield() -> bool`（模块声明当前是否不可挂起，如属性配置）
  - `next_frame_active_at(frame_depth) -> bool`
- **bytecode / introspection**：
  - `bytecode_lookup_class`/`object`/`method_body`/`ctor_dtor_body` 等以
    `bytecode_inspect(kind, args) -> Option<Result<Value>>` 泛化，或经
    `info_subcommand` 扩展点处理，避免核心出现 OO 专用函数。
- 每个扩展点保存 `Option<fn...>`/注册表项；安装/卸载由 `ExtensionHooks`
  的 slot 完成；模块卸载时自动清空该模块占用的 slot。

### 2.3 `service_registry`：动态服务 ABI

核心/宿主维护命名服务表，条目至少包含：

```
ServiceEntry {
  name: String,
  abi_version: u32,
  capabilities: Vec<String>,
  call: ServiceCall,   // native: Rc<dyn Fn(&mut Interp, &[Value]) -> Result<Value>>
                       // wasm: dispatcher(op_id/name, payload) 经单一 host_call
}
```

- 核心只提供**通用注册/查找/调用/注销** API：
  `register_service` / `service_capabilities` / `call_service(name, payload)` /
  `unregister_service`；不硬编码具体服务列表。
- 模块 `install` 时通过 `lookup_service`/`call_service` 动态协商并绑定所需
  能力（命令/命名空间/变量/proc/帧/eval/error/info/协程等核心服务，以及
  其他模块提供的服务）；版本不满足/缺失时明确失败并回滚安装。
- 模块可注册自己的服务（如 `oo.lookup_class`、`oo.frame_info` 等），其他
  模块通过同一 dynamic registry 使用。
- **wasm 外部模块**：只要求一个通用导入 `host_call(op_ptr, args)`（动态
  分发表，不导出固定一组 host 函数）；宿主 JS 将调用转发到引擎的通用
  service dispatcher；模块在加载时查询服务表/能力，按需保留函数句柄。
  包格式沿用 `rtcl-package v1`（独立 wasm 变体 release/debug + manifest +
  脚本表），可在 `RtclWorld` 中按需装载/epoch 热替换。native 模块用同一
  逻辑服务名/协议，经函数指针表或动态库桥接（后续决定装载后端）。
- 服务调用的失效/卸载：卸载模块时撤销其注册的服务与引用计数；在飞调用
  按现有 epoch/call token 机制完成或拒绝。

### 2.4 模块状态、子解释器与快照

- 模块状态存放在解释器的**不透明模块槽**（按 module_id/type keyed
  `Box<dyn Any>`，核心不知道类型）；模块自己负责状态结构。
- 子解释器（`fork_child`）：装载状态/蓝图的共享由模块定义，默认：
  - 不可变模板/计数器（如 TclOO `::oo::ObjN` `ns_counter`）通过模块共享
    service 传递；
  - 可变类/对象/方法表默认 child-local（与当前语义一致），或由模块声明
    的 blueprint 复制策略；
  - 模块装载状态继承由宿主声明（默认继承 loaded 标记但不复制用户对象）。
- world snapshot：模块状态不自动进入现有 Tcl 变量/proc delta；模块可
  注册 `migrate/snapshot` 扩展服务自行序列化（现有 OO 边界记录在
  `specs/WASM-WORLD-2026-12.md` 已知边界中对齐）。

## 3. TclOO 外部模块（`rtcl-oo`）

- 独立 workspace crate `crates/rtcl-oo`（或独立 workspace，视构建合并结果）
  依赖 `rtcl-vm` 的**公开动态服务/扩展注册 API**，包含现有
  `commands/oo/{model,dispatch,lifecycle,resolve,defwords,info,mod}.rs` 的
  状态与算法；状态结构、类/对象/方法表、活跃方法栈全部归模块所有。
- 装载（`install(interp)`）：
  1. 注册动态服务（可选：类/方法查询等）；
  2. 创建模块状态槽（OoState，含共享 `ns_counter`）；
  3. 通过服务 API/核心公共 API 创建 `::oo` 命名空间/引导类/对象与命令；
  4. 安装通用扩展点处理器（namespace / command / frame / coroutine /
     info / bytecode）；
  5. 注册 `package provide TclOO/tcl::oo`（或由宿主包装）。
- 卸载：撤销命令/命名空间、清空扩展点、注销服务、释放状态；未装载时
  `oo::*` 不存在，`info class/object` 不存在，核心所有扩展点 no-op。
- 打包：独立 `rtcl-package v1` zip（`module_id=oo`、`module_abi=1`、
  release/debug wasm 变体、调试信息/源码脚本、manifest 命令表）；通过
  `rtcl-world`/JS `RtclWorld` 按需 stage/commit/load，支持 epoch 热替换；
  也可作为 native 可装载模块（与合并后的架构重构统一装载后端）。
- 触发加载：默认宿主可在启动后按需加载（`package require TclOO`/
  `load oo`/首次 `oo::` 访问 via 宿主 autoload 表）；是否默认加载由宿主
  策略决定，核心启动不强制。

## 4. 实施顺序（与另一 agent 架构合并后）

1. **合并对齐**：合入另一 agent 架构重构；把本文模块装载器/扩展点/服务
   契约映射到合并后的 `Interp` 内核/服务层/宿主层，避免重复模块系统。
2. **核心通用层**：落地 `runtime_modules` + `extension_hooks` +
   `service_registry`；删除 `interp/object_system.rs` 与 `oo` feature；
   把现有核心调用点改为通用扩展点（默认全空），保持无模块时核心可编译
   并运行基础 Tcl。
3. **TclOO 外迁**：抽 `rtcl-oo` crate，状态/命令/钩子全部迁出；提供
   install/uninstall 与动态服务；实现 `package require TclOO`/`load oo`/
   autoload 触发；core 无 OO 符号/命令/状态。
4. **外部 artifact / wasm**：构建 `oo` rtcl-package（release/debug wasm、
   manifest、脚本），接入 world 按需加载/epoch 热替换与动态 `host_call`
   service dispatcher；native 装载后端与统一模块加载器对齐。
5. **验证与回退**：无 OO 核心体积/符号/命令检查；装载后 TclOO 语料全绿；
   未装载/卸载/缺模块时扩展点安全降级；子解释器、world snapshot/fork、
   热替换、调试变体回归；与合并后架构的门禁共同通过。

## 5. 验证标准（完成时必须满足）

- 未装载 `oo`：核心二进制/wasm 无 `commands::oo` 代码、无 `::oo::*` 命令、
  `info class/object` 不存在、无 OO 状态分配、无 `object_system` 命名符号。
- 装载 `oo`（native/wasm 包）后：现有 TclOO 行为/错误帧/`info`/协程 OO
  语境/热替换全部恢复，OO 单元与 judge 语料通过。
- 动态服务：未注册服务返回明确错误；服务注册/替换/注销、版本协商、
  模块卸载清理、在飞调用处理有单测/集成测试。
- 模块生命周期：重复 load 幂等、失败回滚、卸载后重装、子解释器继承、
  fork/world snapshot 策略符合模块声明。
- 体积对比使用同 features/同管线（wasm release + wasm-bindgen +
  wasm-opt），记录无 OO 核心与加载 OO 包后的增量。

## 6. 与现有 Phase 4 提交的关系

- `6dfa64bc`（`ObjectSystem` 钩子 + `oo` feature）仅作为钩子边界和回归
  对照参考；最终实施会移除 `object_system.rs`/`oo` feature，改由本文的
  通用扩展点 + 外部模块替代。
- 基础装载器/动态服务若与合并后架构冲突，优先服从合并后的运行时服务
  层设计；现有 Phase 4 的 OO 行为测试作为迁移回归基线。


## 7. 实施结果（2026-12 实施）

- **核心无 OO**：删除 `interp/object_system.rs`、`commands/oo/`、`oo` Cargo feature、
  `Interp.oo` 字段与 TclOO 内建包条目；核心默认全部扩展钩子为 `None`，`info`
  词表不含 `class`/`object`，`::oo` 命名空间与对象/类命令均由模块装载后创建。
- **通用模块装载器**：`interp/runtime_modules.rs` 提供 `RuntimeModuleDef`、
  `RuntimeModuleState`、`register/load/unload_runtime_module`、`module_states`
  不透明槽、`shared_data` 树共享数据、`package_provider`/`ensure_package_module`
  （`package require TclOO|tcl::oo` 触发，`oo` 为非枚举包别名）、
  `::rtcl::module load|unload|list|loaded|services` 命令、通用 `AutoloadTrigger`
  （`CommandPrefix`/`InfoSubcommand`）首次访问自动装载，以及安装期经
  `register_command*` 注册命令的模块归属追踪（卸载/失败回滚自动摘除）。
- **动态服务注册表**：`ServiceDescriptor`/`ServiceRequirement`/`ServiceHandler`，
  支持 `register/unregister/call/list/capabilities`、ABI 版本协商、提供者归属
  检查（卸载仍被依赖的模块被拒绝）、安装失败回滚、在飞调用持有克隆 handler。
- **通用扩展点**：`interp/extensions.rs` 的 `ExtensionHooks` 覆盖 namespace /
  command / rename / frame / error / info（含 `info_subcommands` 词表补充，
  装载 OO 后 `info com` 歧义清单恢复 class/object）/ coroutine / bytecode
  全部原 OO 耦合点；钩子按模块归属叠加（`overlay_from`），卸载只撤销该模块槽位。
- **TclOO 外置模块**：`crates/rtcl-oo` 拥有全部 OoState、模型、命令与钩子实现；
  `install` 先挂钩子再建状态/命名空间/命令（启动期 `::oo::*` 子命名空间全部
  入册）、注册 `oo.info` 动态服务与 `TclOO`/`tcl::oo` 包（另登记非枚举别名
  `oo → TclOO`）；`uninstall` 撤销全部命令（Object facet + `::oo::*`/`::tcl::oo::*` 内建 +
  materialized 虚拟命令 + link 别名）、`::oo::*` 命名空间树、全局变量、包条目、
  服务、模块状态；卸载后可经 `load oo` 或 `package require TclOO` 重装。
- **回归测试**：`rtcl-vm` 949 lib 用例（无 OO 核心默认面）+ `rtcl-oo` 20 用例
  （原 10 项 OO 语料 + 模块安装/卸载/重装、`package require`、`load oo`、
  autoload、子解释器 fork 继承与共享计数器、OO 双面探针）；模块装载器单测覆盖
  依赖拒绝/ABI 不匹配/失败回滚/钩子归属清理/在飞服务注销。
- **WASM 单一扩展机制（合并）**：删除独立的 `Interp.dyn_modules` 表与
  `DynModule` 状态；JS/宿主命令模块经 `runtime_modules::RuntimeModuleCommands`
  （完整命令名 + dispatch words，统一列表词协议 `{*}$args`）通过统一的
  `register_runtime_module` 注册进同一 `RuntimeModuleState`，
  由同一 `load/unload`、`::rtcl::module`、依赖/状态/服务生命周期管理。
  JS 宿主统一入口为 `registerRuntimeModule` / `unregisterRuntimeModule` /
  `loadRuntimeModule` / `unloadRuntimeModule` / `runtimeModules`（原
  `register_module`/`unregister_module` 兼容前端已删除）；`RtclWorld` 的 wasm
  envelope 包命令经 `registerRuntimeModule` + `loadRuntimeModule`（不再走独立
  `register_command` 旁路），world 模块因此
  出现在同一 runtime-module 注册表（`::rtcl::module loaded`）中，同时保留
  `RtclWorld` 自身 epoch/热替换编排。
- **纯 ByteCodeUnit 运行时模块（2026-12-19）**：新增
  `RuntimeModuleRegistration::Bytecode(RuntimeModuleBytecode)`：模块 payload =
  `(unit 表, init 单元序, uninstall 单元序)`；load 把 units 注册进模块字节码表并
  在同一 VM 直接执行 init 单元，unload 先执行卸载单元再由核心清 owner 单元/
  服务/命令；安装期经统一 `note_new_command` 追踪脚本创建的 proc/alias/
  ensemble/内建命令，卸载/失败回滚自动摘除（无需 Rust 回调或 `host_call`）。
  `ui/http/log/rules` 四个嵌入式命令层由构建期编译为 `*.rtbc` 装载/卸载单元，
  `load_ui/load_http/load_log/load_rules` 及 `load <name>`/`loadRuntimeModule(name)`
  全部走该模块生命周期（可按名懒注册/动态装载/卸载重装；无运行期
  eval/compile）。generic lifecycle 与内置模块测试见 `rtcl-vm` 967 用例。
- **wasm 面**：`core` wasm 不编译 `rtcl-oo`（`test-core.js` 断言
  `oo::class`/`info class`/`::oo` 不存在）；std-track 的 `rtcl-oo` 启用
  `unload` 但**只 register、不 eager load**——`RtclHandle` 初始不带 `::oo`，
  通过 `loadRuntimeModule("oo")` / Tcl `::rtcl::module load oo` / `load oo` /
  `package require TclOO`，或首个 `oo::*`/`info class|object` 触发 autoload
  动态增加；`unloadRuntimeModule("oo")` 完整撤销 OO 命令/命名空间/服务/状态，
  可再次装载（`crates/rtcl-wasm/test.js` 43 项 + Rust host 单元测试钉形；
  `core,oo` 组合亦可编译，自定义最小 wasm 宿主可按需增加该特性）。
  JS/wasm 侧的扩展服务桥（原 `registerDynamicService`/
  `unregisterDynamicService`/`dynamicServices`/`callDynamicService`）已整体
  删除；宿主扩展面收敛为纯 ByteCodeUnit 运行时模块 + 命令表模块。旧
  `load_ui/load_http/load_log/load_rules` 词表层装载接口亦删除，调用方统一
  走 `load_runtime_module("ui"|"http"|"log"|"rules")`/`::rtcl::module load`。
  `crates/rtcl-oo` 以最小特性集（`std,io,file,package,dynmod`，
  `default-features=false`）可独立编译到 `wasm32-unknown-unknown`。独立
  `rtcl-package` wasm envelope 形态的 `oo` 包仍为后续交付项；native 后端
  （CLI/宿主内嵌 `rtcl-oo`）已完整可用。

## 8. 体积记录（wasm32 wasm-perf + wasm-bindgen + wasm-opt -Oz）

| 产物 | raw wasm | wasm-opt -Oz | gzip | OO 状态 |
|---|---:|---:|---:|---|
| `rtcl_wasm_bg.wasm`（std-track，OO/命令层模块可动态装载） | 4,410,525 B | 3,447,108 B | 1,374,989 B | 编译链接、按需 load/autoload/unload |
| `rtcl_wasm_bg_core.wasm`（core，无 OO） | 3,312,030 B | 2,510,596 B | 1,032,908 B | 无 OO 符号/命令/状态；含通用字节码模块装载器/内嵌命令层单元 |

尺寸均低于 3,540,753 B 的 opt 基线；`cargo check -p rtcl-wasm
--no-default-features --features core,oo --target wasm32-unknown-unknown`
通过（可选 OO 运行时模块与 core 组合）。
