# 独立可选 Tcl → wasm 编译器模块（towasm wasm module）

> 分支：`feat/wasm-world`，目标：把 `tcl -> wasm module` 编译路径做成
> **独立于引擎/stdlib/其它模块的可选 wasm 模块**交付，体积严格受限，
> 并让 wasm 内编译器独立走通（不依赖 native `towasm` CLI 或引擎模块）。
> 参考 `/home/nzinfo/src.wasm`：
> - **clever-wasm**（`dist/clever_wasm.wasm`：零导入、自包含 wasm 模块，
>   不与宿主共享隐式依赖；本项目编译器模块同样零 imports、无
>   wasm-bindgen，数值 ABI 边界自包含）；
> - **MoonBit compiler**（小 pass 串联 + `Core_DCE` 消除死代码/死依赖；
>   本项目给 `rtcl-jit` 拆出 `aot-core` feature，把 native-only 的
>   `wasmparser` 校验/清单解析从 wasm 模块可达依赖里 DCE 掉，LTO +
>   wasm-opt -Oz 只保留编译器可达代码）；
> - **WNJR**（streamable/最小化编译管线思路；本项目 `compile_raw` 只
>   返回字节 + 紧凑元数据，不把 L2/L3/执行态元数据带出/保留在模块 API）；
> - **unkernel / wasm-micro-runtime**（独立模块边界、可选模块装载与
>   package/ABI 隔离；本项目复用 world 的 `rtcl_module_abi` 数值 envelope
>   ABI 与 `rtcl-package v1` 可选模块包）；
> - **wasmtime / WNJR / WAMR**（编译轨与运行轨分离；发布轨仍由 Binaryen
>   -Oz 二次压缩，前一提交的 engine `--fast` 跳过 Binaryen 只属引擎迭代，
>   不影响本模块：编译器模块构建强制 `wasm-opt -Oz` 且体积超预算即失败）。

## 1. 架构

### 1.1 独立 crate / workspace

`crates/rtcl-compiler-module` 是独立 Cargo workspace（与
`rtcl-stdlib-module`、`rtcl-regexp-spencer-side` 同型）：

```
crates/rtcl-compiler-module/
  Cargo.toml          crate-type=cdylib, 仅依赖 rtcl-jit/aot-core
  build.sh            独立目标 flags + wasm-opt -Oz + 体积预算门 + 打包
  src/lib.rs          数值 envelope ABI + ops(version/compile/compile-b64)
  js/compiler.js      no-Node-dependency 浏览器/Node 加载器
  pack.mjs            确定性 stored-zip 可选模块包（rtcl-package v1）
  test.mjs            Node 断言（ABI/零 imports/4 units/debug/错误/金哈希）
```

`rtcl-jit` 新增 feature 分层：

| feature | 依赖 | 用途 |
|---|---|---|
| `aot-core` | `rtcl-parser`（→ `rtcl-ir`）+ 既有 `wasm-encoder`/`rustc-hash` | 编译器模块：`aot::compile_raw` 产出字节 + 紧凑 manifest；**不链接 wasmparser/验证器** |
| `aot` | `aot-core` + `wasmparser` | native `towasm` CLI / `aot.rs` 既有完整校验 + imports/exports 清单（行为不变） |

> 注意：`rtcl-jit` 默认 lib 本身不含 `rtcl-core`/`rtcl-vm`/`wasmi`/`wasmtime`
> （这些仅在 `jit-exec`/`jit-native`/`wasm-host` feature 下），所以编译器
> 模块只链接 Tcl parser/IR + emitter，和引擎解释器/运行态完全分开。

### 1.2 数值 ABI（共享 world module envelope）

无 wasm-bindgen，导出纯数值 C ABI（`docs/MODULARIZATION.md` §3 五函数
模式 + 版本面）：

```
rtcl_module_abi() -> i32 = 1      (world module envelope ABI v1)
rtcl_compiler_abi() -> i32 = 1    (compiler ops API v1)
alloc(len: u32) -> *mut u8        (输入缓冲；上限 16 MiB)
rtcl_mod_exec(in_ptr, in_len) -> i32  (固定 0；失败走 tag-1 envelope)
res_ptr() -> *const u8
res_len() -> u32
memory                            (wasm 线性内存)
```

输入/输出 envelope（LE u32）：`nwords | (len + UTF-8 bytes)*` →
`tag(0=ok,1=error) | n | records...`；错误 = `[code, message]`，不 trap
（与 JIT ABI v2.1 / spencermod 同哲学）。

Ops：

- `version` → 文本记录（`rtcl-towasm 1 / artifact_abi=0x00020001 / units=...`）。
- `compile <unit> <name> <flags> <source>` → `[wasm_bytes, manifest_text]`；
  `unit ∈ script|fn|module|app`；`flags` 支持 `debug`（发射 `name` +
  `rtcl.debug`）；`name` 空时 script→`script`、module→`module`、app→`app`、
  fn→首个 proc。
