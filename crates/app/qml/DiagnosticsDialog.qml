import QtQuick
import PluListenTogether

// What is going on under the hood, for when something sounds off: the
// connection's round trip, how far the sound has drifted from the shared
// clock and what was done about it, the device and the version.
StyledDialog {
    id: root

    readonly property var stats: Listen.stats.length > 0 ? JSON.parse(Listen.stats) : ({})
    readonly property var rows: [
        { label: qsTr("Opóźnienie do serwera (RTT)"), value: stats.rtt_ms === null || stats.rtt_ms === undefined ? "—" : stats.rtt_ms.toFixed(1) + " ms" },
        { label: qsTr("Rozjazd"), value: (stats.drift_ms ?? 0).toFixed(2) + " ms" },
        { label: qsTr("Twarde korekty"), value: String(stats.hard_corrections ?? 0) },
        { label: qsTr("Niedobory dźwięku"), value: String(stats.underrun_frames ?? 0) + qsTr(" próbek") },
        { label: qsTr("Urządzenie"), value: stats.device ?? "—" },
        { label: qsTr("Częstotliwość"), value: stats.sample_rate ? stats.sample_rate + " Hz" : "—" },
        { label: qsTr("Wersja aplikacji"), value: stats.app_version ?? "—" }
    ]

    headline: qsTr("Diagnostyka")
    symbol: "monitor_heart"
    iconShape: "pentagon"

    Column {
        width: parent.width
        spacing: 4

        Repeater {
            model: root.rows

            Item {
                required property var modelData

                width: parent.width
                height: 30

                StyledText {
                    anchors.left: parent.left
                    anchors.right: value.left
                    anchors.rightMargin: 12
                    anchors.verticalCenter: parent.verticalCenter
                    text: modelData.label
                    color: Appearance.colors.onSurfaceVariant
                    elide: Text.ElideRight
                }
                StyledText {
                    id: value
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    width: Math.min(implicitWidth, parent.width * 0.55)
                    horizontalAlignment: Text.AlignRight
                    text: modelData.value
                    tabularNumbers: true
                    elide: Text.ElideRight
                }
            }
        }
    }

    buttons: [
        TextButton {
            text: qsTr("Zamknij")
            onClicked: root.close()
        },
        TextButton {
            variant: TextButton.Tonal
            symbol: "download"
            text: qsTr("Eksportuj logi")
            onClicked: Listen.exportLogs()
        }
    ]
}
