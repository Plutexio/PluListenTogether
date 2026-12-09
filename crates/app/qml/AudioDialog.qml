import QtQuick
import PluListenTogether

// Sound: which device plays, how loud, and the delay to add for it (for
// Bluetooth and the like), saved per device; and, live, how well the sound
// keeps to the shared clock.
StyledDialog {
    id: root

    property real volume: 1
    signal volumeEdited(real volume)

    readonly property var stats: Listen.stats.length > 0 ? JSON.parse(Listen.stats) : ({})
    readonly property var settings: JSON.parse(Listen.settings)
    readonly property string device: stats.device ?? ""
    property var devices: []
    /// The delay for the current device, in ms.
    property int offset: 0

    function loadOffset() {
        offset = (settings.latency_offsets_ms ?? {})[device] ?? 0
    }

    function setOffset(ms) {
        offset = Math.max(-500, Math.min(500, Math.round(ms)))
        Listen.setOffsetMs(offset)
    }

    headline: qsTr("Dźwięk")
    symbol: "volume_up"
    iconShape: "clover8"
    preferredWidth: 520

    onAboutToShow: {
        devices = JSON.parse(Listen.devices())
        Listen.refreshDevices()
        loadOffset()
    }
    onDeviceChanged: loadOffset()

    Connections {
        target: Listen
        function onDevicesUpdated() { root.devices = JSON.parse(Listen.devices()) }
    }

    SectionLabel {
        width: parent.width
        inset: 0
        text: qsTr("Urządzenie")
    }

    Flickable {
        width: parent.width
        height: Math.min(168, deviceColumn.height)
        contentHeight: deviceColumn.height
        clip: true
        boundsBehavior: Flickable.StopAtBounds

        Column {
            id: deviceColumn
            width: parent.width
            spacing: 2

            Repeater {
                model: [""].concat(root.devices)

                RippleButton {
                    id: option

                    required property string modelData
                    readonly property bool chosen: modelData === "" ? !root.settings.output_device : root.device === modelData

                    width: deviceColumn.width
                    height: 40
                    buttonRadius: Appearance.rounding.small
                    colBackground: chosen ? Appearance.colors.secondaryContainer : "transparent"
                    colBackgroundHover: Appearance.colors.layer3Hover
                    bounce: false
                    leftPadding: 12
                    onClicked: if (!chosen) Listen.setDevice(modelData)

                    contentItem: Item {
                        StyledText {
                            anchors.left: parent.left
                            anchors.right: tick.left
                            anchors.rightMargin: 8
                            anchors.verticalCenter: parent.verticalCenter
                            text: option.modelData === "" ? qsTr("Domyślne urządzenie systemu") : option.modelData
                            elide: Text.ElideRight
                            font.pixelSize: Appearance.fontSize.smallie
                            font.weight: option.chosen ? Font.DemiBold : Font.Normal
                        }
                        MaterialSymbol {
                            id: tick
                            anchors.right: parent.right
                            anchors.rightMargin: 4
                            anchors.verticalCenter: parent.verticalCenter
                            visible: option.chosen
                            text: "check"
                            iconSize: 18
                            color: Appearance.colors.onSecondaryContainer
                        }
                    }
                }
            }
        }
    }

    SectionLabel {
        width: parent.width
        inset: 0
        text: qsTr("Głośność")
    }
    Row {
        width: parent.width
        spacing: 10

        MaterialSymbol {
            anchors.verticalCenter: parent.verticalCenter
            text: root.volume <= 0.001 ? "volume_off" : "volume_up"
            iconSize: 22
        }
        StyledSlider {
            anchors.verticalCenter: parent.verticalCenter
            width: parent.width - 32 - parent.spacing
            from: 0
            to: 1
            value: root.volume
            format: v => Math.round(v * 100) + "%"
            onMoved: root.volumeEdited(value)
        }
    }

    Row {
        width: parent.width
        spacing: 12

        StyledText {
            anchors.verticalCenter: parent.verticalCenter
            width: parent.width - 52 - parent.spacing
            text: qsTr("Wyrównuj głośność (YouTube i SoundCloud do poziomu Spotify)")
            wrapMode: Text.Wrap
            font.pixelSize: Appearance.fontSize.smallie
        }
        StyledSwitch {
            anchors.verticalCenter: parent.verticalCenter
            checked: root.settings.normalize_volume ?? true
            onClicked: Listen.setNormalize(!checked)
        }
    }

    SectionLabel {
        width: parent.width
        inset: 0
        text: qsTr("Przesunięcie (opóźnienie dźwięku)")
    }
    Row {
        width: parent.width
        spacing: 12

        StyledSlider {
            anchors.verticalCenter: parent.verticalCenter
            width: parent.width - 100 - parent.spacing
            from: -500
            to: 500
            stepSize: 1
            value: root.offset
            format: v => Math.round(v) + " ms"
            onMoved: root.setOffset(value)
        }
        StyledTextField {
            id: offsetField
            anchors.verticalCenter: parent.verticalCenter
            width: 100
            implicitHeight: 44
            text: String(root.offset)
            horizontalAlignment: TextInput.AlignRight
            inputMethodHints: Qt.ImhFormattedNumbersOnly
            validator: IntValidator { bottom: -500; top: 500 }
            onEditingFinished: root.setOffset(Number(text))
            Connections {
                target: root
                function onOffsetChanged() { if (!offsetField.activeFocus) offsetField.text = String(root.offset) }
            }
        }
    }

    StyledText {
        width: parent.width
        text: qsTr("Rozjazd: %1 ms · twarde korekty: %2 · niedobory: %3")
            .arg((root.stats.drift_ms ?? 0).toFixed(2)).arg(root.stats.hard_corrections ?? 0).arg(root.stats.underrun_frames ?? 0)
        color: Appearance.colors.onSurfaceVariant
        font.pixelSize: Appearance.fontSize.smaller
        tabularNumbers: true
        wrapMode: Text.Wrap
    }

    buttons: [
        TextButton {
            text: qsTr("Gotowe")
            onClicked: root.close()
        }
    ]
}
