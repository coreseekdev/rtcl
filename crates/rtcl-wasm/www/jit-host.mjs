// Host-side Wasm-in-Wasm JIT driver for rtcl-wasm (and Node WASI harnesses).
//
// Modeled directly on unkernel's js/core/jit.ts:
// - Minimal 3-function host contract (caps / compile / free).
// - Guest owns a pre-allocated pool of distinct stub slots in its exported
//   `__indirect_function_table` (zero table growth, direct `call_indirect`
//   with zero JS trampoline on hot calls).
// - Compiled independent `.wasm` modules (fn | module | app) import the guest's
//   own `memory` + bare `extern "C"` `rtcl_jit_*` exports for direct Wasm-to-Wasm
//   host callbacks.
// - Manages engine GC pressure for freed modules via FinalizationRegistry +
//   ArrayBuffer.transfer(0) nudge + RETAINED_LIMIT backpressure (V8/JSC).

const CAP_AVAILABLE = 1 << 0;
const CAP_MEM32 = 1 << 1;
const CAP_EAGER = 1 << 2;
const CAP_DIRECT_TABLE = 1 << 3;
const CAP_MULTI_UNIT = 1 << 4;
const CAP_SIMD = 1 << 5;
const CAP_TRAMPOLINE = 1 << 6;

const FLAG_WARM = 1 << 0;
// fast 接线 mailbox 常量（abi.rs cache::FAST_MAILBOX/FAST_FUNS_SLOT 镜像）。
const FAST_MAILBOX = 133632; // PARAMS + 500*PARAM_STRIDE（guest 基址相对）
const FAST_FUNS_SLOT = 255;
const SITE_CACHE_BASE = 4096; // abi::cache::SITE_CACHE_BASE
const ABI_MAJOR_WANT = 2;
const REFUEL_CHUNK = 1024n;
const MAX_MODULE_BYTES = 4 << 20; // 4 MiB safety cap

// Small v128 probe identical to unkernel's SIMD_PROBE.
// FNV-1a 双通道 64 位 + 长度 —— 编译缓存键（碰撞域 ~2^64，远超
// 模块基数；键值不含堆引用，Map 不阻止 bytes GC）。
function jitModHash(bytes) {
    let h1 = 0x811c9dc5 | 0;
    let h2 = 0x01000193 | 0;
    const n = bytes.length;
    for (let i = 0; i < n; i++) {
        h1 = Math.imul(h1 ^ bytes[i], 0x01000193);
        h2 = Math.imul(h2 ^ bytes[n - 1 - i], 0x85ebca6b);
    }
    h1 ^= n >>> 0;
    h2 = Math.imul(h2 ^ (n >>> 16), 0xc2b2ae35);
    return `${h1 >>> 0}:${h2 >>> 0}:${n}`;
}

const SIMD_PROBE = new Uint8Array([
    0, 97, 115, 109, 1, 0, 0, 0, 1, 5, 1, 96, 0, 1, 123, 3, 2, 1, 0, 10, 10, 1,
    8, 0, 65, 0, 253, 15, 253, 98, 11,
]);

// GC nudge parameters (from unkernel js/core/jit.ts).
const RETAINED_NUDGE = 256;
const RETAINED_LIMIT = 2048;
const NUDGE_BYTES = 64 << 20;
const NUDGE_MAX = 2 ** 31;
const NUDGE_PATIENCE_MS = 250;

export function jitSupportsSimd() {
    try {
        return WebAssembly.validate(SIMD_PROBE);
    } catch {
        return false;
    }
}

export class RtclJitHost {
    #enabled;
    #eager;
    #log;
    #memory = null;
    // C2 叠加：编译产物缓存（bytes hash → WebAssembly.Module）——同字
    // 节模块（stdlib AOT/重复 compile）跳过 V8 编译，仅重新实例化。
    #modCache = new Map();
    #table = null;
    #table64 = false;
    #exports = null;
    #rtclImports = null;
    #globals = null;
    #saved = new Map();
    /** table slot -> the compiled module's `module_entry` JS function. */
    #bindings = new Map();
    /** table slot -> the compiled module's `module_fast_entry` (multi-value). */
    #fastBySlot = new Map();
    /** 共享线性缓冲基址（guest 导出 rtcl_guest_mem_base）。 */
    #guestBase = 0;
    #fin = null;
    #nudgeAt;
    #limit;
    #nudgeBytes = NUDGE_BYTES;
    #nudgeCheckAt = 0;
    #nudgeCheckCollected = 0;
    #simd = undefined;

