//! nsh renderer for the native Tk shadow tree.
//!
//! The Tcl command layer lives in `rtcl-tk-runtime`; this crate turns a
//! [`TkTree`] snapshot into nsh elements.  It is deliberately a thin
//! projection: widget semantics (paths/options/pack/grid/bindings) stay in
//! `rtcl-tk-core`/`rtcl-tk-runtime`, and the nsh platform crates own the
//! actual native views.
//!
//! Every Tk mutation bumps [`TkRevision`], which the `TkView` component
//! reads; the whole tree is rebuilt from the snapshot.  Button presses,
//! entry edits, checks, scales and list selections call back into the
//! runtime, which evaluates Tcl and bumps the revision again.
//!
//! A 16 ms interval pumps Tcl `after` timers while any are queued, so
//! `after 100 {.l configure -text Later}` works without the script running
//! its own event loop.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use nsh_base::rich_editor::{
    extensions::starter,
    model::Schema,
    state::{EditorState, EditorStateConfig, KeyEvent, Plugin, PluginKey, PluginSpec, Transaction},
    view::{
        rich_editor, EditorSession, NodeViews, PartStyles, RichEditor, RichEditorApi,
        RichEditorHover, RichEditorPress, RichEditorSelection, RichEditorStyles,
    },
};
use nsh_base::{
    h_resizable, menu, menu_item, menu_separator, resizable_panel, submenu, v_resizable, MenuEvent,
    SliderValue,
};
use nsh_core::canvas::{CanvasTextAlign, CanvasTextBaseline};
use nsh_core::element::desktop;
use nsh_core::geometry::{Axis, Point, Radians, Size};
use nsh_core::prelude::*;
use rtcl_tk_core::{Fill, PackSide, TkTree, WidgetKind};
use serde_json::json;

/// Tk's system services on Windows (dialogs, clipboard, screen, bell,
/// event pump): the Win32 calls Tk itself makes.
#[cfg(target_os = "windows")]
mod win32;

thread_local! {
    /// The renderer's revision signal, created by the first [`TkView`]
    /// render.  Tk mutations bump it from event callbacks, which schedules
    /// a re-render of every component that read it.
    static REVISION: RefCell<Option<Signal<u64>>> = const { RefCell::new(None) };
    /// Set once per engine thread; `TkView` starts the one pump interval.
    static PUMP_STARTED: Cell<bool> = const { Cell::new(false) };
    /// Tk's default button keyboard activation is bound once per app.
    static KEYS_BOUND: Cell<bool> = const { Cell::new(false) };
    /// Rich-editor sessions for tagged text widgets, keyed by path.
    static WYSIWYG: RefCell<BTreeMap<String, WysiwygEntry>> =
        const { RefCell::new(BTreeMap::new()) };
}

struct WysiwygEntry {
    content: String,
    signature: String,
    session: EditorSession,
    editor_ref: ComponentRef<RichEditor>,
}

fn notify_backend() {
    REVISION.with(|r| {
        if let Some(rev) = *r.borrow() {
            rev.update(|v| *v = v.wrapping_add(1));
        }
    });
}

/// Attach the renderer's invalidation hook to the Tk runtime.
pub fn install_backend() {
    PUMP_STARTED.with(|p| p.set(false));
    REVISION.with(|r| *r.borrow_mut() = None);
    rtcl_tk_runtime::set_change_hook(Some(notify_backend));
    // Tk's clipboard is the system clipboard when the backend is present.
    rtcl_tk_runtime::set_clipboard_sink(|text| set_clipboard(text));
    #[cfg(target_os = "linux")]
    rtcl_tk_runtime::set_clipboard_getter(nsh_platform_linux::clipboard_text_blocking);
    #[cfg(target_os = "linux")]
    rtcl_tk_runtime::set_message_box_handler(message_box_gtk);
    #[cfg(target_os = "linux")]
    rtcl_tk_runtime::set_file_dialog_handler(file_dialog_gtk);
    #[cfg(target_os = "linux")]
    rtcl_tk_runtime::set_color_dialog_handler(color_dialog_gtk);
    #[cfg(target_os = "linux")]
    rtcl_tk_runtime::set_dialog_handler(dialog_gtk);
    #[cfg(target_os = "windows")]
    rtcl_tk_runtime::set_message_box_handler(win32::message_box);
    #[cfg(target_os = "windows")]
    rtcl_tk_runtime::set_file_dialog_handler(win32::file_dialog);
    #[cfg(target_os = "windows")]
    rtcl_tk_runtime::set_color_dialog_handler(win32::color_dialog);
    #[cfg(target_os = "windows")]
    rtcl_tk_runtime::set_dialog_handler(win32::tk_dialog);
    #[cfg(target_os = "windows")]
    rtcl_tk_runtime::set_clipboard_getter(win32::clipboard_text);
    #[cfg(target_os = "windows")]
    rtcl_tk_runtime::set_screen_metrics(win32::screen_metrics);
    #[cfg(target_os = "windows")]
    rtcl_tk_runtime::set_bell(win32::ring_bell);
    #[cfg(target_os = "windows")]
    rtcl_tk_runtime::set_native_event_pump(win32::pump_native_events);
    #[cfg(target_os = "linux")]
    if gtk4::is_initialized() {
        rtcl_tk_runtime::set_native_event_pump(pump_native_events);
        rtcl_tk_runtime::set_screen_metrics(screen_metrics);
        rtcl_tk_runtime::set_bell(ring_bell);
        rtcl_tk_runtime::set_text_measurer(measure_pango);
        rtcl_tk_runtime::set_font_family_resolver(resolve_family_pango);
        rtcl_tk_runtime::set_font_families(families_pango);
    }
    rtcl_tk_runtime::set_window_attribute_hook(|path, attribute, old, new| {
        if path != "." || old == new {
            return;
        }
        match attribute {
            "-fullscreen" => desktop::toggle_full_screen(),
            "-topmost" => {
                desktop::set_level(if new == "1" {
                    nsh_core::desktop::WindowLevel::Floating
                } else {
                    nsh_core::desktop::WindowLevel::Normal
                });
            }
            "-alpha" => {
                // Tk's `wm attributes . -alpha` is the window's opacity;
                // the runtime already clamps to 0.0..1.0.
                if let Ok(alpha) = new.parse::<f32>() {
                    desktop::set_opacity(alpha);
                }
            }
            _ => {}
        }
    });
}

/// The face a font description's family names, through pango/fontconfig
/// (`font actual` reports this, as Tk does: Helvetica is "Nimbus Sans"
/// here; an unknown family falls back to the default sans).
#[cfg(target_os = "linux")]
fn resolve_family_pango(family: &str, bold: bool, italic: bool) -> String {
    use gtk4::pango::SCALE;
    use pangocairo::prelude::*;
    let font_map = pangocairo::FontMap::default();
    let context = font_map.create_context();
    let mut font = gtk4::pango::FontDescription::new();
    font.set_family(if family.is_empty() {
        "sans-serif"
    } else {
        family
    });
    font.set_size(10 * SCALE);
    if bold {
        font.set_weight(gtk4::pango::Weight::Bold);
    }
    if italic {
        font.set_style(gtk4::pango::Style::Italic);
    }
    font_map
        .load_font(&context, &font)
        .and_then(|font| font.describe().family().map(|name| name.to_string()))
        .unwrap_or_else(|| family.to_string())
}

/// The system's font families, as `font families` lists.
#[cfg(target_os = "linux")]
fn families_pango() -> Vec<String> {
    use pangocairo::prelude::*;
    let Some(font_map) = Some(pangocairo::FontMap::default()) else {
        return Vec::new();
    };
    font_map
        .list_families()
        .into_iter()
        .filter_map(|family| Some(family.name().to_string()))
        .collect()
}

/// Real font metrics through pango, for `font measure`/`metrics`, canvas
/// text geometry and the character-width of `-width`-counting widgets.
#[cfg(target_os = "linux")]
fn measure_pango(
    family: &str,
    size_pt: f64,
    bold: bool,
    text: &str,
) -> rtcl_tk_runtime::TextMetrics {
    use gtk4::pango::SCALE;
    use pangocairo::prelude::*;
    let scale = f64::from(SCALE);
    let font_map = pangocairo::FontMap::default();
    let mut font = gtk4::pango::FontDescription::new();
    if !family.is_empty() {
        font.set_family(family);
    }
    // Tk: positive -size counts points, negative counts pixels.
    font.set_size((size_pt * scale) as i32);
    if bold {
        font.set_weight(gtk4::pango::Weight::Bold);
    }
    let context = font_map.create_context();
    let layout = gtk4::pango::Layout::new(&context);
    layout.set_font_description(Some(&font));
    layout.set_text(text);
    let (width, height) = layout.pixel_size();
    let language = context.language();
    let font_metrics = context.metrics(Some(&font), language.as_ref());
    let (ascent, descent) = if font_metrics.ascent() > 0 {
        (
            f64::from(font_metrics.ascent()) / scale,
            f64::from(font_metrics.descent()) / scale,
        )
    } else {
        (f64::from(height) * 0.8, f64::from(height) * 0.2)
    };
    rtcl_tk_runtime::TextMetrics {
        width: f64::from(width),
        ascent,
        descent,
        linespace: ascent + descent,
    }
}

/// The primary monitor's size in pixels (`winfo screenwidth/height`).
#[cfg(target_os = "linux")]
fn screen_metrics() -> (i64, i64) {
    use gtk4::prelude::*;
    let Some(display) = gtk4::gdk::Display::default() else {
        return (1920, 1080);
    };
    let monitor = display
        .monitors()
        .item(0)
        .and_downcast::<gtk4::gdk::Monitor>();
    monitor.map_or((1920, 1080), |monitor| {
        let geometry = monitor.geometry();
        (
            i64::from(geometry.width()) * i64::from(monitor.scale_factor().max(1)),
            i64::from(geometry.height()) * i64::from(monitor.scale_factor().max(1)),
        )
    })
}

/// `bell`: the display's system beep.
#[cfg(target_os = "linux")]
fn ring_bell() {
    use gtk4::prelude::DisplayExt;
    if let Some(display) = gtk4::gdk::Display::default() {
        display.beep();
    }
}

/// One non-blocking pass over GTK's main context: delivers clicks, menus
/// and input to the re-entrant evals a `vwait` nested loop waits for.
#[cfg(target_os = "linux")]
fn pump_native_events() -> bool {
    let context = gtk4::glib::MainContext::default();
    let mut pumped = false;
    for _ in 0..4 {
        if context.iteration(false) {
            pumped = true;
        }
    }
    pumped
}

/// `tk_dialog` as a GTK alert with the app's buttons, blocking until the
/// user chooses (or the dialog closes: the default button).
#[cfg(target_os = "linux")]
fn dialog_gtk(request: &rtcl_tk_runtime::DialogRequest) -> Option<usize> {
    if gtk4::init().is_err() {
        return None;
    }
    let mut message = request.message.clone();
    if !request.title.is_empty() {
        message = format!("{}\n\n{message}", request.title);
    }
    if message.is_empty() {
        message = " ".to_string();
    }
    let dialog = gtk4::AlertDialog::builder()
        .modal(true)
        .message(message)
        .buttons(request.buttons.clone())
        .default_button(request.default as i32)
        .build();
    let picked: std::rc::Rc<std::cell::Cell<Option<i32>>> =
        std::rc::Rc::new(std::cell::Cell::new(None));
    let done = picked.clone();
    let parent = gtk_parent_window();
    dialog.choose(
        parent.as_ref(),
        None::<&gtk4::gio::Cancellable>,
        move |result| {
            done.set(Some(result.unwrap_or(-1)));
        },
    );
    let context = gtk4::glib::MainContext::default();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
    while picked.get().is_none() && std::time::Instant::now() < deadline {
        context.iteration(true);
    }
    match picked.get() {
        Some(index) if index >= 0 && (index as usize) < request.buttons.len() => {
            Some(index as usize)
        }
        _ => Some(request.default),
    }
}

/// `tk_chooseColor` as a GTK color dialog, blocking until the user picks.
#[cfg(target_os = "linux")]
fn color_dialog_gtk(request: &rtcl_tk_runtime::ColorDialogRequest) -> Option<String> {
    if gtk4::init().is_err() {
        return None;
    }
    let mut builder = gtk4::ColorDialog::builder().modal(true).with_alpha(false);
    if !request.title.is_empty() {
        builder = builder.title(request.title.clone());
    }
    let dialog = builder.build();
    let initial = parse_color(&request.initial).map(|color| {
        let rgb = color.light.to_rgb();
        gtk4::gdk::RGBA::new(rgb.r, rgb.g, rgb.b, 1.0)
    });
    let picked: std::rc::Rc<std::cell::RefCell<Option<Option<String>>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));
    let done = picked.clone();
    let parent = gtk_parent_window();
    dialog.choose_rgba(
        parent.as_ref(),
        initial.as_ref(),
        None::<&gtk4::gio::Cancellable>,
        move |result| {
            let value = result.ok().map(|rgba| {
                format!(
                    "#{:02x}{:02x}{:02x}",
                    (rgba.red() * 255.0).round() as u8,
                    (rgba.green() * 255.0).round() as u8,
                    (rgba.blue() * 255.0).round() as u8,
                )
            });
            *done.borrow_mut() = Some(value);
        },
    );
    let context = gtk4::glib::MainContext::default();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
    loop {
        let answered = picked.borrow().is_some();
        if answered || std::time::Instant::now() >= deadline {
            break;
        }
        context.iteration(true);
    }
    let answer = picked.borrow_mut().take();
    answer.flatten()
}

/// The visible GTK toplevel a modal dialog should parent to.
#[cfg(target_os = "linux")]
fn gtk_parent_window() -> Option<gtk4::Window> {
    use gtk4::prelude::{Cast, WidgetExt};
    gtk4::Window::list_toplevels()
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk4::Window>().ok())
        .find(|window| window.is_visible())
}

