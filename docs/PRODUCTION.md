# rtcl 生产就绪状态 (2026-10-07；2026-12-22 复核)

> **2026-12-22 状态（wasm 生产复核）**：对标 **Tcl 9.1.0**（oracle
> `.refer/tcl910/inst/bin/tclsh9.1`）。判定：**有条件生产可用** — 浏览器
> WASM VM 主目标可用；发布前必须固定一条 wasm release 配方并重新构建
> 产物，重跑 Node/Worker/World/crash-wasm 套件与 core/std/wasi 轨构建；
> 宿主按 §3 强制 Worker 隔离与 step/recursion 预算。2026-12-22 复核时
> native 门禁：judge 97/0、sweep 0、probes 630/0（已知差异归档
> `specs/DIVERGENCES.md`）、unit/vm 968/0、parser 34/0、unicode 5/0、
> oo 23/0、wasm cargo 测试 5/0；基线表见 `ARCH-TODO.md` §0，缺口账见
> `docs/ACCEPTANCE.md`。本文 §1、§2 的数字与“双引擎/树遍历”描述是
> 2026-10-07 历史记录；当前仅有单一字节码 VM（`RTCL_DIAG` 为同一 VM
> 的未缓存/未融合诊断形）。
>
> 本文件整理与标准 tclsh 8.6.17 的差异分析、性能定位与部署状态。
> 优化台账（含全部事故与方案）见 `bench/BASELINE.md`；架构综述见
> `ARCHITECTURE-PERF.md`。

---

## 1. 兼容性（vs tclsh 8.6.17）

### 判定方法
- **判官体系**：`judge/run.sh` — 87 个语料文件、**4072 用例全量逐字节比对**
  （stdout + 退出码 + errorInfo/errorCode）；4067 PASS + 5 FAIL（该 5 例
  为 tclsh 独立运行时的自身失败，rtcl 逐字节复现——见下"已知分歧"）。
  用例由 tclsh 8.6.17 官方测试套件机械提取（23759 个候选中提取 5701、
  过滤后保留 4072）。
- **诊断差分**：`judge/sweep.sh` — 默认 VM（缓存/融合）vs `RTCL_DIAG=1`
  同一字节码 VM 的未缓存/未融合形全探针逐字节差分，0 分歧（35 个探针文件）。
- **数字探针**：i64 极值/溢出宽化/除模语义/混合表示，与 tclsh 逐字节一致。

### 已知分歧：**0 项 rtcl 引起的语义分歧**（2026-10-07 逐 case 审计）

- **4072 case 全量审计**（tclsh 与 rtcl 各自运行全部 87 文件、逐 case
  比对 PASS/FAIL）：tclsh 8.6.17 自身 FAIL 5 例（gen_namespace-old 的
  2.3/6.10/6.13/6.16/6.19——提取语料缺少前序 case 6.12 等的跨 case
  setup 状态，tclsh 独立运行时自身失败），**rtcl 逐字节复现相同的失败
  输出——严格对齐，非 rtcl 分歧**。
- **唯一 OPEN 语义分歧**：`interp alias {} name {} target` 空解释器
  占位形式（tclsh 接受，rtcl 报 wrong # args）——低严重度，见
  `specs/DIVERGENCES.md` D-1。
- 历史记录更正：gen_namespace-old 的 5 例与 rename 遮蔽在 2026-10-03
  被记为分歧，2026-10-07 复核均已修复/证伪（见 specs/DIVERGENCES.md）。

**36 项超出标准 Tcl 的扩展**（保留判定经用户裁定）：`function`/`lambda`/
`curry`/`loop`/`ensemble`/`defer`/`json`/`ref` 等。

## 2. 性能（Linux x86_64，负载 <2.5，5 次取均值）

