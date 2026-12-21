//! An isolated Tcl world: own interpreter, deterministic host services,
//! module generations, and snapshot/fork.
//!
//! `World` is the Rust-side model of the browser `RtclWorld` in
//! `crates/rtcl-wasm/www/world.js`. It owns everything a Tcl program can
//! observe — variables/procs on its private `Interp`, a deterministic
//! virtual clock (sleep advances time instead of blocking), an in-memory
//! console capture, and the [`ModuleRegistry`] epoch table — so two worlds in
//! one process/server never share mutable state through this layer.
//!
//! Convenience is the point: `World::new("id")` is one line; `snapshot()` /
//! `fork()` / `restore_state()` move state between worlds as a portable Tcl
//! script; `install_module` / `stage_module` / `commit_module` manage hot
//! replacement and automatically bump the interpreter's compiled-code epoch
//! so cached bytecode units and JIT call sites re-resolve against the new
//! generation.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use rtcl_core::host::{HostClock, HostConsole};
use rtcl_core::Interp;

use crate::epoch::{
    CallToken, CommitOutcome, EndCallOutcome, Epoch, ModuleRecord, ModuleRegistry, ModuleSummary,
    RegistryStats,
};
use crate::snapshot;
use crate::{Result, WorldError};

static NEXT_FORK: AtomicU64 = AtomicU64::new(1);

/// Deterministic world clock: starts at `start_ms`; `sleep_ms` advances the
/// virtual time by the requested duration instead of blocking the host.
/// Time-dependent Tcl code therefore runs fast and reproducibly.
#[derive(Debug, Clone)]
pub struct WorldClock {
    /// f64 位模式存 AtomicU64：虚拟钟只在解释器线程前进，但 HostClock
    /// 需 Send，原子 CAS 比 Arc<Mutex<f64>> 少一层锁与分配。
    now_bits: Arc<AtomicU64>,
}

impl WorldClock {
    pub fn new(start_ms: f64) -> Self {
        Self {
            now_bits: Arc::new(AtomicU64::new(start_ms.to_bits())),
        }
    }

    pub fn now(&self) -> f64 {
        f64::from_bits(self.now_bits.load(Ordering::Relaxed))
    }

    pub fn advance_ms(&self, ms: f64) {
        let mut cur = self.now_bits.load(Ordering::Relaxed);
        loop {
            let next = (f64::from_bits(cur) + ms).to_bits();
            match self.now_bits.compare_exchange_weak(
                cur,
                next,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }
    }

    pub fn set_ms(&self, ms: f64) {
        self.now_bits.store(ms.to_bits(), Ordering::Relaxed);
    }
}

impl HostClock for WorldClock {
    fn now_ms(&self) -> f64 {
        self.now()
    }

    fn sleep_ms(&self, ms: u64) -> std::result::Result<(), String> {
        self.advance_ms(ms as f64);
        Ok(())
    }
}

/// In-memory console capture owned by one world.
#[derive(Debug, Clone, Default)]
pub struct WorldConsole {
    stdout: Arc<Mutex<Vec<u8>>>,
    stderr: Arc<Mutex<Vec<u8>>>,
}

impl WorldConsole {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stdout_string(&self) -> String {
        String::from_utf8_lossy(&self.stdout.lock().unwrap_or_else(|e| e.into_inner())).into_owned()
    }

    pub fn stderr_string(&self) -> String {
        String::from_utf8_lossy(&self.stderr.lock().unwrap_or_else(|e| e.into_inner())).into_owned()
    }

    pub fn take_stdout(&self) -> String {
        let mut g = self.stdout.lock().unwrap_or_else(|e| e.into_inner());
        let s = String::from_utf8_lossy(&g).into_owned();
        g.clear();
        s
    }

    pub fn clear(&self) {
        self.stdout
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.stderr
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
}

impl HostConsole for WorldConsole {
    fn write_stdout(&self, s: &str) -> std::result::Result<(), String> {
        self.stdout
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend_from_slice(s.as_bytes());
        Ok(())
    }