/// `tk_getOpenFile`/`tk_getSaveFile`/`tk_chooseDirectory` as GTK dialogs,
/// blocking in a nested main context until the user answers.
#[cfg(target_os = "linux")]
fn file_dialog_gtk(request: &rtcl_tk_runtime::FileDialogRequest) -> Option<Vec<String>> {
    use gtk4::gio::prelude::FileExt;
    use gtk4::prelude::{Cast, ListModelExt};
    use rtcl_tk_runtime::FileDialogKind;
    if gtk4::init().is_err() {
        return None;
    }
    let dialog = gtk4::FileDialog::builder().modal(true).build();
    if !request.title.is_empty() {
        dialog.set_title(&request.title);
    }
    if !request.initial_dir.is_empty() {
        let folder = gtk4::gio::File::for_path(&request.initial_dir);
        dialog.set_initial_folder(Some(&folder));
    }
    if !request.initial_file.is_empty() {
        dialog.set_initial_name(Some(&request.initial_file));
    }
    if !request.file_types.is_empty() {
        let filters = gtk4::gio::ListStore::new::<gtk4::FileFilter>();
        for (description, patterns) in &request.file_types {
            let filter = gtk4::FileFilter::new();
            filter.set_name(Some(description));
            for pattern in patterns {
                let glob = if pattern == "*" {
                    "*".to_string()
                } else if pattern.starts_with('.') {
                    format!("*{pattern}")
                } else {
                    pattern.clone()
                };
                filter.add_pattern(&glob);
            }
            filters.append(&filter);
        }
        dialog.set_filters(Some(&filters));
        if let Some(first) = filters
            .item(0)
            .and_then(|object| object.downcast::<gtk4::FileFilter>().ok())
        {
            dialog.set_default_filter(Some(&first));
        }
    }
    let picked: std::rc::Rc<std::cell::RefCell<Option<Vec<String>>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));
    let parent = gtk_parent_window();
    let path_of =
        |file: gtk4::gio::File| file.path().map(|path| path.to_string_lossy().to_string());
    match request.kind {
        FileDialogKind::Open if request.multiple => {
            let done = picked.clone();
            dialog.open_multiple(
                parent.as_ref(),
                None::<&gtk4::gio::Cancellable>,
                move |result| {
                    let paths = result
                        .ok()
                        .map(|model| {
                            (0..model.n_items())
                                .filter_map(|index| {
                                    model.item(index).and_then(|object| {
                                        object.downcast::<gtk4::gio::File>().ok()
                                    })
                                })
                                .filter_map(|file| {
                                    file.path().map(|p| p.to_string_lossy().to_string())
                                })
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    *done.borrow_mut() = Some(paths);
                },
            );
        }
        FileDialogKind::Open => {
            let done = picked.clone();
            dialog.open(
                parent.as_ref(),
                None::<&gtk4::gio::Cancellable>,
                move |result| {
                    *done.borrow_mut() = Some(result.ok().and_then(path_of).into_iter().collect());
                },
            );
        }
        FileDialogKind::Save => {
            let done = picked.clone();
            dialog.save(
                parent.as_ref(),
                None::<&gtk4::gio::Cancellable>,
                move |result| {
                    *done.borrow_mut() = Some(result.ok().and_then(path_of).into_iter().collect());
                },
            );
        }
        FileDialogKind::Directory => {
            let done = picked.clone();
            dialog.select_folder(
                parent.as_ref(),
                None::<&gtk4::gio::Cancellable>,
                move |result| {
                    *done.borrow_mut() = Some(result.ok().and_then(path_of).into_iter().collect());
                },
            );
        }
    }
    let context = gtk4::glib::MainContext::default();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
    loop {
        let answered = picked.borrow().is_some();
        if answered || std::time::Instant::now() >= deadline {
            break;
        }
        context.iteration(true);
    }
    let answer = picked.borrow_mut().take();
    answer
}

/// `tk_messageBox` as a GTK modal alert.  The Tcl command blocks in a
/// nested main context until the user answers (like Tk's modal dialogs).
#[cfg(target_os = "linux")]
fn message_box_gtk(request: &rtcl_tk_runtime::MessageBoxRequest) -> String {
    let fallback = rtcl_tk_runtime::default_message_box_button(request);
    if gtk4::init().is_err() {
        return fallback;
    }
    let Some(buttons) = rtcl_tk_runtime::message_box_buttons(&request.kind) else {
        return fallback;
    };
    let labels = buttons
        .iter()
        .map(|name| match *name {
            "ok" => "OK",
            "cancel" => "Cancel",
            "yes" => "Yes",
            "no" => "No",
            "retry" => "Retry",
            "abort" => "Abort",
            other => other,
        })
        .map(str::to_string)
        .collect::<Vec<_>>();
    let default_index = buttons
        .iter()
        .position(|name| *name == fallback)
        .unwrap_or(0) as i32;
    let cancel_index = buttons
        .iter()
        .position(|name| matches!(*name, "cancel" | "no"))
        .map(|index| index as i32)
        .unwrap_or(-1);
    let mut message = if !request.message.is_empty() {
        request.message.clone()
    } else if !request.detail.is_empty() {
        request.detail.clone()
    } else {
        " ".to_string()
    };
    // GTK's AlertDialog has no window title; Tk's -title goes above it.
    if !request.title.is_empty() {
        message = format!("{}\n\n{message}", request.title);
    }
    let mut builder = gtk4::AlertDialog::builder()
        .modal(true)
        .message(message)
        .buttons(labels)
        .default_button(default_index);
    if !request.detail.is_empty() {
        builder = builder.detail(request.detail.clone());
    }
    if cancel_index >= 0 {
        builder = builder.cancel_button(cancel_index);
    }
    let dialog = builder.build();
    let answer = std::rc::Rc::new(std::cell::Cell::new(None::<i32>));
    let picked = answer.clone();
    let parent = gtk_parent_window();
    dialog.choose(
        parent.as_ref(),
        None::<&gtk4::gio::Cancellable>,
        move |result| {
            picked.set(Some(result.unwrap_or(-1)));
        },
    );
    let context = gtk4::glib::MainContext::default();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
    while answer.get().is_none() && std::time::Instant::now() < deadline {
        context.iteration(true);
    }
    match answer.get() {
        Some(index) if index >= 0 && (index as usize) < buttons.len() => {
            buttons[index as usize].to_string()
        }
        _ => {
            if cancel_index >= 0 {
                buttons[cancel_index as usize].to_string()
            } else {
                fallback
            }
        }
    }
}

thread_local! {
    /// Title-bar drags of the secondary toplevels: the page point the
    /// press began at and the window position then, keyed by path (the
    /// closures are rebuilt on every re-render).
    static WINDOW_DRAGS: RefCell<BTreeMap<String, (f64, f64, f64, f64)>> =
        const { RefCell::new(BTreeMap::new()) };
}

thread_local! {
    /// Element refs of plain multiline text inputs, for `text see`'s
    /// scroll-to-line.
    static INPUT_REFS: RefCell<BTreeMap<String, ElementRef>> =
        const { RefCell::new(BTreeMap::new()) };
}

fn revision_signal() -> Signal<u64> {
    REVISION.with(|r| {
        let mut slot = r.borrow_mut();
        if slot.is_none() {
            *slot = Some(signal(0u64));
        }
        *slot.as_ref().unwrap()
    })
}

/// The whole Tk tree as an nsh element.
///
/// The tree lives in a [`dynamic`] region: Tk mutations bump the revision
/// signal the region reads, so it is rebuilt (including added or removed
/// widgets) without a component re-run — nsh component bodies run once.
#[component]
pub fn TkView() -> impl IntoElement {
    start_event_pump();
    bind_default_keys();
    let revision = revision_signal();
    if native_menu_platform() {
        // Re-publish the Tk menu whenever the model changes, under the
        // component's owner so the handlers outlive dynamic re-renders.
        effect(move || {
            let _ = revision.get();
            sync_native_menu();
        });
    }
    view()
        .flex_col()
        .w_full()
        .p(px(8.0))
        .child(dynamic(move || {
            let _revision = revision.get();
            match rtcl_tk_runtime::snapshot_active() {
                Some(tree) => {
                    let mut column = view().flex_col().w_full().gap_2();
                    let native = native_menu_platform();
                    let bar = rtcl_tk_runtime::menu_bar();
                    if is_desktop() {
                        if let Some(title) = rtcl_tk_runtime::window_title() {
                            desktop::set_title(title);
                        }
                    }
                    if !native {
                        if let Some(bar) = &bar {
                            column = column.child(render_menu_bar(bar));
                        }
                    }
                    column = column.child(render_children(&tree, "."));
                    // The dropdown floats over the content.
                    if !native && bar.is_some() {
                        if let Some(open) = rtcl_tk_runtime::open_menu() {
                            column = column.child(render_menu_dropdown(&open));
                        }
                    }
                    let mut stack = view().relative().w_full().child(column);
                    for (index, window) in
                        rtcl_tk_runtime::toplevel_windows().into_iter().enumerate()
                    {
                        stack = stack.child(render_toplevel_window(&tree, &window, index));
                    }
                    if let Some((menu_path, x, y)) = rtcl_tk_runtime::popup_menu() {
                        stack = stack.child(render_popup_menu(&menu_path, x, y));
                    }
                    vec![stack]
                }
                None => vec![view()
                    .flex_col()
                    .child(text("Tk runtime is not installed").text_size(px(14.0)))],
            }
        }))
}

/// Tk's default keyboard bindings for buttons: Space invokes the focused
/// button/check/radio (Return for check/radio).  They are real class
/// bindings, so a user `bind Button <Key-space>` replaces them.
fn bind_default_keys() {
    if KEYS_BOUND.with(|bound| bound.replace(true)) {
        return;
    }
    on_key("space", |_| {
        rtcl_tk_runtime::focused_control_key("space");
    });
    // Tk's editing shortcuts are virtual events on the focused text
    // widget; nsh delivers ctrl+<key> here even while an input edits.
    for (keystroke, event) in [
        ("ctrl+c", "Copy"),
        ("ctrl+C", "Copy"),
        ("ctrl+x", "Cut"),
        ("ctrl+X", "Cut"),
        ("ctrl+v", "Paste"),
        ("ctrl+V", "Paste"),
        ("ctrl+a", "SelectAll"),
        ("ctrl+A", "SelectAll"),
        ("ctrl+z", "Undo"),
        ("ctrl+Z", "Undo"),
        ("ctrl+y", "Redo"),
        ("ctrl+Y", "Redo"),
    ] {
        let event = event.to_string();
        on_key(keystroke, move |_: &str| {
            rtcl_tk_runtime::focused_virtual_event(&event);
        });
    }
    on_key("return", |_| {
        rtcl_tk_runtime::focused_control_key("Return");
    });
    for (keystroke, tcl_key) in [
        ("up", "Up"),
        ("down", "Down"),
        ("home", "Home"),
        ("end", "End"),
        ("pageup", "Prior"),
        ("pagedown", "Next"),
    ] {
        on_key(keystroke, move |_| {
            rtcl_tk_runtime::focused_nav_key(tcl_key);
        });
    }
}

/// Pump `after` timers on the engine thread.  The interval belongs to the
/// component's owner, so it stops when the view unmounts.
fn start_event_pump() {
    if PUMP_STARTED.with(|p| p.replace(true)) {
        return;
    }
    set_interval(Duration::from_millis(16), || {
        // Idle apps wake for nothing: `after` work is rare.
        if rtcl_tk_runtime::has_scheduled_events() {
            rtcl_tk_runtime::pump_active();
        }
    });
}

fn option<'a>(tree: &'a TkTree, path: &str, name: &str) -> &'a str {
    tree.get(path)
        .and_then(|n| n.options.get(name))
        .map(String::as_str)
        .unwrap_or("")
}

fn effective(tree: &TkTree, path: &str, name: &str) -> String {
    let Some(node) = tree.get(path) else {
        return String::new();
    };
    node.options
        .get(name)
        .cloned()
        .or_else(|| rtcl_tk_core::option_default(node.kind, name).map(str::to_string))
        .unwrap_or_default()
}

fn is_disabled(tree: &TkTree, path: &str) -> bool {
    option(tree, path, "-state") == "disabled"
}

/// A character-count `-width` as a pixel floor: Tk sizes entries/spinboxes
/// by characters of the font — the measured width of "0", or ~8 px per
/// column without a measurer — plus the padding.  `None` for width 0
/// (Tk: size to the contents).
fn char_width_px(tree: &TkTree, path: &str) -> Option<f32> {
    effective(tree, path, "-width")
        .parse::<f32>()
        .ok()
        .filter(|chars| *chars > 0.0)
        .map(|chars| {
            chars * rtcl_tk_runtime::char_width(&effective(tree, path, "-font")) as f32 + 10.0
        })
}

/// Tk event state bits from the platform's modifier keys.
fn tk_state(modifiers: &nsh_core::keymap::Modifiers) -> u32 {
    let mut state = 0;
    if modifiers.shift {
        state |= 1;
    }
    if modifiers.ctrl {
        state |= 4;
    }
    if modifiers.alt {
        state |= 8;
    }
    if modifiers.cmd {
        state |= 64;
    }
    state
}

/// Tk button number for a platform mouse button.
fn tk_button(button: Option<nsh_core::MouseButton>) -> Option<u8> {
    match button {
        Some(nsh_core::MouseButton::Left) => Some(1),
        Some(nsh_core::MouseButton::Middle) => Some(2),
        Some(nsh_core::MouseButton::Right) => Some(3),
        Some(nsh_core::MouseButton::Back) => Some(8),
        Some(nsh_core::MouseButton::Forward) => Some(9),
        None => None,
    }
}

/// Attach Tk `<Enter>/<Leave>/<Motion>` to a widget's own element.  Works
/// for plain views and for nsh-base components that emit the same events.
macro_rules! pointer_events {
    ($element:expr, $path:expr) => {{
        let enter_path = $path.to_string();
        let leave_path = $path.to_string();
        let motion_path = $path.to_string();
        $element
            .on_mouse_enter(move |e: &MouseEvent| {
                rtcl_tk_runtime::enter_event(
                    &enter_path,
                    e.position.x.0 as f64,
                    e.position.y.0 as f64,
                )
            })
            .on_mouse_leave(move |e: &MouseEvent| {
                rtcl_tk_runtime::leave_event(
                    &leave_path,
                    e.position.x.0 as f64,
                    e.position.y.0 as f64,
                )
            })
            .on_mouse_move(move |e: &MouseEvent| {
                rtcl_tk_runtime::motion_event(
                    &motion_path,
                    e.position.x.0 as f64,
                    e.position.y.0 as f64,
                    tk_button(e.pressed_button),
                    tk_state(&e.modifiers),
                )
            })
    }};
}