    constructor(opts = {}) {
        const canSync =
            typeof WebAssembly === "object" &&
            typeof WebAssembly.Module === "function" &&
            typeof WebAssembly.Instance === "function";
        this.#enabled = opts.enabled !== false && canSync;
        this.#eager = Boolean(opts.eager);
        this.#log = typeof opts.log === "function" ? opts.log : null;
        this.#nudgeAt = opts.retainedNudge ?? RETAINED_NUDGE;
        this.#limit = opts.retainedLimit ?? RETAINED_LIMIT;

        const tracked = typeof FinalizationRegistry === "function";
        this.stats = {
            enabled: this.#enabled,
            requested: false,
            compiled: 0,
            fastCalls: 0,
            live: 0,
            maxLive: 0,
            freed: 0,
            failed: 0,
            compileMs: 0,
            maxCompileMs: 0,
            bytes: 0,
            collected: tracked ? 0 : -1,
            retained: tracked ? 0 : -1,
            maxRetained: tracked ? 0 : -1,
            gcNudges: 0,
            refused: 0,
        };
        if (tracked) {
            this.#fin = new FinalizationRegistry(() => this.#onCollected());
        }
    }

    /**
     * Attach to an instantiated `rtcl-wasm` or `rtcl-wasi` export object.
     * Binds `memory`, `__indirect_function_table`, and direct `rtcl_jit_*`
     * exports, and registers this host as `globalThis.__rtclJitHost` unless
     * `registerGlobal === false`.
     */
    attach(exports, { registerGlobal = true } = {}) {
        this.#exports = exports;
        // fast 接线：共享缓冲基址（site_cache_base 全局在
        // #buildRtclImports 里初始化——fast 体 CallSite 槽缓存读 =
        // 全局值 + site*4，必须指向预填 -1 的槽区）。
        if (typeof exports.rtcl_guest_mem_base === "function") {
            this.#guestBase = Number(exports.rtcl_guest_mem_base()) >>> 0;
        }
        this.#memory = exports.memory instanceof WebAssembly.Memory ? exports.memory : null;
        this.#table =
            exports.__indirect_function_table instanceof WebAssembly.Table
                ? exports.__indirect_function_table
                : null;
        this.#table64 = typeof this.#table?.length === "bigint";
        this.#saved.clear();
        this.#buildRtclImports(exports);
        if (registerGlobal) {
            globalThis.__rtclJitHost = this;
        }
        return this;
    }

    /** Restore all patched stub slots and unregister global hook. */
    detach() {
        if (this.#table) {
            for (const [slot, orig] of this.#saved.entries()) {
                try {
                    this.#table.set(this.#table64 ? BigInt(slot) : slot, orig);
                } catch {
                    // ignore during teardown
                }
            }
        }
        this.#saved.clear();
        this.#bindings.clear();
        this.#fastBySlot.clear();
        this.stats.live = 0;
        if (globalThis.__rtclJitHost === this) {
            globalThis.__rtclJitHost = null;
        }
    }

    /** Return the 3-import `rtcl_jit_host` object for WASI / raw Wasm hosts. */
    wasiImports() {
        return {
            jit_caps: () => this.caps(),
            jit_compile: (ptr, len, slot, flags) => this.compile(ptr, len, slot, flags),
            jit_free: (slot) => this.free(slot),
            jit_invoke: (slot, entryIdx) => this.invoke(slot, entryIdx),
            jit_invoke_fast: (entry, slot, argc, argv) =>
                this.invokeFast(entry, slot, argc, argv),
        };
    }