- `compile-b64 ...` → 同输入，`[base64(wasm), manifest]` 文本记录（给
  world Tcl 命令代理的 UTF-8 record 面用）。

`git` 影响面：

- `crates/rtcl-jit/Cargo.toml` / `src/lib.rs`：feature 拆分。
- `crates/rtcl-jit/src/aot.rs`：core 编译 helpers（extract/parse/fn/module/
  app/script）+ `RawArtifact`/`compile_raw`；原 `aot` 公共函数逐字保留
  （走 core + wasmparser `validate_and_wrap`/`build_manifest`）。
- `crates/rtcl-jit/src/pass/assemble.rs`：`script` 单测模块的
  `debug_info` 补上 `name` + `rtcl.debug` custom sections（此前只有
  `fn|module|app` bundle 路径有 debug 段；现在 `--debug`/`compile debug`
  对四 unit 一致）。
- `crates/rtcl-jit/src/bundle.rs`：debug 文本 helper（`debug_escape`/
  `line_range`/`push_debug_sites`/`encode_name_function_subsection`）
  提升为 `pub(crate)` 并新增 `build_script_debug_text` 供 `assemble` 复用。

### 1.3 JS 加载器与可选模块包

- `js/compiler.js`：零 Node-only import；`loadCompilerModule(source)` 接受
  `Uint8Array/ArrayBuffer`、`URL/string/Request`、`Response`、
  `WebAssembly.Module/Instance`；`TowasmCompiler` 校验 `rtcl_module_abi`
  与必需导出；方法 `compile` / `compileScript` / `compileFn` /
  `compileModule` / `compileApp` / `compileToModule` / `compileBase64`；
  返回值 `{bytes, manifest, unit, name}`；错误带 `err.moduleCode`
  （`EPARSE`/`EEMIT`/`EUSAGE`/`EINTERNAL`）。
- `pack.mjs` + `build.sh` 产出确定性 stored-zip 可选模块包
  `pkg/rtcl_compiler.zip`：`kind=module`、`module_id=compiler`、
  `module_abi=1`、`engine_abi=0x00020000`、文件 `compiler.wasm`、
  命令代理 `compiler::version`/`compiler::compile` 与
  `towasm::version`/`towasm::compile`（后两者映射 compile-b64），
  `meta generator rtcl-compiler-module`。`rtcl-pkg verify` 通过。
  包可被 world 作为可选模块安装/热替换（同 stdlib/probe 机制），
  也可直接由 JS 加载 `.wasm` 使用。

### 1.4 独立构建与体积门

`crates/rtcl-compiler-module/build.sh`：

- 独立设置 `CARGO_ENCODED_RUSTFLAGS`（`+bulk-memory,+nontrapping-fptoint,
  +sign-ext,+simd128`），不继承引擎 workspace 的
  `--export-table` / `-zstack-size=589824`；产物只导出必需函数与 memory
  （不导出 `__indirect_function_table`）。
- Cargo release profile：`opt-level="z"`、`lto=true`、
  `codegen-units=1`、`panic="abort"`、`strip=true`。
- 强制 Binaryen：`wasm-opt -Oz --all-features`（缺 wasm-opt 直接报错；
  不存在 `--fast` 跳过 Binaryen 的路径）。
- **严格体积预算**：默认 `RTCL_COMPILER_BUDGET_BYTES=400000`，超限退出 1
  （仅实验可显式覆盖）。
- 输出 `pkg/rtcl_compiler.wasm` 与 `pkg/rtcl_compiler.zip`；
  `crates/rtcl-wasm/build.sh --compiler` 只是把独立轨产物复制到
  `crates/rtcl-wasm/pkg/` 便于统一交付。

## 2. 实测（Node v22.23.2，x86_64 Linux）

### 2.1 体积（核心约束）

| 构建变体 | raw | wasm-opt -Oz | gzip |
|---|---:|---:|---:|
| 完整 `aot`（含 wasmparser 校验 + imports/exports manifest；对照） | 965,184 B | 817,499 B | — |
| **独立编译器模块（`aot-core`，本次交付）** | 356,576 B | **300,720 B** | **128,978 B** |

- 与全量 `aot` 编译器对照：**−63.2%**（2.72× smaller）；`aot-core` 去掉
  wasmparser 的验证/字节解析后由 LTO + gc-sections + wasm-opt -Oz 做
  依赖级 DCE。内部 L1/L2/L3 verifier pass 在 native 与 wasm 编译器模块
  中均保留执行（不跳过编译期自检）。
- 体积预算 400,000 B（实际 300,720 B，余量 ~25%；用户裁定放开自检相关体积）；`imports=0`；
  导出：`memory, alloc, res_len, res_ptr, rtcl_compiler_abi,
  rtcl_mod_exec, rtcl_module_abi`。

### 2.2 编译延迟与产物

`node bench/scripts/compiler_perf.mjs`（同机共享负载，中位数）：

