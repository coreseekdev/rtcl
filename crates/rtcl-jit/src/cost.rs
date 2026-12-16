//! Dual-version (`Interpret` vs `CallWasm`) cost model for Wasm-platform JIT.
//!
//! When a Tcl `proc` (`fn`) has both an interpreter bytecode representation
//! (`Rc<ByteCode>`) and a compiled WebAssembly version (either a standalone
//! `Fn` slot or an entry inside a `Module` / `App` Wasm bundle), calling the
//! Wasm version is **not** unconditionally faster:
//!
//! - Crossing into a Wasm slot pays entry/marshalling overhead and, whenever
//!   the body executes host-bound commands or hits runtime type/overflow
//!   guards, bounces back across the Wasm→host boundary.
//! - Compiling & instantiating a `.wasm` module synchronously in V8/WebKit/
//!   Wasmtime takes ~200–400 µs (measured in `unkernel`: ~60–145 µs decode +
//!   ~10 µs instantiate + ~160–260 µs Liftoff first-call compile).
//! - Conversely, integer/float/branch/loop/recursive bodies running inside
//!   host-compiled Wasm (TurboFan/Cranelift) outrun the Wasm-hosted bytecode
//!   interpreter by 5×–30×.
//!
//! This module provides:
//! 1. [`FnFeatures::analyze`] — static feature extraction from a `ByteCode`
//!    (plus optional compiled metadata and intra-module call targets).
//! 2. [`RuntimeProfile`] — lightweight per-`fn` runtime telemetry (call count,
//!    guard fallback rate, host bounces, EMA loop iterations, demotion
//!    cooldown).
//! 3. [`CostOracle`] — deterministic cost equations (`interp_cost`,
//!    `wasm_cost`, `compile_cost`) driving both compilation tier-up
//!    (`should_compile`) and per-call execution routing (`select_tier`).

use rtcl_ir::bytecode::ByteCode;
use rtcl_ir::opcode::OpCode;

/// Execution tier selected for a given `fn` invocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecTier {
    /// Run the `ByteCode` in `rtcl-vm`'s bytecode interpreter (`vm_exec`).
    Interpret,
    /// Call the compiled WebAssembly version directly via the Wasm slot table.
    CallWasm,
}

/// Global/per-interpreter routing policy (exposed via `::rtcl::jit mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum JitMode {
    /// Cost-model-driven automatic selection (default).
    #[default]
    Auto,
    /// Force interpreter execution (failsafe / A-B baseline).
    ForceInterpret,
    /// Prefer Wasm whenever a valid compiled slot is available (A-B bench).
    ForceWasm,
}

/// Static structural features extracted from a Tcl `proc`'s unfused `ByteCode`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FnFeatures {
    /// Executable opcodes (excluding line/marker metadata).
    pub total_ops: u32,
    /// Ops executed purely inline in Wasm (int/cmp/branch/local fast-lane).
    pub inline_fast_ops: u32,
    /// Ops that always cross the Wasm→host ABI boundary (calls, eval, div/mod, etc.).
    pub host_fallback_ops: u32,
    /// Total `Call` / `DynCall` sites.
    pub call_ops: u32,
    /// Calls targeting another function inside the same compiled `Module`/`App`
    /// (or self-recursion), which execute as direct Wasm calls without host bounce.
    pub intra_module_calls: u32,
    /// Backward jump edges (loops).
    pub backedge_count: u32,
    /// Whether any loop exists in the body.
    pub has_loop: bool,
    /// Whether any static call site invokes `proc_name` directly.
    pub self_recursive: bool,
    /// Formal parameter count (for argument marshalling cost).
    pub nparams: u32,
    /// Local variable count.
    pub nvars: u32,
    /// Whether the proc qualifies for direct fast-tier `proc_main` (`call_indirect`).
    pub fast_eligible: bool,
    /// Emitted (or estimated) Wasm module size in bytes.
    pub wasm_bytes: u32,
}