| 基准 | rtcl | tclsh | 比值 | 会话起点 |
|---|---|---|---|---|
| arith_loop 微 | 31ms | 47ms | **0.6×（反超）** | 5.7× |
| var_incr 微 | 28ms | 41ms | **0.6×（反超）** | 7.9× |
| string_build 微 | 6ms | 7ms | **0.8×** | — |
| dict_ops 微 | 8ms | 10ms | **0.8×** | — |
| list_ops 微 | 9ms | 10ms | 1.0× | — |
| proc_fib 微 | 11ms | 11ms | 1.0× | 9.1× |
| dloop（30 万 dict） | 281ms | 256ms | **1.05×（平价）** | 11× |
| oo_bench2（百万方法） | 518 | 402 | 1.28× | 2.9× |
| oo_bench2_vars | 770 | 445 | 1.73× | 6.2× |
| fib25 | 42 | 36 | 1.17× | 9.1× |
| fe_bench | 69 | 32 | 2.16× | 3.2× |
| build 循环 | 22 | 16 | 1.38× | ~80× |

微套件**全面持平或反超**；重型基准全部收敛至 2.3× 以内。

## 3. WASM 部署（主目标场景）

> 2026-12-22 复核：以下为当前 wasm 面；旧版 2.1MB / Node 24 项 / 旧 API
> 描述已废弃，产物尺寸以当轮 `build.sh` 输出为准。

- **构建**：`crates/rtcl-wasm/build.sh`（wasm-bindgen web 目标；
  `wasm-bindgen-cli` 必须与 `Cargo.lock` 中的 wasm-bindgen 版本精确匹配）。
  轨道：默认 `std-track`（`wasm-perf` profile → `pkg/rtcl_wasm_bg.wasm`）、
  `--size`（`wasm-size` opt-s 第二产物）、`--core`（`core` feature =
  std,io,dynmod，**不含 OO/file/json/ext** → `pkg/rtcl_wasm_bg_core.wasm`，
  红线 opt ≤3MB，build.sh 硬门禁）、`--wasi`（`wasm32-wasip1` 裸 C ABI →
  `pkg/rtcl_wasi.wasm`）、`--world`（独立 stdlib wasm 包
  `pkg/rtcl_stdlib.zip`）、`--jit`（JIT 侧模块）、`--compiler`；
  `--fast`/`--dev` 仅开发用。
- **模块面**：regexp/clock/package/encoding/json 等经 JS dynmod 或
  `spencermod.wasm` 外置；`std-track` 含 OO（运行时模块，支持
  `loadRuntimeModule("oo")` 惰性装载、`unloadRuntimeModule("oo")` 撤销）；
  `core` 无 OO，由宿主按需装载独立模块。
- **0 JS 跨界 JIT 通路**：wasm32 链接期 `--export-table`
  （`.cargo/config.toml`）+ `wasm-bindgen --keep-lld-exports` 保留
  `__indirect_function_table`；宿主用 `table.set` 把独立 JIT wasm 的导出
  函数装入 stub 槽，主 wasm 以 `call_indirect` 直调（`CAP_DIRECT_TABLE`，
  不再需要 `patch-table-export` 后处理）；`test-jit.mjs` 断言 direct-table
  协商。
- **外部依赖**：零 C 库——iconv 宽表编码与 libc 本地时区都是 native
  可选 feature（`rtcl-vm` 的 `iconv`/`clock`），wasm 构建走
  `default-features = false` 的安全子集；`puts` 经 HostConsole 落
  JS 回调。
- **部署与安全边界**：wasm 内 panic/trap 不可恢复（handle 失效），
  不受信任脚本必须在可终止的 Worker 中运行，并设置 `set_step_budget`
  与 `set_recursion_limit`（默认无 step 预算）；JIT call 进行中重入
  所有导出可变 API 均以明确 JS error 拒绝。发布前重跑 `node test.js`、
  `node test-core.js`、`node test-worker.mjs`、`node test-world.mjs`、
  `node judge/crash-wasm.mjs` 与各轨构建。
