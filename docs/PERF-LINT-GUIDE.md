# rtcl 高性能 Rust Lint 机制与工程规范

本文档定义 `rtcl` 的高性能 Rust 静态约束体系，目标是在编译期与门禁期拦截低内存效率的数据结构与反模式（例如 `Rc<str>`、`Rc<Vec<T>>`、`Rc<RefCell<T>>`、散落堆对象集合、小对象堆化、`Box::leak` 永不释放、默认 SipHash、热结构体未按 Cache Line 对齐等）。

---

## 1. Crate 分级

| 级别 | 涵盖 Crate | 规则要求 |
|---|---|---|
| **Strict（严格）** | `rtcl-vm`, `rtcl-ir`, `rtcl-parser`, `rtcl-core`, `rtcl-regexp-spencer`, `rtcl-unicode`, `rtcl-native`, `rtcl-perf-guard` | 全部 L1/L2/L3 规则生效；默认禁止 `Rc`/`Arc`/`RefCell`/`std::collections::{HashMap,HashSet,LinkedList}`/`Box::leak`/`std::env::var`，例外必须显式 `#[expect(..., reason = "...")]` |
| **Relaxed（宽松）** | `rtcl-cli`, `rtcl-expect`, `rtcl-data`, `rtcl-wasm`, `rtcl-jit`, `rtcl-towasm`, `rtcl-tk-*` | 仍禁 `clippy::perf`、`Box::leak`/`Vec::leak`/`String::leak`、`LinkedList`、`Rc<str>`、`Rc<Vec<T>>`、`Box<Vec<T>>`；放行边界层 `std::env::var` 与非热路径 `HashMap`/`Rc`/`Arc` |

---

## 2. 四层防线总览

### L1：原生 Clippy（`Cargo.toml` `[workspace.lints.clippy]` + `tools/rtcl-lint/config/{strict,relaxed}/clippy.toml`）
- **一刀切禁 `Rc`/`Arc`/`RefCell`/`SipHash`/`LinkedList`**（方案 2）：从 `rustc` 类型解析层封死，即使经过 `type Alias = Rc<str>` 或跨模块重导出也无法逃逸。合法的只读大对象共享（如 `Rc<ByteCode>`、`Rc<BigInt>`）必须写明：
  ```rust
  #[expect(clippy::disallowed_types, reason = "shared read-only compiled bytecode unit")]
  ```
- **禁用永久泄漏、逐行堆分配与热路径环境/日志探测**：`Box::leak`、`Vec::leak`、`String::leak`、`core::mem::forget`、`std::env::var`、`std::env::var_os`、`std::io::BufRead::lines`、`std::dbg`、`std::eprintln`、`std::eprint`。
- **值传递/克隆/字符串/集合细粒度 perf lint**：`result_large_err`（`large-error-threshold = 64`，避免热路径 `Ok` 返回搬运巨大 `Err`）、`assigning_clones`（强制 `clone_from` 复用堆容量）、`cloned_ref_to_slice_refs`、`format_push_string`（禁 `push_str(&format!(...))`）、`string_add`、`string_add_assign`、`redundant_clone`、`inefficient_to_string`、`manual_string_new`、`trivially_copy_pass_by_ref`（≤ 16B `Copy` 按值走寄存器）、`needless_pass_by_value`、`unnecessary_box_returns`、`collection_is_never_read`、`zero_sized_map_values`（禁 `Map<K, ()>`）、`mutex_atomic`、`mutex_integer`、`significant_drop_tightening`、`large_include_file`、`suboptimal_flops`、`vec_box`。
- **紧缩布局阈值**：
  - `avoid-breaking-exported-api = false`（对 `pub` 项同样生效）
  - `enum-variant-size-threshold = 64`（1 条 Cache Line）
  - `large-error-threshold = 64`（`Result<T, E>` 的 `Err` 上限 1 条 Cache Line）
  - `pass-by-value-size-limit = 64`
  - `trivial-copy-size-limit = 16`（`u32`/`u64`/`SymId`/`Handle`/`Value` 直接按值传参）
  - `too-large-for-stack = 128`（小对象必须在栈上，`boxed_local`/`useless_vec` 拦截无谓堆化）
  - `vec-box-size-threshold = 512`（拦截 `Vec<Box<T>>`）