impl FnFeatures {
    /// Extract static features from `code` (automatically unfuses super-ops).
    ///
    /// - `proc_name`: optional registered proc name (detects direct self-recursion).
    /// - `intra_targets`: optional set of proc names co-located in the same
    ///   `Module`/`App` Wasm bundle (discounted from host bounce to direct call).
    /// - `fast_eligible`: whether fast-tier `proc_main` is available.
    /// - `actual_wasm_bytes`: exact module byte size if already compiled;
    ///   `None` estimates conservatively from op count.
    pub fn analyze(
        code: &ByteCode,
        proc_name: Option<&str>,
        intra_targets: &[&str],
        fast_eligible: bool,
        actual_wasm_bytes: Option<u32>,
    ) -> Self {
        let unfused = code.unfused();
        let ops = unfused.ops();
        let mut f = FnFeatures {
            nparams: unfused.params_aligned.unwrap_or(0) as u32,
            nvars: unfused.locals().len() as u32,
            fast_eligible,
            ..FnFeatures::default()
        };

        let bare_self = proc_name.map(|n| n.trim_start_matches("::"));

        for (pc, op) in ops.iter().enumerate() {
            match op {
                // Metadata / zero-cost structural markers.
                OpCode::Nop
                | OpCode::Line(_)
                | OpCode::BeginCmd(_)
                | OpCode::BeginCmdSubMark(_)
                | OpCode::ExprMarkBeginCmd(_)
                | OpCode::BodyMark
                | OpCode::BodyMarkFramed
                | OpCode::NextMark
                | OpCode::SubMark
                | OpCode::ExprMark
                | OpCode::SubEnd
                | OpCode::LoopEnter { .. }
                | OpCode::LoopExit => continue,

                // Pure Wasm inline fast-lane ops (including local-slot forms).
                OpCode::PushInt(_)
                | OpCode::PushTrue
                | OpCode::PushFalse
                | OpCode::PushEmpty
                | OpCode::PushFloat(_)
                | OpCode::PushConst(_)
                | OpCode::PushConstWide(_)
                | OpCode::Pop
                | OpCode::Dup
                | OpCode::LoadVar(_)
                | OpCode::StoreVar(_)
                | OpCode::StoreVarPop(_)
                | OpCode::LoadLocal(_)
                | OpCode::StoreLocal(_)
                | OpCode::StoreLocalPop(_)
                | OpCode::IncrVar(_, _)
                | OpCode::IncrVarPop(_, _)
                | OpCode::IncrLocal(_, _)
                | OpCode::IncrLocalPop(_, _)
                | OpCode::IncrLocalLocal(_, _)
                | OpCode::Add
                | OpCode::Sub
                | OpCode::Mul
                | OpCode::Neg
                | OpCode::Not
                | OpCode::And
                | OpCode::Or
                | OpCode::BitAnd
                | OpCode::BitOr
                | OpCode::BitXor
                | OpCode::BitNot
                | OpCode::Shl
                | OpCode::Shr
                | OpCode::Eq
                | OpCode::Ne
                | OpCode::Lt
                | OpCode::Gt
                | OpCode::Le
                | OpCode::Ge
                | OpCode::Return
                | OpCode::Break
                | OpCode::Continue => {
                    f.total_ops += 1;
                    f.inline_fast_ops += 1;
                }

                // Control-flow jumps: detect backward edges (loops).
                OpCode::Jump(target) | OpCode::JumpTrue(target) | OpCode::JumpFalse(target) => {
                    f.total_ops += 1;
                    f.inline_fast_ops += 1;
                    if (*target as usize) <= pc {
                        f.backedge_count += 1;
                    }
                }

                // Static or dynamic command calls: inspect whether target is
                // self or co-located inside the same Wasm module/app.
                OpCode::Call { .. } | OpCode::DynCall { .. } => {
                    f.total_ops += 1;
                    f.call_ops += 1;
                    let callee = callee_name_at(ops, pc, &unfused);
                    let is_self = match (bare_self, callee) {
                        (Some(s), Some(c)) => c.trim_start_matches("::") == s,
                        _ => false,
                    };
                    if is_self {
                        f.self_recursive = true;
                        f.intra_module_calls += 1;
                    } else if let Some(c) = callee {
                        let cb = c.trim_start_matches("::");
                        if intra_targets
                            .iter()
                            .any(|t| t.trim_start_matches("::") == cb)
                        {
                            f.intra_module_calls += 1;
                        } else {
                            f.host_fallback_ops += 1;
                        }
                    } else {
                        f.host_fallback_ops += 1;
                    }
                }

                // Ops that always cross the Wasm→host boundary.
                _ => {
                    f.total_ops += 1;
                    f.host_fallback_ops += 1;
                }
            }
        }

        f.has_loop = f.backedge_count > 0;
        // Conservative module size estimate (~480B header/imports + ~28B/op)
        // when actual emitted byte length is not yet known.
        f.wasm_bytes = actual_wasm_bytes.unwrap_or_else(|| 480 + f.total_ops.saturating_mul(28));
        f
    }
}

