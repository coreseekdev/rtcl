//! Tcl 9.1 internal platform stub table (tclIntPlatStubs).
//!
//! Layout mirrors Tcl 9.1 generic/tclIntPlatDecls.h (magic + hooks + 31 slots,
//! 0..30).  File/pipe/temp-file helpers use small Rust-owned handles; channel
//! and process-creation slots are present but report null/TCL_ERROR when the
//! underlying Tcl channel/process machinery is not available in the C bridge.

use std::ffi::CStr;
use std::os::raw::{c_char, c_int, c_short, c_ulong, c_void};
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;
use crate::stubs_generated::TCL_STUB_MAGIC;

pub type TclFile = *mut c_void;

#[repr(C)]
pub struct TclIntPlatStubs {
    pub magic: c_int,
    pub hooks: *const c_void,
    pub slots: [*const c_void; 31],
}

fn unique_suffix() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id() as u64;
    (pid << 20) ^ n
}

fn path_from_bytes(bytes: &[u8]) -> std::path::PathBuf {
    #[cfg(unix)]
    {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        std::path::PathBuf::from(OsString::from_vec(bytes.to_vec()))
    }
    #[cfg(not(unix))]
    {
        std::path::PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
    }
}

fn create_temp_file(
    dir: Option<&[u8]>,
    base: Option<&[u8]>,
    ext: Option<&[u8]>,
) -> std::io::Result<(std::fs::File, std::path::PathBuf)> {
    use std::fs::OpenOptions;
    let dir = match dir {
        Some(d) if !d.is_empty() => path_from_bytes(d),
        _ => std::env::temp_dir(),
    };
    let base: &[u8] = match base {
        Some(b) if !b.is_empty() => b,
        _ => b"tcl",
    };
    let ext = ext.unwrap_or(b"");
    let mut last_err = None;
    for _ in 0..1024 {
        let mut name = Vec::with_capacity(base.len() + ext.len() + 24);
        name.extend_from_slice(base);
        name.push(b'_');
        name.extend_from_slice(unique_suffix().to_string().as_bytes());
        name.extend_from_slice(ext);
        let path = dir.join(path_from_bytes(&name));
        match OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((file, path)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                last_err = Some(e);
                continue;
            }
            Err(e) => return Err(e),
        }
    }
    Err(last_err.unwrap_or_else(|| std::io::Error::other("temporary file collision")))
}

#[no_mangle]
pub unsafe extern "C" fn tclpCloseFile(file: TclFile) -> c_int {
    if file.is_null() {
        return -1;
    }
    let f = Box::from_raw(file as *mut std::fs::File);
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let fd = f.as_raw_fd();
        if fd <= 2 {
            std::mem::forget(f);
            return 0;
        }
    }
    drop(f);
    0
}

#[no_mangle]
pub unsafe extern "C" fn tclpCreateCommandChannel(
    _read_file: TclFile,
    _write_file: TclFile,
    _error_file: TclFile,
    _num_pids: usize,
    _pid_ptr: *mut *mut c_void,
) -> *mut c_void {
    ptr::null_mut()
}

#[no_mangle]
pub unsafe extern "C" fn tclpCreatePipe(
    read_pipe: *mut TclFile,
    write_pipe: *mut TclFile,
) -> c_int {
    if read_pipe.is_null() || write_pipe.is_null() {
        return 0;
    }
    #[cfg(unix)]
    {
        use std::os::unix::io::FromRawFd;
        extern "C" {
            fn pipe(fds: *mut c_int) -> c_int;
        }
        let mut fds = [-1 as c_int; 2];
        if pipe(fds.as_mut_ptr()) != 0 {
            return 0;
        }
        let rf = Box::into_raw(Box::new(std::fs::File::from_raw_fd(fds[0])));
        let wf = Box::into_raw(Box::new(std::fs::File::from_raw_fd(fds[1])));
        *read_pipe = rf as TclFile;
        *write_pipe = wf as TclFile;
        1
    }
    #[cfg(not(unix))]
    {
        let _ = (read_pipe, write_pipe);
        0
    }
}

