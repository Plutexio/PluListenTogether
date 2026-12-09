import QtQuick
import PluListenTogether

// One entry of the queue: whether it is the current one, its cover, title
// and artists, how its download goes, who added it, its length and a menu.
RippleButton {
    id: root

    required property int index
    required property real entryId
    property string title
    property string artistsText
    property string durationText
    property string kind
    property string artwork
    property string addedBy
    property string prepText
    property bool prepFailed: false
    property bool isCurrent: false
    property bool canMoveUp: false
    property bool canMoveDown: false
    /// Upcoming entries show a handle to drag them by.
    property bool draggable: false
    /// While this row is being dragged: how far the pointer pulled it.
    property real dragShift: 0
    readonly property bool dragging: dragHandler.active

    signal dragStarted()
    signal dragMoved(point scenePosition)
    signal dragEnded()
    signal playNowRequested()
    signal playNextRequested()
    signal removeRequested()
    signal moveRequested(int delta)

    implicitHeight: 60
    buttonRadius: Appearance.rounding.normal
    colBackground: isCurrent ? Appearance.colors.secondaryContainer : "transparent"
    colBackgroundHover: isCurrent ? Appearance.colors.secondaryContainerHover : Appearance.colors.layer2Hover
    colRipple: Appearance.colors.layer2Active
    bounce: false
    leftPadding: 8
    rightPadding: 4
    onDoubleClicked: root.playNowRequested()
    z: dragging ? 10 : 1
    transform: Translate {
        y: root.dragging ? root.dragShift : 0
    }

    contentItem: Item {
        // The current entry shows that it plays; the ones to come, a handle.
        MaterialSymbol {
            id: marker
            x: 0
            anchors.verticalCenter: parent.verticalCenter
            width: 24
            text: root.isCurrent ? "graphic_eq" : root.draggable ? "drag_indicator" : ""
            iconSize: 20
            fill: root.isCurrent ? 1 : 0
            color: root.isCurrent ? Appearance.colors.onSecondaryContainer : Appearance.colors.onSurfaceVariant

            HoverHandler {
                enabled: root.draggable
                cursorShape: Qt.SizeAllCursor
            }
            DragHandler {
                id: dragHandler
                enabled: root.draggable
                target: null
                onCentroidChanged: if (active) root.dragMoved(centroid.scenePosition)
                onActiveChanged: active ? root.dragStarted() : root.dragEnded()
            }
        }
        Artwork {
            id: art
            anchors.left: marker.right
            anchors.leftMargin: 4
            anchors.verticalCenter: parent.verticalCenter
            width: 44
            height: 44
            source: root.artwork
            kind: root.kind
        }

        IconButton {
            id: more
            anchors.right: parent.right
            anchors.verticalCenter: parent.verticalCenter
            symbol: "more_vert"
            size: 36
            iconSize: 20
            tooltip: qsTr("Więcej")
            onClicked: menu.open()

            StyledPopover {
                id: menu

                x: more.width - width
                y: more.height + 4
                width: 230

                contentItem: Column {
                    spacing: 2

                    Repeater {
                        model: [
                            { text: qsTr("Zagraj teraz"), symbol: "play_arrow", action: "now", enabled: true },
                            { text: qsTr("Zagraj jako następny"), symbol: "queue_play_next", action: "next", enabled: !root.isCurrent },
                            { text: qsTr("W górę"), symbol: "arrow_upward", action: "up", enabled: root.canMoveUp },
                            { text: qsTr("W dół"), symbol: "arrow_downward", action: "down", enabled: root.canMoveDown },
                            { text: qsTr("Usuń"), symbol: "delete", action: "remove", enabled: true }
                        ]

                        RippleButton {
                            id: item

                            required property var modelData

                            width: parent.width
                            height: 40
                            enabled: modelData.enabled
                            opacity: enabled ? 1 : 0.38
                            buttonRadius: Appearance.rounding.small
                            colBackgroundHover: Appearance.colors.layer2Hover
                            bounce: false
                            leftPadding: 10
                            onClicked: {
                                menu.close()
                                switch (modelData.action) {
                                case "now": root.playNowRequested(); break
                                case "next": root.playNextRequested(); break
                                case "up": root.moveRequested(-1); break
                                case "down": root.moveRequested(1); break
                                default: root.removeRequested()
                                }
                            }

                            contentItem: Item {
                                MaterialSymbol {
                                    id: itemIcon
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: item.modelData.symbol
                                    iconSize: 20
                                    color: item.modelData.action === "remove" ? Appearance.colors.error : Appearance.colors.onSurfaceVariant
                                }
                                StyledText {
                                    anchors.left: itemIcon.right
                                    anchors.leftMargin: 12
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: item.modelData.text
                                    font.pixelSize: Appearance.fontSize.smallie
                                    color: item.modelData.action === "remove" ? Appearance.colors.error : Appearance.colors.onSurface
                                }
                            }
                        }
                    }
                }
            }
        }

        StyledText {
            id: duration
            anchors.right: more.left
            anchors.rightMargin: 8
            anchors.verticalCenter: parent.verticalCenter
            text: root.durationText
            tabularNumbers: true
            color: Appearance.colors.onSurfaceVariant
            font.pixelSize: Appearance.fontSize.smallie
        }
        StyledText {
            id: adder
            anchors.right: duration.left
            anchors.rightMargin: 16
            anchors.verticalCenter: parent.verticalCenter
            width: visible ? Math.min(implicitWidth, 90) : 0
            visible: root.width > 520
            text: root.addedBy
            elide: Text.ElideRight
            color: Appearance.colors.onSurfaceVariant
            font.pixelSize: Appearance.fontSize.smaller
        }

        Column {
            anchors.left: art.right
            anchors.leftMargin: 12
            anchors.right: adder.visible ? adder.left : duration.left
            anchors.rightMargin: 16
            anchors.verticalCenter: parent.verticalCenter
            spacing: 1

            StyledText {
                width: parent.width
                text: root.title
                elide: Text.ElideRight
                maximumLineCount: 1
                font.pixelSize: Appearance.fontSize.smallie
                font.weight: root.isCurrent ? Font.DemiBold : Font.Normal
            }
            Row {
                width: parent.width
                spacing: 8

                StyledText {
                    width: Math.min(implicitWidth, parent.width - (prep.visible ? prep.width + parent.spacing : 0))
                    text: root.artistsText
                    elide: Text.ElideRight
                    maximumLineCount: 1
                    color: root.isCurrent ? Appearance.colors.onSecondaryContainer : Appearance.colors.onSurfaceVariant
                    font.pixelSize: Appearance.fontSize.smaller
                }
                StyledText {
                    id: prep
                    width: Math.min(implicitWidth, 280)
                    visible: root.prepText.length > 0
                    text: root.prepText
                    elide: Text.ElideRight
                    color: root.prepFailed ? Appearance.colors.error : Appearance.colors.tertiary
                    font.pixelSize: Appearance.fontSize.smaller
                    font.weight: Font.Medium
                }
            }
        }
    }
}
