import QtQuick
import PluListenTogether

// Something went wrong, as a Material snackbar: an error container with a
// warning on a `softBoom`, selectable text and a close button. It goes by
// itself after eight seconds.
Item {
    id: root

    property string message
    readonly property bool shown: message.length > 0

    function show(text: string) {
        message = text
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
        color: Appearance.colors.errorContainer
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
            shape: "softBoom"
            keepsShape: true
            symbol: "warning"
            color: Appearance.colors.error
            iconColor: Appearance.colors.onError
        }

        TextEdit {
            anchors.verticalCenter: parent.verticalCenter
            width: Math.min(implicitWidth, 440)
            text: root.message
            readOnly: true
            selectByMouse: true
            wrapMode: TextEdit.Wrap
            color: Appearance.colors.onErrorContainer
            selectionColor: Appearance.colors.error
            selectedTextColor: Appearance.colors.onError
            font.family: Appearance.fontFamily
            font.pixelSize: Appearance.fontSize.small
        }

        IconButton {
            anchors.verticalCenter: parent.verticalCenter
            symbol: "close"
            size: 32
            iconSize: 20
            iconColor: Appearance.colors.onErrorContainer
            tooltip: qsTr("Zamknij")
            onClicked: root.message = ""
        }
    }
}
