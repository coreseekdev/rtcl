//! [`VmContext`] implementation — bridges the VM executor and the interpreter.

use super::Interp;
use crate::error::{Error, Result};
use crate::interp::error_code as ec;
use crate::value::Value;
use crate::VmContext;

impl Interp {
    /// Tcl renders every arity error with the command's usage text and the
    /// **invoked** argv0 (`Tcl_WrongNumArgs(interp, 1, objv, ...)`):
    /// 1. Fill missing `usage: None` from the registry `command_meta`
    ///    (checking invoked `cmd_name` and canonical `command`).
    /// 2. Outside an active ensemble / ns-split rewrite (which owns its own
    ///    head rewrite), substitute word 0 of `command` with `tcl_quote(cmd_name)`
    ///    and freeze into `Error::WrongArgsMsg` so outer wrapper builtins
    ///    (`eval`, `uplevel`, `catch`, `if`, …) never clobber an inner
    ///    command's already-rendered wrong-args head.
    pub(crate) fn fill_wrong_args(&self, cmd_name: &str, result: Result<Value>) -> Result<Value> {
        let lookup_usage = |k: &str| -> Option<Box<str>> {
            self.command_meta
                .get(k)
                .or_else(|| k.strip_prefix("::").and_then(|b| self.command_meta.get(b)))
                .and_then(|meta| {
                    if meta.usage.is_empty() {
                        None
                    } else {
                        Some(meta.usage.into())
                    }
                })
        };
        match result {
            Err(Error::WrongNumArgs {
                command,
                expected,
                actual,
                usage,
            }) => {
                let usage = usage
                    .or_else(|| lookup_usage(cmd_name))
                    .or_else(|| lookup_usage(command.as_str()));
                if self.ens_rewrite.is_none()
                    && self.ns_split_head.is_none()
                    && !cmd_name.is_empty()
                    // ensemble 守卫（N2/icu 2026-12-14）：command 解析到
                    // **ensemble** 时跳过头词替换——ensemble 的 wrong-args
                    // 头已是**调用形**（dispatch_ensemble_resolved 用
                    // args[0] 自装），再替换 = 外层调用词误入（oracle 钉
                    // 形：冷 auto-load 的 `catch {::coldens}` →
                    // "::coldens subcommand ?arg ...?"，非 "uplevel
                    // subcommand ..."；uplevel/eval 求值面同）。builtin
                    // 面（rename 后的 split 等——f2_x15 ren-split 钉形）
                    // 保持替换（调用形 objv[0] 律）。键经
                    // find_ensemble_key 单源解析（ensemble 表键域 =
                    // 解析键，非字面 command）。
                    && !super::commands::namespace::find_ensemble_key(self, &command)
                        .is_some()
                {
                    let rewritten_cmd =
                        if crate::interp::object_system::define_cmd_prefix_active(self) {
                            command
                        } else {
                            let head = crate::value::tcl_quote(cmd_name);
                            match command.split_once(' ') {
                                Some((_, rest)) => format!("{head} {rest}"),
                                None => head,
                            }
                        };
                    return Err(Error::wrong_args_plain(&rewritten_cmd, expected, &usage));
                }
                Err(Error::WrongNumArgs {
                    command,
                    expected,
                    actual,
                    usage,
                })
            }
            Err(e)
                if self.ens_rewrite.is_none()
                    && self.ns_split_head.is_none()
                    && cmd_name.starts_with("::") =>
            {
                const P: &str = "wrong # args: should be \"";
                let msg = e.message_text();
                if let Some(rest) = msg.strip_prefix(P) {
                    let bare = cmd_name.trim_start_matches("::");
                    let first_word = rest.split([' ', '"']).next().unwrap_or("");
                    if first_word == bare && first_word != cmd_name {
                        return Err(super::commands::interp_cmd::rename_wrong_args(
                            &e, cmd_name, false,
                        ));
                    }
                }
                Err(e)
            }
            other => other,
        }
    }
}

impl VmContext for Interp {
    fn get_var(&self, name: &str) -> Result<Value> {
        Interp::get_var(self, name).cloned()
    }

    fn set_var(&mut self, name: &str, value: Value) -> Result<Value> {
        Interp::set_var(self, name, value)
    }

    fn unset_var(&mut self, name: &str) -> Result<()> {
        Interp::unset_var(self, name)
    }

    fn var_exists(&self, name: &str) -> bool {
        Interp::var_exists(self, name)
    }

