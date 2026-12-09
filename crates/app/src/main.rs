mod config;
mod demo;
mod fonts;
mod listen;
mod media_controls;
mod paths;
mod prefs;
mod theme;
mod view;
#[cfg(windows)]
mod win_hwnd;

use cxx_qt_lib::{QGuiApplication, QQmlApplicationEngine, QString, QUrl};

fn main() {
    // Keep the guard: it flushes the log file on exit.
    let _log_guard = paths::log_dir().ok().and_then(|dir| {
        plulistentogether_client_core::logging::init(&dir)
            .map_err(|e| eprintln!("logging is off: {e:#}"))
            .ok()
    });
    let mut app = QGuiApplication::new();
    if let Some(app) = app.as_mut() {
        app.set_application_name(&QString::from("PluListenTogether"));
    }
    // The installed `.desktop` file, so Wayland compositors show its icon.
    QGuiApplication::set_desktop_file_name(&QString::from("plulistentogether"));

    let mut engine = QQmlApplicationEngine::new();
    if let Some(engine) = engine.as_mut() {
        engine.load(&QUrl::from("qrc:/qt/qml/PluListenTogether/qml/Main.qml"));
    }

    if let Some(app) = app.as_mut() {
        app.exec();
    }
    // Quiet the sound and close the connection before anything else is torn
    // down; the process then exits at once.
    listen::shutdown();
}
