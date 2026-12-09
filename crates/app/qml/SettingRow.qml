import QtQuick
import PluListenTogether

// A row of a settings dialog: a label, a note under it and a switch.
// `clicked` flips nothing by itself; the dialog saves the new value.
RippleButton {
    id: root

    property string label
    property string note
    property bool value

    width: parent.width
    height: 56
    buttonRadius: Appearance.rounding.small
    colBackgroundHover: Appearance.colors.layer3Hover
    colRipple: Appearance.colors.layer3Active
    bounce: false

    contentItem: Item {
        Column {
            anchors.left: parent.left
            anchors.leftMargin: 4
            anchors.right: toggle.left
            anchors.rightMargin: 12
            anchors.verticalCenter: parent.verticalCenter
            spacing: 1

            StyledText {
                text: root.label
            }
            StyledText {
                width: parent.width
                text: root.note
                color: Appearance.colors.onSurfaceVariant
                font.pixelSize: Appearance.fontSize.smaller
                elide: Text.ElideRight
            }
        }
        StyledSwitch {
            id: toggle
            anchors.right: parent.right
            anchors.verticalCenter: parent.verticalCenter
            checked: root.value
            onClicked: root.clicked()
        }
    }
}
