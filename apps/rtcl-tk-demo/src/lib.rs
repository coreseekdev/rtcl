//! Engine-thread Tcl/Tk setup for the GTK4 demo and its headless tests.
//!
//! Tcl is single-threaded and must live on the nsh engine thread (the UI
//! thread); `DemoApp` creates it on first render.  The native entry point is
//! `main.rs`; tests mount the same component with `nsh-testing`.

use nsh_core::prelude::*;
use rtcl_core::Interp;
use std::cell::RefCell;

/// A small form exercising the M1b surface: `-textvariable`, entry
/// editing, checkbutton, scale, listbox, `bind` and `after`.
pub const DEMO: &str = include_str!("assets/demo.tcl");

/// A classic grid/pack form, close to what a Tk tutorial app looks like.
/// A 24x24 blue PNG for the classic demo's embedded image.
pub const DEMO_PNG: &[u8] = include_bytes!("assets/demo.png");

pub const CLASSIC: &str = include_str!("assets/classic.tcl");

thread_local! {
    /// The engine-thread interpreter.  Created on the first render so the
    /// GTK runner and headless nsh-testing share exactly one setup.
    pub static INTERP: RefCell<Option<Interp>> = const { RefCell::new(None) };
}

pub fn ensure_tcl() {
    ensure_tcl_script(&DEMO.replace("__DEMO_PNG__", &demo_png_path()));
}

pub fn ensure_tcl_script(script: &str) {
    let fresh = INTERP.with(|cell| {
        if cell.borrow().is_some() {
            return false;
        }
        let mut slot = cell.borrow_mut();
        // Store first: tk-runtime records the Interp address as the active
        // engine-thread interpreter, so the value must already live in its
        // stable TLS slot (a stack Interp moved afterwards would leave a
        // dangling active pointer).
        let interp = slot.insert(Interp::new());
        rtcl_tk_runtime::install(interp);
        if let Err(e) = interp.eval(script) {
            eprintln!("demo script: {e}");
        }
        drop(slot);
        true
    });
    if fresh {
        rtcl_tk_nsh::install_backend();
    }
}

/// Writes [`DEMO_PNG`] where the app can read it back and returns the path
/// with forward slashes (a Windows path's backslashes are escapes in a Tcl
/// word).  Android apps cannot write the system temp dir; their own files
/// dir (named after the process, i.e. the package) always is writable.
pub fn demo_png_path() -> String {
    let dir = if cfg!(target_os = "android") {
        let package = std::fs::read_to_string("/proc/self/cmdline")
            .ok()
            .and_then(|s| s.split(['\0', ':']).next().map(str::to_string))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "dev.rtcl.tkapp".to_string());
        std::path::PathBuf::from(format!("/data/data/{package}/files"))
    } else {
        std::env::temp_dir()
    };
    std::fs::create_dir_all(&dir).ok();
    let photo = dir.join("rtcl-demo.png");
    std::fs::write(&photo, DEMO_PNG).ok();
    photo.to_string_lossy().replace('\\', "/")
}

#[component]
pub fn DemoApp() -> impl IntoElement {
    // Substitute BEFORE the first script install (ensure_tcl would install
    // the unsubstituted demo and win the interp slot).
    ensure_tcl_script(&DEMO.replace("__DEMO_PNG__", &demo_png_path()));
    rtcl_tk_nsh::tk_view()
}

/// The [`CLASSIC`] form, for the regression test.

/// Minimal treeview probe/regression app.
pub const TREE: &str = include_str!("assets/tree.tcl");

#[component]
pub fn TreeApp() -> impl IntoElement {
    ensure_tcl_script(TREE);
    rtcl_tk_nsh::tk_view()
}

#[component]
pub fn ClassicApp() -> impl IntoElement {
    ensure_tcl_script(&classic_script());
    rtcl_tk_nsh::tk_view()
}

/// The [`CLASSIC`] form with runtime paths substituted (the embedded
/// image's photo file).
pub fn classic_script() -> String {
    CLASSIC.replace("__DEMO_PNG__", &demo_png_path())
}