    fn write_stderr(&self, s: &str) -> std::result::Result<(), String> {
        self.stderr
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend_from_slice(s.as_bytes());
        Ok(())
    }
}

/// Serializable view of one module version (see also JS `modules()`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleInfo {
    pub module_id: String,
    pub version: String,
    pub kind: String,
    pub epoch: Epoch,
    pub content_hash: String,
    pub module_abi: u32,
    pub engine_abi: u32,
    pub debug_symbols: bool,
    pub generation: u64,
    pub active_calls: u32,
    pub retired_count: usize,
    pub has_staged: bool,
}

impl From<ModuleSummary> for ModuleInfo {
    fn from(m: ModuleSummary) -> Self {
        Self {
            module_id: m.module_id,
            version: m.version,
            kind: m.kind,
            epoch: m.epoch,
            content_hash: m.content_hash,
            module_abi: m.module_abi,
            engine_abi: m.engine_abi,
            debug_symbols: m.debug_symbols,
            generation: m.generation,
            active_calls: m.active_calls,
            retired_count: m.retired_count,
            has_staged: m.has_staged,
        }
    }
}

/// Portable world snapshot: metadata + Tcl state delta script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorldSnapshot {
    pub world_id: String,
    pub epoch: Epoch,
    pub clock_ms: u64,
    pub modules: Vec<ModuleInfo>,
    /// Tcl script rebuilding the world's variable/proc delta.
    pub state: String,
}

impl WorldSnapshot {
    /// Deterministic text encoding (easy to store in JS/JSON as one string).
    pub fn encode_text(&self) -> String {
        let mut out = String::new();
        out.push_str("rtcl-world-snapshot v1\n");
        out.push_str(&format!("world_id={}\n", self.world_id));
        out.push_str(&format!("epoch={}\n", self.epoch));
        out.push_str(&format!("clock_ms={}\n", self.clock_ms));
        for m in &self.modules {
            out.push_str(&format!(
                "module id={} version={} kind={} epoch={} hash={} module_abi={} engine_abi={} debug={} generation={}\n",
                m.module_id,
                m.version,
                m.kind,
                m.epoch,
                m.content_hash,
                m.module_abi,
                m.engine_abi,
                if m.debug_symbols { 1 } else { 0 },
                m.generation
            ));
        }
        out.push_str(&format!("state_bytes={}\n", self.state.len()));
        out.push_str(&self.state);
        out
    }
}

/// One isolated Tcl world.
pub struct World {
    id: String,
    interp: Interp,
    registry: ModuleRegistry,
    clock: WorldClock,
    console: WorldConsole,
    baseline: BTreeMap<String, String>,
}

impl World {
    /// Construct a fresh world with default (boot) Tcl state, deterministic
    /// clock at 0ms, and an empty module registry.
    pub fn new(id: impl Into<String>) -> Self {
        Self::with_config(id, 0.001)
    }

