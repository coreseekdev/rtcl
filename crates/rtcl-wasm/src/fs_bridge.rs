//! JsFs — the JS-side [`HostFs`] data plane (git history（原 HANDOFF §10quinter）).
//!
//! The host registers a JS object via `RtclHandle::set_fs(fs)`; its
//! methods are the data plane for `open`/`file`/`source`/`glob`/`cd`/
//! `pwd` (memory fs for demos, OPFS-sync-access-handle in a worker for
//! production).  The channel PROTOCOL face (buffering/translation/
//! reflected machinery) stays native Rust — see host.rs.
//!
//! Thread-local registries carry the JS objects (js_sys types are not
//! Send; the Rust side stores only u64 ids — the same pattern as
//! js_command.rs).  Byte transfer uses the latin-1 string trick
//! (`charCodeAt & 0xff` / `String.fromCharCode`) — fine for the Tcl
//! demo surface; binary payloads over OPFS go through typed arrays in
//! the worker form (v2).
//!
//! JS object contract (all may throw; the message becomes the Tcl error):
//! ```text
//! fs.open(path, mode)      -> file handle object (or throws)
//! fs.stat(path)            -> {size, mtime, atime, dir, file} | null
//! fs.access(path)          -> {read, write, exec}
//! fs.mkdir(path, all)
//! fs.delete(path)
//! fs.rename(src, dst)
//! fs.copy(src, dst)
//! fs.readdir(path)         -> [names]
//! fs.pwd()                 -> string
//! fs.cd(path)
//! fs.readfile(path)        -> string
//! fs.tempfile(prefix)      -> string
//! file handle:
//!   read(n) -> string|null   readline() -> string|null
//!   readall() -> string      write(s)
//!   flush()                  seek(pos, whence)  // "set"|"cur"|"end"
//!   tell() -> number         eof() -> bool      close()
//! ```

// strict lint 豁免（模块级）：wasm 单线程 JS 互操作胶水——thread_local
// RefCell 持 js_sys::Object 句柄表是 wasm-bindgen 标准模式；热路径无锁。
#![expect(
    clippy::disallowed_types,
    reason = "wasm 单线程 JS 互操作胶水：RefCell<HashMap> 句柄表为 wasm-bindgen 标准模式，热路径无锁"
)]

use std::cell::RefCell;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};

use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

use rtcl_vm::channel::Channel;
use rtcl_vm::host::HostFs;

thread_local! {
    // rustc-hash 本版 FxHashMap::default 非 const——lint 的 const 化建议
    // 不可落地（F3 批实测 E0015），expect 立案。
    #[expect(
        clippy::missing_const_for_thread_local,
        reason = "rustc-hash 本版 Default 非 const fn，const 化不可落地"
    )]
    static FS_OBJECTS: RefCell<rustc_hash::FxHashMap<u64, js_sys::Object>> =
        RefCell::new(rustc_hash::FxHashMap::default());
    #[expect(
        clippy::missing_const_for_thread_local,
        reason = "rustc-hash 本版 Default 非 const fn，const 化不可落地"
    )]
    static FILE_OBJECTS: RefCell<rustc_hash::FxHashMap<u64, js_sys::Object>> =
        RefCell::new(rustc_hash::FxHashMap::default());
    static NEXT_ID: AtomicU64 = const { AtomicU64::new(1) };
}

fn next_id() -> u64 {
    NEXT_ID.with(|n| n.fetch_add(1, Ordering::Relaxed))
}

fn js_err(e: &JsValue) -> io::Error {
    io::Error::new(io::ErrorKind::Other, super::js_command::js_error_message(e))
}

fn invoke(obj: &js_sys::Object, method: &str, args: &[&JsValue]) -> io::Result<JsValue> {
    let f = js_sys::Reflect::get(obj, &JsValue::from_str(method))
        .map_err(|e| js_err(&e))?
        .dyn_into::<js_sys::Function>()
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::Other,
                format!("fs.{} is not a function", method),
            )
        })?;
    let argv = js_sys::Array::from_iter(args.iter().map(|a| (*a).clone()));
    f.apply(&JsValue::NULL, &js_sys::Array::from(&argv))
        .map_err(|e| js_err(&e))
}

