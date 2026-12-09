import QtQuick
import PluListenTogether

// Where a track comes from: a dot in the service's colour and its name.
Row {
    id: root

    /// "spotify", "youtube" or "soundcloud"
    property string source
    property bool compact: false

    readonly property string label: source === "spotify" ? "Spotify" : source === "youtube" ? "YouTube" : source === "soundcloud" ? "SoundCloud" : ""
    readonly property color tint: source === "spotify" ? "#1ed760" : source === "youtube" ? "#ff4e45" : "#ff7a33"

    spacing: 6
    visible: label.length > 0

    Rectangle {
        anchors.verticalCenter: parent.verticalCenter
        width: 8
        height: 8
        radius: 4
        color: root.tint
    }
    StyledText {
        anchors.verticalCenter: parent.verticalCenter
        text: root.label
        color: Appearance.colors.onSurfaceVariant
        font.pixelSize: root.compact ? Appearance.fontSize.smallest : Appearance.fontSize.smaller
        font.weight: Font.Medium
    }
}