    /// Fast virtual clock: starts at 0ms, advances by 1ms on sleeps.
    pub fn with_config(id: impl Into<String>, start_ms: f64) -> Self {
        let clock = WorldClock::new(start_ms);
        let console = WorldConsole::new();
        let mut interp = Interp::new();
        interp.set_clock(Box::new(clock.clone()));
        interp.set_console(Box::new(console.clone()));
        let mut baseline = BTreeMap::new();
        if let Ok(map) = snapshot::capture_all(&mut interp) {
            baseline = map;
        }
        Self {
            id: id.into(),
            interp,
            registry: ModuleRegistry::new(),
            clock,
            console,
            baseline,
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn interp(&self) -> &Interp {
        &self.interp
    }

    pub fn interp_mut(&mut self) -> &mut Interp {
        &mut self.interp
    }

    pub fn clock(&self) -> &WorldClock {
        &self.clock
    }

    pub fn console(&self) -> &WorldConsole {
        &self.console
    }

    pub fn now_ms(&self) -> u64 {
        self.clock.now() as u64
    }

    pub fn advance_ms(&self, ms: u64) {
        self.clock.advance_ms(ms as f64);
    }

    pub fn output(&self) -> String {
        self.console.stdout_string()
    }

    pub fn take_output(&self) -> String {
        self.console.take_stdout()
    }

    pub fn clear_output(&self) {
        self.console.clear();
    }

    /// Evaluate a Tcl script in this world, returning its result string.
    pub fn eval(&mut self, script: &str) -> Result<String> {
        let value = self
            .interp
            .eval(script)
            .map_err(|e| WorldError::new(e.to_string()))?;
        Ok(value.as_str().to_string())
    }

    // ── Module epochs / hot swap ─────────────────────────────────────────

    pub fn world_epoch(&self) -> Epoch {
        self.registry.world_epoch()
    }

    pub fn module_epoch(&self, module_id: &str) -> Option<Epoch> {
        self.registry.active_epoch(module_id)
    }

    pub fn modules(&self) -> Vec<ModuleInfo> {
        self.registry
            .summaries()
            .into_iter()
            .map(ModuleInfo::from)
            .collect()
    }

    pub fn registry(&self) -> &ModuleRegistry {
        &self.registry
    }

    pub fn registry_stats(&self) -> &RegistryStats {
        self.registry.stats()
    }

    pub fn active_module(&self, module_id: &str) -> Option<&ModuleRecord> {
        self.registry.active(module_id)
    }

    /// Stage a new module version at `world_epoch + 1`. Host tooling/wasm
    /// loader validates and instantiates the candidate while staged; no Tcl
    /// call can observe it until [`Self::commit_module`].
    pub fn stage_module(
        &mut self,
        module_id: &str,
        version: &str,
        kind: &str,
        content_hash: &str,
        module_abi: u32,
        engine_abi: u32,
        debug_symbols: bool,
    ) -> Result<Epoch> {
        self.registry.stage(
            module_id,
            version,
            kind,
            content_hash,
            module_abi,
            engine_abi,
            debug_symbols,
        )
    }

    /// Atomically activate the staged module, invalidate compiled code
    /// through the interpreter epoch, and return the commit outcome.
    pub fn commit_module(&mut self, module_id: &str) -> Result<CommitOutcome> {
        let out = self.registry.commit(module_id)?;
        // Compiled bytecode units and JIT call sites carry the epoch they
        // were produced under; bumping here invalidates any code that folded
        // or cached calls through the old module generation.
        self.interp.bump_epoch();
        Ok(out)
    }

    /// Convenience: stage + commit in one call.
    #[allow(clippy::too_many_arguments)]
    pub fn install_module(
        &mut self,
        module_id: &str,
        version: &str,
        kind: &str,
        content_hash: &str,
        module_abi: u32,
        engine_abi: u32,
        debug_symbols: bool,
    ) -> Result<CommitOutcome> {
        self.stage_module(
            module_id,
            version,
            kind,
            content_hash,
            module_abi,
            engine_abi,
            debug_symbols,
        )?;
        self.commit_module(module_id)
    }

    pub fn rollback_module(&mut self, module_id: &str) -> bool {
        self.registry.rollback(module_id)
    }

    pub fn begin_call(&mut self, module_id: &str) -> Result<CallToken> {
        self.registry.begin_call(module_id)
    }

    pub fn end_call(&mut self, token: &CallToken) -> Result<EndCallOutcome> {
        self.registry.end_call(token)
    }

    pub fn is_stale(&self, token: &CallToken) -> bool {
        self.registry.is_stale(token)
    }

    // ── World state: snapshot / restore / fork ───────────────────────────

    /// Capture a delta snapshot of the Tcl state plus module metadata and
    /// virtual clock. Restoring it into a fresh world reproduces the state
    /// without sharing storage.
    pub fn snapshot(&mut self) -> Result<WorldSnapshot> {
        let state = snapshot::capture_delta(&mut self.interp, &self.baseline)?;
        Ok(WorldSnapshot {
            world_id: self.id.clone(),
            epoch: self.registry.world_epoch(),
            clock_ms: self.clock.now() as u64,
            modules: self.modules(),
            state,
        })
    }

    /// Construct a new independent world from a snapshot. The target gets
    /// fresh host services and registry; module *metadata* is reflected as
    /// installed placeholders — hosts re-instantiate wasm module bytes from
    /// their packages as needed (the Rust `World` owns no wasm instances).
    pub fn from_snapshot(
        id: impl Into<String>,
        snap: &WorldSnapshot,
        start_clock_ms: f64,
    ) -> Result<Self> {
        let mut world = World::with_config(id, start_clock_ms);
        snapshot::restore(&mut world.interp, &snap.state)?;
        world.clock.set_ms(snap.clock_ms as f64);
        for m in &snap.modules {
            world.stage_module(
                &m.module_id,
                &m.version,
                &m.kind,
                &m.content_hash,
                m.module_abi,
                m.engine_abi,
                m.debug_symbols,
            )?;
            world.commit_module(&m.module_id)?;
        }
        Ok(world)
    }

    /// Restore this world's Tcl state from a snapshot script (metadata is
    /// left untouched). Useful after a controlled reset or module migration.
    pub fn restore_state(&mut self, state_script: &str) -> Result<()> {
        snapshot::restore(&mut self.interp, state_script)
    }

    /// Fork the world into a new independent world with the same observable
    /// Tcl state, clock reading and module registry generations.
    pub fn fork(&mut self) -> Result<World> {
        let state = snapshot::capture_delta(&mut self.interp, &self.baseline)?;
        let fork_id = format!(
            "{}#fork{}",
            self.id,
            NEXT_FORK.fetch_add(1, Ordering::Relaxed)
        );
        let mut child = World::with_config(fork_id, self.clock.now());
        snapshot::restore(&mut child.interp, &state)?;
        child.registry = self.registry.clone();
        // Forked registry metadata must start with no in-flight calls: calls
        // are thread-local execution leases, not persistent state.
        child.registry = sanitize_forked_registry(child.registry);
        Ok(child)
    }

    /// Capture the raw delta script alone (portable state payload).
    pub fn export_state_script(&mut self) -> Result<String> {
        snapshot::capture_delta(&mut self.interp, &self.baseline)
    }
}

/// Clear transient in-flight call counters on forked registry metadata.
fn sanitize_forked_registry(mut reg: ModuleRegistry) -> ModuleRegistry {
    // Rebuild from summaries so no retired/in-flight records leak into the
    // fork; active versions keep their metadata and are re-installed cleanly.
    let summaries = reg.summaries();
    let mut fresh = ModuleRegistry::new();
    for s in summaries {
        let _ = fresh.stage(
            &s.module_id,
            &s.version,
            &s.kind,
            &s.content_hash,
            s.module_abi,
            s.engine_abi,
            s.debug_symbols,
        );
        let _ = fresh.commit(&s.module_id);
    }
    reg = fresh;
    reg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolated_worlds_output_and_state() {
        let mut a = World::new("a");
        let mut b = World::new("b");
        a.eval("set who A; puts one").unwrap();
        b.eval("set who B; puts two").unwrap();
        assert_eq!(a.eval("set who").unwrap(), "A");
        assert_eq!(b.eval("set who").unwrap(), "B");
        assert_eq!(a.output(), "one\n");
        assert_eq!(b.output(), "two\n");
        assert_eq!(a.take_output(), "one\n");
        assert_eq!(a.output(), "");
        assert_eq!(b.output(), "two\n");
    }

    #[test]
    fn virtual_clock_is_deterministic_and_independent() {
        let a = World::new("a");
        let b = World::new("b");
        assert_eq!(a.now_ms(), 0);
        a.advance_ms(250);
        assert_eq!(a.now_ms(), 250);
        assert_eq!(b.now_ms(), 0);
        a.clock().sleep_ms(125).unwrap();
        assert_eq!(a.now_ms(), 375);
    }

    #[test]
    fn epoch_swap_invalidates_bytecode_and_reaps_old_generation() {
        let mut w = World::new("w");
        let e0 = w.interp().tier1_epoch();
        w.install_module("probe", "1", "module", "h1", 1, 0x0002_0000, false)
            .unwrap();
        assert_eq!(w.world_epoch(), 1);
        let epoch1 = w.module_epoch("probe").unwrap();
        assert_eq!(epoch1, 1);
        let tier_after_install = w.interp().tier1_epoch();
        assert!(tier_after_install >= e0);

        // In-flight call on generation 1.
        let old = w.begin_call("probe").unwrap();
        assert!(!w.is_stale(&old));

        w.stage_module("probe", "2", "module", "h2", 1, 0x0002_0000, false)
            .unwrap();
        let out = w.commit_module("probe").unwrap();
        assert_eq!(out.epoch, 2);
        assert!(
            out.retired_pending,
            "generation 1 still has a call in flight"
        );
        assert_eq!(w.module_epoch("probe"), Some(2));
        assert!(w.interp().tier1_epoch() > tier_after_install);
        assert!(w.is_stale(&old));
        assert_eq!(w.active_module("probe").unwrap().version, "2");
        assert_eq!(w.active_module("probe").unwrap().epoch, 2);

        let new = w.begin_call("probe").unwrap();
        assert_eq!(new.epoch, 2);
        w.end_call(&new).unwrap();
        let end = w.end_call(&old).unwrap();
        assert_eq!(end.reaped.len(), 1);
        assert_eq!(end.reaped[0].epoch, 1);
        assert!(w.registry().pending_retired().is_empty());
    }

    #[test]
    fn snapshot_restore_and_fork_are_independent() {
        let mut w = World::new("main");
        w.install_module("probe", "1", "module", "h1", 1, 0x0002_0000, false)
            .unwrap();
        w.eval(
            "set answer 42; array set table {k v}; proc twice {x} { expr {$x * 2} }; \
             namespace eval ::app { variable state ready }",
        )
        .unwrap();
        let snap = w.snapshot().unwrap();
        assert_eq!(snap.epoch, 1);
        assert_eq!(snap.modules.len(), 1);
        assert!(snap.state.contains("set ::answer"));

        let mut restored = World::from_snapshot("restored", &snap, 0.001).unwrap();
        assert_eq!(restored.eval("set answer").unwrap(), "42");
        assert_eq!(restored.eval("twice 21").unwrap(), "42");
        assert_eq!(restored.eval("set table(k)").unwrap(), "v");
        assert_eq!(restored.eval("set ::app::state").unwrap(), "ready");
        assert_eq!(restored.world_epoch(), 1);
        assert_eq!(restored.module_epoch("probe"), Some(1));

        let mut fork = w.fork().unwrap();
        assert!(fork.id().starts_with("main#fork"));
        assert_eq!(fork.eval("set answer").unwrap(), "42");
        fork.eval("set answer 99; set forked yes").unwrap();
        w.eval("set answer 7").unwrap();
        assert_eq!(w.eval("set answer").unwrap(), "7");
        assert_eq!(w.eval("info exists forked").unwrap(), "0");
        assert_eq!(fork.eval("set answer").unwrap(), "99");
        assert_eq!(w.output(), fork.output());
    }

    #[test]
    fn module_deletions_and_user_state_restore_cleanly() {
        let mut w = World::new("w");
        w.eval("proc gone {} { return x }; set gone_var 1").unwrap();
        // Delete within a world created from a baseline that had them.
        let mut w2 = World::from_snapshot(
            "w2",
            &WorldSnapshot {
                world_id: "w".into(),
                epoch: 16,
                clock_ms: 0,
                modules: vec![],
                state: "proc gone {} { return x }\nset gone_var 1".into(),
            },
            0.001,
        )
        .unwrap();
        assert_eq!(w2.eval("gone").unwrap(), "x");
        w2.eval("rename gone {}; unset gone_var").unwrap();
        let snap = w2.snapshot().unwrap();
        // Deleting user-defined entities returns the world to its boot
        // baseline: the delta is empty and a restored world matches.
        assert_eq!(snap.state, "");
        assert_eq!(w2.eval("info exists gone_var").unwrap(), "0");
        assert_eq!(w2.eval("namespace which -command ::gone").unwrap(), "");

        let mut w3 = World::from_snapshot("w3", &snap, 0.001).unwrap();
        assert_eq!(w3.eval("info exists gone_var").unwrap(), "0");
        assert_eq!(w3.eval("namespace which -command ::gone").unwrap(), "");
        let _ = w.eval("set x 1");
    }
}
