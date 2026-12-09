import QtQuick
import PluListenTogether

// A search result: cover, title and artists, length, and the two ways to
// queue it: at the end, or right after what plays.
Rectangle {
    id: root

    property string title
    property string artistsText
    property string durationText
    property string artwork
    property string kind
    property string addTooltip: qsTr("Dodaj na koniec kolejki")

    signal addRequested()
    signal playNextRequested()

    implicitHeight: 60
    radius: Appearance.rounding.normal
    color: hover.hovered ? Appearance.colors.layer2Hover : "transparent"

    Behavior on color {
        ElementMoveFastColor {}
    }

    HoverHandler {
        id: hover
    }

    Artwork {
        id: art
        x: 8
        anchors.verticalCenter: parent.verticalCenter
        width: 44
        height: 44
        source: root.artwork
        kind: root.kind
    }

    Row {
        id: actions
        anchors.right: parent.right
        anchors.rightMargin: 4
        anchors.verticalCenter: parent.verticalCenter
        spacing: 2

        IconButton {
            symbol: "queue_play_next"
            size: 38
            iconSize: 21
            tooltip: qsTr("Zagraj jako następny")
            onClicked: root.playNextRequested()
        }
        IconButton {
            variant: IconButton.Tonal
            symbol: "add"
            size: 38
            iconSize: 21
            tooltip: root.addTooltip
            onClicked: root.addRequested()
        }
    }

    StyledText {
        id: duration
        anchors.right: actions.left
        anchors.rightMargin: 12
        anchors.verticalCenter: parent.verticalCenter
        text: root.durationText
        tabularNumbers: true
        color: Appearance.colors.onSurfaceVariant
        font.pixelSize: Appearance.fontSize.smallie
    }

    Column {
        anchors.left: art.right
        anchors.leftMargin: 12
        anchors.right: duration.left
        anchors.rightMargin: 16
        anchors.verticalCenter: parent.verticalCenter
        spacing: 1

        StyledText {
            width: parent.width
            text: root.title
            elide: Text.ElideRight
            maximumLineCount: 1
            font.pixelSize: Appearance.fontSize.smallie
        }
        StyledText {
            width: parent.width
            text: root.artistsText
            elide: Text.ElideRight
            maximumLineCount: 1
            color: Appearance.colors.onSurfaceVariant
            font.pixelSize: Appearance.fontSize.smaller
        }
    }
}
