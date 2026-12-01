# fn→wasm JIT 路径内存/性能调研报告（wasmjit-mem 批，2026-12-01，基线 2c68bd9）

> 重点内存、面向 fn JIT 为 wasm 的目标形态。全部结论实测支撑
> （V8/Node v22.23.2 + perf stat ins 中位数 + /usr/bin/time %M +
> wasm-bindgen InitOutput.memory 直读 + LD_PRELOAD 式页账本）。

## 一、缺陷级发现（P0，立即可修）

1. **`array unset` 双重全键克隆（内存缺陷）**：
   - `commands/array.rs:703-744`：pattern.is_none() 整删分支**之前**无条件
     `elements_to_remove: Vec<String>` 克隆全部键（500k ≈ 20MB），进入整删
     分支后**完全不使用**；
   - `vars.rs:3560-3565`：`unset_var` 零 trace 注册时仍无条件第二次
     `array_element_names` 全键克隆（又 ~20MB）；
   - 实测：arr-500k `array unset` 峰值 **+41.5MB（+49%）永久钉死高水位**；
     roundtrip-80k +2.6MB。修：整删短路 + 零 trace 免枚举。
2. **rtcl-jit 两处退化缺陷**：
   - `fast/wasmi.rs:590-592`：未过 fast_gate 的 proc **无 fast 负缓存**——
     50,000 次调用全额重复 compile_cached+Rc 增减（ensloop +7.5% / +26.5M ins）；
   - `bin/jitsh.rs:54`：回退分支 `interp.eval(&script)` 而非 eval_file——
     顶层 for 失 slot 槽化（jitsh ensloop 额外 +59M）。

## 二、每 fn wasm 产物与 V8 实例化实测（表摘）

| 形态 | .wasm/fn | V8 RSS/fn | JS Heap/fn | 延迟/fn |
|---|---:|---:|---:|---:|
| rtcl-wasm 纯解释 proc | — | 2.48KB | 0.13KB | ~10µs |
| rtcl-jit add_noret（36 imports+死 run） | 1,842B | **62.7KB** | **19.9KB** | 127µs |
| rtcl-jit fib（递归） | 4,016B | 69.2KB | 19.9KB | 184µs |
| 裁剪 PoC（2 imports） | 152B | 26.8KB（−57%） | 1.52KB（−92%） | 76µs |
| **批量打包 N fn（funcref 表）** | **78B** | **12.9KB（−81%）** | **0.36KB（−98%）** | **27µs** |

核心结论：V8 每 Module/Instance 固定头 63-69KB/fn；裁剪 imports+禁发死
run() → 27KB；热点阈值+批量打包 → 12.9KB/fn（10-30 热 proc <0.5MB）。
wasm→wasm 直通导入 1.49ns/call vs JS trampoline 12.21ns（8.2×，jit_abi
裸 extern "C" 不可退回 JS 闭包）。

## 三、启动 2.5MB 精确构成

| 项 | KiB | 页 | 占比 |
|---|---:|---:|---:|
| shadow stack（实触仅 17.9KiB，最坏 287KiB） | 1,024 | 16 | 41.0% |
| std-track 预载词表堆（ui/http/log/rules） | 832 | 13 | 33.3% |
| core Interp::new + stdlib.tcl | 384 | 6 | 15.4% |
| .rodata+.data+.bss（内嵌 .tcl 注释/空行 37.7KiB！） | 256 | 4 | 10.3% |

## 四、δ 值模型 wasm32 实测（兼容面）

- HeapStrBuf 头 wasm32 = **12B**（非 24B，静态断言口径修正）；
  16B 内联/17B HeapStrBuf 边界实测块跳变吻合（54.1B/元素 vs +38.6B/元素）。
- i63 立即数零箱：100k 整数列表 string length 遍历 0 页增长 ✓。
- FREELIST 8192 上限：溢出箱 dlmalloc 正常复用 ✓；**跨类型驻留钉死**：
  8192 箱 + 500×1KB 串 = 精确 +352KB（8192×40B + 32KB 指针表）不可复用
  → wasm32 FREELIST_CAP 收紧候选。

## 五、优化机会清单（收益×风险排序）

1. [P0] array unset 双重全键克隆消除（-41.5MB 峰值/-33%；native 同受益）
2. [P0] shadow stack 1MiB→384-512KiB（启动 -25.6%，crash-wasm 52 项实证护栏）
3. [P1] std-track 词表惰性加载（启动 -33.3%，叠加后 ~1.0-1.1MB = -55~59%）
4. [P1] wasm32 FREELIST_CAP 8192→1024-2048（钉死 -264~308KiB）
5. [P2] 编译期剥离内嵌 .tcl 注释/空行（.rodata -37.7KiB，验 errorInfo 行号）
6. [P2] never-shrink 峰值抑制（VarArena 1.5× 扩容/string repeat 预估直构/bulk-memory/实例周期回收）
7. [P3] wasm32 分配器换 talc（消 32B ValueInner +8B chunk 头，再省 10-15%；高风险挂账）
8. [P1-rtcl-jit] fast 负缓存 + jitsh eval_file（两缺陷修复，ensloop 退化消除）

## 六、TASK-JIT-WASM 内存侧路线（四阶段）

阶段 0 地基：#1/#2/#4 + jit 两缺陷；阶段 1 每 fn 产物瘦身
（imports 按需+禁死 run→27KB/fn；热点阈值+批量打包→12.9KB/fn；共享内存
动态起步）；阶段 2 渐进零拷贝 Value 共享（只读快径直读 δ 布局，RC/写/
析构留宿主——C1-C8 约束清单全表在案：标记位编码/平台位宽契约/未初始化
尾字节隔离/RC 与 COW 纪律/归零释放与 FREELIST 互斥/单向物化边界/trap
与 memory.grow 安全/HostStr JS GC 交互）；阶段 3 缓存硬预算与回收治理。

**关键跨边界约束（C1-C8）**：JIT 侧禁直接释放 ValueInner/操作 FREELIST；
RC_IMMORTAL 饱和检查；COW 写 rc==1 检查回宿主 heap_make_mut；宿主 import
调用后缓存指针失效重读；memory.grow 后宿主 &mut 不得跨边界；trap 无
RAII——借用零 RC（宿主 arena 兜底）模型对 trap 天然免疫（现模型即此，
保持）；HostStr(JS 堆) 禁绕过 InternalRep::Drop。
