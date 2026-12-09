// The application object and event loop, in C++ because the tray icon needs a
// QApplication (on KDE the platform theme builds the tray menu from QWidgets;
// with a plain QGuiApplication that aborts) and cxx-qt-lib only wraps
// QGuiApplication.
#include <QApplication>
#include <QCoreApplication>
#include <QGuiApplication>
#include <QIcon>
#include <QMessageLogContext>
#include <QtGlobal>
#include <QQmlApplicationEngine>
#include <QString>
#include <QUrl>

// In main.rs: writes one Qt message to the app's log.
extern "C" void plt_qt_message(int type, const char *text);

namespace {
QtMessageHandler previous_handler = nullptr;

// Qt's messages (QML errors among them) go to the log file as well as where
// Qt would put them: a Windows build has no console to show them.
void forward_message(QtMsgType type, const QMessageLogContext &context,
                     const QString &message) {
  const QByteArray text = qFormatLogMessage(type, context, message).toUtf8();
  plt_qt_message(static_cast<int>(type), text.constData());
  if (previous_handler)
    previous_handler(type, context, message);
}
} // namespace

extern "C" int plt_run_app(int argc, char **argv, void (*after_exec)()) {
  previous_handler = qInstallMessageHandler(forward_message);
  QApplication app(argc, argv);
  QCoreApplication::setApplicationName(QStringLiteral("PluListenTogether"));
  // The installed `.desktop` file, so Wayland compositors show its icon.
  QGuiApplication::setDesktopFileName(QStringLiteral("plulistentogether"));
  // Every window's icon (title bar, taskbar, Alt+Tab); on Wayland the
  // compositor takes it from the desktop file instead.
  QApplication::setWindowIcon(QIcon(QStringLiteral(":/icons/plulistentogether.svg")));

  QQmlApplicationEngine engine;
  engine.load(QUrl(QStringLiteral("qrc:/qt/qml/PluListenTogether/qml/Main.qml")));
  // Without a window there is nothing to quit from: fail instead of running on
  // unseen. The reasons are already in the log.
  int code = engine.rootObjects().isEmpty() ? 1 : app.exec();
  // Before the engine and the application go: quiet the sound and close the
  // connection first.
  if (after_exec)
    after_exec();
  return code;
}