| workload | unit | first wall ms | warm wall ms | emitted wasm B |
|---|---|---:|---:|---:|
| `script_loop`（100 迭代循环） | script | 11.40 | 0.33 | 2,101 |
| `fn_fib`（递归 fib） | fn | 2.79 | 0.42 | 4,481 |
| `module_math`（namespace 两 proc） | module | 1.37 | 0.60 | 6,682 |
| `app_demo`（顶层 + add proc） | app | 0.40 | 0.21 | 2,760 |

（first 含首次惰性 V8 编译/实例化成本；warm 为稳态模块内编译；
所有输出通过 `WebAssembly.validate`。）

### 2.3 “走通”证据

1. **字节等价**：`test.mjs` 内嵌金哈希断言 wasm 编译器模块输出与 native
   `rtcl-jit::aot::compile_raw` 完全一致（FNV-1a 64）：
   - script `set __tw_probe [expr {6 * 7}]` → `5374adf17365888c`（945 B）
   - fn `proc add {a b} { expr {$a + $b} }` → `080bb5f6e7730500`（2,450 B）
   - app（add + `[add 20 22]`）→ `4790401c873feffc`（2,928 B）
2. **可执行**：`crates/rtcl-jit/tests/towasm_roundtrip.rs::
   raw_compile_path_is_byte_identical_and_executable` 用 native `aot-core`
   产出同一份字节（同样金哈希），在 **wasmi 与 wasmtime** 上执行并断言
   `__tw_probe == 42`（8/8 tests pass）。即 wasm 内编译器产物 = 被测可执行
   产物字节。
3. **调试变体**：`compile(..., {debug:true})` 对 script/fn/module/app 均
   发射 `rtcl.debug`（及 bundle 路径 `name`）custom section；
   `rustc` release + NameSection 校验见 `test.mjs`。
4. **错误可携带**：非法 Tcl → `EPARSE`，未知 unit/flag → `EUSAGE`，
   missing fn → 错误消息；模块在错误后仍可继续编译。
5. **可选模块包**：`rtcl-pkg verify pkg/rtcl_compiler.zip` OK
   （module_id=compiler，wasm size/crc/fnv 全匹配，命令表 4 项）；并在
   `RtclWorld.create` 后 `installModule(rtcl_compiler.zip)` 成功，
   `towasm::version` 返回身份串、`towasm::compile script ...` 返回的
   base64 解码为 945 B 且 `WebAssembly.validate` 通过。
6. **构建轨**：`cd crates/rtcl-compiler-module && ./build.sh` 与
   `cd crates/rtcl-wasm && ./build.sh --world --compiler` 均成功；
   `test.mjs` 44/44、`towasm_roundtrip` 8/8、`rtcl-jit --features aot
   --lib` 13/13。

## 3. 复跑

```bash
# 独立构建（不经过 engine workspace）
cd crates/rtcl-compiler-module && ./build.sh
node test.mjs
node ../../bench/scripts/compiler_perf.mjs
# 包校验（native 工具已构建时）
../../target/debug/rtcl-pkg verify pkg/rtcl_compiler.zip

# 统一交付轨（可选）
cd ../rtcl-wasm && ./build.sh --compiler

# native aot/raw 字节等价 + wasmi/wasmtime 执行
cd ../.. && cargo test -p rtcl-jit --features "aot,jit-exec,jit-native" \
    --test towasm_roundtrip -- --nocapture
```

## 4. 边界

- 模块内**不链接** wasmparser：非法 Tcl/不支持的 op 走 `compile_raw`
  错误（EPARSE/EEMIT）；生成的 wasm 字节由宿主 `WebAssembly.validate` /
  `new WebAssembly.Module` 校验（`compileToModule` 已做），native `towasm`
  仍保留完整 wasmparser 校验与 imports/exports 清单。
- 生成产物遵循 ABI v2.1，执行需要 ABI v2.1 宿主（`rtcl-wasm --features jit`
  的 wasm-host 桥 / wasmi / wasmtime 驱动）；本模块只负责编译产物，
  不携带执行引擎或解释器。
- 单线程/单会话 envelope（同其它 side module 约定，JS 宿主串行调用）。

## 5. 单一构造入口（2026-12-20）

所有 `.wasm` 产物只有两条段编排入口，且共享同一发射核心：

- 单单元：`emit::compile` → `pass::run` → `assemble::run`；
- 多单元：`bundle::compile_fn/module/app` → `bundle::compile_bundle`
  → `assemble::{build_types,build_imports,emit_unit_bodies,finish_module}`。

`rtcl-compiler-module` 经 `rtcl_jit::aot::compile_raw` 走上述入口
（`script` → 单单元；`fn|module|app` → bundle），**没有独立发射器**。
`emit_unit_bodies` 是唯一的 L3→wasm 函数体发射点。

回归证明：`crates/rtcl-jit/src/bundle.rs` 的
`single_unit_and_bundle_share_function_bodies` 对同一 unit 比较两条路径
产物的 code 段函数体字节，必须逐字节相等。新增第三条段编排路径即
视为违反本契约。
