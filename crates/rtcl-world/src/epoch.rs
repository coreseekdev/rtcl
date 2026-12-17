//! Module generations and the world epoch (Smalltalk-style hot swap).
//!
//! The mechanism has three moving parts:
//!
//! 1. **Epoch** — a monotonically increasing world counter. Every module
//!    version is stamped with the epoch at which it became active.
//! 2. **Staged commit** — a replacement is [`ModuleRegistry::stage`]d first
//!    (new wasm validated by the caller under `world_epoch + 1`), then
//!    [`ModuleRegistry::commit`] atomically swaps `active`. The old version
//!    becomes *retired*. The caller must also bump the interpreter's
//!    compiled-code epoch (`Interp::bump_epoch`), which invalidates bytecode
//!    units/JIT call sites guarded by `code.epoch == tier1_epoch`.
//! 3. **Quiescence** — calls acquire a [`CallToken`] carrying the epoch
//!    they entered on. A retired version is reaped only when its in-flight
//!    count drops to zero. A token whose epoch is older than the active
//!    epoch is *stale*: long-lived compiled code that checks the epoch can
//!    abandon its old path and re-dispatch through the new generation.

use std::collections::BTreeMap;

use crate::{Result, WorldError};

pub type Epoch = u64;

/// Immutable metadata of one module version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleRecord {
    pub module_id: String,
    pub version: String,
    pub kind: String,
    pub epoch: Epoch,
    pub content_hash: String,
    /// Wasm module ABI (`rtcl_module_abi()`), validated by the host.
    pub module_abi: u32,
    pub engine_abi: u32,
    pub debug_symbols: bool,
    pub active_calls: u32,
    pub retired: bool,
}

impl ModuleRecord {
    pub fn new(
        module_id: impl Into<String>,
        version: impl Into<String>,
        kind: impl Into<String>,
        epoch: Epoch,
        content_hash: impl Into<String>,
        module_abi: u32,
        engine_abi: u32,
        debug_symbols: bool,
    ) -> Self {
        Self {
            module_id: module_id.into(),
            version: version.into(),
            kind: kind.into(),
            epoch,
            content_hash: content_hash.into(),
            module_abi,
            engine_abi,
            debug_symbols,
            active_calls: 0,
            retired: false,
        }
    }
}

/// A staged (not yet active) replacement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedModule {
    pub record: ModuleRecord,
    /// Epoch the staged version will receive on commit (`world_epoch + 1`).
    pub proposed_epoch: Epoch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleSlot {
    pub module_id: String,
    pub active: ModuleRecord,
    pub staged: Option<StagedModule>,
    pub retired: Vec<ModuleRecord>,
    /// Monotonic per-module generation count (starts at 1 on first install).
    pub generation: u64,
}

/// Outcome of a successful commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitOutcome {
    pub module_id: String,
    pub previous_epoch: Option<Epoch>,
    pub epoch: Epoch,
    pub generation: u64,
    /// Retired records that had no in-flight calls and were reclaimed
    /// immediately during this commit.
    pub reaped: Vec<ModuleRecord>,
    /// True when the previous version had in-flight calls and stays in the
    /// retired list until they finish.
    pub retired_pending: bool,
}

/// A call lease. Carry it across the call and release it with
/// [`ModuleRegistry::end_call`] (the JS proxy keeps the same shape: capture
/// the active binding, run synchronously, decrement on exit).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallToken {
    pub module_id: String,
    pub epoch: Epoch,
}

/// Result of ending a call: retired versions that became quiescent.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EndCallOutcome {
    pub reaped: Vec<ModuleRecord>,
}

/// Summary returned by `snapshot_summary`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleSummary {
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

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RegistryStats {
    pub commits: u64,
    pub rollbacks: u64,
    pub reaped_versions: u64,
    pub stale_calls: u64,
    pub active_calls: u64,
}

#[derive(Debug, Clone, Default)]
pub struct ModuleRegistry {
    /// Current world epoch. Starts at 0; first install/commit moves it to 1.
    epoch: Epoch,
    slots: BTreeMap<String, ModuleSlot>,
    stats: RegistryStats,
}