- **防 AI 静默绕过**：启用 `clippy::allow_attributes = "deny"` 与 `clippy::allow_attributes_without_reason = "deny"`，强制使用带 `reason` 的 `#[expect(...)]`。

### L2：定制 AST 静态检查器（`tools/rtcl-lint`，基于 `syn`）
Clippy 的 `disallowed-types` 无法匹配泛型实参，也无法感知项目级 Cache Line 标签；`rtcl-lint` 补齐语义级检查：

| 规则 | 拦截模式 | 正确替代 |
|---|---|---|
| `PERF001` | `Rc<str>`, `Arc<str>`, `Rc<String>`, `Arc<String>` | `rtcl_perf_guard::StringArena` + 4B `SymId` 或 `&str` |
| `PERF002` | `Rc<Vec<T>>`, `Arc<Vec<T>>`, `Box<Vec<T>>`, `Box<String>`, `Rc<Box<T>>` | `Rc<[T]>`, `Box<[T]>`, `Vec<T>`, 或 Arena `(off, len)` |
| `PERF003` | `Rc<RefCell<T>>`, `Arc<Mutex<T>>`, `Arc<RwLock<T>>`（Strict） | 拆分所有权字段，或 `PoolArena<T>` + 4B `Handle<T>` |
| `PERF004` | `Vec<Box<T>>`, `Vec<Rc<T>>`, `SmallVec<[Box<T>; N]>`, `*Map<_, Box<V>>`, `*Map<_, Rc<V>>`（排除 `dyn Trait`） | **Arena / 内存池**：`DenseArena<T>` / `PoolArena<T>` + 4B `Handle<T>` |
| `PERF005` | `Box<u64>`, `Box<Option<SymId>>`, `Box<(u32,u32)>`, `Box::new(literal)` | **小对象栈上存储**：直接值语义或内联字段（≤ 64B） |
| `PERF006` | `*Map<String, _>`, `*Set<String>`（Strict） | 驻留进 `StringArena`，用 4B `SymId` 作键 |
| `PERF007` | `std::collections::{HashMap, HashSet, LinkedList}` | `FxHashMap` / `hashbrown` / `Vec` / `VecDeque` |
| `PERF008` | `Box::leak`, `Vec::leak`, `String::leak`, `.leak()`, `mem::forget` | 绑定到 `Interp` 生命周期的 Arena，随 `Drop` 释放 |
| `PERF009` | 函数签名中的 `&Rc<T>`, `&Arc<T>`, `&Box<T>`, `&String`, `&Vec<T>` | 改为 `&T` / `&str` / `&[T]` |
| `PERF010` | 标注 `/// @hot-layout` 或 `/// @cache-line` 的类型未满足 64B Cache Line 对齐（或子行整除对齐 + 编译期断言 / `@cache-line-exempt(...)`） | `#[repr(C, align(64))]` + `assert_cache_line_aligned!` 或子行 `assert_cache_line_packed!` |
| `PERF011` | 裸 `#[allow(clippy::...)]` 绕过性能/禁用 lint | 改用 `#[expect(..., reason = "...")]` |
| `PERF012` | 循环内重复编译正则（`Regex::new`）、循环内无缓冲 `println!`/`eprintln!` 反复加锁、Strict 热循环内 `format!`（自动放行 `Err(...)` 与 `#[cold]`） | 提升正则编译到循环外 / `OnceLock`；循环外 `BufWriter::new(stdout().lock())`；复用 `String` 缓冲 + `buf.clear(); write!(buf, ...)` |
| `PERF013` | `map.get(&k.to_string())` / `contains_key(&format!(...))` / `remove(&k.to_owned())` 仅为查表做一次性堆分配 | 直接传 `&str`（`Borrow<str>`），或走 `rtcl_perf_guard::StringArena::lookup(&str) -> Option<SymId>` |
| `PERF014` | `vec.remove(0)` 头部 O(N) 搬移（循环内退化为 O(N²)） | 改用 `VecDeque::pop_front()`、无序时 `swap_remove(0)` 或反转后 `pop()` |
| `PERF015` | `sort_by_key` / `sort_unstable_by_key` 闭包内 `.to_string()`/`.clone()`/`format!`（O(N log N) 次分配） | 改用 `sort_by_cached_key`（O(N)）或零分配 `sort_unstable_by` |
| `PERF016` | `.chars().collect::<Vec<char>>()`（4× UTF-8 堆膨胀）与循环内 `.chars().nth(...)`（O(N²) 重复扫描） | 直接流式迭代 `.bytes()` / `.chars()` / `.char_indices()` |
| `PERF017` | `.to_lowercase() == ...` / `.to_ascii_uppercase() != ...` 仅为比较做堆分配 | 改用零分配 `.eq_ignore_ascii_case(...)` 或预归一化一次 |
| `PERF018` | 超过 25 行的大函数标注 `#[inline(always)]`（撑大 i-cache 与 wasm 576KiB shadow stack） | 改用 `#[inline]` 或把慢路径拆为 `#[cold] #[inline(never)]` |