thread_local! {
    /// Widgets with a finger down, so moves become touch moves.
    static TOUCH_ACTIVE: RefCell<std::collections::BTreeSet<String>> =
        const { RefCell::new(std::collections::BTreeSet::new()) };
    /// The host's choice of menu bar; `None` detects the platform.
    static NATIVE_MENUS: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Forces the platform's application menu on or off, instead of detecting
/// it.  A windowed app's runner turns it on: Windows has no cheap way to
/// tell a real window (whose host builds a Win32 menu bar) from a headless
/// run, which must keep the in-app bar its tests click.
pub fn set_native_menus(enabled: bool) {
    NATIVE_MENUS.with(|cell| cell.set(Some(enabled)));
}

/// Publish the Tk `menu` tree as the platform's application menu (macOS's
/// system menu, GTK's menu bar, the Win32 menu bar).  Headless runs keep
/// the in-app bar.
/// Platforms with a native application menu: macOS always; Linux when a
/// real GTK app is running (the fork installs a PopoverMenuBar in the
/// window's menu slot); elsewhere when the host asked for it
/// ([`set_native_menus`]).  Headless runs have no GTK app, so they keep the
/// in-app menu bar the tests click.
fn native_menu_platform() -> bool {
    if let Some(enabled) = NATIVE_MENUS.with(std::cell::Cell::get) {
        return enabled;
    }
    if matches!(os(), nsh_core::platform::Os::MacOs) {
        return true;
    }
    #[cfg(target_os = "linux")]
    {
        gtk4::is_initialized()
    }
    #[cfg(not(target_os = "linux"))]
    false
}

fn sync_native_menu() {
    let items = rtcl_tk_runtime::menu_bar()
        .map(|bar| native_menu_items(&bar))
        .unwrap_or_default();
    if items.is_empty() {
        desktop::set_application_menu(None);
    } else {
        desktop::set_application_menu(items);
    }
}

fn tk_accelerator(accelerator: &str) -> Option<String> {
    let parts = accelerator
        .split('+')
        .map(|part| part.trim().to_ascii_lowercase())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    if parts.is_empty() {
        return None;
    }
    let (key, modifiers) = parts.split_last()?;
    let mut out = Vec::new();
    for modifier in modifiers {
        match modifier.as_str() {
            "ctrl" | "control" | "cmd" | "command" | "meta" | "super" => {
                out.push("mod".to_string())
            }
            "alt" | "option" => out.push("alt".to_string()),
            "shift" => out.push("shift".to_string()),
            _ => return None,
        }
    }
    let valid_key = key.len() == 1 && key.chars().all(|c| c.is_ascii_alphanumeric())
        || matches!(
            key.as_str(),
            "enter"
                | "escape"
                | "tab"
                | "space"
                | "backspace"
                | "delete"
                | "left"
                | "right"
                | "up"
                | "down"
                | "home"
                | "end"
                | "pageup"
                | "pagedown"
        )
        || (key.starts_with('f') && key[1..].parse::<u8>().is_ok_and(|n| (1..=24).contains(&n)));
    if !valid_key {
        return None;
    }
    out.push(key.to_string());
    Some(out.join("+"))
}

fn native_menu_items(menu_path: &str) -> Vec<desktop::MenuItem> {
    let Some(menu) = rtcl_tk_runtime::menu_snapshot(menu_path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (i, item) in menu.items.iter().enumerate() {
        if item.kind == "separator" {
            out.push(desktop::MenuItem::separator());
            continue;
        }
        let label = item.options.get("-label").cloned().unwrap_or_default();
        let disabled = item.options.get("-state").is_some_and(|s| s == "disabled");
        if item.kind == "cascade" {
            if let Some(sub) = item.options.get("-menu").filter(|s| !s.is_empty()) {
                out.push(
                    desktop::MenuItem::submenu(label, native_menu_items(sub)).disabled(disabled),
                );
                continue;
            }
        }
        let mut entry = desktop::MenuItem::new(label).disabled(disabled).on_select({
            let path = menu_path.to_string();
            move || rtcl_tk_runtime::press_menu_item(&path, i)
        });
        if item.kind == "checkbutton" || item.kind == "radiobutton" {
            let var = item.options.get("-variable").cloned().unwrap_or_default();
            let on = item
                .options
                .get("-onvalue")
                .cloned()
                .or_else(|| item.options.get("-value").cloned())
                .unwrap_or_else(|| "1".to_string());
            let checked =
                !var.is_empty() && rtcl_tk_runtime::var_value(&var).is_some_and(|v| v == on);
            entry = entry.checked(checked);
        }
        if let Some(accelerator) = item.options.get("-accelerator") {
            if let Some(shortcut) = tk_accelerator(accelerator) {
                entry = entry.shortcut(&shortcut);
            }
        }
        out.push(entry);
    }
    out
}

fn parse_color(value: &str) -> Option<AdaptiveColor> {
    let value = value.trim();
    let hex = if let Some(hex) = value.strip_prefix('#') {
        match hex.len() {
            3 => {
                let mut expanded = String::with_capacity(6);
                for c in hex.chars() {
                    expanded.push(c);
                    expanded.push(c);
                }
                u32::from_str_radix(&expanded, 16).ok()?
            }
            6 => u32::from_str_radix(hex, 16).ok()?,
            12 => u32::from_str_radix(&hex[..6], 16).ok()?,
            _ => return None,
        }
    } else {
        match value.to_ascii_lowercase().as_str() {
            "black" => 0x000000,
            "white" => 0xffffff,
            "red" => 0xff0000,
            "green" => 0x00ff00,
            "blue" => 0x0000ff,
            "yellow" => 0xffff00,
            "cyan" => 0x00ffff,
            "magenta" => 0xff00ff,
            "orange" => 0xffa500,
            "purple" => 0x800080,
            "brown" => 0xa52a2a,
            "pink" => 0xffc0cb,
            "gray" | "grey" => 0x808080,
            "lightgray" | "lightgrey" => 0xd3d3d3,
            "darkgray" | "darkgrey" => 0xa9a9a9,
            _ => return None,
        }
    };
    Some(AdaptiveColor::from(rgb(hex)))
}

fn option_color(tree: &TkTree, path: &str, name: &str) -> Option<AdaptiveColor> {
    let value = option(tree, path, name);
    if !value.is_empty() {
        return parse_color(value);
    }
    rtcl_tk_runtime::ttk_style_value(path, name).and_then(|value| parse_color(&value))
}

fn arrow_head(
    mut painter: Painter,
    from: (f32, f32),
    to: (f32, f32),
    color: Hsla,
    size: f32,
) -> Painter {
    let dx = to.0 - from.0;
    let dy = to.1 - from.1;
    let len = (dx * dx + dy * dy).sqrt().max(0.001);
    let (ux, uy) = (dx / len, dy / len);
    let base = (to.0 - ux * size, to.1 - uy * size);
    let (px, py) = (-uy * size * 0.45, ux * size * 0.45);
    painter = painter
        .fill_color(color)
        .begin_path()
        .move_to(to.0, to.1)
        .line_to(base.0 + px, base.1 + py)
        .line_to(base.0 - px, base.1 - py)
        .close_path()
        .fill();
    painter
}

fn tags_signature(tags: &[rtcl_tk_runtime::TextTagView]) -> String {
    format!("{tags:?}")
}

fn wysiwyg_mark_attrs(
    tags: &[rtcl_tk_runtime::TextTagView],
    start: usize,
    end: usize,
) -> (String, String, String, String, bool) {
    let mut color = String::new();
    let mut background = String::new();
    let mut font_size = String::new();
    let mut font_family = String::new();
    let mut bold = false;
    for tag in tags {
        if !tag.ranges.iter().any(|(a, b)| start < *b && end > *a) {
            continue;
        }
        if let Some(value) = tag.options.get("-foreground") {
            color = value.clone();
        }
        if let Some(value) = tag.options.get("-background") {
            background = value.clone();
        }
        if let Some(value) = tag.options.get("-font") {
            if let Some((family, size, is_bold)) = rtcl_tk_runtime::resolve_font(value) {
                if !family.is_empty() {
                    font_family = family;
                }
                // Tk point sizes are CSS px at 4/3 (96 dpi), as `font_of`
                // renders widget text: the RichEditor draws at px scale.
                font_size = format!("{:.1}px", size * 1.3333);
                bold = is_bold;
            }
        }
    }
    (color, background, font_size, font_family, bold)
}

/// Replace U+FFFC placeholder characters in the doc's text nodes with
/// inline image nodes pointing at the photo files (Tk's embedded images).
fn splice_doc_images(doc: &mut serde_json::Value, images: &[(usize, String, i64, i64)]) {
    eprintln!(
        "DBG splice p2={}",
        doc.get("content")
            .and_then(|c| c.as_array())
            .and_then(|a| a.get(1))
            .map(|p| p.to_string())
            .unwrap_or_default()
    );
    let Some(paragraphs) = doc.get_mut("content").and_then(|v| v.as_array_mut()) else {
        return;
    };
    let mut global = 0usize;
    for (block_index, paragraph) in paragraphs.iter_mut().enumerate() {
        // Block separators are newlines in the widget's content space.
        if block_index > 0 {
            global += 1;
        }
        let Some(nodes) = paragraph.get_mut("content").and_then(|v| v.as_array_mut()) else {
            continue;
        };
        let mut out: Vec<serde_json::Value> = Vec::with_capacity(nodes.len());
        for node in nodes.iter() {
            if node.get("type").and_then(|v| v.as_str()) != Some("text") {
                out.push(node.clone());
                continue;
            }
            let text = node.get("text").and_then(|v| v.as_str()).unwrap_or("");
            if !text.contains('\u{FFFC}') {
                global += text.chars().count();
                out.push(node.clone());
                continue;
            }
            let mut segment = String::new();
            for c in text.chars() {
                if c == '\u{FFFC}' {
                    if !segment.is_empty() {
                        let mut run = node.clone();
                        run["text"] = serde_json::Value::String(std::mem::take(&mut segment));
                        out.push(run);
                    }
                    let (src, width, height) = images
                        .iter()
                        .find(|(index, ..)| *index == global)
                        .map(|(_, file, width, height)| (file.clone(), *width, *height))
                        .unwrap_or_default();
                    let mut image_node = serde_json::json!({
                        "type": "image",
                        "attrs": { "src": src, "alt": "" }
                    });
                    if width > 0 {
                        image_node["attrs"]["width"] = serde_json::Value::from(width);
                    }
                    if height > 0 {
                        image_node["attrs"]["height"] = serde_json::Value::from(height);
                    }
                    out.push(image_node);
                } else {
                    segment.push(c);
                }
                global += 1;
            }
            if !segment.is_empty() {
                let mut run = node.clone();
                run["text"] = serde_json::Value::String(segment);
                out.push(run);
            }
        }
        *nodes = out;
    }
}

fn wysiwyg_doc(
    content: &str,
    tags: &[rtcl_tk_runtime::TextTagView],
    images: &[(usize, String, i64, i64)],
) -> serde_json::Value {
    let chars = content.chars().collect::<Vec<_>>();
    let len = chars.len();
    let mut paragraphs = Vec::new();
    let mut line_start = 0usize;
    for line in content.split('\n') {
        let line_len = line.chars().count();
        let line_end = (line_start + line_len).min(len);
        let mut bounds = vec![line_start, line_end];
        for tag in tags {
            for (start, end) in &tag.ranges {
                if *start < line_end && *end > line_start {
                    bounds.push((*start).max(line_start));
                    bounds.push((*end).min(line_end));
                }
            }
        }
        bounds.sort_unstable();
        bounds.dedup();
        let mut nodes = Vec::new();
        for pair in bounds.windows(2) {
            let (start, end) = (pair[0], pair[1]);
            if start >= end {
                continue;
            }
            let text = chars[start..end].iter().collect::<String>();
            let (color, background, font_size, font_family, bold) =
                wysiwyg_mark_attrs(tags, start, end);
            let mut marks = Vec::new();
            let text_style = json!({
                "type": "textStyle",
                "attrs": {
                    "color": color,
                    "backgroundColor": background,
                    "fontSize": font_size,
                    "fontFamily": font_family,
                }
            });
            if !color.is_empty()
                || !background.is_empty()
                || !font_size.is_empty()
                || !font_family.is_empty()
            {
                marks.push(text_style);
            }
            if bold {
                marks.push(json!({"type": "bold"}));
            }
            nodes.push(if marks.is_empty() {
                json!({"type": "text", "text": text})
            } else {
                json!({"type": "text", "text": text, "marks": marks})
            });
        }
        paragraphs.push(if nodes.is_empty() {
            json!({"type": "paragraph"})
        } else {
            json!({"type": "paragraph", "content": nodes})
        });
        line_start = line_end + 1;
    }
    let mut doc = json!({"type": "doc", "content": paragraphs});
    splice_doc_images(&mut doc, images);
    eprintln!(
        "DBG splice after p2={}",
        doc.get("content")
            .and_then(|c| c.as_array())
            .and_then(|a| a.get(1))
            .map(|p| p.to_string())
            .unwrap_or_default()
    );
    doc
}

fn wysiwyg_schema() -> Schema {
    Schema::new(starter::schema_spec()).expect("the WYSIWYG schema")
}

/// Forwards editor key presses to the text widget's Tk bindings before the
/// editor's own keymap (Tk's widget tag runs before the class binding).
struct TkKeyBindings {
    path: String,
}

impl PluginSpec for TkKeyBindings {
    fn key(&self) -> PluginKey {
        PluginKey::new("rtcl-tk-key-bindings")
    }

    fn handle_key_down(
        &self,
        _state: &EditorState,
        event: &KeyEvent,
        _dispatch: &mut dyn FnMut(Transaction),
    ) -> bool {
        rtcl_tk_runtime::text_key_event(
            &self.path,
            &event.key,
            event.shift,
            event.ctrl,
            event.alt,
            event.meta,
        )
    }

    fn handle_text_input(
        &self,
        _state: &EditorState,
        _from: usize,
        _to: usize,
        text: &str,
        _dispatch: &mut dyn FnMut(Transaction),
    ) -> bool {
        // Plain characters: Tk's <Key> bindings run before the insertion.
        rtcl_tk_runtime::text_key_event(&self.path, text, false, false, false, false)
    }

    fn handle_paste(
        &self,
        _state: &EditorState,
        _slice: &nsh_base::rich_editor::model::Slice,
        _dispatch: &mut dyn FnMut(Transaction),
    ) -> bool {
        rtcl_tk_runtime::paste_event(&self.path);
        false
    }
}

fn wysiwyg_plugins(path: &str, schema: &Schema) -> Vec<Plugin> {
    let mut plugins = starter::plugins(schema);
    plugins.insert(
        0,
        std::sync::Arc::new(TkKeyBindings {
            path: path.to_string(),
        }),
    );
    plugins
}

fn wysiwyg_session(
    path: &str,
    content: &str,
    tags: &[rtcl_tk_runtime::TextTagView],
) -> Option<EditorSession> {
    let schema = wysiwyg_schema();
    let doc = schema
        .node_from_json(&wysiwyg_doc(
            content,
            tags,
            &rtcl_tk_runtime::text_image_files(path),
        ))
        .ok()?;
    let plugins = wysiwyg_plugins(path, &schema);
    let state =
        EditorState::create(EditorStateConfig::new(schema).doc(doc).plugins(plugins)).ok()?;
    Some(EditorSession::new(state, NodeViews::new()))
}

fn wysiwyg_session_from_doc(path: &str, json: &str) -> Option<(EditorSession, String)> {
    let schema = wysiwyg_schema();
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let doc = schema.node_from_json(&value).ok()?;
    let plugins = wysiwyg_plugins(path, &schema);
    let state =
        EditorState::create(EditorStateConfig::new(schema).doc(doc).plugins(plugins)).ok()?;
    let session = EditorSession::new(state, NodeViews::new());
    let state = session.state();
    let doc = state.doc();
    let text = doc.text_between(0, doc.content().size(), Some("\n"), Some("\u{FFFC}"));
    Some((session, text))
}

fn collect_doc_marks(
    value: &serde_json::Value,
    marks: &mut BTreeMap<String, nsh_core::element::Style>,
) {
    if let Some(items) = value.get("content").and_then(|v| v.as_array()) {
        for item in items {
            if item.get("type").and_then(|v| v.as_str()) == Some("text") {
                if let Some(list) = item.get("marks").and_then(|v| v.as_array()) {
                    for mark in list {
                        let kind = mark.get("type").and_then(|v| v.as_str()).unwrap_or("");
                        if kind == "bold" {
                            let style =
                                nsh_core::element::Style::from_decls([nsh_core::StyleDecl::Set(
                                    nsh_core::StyleKey::FontWeight,
                                    nsh_core::PropertyValue::FontWeight(Some(700)),
                                )]);
                            marks.insert("bold".to_string(), style);
                        }
                        if kind == "textStyle" {
                            let attrs = mark.get("attrs").and_then(|v| v.as_object());
                            let Some(attrs) = attrs else { continue };
                            if let Some(color) = attrs.get("color").and_then(|v| v.as_str()) {
                                if !color.is_empty() {
                                    if let Some(parsed) = parse_color(color) {
                                        let style = nsh_core::element::Style::from_decls([
                                            nsh_core::StyleDecl::Set(
                                                nsh_core::StyleKey::Color,
                                                nsh_core::PropertyValue::Color(Some(
                                                    nsh_core::Color::from(parsed.light),
                                                )),
                                            ),
                                        ]);
                                        marks.insert(format!("textStyle[color={color}]"), style);
                                    }
                                }
                            }
                            if let Some(color) =
                                attrs.get("backgroundColor").and_then(|v| v.as_str())
                            {
                                if !color.is_empty() {
                                    if let Some(parsed) = parse_color(color) {
                                        let style = nsh_core::element::Style::from_decls([
                                            nsh_core::StyleDecl::Set(
                                                nsh_core::StyleKey::BackgroundColor,
                                                nsh_core::PropertyValue::Color(Some(
                                                    nsh_core::Color::from(parsed.light),
                                                )),
                                            ),
                                        ]);
                                        marks.insert(
                                            format!("textStyle[backgroundColor={color}]"),
                                            style,
                                        );
                                    }
                                }
                            }
                            if let Some(size) = attrs.get("fontSize").and_then(|v| v.as_str()) {
                                if let Some(points) =
                                    size.strip_suffix("px").and_then(|v| v.parse::<f32>().ok())
                                {
                                    let style = nsh_core::element::Style::from_decls([
                                        nsh_core::StyleDecl::Set(
                                            nsh_core::StyleKey::FontSize,
                                            nsh_core::PropertyValue::OptPoints(Some(Points(
                                                points,
                                            ))),
                                        ),
                                    ]);
                                    marks.insert(format!("textStyle[fontSize={size}]"), style);
                                }
                            }
                        }
                    }
                }
            }
            collect_doc_marks(item, marks);
        }
    }
}

fn wysiwyg_styles_from_doc(json: &str) -> RichEditorStyles {
    let mut marks = BTreeMap::new();
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(json) {
        collect_doc_marks(&value, &mut marks);
    }
    let mut styles = RichEditorStyles::default();
    styles.marks = Some(PartStyles(marks));
    styles
}

fn wysiwyg_styles(tags: &[rtcl_tk_runtime::TextTagView]) -> RichEditorStyles {
    let mut marks = BTreeMap::new();
    for tag in tags {
        if let Some(value) = tag.options.get("-foreground") {
            if let Some(color) = parse_color(value) {
                let style = nsh_core::element::Style::from_decls([nsh_core::StyleDecl::Set(
                    nsh_core::StyleKey::Color,
                    nsh_core::PropertyValue::Color(Some(nsh_core::Color::from(color.light))),
                )]);
                marks.insert(format!("textStyle[color={value}]"), style);
            }
        }
        if let Some(value) = tag.options.get("-background") {
            if let Some(color) = parse_color(value) {
                let style = nsh_core::element::Style::from_decls([nsh_core::StyleDecl::Set(
                    nsh_core::StyleKey::BackgroundColor,
                    nsh_core::PropertyValue::Color(Some(nsh_core::Color::from(color.light))),
                )]);
                marks.insert(format!("textStyle[backgroundColor={value}]"), style);
            }
        }
        if let Some(value) = tag.options.get("-font") {
            if let Some((_family, size, bold)) = rtcl_tk_runtime::resolve_font(value) {
                let style = nsh_core::element::Style::from_decls([nsh_core::StyleDecl::Set(
                    nsh_core::StyleKey::FontSize,
                    nsh_core::PropertyValue::OptPoints(Some(Points((size * 1.3333) as f32))),
                )]);
                marks.insert(format!("textStyle[fontSize={size}px]"), style);
                if bold {
                    let style = nsh_core::element::Style::from_decls([nsh_core::StyleDecl::Set(
                        nsh_core::StyleKey::FontWeight,
                        nsh_core::PropertyValue::FontWeight(Some(700)),
                    )]);
                    marks.insert("bold".to_string(), style);
                }
            }
        }
    }
    let mut styles = RichEditorStyles::default();
    styles.marks = Some(PartStyles(marks));
    styles
}

fn render_wysiwyg(tree: &TkTree, path: &str, tags: &[rtcl_tk_runtime::TextTagView]) -> AnyElement {
    let content = rtcl_tk_runtime::text_value(path);
    let signature = tags_signature(tags);
    let cached = rtcl_tk_runtime::rich_doc(path);
    let built = WYSIWYG.with(|map| {
        let mut map = map.borrow_mut();
        if let Some(entry) = map.get(path) {
            if entry.content == content && entry.signature == signature {
                let styles = match &cached {
                    Some(json) => wysiwyg_styles_from_doc(json),
                    None => wysiwyg_styles(tags),
                };
                return Some((entry.session.clone(), styles, entry.editor_ref));
            }
        }
        // The rich document is the data: prefer it, shifting its marks
        // when the text was edited outside the editor.
        if let Some(json) = &cached {
            let merged = match wysiwyg_session_from_doc(path, json) {
                Some((session, text)) if text == content => Some((json.clone(), session)),
                _ => rtcl_tk_runtime::merge_rich_doc(path, &content).and_then(|merged| {
                    wysiwyg_session_from_doc(path, &merged).map(|(session, _)| (merged, session))
                }),
            };
            if let Some((json, session)) = merged {
                let styles = wysiwyg_styles_from_doc(&json);
                let editor_ref = component_ref::<RichEditor>();
                map.insert(
                    path.to_string(),
                    WysiwygEntry {
                        content,
                        signature,
                        session: session.clone(),
                        editor_ref,
                    },
                );
                return Some((session, styles, editor_ref));
            }
        }
        let session = wysiwyg_session(path, &content, tags)?;
        let json = serde_json::to_string(&session.state().doc().to_json()).ok()?;
        rtcl_tk_runtime::set_rich_doc(path, json);
        let styles = wysiwyg_styles(tags);
        let editor_ref = component_ref::<RichEditor>();
        map.insert(
            path.to_string(),
            WysiwygEntry {
                content,
                signature,
                session: session.clone(),
                editor_ref,
            },
        );
        Some((session, styles, editor_ref))
    });
    let Some((session, styles, editor_ref)) = built else {
        return render_rich_text(tree, path, tags);
    };
    if let Some(index) = rtcl_tk_runtime::take_text_see(path) {
        if let Some(position) = rtcl_tk_runtime::text_index_doc_pos(path, index) {
            let editor_ref = editor_ref;
            spawn(async move {
                next_frame().await;
                if let Some(api) = editor_ref.api::<RichEditorApi>() {
                    api.scroll_to(position as u32);
                }
            });
        }
    }
    let change_path = path.to_string();
    let change_session = session.clone();
    let wheel_path = path.to_string();
    let motion_path = path.to_string();
    let press_path = path.to_string();
    let selection_path = path.to_string();
    let hover_path = path.to_string();
    let hover_out_path = path.to_string();
    let height = option(tree, path, "-height")
        .parse::<f32>()
        .unwrap_or(10.0)
        .clamp(3.0, 40.0);
    view()
        .w_full()
        .h(px(height * 18.0 + 8.0))
        .child(
            rich_editor()
                .editor(session)
                .size_full()
                .styles(styles)
                .on_change(move |_: &_| {
                    let state = change_session.state();
                    let doc = state.doc();
                    let text =
                        doc.text_between(0, doc.content().size(), Some("\n"), Some("\u{FFFC}"));
                    rtcl_tk_runtime::record_text_undo_if_changed(&change_path, &text);
                    if let Ok(json) = serde_json::to_string(&doc.to_json()) {
                        rtcl_tk_runtime::set_rich_doc(&change_path, json);
                    }
                    rtcl_tk_runtime::text_changed_editor(&change_path, &text);
                    rtcl_tk_runtime::sync_text_tags_from_doc(&change_path);
                    let tags_now = rtcl_tk_runtime::text_tags(&change_path);
                    let signature = tags_signature(&tags_now);
                    WYSIWYG.with(|map| {
                        if let Some(entry) = map.borrow_mut().get_mut(&change_path) {
                            entry.content = text;
                            entry.signature = signature;
                        }
                    });
                    rtcl_tk_runtime::request_render();
                })
                .on_wheel(move |delta: &Point<Points>| {
                    rtcl_tk_runtime::wheel_event(
                        &wheel_path,
                        -(delta.x.0 as f64),
                        -(delta.y.0 as f64),
                        0,
                    );
                })
                .on_motion(move |e: &MouseEvent| {
                    rtcl_tk_runtime::motion_event(
                        &motion_path,
                        e.position.x.0 as f64,
                        e.position.y.0 as f64,
                        tk_button(e.pressed_button),
                        tk_state(&e.modifiers),
                    );
                })
                .on_press(move |p: &RichEditorPress| {
                    rtcl_tk_runtime::text_tag_press(
                        &press_path,
                        p.pos as usize,
                        p.x,
                        p.y,
                        p.clicks,
                    );
                })
                .on_selection_change(move |s: &RichEditorSelection| {
                    rtcl_tk_runtime::text_selection_changed(&selection_path, s.head as usize);
                })
                .on_hover(move |h: &RichEditorHover| {
                    rtcl_tk_runtime::text_tag_hover(&hover_path, h.pos as usize, h.x, h.y);
                })
                .on_hover_out(move |_: &()| {
                    rtcl_tk_runtime::text_tag_hover_out(&hover_out_path);
                })
                .component_ref(&editor_ref),
        )
        .into_element()
}

fn render_rich_text(
    tree: &TkTree,
    path: &str,
    tags: &[rtcl_tk_runtime::TextTagView],
) -> AnyElement {
    let content = rtcl_tk_runtime::text_value(path);
    let chars = content.chars().collect::<Vec<_>>();
    let len = chars.len();
    let mut bounds = vec![0usize, len];
    for tag in tags {
        for (start, end) in &tag.ranges {
            bounds.push((*start).min(len));
            bounds.push((*end).min(len));
        }
    }
    bounds.sort_unstable();
    bounds.dedup();
    let base_size = 14.0f32;
    let default_color =
        option_color(tree, path, "-foreground").unwrap_or(AdaptiveColor::rgb(0x111827, 0xf3f4f6));
    let mut block = text("").text_size(px(base_size));
    for pair in bounds.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        if start >= end {
            continue;
        }
        let segment = chars[start..end].iter().collect::<String>();
        let mut color = default_color;
        let mut background = None;
        let mut family: Option<SharedString> = None;
        let mut size = base_size;
        let mut bold = false;
        for tag in tags {
            let covers = tag.ranges.iter().any(|(a, b)| start < *b && end > *a);
            if !covers {
                continue;
            }
            if let Some(value) = tag.options.get("-foreground") {
                if let Some(parsed) = parse_color(value) {
                    color = parsed;
                }
            }
            if let Some(value) = tag.options.get("-background") {
                if let Some(parsed) = parse_color(value) {
                    background = Some(parsed);
                }
            }
            if let Some(value) = tag.options.get("-font") {
                if let Some((font_family, point_size, is_bold)) =
                    rtcl_tk_runtime::resolve_font(value)
                {
                    if !font_family.is_empty() {
                        family = Some(SharedString::from(font_family));
                    }
                    size = (point_size * 1.3333) as f32;
                    bold = is_bold;
                }
            }
        }
        let mut span = text(segment).text_size(px(size)).text_color(color);
        if let Some(background) = background {
            span = span.bg(background);
        }
        if let Some(family) = family {
            span = span.font_family(family);
        }
        if bold {
            span = span.font_weight(FontWeight::BOLD);
        }
        block = block.child(span);
    }
    let height = option(tree, path, "-height")
        .parse::<f32>()
        .unwrap_or(24.0)
        .clamp(1.0, 40.0);
    let mut container = view().w_full().h(px(height * 18.0 + 8.0)).p(px(4.0));
    if let Some(bg) = option_color(tree, path, "-background") {
        container = container.bg(bg);
    }
    container
        .child(scroll().w_full().child(block))
        .into_element()
}

fn image_file_of(tree: &TkTree, path: &str) -> Option<String> {
    let name = option(tree, path, "-image");
    if name.is_empty() {
        return None;
    }
    rtcl_tk_runtime::image_path(name)
}

fn sized_image(file: String, name: &str) -> AnyElement {
    let mut element = nsh_core::element::image(file);
    if let Some((width, height)) = rtcl_tk_runtime::image_dimensions(name) {
        if width > 0 {
            element = element.w(px(width as f32));
        }
        if height > 0 {
            element = element.h(px(height as f32));
        }
    }
    element.into_element()
}

/// The canvas `text` item's font as the CSS shorthand the painter's
/// `font` op parses: Tk draws canvas text in the item's `-font` (the
/// canvas widget's when the item names none), whose point size the
/// renderer needs in CSS px (4/3 per point at 96 dpi).  Without this the
/// painter keeps its `10px sans-serif` canvas default, ~15% narrower than
/// the model measured (`font measure`), which wraps the line.
fn canvas_item_font(spec: &str) -> Option<String> {
    let (family, size, bold) = rtcl_tk_runtime::resolve_font(spec)?;
    let mut css = if bold {
        "bold ".to_string()
    } else {
        String::new()
    };
    css.push_str(&format!("{}", size * 1.3333));
    css.push_str("px");
    if !family.is_empty() {
        css.push(' ');
        css.push_str(&family);
    }
    Some(css)
}

fn font_of(tree: &TkTree, path: &str) -> (Option<SharedString>, f32, bool) {
    let mut spec = option(tree, path, "-font").to_string();
    if spec.is_empty() {
        spec = rtcl_tk_runtime::ttk_style_value(path, "-font").unwrap_or_default();
    }
    if spec.is_empty() {
        return (None, 14.0, false);
    }
    match rtcl_tk_runtime::resolve_font(&spec) {
        Some((family, size, bold)) => (
            (!family.is_empty()).then(|| SharedString::from(family)),
            (size * 1.3333) as f32,
            bold,
        ),
        None => (None, 14.0, false),
    }
}

fn styled_text(
    content: String,
    font: &(Option<SharedString>, f32, bool),
    color: AdaptiveColor,
) -> AnyElement {
    let mut element = text(content).text_size(px(font.1)).text_color(color);
    if let Some(family) = &font.0 {
        element = element.font_family(family.clone());
    }
    if font.2 {
        element = element.font_weight(FontWeight::BOLD);
    }
    element.into_element()
}

fn render_menu_bar(menu_path: &str) -> AnyElement {
    let Some(menu) = rtcl_tk_runtime::menu_snapshot(menu_path) else {
        return view().into_element();
    };
    // Alt mnemonics, bound only for the letters the bar's labels actually
    // use (`-underline`), while this bar is rendered. Always: they work
    // from inside a focused entry, as Tk's do. Apple platforms have no
    // menu mnemonics (Option+letter types characters), and the native
    // menubars keep their own.
    if !apple_keys() && !native_menu_platform() {
        let mut seen = std::collections::BTreeSet::new();
        for item in &menu.items {
            let label = item.options.get("-label").cloned().unwrap_or_default();
            let underline: usize = item
                .options
                .get("-underline")
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
            let Some(ch) = label.chars().nth(underline) else {
                continue;
            };
            let lower = ch.to_ascii_lowercase();
            if !lower.is_ascii_alphanumeric() || !seen.insert(lower) {
                continue;
            }
            let always = KeyOptions {
                when: nsh_core::keymap::When::Always,
                repeat: false,
            };
            on_key_with(&format!("alt+{lower}"), always, move |_: &str| {
                rtcl_tk_runtime::menu_menubar_mnemonic(lower);
            });
        }
    }
    let mut bar = view()
        .flex_row()
        .w_full()
        .items_center()
        .gap_1()
        .pb(px(2.0))
        .border_b(px(1.0))
        .border_color(AdaptiveColor::rgb(0xd1d5db, 0x4b5563));
    for (i, item) in menu.items.iter().enumerate() {
        if item.kind == "separator" {
            continue;
        }
        let label = item
            .options
            .get("-label")
            .cloned()
            .unwrap_or_else(|| "?".to_string());
        let path = menu_path.to_string();
        let submenu = item.options.get("-menu").cloned();
        bar = bar.child(
            nsh_base::button()
                .px(px(8.0))
                .py(px(3.0))
                .rounded(px(4.0))
                .child(
                    text(label)
                        .text_size(px(13.0))
                        .text_color(AdaptiveColor::rgb(0x111827, 0xf3f4f6)),
                )
                .on_press(move |_: &()| match &submenu {
                    Some(sub) if !sub.is_empty() => rtcl_tk_runtime::toggle_menu(sub),
                    _ => rtcl_tk_runtime::press_menu_item(&path, i),
                }),
        );
    }
    bar.into_element()
}

fn render_menu_dropdown(menu_path: &str) -> AnyElement {
    let Some(menu) = rtcl_tk_runtime::menu_snapshot(menu_path) else {
        return view().into_element();
    };
    // While a cascade is dropped down, its keys take over (registered
    // here, so they exist only for this render and return to the widgets
    // when it closes). Always: a posted menu takes the keyboard, Tk-like.
    let always = |repeat| KeyOptions {
        when: nsh_core::keymap::When::Always,
        repeat,
    };
    for (keystroke, down) in [("down", true), ("up", false)] {
        on_key_with(keystroke, always(true), move |_: &str| {
            rtcl_tk_runtime::menu_open_move(down);
        });
    }
    for (keystroke, next) in [("right", true), ("left", false)] {
        on_key_with(keystroke, always(false), move |_: &str| {
            rtcl_tk_runtime::menu_open_sibling(next);
        });
    }
    on_key_with("return", always(false), |_: &str| {
        rtcl_tk_runtime::menu_open_invoke();
    });
    on_key_with("escape", always(false), |_: &str| {
        rtcl_tk_runtime::menu_open_close();
    });
    let mut panel = view()
        .absolute()
        .top(px(30.0))
        .left(px(8.0))
        .flex_col()
        .w(px(220.0))
        .p(px(4.0))
        .gap_1()
        .rounded(px(6.0))
        .border_1()
        .border_color(AdaptiveColor::rgb(0xd1d5db, 0x4b5563))
        .bg(AdaptiveColor::rgb(0xffffff, 0x1f2937));
    for (i, item) in menu.items.iter().enumerate() {
        if item.kind == "separator" {
            panel = panel.child(
                view()
                    .w_full()
                    .h(px(1.0))
                    .bg(AdaptiveColor::rgb(0xe5e7eb, 0x374151)),
            );
            continue;
        }
        let label = item.options.get("-label").cloned().unwrap_or_default();
        let var = item.options.get("-variable").cloned().unwrap_or_default();
        let on = item
            .options
            .get("-onvalue")
            .cloned()
            .unwrap_or_else(|| "1".to_string());
        let value = item.options.get("-value").cloned().unwrap_or_default();
        let mark = match item.kind.as_str() {
            "checkbutton" => {
                if rtcl_tk_runtime::var_value(&var).is_some_and(|v| v == on) {
                    "☑ "
                } else {
                    "☐ "
                }
            }
            "radiobutton" => {
                if rtcl_tk_runtime::var_value(&var).is_some_and(|v| v == value) {
                    "◉ "
                } else {
                    "○ "
                }
            }
            "cascade" => "",
            _ => "",
        };
        let suffix = if item.kind == "cascade" { " ▸" } else { "" };
        let accelerator = item
            .options
            .get("-accelerator")
            .map(|value| format!("    {value}"))
            .unwrap_or_default();
        let label = format!("{label}{accelerator}");
        let disabled = item.options.get("-state").is_some_and(|s| s == "disabled");
        let path = menu_path.to_string();
        // The keyboard-focused entry highlights like a hovered one.
        let focused = rtcl_tk_runtime::menu_focused_item()
            .is_some_and(|(path, index)| path == menu_path && index == i);
        if disabled {
            panel = panel.child(
                text(format!("{mark}{label}{suffix}"))
                    .text_size(px(13.0))
                    .text_color(AdaptiveColor::rgb(0x9ca3af, 0x6b7280)),
            );
            continue;
        }
        let mut entry = nsh_base::button()
            .w_full()
            .justify_start()
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(4.0))
            .child(
                text(format!("{mark}{label}{suffix}"))
                    .text_size(px(13.0))
                    .text_color(AdaptiveColor::rgb(0x111827, 0xf3f4f6)),
            )
            .on_press(move |_: &()| {
                rtcl_tk_runtime::press_menu_item(&path, i);
            });
        if focused {
            entry = entry.bg(AdaptiveColor::rgb(0xe5e7eb, 0x374151));
        }
        panel = panel.child(entry);
    }
    let layout_path = menu_path.to_string();
    panel = panel.on_layout(move |b: &Bounds<Points>| {
        rtcl_tk_runtime::configure_event(
            &layout_path,
            b.size.width.0 as f64,
            b.size.height.0 as f64,
        );
    });
    panel.into_element()
}