#[no_mangle]
pub unsafe extern "C" fn tclWinGetTclInstance() -> *mut c_void {
    ptr::null_mut()
}

#[no_mangle]
pub unsafe extern "C" fn tclUnixWaitForFile(fd: c_int, mask: c_int, timeout: c_int) -> c_int {
    #[cfg(unix)]
    {
        #[repr(C)]
        struct PollFd {
            fd: c_int,
            events: c_short,
            revents: c_short,
        }
        extern "C" {
            fn poll(fds: *mut PollFd, nfds: c_ulong, timeout: c_int) -> c_int;
        }
        const TCL_READABLE: c_int = 1 << 1;
        const TCL_WRITABLE: c_int = 1 << 2;
        const TCL_EXCEPTION: c_int = 1 << 3;
        const POLLIN: c_short = 0x001;
        const POLLOUT: c_short = 0x004;
        const POLLERR: c_short = 0x008;
        const POLLHUP: c_short = 0x010;
        let mut pfd = PollFd {
            fd,
            events: 0,
            revents: 0,
        };
        if (mask & TCL_READABLE) != 0 {
            pfd.events |= POLLIN | POLLHUP;
        }
        if (mask & TCL_WRITABLE) != 0 {
            pfd.events |= POLLOUT;
        }
        if (mask & TCL_EXCEPTION) != 0 {
            pfd.events |= POLLERR;
        }
        let rc = poll(&mut pfd, 1, timeout);
        if rc <= 0 {
            return 0;
        }
        let mut result = 0;
        if (pfd.revents & (POLLIN | POLLHUP)) != 0 && (mask & TCL_READABLE) != 0 {
            result |= TCL_READABLE;
        }
        if (pfd.revents & POLLOUT) != 0 && (mask & TCL_WRITABLE) != 0 {
            result |= TCL_WRITABLE;
        }
        if (pfd.revents & POLLERR) != 0 && (mask & TCL_EXCEPTION) != 0 {
            result |= TCL_EXCEPTION;
        }
        result
    }
    #[cfg(not(unix))]
    {
        let _ = (fd, mask, timeout);
        0
    }
}

#[no_mangle]
pub unsafe extern "C" fn tclpMakeFile(_channel: *mut c_void, _direction: c_int) -> TclFile {
    ptr::null_mut()
}

#[no_mangle]
pub unsafe extern "C" fn tclpOpenFile(fname: *const c_char, mode: c_int) -> TclFile {
    if fname.is_null() {
        return ptr::null_mut();
    }
    #[cfg(unix)]
    {
        use std::os::unix::io::FromRawFd;
        extern "C" {
            fn open(path: *const c_char, flags: c_int, ...) -> c_int;
        }
        let fd = open(fname, mode, 0o666 as c_int);
        if fd < 0 {
            return ptr::null_mut();
        }
        let f = std::fs::File::from_raw_fd(fd);
        Box::into_raw(Box::new(f)) as TclFile
    }
    #[cfg(not(unix))]
    {
        let _ = (fname, mode);
        ptr::null_mut()
    }
}

#[no_mangle]
pub unsafe extern "C" fn tclpGetPid(pid: *mut c_void) -> TclSize {
    pid as usize as TclSize
}

#[no_mangle]
pub unsafe extern "C" fn tclpCreateTempFile(contents: *const c_char) -> TclFile {
    use std::io::{Seek, SeekFrom, Write};
    match create_temp_file(None, None, None) {
        Ok((mut file, path)) => {
            if !contents.is_null() {
                let bytes = CStr::from_ptr(contents).to_bytes();
                if file.write_all(bytes).is_err() {
                    return ptr::null_mut();
                }
                if file.seek(SeekFrom::Start(0)).is_err() {
                    return ptr::null_mut();
                }
            }
            let _ = std::fs::remove_file(&path);
            Box::into_raw(Box::new(file)) as TclFile
        }
        Err(_) => ptr::null_mut(),
    }
}