行内结构化豁免（仅在确有必要时使用，必须带非空 `reason`）：
```rust
// rtcl-lint:expect(PERF001, reason = "temporary compatibility bridge during oo refactor")
```

### L3：编译期布局断言与零泄漏 Arena（`crates/rtcl-perf-guard`，`#![no_std]` + 零依赖）

1. **关键数据结构 Cache Line 对齐规则（64B）**：
   - **独立热结构体（≥ 64B，如 VM 热态、Arena 头、Freelist 头、CallFrame 块）**：
     加 `#[repr(C, align(64))]`（或用 `CacheLineAligned<T>` 包装）+ `assert_cache_line_aligned!(MyHotStruct, max_size = 128);`。
   - **密集子行对象（< 64B，如 `Value` = 8B、`OpCode` = 16B、`ValueInner` = 32B）**：
     不可强行 padding 到 64B（会浪费 2×–8× 内存），必须满足**整除 64B**（8 / 16 / 32B）以保证连续存储不跨行：
     - 严格对齐：`assert_cache_line_packed!(Value, exact_size = 8);`（同时校验 `align >= size`）
     - 已知过渡例外（如当前 `ValueInner` 32B 大小、8B 对齐）：
       `assert_cache_line_packed_relaxed!(ValueInner, exact_size = 32, min_align = 8, reason = "...");`
     - 文档标记：`/// @hot-layout` + `/// @cache-line-exempt(reason)`。
2. **小数据对象栈上存储**：
   - `assert_stack_object!(MySmallStruct);`（默认上限 `64B` = 1 Cache Line）。
   - 配合 Clippy `too-large-for-stack = 128` 与 `PERF005`，杜绝把标量/句柄/小结构 `Box::new` 到堆上。
3. **大量小对象统一用 Arena（内存池）**：
   - `DenseArena<T>`：只追加连续池（AST/IR/常量块），4B `Handle<T>`（`Option<Handle<T>>` 同为 4B）。
   - `PoolArena<T>`：可回收空闲链表连续池（OO 对象/通道/动态实体），O(1) 分配与释放，零逐对象 `malloc`/`free`，随宿主 `Drop` 整体回收。
   - `StringArena`：单段连续 `Vec<u8>` + 8B `(off, len)` + 开放寻址 FxHash 表，返回 4B `SymId`——零 `Rc<str>`、零 `Box::leak`、零 `HashMap<u64, Vec<u32>>`。

---

## 3. 使用方式