/// Stack effect `(pops, pushes)` for static callee-name scanning, covering
/// both name-keyed and local-slot opcodes present in unfused `ByteCode`.
fn op_stack_effect(op: &OpCode) -> (u32, u32) {
    match op {
        OpCode::LoadLocal(_) | OpCode::IncrLocal(_, _) | OpCode::IncrLocalLocal(_, _) => (0, 1),
        OpCode::StoreLocal(_) => (1, 1),
        OpCode::StoreLocalPop(_) => (1, 0),
        OpCode::IncrVarPop(_, _) | OpCode::IncrLocalPop(_, _) => (0, 0),
        OpCode::LappendLocal(_) => (1, 1),
        _ => crate::pass::stack_effect(op),
    }
}

/// Best-effort static callee name extraction for `DynCall { argc }` when the
/// command word was pushed as a constant immediately before the arguments.
fn callee_name_at<'a>(ops: &[OpCode], call_pc: usize, code: &'a ByteCode) -> Option<&'a str> {
    let argc = match ops.get(call_pc)? {
        OpCode::DynCall { argc } => *argc as usize,
        _ => return None,
    };
    if argc == 0 || call_pc == 0 {
        return None;
    }
    // Walk backwards to locate the command name push if the call has simple
    // constant/local arguments (covers common `fib [expr {$n - 1}]` and
    // `helper $a $b` patterns).
    let mut depth_needed = argc as i32;
    let mut i = call_pc;
    while i > 0 {
        i -= 1;
        let (pops, pushes) = op_stack_effect(&ops[i]);
        depth_needed -= pushes as i32;
        if depth_needed == 0 {
            return match ops[i] {
                OpCode::PushConst(idx) => code.constants().get(idx as usize).map(|s| s.as_str()),
                OpCode::PushConstWide(idx) => {
                    code.constants().get(idx as usize).map(|s| s.as_str())
                }
                _ => None,
            };
        }
        depth_needed += pops as i32;
        if depth_needed < 0 {
            return None;
        }
    }
    None
}

/// Calibrated cost weights (abstract nanoseconds on Wasm-hosted `rtcl.wasm`
/// running under V8 / SpiderMonkey / JavaScriptCore / Wasmtime).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CostWeights {
    /// Base cost of entering `vm_exec` bytecode loop inside `rtcl.wasm`.
    pub interp_entry: u64,
    /// Cost per bytecode op dispatched by Wasm-hosted `vm_exec`.
    pub interp_op: u64,
    /// Cost of a host/builtin Tcl command inside `rtcl.wasm`.
    pub interp_host_call: u64,

    /// Base cost of direct `call_indirect` into a fast-tier Wasm slot.
    pub wasm_entry_fast: u64,
    /// Base cost of entering a classic `run()` Wasm module (session bind).
    pub wasm_entry_classic: u64,
    /// Cost of marshalling one parameter across the Wasm slot boundary.
    pub wasm_param_marshal: u64,
    /// Cost per Wasm-inlined op compiled by the host's native Wasm JIT.
    pub wasm_inline_op: u64,
    /// Cost of an intra-module direct Wasm `call` (or fast `call_indirect`).
    pub wasm_direct_call: u64,
    /// Extra boundary cost when Wasm bounces back to a host `rtcl_jit_*` export.
    pub wasm_to_host_bounce: u64,

    /// Fixed compile + instantiate + Liftoff first-call overhead (~220 µs).
    pub compile_base: u64,
    /// Incremental compile overhead per KiB of emitted `.wasm` (~36 µs/KiB).
    pub compile_per_kb: u64,

    /// Conservative prior loop iteration count before runtime profiling.
    pub default_loop_iters: u64,
    /// Conservative amplification multiplier for self-recursive procs.
    pub recursion_factor: u64,
    /// Demotion cooldown calls before re-probing Wasm after guard-storm demotion.
    pub demote_cooldown: u32,
    /// Hysteresis ratio (in permille: 1120 = 1.12×) required to flip tiers.
    pub hysteresis_permille: u64,
}

