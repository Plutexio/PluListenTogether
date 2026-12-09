import QtQuick
import PluListenTogether

// PluListenTogether's window: the drawer on layer0 and the content sheet
// beside it with a top bar that has no background. 8 px of window between.
AppWindow {
    id: window

    readonly property var pageInfo: [
        { title: qsTr("Teraz gra"), key: "now" },
        { title: qsTr("Szukaj"), key: "search" }
    ]

    appName: "PluListenTogether"
    snackbar: messages

    Component.onCompleted: Listen.startup()

    Connections {
        target: Listen
        function onMessage(text) { messages.show(text) }
        // SIGINT or SIGTERM: quit in an orderly way (stops the sound).
        function onQuitRequested() { Qt.quit() }
    }

    Sidebar {
        id: sidebar

        x: window.gutter
        y: 0
        width: preferredWidth
        height: parent.height
        window: window
        page: window.page
        preferredWidth: window.prefs.sidebar_width ?? Appearance.sizes.sidebarWidth
        onPageRequested: index => window.page = index
        onAppearanceRequested: window.appearanceDialog.open()
        onWidthEdited: width => window.setPref("sidebar_width", width)
    }

    // The content sheet.
    Rectangle {
        id: sheet

        x: sidebar.x + sidebar.width + window.gutter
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
                key: window.pageInfo[window.page].key
                count: 4
                minimumSize: 50
                maximumSize: 110
                fromY: -0.5
                toY: 0
                strength: 0.8
            }
        }

        Item {
            anchors.fill: parent
            anchors.topMargin: Appearance.sizes.topBarHeight

            EmptyState {
                anchors.fill: parent
                visible: window.page === 0
                symbol: "play_circle"
                title: qsTr("Teraz gra")
            }
            EmptyState {
                anchors.fill: parent
                visible: window.page === 1
                symbol: "search"
                title: qsTr("Szukaj")
            }
        }

        TopBar {
            width: parent.width
            height: Appearance.sizes.topBarHeight
            window: window
            title: window.pageInfo[window.page].title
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
