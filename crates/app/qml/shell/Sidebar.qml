import QtQuick
import PluListenTogether

// The navigation drawer, straight on the window's layer0 with no background
// of its own: the app at the top, the pages, the session with who is in it,
// and at the bottom the settings, leaving the session and the connection's
// state. Its right edge drags it wider or narrower.
Item {
    id: root

    required property Window window
    property int page: 0
    property real preferredWidth: Appearance.sizes.sidebarWidth
    /// The parsed `Listen.session`, or null.
    property var session: null
    /// `Listen.connection`
    property string connectionText

    signal pageRequested(int index)
    /// "spotify", "audio", "appearance", "app" or "diagnostics"
    signal settingsRequested(string name)
    signal leaveRequested()
    signal widthEdited(real width)

    readonly property string tone: connectionText.startsWith("Połączono") ? "good" : connectionText.startsWith("Łączenie") ? "warn" : "error"

    property var pages: [
        { name: qsTr("Teraz gra"), symbol: "play_circle", shape: "cookie9" },
        { name: qsTr("Szukaj"), symbol: "search", shape: "flower" },
        { name: qsTr("Biblioteka"), symbol: "library_music", shape: "clover8" }
    ]

    // The window's top edge moves it, here as on the top bar.
    Item {
        id: header

        width: parent.width
        height: Appearance.sizes.topBarHeight

        DragHandler {
            target: null
            onActiveChanged: if (active) root.window.startSystemMove()
        }
        TapHandler {
            onDoubleTapped: root.window.visibility === Window.Maximized ? root.window.showNormal() : root.window.showMaximized()
        }
        HoverHandler {
            id: headerHover
        }

        ShapeIcon {
            id: badge
            x: 12
            anchors.verticalCenter: parent.verticalCenter
            size: 38
            iconSize: 20
            shape: "cookie12"
            symbol: "headphones"
            color: Appearance.colors.primaryContainer
            iconColor: Appearance.colors.onPrimaryContainer
            hovered: headerHover.hovered
        }

        Column {
            anchors.left: badge.right
            anchors.leftMargin: 12
            anchors.right: parent.right
            anchors.rightMargin: 8
            anchors.verticalCenter: parent.verticalCenter
            spacing: 1

            TitleText {
                width: parent.width
                text: "PluListenTogether"
                font.pixelSize: Appearance.fontSize.small
                elide: Text.ElideRight
            }
            StyledText {
                width: parent.width
                text: qsTr("Słuchajcie razem")
                font.pixelSize: Appearance.fontSize.smaller
                color: Appearance.colors.onSurfaceVariant
                elide: Text.ElideRight
            }
        }
    }

    Column {
        id: navigation

        anchors.top: header.bottom
        anchors.topMargin: 8
        width: parent.width
        spacing: 2

        SectionLabel {
            width: parent.width
            text: qsTr("Odtwarzacz")
        }

        Repeater {
            model: root.pages

            NavigationItem {
                required property int index
                required property var modelData

                width: navigation.width
                text: modelData.name
                symbol: modelData.symbol
                iconShape: modelData.shape
                selected: root.page === index
                onClicked: root.pageRequested(index)
            }
        }
    }

    // The session and its members; the list scrolls when there are many.
    Item {
        id: sessionBox

        anchors.top: navigation.bottom
        anchors.topMargin: 12
        anchors.bottom: settings.top
        anchors.bottomMargin: 8
        width: parent.width
        visible: root.width > 150 && root.session !== null
        clip: true

        SectionLabel {
            id: sessionLabel
            width: parent.width
            text: root.session ? qsTr("Sesja: „%1”").arg(root.session.name) : ""
        }

        ListView {
            anchors.top: sessionLabel.bottom
            anchors.topMargin: 4
            anchors.bottom: parent.bottom
            width: parent.width
            clip: true
            spacing: 2
            boundsBehavior: Flickable.StopAtBounds
            model: root.session ? root.session.members : []

            delegate: Item {
                id: member

                required property var modelData
                readonly property color dot: modelData.status.state === "ready" ? Appearance.colors.good : modelData.status.state === "buffering" ? Appearance.colors.warn : Appearance.colors.error

                width: ListView.view.width
                height: modelData.status.state === "ready" ? 30 : 46

                Rectangle {
                    id: statusDot
                    x: 20
                    y: 10
                    width: 10
                    height: 10
                    radius: 5
                    color: member.modelData.status.state === "buffering" ? "transparent" : member.dot
                    border.width: member.modelData.status.state === "buffering" ? 2 : 0
                    border.color: member.dot
                }
                Column {
                    anchors.left: statusDot.right
                    anchors.leftMargin: 12
                    anchors.right: parent.right
                    anchors.rightMargin: 12
                    y: 4

                    StyledText {
                        width: parent.width
                        text: member.modelData.nick + (member.modelData.is_me ? qsTr(" (Ty)") : "")
                        font.pixelSize: Appearance.fontSize.smallie
                        font.weight: member.modelData.is_me ? Font.DemiBold : Font.Normal
                        elide: Text.ElideRight
                    }
                    StyledText {
                        width: parent.width
                        visible: member.modelData.status.state !== "ready"
                        text: member.modelData.status_text
                        color: member.dot
                        font.pixelSize: Appearance.fontSize.smallest
                        wrapMode: Text.Wrap
                        maximumLineCount: 2
                        elide: Text.ElideRight
                    }
                }
            }
        }
    }

    Column {
        id: settings

        anchors.bottom: parent.bottom
        anchors.bottomMargin: 8
        width: parent.width
        spacing: 2

        SectionLabel {
            width: parent.width
            text: qsTr("Ustawienia")
        }

        NavigationItem {
            id: settingsItem

            width: settings.width
            text: qsTr("Ustawienia")
            symbol: "settings"
            iconShape: "clover8"
            onClicked: menu.open()

            StyledPopover {
                id: menu

                x: 8
                y: -height - 6
                width: Math.max(220, settings.width - 16)

                contentItem: Column {
                    spacing: 2

                    Repeater {
                        model: [
                            { text: qsTr("Konto Spotify"), symbol: "music_note", name: "spotify" },
                            { text: qsTr("Dźwięk"), symbol: "volume_up", name: "audio" },
                            { text: qsTr("Wygląd"), symbol: "palette", name: "appearance" },
                            { text: qsTr("Aplikacja"), symbol: "settings", name: "app" },
                            { text: qsTr("Diagnostyka"), symbol: "monitor_heart", name: "diagnostics" }
                        ]

                        RippleButton {
                            id: item

                            required property var modelData

                            width: parent.width
                            height: 40
                            buttonRadius: Appearance.rounding.small
                            colBackgroundHover: Appearance.colors.layer2Hover
                            bounce: false
                            leftPadding: 10
                            onClicked: {
                                menu.close()
                                root.settingsRequested(modelData.name)
                            }

                            contentItem: Item {
                                MaterialSymbol {
                                    id: itemIcon
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: item.modelData.symbol
                                    iconSize: 20
                                }
                                StyledText {
                                    anchors.left: itemIcon.right
                                    anchors.leftMargin: 12
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: item.modelData.text
                                    font.pixelSize: Appearance.fontSize.smallie
                                }
                            }
                        }
                    }
                }
            }
        }

        NavigationItem {
            width: settings.width
            text: qsTr("Wyjdź z sesji")
            symbol: "logout"
            iconShape: "pentagon"
            onClicked: root.leaveRequested()
        }

        // The connection, in a line of its own.
        Item {
            width: settings.width
            height: 34
            visible: root.width > 150

            Rectangle {
                id: connectionDot
                x: 22
                anchors.verticalCenter: parent.verticalCenter
                width: 10
                height: 10
                radius: 5
                color: root.tone === "good" ? Appearance.colors.good : root.tone === "warn" ? Appearance.colors.warn : Appearance.colors.error
            }
            StyledText {
                anchors.left: connectionDot.right
                anchors.leftMargin: 12
                anchors.right: parent.right
                anchors.rightMargin: 12
                anchors.verticalCenter: parent.verticalCenter
                text: root.connectionText.toLowerCase()
                color: Appearance.colors.onSurfaceVariant
                font.pixelSize: Appearance.fontSize.smaller
                elide: Text.ElideRight
            }
        }
    }

    // Dragging the right edge sets the drawer's width.
    Item {
        x: parent.width - 4
        width: 8
        height: parent.height

        HoverHandler {
            cursorShape: Qt.SizeHorCursor
        }
        DragHandler {
            id: resize

            property real startWidth

            target: null
            xAxis.enabled: true
            yAxis.enabled: false
            onActiveChanged: {
                if (active)
                    startWidth = root.width
                else
                    root.widthEdited(root.preferredWidth)
            }
            onTranslationChanged: {
                if (active) {
                    const max = Math.min(Appearance.sizes.sidebarMaxWidth, root.window.width * 0.28)
                    root.preferredWidth = Math.max(Appearance.sizes.sidebarMinWidth, Math.min(max, startWidth + translation.x))
                }
            }
        }
    }
}
