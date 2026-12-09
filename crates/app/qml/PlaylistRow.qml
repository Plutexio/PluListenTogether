import QtQuick
import PluListenTogether

// A playlist in the library (or the liked songs): its cover, name, who made
// it and how many tracks it has. Clicking opens it.
RippleButton {
    id: root

    property string title
    property string subtitle
    property string artwork
    /// Set for the liked songs: a heart on a shape instead of a cover.
    property string symbol

    implicitHeight: 64
    buttonRadius: Appearance.rounding.normal
    colBackground: "transparent"
    colBackgroundHover: Appearance.colors.layer2Hover
    colRipple: Appearance.colors.layer2Active
    bounce: false
    leftPadding: 8
    rightPadding: 8

    contentItem: Item {
        Artwork {
            id: art
            anchors.verticalCenter: parent.verticalCenter
            width: 48
            height: 48
            visible: root.symbol.length === 0
            source: root.artwork
            kind: "spotify"
        }
        ShapeIcon {
            anchors.verticalCenter: parent.verticalCenter
            visible: root.symbol.length > 0
            size: 48
            iconSize: 24
            shape: "cookie9"
            symbol: root.symbol
            color: Appearance.colors.primaryContainer
            iconColor: Appearance.colors.onPrimaryContainer
        }
        MaterialSymbol {
            id: chevron
            anchors.right: parent.right
            anchors.rightMargin: 4
            anchors.verticalCenter: parent.verticalCenter
            text: "chevron_right"
            iconSize: 22
            color: Appearance.colors.onSurfaceVariant
        }
        Column {
            anchors.left: art.right
            anchors.leftMargin: 12
            anchors.right: chevron.left
            anchors.rightMargin: 12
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
                text: root.subtitle
                elide: Text.ElideRight
                maximumLineCount: 1
                color: Appearance.colors.onSurfaceVariant
                font.pixelSize: Appearance.fontSize.smaller
            }
        }
    }
}