impl Default for CostWeights {
    fn default() -> Self {
        Self {
            interp_entry: 18,
            interp_op: 28,
            interp_host_call: 95,
            wasm_entry_fast: 85,
            wasm_entry_classic: 180,
            wasm_param_marshal: 12,
            wasm_inline_op: 3,
            wasm_direct_call: 14,
            wasm_to_host_bounce: 85,
            compile_base: 220_000,
            compile_per_kb: 36_000,
            default_loop_iters: 16,
            recursion_factor: 4,
            demote_cooldown: 64,
            hysteresis_permille: 1120,
        }
    }
}

/// Lightweight per-`fn` runtime telemetry updated during execution.
#[derive(Debug, Clone, Default)]
pub struct RuntimeProfile {
    /// Total calls observed (both tiers).
    pub calls: u64,
    /// Calls executed on the Wasm tier.
    pub wasm_calls: u64,
    /// Calls executed on the interpreter tier.
    pub interp_calls: u64,
    /// Runtime guard failures observed inside Wasm (e.g., non-int/overflow
    /// hitting `binary_op` or slow host fallback).
    pub guard_fallbacks: u64,
    /// Total runtime host ABI bounces observed across Wasm calls.
    pub host_bounces: u64,
    /// Fixed-point (×16) EMA of observed loop iterations per call (0 = unmeasured).
    pub iters_ema_x16: u64,
    /// Remaining interpreter calls before re-probing Wasm after a demotion.
    pub cooldown_calls: u32,
    /// Number of dynamic Wasm → Interpret demotions triggered by guard storms.
    pub demotions: u32,
    /// Most recently selected tier (for hysteresis).
    pub last_tier: Option<ExecTier>,
}

impl RuntimeProfile {
    /// Record an interpreter execution of this `fn`.
    #[inline]
    pub fn record_interp(&mut self) {
        self.calls = self.calls.saturating_add(1);
        self.interp_calls = self.interp_calls.saturating_add(1);
        if self.cooldown_calls > 0 {
            self.cooldown_calls -= 1;
        }
        self.last_tier = Some(ExecTier::Interpret);
    }

    /// Record a Wasm execution of this `fn` along with observed guard
    /// fallbacks, host bounces, and optional loop backedge count.
    #[inline]
    pub fn record_wasm(&mut self, guard_fallbacks: u32, host_bounces: u32, backedges: u32) {
        self.calls = self.calls.saturating_add(1);
        self.wasm_calls = self.wasm_calls.saturating_add(1);
        self.guard_fallbacks = self
            .guard_fallbacks
            .saturating_add(u64::from(guard_fallbacks));
        self.host_bounces = self.host_bounces.saturating_add(u64::from(host_bounces));
        if backedges > 0 {
            let sample = u64::from(backedges) << 4;
            if self.iters_ema_x16 == 0 {
                self.iters_ema_x16 = sample;
            } else {
                // EMA alpha = 1/4: new = (3 * old + sample) / 4
                self.iters_ema_x16 = (self.iters_ema_x16 * 3 + sample) >> 2;
            }
        }
        self.last_tier = Some(ExecTier::CallWasm);
    }

