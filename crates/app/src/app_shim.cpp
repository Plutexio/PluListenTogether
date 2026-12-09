// The application object and event loop, in C++ because the tray icon needs a
// QApplication (on KDE the platform theme builds the tray menu from QWidgets;
// with a plain QGuiApplication that aborts) and cxx-qt-lib only wraps
// QGuiApplication.
#include <QApplication>
#include <QCoreApplication>
#include <QGuiApplication>
#include <QQmlApplicationEngine>
#include <QString>
#include <QUrl>

extern "C" int plt_run_app(int argc, char **argv, void (*after_exec)()) {
  QApplication app(argc, argv);
  QCoreApplication::setApplicationName(QStringLiteral("PluListenTogether"));
  // The installed `.desktop` file, so Wayland compositors show its icon.
  QGuiApplication::setDesktopFileName(QStringLiteral("plulistentogether"));

  QQmlApplicationEngine engine;
  engine.load(QUrl(QStringLiteral("qrc:/qt/qml/PluListenTogether/qml/Main.qml")));
  // Without a window there is nothing to quit from: fail instead of running on
  // unseen. The reasons are already on stderr.
  int code = engine.rootObjects().isEmpty() ? 1 : app.exec();
  // Before the engine and the application go: quiet the sound and close the
  // connection first.
  if (after_exec)
    after_exec();
  return code;
}
