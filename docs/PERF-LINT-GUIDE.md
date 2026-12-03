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
- **禁用永久泄漏与热路径环境探测**：`Box::leak`、`Vec::leak`、`String::leak`、`core::mem::forget`、`std::env::var`、`std::env::var_os`。
- **紧缩布局阈值**：
  - `enum-variant-size-threshold = 64`（1 条 Cache Line）
  - `pass-by-value-size-limit = 64`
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
```