    /** Report host JIT capability bitmask (`0` disables JIT cleanly). */
    caps() {
        this.stats.requested = true;
        if (!this.#enabled || !this.#memory || !this.#exports || !this.#rtclImports) {
            return 0;
        }
        if (this.#simd === undefined) this.#simd = jitSupportsSimd();
        let bits = CAP_AVAILABLE | CAP_MULTI_UNIT;
        if (this.#table) {
            // Direct Wasm-in-Wasm: patch the guest's exported table (zero hop).
            bits |= CAP_DIRECT_TABLE;
            if (!this.#table64) bits |= CAP_MEM32;
        } else {
            // Table not reachable (e.g. wasm-bindgen glue strips the export):
            // calls enter via one JS hop; the hot body stays pure wasm→wasm.
            bits |= CAP_TRAMPOLINE;
        }
        if (this.#eager) bits |= CAP_EAGER;
        if (this.#simd) bits |= CAP_SIMD;
        return bits >>> 0;
    }

    /**
     * Synchronously compile the independent `.wasm` module at `[ptr..ptr+len]`
     * in guest linear memory, instantiate it against direct Wasm-to-Wasm ABI
     * exports, warm V8 Liftoff if `flags & FLAG_WARM`, and patch `table[slot]`.
     */
    compile(ptr, len, slot, flags = 0) {
        const st = this.stats;
        if (st.retained >= this.#nudgeAt) this.#nudge();
        if (st.retained >= this.#limit) {
            st.refused++;
            return -1;
        }
        const t0 = performance.now();
        try {
            if (!this.#enabled || !this.#memory || !this.#rtclImports) {
                throw new Error("JIT host not attached or disabled");
            }
            const p = Number(ptr) >>> 0;
            const n = Number(len) >>> 0;
            const s = Number(slot);
            if (this.#table && !this.#validSlot(s)) {
                throw new Error(`invalid table slot ${s}`);
            }
            const buf = this.#memory.buffer;
            if (!(n > 0 && n <= MAX_MODULE_BYTES && p + n <= buf.byteLength)) {
                throw new Error(`bad module range ${p}+${n} (mem=${buf.byteLength})`);
            }
            const view = new Uint8Array(buf, p, n);
            const bytes =
                typeof SharedArrayBuffer !== "undefined" && buf instanceof SharedArrayBuffer
                    ? view.slice()
                    : view;
            // 按字节哈希缓存已编译 Module（FNV-1a ×2 64 位 + 长度）：
            // stdlib/重复 compile 场景 V8 编译跳过，仅重新实例化。
            const hkey = jitModHash(bytes);
            let mod = this.#modCache.get(hkey);
            if (!mod) {
                mod = new WebAssembly.Module(bytes);
                // FIFO 容量上限（64——超限淘汰首键；stdlib/测试场景
                // 常驻 1-2 条，上限只防病态批量）
                if (this.#modCache.size >= 64) {
                    const first = this.#modCache.keys().next().value;
                    this.#modCache.delete(first);
                }
                this.#modCache.set(hkey, mod);
            }
            const inst = new WebAssembly.Instance(mod, { rtcl: this.#rtclImports });
            const ex = inst.exports;

            if (typeof ex.rtcl_abi_version === "function") {
                const ver = ex.rtcl_abi_version() | 0;
                const maj = ver >> 16;
                if (maj !== ABI_MAJOR_WANT) {
                    throw new Error(`ABI major mismatch: got ${maj}, want ${ABI_MAJOR_WANT}`);
                }
            }

            // Pick `module_entry` (handles Fn, Module, and App uniformly).
            const entry = ex.module_entry;
            if (typeof entry !== "function") {
                throw new Error("compiled module exports no module_entry");
            }

            // Trigger V8 Liftoff compilation inside the compile window (unkernel pattern).
            if ((flags & FLAG_WARM) !== 0 && typeof ex.rtcl_jit_warm === "function") {
                ex.rtcl_jit_warm();
            }

            // Bind the entry for this slot regardless of patch mode: the
            // trampoline path (`invoke`) always needs it, and `free` drops it.
            this.#bindings.set(s, entry);
            // fast 接线：绑定 module_fast_entry（若导出），写 funs[255]
            // 并把槽位号写 mailbox（guest 直连臂读 mailbox → 非零走 fast）。
            if (typeof ex.module_fast_entry === "function") {
                this.#fastBySlot.set(s, ex.module_fast_entry);
                try {
                    this.#rtclImports.funs.set(FAST_FUNS_SLOT, ex.module_fast_entry);
                    if (this.#guestBase) {
                        new Uint32Array(this.#memory.buffer, this.#guestBase + FAST_MAILBOX, 1)[0] =
                            FAST_FUNS_SLOT;
                    }
                } catch {
                    // mailbox write is best-effort; fast entries fall back to
                    // classic when the memory write races a grow.
                }
            }

            if (this.#table) {
                const idx = this.#table64 ? BigInt(s) : s;
                const prev = this.#table.get(idx);
                this.#table.set(idx, entry);
                this.#fin?.register(mod, 0);
                if (this.#saved.has(s)) {
                    this.#markFreed();
                } else {
                    this.#saved.set(s, prev);
                }
            } else {
                this.#fin?.register(mod, 0);
            }
            st.compiled++;
            st.bytes += n;
            return 0;
        } catch (err) {
            st.failed++;
            this.#log?.(`[rtcl-jit] compile failed: ${err?.message ?? err}`);
            return -1;
        } finally {
            const ms = performance.now() - t0;
            st.compileMs += ms;
            if (ms > st.maxCompileMs) st.maxCompileMs = ms;
            st.live = this.#saved.size;
            if (st.live > st.maxLive) st.maxLive = st.live;
        }
    }

    /** Restore original stub in `table[slot]` and drop reference to module. */
    free(slot) {
        const s = Number(slot);
        this.#bindings.delete(s);
        if (!this.#table || !this.#saved.has(s)) {
            this.stats.live = this.#saved.size;
            return;
        }
        try {
            const orig = this.#saved.get(s);
            this.#table.set(this.#table64 ? BigInt(s) : s, orig);
            this.#saved.delete(s);
            this.#markFreed();
        } catch (err) {
            this.stats.failed++;
            this.#log?.(`[rtcl-jit] free slot ${s} failed: ${err?.message ?? err}`);
        } finally {
            this.stats.live = this.#saved.size;
        }
    }

    /**
     * fast 接线（exec hook → wrapper 直呼）：调 module_fast_entry 多值导出
     * （JS 返回数组 [val, rc]），rc 写 FAST_MAILBOX+4，返回 val（BigInt，
     * i64 import 合法）。宿主（guest）从 mailbox+4 读 rc。
     */
    invokeFast(entryIdx, slot, argc, argv) {
        const f = this.#fastBySlot.get(Number(slot));
        if (typeof f !== "function") return 0n;
        this.stats.fastCalls++;
        try {
            const [val, rc] = f(Number(entryIdx) | 0, Number(slot) | 0, Number(argc) | 0, Number(argv) >>> 0);
            if (this.#guestBase) {
                new Int32Array(this.#memory.buffer, this.#guestBase + FAST_MAILBOX + 4, 1)[0] = rc | 0;
            }
            return BigInt.asIntN(64, val);
        } catch (err) {
            this.stats.failed++;
            this.#log?.(`[rtcl-jit] invokeFast slot ${slot} trapped: ${err?.message ?? err}`);
            return 0n;
        }
    }

    /**
     * Trampoline entry (CAP_TRAMPOLINE): call the compiled module's entry for
     * `slot` from JS. One hop per proc invocation (~11ns); the compiled body
     * itself stays pure wasm→wasm against direct `rtcl_jit_*` exports.
     */
    invoke(slot, entryIdx) {
        const f = this.#bindings.get(Number(slot));
        if (typeof f !== "function") return -1;
        try {
            return f(Number(entryIdx) | 0) | 0;
        } catch (err) {
            this.stats.failed++;
            this.#log?.(`[rtcl-jit] invoke slot ${slot} trapped: ${err?.message ?? err}`);
            return -1;
        }
    }

    #buildRtclImports(ex) {
        const fuel = new WebAssembly.Global({ value: "i64", mutable: true }, REFUEL_CHUNK);
        const epoch = new WebAssembly.Global({ value: "i64", mutable: true }, 0n);
        const caching = new WebAssembly.Global({ value: "i32", mutable: true }, 1);
        const cur_proc = new WebAssembly.Global({ value: "i32", mutable: true }, 0);
        const site_cache_base = new WebAssembly.Global({ value: "i32", mutable: true }, 0);
        const fast_depth = new WebAssembly.Global({ value: "i32", mutable: true }, 0);
        const dirty = new WebAssembly.Global({ value: "i32", mutable: true }, 0);
        // fast 接线：site_cache_base 指向共享缓冲预填 -1 的槽区
        // （fast 体 CallSite 槽缓存读 = 全局值 + site*4）。
        if (this.#guestBase) {
            site_cache_base.value = (this.#guestBase + SITE_CACHE_BASE) | 0;
        }
        this.#globals = { fuel, epoch, caching, cur_proc, site_cache_base, fast_depth, dirty };

        const funs = new WebAssembly.Table({ initial: 256, element: "anyfunc" });
        // 方案 C1：handler 槽 funs[0..24] 直装 guest 导出——模块侧全部
        // 宿主交互 call_indirect 直调（零 JS 跳）。
        const HANDLERS = [
            "box", "box_float", "binary_op", "get_var", "set_var", "call",
            "set_result", "refuel", "fail", "bool_test", "incr_var", "push_const",
            "exit", "concat_n", "foreach_start", "foreach_bind", "foreach_collect",
            "foreach_end", "eval_script", "eval_expr", "lappend_var", "call_argv",
            "resolve_proc", "proc_exit_frame", "sync_var",
            // C2a 帧协议（25..28，abi::funs 顺序一致；26 = 合并式，
            // 28 = C2d 跨成员尾调原地换帧）
            "frame_enter", "frame_retain_leave", "frame_leave",
            "frame_tail_replace",
        ];
        HANDLERS.forEach((name, i) => {
            const fn = ex[`rtcl_jit_${name}`];
            if (typeof fn === "function") funs.set(i, fn);
        });
        const need = (name) => {
            const fn = ex[name];
            if (typeof fn !== "function") {
                return () => 0n;
            }
            return fn;
        };

        // Side-effecting Tcl commands can mutate arbitrary variables (upvar/trace/uplevel),
        // so clear `caching = 0` before entering the host export.
        const impure = (fn) => (...args) => {
            caching.value = 0;
            return fn(...args);
        };

        const rawRefuel = need("rtcl_jit_refuel");
        const refuel = () => {
            const r = rawRefuel();
            if (r !== 2n) fuel.value = REFUEL_CHUNK;
            return r;
        };

        this.#rtclImports = {
            // Shared globals + guest's own linear memory + funcref table.
            fuel,
            epoch,
            caching,
            cur_proc,
            site_cache_base,
            fast_depth,
            dirty,
            memory: this.#memory,
            funs,

            // Multi-value unbox stubs (int fast-lane never calls unbox_int; float_lane off by default).
            unbox_int: () => [0, 0n],
            unbox_float: () => [0, 0.0],

            // Direct Wasm-to-Wasm bare exports (zero JS trampoline on hot helpers!).
            box: need("rtcl_jit_box"),
            box_float: need("rtcl_jit_box_float"),
            binary_op: need("rtcl_jit_binary_op"),
            get_var: need("rtcl_jit_get_var"),
            set_var: need("rtcl_jit_set_var"),
            set_result: need("rtcl_jit_set_result"),
            refuel,
            fail: need("rtcl_jit_fail"),
            bool_test: need("rtcl_jit_bool_test"),
            incr_var: need("rtcl_jit_incr_var"),
            push_const: need("rtcl_jit_push_const"),
            exit: need("rtcl_jit_exit"),
            concat_n: need("rtcl_jit_concat_n"),
            foreach_collect: need("rtcl_jit_foreach_collect"),
            foreach_end: need("rtcl_jit_foreach_end"),
            proc_exit_frame: need("rtcl_jit_proc_exit_frame"),
            sync_var: need("rtcl_jit_sync_var"),

            // Side-effecting host dispatch helpers (invalidate caching gate).
            call: impure(need("rtcl_jit_call")),
            foreach_start: impure(need("rtcl_jit_foreach_start")),
            foreach_bind: impure(need("rtcl_jit_foreach_bind")),
            eval_script: impure(need("rtcl_jit_eval_script")),
            eval_expr: impure(need("rtcl_jit_eval_expr")),
            lappend_var: impure(need("rtcl_jit_lappend_var")),
            call_argv: impure(need("rtcl_jit_call_argv")),
            resolve_proc: impure(need("rtcl_jit_resolve_proc")),
        };
    }

    /** 诊断视图：共享全局（fuel/epoch/caching/…）当前值。 */
    get globals() {
        return this.#globals;
    }

    #validSlot(slot) {
        if (!Number.isInteger(slot) || slot <= 0 || slot >= Number(this.#table.length)) {
            return false;
        }
        const idx = this.#table64 ? BigInt(slot) : slot;
        return this.#saved.has(slot) || typeof this.#table.get(idx) === "function";
    }

    #markFreed() {
        const st = this.stats;
        st.freed++;
        if (!this.#fin) return;
        st.retained = st.freed - st.collected;
        if (st.retained > st.maxRetained) st.maxRetained = st.retained;
    }

    #onCollected() {
        const st = this.stats;
        st.collected++;
        st.retained = Math.max(0, st.freed - st.collected);
    }

    #nudge() {
        const now = performance.now();
        if (this.stats.collected !== this.#nudgeCheckCollected) {
            this.#nudgeCheckCollected = this.stats.collected;
            this.#nudgeCheckAt = now;
        } else if (now - this.#nudgeCheckAt >= NUDGE_PATIENCE_MS) {
            if (this.#nudgeCheckAt > 0 && this.#nudgeBytes < NUDGE_MAX) {
                this.#nudgeBytes *= 2;
            }
            this.#nudgeCheckAt = now;
        }
        try {
            const ab = new ArrayBuffer(this.#nudgeBytes);
            if (typeof ab.transfer === "function") ab.transfer(0);
            this.stats.gcNudges++;
        } catch {
            if (this.#nudgeBytes > 1 << 20) this.#nudgeBytes >>= 1;
        }
    }
}