impl ModuleRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn world_epoch(&self) -> Epoch {
        self.epoch
    }

    pub fn stats(&self) -> &RegistryStats {
        &self.stats
    }

    pub fn module_ids(&self) -> Vec<String> {
        self.slots.keys().cloned().collect()
    }

    pub fn active(&self, module_id: &str) -> Option<&ModuleRecord> {
        self.slots.get(module_id).map(|s| &s.active)
    }

    pub fn staged(&self, module_id: &str) -> Option<&StagedModule> {
        self.slots.get(module_id).and_then(|s| s.staged.as_ref())
    }

    pub fn slot(&self, module_id: &str) -> Option<&ModuleSlot> {
        self.slots.get(module_id)
    }

    pub fn active_epoch(&self, module_id: &str) -> Option<Epoch> {
        self.active(module_id).map(|r| r.epoch)
    }

    pub fn summaries(&self) -> Vec<ModuleSummary> {
        self.slots
            .values()
            .map(|s| ModuleSummary {
                module_id: s.active.module_id.clone(),
                version: s.active.version.clone(),
                kind: s.active.kind.clone(),
                epoch: s.active.epoch,
                content_hash: s.active.content_hash.clone(),
                module_abi: s.active.module_abi,
                engine_abi: s.active.engine_abi,
                debug_symbols: s.active.debug_symbols,
                generation: s.generation,
                active_calls: s.active.active_calls,
                retired_count: s.retired.len(),
                has_staged: s.staged.is_some(),
            })
            .collect()
    }

    /// Validate a candidate record and stage it for commit. The candidate
    /// will become active at `world_epoch + 1`.
    ///
    /// Checks: module id non-empty, ABI non-zero, and when replacing an
    /// existing module the major module ABI and engine ABI must match.
    pub fn stage(
        &mut self,
        module_id: &str,
        version: &str,
        kind: &str,
        content_hash: &str,
        module_abi: u32,
        engine_abi: u32,
        debug_symbols: bool,
    ) -> Result<Epoch> {
        if module_id.is_empty() {
            return Err(WorldError::new("module id must not be empty"));
        }
        if module_abi == 0 || engine_abi == 0 {
            return Err(WorldError::new(
                "module abi and engine abi must be non-zero",
            ));
        }
        if let Some(slot) = self.slots.get(module_id) {
            if slot.active.module_abi != module_abi {
                return Err(WorldError::new(format!(
                    "module '{module_id}' ABI change {} -> {} is not hot-swappable",
                    slot.active.module_abi, module_abi
                )));
            }
            if slot.active.engine_abi != engine_abi {
                return Err(WorldError::new(format!(
                    "module '{module_id}' engine ABI change 0x{:08x} -> 0x{:08x} is not hot-swappable",
                    slot.active.engine_abi, engine_abi
                )));
            }
        }
        if let Some(slot) = self.slots.get(module_id) {
            if let Some(staged) = &slot.staged {
                if staged.record.content_hash == content_hash && staged.record.version == version {
                    return Ok(staged.proposed_epoch);
                }
            }
        }
        let proposed_epoch = self.epoch + 1;
        let record = ModuleRecord::new(
            module_id,
            version,
            kind,
            proposed_epoch,
            content_hash,
            module_abi,
            engine_abi,
            debug_symbols,
        );
        match self.slots.get_mut(module_id) {
            Some(slot) => {
                slot.staged = Some(StagedModule {
                    record,
                    proposed_epoch,
                });
            }
            None => {
                // Inactive slot uses a placeholder active record only until
                // commit; commit replaces it and sets generation=1.
                let placeholder = ModuleRecord::new(
                    module_id,
                    "",
                    kind,
                    0,
                    "",
                    module_abi,
                    engine_abi,
                    debug_symbols,
                );
                self.slots.insert(
                    module_id.to_string(),
                    ModuleSlot {
                        module_id: module_id.to_string(),
                        active: placeholder,
                        staged: Some(StagedModule {
                            record,
                            proposed_epoch,
                        }),
                        retired: Vec::new(),
                        generation: 0,
                    },
                );
            }
        }
        Ok(proposed_epoch)
    }

    /// Atomically install the staged version. Returns an error when there is
    /// nothing staged or the staged epoch no longer matches the registry.
    pub fn commit(&mut self, module_id: &str) -> Result<CommitOutcome> {
        let Some(slot) = self.slots.get_mut(module_id) else {
            return Err(WorldError::new(format!(
                "module '{module_id}' has not been staged"
            )));
        };
        let Some(staged) = slot.staged.take() else {
            return Err(WorldError::new(format!(
                "module '{module_id}' has nothing staged"
            )));
        };
        if staged.proposed_epoch != self.epoch + 1 {
            return Err(WorldError::new(format!(
                "module '{module_id}' staged epoch {} is stale (world epoch {})",
                staged.proposed_epoch, self.epoch
            )));
        }
        let mut new_record = staged.record;
        new_record.epoch = self.epoch + 1;
        let previous_epoch = if slot.generation == 0 {
            None
        } else {
            Some(slot.active.epoch)
        };
        let mut retired_pending = false;
        let mut reaped = Vec::new();
        if previous_epoch.is_some() {
            let mut old = core::mem::replace(&mut slot.active, new_record.clone());
            old.retired = true;
            if old.active_calls == 0 {
                reaped.push(old);
            } else {
                retired_pending = true;
                slot.retired.push(old);
            }
        } else {
            slot.active = new_record.clone();
        }
        slot.generation += 1;
        slot.staged = None;
        self.epoch += 1;
        self.stats.commits += 1;
        self.stats.reaped_versions += reaped.len() as u64;
        Ok(CommitOutcome {
            module_id: module_id.to_string(),
            previous_epoch,
            epoch: new_record.epoch,
            generation: slot.generation,
            reaped,
            retired_pending,
        })
    }

    /// Drop a staged replacement without touching the active version.
    pub fn rollback(&mut self, module_id: &str) -> bool {
        let had = self
            .slots
            .get_mut(module_id)
            .and_then(|s| s.staged.take())
            .is_some();
        if had {
            self.stats.rollbacks += 1;
        }
        had
    }

    /// Unregister a module (drops active + staged + retired metadata).
    pub fn remove(&mut self, module_id: &str) -> bool {
        self.slots.remove(module_id).is_some()
    }

    /// Begin a call against the active version, capturing its epoch.
    pub fn begin_call(&mut self, module_id: &str) -> Result<CallToken> {
        let Some(slot) = self.slots.get_mut(module_id) else {
            return Err(WorldError::new(format!("unknown module '{module_id}'")));
        };
        if slot.generation == 0 {
            return Err(WorldError::new(format!(
                "module '{module_id}' is staged but not committed"
            )));
        }
        slot.active.active_calls += 1;
        self.stats.active_calls += 1;
        Ok(CallToken {
            module_id: module_id.to_string(),
            epoch: slot.active.epoch,
        })
    }

    /// Release a call lease. If the version it entered on was retired and
    /// this was its last in-flight call, the record is reaped here.
    pub fn end_call(&mut self, token: &CallToken) -> Result<EndCallOutcome> {
        let Some(slot) = self.slots.get_mut(&token.module_id) else {
            return Err(WorldError::new(format!(
                "module '{}' disappeared while a call was in flight",
                token.module_id
            )));
        };
        self.stats.active_calls = self.stats.active_calls.saturating_sub(1);
        if slot.generation > 0
            && slot.active.epoch == token.epoch
            && !slot.active.retired
            && slot.active.active_calls > 0
        {
            slot.active.active_calls -= 1;
            return Ok(EndCallOutcome::default());
        }
        // The call entered on a retired generation.
        if let Some(pos) = slot
            .retired
            .iter()
            .position(|r| r.epoch == token.epoch && r.active_calls > 0)
        {
            slot.retired[pos].active_calls -= 1;
            if slot.retired[pos].active_calls == 0 {
                let done = slot.retired.remove(pos);
                self.stats.reaped_versions += 1;
                return Ok(EndCallOutcome { reaped: vec![done] });
            }
            return Ok(EndCallOutcome::default());
        }
        Err(WorldError::new(format!(
            "module '{}' has no in-flight record for epoch {}",
            token.module_id, token.epoch
        )))
    }

    /// True when `token` entered on a generation that has since been
    /// replaced (the epoch guard signal).
    pub fn is_stale(&self, token: &CallToken) -> bool {
        self.active_epoch(&token.module_id)
            .map(|cur| cur != token.epoch)
            .unwrap_or(true)
    }

    /// True when compiled code stamped with `expected_epoch` must be
    /// invalidated because the module's active epoch moved on.
    pub fn epoch_stale(&self, module_id: &str, expected_epoch: Epoch) -> bool {
        self.active_epoch(module_id) != Some(expected_epoch)
    }

    /// Check whether any retired version is still quiescent (sanity helper
    /// used by tests/tooling); returns pending `(module_id, epoch, calls)`.
    pub fn pending_retired(&self) -> Vec<(String, Epoch, u32)> {
        self.slots
            .values()
            .flat_map(|s| {
                s.retired
                    .iter()
                    .map(move |r| (r.module_id.clone(), r.epoch, r.active_calls))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prepare(reg: &mut ModuleRegistry, version: &str) -> Epoch {
        let e = reg
            .stage("m", version, "module", "hash", 1, 0x0002_0000, false)
            .unwrap();
        e
    }

    #[test]
    fn first_install_and_second_replace() {
        let mut reg = ModuleRegistry::new();
        assert_eq!(reg.world_epoch(), 0);
        let e = prepare(&mut reg, "v1");
        assert_eq!(e, 1);
        assert!(reg.begin_call("m").is_err(), "staged must not be callable");
        let out = reg.commit("m").unwrap();
        assert_eq!(out.epoch, 1);
        assert_eq!(out.generation, 1);
        assert!(out.previous_epoch.is_none());
        assert_eq!(reg.world_epoch(), 1);

        prepare(&mut reg, "v2");
        let out = reg.commit("m").unwrap();
        assert_eq!(out.epoch, 2);
        assert_eq!(out.previous_epoch, Some(1));
        assert_eq!(out.reaped.len(), 1);
        assert_eq!(out.reaped[0].version, "v1");
        assert!(!out.retired_pending);
        assert_eq!(reg.active("m").unwrap().version, "v2");
    }

    #[test]
    fn inflight_call_keeps_old_generation_then_reaps() {
        let mut reg = ModuleRegistry::new();
        prepare(&mut reg, "v1");
        reg.commit("m").unwrap();
        let old_call = reg.begin_call("m").unwrap();
        assert_eq!(old_call.epoch, 1);

        prepare(&mut reg, "v2");
        let out = reg.commit("m").unwrap();
        assert!(out.retired_pending);
        assert!(out.reaped.is_empty());
        assert_eq!(reg.active("m").unwrap().version, "v2");
        assert!(
            reg.is_stale(&old_call),
            "old token belongs to a retired epoch"
        );
        assert_eq!(reg.pending_retired(), vec![("m".into(), 1, 1)]);

        let new_call = reg.begin_call("m").unwrap();
        assert_eq!(new_call.epoch, 2);
        assert!(!reg.is_stale(&new_call));
        reg.end_call(&new_call).unwrap();
        assert_eq!(reg.active("m").unwrap().active_calls, 0);

        let end = reg.end_call(&old_call).unwrap();
        assert_eq!(end.reaped.len(), 1);
        assert_eq!(end.reaped[0].epoch, 1);
        assert!(reg.pending_retired().is_empty());
        assert_eq!(reg.active("m").unwrap().active_calls, 0);
    }

    #[test]
    fn abi_change_and_rollback_are_rejected() {
        let mut reg = ModuleRegistry::new();
        prepare(&mut reg, "v1");
        reg.commit("m").unwrap();
        let err = reg
            .stage("m", "v2", "module", "h2", 4, 0x0002_0000, false)
            .unwrap_err();
        assert!(err.0.contains("ABI change"));
        prepare(&mut reg, "v2");
        assert!(reg.rollback("m"));
        assert!(reg.staged("m").is_none());
        assert_eq!(reg.active("m").unwrap().version, "v1");
        assert!(!reg.rollback("m"));
    }

    #[test]
    fn staged_epoch_staleness_guards_double_stage() {
        let mut reg = ModuleRegistry::new();
        prepare(&mut reg, "v1");
        reg.commit("m").unwrap();
        // Stage v2, then a different module commits and bumps world epoch.
        prepare(&mut reg, "v2");
        reg.stage("other", "o1", "module", "oh", 1, 0x0002_0000, false)
            .unwrap();
        reg.commit("other").unwrap();
        let err = reg.commit("m").unwrap_err();
        assert!(err.0.contains("stale"));
    }

    #[test]
    fn epoch_stale_signal_for_compiled_code() {
        let mut reg = ModuleRegistry::new();
        prepare(&mut reg, "v1");
        reg.commit("m").unwrap();
        let expected = reg.active_epoch("m").unwrap();
        assert!(!reg.epoch_stale("m", expected));
        prepare(&mut reg, "v2");
        // Staging alone does not invalidate code.
        assert!(!reg.epoch_stale("m", expected));
        reg.commit("m").unwrap();
        assert!(reg.epoch_stale("m", expected));
    }
}