    /// Average observed guard fallbacks per Wasm call (0.0 when no Wasm calls yet).
    #[inline]
    pub fn guard_fallbacks_per_call(&self) -> f64 {
        if self.wasm_calls == 0 {
            0.0
        } else {
            self.guard_fallbacks as f64 / self.wasm_calls as f64
        }
    }

    /// Average observed extra host bounces per Wasm call.
    #[inline]
    pub fn extra_guard_bounces_scaled(&self) -> u64 {
        if self.wasm_calls == 0 {
            return 0;
        }
        // Integer ceil division so even 1 guard fallback/call is felt immediately.
        self.guard_fallbacks.div_ceil(self.wasm_calls)
    }

    /// Mark a dynamic demotion from `CallWasm` back to `Interpret`.
    #[inline]
    pub fn record_demotion(&mut self, cooldown: u32) {
        self.demotions = self.demotions.saturating_add(1);
        self.cooldown_calls = cooldown;
        self.last_tier = Some(ExecTier::Interpret);
    }
}

/// Full cost breakdown and routing recommendation for a `fn`.
#[derive(Debug, Clone, PartialEq)]
pub struct CostEstimate {
    /// Estimated single-call cost on the Wasm-hosted bytecode interpreter.
    pub interp_cost: u64,
    /// Estimated single-call cost on the compiled Wasm tier.
    pub wasm_cost: u64,
    /// Estimated one-time compile + instantiate + warm-up cost.
    pub compile_cost: u64,
    /// `interp_cost - wasm_cost` (positive ⇒ Wasm is faster per call).
    pub saving_per_call: i64,
    /// Minimum call count needed to amortize `compile_cost` (`u64::MAX` if never).
    pub break_even_calls: u64,
    /// Observed guard fallback rate (fallbacks / wasm_calls).
    pub guard_fallback_rate: f64,
    /// Recommended execution tier for the next invocation.
    pub recommended_tier: ExecTier,
    /// Whether this `fn` should be compiled now (if not yet compiled).
    pub should_compile: bool,
    /// Short machine-readable explanation of the decision.
    pub reason: &'static str,
}

/// Deterministic cost oracle evaluating `Interpret` vs `CallWasm`.
#[derive(Debug, Clone, Copy, Default)]
pub struct CostOracle {
    pub weights: CostWeights,
}

impl CostOracle {
    pub const fn new(weights: &CostWeights) -> Self {
        Self { weights: *weights }
    }

    /// One-time compile + instantiate + first-call warm-up cost for `wasm_bytes`.
    #[inline]
    pub fn compile_cost(&self, wasm_bytes: u32) -> u64 {
        let kb = (u64::from(wasm_bytes) + 1023) / 1024;
        self.weights.compile_base + kb * self.weights.compile_per_kb
    }