- **API**：`RtclHandle::new/exec/register_command/unregister_command/
  set_output_handler/set_fs/set_raw_strings/set_step_budget/
  set_recursion_limit/dispatch_event/resourceStats`、运行时模块 API、
  `allocWasmSlot/freeWasmSlot/registerWasmModule`（零 JS 表槽直调）、
  world snapshot/restore API 等（详见 `crates/rtcl-wasm/README.md`）；Rust
  宿主侧另有原生 `CommandFunc` 注册栈（`handle.interp()`）。
- **安全前端**：应用侧使用 `www/rtcl-client.js` + `.d.ts`（`RtclWorkerClient`）
  隐藏 `RtclHandle`：VM 只在 Worker 内，异步 RPC + 默认 30s 超时 + trap/退出
  自动丢弃并重建 Worker；不要在业务代码直接持有 wasm 导出。资源诊断走
  `resourceStats()`/`debug_snapshot().resources`（step/recursion/stack/
  tcl limit/线性内存/JIT/issues 寄存器）。WASI C ABI 同样支持多 handle、
  `rtcl_destroy`、步数/递归限制与资源快照。
- **动态模块**：统一走 `registerWasmModule` 表槽直调 ABI（`rtcl_mod_call` +
  raw guest 导入流）；旧 JS envelope（`alloc`/`rtcl_mod_exec`/`res_ptr`/
  `res_len`/`callModuleOp`）路径已删除。`spencermod.wasm`、`RtclWorld` 的
  stdlib/probe 模块与 `dynmod-side` 示例均为直调模块；`RtclWorld.create`
  必须传 `rawExports`（`__rtclRawExports()`），init 脚本直接取自包内脚本
  文件，不依赖模块命令读取。
- **no-panic 边界**：wasm JIT 的 `wasm_abi`/`wasm_host` 与 `rtcl-wasm` 宿主状态
  已去除裸 `RefCell::borrow()/borrow_mut()`：可重入 ABI（`lappend`/`set_var`/
  `incr_var`/`foreach_bind`/`drain_var_cache`/`proc_exit_frame`）走“短借用取数 →
  释放 → 调用 interp → 重借用”三段协议；宿主 `compile` 回调不再在持有
  `RUNTIME` 借用时调用；其余状态用 `try_borrow*` + 显式 fallback。
  `tools/panic-surface-audit.sh` 已接入 `tools/wasm-gate.sh`，对
  `rtcl-jit`/`rtcl-wasm` 严格门禁并报告其余待清理站点。
- **验证**：所有表示层改造（标记 Value/立即数/Cell/freelist/Fx 表）均
  通过 wasm32 check + Node 套件。

## 4. 架构要点（性能相关）

- **单一字节码 VM + 诊断模式**：全部执行走 ByteCode VM；`RTCL_DIAG=1` 为诊断运行形（禁缓存/融合，同一 VM），
  差分门槛保证互换一致
- **Value**：8 字节标记字 — i63 立即整数（算术/比较零分配零引用计数）+
  堆箱（freelist 回收，COW）
- **调用链**：解析令牌缓存（免 dispatch 链）、帧池、常量池身份缓存、
  参数头缓存 + args 向量池
- **哈希**：解释器侧全部 unkeyed Fx（~2ns/probe）
- **proc 调用开销已反超 tclsh**（0.52×，分解实测）

## 5. 剩余优化路线（已存档，非阻塞）

| 项 | 预期 | 状态 |
|---|---|---|
| foreach 路由对齐 | dloop/fe 的 foreach 体开销 ~20% | framed 双模式已落（G24）；路由对齐待做 |
| 指针稳定存储 | vars/oo 链接变量哈希链清零 | VarMap newtype 方案已存档 |
| 直接线程化调度 | per-op 税 ~20ns→7ns | 重写级，需 perf 制导 |

## 6. 运维注意

- `kernel.perf_event_paranoid` 需 ≤1 才能 perf 制导（`sudo sysctl
  kernel.perf_event_paranoid=-1`）
- 基准脚本在 `bench/scripts/`（勿放 /tmp — 会话间被清过一次）
- 门槛纪律：judge 87/87 + sweep 0 + tests 1143/0 三门全绿才可提交
