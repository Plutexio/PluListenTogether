import QtQuick
import PluListenTogether

// Something went wrong, as a Material snackbar: an error container with a
// warning on a `softBoom`, selectable text and a close button. It goes by
// itself after eight seconds.
Item {
    id: root

    property string message
    /// An error (red, a warning) or just something to tell (neutral, a check).
    property bool error: true
    readonly property bool shown: message.length > 0

    function show(text, isError) {
        message = text
        error = isError !== false
        timer.restart()
    }

    implicitWidth: Math.min(560, row.implicitWidth + 32)
    implicitHeight: row.implicitHeight + 20
    visible: opacity > 0
    opacity: shown ? 1 : 0
    scale: shown ? 1 : 0.94

    Behavior on opacity {
        NumberAnimation { duration: Appearance.duration(root.shown ? 200 : 150) }
    }
    Behavior on scale {
        ElementMoveSmall {}
    }

    Timer {
        id: timer
        interval: 8000
        onTriggered: root.message = ""
    }

    Rectangle {
        anchors.fill: parent
        radius: Appearance.rounding.normal
        color: root.error ? Appearance.colors.errorContainer : Appearance.colors.secondaryContainer
    }

    Row {
        id: row
        anchors.verticalCenter: parent.verticalCenter
        x: 16
        spacing: 12

        ShapeIcon {
            anchors.verticalCenter: parent.verticalCenter
            size: 32
            iconSize: 18
            shape: root.error ? "softBoom" : "cookie9"
            keepsShape: true
            symbol: root.error ? "warning" : "check"
            color: root.error ? Appearance.colors.error : Appearance.colors.secondary
            iconColor: root.error ? Appearance.colors.onError : Appearance.colors.onSecondary
        }

        TextEdit {
            anchors.verticalCenter: parent.verticalCenter
            width: Math.min(implicitWidth, 440)
            text: root.message
            // Messages can carry text from other people (track titles, nicks).
            textFormat: TextEdit.PlainText
            readOnly: true
            selectByMouse: true
            wrapMode: TextEdit.Wrap
            color: root.error ? Appearance.colors.onErrorContainer : Appearance.colors.onSecondaryContainer
            selectionColor: root.error ? Appearance.colors.error : Appearance.colors.secondary
            selectedTextColor: root.error ? Appearance.colors.onError : Appearance.colors.onSecondary
            font.family: Appearance.fontFamily
            font.pixelSize: Appearance.fontSize.small
        }

        IconButton {
            anchors.verticalCenter: parent.verticalCenter
            symbol: "close"
            size: 32
            iconSize: 20
            iconColor: root.error ? Appearance.colors.onErrorContainer : Appearance.colors.onSecondaryContainer
            tooltip: qsTr("Zamknij")
            onClicked: root.message = ""
        }
    }
}