fn render_children(tree: &TkTree, path: &str) -> AnyElement {
    let Some(node) = tree.get(path) else {
        return view().into_element();
    };
    // A parent whose children use grid renders rows of cells; pack lays
    // out along one axis (left/right children become a row).
    if node
        .children
        .iter()
        .any(|c| tree.get(c).is_some_and(|n| n.grid.is_some()))
    {
        return render_grid(tree, path);
    }
    // Pack children flow in order; consecutive left/right children share
    // a row, with the right-hand ones pushed to its end (a listbox and its
    // scrollbar, for instance).
    let mut container = view().flex_col().gap_2();
    let mut placed = Vec::new();
    let mut i = 0;
    while i < node.children.len() {
        let child = &node.children[i];
        if tree
            .get(child)
            .is_some_and(|n| n.kind == WidgetKind::Toplevel)
        {
            // Toplevels are windows, not packed children.
            i += 1;
            continue;
        }
        if tree.get(child).is_some_and(|n| n.place.is_some()) {
            placed.push(child);
            i += 1;
            continue;
        }
        let side = tree
            .get(child)
            .and_then(|n| n.pack.clone())
            .map(|p| p.side)
            .unwrap_or(PackSide::Top);
        if matches!(side, PackSide::Left | PackSide::Right) {
            let mut lefts = Vec::new();
            let mut rights = Vec::new();
            while i < node.children.len() {
                let c = &node.children[i];
                if tree.get(c).is_some_and(|n| n.kind == WidgetKind::Toplevel) {
                    i += 1;
                    continue;
                }
                let s = tree
                    .get(c)
                    .and_then(|n| n.pack.clone())
                    .map(|p| p.side)
                    .unwrap_or(PackSide::Top);
                match s {
                    PackSide::Left => lefts.push(c),
                    PackSide::Right => rights.push(c),
                    _ => break,
                }
                i += 1;
            }
            let mut row = view().flex_row().items_center().gap_2().w_full();
            for c in lefts {
                row = row.child(render_packed(tree, c, true));
            }
            if !rights.is_empty() {
                for c in rights {
                    row = row.child(render_packed(tree, c, true));
                }
            }
            container = container.child(row);
        } else {
            container = container.child(render_packed(tree, child, false));
            i += 1;
        }
    }
    for child in placed {
        container = container.child(render_placed(tree, child));
    }
    container.into_element()
}

fn render_placed(tree: &TkTree, path: &str) -> AnyElement {
    let Some(info) = tree.get(path).and_then(|n| n.place.clone()) else {
        return render_node(tree, path);
    };
    let mut cell = view().absolute();
    cell = if info.relx != 0.0 {
        cell.left(relative(info.relx as f32))
    } else {
        cell.left(px(info.x as f32))
    };
    cell = if info.rely != 0.0 {
        cell.top(relative(info.rely as f32))
    } else {
        cell.top(px(info.y as f32))
    };
    if let Some(w) = info.relwidth {
        cell = cell.w(relative(w as f32));
    } else if let Some(w) = info.width {
        cell = cell.w(px(w as f32));
    }
    if let Some(h) = info.relheight {
        cell = cell.h(relative(h as f32));
    } else if let Some(h) = info.height {
        cell = cell.h(px(h as f32));
    }
    // `-anchor` says which point of the widget the coordinates name.
    let anchor = info.anchor.as_str();
    let fx = if anchor.contains('e') && !anchor.contains('w') {
        1.0f32
    } else if anchor == "center" {
        0.5
    } else {
        0.0
    };
    let fy = if anchor.contains('s') && !anchor.contains('n') {
        1.0f32
    } else if anchor == "center" {
        0.5
    } else {
        0.0
    };
    if fx != 0.0 {
        cell = cell.translate_x(relative(-fx));
    }
    if fy != 0.0 {
        cell = cell.translate_y(relative(-fy));
    }
    cell.child(render_node(tree, path)).into_element()
}

fn render_packed(tree: &TkTree, path: &str, in_row: bool) -> AnyElement {
    let pack = tree.get(path).and_then(|n| n.pack.clone());
    let mut cell = view();
    if let Some(p) = &pack {
        if p.expand {
            cell = cell.flex_grow(1.0);
        }
        match p.fill {
            Fill::X | Fill::Both if !in_row => cell = cell.w_full(),
            _ => {}
        }
        match p.fill {
            Fill::Y | Fill::Both => cell = cell.h_full(),
            _ => {}
        }
        if p.padx > 0.0 || p.pady > 0.0 {
            cell = cell.px(px(p.padx as f32)).py(px(p.pady as f32));
        }
        if p.anchor.contains('w') && !p.anchor.contains('e') {
            cell = cell.self_start();
        } else if p.anchor.contains('e') && !p.anchor.contains('w') {
            cell = cell.self_end();
        }
    }
    let inner = cell.child(render_node(tree, path));
    if !in_row
        && pack
            .as_ref()
            .is_some_and(|p| !matches!(p.fill, Fill::X | Fill::Both))
    {
        // A parcel that does not fill starts at the leading edge; nsh's
        // column default would align it to the end.
        view()
            .w_full()
            .flex_row()
            .justify_start()
            .child(inner)
            .into_element()
    } else {
        inner.into_element()
    }
}

fn render_grid(tree: &TkTree, path: &str) -> AnyElement {
    let Some(node) = tree.get(path) else {
        return view().into_element();
    };
    let mut rows: BTreeMap<i64, Vec<(&str, i64)>> = BTreeMap::new();
    for child in &node.children {
        if let Some(g) = tree.get(child).and_then(|n| n.grid) {
            rows.entry(g.row)
                .or_default()
                .push((child.as_str(), g.column));
        }
    }
    let mut container = view().flex_col().gap_2();
    for (row_index, mut cells) in rows {
        cells.sort_by_key(|(_, column)| *column);
        let mut row = view().flex_row().items_center().gap_2().w_full();
        let row_weight = rtcl_tk_runtime::grid_weight(path, row_index, true);
        if row_weight > 0 {
            row = row.flex_grow(row_weight as f32);
        }
        for (child, column) in cells {
            let weight = rtcl_tk_runtime::grid_weight(path, column, false).max(1) as f32;
            let mut cell = view().flex_grow(weight);
            if let Some(g) = tree.get(child).and_then(|n| n.grid) {
                if g.sticky.left && g.sticky.right {
                    cell = cell.w_full();
                }
                if g.padx > 0.0 || g.pady > 0.0 {
                    cell = cell.px(px(g.padx as f32)).py(px(g.pady as f32));
                }
            }
            row = row.child(cell.child(render_node(tree, child)));
        }
        container = container.child(row);
    }
    container.into_element()
}

fn render_entry_input(tree: &TkTree, path: &str, spinbox: bool) -> AnyElement {
    let path = path.to_string();
    let show = option(tree, path.as_str(), "-show").to_string();
    let disabled = is_disabled(tree, path.as_str());
    let readonly = option(tree, path.as_str(), "-state") == "readonly";
    let change_path = path.clone();
    let submit_path = path.clone();
    let key_path = path.clone();
    let paste_path = path.clone();
    let press_path = path.clone();
    let focus_path = path.clone();
    let focus_in_path = path.clone();
    let enter_path = path.clone();
    let leave_path = path.clone();
    let move_path = path.clone();
    let layout_path = path.clone();
    let wheel_path = path.clone();
    nsh_base::input()
        .value(rtcl_tk_runtime::entry_value(&path))
        .auto_focus(rtcl_tk_runtime::focused(&path))
        .masked(!show.is_empty())
        .disabled(disabled)
        .readonly(readonly)
        .on_change(move |text: &str| {
            rtcl_tk_runtime::entry_changed(&change_path, text);
        })
        .on_submit(move |_: &str| {
            rtcl_tk_runtime::entry_submitted(&submit_path);
        })
        .on_key_press(move |key: &str| {
            let tcl_key = if key == "Enter" { "Return" } else { key };
            let character = if key.chars().count() == 1 { key } else { "" };
            if spinbox {
                rtcl_tk_runtime::spinbox_key(&key_path, tcl_key, character);
            } else {
                rtcl_tk_runtime::entry_key(&key_path, tcl_key, character);
            }
        })
        .on_paste(move |_: &PasteEvent| {
            rtcl_tk_runtime::paste_event(&paste_path);
        })
        .on_press(move |e: &PressEvent| {
            rtcl_tk_runtime::widget_press(
                &press_path,
                e.position.x.0 as f64,
                e.position.y.0 as f64,
                e.clicks,
            );
            rtcl_tk_runtime::focus_widget(&focus_path);
        })
        .on_focus(move |_: &()| {
            rtcl_tk_runtime::focus_widget(&focus_in_path);
        })
        .on_mouse_enter(move |e: &MouseEvent| {
            rtcl_tk_runtime::enter_event(&enter_path, e.position.x.0 as f64, e.position.y.0 as f64);
        })
        .on_mouse_leave(move |e: &MouseEvent| {
            rtcl_tk_runtime::leave_event(&leave_path, e.position.x.0 as f64, e.position.y.0 as f64);
        })
        .on_mouse_move(move |e: &MouseEvent| {
            rtcl_tk_runtime::motion_event(
                &move_path,
                e.position.x.0 as f64,
                e.position.y.0 as f64,
                tk_button(e.pressed_button),
                tk_state(&e.modifiers),
            );
        })
        .on_layout(move |b: &Bounds<Points>| {
            rtcl_tk_runtime::configure_event(
                &layout_path,
                b.size.width.0 as f64,
                b.size.height.0 as f64,
            );
        })
        .on_wheel(move |e: &WheelEvent| {
            rtcl_tk_runtime::wheel_event(
                &wheel_path,
                -(e.delta.x.0 as f64),
                -(e.delta.y.0 as f64),
                tk_state(&e.modifiers),
            );
        })
        .into_element()
}

