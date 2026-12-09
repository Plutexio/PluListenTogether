// A release build on Windows is a GUI program: no console window beside it.
// Qt's messages reach the log file instead (see `plt_qt_message`).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod config;
mod demo;
mod discord;
mod fonts;
mod listen;
mod media_controls;
mod paths;
mod prefs;
mod theme;
mod view;
#[cfg(windows)]
mod win_hwnd;

use std::ffi::{CStr, CString, c_char, c_int};

unsafe extern "C" {
    /// See `app_shim.cpp`: runs the Qt application until it quits.
    fn plt_run_app(argc: c_int, argv: *mut *mut c_char, after_exec: extern "C" fn()) -> c_int;
}

/// Qt's message types (`QtMsgType`), as `app_shim.cpp` passes them.
#[derive(Debug, PartialEq)]
enum QtLevel {
    Debug,
    Info,
    Warning,
    Error,
}

fn qt_level(qt_msg_type: c_int) -> QtLevel {
    match qt_msg_type {
        0 => QtLevel::Debug,
        4 => QtLevel::Info,
        1 => QtLevel::Warning,
        // QtCriticalMsg, QtFatalMsg and anything newer.
        _ => QtLevel::Error,
    }
}

/// Called from `app_shim.cpp` for every Qt message.
#[unsafe(no_mangle)]
extern "C" fn plt_qt_message(qt_msg_type: c_int, text: *const c_char) {
    if text.is_null() {
        return;
    }
    // SAFETY: the shim passes a NUL-terminated string that outlives the call.
    let text = unsafe { CStr::from_ptr(text) }.to_string_lossy();
    match qt_level(qt_msg_type) {
        QtLevel::Debug => tracing::debug!(target: "qt", "{text}"),
        QtLevel::Info => tracing::info!(target: "qt", "{text}"),
        QtLevel::Warning => tracing::warn!(target: "qt", "{text}"),
        QtLevel::Error => tracing::error!(target: "qt", "{text}"),
    }
}

extern "C" fn after_exec() {
    // Quiet the sound and close the connection before anything else is torn
    // down; the process then exits at once.
    listen::shutdown();
}

fn main() -> std::process::ExitCode {
    // Keep the guard: it flushes the log file on exit.
    let _log_guard = paths::log_dir().ok().and_then(|dir| {
        plulistentogether_client_core::logging::init(&dir)
            .map_err(|e| eprintln!("logging is off: {e:#}"))
            .ok()
    });
    // Qt wants a `char**` that lives as long as the application.
    let args: Vec<CString> = std::env::args_os()
        .map(|arg| CString::new(arg.to_string_lossy().into_owned()).unwrap_or_default())
        .collect();
    let mut argv: Vec<*mut c_char> = args.iter().map(|a| a.as_ptr().cast_mut()).collect();
    argv.push(std::ptr::null_mut());
    // SAFETY: `argv` holds `args.len()` valid NUL-terminated strings followed
    // by a null, and both outlive the call.
    let code = unsafe { plt_run_app(args.len() as c_int, argv.as_mut_ptr(), after_exec) };
    // Returning (not `exit`) lets the log guard flush.
    std::process::ExitCode::from(u8::try_from(code).unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qt_message_types_map_to_levels() {
        assert_eq!(qt_level(0), QtLevel::Debug);
        assert_eq!(qt_level(1), QtLevel::Warning);
        assert_eq!(qt_level(2), QtLevel::Error);
        assert_eq!(qt_level(3), QtLevel::Error);
        assert_eq!(qt_level(4), QtLevel::Info);
    }
}
