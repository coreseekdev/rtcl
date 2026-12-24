//! [`VmContext`] implementation — bridges the VM executor and the interpreter.

use super::Interp;
use crate::error::{Error, Result};
use crate::interp::error_code as ec;
use crate::types::{fn_rows, mut_methods, ref_methods};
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
    pub fn fill_wrong_args(&mut self, cmd_name: &str, result: Result<Value>) -> Result<Value> {
        let lookup_usage = |k: &str| -> Option<Box<str>> {
            self.cmd_meta_get(k)
                .or_else(|| k.strip_prefix("::").and_then(|b| self.cmd_meta_get(b)))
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
                    && !super::commands::namespace::find_ensemble_key(self, &command).is_some()
                {
                    let rewritten_cmd = if crate::interp::extensions::define_prefix_active(self) {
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
    ref_methods! {
        fn get_var(s, name: &str) -> Result<Value> {
            Interp::get_var(s, name).cloned()
        }
        fn var_exists(s, name: &str) -> bool {
            Interp::var_exists(s, name)
        }
    }
    mut_methods! {
        fn set_var(s, name: &str, value: Value) -> Result<Value> {
            Interp::set_var(s, name, value)
        }
        fn unset_var(s, name: &str) -> Result<()> {
            Interp::unset_var(s, name)
        }
        fn incr_var(s, name: &str, amount: i64) -> Result<Value> {
            Interp::incr_var(s, name, amount)
        }
        fn eval_script(s, script: &str) -> Result<Value> {
            s.eval(script)
        }
        fn eval_expr(s, expr: &str) -> Result<Value> {
            Interp::eval_expr(s, expr)
        }
        fn charge_step(s) -> Result<()> {
            Interp::charge_step(s)
        }
    }

    mut_methods! {
        fn append_var(s, name: &str, value: &str) -> Result<Value> {
            let mut text = Interp::get_var(s, name)
                .map(|v| v.as_str().to_string())
                .unwrap_or_default();
            text.push_str(value);
            let new_val = Value::from_str(&text);
            Interp::set_var(s, name, new_val.clone())?;
            Ok(new_val)
        }
    }

    fn invoke_command(&mut self, args: &[Value]) -> Result<Value> {
        if args.is_empty() {
            return Ok(Value::empty());
        }
        self.charge_step()?;
        let cmd_name = args[0].as_str();
        let cmd_probe = cmd_name
            .strip_prefix("::")
            .filter(|rest| !rest.is_empty() && !crate::interp::util::has_double_colon(rest))
            .unwrap_or(cmd_name);
        let ns = self.syms.borrow();
        let ns_name = ns.get(self.current_namespace);
        let proc_def = if ns_name != "::"
            && !cmd_name.starts_with("::")
            && !crate::interp::util::has_double_colon(cmd_name)
        {
            let qualified = super::commands::namespace::qualify(ns_name, cmd_name);
            drop(ns);
            self.cmd
                .proc_get(&qualified)
                .cloned()
                .or_else(|| self.cmd.proc_get(cmd_name).cloned())
        } else {
            drop(ns);
            self.cmd
                .proc_get(cmd_name)
                .or_else(|| self.cmd.proc_get(cmd_probe))
                .cloned()
        };
        if let Some(proc_def) = proc_def {
            return self.call_proc(&proc_def, args, cmd_name, None);
        }
        if let Some(f) = self.cmd.builtin_get(cmd_name) {
            self.limits.call_depth += 1;
            let result = f(self, args);
            self.limits.call_depth -= 1;
            return self.fill_wrong_args(cmd_name, result);
        }
        let obj_key = format!("::{cmd_name}");
        if let Some(f) = self
            .cmd
            .object_get(cmd_name)
            .or_else(|| self.cmd.object_get(&obj_key))
            .or_else(|| self.cmd.object_get(cmd_probe))
        {
            self.limits.call_depth += 1;
            let result = f(self, args);
            self.limits.call_depth -= 1;
            return self.fill_wrong_args(cmd_name, result);
        }
        let name = cmd_name.to_string();
        super::commands::list::set_error_code(self, &ec::lookup_command(&name));
        Err(Error::invalid_command(name))
    }

    mut_methods! {
        fn call(s, cmd_id: u16, args: &[Value]) -> Result<Value> {
            s.charge_step()?;
            match s.resolve_cmd(cmd_id) {
                Some(f) => {
                    s.limits.call_depth += 1;
                    let result = f(s, args);
                    s.limits.call_depth -= 1;
                    let name = args.first().map(|a| a.as_str()).unwrap_or("");
                    s.fill_wrong_args(name, result)
                }
                None => Err(Error::runtime(
                    format!("unknown command id {}", cmd_id),
                    crate::error::ErrorCode::Generic,
                )),
            }
        }
    }
}