/// The items of a Tk menu as nsh menu items (for `menubutton`).
fn menubutton_menu_items(menu_path: &str) -> Vec<AnyElement> {
    let Some(menu) = rtcl_tk_runtime::menu_snapshot(menu_path) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for (index, item) in menu.items.iter().enumerate() {
        let label = item.options.get("-label").cloned().unwrap_or_default();
        let disabled = item
            .options
            .get("-state")
            .is_some_and(|state| state == "disabled");
        match item.kind.as_str() {
            "separator" => {
                items.push(menu_separator().into_element());
            }
            "cascade" => {
                let sub_path = item.options.get("-menu").cloned().unwrap_or_default();
                let mut sub = submenu().trigger(
                    text(label)
                        .text_size(px(13.0))
                        .text_color(AdaptiveColor::rgb(0x111827, 0xf3f4f6)),
                );
                if !sub_path.is_empty() {
                    for child in menubutton_menu_items(&sub_path) {
                        sub = sub.child(child);
                    }
                }
                items.push(sub.into_element());
            }
            kind => {
                let mut entry = menu_item().disabled(disabled).child(
                    text(label)
                        .text_size(px(13.0))
                        .text_color(AdaptiveColor::rgb(0x111827, 0xf3f4f6)),
                );
                if matches!(kind, "checkbutton" | "radiobutton") {
                    entry =
                        entry.checked(Some(rtcl_tk_runtime::menu_item_checked(menu_path, index)));
                }
                let select_path = menu_path.to_string();
                items.push(
                    entry
                        .on_select(move || rtcl_tk_runtime::press_menu_item(&select_path, index))
                        .into_element(),
                );
            }
        }
    }
    items
}

/// A `panedwindow`: nsh resizable panels, one per pane, split by sashes.
fn render_panedwindow(tree: &TkTree, path: &str) -> AnyElement {
    let horizontal = option(tree, path, "-orient") == "horizontal";
    let height = option(tree, path, "-height")
        .parse::<f32>()
        .ok()
        .filter(|height| *height > 0.0)
        .unwrap_or(200.0);
    let mut group = if horizontal {
        h_resizable()
    } else {
        v_resizable()
    };
    group = group.handle_style(move |s| {
        if horizontal {
            s.w(px(4.0)).bg(AdaptiveColor::rgb(0xd1d5db, 0x4b5563))
        } else {
            s.h(px(4.0)).bg(AdaptiveColor::rgb(0xd1d5db, 0x4b5563))
        }
    });
    let panes = rtcl_tk_runtime::paned_panes(path).unwrap_or_default();
    let hidden = |pane: &rtcl_tk_runtime::PanedPane| {
        pane.options
            .get("-hide")
            .is_some_and(|value| matches!(value.as_str(), "1" | "true" | "yes" | "on"))
    };
    let weight_of = |pane: &rtcl_tk_runtime::PanedPane| {
        pane.options
            .get("-weight")
            .and_then(|value| value.parse::<f32>().ok())
            .filter(|weight| *weight > 0.0)
            .unwrap_or(0.0)
    };
    let total_weight: f32 = panes
        .iter()
        .filter(|pane| !hidden(pane))
        .map(&weight_of)
        .sum();
    for pane in panes.iter().filter(|pane| !hidden(pane)) {
        let mut panel = resizable_panel().min_size(px(1.0));
        if let Some(minsize) = pane
            .options
            .get("-minsize")
            .and_then(|value| value.parse::<f32>().ok())
            .filter(|size| *size > 0.0)
        {
            panel = panel.min_size(px(minsize));
        }
        let requested = pane
            .options
            .get("-width")
            .and_then(|value| value.parse::<f32>().ok())
            .filter(|size| *size > 0.0);
        if let Some(width) = requested {
            panel = panel.size(Some(px(width)));
        } else if total_weight > 0.0 {
            let weight = weight_of(pane);
            if weight > 0.0 {
                // nsh panels share space equally; approximate ttk's
                // `-weight` by an initial weighted share.
                panel = panel.size(Some(px((weight / total_weight * 400.0).max(40.0))));
            }
        }
        if pane
            .options
            .get("-stretch")
            .is_some_and(|value| value == "never")
        {
            panel = panel.fixed(true);
        }
        panel = panel.child(render_node(tree, &pane.path));
        group = group.child(panel);
    }
    let resize_path = path.to_string();
    group = group.on_resize(move |sizes: &Vec<Points>| {
        let sizes = sizes.iter().map(|size| size.0 as f64).collect::<Vec<_>>();
        rtcl_tk_runtime::paned_set_sizes(&resize_path, sizes);
    });
    view().w_full().h(px(height)).child(group).into_element()
}

/// A `menubutton`: a button that posts its `-menu` (nsh's menu component
/// positions the dropdown and closes it on an outside press or Escape).
fn render_menubutton(tree: &TkTree, path: &str) -> AnyElement {
    let label = rtcl_tk_runtime::display_text(path);
    let disabled = is_disabled(tree, path);
    let menu_path = option(tree, path, "-menu").to_string();
    let press_path = path.to_string();
    let trigger = nsh_base::button()
        .px(px(8.0))
        .py(px(3.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(AdaptiveColor::rgb(0xd1d5db, 0x4b5563))
        .bg(AdaptiveColor::rgb(0xf9fafb, 0x1f2937))
        .disabled(disabled)
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .child(
                    text(label)
                        .text_size(px(13.0))
                        .text_color(AdaptiveColor::rgb(0x111827, 0xf3f4f6)),
                )
                .child(
                    text("\u{25be}")
                        .text_size(px(8.0))
                        .text_color(AdaptiveColor::rgb(0x6b7280, 0x9ca3af)),
                ),
        )
        .on_press(move |_: &()| {
            rtcl_tk_runtime::widget_press(&press_path, 0.0, 0.0, 1);
        });
    let mut menu = menu()
        .trigger(trigger)
        .placement(match option(tree, path, "-direction") {
            "above" => nsh_core::overlay::Placement::Top,
            "left" => nsh_core::overlay::Placement::Left,
            "right" => nsh_core::overlay::Placement::Right,
            _ => nsh_core::overlay::Placement::Bottom,
        });
    if !menu_path.is_empty() {
        for child in menubutton_menu_items(&menu_path) {
            menu = menu.child(child);
        }
    }
    menu.into_element()
}

/// A menu posted at a point (`tk_popup`/`menu post x y`): an invisible
/// 1×1 trigger at the point anchors nsh's menu overlay, opened under the
/// runtime's control and closed by an item, a press outside or Escape.
fn render_popup_menu(menu_path: &str, x: f64, y: f64) -> AnyElement {
    let mut posted = menu()
        .open(Some(true))
        .on_open_change(move |event: &MenuEvent| {
            if let MenuEvent::OpenChange(false, _) = event {
                rtcl_tk_runtime::close_popup_menu();
            }
        });
    for child in menubutton_menu_items(menu_path) {
        posted = posted.child(child);
    }
    view()
        .absolute()
        .left(px(x as f32))
        .top(px(y as f32))
        .w(px(1.0))
        .h(px(1.0))
        .child(posted)
        .into_element()
}

/// A secondary `toplevel`: an in-window floating card with a title bar
/// and close button (nsh renders one platform window, so Tk's extra
/// windows live over the main one).
fn render_toplevel_window(
    tree: &TkTree,
    window: &rtcl_tk_runtime::ToplevelView,
    index: usize,
) -> AnyElement {
    let wx = window.x.unwrap_or(40.0 + index as f64 * 26.0);
    let wy = window.y.unwrap_or(40.0 + index as f64 * 26.0);
    let x = wx as f32;
    let y = wy as f32;
    let width = window.width as f32;
    let height = window.height as f32;
    let path = window.path.clone();
    let close_path = window.path.clone();
    view()
        .absolute()
        .left(px(x))
        .top(px(y))
        .w(px(width))
        .h(px(height))
        .flex_col()
        .overflow_hidden()
        .rounded(px(6.0))
        .border_1()
        .border_color(AdaptiveColor::rgb(0x9ca3af, 0x6b7280))
        .bg(AdaptiveColor::rgb(0xffffff, 0x111827))
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .w_full()
                .px(px(8.0))
                .py(px(4.0))
                .bg(AdaptiveColor::rgb(0xf3f4f6, 0x1f2937))
                .border_b(px(1.0))
                .border_color(AdaptiveColor::rgb(0xd1d5db, 0x4b5563))
                .cursor(Cursor::Move)
                .on(EventKind::PressDown, {
                    let drag_path = window.path.clone();
                    move |p: &EventPayload| {
                        if let EventPayload::Press(e) = p {
                            WINDOW_DRAGS.with(|map| {
                                map.borrow_mut().insert(
                                    drag_path.clone(),
                                    (
                                        e.page_position.x.0 as f64,
                                        e.page_position.y.0 as f64,
                                        wx,
                                        wy,
                                    ),
                                );
                            });
                        }
                    }
                })
                .on(EventKind::PressUp, {
                    let drag_path = window.path.clone();
                    move |_: &EventPayload| {
                        WINDOW_DRAGS.with(|map| {
                            map.borrow_mut().remove(&drag_path);
                        });
                    }
                })
                .on(EventKind::MouseMove, {
                    let drag_path = window.path.clone();
                    move |p: &EventPayload| {
                        let EventPayload::Mouse(e) = p else {
                            return;
                        };
                        if !matches!(e.pressed_button, Some(nsh_core::MouseButton::Left)) {
                            return;
                        }
                        let start = WINDOW_DRAGS.with(|map| map.borrow().get(&drag_path).copied());
                        let Some((sx, sy, wx, wy)) = start else {
                            return;
                        };
                        rtcl_tk_runtime::move_window(
                            &drag_path,
                            wx + (e.page_position.x.0 as f64 - sx),
                            wy + (e.page_position.y.0 as f64 - sy),
                        );
                    }
                })
                .child(
                    text(window.title.clone())
                        .text_size(px(13.0))
                        .text_color(AdaptiveColor::rgb(0x111827, 0xf3f4f6)),
                )
                .child(
                    nsh_base::button()
                        .px(px(6.0))
                        .py(px(1.0))
                        .rounded(px(3.0))
                        .accessibility_label("Close window")
                        .child(
                            text("\u{2715}")
                                .text_size(px(11.0))
                                .text_color(AdaptiveColor::rgb(0x6b7280, 0x9ca3af)),
                        )
                        .on_press(move |_: &()| {
                            rtcl_tk_runtime::close_window(&close_path);
                        }),
                ),
        )
        .child(
            view()
                .flex_col()
                .flex_1()
                .w_full()
                .p(px(6.0))
                .child(render_children(tree, &path)),
        )
        .into_element()
}

