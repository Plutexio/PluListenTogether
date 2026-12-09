import QtQuick
import Qt.labs.platform as Platform
import PluListenTogether

// The tray icon: shows and hides the window, controls playback and, while
// the window is away, announces the next track.
QtObject {
    id: root

    required property var window
    /// The parsed session, or null outside one.
    property var session: null
    property bool notifyTrack: true

    readonly property var current: currentOf(session)

    // A track change is a change of *entry*: repeat "one" starts the same
    // entry again and stays silent.
    property bool primed: false
    property int lastEntry: -1

    function currentOf(state) {
        if (!state || state.current_index < 0)
            return null
        return state.queue[state.current_index] ?? null
    }

    function showWindow() {
        window.show()
        window.raise()
        window.requestActivate()
    }

    function announce(text) {
        tray.showMessage("PluListenTogether", text, Platform.SystemTrayIcon.Information, 4000)
    }

    function send(command) {
        Listen.command(JSON.stringify(command))
    }

    onSessionChanged: {
        if (session === null) {
            primed = false
            lastEntry = -1
            return
        }
        const entry = currentOf(session)
        const id = entry ? entry.id : -1
        if (!primed) {
            primed = true
            lastEntry = id
            return
        }
        if (id === lastEntry)
            return
        lastEntry = id
        if (entry && notifyTrack && !(window.visible && window.active))
            tray.showMessage(entry.track.title, qsTr("%1 · dodał(a) %2").arg(entry.artists_line).arg(entry.added_by), Platform.SystemTrayIcon.NoIcon, 5000)
    }

    property var tray: Platform.SystemTrayIcon {
        visible: true
        icon.source: "qrc:/icons/plulistentogether.svg"
        tooltip: root.current ? qsTr("PluListenTogether — %1").arg(root.current.track.title) : "PluListenTogether"
        onActivated: reason => root.showWindow()

        menu: Platform.Menu {
            Platform.MenuItem {
                text: qsTr("Pokaż okno")
                onTriggered: root.showWindow()
            }
            Platform.MenuItem {
                visible: root.session !== null
                text: root.session && root.session.playing ? qsTr("Pauza") : qsTr("Odtwarzaj")
                onTriggered: root.send({ type: root.session && root.session.playing ? "pause" : "play" })
            }
            Platform.MenuItem {
                visible: root.current !== null
                text: qsTr("Następny")
                onTriggered: root.send({ type: "skip", from: root.current.id })
            }
            Platform.MenuSeparator {}
            Platform.MenuItem {
                text: qsTr("Wyjdź")
                onTriggered: Qt.quit()
            }
        }
    }
}