fn call_unit(obj: &js_sys::Object, method: &str, args: &[&JsValue]) -> io::Result<()> {
    invoke(obj, method, args).map(|_| ())
}

fn call_ret(obj: &js_sys::Object, method: &str, args: &[&JsValue]) -> io::Result<JsValue> {
    invoke(obj, method, args)
}

fn string_result(r: io::Result<JsValue>, what: &str) -> io::Result<String> {
    r?.as_string().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Other,
            format!("{what} did not return a string"),
        )
    })
}

/// Registered JS filesystem — Send-safe handle (object lives in TLS).
pub struct JsFs {
    id: u64,
}

impl JsFs {
    /// Register `obj` as this handle's data plane; returns the Send-safe
    /// impl to hand to `Interp::set_host_fs`.
    pub fn register(obj: js_sys::Object) -> JsFs {
        let id = next_id();
        FS_OBJECTS.with(|m| m.borrow_mut().insert(id, obj));
        JsFs { id }
    }

    fn call(&self, method: &str, args: &[&JsValue]) -> io::Result<JsValue> {
        call_ret(&fs_obj(self.id)?, method, args)
    }

    fn unit(&self, method: &str, args: &[&JsValue]) -> io::Result<()> {
        call_unit(&fs_obj(self.id)?, method, args)
    }

    fn unit_str(&self, method: &str, a: &str) -> io::Result<()> {
        self.unit(method, &[&JsValue::from_str(a)])
    }

    /// stat(path) 返回对象，否则 None。
    fn stat_obj(&self, path: &str) -> Option<JsValue> {
        let obj = fs_obj(self.id).ok()?;
        call_ret(&obj, "stat", &[&JsValue::from_str(path)])
            .ok()
            .filter(|v| v.is_object())
    }

    /// stat 对象上的布尔字段（无对象/错误/假值 = false）。
    fn stat_bool(&self, path: &str, key: &str) -> bool {
        self.stat_obj(path)
            .and_then(|v| js_sys::Reflect::get(&v, &JsValue::from_str(key)).ok())
            .is_some_and(|b| b.is_truthy())
    }

    /// access(path) 对象上的布尔字段。
    fn access_bool(&self, path: &str, key: &str) -> bool {
        let Ok(obj) = fs_obj(self.id) else {
            return false;
        };
        matches!(
            call_ret(&obj, "access", &[&JsValue::from_str(path)]),
            Ok(v) if v.is_object()
                && js_sys::Reflect::get(&v, &JsValue::from_str(key))
                    .map(|b| b.is_truthy())
                    .unwrap_or(false)
        )
    }

    /// stat(path) 数值字段。
    fn stat_number(&self, path: &str, key: &str) -> io::Result<f64> {
        let obj = fs_obj(self.id)?;
        let v = call_ret(&obj, "stat", &[&JsValue::from_str(path)])?;
        if !v.is_object() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "no such file or directory",
            ));
        }
        let n = js_sys::Reflect::get(&v, &JsValue::from_str(key)).map_err(|e| js_err(&e))?;
        Ok(n.as_f64().unwrap_or(0.0))
    }
}

impl Drop for JsFs {
    fn drop(&mut self) {
        FS_OBJECTS.with(|m| m.borrow_mut().remove(&self.id));
    }
}

fn fs_obj(id: u64) -> io::Result<js_sys::Object> {
    FS_OBJECTS.with(|m| {
        m.borrow()
            .get(&id)
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::Other, "fs bridge dropped"))
    })
}

macro_rules! fs_ro_methods {
    ($s:ident; $(fn $name:ident($($arg:ident : $ty:ty),*) -> $ret:ty = $body:expr;)*) => {
        $(fn $name(&$s, $($arg: $ty),*) -> $ret { $body })*
    };
}
macro_rules! fs_mut_methods {
    ($s:ident; $(fn $name:ident($($arg:ident : $ty:ty),*) -> $ret:ty = $body:expr;)*) => {
        $(fn $name(&mut $s, $($arg: $ty),*) -> $ret { $body })*
    };
}