    /// Estimate per-call execution costs and make both compile & dispatch decisions.
    pub fn evaluate(
        &self,
        features: &FnFeatures,
        profile: &RuntimeProfile,
        has_compiled_wasm: bool,
        mode: JitMode,
        eager: bool,
    ) -> CostEstimate {
        let w = &self.weights;

        // Effective iteration multiplier: measured EMA when available,
        // otherwise conservative static prior for loops / recursion.
        let est_iters = if profile.iters_ema_x16 > 0 {
            (profile.iters_ema_x16 >> 4).max(1)
        } else if features.has_loop {
            w.default_loop_iters * u64::from(features.backedge_count.min(4))
        } else if features.self_recursive {
            w.recursion_factor
        } else {
            1
        };

        // 1. Interpreter per-call cost inside rtcl.wasm.
        let interp_body = est_iters.saturating_mul(
            u64::from(features.total_ops)
                .saturating_mul(w.interp_op)
                .saturating_add(
                    u64::from(features.host_fallback_ops + features.intra_module_calls)
                        .saturating_mul(w.interp_host_call),
                ),
        );
        let interp_cost = w.interp_entry.saturating_add(interp_body);

        // 2. Compiled Wasm per-call cost (incorporating observed guard fallbacks).
        let wasm_entry = if features.fast_eligible {
            w.wasm_entry_fast
        } else {
            w.wasm_entry_classic
        }
        .saturating_add(u64::from(features.nparams).saturating_mul(w.wasm_param_marshal));

        let observed_guard_extra = profile.extra_guard_bounces_scaled();
        let effective_host_ops = u64::from(features.host_fallback_ops)
            .saturating_mul(est_iters)
            .saturating_add(observed_guard_extra);

        let wasm_body = est_iters
            .saturating_mul(
                u64::from(features.inline_fast_ops)
                    .saturating_mul(w.wasm_inline_op)
                    .saturating_add(
                        u64::from(features.intra_module_calls).saturating_mul(w.wasm_direct_call),
                    ),
            )
            .saturating_add(
                effective_host_ops.saturating_mul(w.wasm_to_host_bounce + w.interp_host_call),
            );
        let wasm_cost = wasm_entry.saturating_add(wasm_body);

        let compile_cost = self.compile_cost(features.wasm_bytes);
        let saving_per_call = (interp_cost as i64).saturating_sub(wasm_cost as i64);
        let break_even_calls = if saving_per_call > 0 {
            let raw = compile_cost.div_ceil(saving_per_call as u64);
            // Loop-bearing or recursive procs amortize quickly even on low call counts.
            if features.has_loop {
                raw.min(2)
            } else if features.self_recursive {
                raw.min(4)
            } else {
                raw.max(8)
            }
        } else {
            u64::MAX
        };

        let guard_rate = profile.guard_fallbacks_per_call();

        // Explicit mode overrides (useful for A/B benchmarking & testing).
        match mode {
            JitMode::ForceInterpret => {
                return CostEstimate {
                    interp_cost,
                    wasm_cost,
                    compile_cost,
                    saving_per_call,
                    break_even_calls,
                    guard_fallback_rate: guard_rate,
                    recommended_tier: ExecTier::Interpret,
                    should_compile: false,
                    reason: "mode=interp",
                };
            }
            JitMode::ForceWasm => {
                return CostEstimate {
                    interp_cost,
                    wasm_cost,
                    compile_cost,
                    saving_per_call,
                    break_even_calls,
                    guard_fallback_rate: guard_rate,
                    recommended_tier: if has_compiled_wasm {
                        ExecTier::CallWasm
                    } else {
                        ExecTier::Interpret
                    },
                    should_compile: !has_compiled_wasm && features.total_ops > 0,
                    reason: "mode=wasm",
                };
            }
            JitMode::Auto => {}
        }

        // Reject trivial or strictly unprofitable bodies immediately.
        if features.total_ops == 0 {
            return CostEstimate {
                interp_cost,
                wasm_cost,
                compile_cost,
                saving_per_call,
                break_even_calls,
                guard_fallback_rate: guard_rate,
                recommended_tier: ExecTier::Interpret,
                should_compile: false,
                reason: "empty-body",
            };
        }

        // Apply hysteresis around the switching boundary to prevent tier thrashing.
        let wasm_clearly_faster =
            interp_cost.saturating_mul(1000) >= wasm_cost.saturating_mul(w.hysteresis_permille);
        let interp_clearly_faster =
            wasm_cost.saturating_mul(1000) >= interp_cost.saturating_mul(w.hysteresis_permille);

        let should_compile = if has_compiled_wasm {
            false
        } else if saving_per_call <= 0 {
            false
        } else if eager {
            wasm_clearly_faster
        } else {
            // Count the current invocation as call `profile.calls + 1`.
            let next_call = profile.calls.saturating_add(1);
            wasm_clearly_faster && next_call >= break_even_calls
        };

        let (recommended_tier, reason) = if !has_compiled_wasm {
            (
                ExecTier::Interpret,
                if should_compile {
                    "compile-triggered"
                } else if saving_per_call <= 0 {
                    "interp-cheaper-static"
                } else {
                    "warming-up"
                },
            )
        } else if profile.cooldown_calls > 0 {
            (ExecTier::Interpret, "demote-cooldown")
        } else if interp_clearly_faster {
            (
                ExecTier::Interpret,
                if observed_guard_extra > 0 {
                    "demoted-guard-fallbacks"
                } else {
                    "interp-cheaper-runtime"
                },
            )
        } else if wasm_clearly_faster {
            (ExecTier::CallWasm, "wasm-faster")
        } else {
            // Inside hysteresis deadband: stick with last tier (conservative
            // default is Interpret until Wasm shows a clear margin).
            match profile.last_tier {
                Some(ExecTier::CallWasm) => (ExecTier::CallWasm, "hysteresis-stay-wasm"),
                _ => (ExecTier::Interpret, "hysteresis-stay-interp"),
            }
        };

        CostEstimate {
            interp_cost,
            wasm_cost,
            compile_cost,
            saving_per_call,
            break_even_calls,
            guard_fallback_rate: guard_rate,
            recommended_tier,
            should_compile,
            reason,
        }
    }

