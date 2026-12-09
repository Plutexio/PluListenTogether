import QtQuick
import PluListenTogether

// A cover, rounded; a tile with the service's icon stands in while there is
// none (or it has not loaded, or failed).
Item {
    id: root

    property string source
    /// "spotify", "youtube" or "soundcloud"
    property string kind
    property real radius: Appearance.rounding.small

    implicitWidth: 56
    implicitHeight: 56

    Rectangle {
        anchors.fill: parent
        radius: root.radius
        color: Appearance.colors.surfaceContainerHigh
        visible: !cover.visible

        MaterialSymbol {
            anchors.centerIn: parent
            iconSize: Math.max(16, Math.min(parent.width, parent.height) * 0.46)
            text: root.kind === "youtube" ? "smart_display" : root.kind === "soundcloud" ? "cloud" : "music_note"
            fill: 1
            color: Appearance.colors.onSurfaceVariant
        }
    }

    RoundedImage {
        id: cover
        anchors.fill: parent
        radius: root.radius
        source: root.source
    }
}