impl HostFs for JsFs {
    fn open(
        &mut self,
        path: &str,
        mode: &str,
        _permissions: u32,
    ) -> io::Result<(Box<dyn Channel>, bool)> {
        let obj = fs_obj(self.id)?;
        let binary =
            mode.to_ascii_lowercase().contains("binary") || mode.to_ascii_lowercase().contains('b');
        let handle = call_ret(
            &obj,
            "open",
            &[&JsValue::from_str(path), &JsValue::from_str(mode)],
        )?;
        if !handle.is_object() {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                "fs.open did not return a file handle object",
            ));
        }
        let fid = next_id();
        FILE_OBJECTS.with(|m| {
            m.borrow_mut()
                .insert(fid, handle.dyn_into::<js_sys::Object>().unwrap())
        });
        Ok((Box::new(JsChannel { fid }), binary))
    }

    fs_ro_methods!(self;
        fn exists(path: &str) -> bool = self.stat_obj(path).is_some();
        fn is_file(path: &str) -> bool = self.stat_bool(path, "file");
        fn is_dir(path: &str) -> bool = self.stat_bool(path, "dir");
        fn size(path: &str) -> io::Result<u64> = Ok(self.stat_number(path, "size")? as u64);
        fn mtime(path: &str) -> io::Result<i64> = Ok(self.stat_number(path, "mtime")? as i64);
        fn atime(path: &str) -> io::Result<i64> = self.mtime(path);
        fn readable(path: &str) -> bool = self.access_bool(path, "read");
        fn writable(path: &str) -> bool = self.access_bool(path, "write");
        fn executable(_path: &str) -> bool = false;
    );

    fn mkdir(&mut self, path: &str, all: bool) -> io::Result<()> {
        self.unit(
            "mkdir",
            &[&JsValue::from_str(path), &JsValue::from_bool(all)],
        )
    }
    fs_mut_methods!(self;
        fn delete(path: &str) -> io::Result<()> = self.unit_str("delete", path);
        fn rename(src: &str, dst: &str) -> io::Result<()> =
            self.unit("rename", &[&JsValue::from_str(src), &JsValue::from_str(dst)]);
        fn copy(src: &str, dst: &str) -> io::Result<()> =
            self.unit("copy", &[&JsValue::from_str(src), &JsValue::from_str(dst)]);
    );
    fn list_dir(&self, path: &str) -> io::Result<Vec<String>> {
        let v = self.call("readdir", &[&JsValue::from_str(path)])?;
        let arr = js_sys::Array::try_from(v).map_err(|_| {
            io::Error::new(io::ErrorKind::Other, "fs.readdir did not return an array")
        })?;
        Ok((0..arr.length())
            .filter_map(|i| arr.get(i).as_string())
            .collect())
    }
    fn pwd(&self) -> String {
        self.call("pwd", &[])
            .ok()
            .and_then(|v| v.as_string())
            .unwrap_or_else(|| "/".into())
    }
    fs_mut_methods!(self;
        fn cd(path: &str) -> io::Result<()> = self.unit_str("cd", path);
        fn read_file(path: &str) -> io::Result<String> =
            string_result(self.call("readfile", &[&JsValue::from_str(path)]), "fs.readfile");
        fn tempfile(prefix: &str) -> io::Result<String> =
            string_result(self.call("tempfile", &[&JsValue::from_str(prefix)]), "fs.tempfile");
    );

    fn stat_full(&self, path: &str, follow: bool) -> io::Result<rtcl_vm::host::FsStat> {
        let obj = fs_obj(self.id)?;
        let follow_v = JsValue::from_bool(follow);
        let v =
            call_ret(&obj, "statfull", &[&JsValue::from_str(path), &follow_v]).or_else(|_| {
                // 契约的最小形：宿主只给 stat(path) 时由基础面合成。
                call_ret(&obj, "stat", &[&JsValue::from_str(path)])
            })?;
        if !v.is_object() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "no such file or directory",
            ));
        }
        let g = |k: &str| -> i64 {
            js_sys::Reflect::get(&v, &JsValue::from_str(k))
                .ok()
                .and_then(|n| n.as_f64())
                .unwrap_or(0.0) as i64
        };
        let truthy = |k: &str| -> bool {
            js_sys::Reflect::get(&v, &JsValue::from_str(k))
                .map(|b| b.is_truthy())
                .unwrap_or(false)
        };
        let size = g("size");
        let mtime = g("mtime");
        let atime = g("atime");
        let is_dir = truthy("dir");
        let is_file = truthy("file");
        let is_link = truthy("link");
        Ok(rtcl_vm::host::FsStat {
            size,
            mtime,
            atime,
            ctime: g("ctime"),
            dev: g("dev"),
            ino: g("ino"),
            nlink: g("nlink"),
            uid: g("uid"),
            gid: g("gid"),
            mode: g("mode"),
            blksize: g("blksize"),
            blocks: g("blocks"),
            is_dir,
            is_file,
            is_link,
            readable: true,
            writable: true,
            executable: false,
            owned: true,
        })
    }

    fn set_times(&mut self, path: &str, atime: Option<i64>, mtime: Option<i64>) -> io::Result<()> {
        let av = atime.map(JsValue::from).unwrap_or(JsValue::NULL);
        let mv = mtime.map(JsValue::from).unwrap_or(JsValue::NULL);
        self.unit("settimes", &[&JsValue::from_str(path), &av, &mv])
    }

    fn read_link(&self, path: &str) -> io::Result<String> {
        let v = self.call("readlink", &[&JsValue::from_str(path)])?;
        v.as_string()
            .ok_or_else(|| io::Error::from_raw_os_error(22))
    }
}