    /// Namespace-to-`Module` promotion rule (analogous to `unkernel`'s region
    /// formation): promote a namespace into a single multi-proc Wasm module
    /// once ≥2 hot procs in that namespace interact or ≥3 hot procs coexist.
    #[inline]
    pub const fn should_promote_module(&self, hot_procs_in_ns: usize, intra_edges: usize) -> bool {
        (hot_procs_in_ns >= 2 && intra_edges >= 1) || hot_procs_in_ns >= 3
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtcl_parser::{Compiler, ScriptUnit};
    use std::rc::Rc;

    fn compile_proc_body(params: &[&str], body: &str) -> ByteCode {
        let unit = ScriptUnit::parse(body).expect("parse body");
        Compiler::compile_unit_locals(Rc::clone(&unit.source), &unit.commands, params)
    }

    #[test]
    fn trivial_identity_proc_stays_interpreted() {
        let bc = compile_proc_body(&["x"], "return $x");
        let feat = FnFeatures::analyze(&bc, Some("id"), &[], true, None);
        let oracle = CostOracle::default();
        let est = oracle.evaluate(
            &feat,
            &RuntimeProfile::default(),
            true,
            JitMode::Auto,
            false,
        );
        assert_eq!(
            est.recommended_tier,
            ExecTier::Interpret,
            "trivial 1-op proc should prefer interpreter over Wasm boundary: {est:?}"
        );
        assert!(!est.should_compile);
    }

    #[test]
    fn host_heavy_non_loop_proc_stays_interpreted() {
        let bc = compile_proc_body(&["s"], "string length [string trim $s]");
        let feat = FnFeatures::analyze(&bc, Some("slen"), &[], true, None);
        let oracle = CostOracle::default();
        let est = oracle.evaluate(
            &feat,
            &RuntimeProfile::default(),
            true,
            JitMode::Auto,
            false,
        );
        assert_eq!(
            est.recommended_tier,
            ExecTier::Interpret,
            "host-bound string proc should stay interpreted: {est:?}"
        );
        assert!(est.wasm_cost > est.interp_cost);
    }

    #[test]
    fn numeric_loop_proc_selects_wasm_and_compiles_early() {
        let bc = compile_proc_body(
            &["n"],
            "set s 0; for {set i 0} {$i < $n} {incr i} { set s [expr {$s + $i}] }; return $s",
        );
        let feat = FnFeatures::analyze(&bc, Some("sum"), &[], true, None);
        assert!(feat.has_loop);
        let oracle = CostOracle::default();

        // Not compiled yet: after 2 calls should trigger compile.
        let mut prof = RuntimeProfile::default();
        prof.record_interp();
        let est_cold = oracle.evaluate(&feat, &prof, false, JitMode::Auto, false);
        assert!(
            est_cold.should_compile,
            "loop proc should trigger compile: {est_cold:?}"
        );

        // Once compiled: selects CallWasm.
        let est_hot = oracle.evaluate(&feat, &prof, true, JitMode::Auto, false);
        assert_eq!(est_hot.recommended_tier, ExecTier::CallWasm);
        assert!(est_hot.wasm_cost < est_hot.interp_cost);
    }

    #[test]
    fn recursive_numeric_proc_selects_wasm() {
        let bc = compile_proc_body(
            &["n"],
            "if {$n <= 1} { return $n }; set a [fib [expr {$n - 1}]]; set b [fib [expr {$n - 2}]]; return [expr {$a + $b}]",
        );
        let feat = FnFeatures::analyze(&bc, Some("fib"), &[], true, None);
        assert!(
            feat.self_recursive,
            "expected self_recursive detection: {feat:?}"
        );
        assert!(feat.intra_module_calls >= 2);
        let oracle = CostOracle::default();
        let est = oracle.evaluate(
            &feat,
            &RuntimeProfile::default(),
            true,
            JitMode::Auto,
            false,
        );
        assert_eq!(est.recommended_tier, ExecTier::CallWasm, "{est:?}");
    }

    #[test]
    fn guard_fallback_storm_demotes_to_interpreter() {
        let bc = compile_proc_body(&["a", "b"], "expr {$a + $b * 3 - $a + $b}");
        let feat = FnFeatures::analyze(&bc, Some("calc"), &[], true, None);
        let oracle = CostOracle::default();

        // Clean numeric calls → Wasm wins.
        let mut prof = RuntimeProfile::default();
        for _ in 0..10 {
            prof.record_wasm(0, 0, 0);
        }
        let clean = oracle.evaluate(&feat, &prof, true, JitMode::Auto, false);
        assert_eq!(clean.recommended_tier, ExecTier::CallWasm, "{clean:?}");

        // Guard-fallback storm (e.g. non-int/bignum strings bouncing to host binary_op).
        let mut bad_prof = RuntimeProfile::default();
        for _ in 0..10 {
            bad_prof.record_wasm(4, 4, 0);
        }
        let storm = oracle.evaluate(&feat, &bad_prof, true, JitMode::Auto, false);
        assert_eq!(
            storm.recommended_tier,
            ExecTier::Interpret,
            "high guard fallback rate must demote back to interpreter: {storm:?}"
        );
        assert_eq!(storm.reason, "demoted-guard-fallbacks");
    }

    #[test]
    fn intra_module_promotion_discounts_calls() {
        let bc = compile_proc_body(
            &["x"],
            "set a [helper1 $x]; set b [helper2 $a]; expr {$a + $b + $x * 2}",
        );
        let standalone = FnFeatures::analyze(&bc, Some("entry"), &[], true, None);
        let bundled = FnFeatures::analyze(&bc, Some("entry"), &["helper1", "helper2"], true, None);
        assert_eq!(standalone.intra_module_calls, 0);
        assert_eq!(bundled.intra_module_calls, 2);

        let oracle = CostOracle::default();
        let est_single = oracle.evaluate(
            &standalone,
            &RuntimeProfile::default(),
            true,
            JitMode::Auto,
            false,
        );
        let est_mod = oracle.evaluate(
            &bundled,
            &RuntimeProfile::default(),
            true,
            JitMode::Auto,
            false,
        );
        assert!(
            est_mod.wasm_cost < est_single.wasm_cost,
            "module bundling must lower wasm_cost via direct calls: mod={} vs single={}",
            est_mod.wasm_cost,
            est_single.wasm_cost
        );
    }

    #[test]
    fn mode_overrides_work() {
        let bc = compile_proc_body(&["x"], "return $x");
        let feat = FnFeatures::analyze(&bc, Some("id"), &[], true, None);
        let oracle = CostOracle::default();
        let fi = oracle.evaluate(
            &feat,
            &RuntimeProfile::default(),
            true,
            JitMode::ForceInterpret,
            false,
        );
        let fw = oracle.evaluate(
            &feat,
            &RuntimeProfile::default(),
            true,
            JitMode::ForceWasm,
            false,
        );
        assert_eq!(fi.recommended_tier, ExecTier::Interpret);
        assert_eq!(fw.recommended_tier, ExecTier::CallWasm);
    }
}