#[no_mangle]
pub unsafe extern "C" fn tclGetAndDetachPids(_interp: *mut TclInterp, _chan: *mut c_void) {}

#[no_mangle]
pub unsafe extern "C" fn tclpCreateProcess(
    interp: *mut TclInterp,
    _argc: usize,
    _argv: *const *const c_char,
    _input_file: TclFile,
    _output_file: TclFile,
    _error_file: TclFile,
    _pid_ptr: *mut *mut c_void,
) -> c_int {
    super::set_error(interp, "process creation is not supported by this host")
}

#[no_mangle]
pub unsafe extern "C" fn tclpIsAtty(fd: c_int) -> bool {
    #[cfg(unix)]
    {
        extern "C" {
            fn isatty(fd: c_int) -> c_int;
        }
        isatty(fd) != 0
    }
    #[cfg(windows)]
    {
        extern "C" {
            fn _isatty(fd: c_int) -> c_int;
        }
        _isatty(fd) != 0
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = fd;
        false
    }
}

#[no_mangle]
pub unsafe extern "C" fn tclUnixCopyFile(
    src: *const c_char,
    dst: *const c_char,
    _stat_buf_ptr: *const c_void,
    _dont_copy_atts: c_int,
) -> c_int {
    if src.is_null() || dst.is_null() {
        return TCL_ERROR;
    }
    let s = path_from_bytes(CStr::from_ptr(src).to_bytes());
    let d = path_from_bytes(CStr::from_ptr(dst).to_bytes());
    match std::fs::copy(&s, &d) {
        Ok(_) => TCL_OK,
        Err(_) => TCL_ERROR,
    }
}

#[no_mangle]
pub unsafe extern "C" fn tclWinAddProcess(_h_process: *mut c_void, _id: TclSize) {}

#[no_mangle]
pub unsafe extern "C" fn tclWinNoBackslash(path: *mut c_char) -> *mut c_char {
    if path.is_null() {
        return ptr::null_mut();
    }
    let mut p = path;
    while *p != 0 {
        if *p as u8 == b'\\' {
            *p = b'/' as c_char;
        }
        p = p.add(1);
    }
    path
}

#[no_mangle]
pub unsafe extern "C" fn tclWinFlushDirtyChannels() {}

#[no_mangle]
pub unsafe extern "C" fn tclWinCPUID(index: c_int, regs: *mut c_int) -> c_int {
    if regs.is_null() {
        return TCL_ERROR;
    }
    #[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
    {
        #[cfg(target_arch = "x86_64")]
        use core::arch::x86_64::__cpuid_count;
        #[cfg(target_arch = "x86")]
        use core::arch::x86::__cpuid_count;
        let r = __cpuid_count(index as u32, 0);
        *regs.add(0) = r.eax as c_int;
        *regs.add(1) = r.ebx as c_int;
        *regs.add(2) = r.ecx as c_int;
        *regs.add(3) = r.edx as c_int;
        TCL_OK
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "x86")))]
    {
        let _ = index;
        TCL_ERROR
    }
}

#[no_mangle]
pub unsafe extern "C" fn tclUnixOpenTemporaryFile(
    dir_obj: *mut TclObj,
    basename_obj: *mut TclObj,
    extension_obj: *mut TclObj,
    resulting_name_obj: *mut TclObj,
) -> c_int {
    let dir = if dir_obj.is_null() {
        None
    } else {
        Some(obj_bytes(dir_obj).to_vec())
    };
    let base = if basename_obj.is_null() {
        None
    } else {
        Some(obj_bytes(basename_obj).to_vec())
    };
    let ext = if extension_obj.is_null() {
        None
    } else {
        Some(obj_bytes(extension_obj).to_vec())
    };
    match create_temp_file(dir.as_deref(), base.as_deref(), ext.as_deref()) {
        Ok((file, path)) => {
            if resulting_name_obj.is_null() {
                let _ = std::fs::remove_file(&path);
            } else {
                #[cfg(unix)]
                {
                    use std::os::unix::ffi::OsStrExt;
                    crate::set_obj_bytes(resulting_name_obj, path.as_os_str().as_bytes());
                }
                #[cfg(not(unix))]
                {
                    let text = path.to_string_lossy().into_owned();
                    crate::set_obj_string(resulting_name_obj, &text);
                }
            }
            #[cfg(unix)]
            {
                use std::os::unix::io::IntoRawFd;
                file.into_raw_fd() as c_int
            }
            #[cfg(not(unix))]
            {
                let _ = file;
                -1
            }
        }
        Err(_) => -1,
    }
}