```bash
# 1. 运行工具自身全套红绿验证（L1 正反夹具 + L2 全规则单测 + L3 布局与 Arena 单测）
bash judge/gates/perf-lint.sh --self-test

# 2. 审计模式（扫描现状并按规则/crate 汇总，退出码 0；适合重构期摸底）
bash judge/gates/perf-lint.sh --mode report --tier strict
bash judge/gates/perf-lint.sh --mode report --tier all --skip-clippy

# 3. 强门禁模式（任何违例直接失败）
bash judge/gates/perf-lint.sh --mode enforce --tier strict

# 4. 未来确立棘轮基线（仅在重构稳定后执行，禁止新增任何违例）
cargo run -p rtcl-lint -- --tier strict --write-baseline judge/gates/perf-lint-baseline.json
bash judge/gates/perf-lint.sh --mode enforce --tier strict --baseline judge/gates/perf-lint-baseline.json

# 5. 类型体积与 Padding 审计（依赖本机 nightly rustc -Zprint-type-sizes）
bash judge/gates/type-size-audit.sh rtcl-vm 30
```

---

## 4. 静态 Lint 之外的高性能 Rust 实践清单（架构 / 剖析期）

以下实践依赖运行期画像或编译器优化判断，无法无误报静态封死，应在 code review 与性能调优时配合落实：

1. **迭代器与边界检查消除**：优先使用迭代器与 `slice::chunks_exact`（而非 `chunks`），循环前先将 `Vec` 切片化（`let s = &v[..n]`）或在循环外加 `assert!(idx < s.len())` 帮 LLVM 消除每次边界检查；自定义迭代器务必实现 `size_hint` / `ExactSizeIterator`。
2. **缓冲复用与容量预留**：循环前预分配 `Vec::with_capacity` / `String::with_capacity`，复用已有集合时优先 `dst.clone_from(&src)` 与 `.clear()`；函数优先收 `&mut Vec<T>` 填充或返回 `impl Iterator` 而非每层新分配 `Vec`。
3. **热/冷路径分离（Outlining）**：将错误处理、罕见回退分支抽离为 `#[cold] #[inline(never)]` 函数，避免撑大热循环指令缓存（i-cache）与挤占寄存器。
4. **排序与 I/O**：不要求稳定性时优先 `sort_unstable` / `sort_unstable_by`（免辅助堆缓冲）；大批量文件/网络读写必包 `BufReader` / `BufWriter` 并显式 `flush()`；纯 ASCII/二进制按行读用 `BufRead::read_until` 跳过 UTF-8 校验。
5. **分配器与编译配置**：Release 保持 `lto = true` + `codegen-units = 1` + `panic = "abort"`；用分配计数探针 / DHAT / `judge/gates/type-size-audit.sh` 周期性核验热点分配与结构体体积。

---

## 5. 后续演进（TBD，暂不落地）

- **Dylint（`rustc_middle::ty::Ty` 编译器插件自定义 Lint）— TBD**：
  - **暂缓原因**：Dylint 强绑定特定 `nightly` 工具链版本，每次升级 Rust 工具链都需重编动态库，维护成本高；且当前 L1（`disallowed-types` 一刀切封禁 `Rc`/`Arc`/`RefCell`/`SipHash`）+ L2（`syn` AST `PERF001`–`PERF018`）+ L3（编译期布局断言）在 stable 上已覆盖绝大部分场景。
  - **未来解锁能力**：若后续需要按真实编译期 `size_of::<T>()` 拦截任意自定义小结构体的 `Box<SmallStruct>`，或按 trait 自动约束所有实现满足 `align_of::<T>() >= 64`，再引入 Dylint 作为 L2-B 补强层。
- **L4 运行期分配预算门禁（Allocation Budget Gate）— TBD**：
  - 将 `specs/PERFARCH-2026-12.md` 的 `#[global_allocator]` 计数探针固化到 `judge/gates/`，对 `expr100k`、`ensloop`、`list160k_int`、`oo1000` 等核心负载设 `allocs/op` 红线，在 OO 与值表示重构收敛后确立基线。

