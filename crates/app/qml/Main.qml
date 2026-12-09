import QtQuick
import PluListenTogether

// PluListenTogether's window: the drawer on layer0 and the content sheet
// beside it with a top bar that has no background. 8 px of window between.
AppWindow {
    id: window

    readonly property bool inSession: Listen.phase === "session"
    readonly property var session: Listen.session.length > 0 ? JSON.parse(Listen.session) : null
    property real volume: JSON.parse(Listen.settings).volume ?? 1

    function setPage(index) {
        page = index
    }

    function openDialog(name) {
        if (name === "appearance")
            appearanceDialog.open()
        else
            openRequested(name)
    }

    onOpenRequested: name => {
        if (name === "spotify")
            spotifyDialog.open()
        else if (name === "audio")
            audioDialog.open()
        else if (name === "diagnostics")
            diagnosticsDialog.open()
        else if (name === "app")
            appDialog.open()
    }

    readonly property var pageInfo: [
        { title: qsTr("Teraz gra"), key: "now" },
        { title: qsTr("Szukaj"), key: "search" },
        { title: qsTr("Biblioteka"), key: "library" }
    ]

    appName: "PluListenTogether"
    snackbar: messages

    // Media keys and Discord follow the preferences.
    function syncIntegrations() {
        Listen.setIntegrations(prefs.media_keys ?? true, prefs.discord ?? true)
    }
    onPrefsChanged: syncIntegrations()

    Component.onCompleted: {
        Listen.startup()
        syncIntegrations()
        // `--page now|search|library`, for screenshots.
        const flag = Qt.application.arguments.indexOf("--page")
        if (flag > 0 && flag + 1 < Qt.application.arguments.length)
            page = Math.max(0, ["now", "search", "library"].indexOf(Qt.application.arguments[flag + 1]))
    }

    Connections {
        target: Listen
        function onMessage(text, isError) { messages.show(text, isError) }
        // SIGINT or SIGTERM: quit in an orderly way (stops the sound).
        function onQuitRequested() { Qt.quit() }
    }

    Sidebar {
        id: sidebar

        visible: window.inSession
        x: window.gutter
        y: 0
        width: preferredWidth
        height: parent.height
        window: window
        page: window.page
        session: window.session
        connectionText: Listen.connection
        preferredWidth: window.prefs.sidebar_width ?? Appearance.sizes.sidebarWidth
        onPageRequested: index => window.page = index
        onSettingsRequested: name => window.openDialog(name)
        onLeaveRequested: Listen.leave()
        onWidthEdited: width => window.setPref("sidebar_width", width)
    }

    SpotifyDialog {
        id: spotifyDialog
    }
    AudioDialog {
        id: audioDialog
        volume: window.volume
        onVolumeEdited: v => {
            window.volume = v
            Listen.setVolume(v)
        }
    }
    DiagnosticsDialog {
        id: diagnosticsDialog
    }
    AppDialog {
        id: appDialog
        prefs: window.prefs
        onPreferenceEdited: (key, value) => window.setPref(key, value)
    }

    TrayIcon {
        id: trayIcon
        window: window
        session: window.session
        notifyTrack: window.prefs.notify_track ?? true
    }

    // Closing the window in a session hides it to the tray, music on. On the
    // connect page there is nothing to keep running, so the app ends.
    // Quitting from the tray menu (Qt.quit) does not go through here.
    onClosing: close => {
        if (inSession && (prefs.close_to_tray ?? true)) {
            close.accepted = false
            window.hide()
            if (!trayHintShown) {
                trayHintShown = true
                trayIcon.announce(qsTr("PluListenTogether działa w zasobniku"))
            }
        }
    }
    property bool trayHintShown: false

    // The content sheet.
    Rectangle {
        id: sheet

        x: window.inSession ? sidebar.x + sidebar.width + window.gutter : window.gutter
        y: window.gutter
        width: parent.width - window.gutter - x
        height: parent.height - 2 * window.gutter
        radius: Appearance.rounding.large
        color: Appearance.colors.layer1
        clip: true

        // Faint shapes behind the page's title, cut off by the sheet's top
        // edge and kept out of the page below.
        Item {
            width: parent.width
            height: Appearance.sizes.topBarHeight
            clip: true

            Stickers {
                anchors.fill: parent
                key: window.inSession ? window.pageInfo[window.page].key : "connect"
                count: 4
                minimumSize: 50
                maximumSize: 110
                fromY: -0.5
                toY: 0
                strength: 0.8
            }
        }

        ConnectPage {
            anchors.fill: parent
            anchors.topMargin: Appearance.sizes.topBarHeight
            visible: !window.inSession
        }

        Item {
            anchors.fill: parent
            anchors.topMargin: Appearance.sizes.topBarHeight
            visible: window.inSession

            NowPlayingPage {
                anchors.fill: parent
                visible: window.page === 0
                session: window.session
                volume: window.volume
                onSearchRequested: window.page = 1
                onVolumeEdited: v => {
                    window.volume = v
                    Listen.setVolume(v)
                }
            }
            SearchPage {
                anchors.fill: parent
                visible: window.page === 1
                onSpotifyLoginRequested: window.openDialog("spotify")
                onNotify: text => messages.show(text, false)
            }
            LibraryPage {
                anchors.fill: parent
                visible: window.page === 2
                onSpotifyLoginRequested: window.openDialog("spotify")
                onNotify: text => messages.show(text, false)
            }
        }

        TopBar {
            width: parent.width
            height: Appearance.sizes.topBarHeight
            window: window
            title: window.inSession ? window.pageInfo[window.page].title : qsTr("Połącz z serwerem")
        }

        Snackbar {
            id: messages
            anchors.horizontalCenter: parent.horizontalCenter
            anchors.bottom: parent.bottom
            anchors.bottomMargin: 16
            z: 50
        }

        // What fills the sheet clips square; these round its corners off.
        CornerCaps {
            anchors.fill: parent
            radius: sheet.radius
            color: Appearance.colors.layer0
            z: 60
        }
    }
}