    fn incr_var(&mut self, name: &str, amount: i64) -> Result<Value> {
        Interp::incr_var(self, name, amount)
    }

    fn append_var(&mut self, name: &str, value: &str) -> Result<Value> {
        let current = match Interp::get_var(self, name) {
            Ok(v) => v.clone(),
            Err(_) => Value::empty(),
        };
        let mut s = current.as_str().to_string();
        s.push_str(value);
        let new_val = Value::from_str(&s);
        Interp::set_var(self, name, new_val.clone())?;
        Ok(new_val)
    }

    fn eval_script(&mut self, script: &str) -> Result<Value> {
        self.eval(script)
    }

    fn eval_expr(&mut self, expr: &str) -> Result<Value> {
        Interp::eval_expr(self, expr)
    }

    fn charge_step(&mut self) -> Result<()> {
        Interp::charge_step(self)
    }

    fn invoke_command(&mut self, args: &[Value]) -> Result<Value> {
        if args.is_empty() {
            return Ok(Value::empty());
        }
        self.charge_step()?;
        let cmd_name = args[0].as_str();

        // N1（safe-Opt 链 2026-12-14）：abs-simple 裸键臂（eval.rs
        // dispatch ⑤ 同源，双引擎一致律）——`::leaf`（无内层 `::`）在
        // 各 facet 表上补裸键探测（`::source` → 裸键 `source` 的别名
        // 条目；oracle：子 interp 别名经 `::` 限定词调用同达）。
        let bare_name: String;
        let cmd_probe: &str = if cmd_name.starts_with("::")
            && !crate::interp::util::has_double_colon(&cmd_name[2..])
            && cmd_name.len() > 2
        {
            bare_name = cmd_name[2..].to_string();
            &bare_name
        } else {
            cmd_name
        };

        // Try user-defined procs first.  A simple name inside a
        // namespace resolves there before any bare-keyed global proc
        // (tclsh lookup order — mirrors eval.rs dispatch).
        let proc_def = if self.syms.borrow().get(self.current_namespace) != "::"
            && !cmd_name.starts_with("::")
            && !crate::interp::util::has_double_colon(cmd_name)
        {
            let qualified = super::commands::namespace::qualify(
                &self.syms.borrow().get(self.current_namespace),
                cmd_name,
            );
            self.cmd
                .proc_get(&qualified)
                .cloned()
                .or_else(|| self.cmd.proc_get(cmd_name).cloned())
        } else {
            self.cmd
                .proc_get(cmd_name)
                .or_else(|| self.cmd.proc_get(cmd_probe))
                .cloned()
        };
        if let Some(proc_def) = proc_def {
            return self.call_proc(&proc_def, args, cmd_name, None);
        }

        // Built-in commands
        if let Some(f) = self.cmd.builtin_get(cmd_name) {
            self.limits.call_depth += 1;
            let result = f(self, args);
            self.limits.call_depth -= 1;
            return self.fill_wrong_args(cmd_name, result);
        }

        // OO object/class commands (X5 facet 迁移)：键恒全限定
        // （`::C`），裸名走全局回退双形探测（eval.rs dispatch ③ 同形）。
        if let Some(f) = self
            .cmd
            .object_get(cmd_name)
            .or_else(|| self.cmd.object_get(&format!("::{}", cmd_name)))
            .or_else(|| self.cmd.object_get(cmd_probe))
        {
            self.limits.call_depth += 1;
            let result = f(self, args);
            self.limits.call_depth -= 1;
            return self.fill_wrong_args(cmd_name, result);
        }

        // An unknown command raises a fresh `TCL LOOKUP COMMAND` errorCode
        // (tclsh: `set errorCode` after `nosuchcmd` → `TCL LOOKUP COMMAND
        // nosuchcmd`).
        let name = cmd_name.to_string();
        super::commands::list::set_error_code(self, &ec::lookup_command(&name));
        Err(Error::invalid_command(name))
    }

    fn call(&mut self, cmd_id: u16, args: &[Value]) -> Result<Value> {
        self.charge_step()?;
        let func = self.resolve_cmd(cmd_id);
        match func {
            Some(f) => {
                self.limits.call_depth += 1;
                let result = f(self, args);
                self.limits.call_depth -= 1;
                let name = args.first().map(|a| a.as_str()).unwrap_or("");
                self.fill_wrong_args(name, result)
            }
            None => Err(Error::runtime(
                format!("unknown command id {}", cmd_id),
                crate::error::ErrorCode::Generic,
            )),
        }
    }
}