pub fn empty_int_plat_stubs() -> TclIntPlatStubs {
    TclIntPlatStubs {
        magic: TCL_STUB_MAGIC,
        hooks: ptr::null(),
        slots: [ptr::null(); 31],
    }
}

pub fn fill_int_plat_stubs(s: &mut TclIntPlatStubs) {
    let slots: [(usize, *const c_void); 18] = [
        (1, tclpCloseFile as *const () as *const c_void),
        (2, tclpCreateCommandChannel as *const () as *const c_void),
        (3, tclpCreatePipe as *const () as *const c_void),
        (4, tclWinGetTclInstance as *const () as *const c_void),
        (5, tclUnixWaitForFile as *const () as *const c_void),
        (6, tclpMakeFile as *const () as *const c_void),
        (7, tclpOpenFile as *const () as *const c_void),
        (8, tclpGetPid as *const () as *const c_void),
        (9, tclpCreateTempFile as *const () as *const c_void),
        (11, tclGetAndDetachPids as *const () as *const c_void),
        (15, tclpCreateProcess as *const () as *const c_void),
        (16, tclpIsAtty as *const () as *const c_void),
        (17, tclUnixCopyFile as *const () as *const c_void),
        (20, tclWinAddProcess as *const () as *const c_void),
        (24, tclWinNoBackslash as *const () as *const c_void),
        (27, tclWinFlushDirtyChannels as *const () as *const c_void),
        (29, tclWinCPUID as *const () as *const c_void),
        (30, tclUnixOpenTemporaryFile as *const () as *const c_void),
    ];
    for (idx, fp) in slots {
        s.slots[idx] = fp;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::*;
    use std::io::{Read, Seek, SeekFrom, Write};
    use std::os::unix::io::{AsRawFd, FromRawFd};

    #[test]
    fn int_plat_stubs_work() {
        unsafe {
            let interp = Tcl_CreateInterp();
            assert!(!Tcl_InitStubs(
                interp,
                b"9.1\0".as_ptr() as *const c_char,
                0,
                crate::stubs_generated::TCL_STUB_MAGIC,
            )
            .is_null());

            // Open/close file handle.
            let devnull = CString::new("/dev/null").unwrap();
            let f = tclpOpenFile(devnull.as_ptr(), 0);
            assert!(!f.is_null());
            assert_eq!(tclpCloseFile(f), 0);
            assert_eq!(tclpCloseFile(ptr::null_mut()), -1);

            // Create temp file with contents, read back, close.
            let contents = CString::new("hello temp").unwrap();
            let tf = tclpCreateTempFile(contents.as_ptr());
            assert!(!tf.is_null());
            let mut reader = &*(tf as *const std::fs::File) as &std::fs::File;
            let mut text = String::new();
            {
                let mut r = reader.try_clone().unwrap();
                r.seek(SeekFrom::Start(0)).unwrap();
                r.read_to_string(&mut text).unwrap();
            }
            assert_eq!(text, "hello temp");
            assert_eq!(tclpCloseFile(tf), 0);
            let _ = &mut reader;

            // Pipe creation, write/read and wait readiness.
            let mut rp: TclFile = ptr::null_mut();
            let mut wp: TclFile = ptr::null_mut();
            assert_eq!(tclpCreatePipe(&mut rp, &mut wp), 1);
            assert!(!rp.is_null() && !wp.is_null());
            let wf = &*(wp as *const std::fs::File);
            let mut wclone = wf.try_clone().unwrap();
            wclone.write_all(b"ping").unwrap();
            let readable = tclUnixWaitForFile(
                (*(rp as *const std::fs::File)).as_raw_fd(),
                1 << 1,
                1000,
            );
            assert_ne!(readable & (1 << 1), 0);
            let mut buf = [0u8; 4];
            let mut rclone = (*(rp as *const std::fs::File)).try_clone().unwrap();
            rclone.read_exact(&mut buf).unwrap();
            assert_eq!(&buf, b"ping");
            assert_eq!(tclpCloseFile(rp), 0);
            assert_eq!(tclpCloseFile(wp), 0);

            // isatty / platform no-ops / pid cast.
            assert!(!tclpIsAtty(-1));
            assert!(tclWinGetTclInstance().is_null());
            assert!(tclpMakeFile(ptr::null_mut(), 0).is_null());
            assert!(tclpCreateCommandChannel(
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                0,
                ptr::null_mut()
            )
            .is_null());
            tclGetAndDetachPids(interp, ptr::null_mut());
            tclWinAddProcess(ptr::null_mut(), 0);
            tclWinFlushDirtyChannels();
            assert_eq!(tclpGetPid(4321usize as *mut c_void), 4321);
            assert_eq!(
                tclpCreateProcess(
                    interp,
                    0,
                    ptr::null(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut()
                ),
                TCL_ERROR
            );

            // Copy file.
            let dir = std::env::temp_dir();
            let src_path = dir.join(format!("rtcl_capi_src_{}.txt", std::process::id()));
            let dst_path = dir.join(format!("rtcl_capi_dst_{}.txt", std::process::id()));
            std::fs::write(&src_path, b"copyme").unwrap();
            let src_c = CString::new(src_path.to_string_lossy().as_ref()).unwrap();
            let dst_c = CString::new(dst_path.to_string_lossy().as_ref()).unwrap();
            assert_eq!(
                tclUnixCopyFile(src_c.as_ptr(), dst_c.as_ptr(), ptr::null(), 0),
                TCL_OK
            );
            assert_eq!(std::fs::read(&dst_path).unwrap(), b"copyme");
            let _ = std::fs::remove_file(&src_path);
            let _ = std::fs::remove_file(&dst_path);

            // Windows helpers.
            let mut slash = [b'a' as c_char, b'\\' as c_char, b'b' as c_char, 0];
            let ret = tclWinNoBackslash(slash.as_mut_ptr());
            assert_eq!(ret, slash.as_mut_ptr());
            assert_eq!(CStr::from_ptr(slash.as_ptr()).to_str().unwrap(), "a/b");
            let mut regs = [0 as c_int; 4];
            #[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
            assert_eq!(tclWinCPUID(0, regs.as_mut_ptr()), TCL_OK);
            #[cfg(not(any(target_arch = "x86_64", target_arch = "x86")))]
            assert_eq!(tclWinCPUID(0, regs.as_mut_ptr()), TCL_ERROR);

            // Temp file with resulting name.
            let dir_obj = Tcl_NewStringObj(b"/tmp\0".as_ptr() as *const c_char, -1);
            let base_obj = Tcl_NewStringObj(b"rtcl_base\0".as_ptr() as *const c_char, -1);
            let ext_obj = Tcl_NewStringObj(b".dat\0".as_ptr() as *const c_char, -1);
            let name_obj = Tcl_NewObj();
            let fd = tclUnixOpenTemporaryFile(
                dir_obj,
                base_obj,
                ext_obj,
                name_obj,
            );
            assert!(fd >= 0);
            let name = obj_string(name_obj);
            assert!(name.contains("rtcl_base_"));
            assert!(name.ends_with(".dat"));
            let file = std::fs::File::from_raw_fd(fd);
            drop(file);
            let _ = std::fs::remove_file(name);
            let fd2 = tclUnixOpenTemporaryFile(
                dir_obj,
                base_obj,
                ext_obj,
                ptr::null_mut(),
            );
            assert!(fd2 >= 0);
            let file2 = std::fs::File::from_raw_fd(fd2);
            drop(file2);

            Tcl_DeleteInterp(interp);
        }
    }
}
