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

use std::ffi::{CString, c_char, c_int};

unsafe extern "C" {
    /// See `app_shim.cpp`: runs the Qt application until it quits.
    fn plt_run_app(argc: c_int, argv: *mut *mut c_char, after_exec: extern "C" fn()) -> c_int;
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
