import QtQuick
import PluListenTogether

// The navigation drawer, straight on the window's layer0 with no background
// of its own: the app at the top, the pages, and the settings at the bottom.
// Its right edge drags it wider or narrower.
Item {
    id: root

    required property Window window
    property int page: 0
    property real preferredWidth: Appearance.sizes.sidebarWidth
    signal pageRequested(int index)
    signal appearanceRequested()
    signal widthEdited(real width)

    property var pages: [
        { name: qsTr("Teraz gra"), symbol: "play_circle", shape: "cookie9" },
        { name: qsTr("Szukaj"), symbol: "search", shape: "flower" }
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
                tabularNumbers: true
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
            width: settings.width
            text: qsTr("Wygląd")
            symbol: "palette"
            iconShape: "flower"
            onClicked: root.appearanceRequested()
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