fn file_obj(fid: u64) -> io::Result<js_sys::Object> {
    FILE_OBJECTS.with(|m| {
        m.borrow()
            .get(&fid)
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::Other, "file handle dropped"))
    })
}

/// JS-backed channel: the handle object's methods ARE the data plane.
pub struct JsChannel {
    fid: u64,
}

impl JsChannel {
    fn call(&self, method: &str, args: &[&JsValue]) -> io::Result<JsValue> {
        call_ret(&file_obj(self.fid)?, method, args)
    }
    fn unit(&self, method: &str, args: &[&JsValue]) -> io::Result<()> {
        call_unit(&file_obj(self.fid)?, method, args)
    }
}

impl Channel for JsChannel {
    fn read_bytes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let v = self.call("read", &[&JsValue::from(buf.len() as u32)])?;
        let Some(s) = v.as_string() else { return Ok(0) };
        if s.is_empty() {
            return Ok(0);
        }
        let n = buf.len().min(s.chars().count());
        for (i, c) in s.chars().take(n).enumerate() {
            buf[i] = (c as u32) as u8;
        }
        Ok(n)
    }

    fn read_line(&mut self) -> io::Result<Option<String>> {
        let v = self.call("readline", &[])?;
        Ok(if v.is_null() || v.is_undefined() {
            None
        } else {
            v.as_string()
        })
    }

    fn read_all(&mut self) -> io::Result<String> {
        self.call("readall", &[])?
            .as_string()
            .ok_or_else(|| io::Error::new(io::ErrorKind::Other, "readall did not return a string"))
    }

    fn write_bytes(&mut self, data: &[u8]) -> io::Result<usize> {
        let s: String = data.iter().map(|&b| b as char).collect();
        self.unit("write", &[&JsValue::from_str(&s)])?;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.unit("flush", &[])
    }

    fn seek(&mut self, whence: io::SeekFrom) -> io::Result<u64> {
        let (wh, pos) = match whence {
            io::SeekFrom::Start(p) => ("set", p as f64),
            io::SeekFrom::End(o) => ("end", o as f64),
            io::SeekFrom::Current(o) => ("cur", o as f64),
        };
        let v = self.call("seek", &[&JsValue::from(pos), &JsValue::from_str(wh)])?;
        Ok(v.as_f64().unwrap_or(0.0) as u64)
    }

    fn tell(&mut self) -> io::Result<u64> {
        let v = self.call("tell", &[])?;
        Ok(v.as_f64().unwrap_or(0.0) as u64)
    }

    fn eof(&self) -> bool {
        matches!(self.call("eof", &[]), Ok(v) if v.is_truthy())
    }

    fn close(self: Box<Self>) -> io::Result<()> {
        self.unit("close", &[])?;
        FILE_OBJECTS.with(|m| m.borrow_mut().remove(&self.fid));
        Ok(())
    }

    fn is_readable(&self) -> bool {
        true
    }
    fn is_writable(&self) -> bool {
        true
    }
    fn channel_type(&self) -> &'static str {
        "jsfs"
    }
}