fn render_node(tree: &TkTree, path: &str) -> AnyElement {
    let Some(node) = tree.get(path) else {
        return text("").into_element();
    };
    match node.kind {
        WidgetKind::Toplevel | WidgetKind::Frame => {
            let mut frame = view().flex_col().gap_2();
            if let Some(bg) = option_color(tree, path, "-background") {
                frame = frame.bg(bg);
            }
            if node.kind == WidgetKind::Frame {
                frame = frame.p(px(4.0));
            }
            let press_path = path.to_string();
            let layout_path = path.to_string();
            frame = frame.on_layout(move |b: &Bounds<Points>| {
                rtcl_tk_runtime::configure_event(
                    &layout_path,
                    b.size.width.0 as f64,
                    b.size.height.0 as f64,
                );
            });
            frame = pointer_events!(frame, path);
            frame
                .on_press(move |e: &PressEvent| {
                    rtcl_tk_runtime::widget_press(
                        &press_path,
                        e.position.x.0 as f64,
                        e.position.y.0 as f64,
                        e.clicks,
                    );
                })
                .child(render_children(tree, path))
                .into_element()
        }
        WidgetKind::Labelframe => {
            let label = option(tree, path, "-text").to_string();
            let mut frame = view()
                .flex_col()
                .items_start()
                .w_full()
                .gap_2()
                .p(px(6.0))
                .rounded(px(4.0))
                .border_1()
                .border_color(AdaptiveColor::rgb(0xd1d5db, 0x4b5563));
            if let Some(bg) = option_color(tree, path, "-background") {
                frame = frame.bg(bg);
            }
            if !label.is_empty() {
                frame = frame.child(
                    text(label)
                        .text_size(px(12.0))
                        .text_color(AdaptiveColor::rgb(0x4b5563, 0xd1d5db)),
                );
            }
            frame = pointer_events!(frame, path);
            frame.child(render_children(tree, path)).into_element()
        }
        WidgetKind::Label => {
            if let Some(file) = image_file_of(tree, path) {
                return sized_image(file, option(tree, path, "-image"));
            }
            let font = font_of(tree, path);
            let mut container = view().w_full().items_start();
            if let Some(bg) = option_color(tree, path, "-background") {
                container = container.bg(bg);
            }
            let color = option_color(tree, path, "-foreground")
                .unwrap_or(AdaptiveColor::rgb(0x111827, 0xf3f4f6));
            let press_path = path.to_string();
            let layout_path = path.to_string();
            container = pointer_events!(container, path);
            container
                .on_layout(move |b: &Bounds<Points>| {
                    rtcl_tk_runtime::configure_event(
                        &layout_path,
                        b.size.width.0 as f64,
                        b.size.height.0 as f64,
                    );
                })
                .on_press(move |e: &PressEvent| {
                    rtcl_tk_runtime::widget_press(
                        &press_path,
                        e.position.x.0 as f64,
                        e.position.y.0 as f64,
                        e.clicks,
                    );
                })
                .child(styled_text(
                    rtcl_tk_runtime::display_text(path),
                    &font,
                    color,
                ))
                .into_element()
        }
        WidgetKind::Button => {
            let path = path.to_string();
            let disabled = is_disabled(tree, path.as_str());
            // A packed/gridded button whose parcel fills horizontally takes
            // its width (Tk `-fill x` / `-sticky ew`); otherwise it hugs its
            // content at the leading edge.
            let stretches = node
                .pack
                .as_ref()
                .is_some_and(|p| matches!(p.fill, Fill::X | Fill::Both))
                || node
                    .grid
                    .as_ref()
                    .is_some_and(|g| g.sticky.left && g.sticky.right);
            let mut button = nsh_base::button()
                .px(px(12.0))
                .py(px(6.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(AdaptiveColor::rgb(0xd1d5db, 0x4b5563))
                .bg(option_color(tree, path.as_str(), "-background")
                    .unwrap_or(AdaptiveColor::rgb(0xf3f4f6, 0x374151)))
                .disabled(disabled)
                // Tk centers a button's label in the widget.
                .items_center();
            if !stretches {
                button = button.self_start();
            }
            button = if let Some(file) = image_file_of(tree, path.as_str()) {
                button.child(sized_image(file, option(tree, path.as_str(), "-image")))
            } else {
                button.child(styled_text(
                    rtcl_tk_runtime::display_text(&path),
                    &font_of(tree, path.as_str()),
                    option_color(tree, path.as_str(), "-foreground")
                        .unwrap_or(AdaptiveColor::rgb(0x111827, 0xf9fafb)),
                ))
            };
            if !disabled {
                let press_path = path.clone();
                button = button.on_press(move |_: &()| {
                    rtcl_tk_runtime::press_button(&press_path);
                });
            }
            let layout_path = path.clone();
            button = button.on_layout(move |b: &Bounds<Points>| {
                rtcl_tk_runtime::configure_event(
                    &layout_path,
                    b.size.width.0 as f64,
                    b.size.height.0 as f64,
                );
            });
            button = pointer_events!(button, path);
            button.into_element()
        }
        WidgetKind::Entry => {
            let mut entry = view()
                .w_full()
                .rounded(px(4.0))
                .border_1()
                .border_color(AdaptiveColor::rgb(0xd1d5db, 0x4b5563))
                .bg(AdaptiveColor::rgb(0xffffff, 0x111827))
                .px(px(4.0))
                .py(px(2.0));
            // A pack without -fill shrink-wraps the tree, where w_full
            // collapses to the input's intrinsic width; the Tk width keeps
            // a floor (the entry may still stretch with -fill x).
            if let Some(width) = char_width_px(tree, path) {
                entry = entry.min_w(px(width));
            }
            entry
                .child(render_entry_input(tree, path, false))
                .into_element()
        }
        WidgetKind::Spinbox => {
            let press_path = path.to_string();
            let up_path = path.to_string();
            let down_path = path.to_string();
            let focus_up = path.to_string();
            let focus_down = path.to_string();
            let disabled = is_disabled(tree, path);
            let mut input = view()
                .flex_1()
                .rounded(px(4.0))
                .border_1()
                .border_color(AdaptiveColor::rgb(0xd1d5db, 0x4b5563))
                .bg(AdaptiveColor::rgb(0xffffff, 0x111827))
                .px(px(4.0))
                .py(px(2.0));
            if let Some(width) = char_width_px(tree, path) {
                input = input.min_w(px(width));
            }
            let input = input.child(render_entry_input(tree, path, true));
            let step_style = |button: nsh_base::ButtonElement| {
                button
                    .w(px(18.0))
                    .h(px(11.0))
                    .rounded(px(3.0))
                    .border_1()
                    .border_color(AdaptiveColor::rgb(0xd1d5db, 0x4b5563))
                    .bg(AdaptiveColor::rgb(0xf3f4f6, 0x374151))
                    .disabled(disabled)
            };
            let up = step_style(nsh_base::button())
                .accessibility_label("Increment")
                .child(
                    text("\u{25b4}")
                        .text_size(px(9.0))
                        .text_color(AdaptiveColor::rgb(0x374151, 0xd1d5db)),
                )
                .on_press(move |_: &()| {
                    rtcl_tk_runtime::widget_press(&press_path, 0.0, 0.0, 1);
                    rtcl_tk_runtime::spinbox_step(&up_path, 1);
                    rtcl_tk_runtime::focus_widget(&focus_up);
                });
            let down = step_style(nsh_base::button())
                .accessibility_label("Decrement")
                .child(
                    text("\u{25be}")
                        .text_size(px(9.0))
                        .text_color(AdaptiveColor::rgb(0x374151, 0xd1d5db)),
                )
                .on_press(move |_: &()| {
                    rtcl_tk_runtime::spinbox_step(&down_path, -1);
                    rtcl_tk_runtime::focus_widget(&focus_down);
                });
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .w_full()
                .child(input)
                .child(view().flex_col().gap(px(1.0)).child(up).child(down))
                .into_element()
        }
        WidgetKind::Menubutton => render_menubutton(tree, path),
        WidgetKind::Panedwindow => render_panedwindow(tree, path),
        WidgetKind::Sizegrip => view()
            .w(px(14.0))
            .h(px(14.0))
            .items_center()
            .justify_center()
            .child(
                text("\u{25e2}")
                    .text_size(px(11.0))
                    .text_color(AdaptiveColor::rgb(0x9ca3af, 0x6b7280)),
            )
            .into_element(),
        WidgetKind::Checkbutton => {
            let path = path.to_string();
            let checked = rtcl_tk_runtime::is_checked(&path);
            let label = rtcl_tk_runtime::display_text(&path);
            let disabled = is_disabled(tree, path.as_str());
            let press_path = path.clone();
            let mut control = nsh_base::checkbox()
                .checked(checked)
                .disabled(disabled)
                .flex_row()
                .items_center()
                .gap_2()
                .indicator_style(move |s| {
                    let box_style = s
                        .size(px(16.0))
                        .rounded(px(3.0))
                        .border_1()
                        .border_color(AdaptiveColor::rgb(0x6b7280, 0x9ca3af));
                    if checked {
                        box_style.bg(AdaptiveColor::rgb(0x2563eb, 0x3b82f6))
                    } else {
                        box_style.bg(AdaptiveColor::rgb(0xffffff, 0x1f2937))
                    }
                })
                .child(styled_text(
                    label,
                    &font_of(tree, path.as_str()),
                    AdaptiveColor::rgb(0x111827, 0xf3f4f6),
                ));
            if !disabled {
                control = control.on_change(move |_: &bool| {
                    rtcl_tk_runtime::press_button(&press_path);
                });
            }
            let layout_path = path.clone();
            control = control.on_layout(move |b: &Bounds<Points>| {
                rtcl_tk_runtime::configure_event(
                    &layout_path,
                    b.size.width.0 as f64,
                    b.size.height.0 as f64,
                );
            });
            control = pointer_events!(control, path);
            control.into_element()
        }
        WidgetKind::Radiobutton => {
            let path = path.to_string();
            let checked = rtcl_tk_runtime::is_checked(&path);
            let mark = if checked { "◉" } else { "○" };
            let label = rtcl_tk_runtime::display_text(&path);
            let disabled = is_disabled(tree, path.as_str());
            let press_path = path.clone();
            let row = view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    text(mark.to_string())
                        .text_size(px(16.0))
                        .text_color(AdaptiveColor::rgb(0x2563eb, 0x60a5fa)),
                )
                .child(styled_text(
                    label,
                    &font_of(tree, path.as_str()),
                    AdaptiveColor::rgb(0x111827, 0xf3f4f6),
                ));
            let mut control = nsh_base::radio()
                .checked(checked)
                .disabled(disabled)
                .flex_row()
                .items_center()
                .gap_2()
                .child(row);
            if !disabled {
                control = control.on_change(move |_: &bool| {
                    rtcl_tk_runtime::press_button(&press_path);
                });
            }
            let layout_path = path.clone();
            control = control.on_layout(move |b: &Bounds<Points>| {
                rtcl_tk_runtime::configure_event(
                    &layout_path,
                    b.size.width.0 as f64,
                    b.size.height.0 as f64,
                );
            });
            control = pointer_events!(control, path);
            control.into_element()
        }
        WidgetKind::Scale => {
            let path = path.to_string();
            let value = rtcl_tk_runtime::scale_value(&path);
            let from = effective(tree, path.as_str(), "-from")
                .parse::<f64>()
                .unwrap_or(0.0);
            let to = effective(tree, path.as_str(), "-to")
                .parse::<f64>()
                .unwrap_or(100.0);
            let step = effective(tree, path.as_str(), "-resolution")
                .parse::<f64>()
                .unwrap_or(1.0);
            let disabled = is_disabled(tree, path.as_str());
            let change_path = path.clone();
            let press_path = path.clone();
            let layout_path = path.clone();
            let mut row = view().flex_row().items_center().gap_2();
            if !option(tree, path.as_str(), "-label").is_empty() {
                row = row.child(text(option(tree, path.as_str(), "-label").to_string()));
            }
            let slider = nsh_base::slider()
                .value(move || SliderValue::Single(value))
                .min(from)
                .max(to)
                .step(step)
                .axis(Axis::Horizontal)
                .disabled(disabled)
                .track_style(|s| s.w(px(180.0)).h(px(24.0)).justify_center())
                .indicator_style(|s| s.h(px(4.0)).bg(AdaptiveColor::rgb(0xd1d5db, 0x4b5563)))
                .range_style(|s| s.h(px(4.0)).bg(AdaptiveColor::rgb(0x2563eb, 0x3b82f6)))
                .thumb_style(|s| {
                    s.size(px(14.0))
                        .rounded_full()
                        .bg(AdaptiveColor::rgb(0x2563eb, 0x3b82f6))
                })
                .on_layout(move |b: &Bounds<Points>| {
                    rtcl_tk_runtime::configure_event(
                        &layout_path,
                        b.size.width.0 as f64,
                        b.size.height.0 as f64,
                    );
                })
                .on_press_start(move |_: &()| {
                    rtcl_tk_runtime::widget_press(&press_path, 0.0, 0.0, 1);
                })
                .on_change(move |v: &SliderValue| {
                    rtcl_tk_runtime::scale_changed(&change_path, v.start());
                });
            row = row.child(pointer_events!(slider, path));
            row = row.child(text(format_number(value)).text_size(px(12.0)));
            row.into_element()
        }
        WidgetKind::Text => {
            let tags = rtcl_tk_runtime::text_tags(path);
            if !tags.is_empty() || rtcl_tk_runtime::rich_doc(path).is_some() {
                return render_wysiwyg(tree, path, &tags);
            }
            let path = path.to_string();
            let disabled = is_disabled(tree, path.as_str());
            let change_path = path.clone();
            let press_path = path.clone();
            let focus_path = path.clone();
            let wheel_path = path.clone();
            let enter_path = path.clone();
            let leave_path = path.clone();
            let move_path = path.clone();
            // `text see index` scrolls the native multiline input to the
            // line (element ref's ScrollTo, delivered next frame after
            // the view mounts).
            let input_ref = element_ref();
            INPUT_REFS.with(|map| map.borrow_mut().insert(path.clone(), input_ref.clone()));
            if let Some(index) = rtcl_tk_runtime::take_text_see(path.as_str()) {
                let line = rtcl_tk_runtime::text_value(path.as_str())
                    .chars()
                    .take(index)
                    .filter(|c| *c == '\n')
                    .count();
                let scroll_ref = input_ref.clone();
                spawn(async move {
                    next_frame().await;
                    scroll_ref.scroll_to(Point::new(px(0.0), px(line as f32 * 18.0)), false);
                });
            }
            // The widget's own width: Tk text wraps at its requested
            // pixel width (-width characters measured), not the window's.
            let (req_w, req_h) = rtcl_tk_runtime::text_request_pixels(path.as_str());
            nsh_base::input()
                .multiline(true)
                .w(px(req_w.max(40) as f32))
                .h(px(req_h.max(24) as f32))
                .auto_focus(rtcl_tk_runtime::focused(&path))
                .value(rtcl_tk_runtime::text_value(&path))
                .disabled(disabled)
                .on_change(move |text: &str| {
                    rtcl_tk_runtime::text_changed(&change_path, text);
                })
                .on_press(move |e: &PressEvent| {
                    rtcl_tk_runtime::widget_press(
                        &press_path,
                        e.position.x.0 as f64,
                        e.position.y.0 as f64,
                        e.clicks,
                    );
                    rtcl_tk_runtime::focus_widget(&focus_path);
                })
                .on_wheel(move |e: &WheelEvent| {
                    rtcl_tk_runtime::wheel_event(
                        &wheel_path,
                        -(e.delta.x.0 as f64),
                        -(e.delta.y.0 as f64),
                        tk_state(&e.modifiers),
                    );
                })
                .on_mouse_enter(move |e: &MouseEvent| {
                    rtcl_tk_runtime::enter_event(
                        &enter_path,
                        e.position.x.0 as f64,
                        e.position.y.0 as f64,
                    );
                })
                .on_mouse_leave(move |e: &MouseEvent| {
                    rtcl_tk_runtime::leave_event(
                        &leave_path,
                        e.position.x.0 as f64,
                        e.position.y.0 as f64,
                    );
                })
                .element_ref(&input_ref)
                .on_mouse_move(move |e: &MouseEvent| {
                    rtcl_tk_runtime::motion_event(
                        &move_path,
                        e.position.x.0 as f64,
                        e.position.y.0 as f64,
                        tk_button(e.pressed_button),
                        tk_state(&e.modifiers),
                    );
                })
                .into_element()
        }
        WidgetKind::Listbox => {
            let (items, selected) = rtcl_tk_runtime::list_items(path);
            let rows = option(tree, path, "-height")
                .parse::<usize>()
                .unwrap_or(10)
                .max(1);
            let total = items.len();
            let start = if total > rows {
                ((rtcl_tk_runtime::widget_scroll_fraction(path) * total as f64).round() as usize)
                    .min(total - rows)
            } else {
                0
            };
            let viewport_height = rows as f32 * 28.0 + 8.0;
            let content_height = (total as f32 * 28.0).max(viewport_height);
            let mut list = view()
                .flex_col()
                .w_full()
                .gap_1()
                .p(px(3.0))
                .h(px(content_height));
            let text_color = option_color(tree, path, "-foreground")
                .unwrap_or(AdaptiveColor::rgb(0x111827, 0xf3f4f6));
            let select_bg = option_color(tree, path, "-selectbackground")
                .unwrap_or(AdaptiveColor::rgb(0xdbeafe, 0x1e3a8a));
            let select_fg = option_color(tree, path, "-selectforeground")
                .unwrap_or(AdaptiveColor::rgb(0x111827, 0xf3f4f6));
            for (i, item) in items.iter().enumerate().skip(start).take(rows) {
                let selected = selected.contains(&i);
                let prefix = if selected { "▶ " } else { "   " };
                // Per-row `itemconfigure` colours win over the widget's.
                let item_bg = rtcl_tk_runtime::listbox_item_option(path, i, "-background")
                    .and_then(|value| parse_color(&value));
                let item_fg = rtcl_tk_runtime::listbox_item_option(path, i, "-foreground")
                    .and_then(|value| parse_color(&value));
                let item_select_bg =
                    rtcl_tk_runtime::listbox_item_option(path, i, "-selectbackground")
                        .and_then(|value| parse_color(&value));
                let item_select_fg =
                    rtcl_tk_runtime::listbox_item_option(path, i, "-selectforeground")
                        .and_then(|value| parse_color(&value));
                let row_path = path.to_string();
                list = list.child(
                    nsh_base::button()
                        .w_full()
                        .px(px(6.0))
                        .py(px(3.0))
                        .rounded(px(4.0))
                        .bg(if selected {
                            item_select_bg.unwrap_or(select_bg)
                        } else {
                            item_bg.unwrap_or_else(|| {
                                option_color(tree, path, "-background")
                                    .unwrap_or(AdaptiveColor::rgb(0xffffff, 0x111827))
                            })
                        })
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .child(
                                    text(prefix)
                                        .text_size(px(14.0))
                                        .text_color(AdaptiveColor::rgb(0x2563eb, 0x60a5fa)),
                                )
                                .child(text(item.clone()).text_size(px(14.0)).text_color(
                                    if selected {
                                        item_select_fg.unwrap_or(select_fg)
                                    } else {
                                        item_fg.unwrap_or(text_color)
                                    },
                                )),
                        )
                        .on_press(move |_: &()| {
                            rtcl_tk_runtime::listbox_select(&row_path, i);
                        }),
                );
            }
            // A native scroll view supplies the wheel/pan; the list itself
            // stays virtualized (only the visible slice is mounted) and the
            // scroll view's own offset is reset on every event.
            let scroll_ref = element_ref();
            let scroll_path = path.to_string();
            let layout_path = path.to_string();
            let scroller = nsh_core::element::scroll()
                .w_full()
                .h(px(viewport_height))
                .scrollbar(false)
                .rounded(px(4.0))
                .border_1()
                .border_color(AdaptiveColor::rgb(0xd1d5db, 0x4b5563))
                .bg(option_color(tree, path, "-background")
                    .unwrap_or(AdaptiveColor::rgb(0xffffff, 0x111827)))
                .element_ref(&scroll_ref)
                .on_layout(move |b: &Bounds<Points>| {
                    rtcl_tk_runtime::configure_event(
                        &layout_path,
                        b.size.width.0 as f64,
                        b.size.height.0 as f64,
                    );
                })
                .on_scroll(move |e: &ScrollEvent| {
                    let dy = e.offset.y.0 as f64;
                    if dy != 0.0 {
                        rtcl_tk_runtime::native_wheel(&scroll_path, dy, 28.0);
                        scroll_ref.scroll_to(Point::new(Points(0.0), Points(0.0)), false);
                    }
                })
                .child(list);
            let scroller = pointer_events!(scroller, path);
            scroller.into_element()
        }
        WidgetKind::Message => {
            let font = font_of(tree, path);
            let mut container = view().w_full().items_start();
            if let Some(bg) = option_color(tree, path, "-background") {
                container = container.bg(bg);
            }
            let color = option_color(tree, path, "-foreground")
                .unwrap_or(AdaptiveColor::rgb(0x111827, 0xf3f4f6));
            let press_path = path.to_string();
            let layout_path = path.to_string();
            container = pointer_events!(container, path);
            container
                .on_layout(move |b: &Bounds<Points>| {
                    rtcl_tk_runtime::configure_event(
                        &layout_path,
                        b.size.width.0 as f64,
                        b.size.height.0 as f64,
                    );
                })
                .on_press(move |e: &PressEvent| {
                    rtcl_tk_runtime::widget_press(
                        &press_path,
                        e.position.x.0 as f64,
                        e.position.y.0 as f64,
                        e.clicks,
                    );
                })
                .child(styled_text(
                    rtcl_tk_runtime::display_text(path),
                    &font,
                    color,
                ))
                .into_element()
        }
        WidgetKind::Scrollbar => {
            let horizontal = option(tree, path, "-orient") == "horizontal";
            let (first, last) = rtcl_tk_runtime::scrollbar_fraction(path);
            let first = first as f32;
            let span = (last - first as f64).max(0.08) as f32;
            let thumb_color = AdaptiveColor::rgb(0x9ca3af, 0x6b7280);
            let track_color = AdaptiveColor::rgb(0xe5e7eb, 0x374151);
            let arrow = |label: &str, step: i64, path: String| {
                let press_path = path.clone();
                nsh_base::button()
                    .px(px(2.0))
                    .py(px(1.0))
                    .child(text(label.to_string()).text_size(px(10.0)))
                    .on_press(move |_: &()| {
                        rtcl_tk_runtime::widget_press(&press_path, 0.0, 0.0, 1);
                        rtcl_tk_runtime::scrollbar_step(&path, step, false);
                    })
                    .into_element()
            };
            let mut bar = if horizontal {
                let width = 160.0f32;
                let left = arrow("←", -1, path.to_string());
                let right = arrow("→", 1, path.to_string());
                view()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(left)
                    .child(
                        view()
                            .w(px(width))
                            .h(px(14.0))
                            .rounded_full()
                            .bg(track_color)
                            .child(
                                view()
                                    .absolute()
                                    .left(px(first * width))
                                    .top(px(2.0))
                                    .w(px(span * width))
                                    .h(px(10.0))
                                    .rounded_full()
                                    .bg(thumb_color),
                            ),
                    )
                    .child(right)
            } else {
                let height = 100.0f32;
                let up = arrow("↑", -1, path.to_string());
                let down = arrow("↓", 1, path.to_string());
                view()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .child(up)
                    .child(
                        view()
                            .w(px(14.0))
                            .h(px(height))
                            .rounded_full()
                            .bg(track_color)
                            .child(
                                view()
                                    .absolute()
                                    .top(px(first * height))
                                    .left(px(2.0))
                                    .h(px(span * height))
                                    .w(px(10.0))
                                    .rounded_full()
                                    .bg(thumb_color),
                            ),
                    )
                    .child(down)
            };
            let layout_path = path.to_string();
            bar = pointer_events!(bar, path);
            bar = bar.on_layout(move |b: &Bounds<Points>| {
                rtcl_tk_runtime::configure_event(
                    &layout_path,
                    b.size.width.0 as f64,
                    b.size.height.0 as f64,
                );
            });
            bar.into_element()
        }
        WidgetKind::Separator => {
            let press_path = path.to_string();
            let press = move |e: &PressEvent| {
                rtcl_tk_runtime::widget_press(
                    &press_path,
                    e.position.x.0 as f64,
                    e.position.y.0 as f64,
                    e.clicks,
                );
            };
            if option(tree, path, "-orient") == "horizontal" {
                view()
                    .w_full()
                    .h(px(1.0))
                    .bg(AdaptiveColor::rgb(0xd1d5db, 0x4b5563))
                    .on_press(press)
                    .into_element()
            } else {
                let press_path = path.to_string();
                view()
                    .w(px(1.0))
                    .h(px(24.0))
                    .bg(AdaptiveColor::rgb(0xd1d5db, 0x4b5563))
                    .on_press(move |e: &PressEvent| {
                        rtcl_tk_runtime::widget_press(
                            &press_path,
                            e.position.x.0 as f64,
                            e.position.y.0 as f64,
                            e.clicks,
                        );
                    })
                    .into_element()
            }
        }
        WidgetKind::Progressbar => {
            let (value, max) = rtcl_tk_runtime::progressbar_value(path);
            let fraction = if max > 0.0 {
                (value / max).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            // Tk's progressbar is horizontal unless -orient says otherwise.
            let horizontal = effective(tree, path, "-orient") == "horizontal";
            let mut track = if horizontal {
                view()
                    .w_full()
                    .h(px(8.0))
                    .rounded_full()
                    .bg(AdaptiveColor::rgb(0xe5e7eb, 0x374151))
            } else {
                view()
                    .w(px(8.0))
                    .h(px(100.0))
                    .rounded_full()
                    .bg(AdaptiveColor::rgb(0xe5e7eb, 0x374151))
            };
            // The indicator is the value's share of the track, not a
            // fixed pixel width (a full-width track renders -value 60 as
            // 60 px, a tenth of Tk's bar).
            track = if horizontal {
                track.child(
                    view()
                        .h_full()
                        .w(relative(fraction))
                        .rounded_full()
                        .bg(AdaptiveColor::rgb(0x2563eb, 0x3b82f6)),
                )
            } else {
                track.child(
                    view()
                        .w_full()
                        .h(relative(fraction))
                        .rounded_full()
                        .bg(AdaptiveColor::rgb(0x2563eb, 0x3b82f6)),
                )
            };
            let press_path = path.to_string();
            let layout_path = path.to_string();
            track = pointer_events!(track, path);
            track
                .on_layout(move |b: &Bounds<Points>| {
                    rtcl_tk_runtime::configure_event(
                        &layout_path,
                        b.size.width.0 as f64,
                        b.size.height.0 as f64,
                    );
                })
                .on_press(move |e: &PressEvent| {
                    rtcl_tk_runtime::widget_press(
                        &press_path,
                        e.position.x.0 as f64,
                        e.position.y.0 as f64,
                        e.clicks,
                    );
                })
                .into_element()
        }
        WidgetKind::Notebook => {
            let pages = node.children.clone();
            let selected = rtcl_tk_runtime::notebook_selected(path);
            let mut tabs = view().flex_row().items_center().gap_1().w_full();
            for (i, page) in pages.iter().enumerate() {
                let label = tree
                    .get(page)
                    .and_then(|n| n.options.get("-text").cloned())
                    .unwrap_or_else(|| page.rsplit('.').next().unwrap_or(page).to_string());
                let notebook = path.to_string();
                let tab_path = path.to_string();
                tabs = tabs.child(
                    nsh_base::button()
                        .px(px(10.0))
                        .py(px(4.0))
                        .rounded(px(5.0))
                        .bg(if i == selected {
                            AdaptiveColor::rgb(0x2563eb, 0x3b82f6)
                        } else {
                            AdaptiveColor::rgb(0xe5e7eb, 0x374151)
                        })
                        .child(
                            text(label)
                                .text_size(px(13.0))
                                .text_color(if i == selected {
                                    AdaptiveColor::rgb(0xffffff, 0xffffff)
                                } else {
                                    AdaptiveColor::rgb(0x111827, 0xf3f4f6)
                                }),
                        )
                        .on_press(move |_: &()| {
                            // The tab button does not report where; %x/%y are
                            // relative to the tab, not the notebook.
                            rtcl_tk_runtime::widget_press(&tab_path, 0.0, 0.0, 1);
                            rtcl_tk_runtime::select_notebook_tab(&notebook, i);
                        }),
                );
            }
            let mut column = view().flex_col().gap_2().w_full().child(tabs);
            // Keep every page mounted and hide the inactive ones: re-mounting
            // the selected page on a switch loses its native widgets on GTK.
            for (i, page) in pages.iter().enumerate() {
                let body = view()
                    .w_full()
                    .items_start()
                    .p(px(6.0))
                    .child(render_node(tree, page));
                column = column.child(if i == selected { body } else { body.hidden() });
            }
            let layout_path = path.to_string();
            column = column.on_layout(move |b: &Bounds<Points>| {
                rtcl_tk_runtime::configure_event(
                    &layout_path,
                    b.size.width.0 as f64,
                    b.size.height.0 as f64,
                );
            });
            column = pointer_events!(column, path);
            column.into_element()
        }
        WidgetKind::Combobox => {
            let path = path.to_string();
            let values = rtcl_tk_runtime::combobox_values(&path);
            let open = rtcl_tk_runtime::open_combobox().as_deref() == Some(path.as_str());
            let disabled = is_disabled(tree, path.as_str());
            let readonly = option(tree, path.as_str(), "-state") == "readonly";
            let change_path = path.clone();
            let toggle_path = path.clone();
            let press_path = path.clone();
            let layout_path = path.clone();
            let row = view()
                .flex_row()
                .justify_start()
                .items_center()
                .gap_1()
                .child(
                    view().w(px(200.0)).child(
                        nsh_base::input()
                            .value(rtcl_tk_runtime::entry_value(&path))
                            .disabled(disabled)
                            .readonly(readonly)
                            .on_change(move |text: &str| {
                                rtcl_tk_runtime::entry_changed(&change_path, text);
                            }),
                    ),
                )
                .child(
                    nsh_base::button()
                        .px(px(8.0))
                        .py(px(5.0))
                        .rounded(px(5.0))
                        .border_1()
                        .border_color(AdaptiveColor::rgb(0xd1d5db, 0x4b5563))
                        .bg(AdaptiveColor::rgb(0xf3f4f6, 0x374151))
                        .disabled(disabled)
                        .child(
                            text("▼")
                                .text_size(px(13.0))
                                .text_color(AdaptiveColor::rgb(0x111827, 0xf9fafb)),
                        )
                        .on_press(move |_: &()| {
                            rtcl_tk_runtime::widget_press(&press_path, 0.0, 0.0, 1);
                            rtcl_tk_runtime::toggle_combobox(&toggle_path);
                        }),
                );
            let row = pointer_events!(row, path);
            let mut column = view().flex_col().items_start().w_full().gap_1().child(row);
            if open {
                let mut list = view()
                    .flex_col()
                    .w(px(220.0))
                    .p(px(3.0))
                    .gap_1()
                    .rounded(px(5.0))
                    .border_1()
                    .border_color(AdaptiveColor::rgb(0xd1d5db, 0x4b5563))
                    .bg(AdaptiveColor::rgb(0xffffff, 0x1f2937));
                for (i, value) in values.iter().enumerate() {
                    let value_path = path.clone();
                    list = list.child(
                        nsh_base::button()
                            .w_full()
                            .justify_start()
                            .px(px(6.0))
                            .py(px(3.0))
                            .rounded(px(4.0))
                            .child(
                                text(value.clone())
                                    .text_size(px(13.0))
                                    .text_color(AdaptiveColor::rgb(0x111827, 0xf3f4f6)),
                            )
                            .on_press(move |_: &()| {
                                rtcl_tk_runtime::press_combobox_item(&value_path, i);
                            }),
                    );
                }
                column = column.child(list);
            }
            column = column.on_layout(move |b: &Bounds<Points>| {
                rtcl_tk_runtime::configure_event(
                    &layout_path,
                    b.size.width.0 as f64,
                    b.size.height.0 as f64,
                );
            });
            column.into_element()
        }
        WidgetKind::Canvas => {
            let width = option(tree, path, "-width")
                .parse::<f32>()
                .unwrap_or(378.0)
                .max(1.0);
            let height = option(tree, path, "-height")
                .parse::<f32>()
                .unwrap_or(265.0)
                .max(1.0);
            let Some(model) = rtcl_tk_runtime::canvas_snapshot(path) else {
                return view().into_element();
            };
            let region = rtcl_core::value::Value::from_str(option(tree, path, "-scrollregion"))
                .as_list()
                .map(|list| {
                    list.iter()
                        .filter_map(|v| v.as_str().trim().parse::<f32>().ok())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let (x_off, y_off) = if region.len() >= 4 {
                (
                    model.xview as f32 * ((region[2] - region[0]) - width).max(0.0),
                    model.yview as f32 * ((region[3] - region[1]) - height).max(0.0),
                )
            } else {
                (0.0, 0.0)
            };
            let mut painter = Painter::new();
            if x_off != 0.0 || y_off != 0.0 {
                painter = painter.translate(-x_off, -y_off);
            }
            for item in &model.items {
                if item
                    .options
                    .get("-state")
                    .is_some_and(|state| state == "hidden")
                {
                    continue;
                }
                // Painter state is shared across items: reset the dash so a
                // dashed line does not leak into the following shapes.
                painter = painter.line_dash(&[]).line_dash_offset(0.0f32);
                let coords = &item.coords;
                let widget_font = option(tree, path, "-font").to_string();
                let option =
                    |name: &str| item.options.get(name).and_then(|value| parse_color(value));
                let center = match item.kind.as_str() {
                    "rectangle" | "oval" if coords.len() >= 4 => (
                        (coords[0] + coords[2]) as f32 / 2.0,
                        (coords[1] + coords[3]) as f32 / 2.0,
                    ),
                    "line" | "polygon" if coords.len() >= 2 => {
                        let n = (coords.len() / 2).max(1) as f32;
                        let mut sx = 0.0f32;
                        let mut sy = 0.0f32;
                        for pair in coords.chunks(2) {
                            sx += pair[0] as f32;
                            sy += pair.get(1).copied().unwrap_or(0.0) as f32;
                        }
                        (sx / n, sy / n)
                    }
                    "image" if coords.len() >= 2 => {
                        (coords[0] as f32 + 40.0, coords[1] as f32 + 40.0)
                    }
                    _ if coords.len() >= 2 => (coords[0] as f32, coords[1] as f32),
                    _ => (0.0, 0.0),
                };
                let angle = item
                    .options
                    .get("-angle")
                    .and_then(|value| value.parse::<f32>().ok())
                    .unwrap_or(0.0)
                    .to_radians();
                let rotated = angle != 0.0;
                if rotated {
                    painter = painter
                        .save()
                        .translate(center.0, center.1)
                        .rotate(angle)
                        .translate(-center.0, -center.1);
                }
                match item.kind.as_str() {
                    "rectangle" if coords.len() >= 4 => {
                        let (x, y, w, h) = (
                            coords[0] as f32,
                            coords[1] as f32,
                            (coords[2] - coords[0]) as f32,
                            (coords[3] - coords[1]) as f32,
                        );
                        if let Some(fill) = option("-fill") {
                            painter = painter.fill_color(fill.light).fill_rect(x, y, w, h);
                        }
                        if let Some(outline) = option("-outline") {
                            painter = painter
                                .stroke_color(outline.light)
                                .line_width(1.0f32)
                                .begin_path()
                                .rect(nsh_core::geometry::Bounds::new(
                                    Point::new(Points(x), Points(y)),
                                    Size::new(Points(w), Points(h)),
                                ))
                                .stroke();
                        }
                    }
                    "line" if coords.len() >= 4 => {
                        let color = option("-fill")
                            .or_else(|| option("-outline"))
                            .unwrap_or(AdaptiveColor::rgb(0x111827, 0xf3f4f6));
                        let line_width = item
                            .options
                            .get("-width")
                            .and_then(|v| v.parse::<f32>().ok())
                            .unwrap_or(1.0);
                        let smooth = item.options.get("-smooth").cloned().unwrap_or_default();
                        let points = coords
                            .chunks(2)
                            .filter(|p| p.len() == 2)
                            .map(|p| (p[0] as f32, p[1] as f32))
                            .collect::<Vec<_>>();
                        painter = painter
                            .stroke_color(color.light)
                            .line_width(line_width)
                            .begin_path()
                            .move_to(points[0].0, points[0].1);
                        if smooth == "bezier" && points.len() > 2 {
                            for i in 0..points.len() - 1 {
                                let p1 = points[i];
                                let p2 = points[i + 1];
                                let p0 = if i == 0 { p1 } else { points[i - 1] };
                                let p3 = if i + 2 < points.len() {
                                    points[i + 2]
                                } else {
                                    p2
                                };
                                let c1 = (p1.0 + (p2.0 - p0.0) / 6.0, p1.1 + (p2.1 - p0.1) / 6.0);
                                let c2 = (p2.0 - (p3.0 - p1.0) / 6.0, p2.1 - (p3.1 - p1.1) / 6.0);
                                painter = painter.bezier_curve_to(
                                    Point::new(Points(c1.0), Points(c1.1)),
                                    Point::new(Points(c2.0), Points(c2.1)),
                                    Point::new(Points(p2.0), Points(p2.1)),
                                );
                            }
                        } else if !matches!(smooth.as_str(), "" | "0" | "false" | "raw")
                            && points.len() > 2
                        {
                            for i in 1..points.len() - 1 {
                                let (cx, cy) = points[i];
                                let (nx, ny) = points[i + 1];
                                painter = painter.quadratic_curve_to(
                                    Point::new(Points(cx), Points(cy)),
                                    Point::new(Points((cx + nx) / 2.0), Points((cy + ny) / 2.0)),
                                );
                            }
                            let last = points[points.len() - 1];
                            painter = painter.line_to(last.0, last.1);
                        } else {
                            for (x, y) in &points[1..] {
                                painter = painter.line_to(*x, *y);
                            }
                        }
                        if let Some(dash) = item.options.get("-dash").filter(|d| !d.is_empty()) {
                            let segments = rtcl_core::value::Value::from_str(dash)
                                .as_list()
                                .map(|list| {
                                    list.iter()
                                        .filter_map(|v| v.as_str().parse::<f32>().ok())
                                        .map(Points)
                                        .collect::<Vec<_>>()
                                })
                                .unwrap_or_default();
                            if !segments.is_empty() {
                                painter = painter.line_dash(&segments);
                            }
                        }
                        if let Some(offset) = item
                            .options
                            .get("-dashoffset")
                            .and_then(|v| v.parse::<f32>().ok())
                        {
                            painter = painter.line_dash_offset(offset);
                        }
                        painter = painter.stroke();
                        let arrow = item.options.get("-arrow").cloned().unwrap_or_default();
                        if matches!(arrow.as_str(), "last" | "both") && points.len() >= 2 {
                            let n = points.len();
                            painter = arrow_head(
                                painter,
                                points[n - 2],
                                points[n - 1],
                                color.light,
                                10.0,
                            );
                        }
                        if matches!(arrow.as_str(), "first" | "both") && points.len() >= 2 {
                            painter = arrow_head(painter, points[1], points[0], color.light, 10.0);
                        }
                    }
                    "polygon" if coords.len() >= 4 => {
                        let points = coords
                            .chunks(2)
                            .filter(|p| p.len() == 2)
                            .map(|p| (p[0] as f32, p[1] as f32))
                            .collect::<Vec<_>>();
                        if let Some(fill) = option("-fill") {
                            painter = painter.fill_color(fill.light).begin_path();
                            painter = painter.move_to(points[0].0, points[0].1);
                            for (x, y) in &points[1..] {
                                painter = painter.line_to(*x, *y);
                            }
                            painter = painter.close_path().fill();
                        }
                        if let Some(outline) = option("-outline") {
                            painter = painter
                                .stroke_color(outline.light)
                                .line_width(1.0f32)
                                .begin_path();
                            painter = painter.move_to(points[0].0, points[0].1);
                            for (x, y) in &points[1..] {
                                painter = painter.line_to(*x, *y);
                            }
                            painter = painter.close_path().stroke();
                        }
                    }
                    "arc" if coords.len() >= 4 => {
                        let cx = ((coords[0] + coords[2]) / 2.0) as f32;
                        let cy = ((coords[1] + coords[3]) / 2.0) as f32;
                        let rx = ((coords[2] - coords[0]) / 2.0).abs() as f32;
                        let ry = ((coords[3] - coords[1]) / 2.0).abs() as f32;
                        let start = item
                            .options
                            .get("-start")
                            .and_then(|value| value.parse::<f32>().ok())
                            .unwrap_or(0.0)
                            .to_radians();
                        let extent = item
                            .options
                            .get("-extent")
                            .and_then(|value| value.parse::<f32>().ok())
                            .unwrap_or(90.0)
                            .to_radians();
                        let style = item
                            .options
                            .get("-style")
                            .map_or("pieslice", String::as_str);
                        // Tk angles go counterclockwise from 3 o'clock; the
                        // canvas API measures clockwise in y-down coordinates.
                        let theta = -start;
                        let start_point = (cx + rx * theta.cos(), cy + ry * theta.sin());
                        let (start_t, end_t) = (-start, -(start + extent));
                        let arc_path = |painter: Painter| {
                            painter.ellipse(
                                Point::new(Points(cx), Points(cy)),
                                Size::new(Points(rx), Points(ry)),
                                Radians(0.0),
                                Radians(start_t),
                                Radians(end_t),
                                extent > 0.0,
                            )
                        };
                        let width = item
                            .options
                            .get("-width")
                            .and_then(|value| value.parse::<f32>().ok())
                            .unwrap_or(1.0);
                        match style {
                            "arc" => {
                                if let Some(outline) = option("-outline") {
                                    painter = arc_path(
                                        painter
                                            .stroke_color(outline.light)
                                            .line_width(width)
                                            .begin_path(),
                                    )
                                    .stroke();
                                }
                            }
                            _ => {
                                painter = if style == "chord" {
                                    painter.begin_path().move_to(start_point.0, start_point.1)
                                } else {
                                    painter.begin_path().move_to(cx, cy)
                                };
                                painter = arc_path(painter).close_path();
                                if let Some(fill) = option("-fill") {
                                    painter = painter.fill_color(fill.light).fill();
                                }
                                if let Some(outline) = option("-outline") {
                                    painter = painter
                                        .stroke_color(outline.light)
                                        .line_width(width)
                                        .stroke();
                                }
                            }
                        }
                    }
                    "oval" if coords.len() >= 4 => {
                        let center = Point::new(
                            Points(((coords[0] + coords[2]) / 2.0) as f32),
                            Points(((coords[1] + coords[3]) / 2.0) as f32),
                        );
                        let radii = Size::new(
                            Points(((coords[2] - coords[0]).abs() / 2.0) as f32),
                            Points(((coords[3] - coords[1]).abs() / 2.0) as f32),
                        );
                        painter = painter.begin_path().ellipse(
                            center,
                            radii,
                            Radians(0.0),
                            Radians(0.0),
                            Radians(std::f32::consts::TAU),
                            false,
                        );
                        if let Some(fill) = option("-fill") {
                            painter = painter.fill_color(fill.light).fill();
                        }
                        if let Some(outline) = option("-outline") {
                            painter = painter
                                .stroke_color(outline.light)
                                .line_width(1.0f32)
                                .stroke();
                        }
                    }
                    "text" if coords.len() >= 2 => {
                        let text = item.options.get("-text").cloned().unwrap_or_default();
                        if !text.is_empty() {
                            let color =
                                option("-fill").unwrap_or(AdaptiveColor::rgb(0x111827, 0xf3f4f6));
                            let anchor =
                                item.options.get("-anchor").map_or("center", String::as_str);
                            // Tk's canvas default (Helvetica 12) when neither
                            // the item nor the widget names a font.  Set on
                            // every text item: the painter's font, like its
                            // dash state, persists across items.
                            let css_font = item
                                .options
                                .get("-font")
                                .cloned()
                                .filter(|spec| !spec.is_empty())
                                .unwrap_or(widget_font);
                            let css_font = if css_font.is_empty() {
                                // Tk's canvas default (Helvetica 12) when
                                // neither the item nor the widget names one.
                                canvas_item_font("Helvetica -12")
                            } else {
                                canvas_item_font(&css_font)
                            };
                            if let Some(css) = css_font {
                                painter = painter.font(&css);
                            }
                            let (align, baseline) = match anchor {
                                "n" => (CanvasTextAlign::Center, CanvasTextBaseline::Top),
                                "ne" => (CanvasTextAlign::Right, CanvasTextBaseline::Top),
                                "e" => (CanvasTextAlign::Right, CanvasTextBaseline::Middle),
                                "se" => (CanvasTextAlign::Right, CanvasTextBaseline::Bottom),
                                "s" => (CanvasTextAlign::Center, CanvasTextBaseline::Bottom),
                                "sw" => (CanvasTextAlign::Left, CanvasTextBaseline::Bottom),
                                "w" => (CanvasTextAlign::Left, CanvasTextBaseline::Middle),
                                "nw" => (CanvasTextAlign::Left, CanvasTextBaseline::Top),
                                _ => (CanvasTextAlign::Center, CanvasTextBaseline::Middle),
                            };
                            painter = painter
                                .text_align(align)
                                .text_baseline(baseline)
                                .fill_color(color.light)
                                .fill_text(&text, coords[0] as f32, coords[1] as f32);
                        }
                    }
                    "image" if coords.len() >= 2 => {
                        if let Some(name) = item.options.get("-image") {
                            if let Some(file) = rtcl_tk_runtime::image_path(name) {
                                let (iw, ih) =
                                    rtcl_tk_runtime::image_dimensions(name).unwrap_or((80, 80));
                                let anchor =
                                    item.options.get("-anchor").map_or("center", String::as_str);
                                let (dx, dy) = match anchor {
                                    "n" => (iw as f32 / 2.0, 0.0),
                                    "ne" => (iw as f32, 0.0),
                                    "e" => (iw as f32, ih as f32 / 2.0),
                                    "se" => (iw as f32, ih as f32),
                                    "s" => (iw as f32 / 2.0, ih as f32),
                                    "sw" => (0.0, ih as f32),
                                    "w" => (0.0, ih as f32 / 2.0),
                                    "nw" => (0.0, 0.0),
                                    _ => (iw as f32 / 2.0, ih as f32 / 2.0),
                                };
                                painter = painter.draw_image(
                                    &file,
                                    nsh_core::geometry::Bounds::new(
                                        Point::new(
                                            Points(coords[0] as f32 - dx),
                                            Points(coords[1] as f32 - dy),
                                        ),
                                        Size::new(Points(iw as f32), Points(ih as f32)),
                                    ),
                                );
                            }
                        }
                    }
                    _ => {}
                }
                if rotated {
                    painter = painter.restore();
                }
            }
            let mut container = view().w(px(width)).h(px(height)).items_start();
            if let Some(bg) = option_color(tree, path, "-background") {
                container = container.bg(bg);
            }
            let press_path = path.to_string();
            let layout_path = path.to_string();
            let wheel_path = path.to_string();
            let enter_path = path.to_string();
            let leave_path = path.to_string();
            let move_path = path.to_string();
            let down_path = path.to_string();
            let up_path = path.to_string();
            let long_path = path.to_string();
            let pan_path = path.to_string();
            let pinch_path = path.to_string();
            let rotation_path = path.to_string();
            let canvas = nsh_core::element::canvas(painter)
                .w(px(width))
                .h(px(height))
                .on_press(move |e: &PressEvent| {
                    rtcl_tk_runtime::canvas_press(
                        &press_path,
                        e.position.x.0 as f64,
                        e.position.y.0 as f64,
                    );
                })
                .on_wheel(move |e: &WheelEvent| {
                    rtcl_tk_runtime::wheel_event(
                        &wheel_path,
                        -(e.delta.x.0 as f64),
                        -(e.delta.y.0 as f64),
                        tk_state(&e.modifiers),
                    );
                })
                .on_mouse_enter(move |e: &MouseEvent| {
                    rtcl_tk_runtime::enter_event(
                        &enter_path,
                        e.position.x.0 as f64,
                        e.position.y.0 as f64,
                    );
                })
                .on_mouse_leave(move |e: &MouseEvent| {
                    rtcl_tk_runtime::leave_event(
                        &leave_path,
                        e.position.x.0 as f64,
                        e.position.y.0 as f64,
                    );
                })
                .on_mouse_move(move |e: &MouseEvent| {
                    let (x, y) = (e.position.x.0 as f64, e.position.y.0 as f64);
                    let touch = TOUCH_ACTIVE.with(|active| active.borrow().contains(&move_path));
                    if touch {
                        rtcl_tk_runtime::touch_event(&move_path, x, y, "move");
                    } else {
                        rtcl_tk_runtime::motion_event(
                            &move_path,
                            x,
                            y,
                            tk_button(e.pressed_button),
                            tk_state(&e.modifiers),
                        );
                    }
                })
                .on_press_down(move |e: &PressEvent| {
                    TOUCH_ACTIVE.with(|active| {
                        active.borrow_mut().insert(down_path.clone());
                    });
                    rtcl_tk_runtime::touch_event(
                        &down_path,
                        e.position.x.0 as f64,
                        e.position.y.0 as f64,
                        "start",
                    );
                })
                .on_press_up(move |e: &PressEvent| {
                    TOUCH_ACTIVE.with(|active| {
                        active.borrow_mut().remove(&up_path);
                    });
                    rtcl_tk_runtime::touch_event(
                        &up_path,
                        e.position.x.0 as f64,
                        e.position.y.0 as f64,
                        "end",
                    );
                })
                .on_long_press(move |e: &PressEvent| {
                    rtcl_tk_runtime::long_press_event(
                        &long_path,
                        e.position.x.0 as f64,
                        e.position.y.0 as f64,
                    );
                })
                .on_pan_start({
                    let pan_start_path = pan_path.clone();
                    move |e: &PanEvent| {
                        rtcl_tk_runtime::pan_event(
                            &pan_start_path,
                            e.translation.x.0 as f64,
                            e.translation.y.0 as f64,
                            e.cancelled,
                        );
                    }
                })
                .on_pan_end({
                    let pan_end_path = pan_path.clone();
                    move |e: &PanEvent| {
                        rtcl_tk_runtime::pan_event(
                            &pan_end_path,
                            e.translation.x.0 as f64,
                            e.translation.y.0 as f64,
                            e.cancelled,
                        );
                    }
                })
                .on_pinch_start({
                    let pinch_start_path = pinch_path.clone();
                    move |e: &GestureEvent| {
                        rtcl_tk_runtime::pinch_event(&pinch_start_path, f64::from(e.value));
                    }
                })
                .on_pinch_end({
                    let pinch_end_path = pinch_path.clone();
                    move |e: &GestureEvent| {
                        rtcl_tk_runtime::pinch_event(&pinch_end_path, f64::from(e.value));
                    }
                })
                .on_rotation_start({
                    let rotation_start_path = rotation_path.clone();
                    move |e: &GestureEvent<Radians>| {
                        rtcl_tk_runtime::rotation_event(
                            &rotation_start_path,
                            f64::from(e.value.0.to_degrees()),
                        );
                    }
                })
                .on_rotation_end({
                    let rotation_end_path = rotation_path.clone();
                    move |e: &GestureEvent<Radians>| {
                        rtcl_tk_runtime::rotation_event(
                            &rotation_end_path,
                            f64::from(e.value.0.to_degrees()),
                        );
                    }
                });
            container
                .on_layout(move |b: &Bounds<Points>| {
                    rtcl_tk_runtime::configure_event(
                        &layout_path,
                        b.size.width.0 as f64,
                        b.size.height.0 as f64,
                    );
                })
                .child(canvas)
                .into_element()
        }
        WidgetKind::Chart => {
            let width = option(tree, path, "-width")
                .parse::<f32>()
                .unwrap_or(300.0)
                .max(40.0);
            let height = option(tree, path, "-height")
                .parse::<f32>()
                .unwrap_or(160.0)
                .max(40.0);
            let values = rtcl_core::value::Value::from_str(option(tree, path, "-values"))
                .as_list()
                .map(|list| {
                    list.iter()
                        .filter_map(|v| v.as_str().trim().parse::<f64>().ok())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let labels = rtcl_core::value::Value::from_str(option(tree, path, "-labels"))
                .as_list()
                .map(|list| {
                    list.iter()
                        .map(|v| v.as_str().to_string())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let max = values.iter().copied().fold(0.0f64, f64::max).max(1.0);
            let count = values.len().max(1) as f32;
            let bar_width = ((width - 8.0 - (count - 1.0) * 6.0) / count).max(4.0);
            let accent = AdaptiveColor::rgb(0x2563eb, 0x3b82f6);
            let mut bars = view()
                .flex_row()
                .items_end()
                .justify_start()
                .w(px(width))
                .h(px(height))
                .gap_1();
            for (i, value) in values.iter().enumerate() {
                let bar_height = ((*value / max) as f32 * (height - 28.0)).max(2.0);
                let label = labels.get(i).cloned().unwrap_or_default();
                bars = bars.child(
                    view()
                        .flex_col()
                        .items_center()
                        .justify_end()
                        .h(px(height))
                        .child(
                            view()
                                .w(px(bar_width))
                                .h(px(bar_height))
                                .rounded_t(px(3.0))
                                .bg(accent),
                        )
                        .child(
                            text(label)
                                .text_size(px(11.0))
                                .text_color(AdaptiveColor::rgb(0x4b5563, 0xd1d5db)),
                        ),
                );
            }
            let mut chart = view().flex_col().items_start().gap_2();
            if let Some(bg) = option_color(tree, path, "-background") {
                chart = chart.bg(bg);
            }
            let title = option(tree, path, "-title");
            if !title.is_empty() {
                chart = chart.child(
                    text(title.to_string())
                        .text_size(px(13.0))
                        .text_color(AdaptiveColor::rgb(0x111827, 0xf3f4f6)),
                );
            }
            let press_path = path.to_string();
            chart = pointer_events!(chart, path);
            chart
                .on_press(move |e: &PressEvent| {
                    rtcl_tk_runtime::widget_press(
                        &press_path,
                        e.position.x.0 as f64,
                        e.position.y.0 as f64,
                        e.clicks,
                    );
                })
                .child(bars)
                .into_element()
        }
        WidgetKind::Treeview => {
            let Some(tv) = rtcl_tk_runtime::treeview_snapshot(path) else {
                return text("").into_element();
            };
            let heading = |column: &str, fallback: &str| {
                tv.headings
                    .get(column)
                    .cloned()
                    .unwrap_or_else(|| fallback.to_string())
            };
            let header_path = path.to_string();
            // Tk's interactive heading drag: a heading cell held at its
            // right edge resizes that column.  While one is held, the
            // header's moves rewrite the column's width, so the layout
            // follows the drag live (the same snapshot the Tcl `drag
            // column` writes, re-rendered each move).
            let drag: Rc<RefCell<Option<(String, f32)>>> = Rc::new(RefCell::new(None));
            let mut header = view()
                .flex_row()
                .w_full()
                .items_center()
                .gap_2()
                .px(px(6.0))
                .py(px(3.0))
                .bg(AdaptiveColor::rgb(0xe5e7eb, 0x374151))
                .on_press(move |e: &PressEvent| {
                    rtcl_tk_runtime::widget_press(
                        &header_path,
                        e.position.x.0 as f64,
                        e.position.y.0 as f64,
                        e.clicks,
                    );
                });
            {
                let drag = drag.clone();
                let move_path = path.to_string();
                header = header.on_mouse_move(move |e: &MouseEvent| {
                    let mut dragging = drag.borrow_mut();
                    let Some((column, cell_x)) = dragging.as_ref() else {
                        return;
                    };
                    if e.pressed_button.is_none() {
                        *dragging = None;
                        return;
                    }
                    // The pointer's x in the header is the column's new
                    // right edge; minus the cell's layout x, its width.
                    rtcl_tk_runtime::treeview_resize_column(
                        &move_path,
                        column,
                        f64::from(e.position.x.0 - *cell_x),
                    );
                });
            }
            let width_of = |column: &str| {
                tv.column_options
                    .get(column)
                    .and_then(|options| options.get("-width"))
                    .and_then(|value| value.parse::<f32>().ok())
                    .unwrap_or(200.0)
            };
            let heading_cell = |column: &str, fallback: &str| -> AnyElement {
                let column = column.to_string();
                let drag = drag.clone();
                let cell_x: Rc<Cell<f32>> = Rc::new(Cell::new(0.0));
                let track = cell_x.clone();
                let mut c = view()
                    .w(px(width_of(&column)))
                    .on_layout(move |b: &Bounds<Points>| {
                        track.set(b.origin.x.0);
                    })
                    .child(
                        text(heading(&column, fallback))
                            .text_size(px(13.0))
                            .text_color(AdaptiveColor::rgb(0x111827, 0xf3f4f6)),
                    );
                let grab = drag.clone();
                let grab_x = cell_x.clone();
                let grab_column = column.clone();
                c = c.on_press_down(move |_: &PressEvent| {
                    *grab.borrow_mut() = Some((grab_column.clone(), grab_x.get()));
                });
                let release = drag.clone();
                c = c.on_press_up(move |_: &PressEvent| {
                    *release.borrow_mut() = None;
                });
                c.into_element()
            };
            header = header.child(heading_cell("#0", "Item"));
            for column in &tv.columns {
                header = header.child(heading_cell(column, column));
            }
            let mut body = view().flex_col().w_full().gap_1().p(px(4.0));
            let mut order = Vec::new();
            collect_treeview_rows(&tv, None, 0, &mut order);
            let total = order.len();
            let rows = option(tree, path, "-height")
                .parse::<usize>()
                .unwrap_or(10)
                .max(1);
            let start = if total > rows {
                ((rtcl_tk_runtime::widget_scroll_fraction(path) * total as f64).round() as usize)
                    .min(total - rows)
            } else {
                0
            };
            for (item, depth) in order.iter().skip(start).take(rows) {
                let path = path.to_string();
                let id = item.id.clone();
                let has_children = tv
                    .items
                    .iter()
                    .any(|i| i.parent.as_deref() == Some(id.as_str()));
                let selected = tv.selected.contains(&id);
                let mut row = view().flex_row().w_full().items_center().gap_1();
                let mark = if has_children {
                    if item.open {
                        "▾ "
                    } else {
                        "▸ "
                    }
                } else {
                    "  "
                };
                // Row tags (`tag configure`) override the widget colours.
                let mut row_fg = option_color(tree, &path, "-foreground");
                let mut row_bg = None;
                for tag in &item.tags {
                    if let Some(options) = tv.tags.get(tag) {
                        if let Some(value) = options.get("-foreground") {
                            row_fg = parse_color(value);
                        }
                        if let Some(value) = options.get("-background") {
                            row_bg = parse_color(value);
                        }
                    }
                }
                let select_path = path.clone();
                let select_id = id.clone();
                let mut cells = view().flex_row().w_full().items_center().gap_1();
                let text_color = row_fg.unwrap_or(AdaptiveColor::rgb(0x111827, 0xf3f4f6));
                let mut first_cell = view()
                    .w(px(width_of("#0")))
                    .flex_row()
                    .items_center()
                    .gap_1();
                if *depth > 0 {
                    first_cell = first_cell.child(view().w(px(16.0 * *depth as f32)));
                }
                first_cell = first_cell
                    .child(
                        text(mark.to_string())
                            .text_size(px(12.0))
                            .text_color(AdaptiveColor::rgb(0x2563eb, 0x60a5fa)),
                    )
                    .child(
                        text(item.text.clone())
                            .text_size(px(13.0))
                            .text_color(text_color),
                    );
                cells = cells.child(first_cell);
                for (i, value) in item.values.iter().take(tv.columns.len()).enumerate() {
                    let value_color = row_fg.unwrap_or(AdaptiveColor::rgb(0x4b5563, 0xd1d5db));
                    let column = tv.columns.get(i).map_or("#0", String::as_str);
                    cells = cells.child(
                        view().w(px(width_of(column))).child(
                            text(value.clone())
                                .text_size(px(13.0))
                                .text_color(value_color),
                        ),
                    );
                }
                let button = nsh_base::button()
                    .w_full()
                    .justify_start()
                    .px(px(4.0))
                    .py(px(2.0))
                    .rounded(px(4.0))
                    .bg(if selected {
                        AdaptiveColor::rgb(0xdbeafe, 0x1e3a8a)
                    } else {
                        row_bg.unwrap_or(AdaptiveColor::rgb(0xffffff, 0x111827))
                    })
                    .child(cells);
                row = row.child(button.on_press(move |_: &()| {
                    if has_children {
                        rtcl_tk_runtime::treeview_toggle(&select_path, &select_id);
                    } else {
                        rtcl_tk_runtime::treeview_select(&select_path, &select_id);
                    }
                }));
                body = body.child(row);
            }
            let viewport_height = rows as f32 * 22.0 + 8.0;
            let content_height = (total as f32 * 22.0).max(viewport_height);
            let body = body.h(px(content_height));
            let scroll_ref = element_ref();
            let scroll_path = path.to_string();
            let scroller = nsh_core::element::scroll()
                .w_full()
                .h(px(viewport_height))
                .scrollbar(false)
                .element_ref(&scroll_ref)
                .on_scroll(move |e: &ScrollEvent| {
                    let dy = e.offset.y.0 as f64;
                    eprintln!(
                        "TV SCROLL dy={dy} content={:?} size={:?}",
                        e.content_size, e.size
                    );
                    if dy != 0.0 {
                        rtcl_tk_runtime::native_wheel(&scroll_path, dy, 22.0);
                        scroll_ref.scroll_to(Point::new(Points(0.0), Points(0.0)), false);
                    }
                })
                .child(body);
            let layout_path = path.to_string();
            let mut tree = view()
                .flex_col()
                .w_full()
                .rounded(px(4.0))
                .border_1()
                .border_color(AdaptiveColor::rgb(0xd1d5db, 0x4b5563))
                .on_layout(move |b: &Bounds<Points>| {
                    rtcl_tk_runtime::configure_event(
                        &layout_path,
                        b.size.width.0 as f64,
                        b.size.height.0 as f64,
                    );
                });
            tree = tree.child(header).child(scroller);
            tree = pointer_events!(tree, path);
            tree.into_element()
        }
    }
}

fn collect_treeview_rows<'a>(
    tv: &'a rtcl_tk_runtime::TreeViewState,
    parent: Option<&str>,
    depth: usize,
    out: &mut Vec<(&'a rtcl_tk_runtime::TreeItem, usize)>,
) {
    for item in tv.items.iter().filter(|i| i.parent.as_deref() == parent) {
        out.push((item, depth));
        if item.open {
            collect_treeview_rows(tv, Some(item.id.as_str()), depth + 1, out);
        }
    }
}

fn format_number(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_renders_without_active_interp() {
        // The component is exercised by an nsh host; here we only pin the
        // hook installation and the empty-snapshot contract.
        install_backend();
        assert!(rtcl_tk_runtime::snapshot_active().is_none());
    }
}
