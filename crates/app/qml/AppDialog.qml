import QtQuick
import PluListenTogether

// How the app behaves around the desktop: the tray, notifications, media
// keys and the Discord status.
StyledDialog {
    id: root

    property var prefs: ({})

    signal preferenceEdited(string key, var value)

    headline: qsTr("Aplikacja")
    symbol: "settings"
    iconShape: "clover8"
    preferredWidth: 520

    Column {
        width: parent.width
        spacing: 2

        SettingRow {
            label: qsTr("Zamykaj do zasobnika")
            note: qsTr("zamknięcie okna w trakcie sesji zostawia muzykę grającą")
            value: root.prefs.close_to_tray ?? true
            onClicked: root.preferenceEdited("close_to_tray", !value)
        }
        SettingRow {
            label: qsTr("Powiadomienia o zmianie utworu")
            note: qsTr("gdy okno jest schowane albo w tle")
            value: root.prefs.notify_track ?? true
            onClicked: root.preferenceEdited("notify_track", !value)
        }
        SettingRow {
            label: qsTr("Klawisze multimedialne")
            note: qsTr("klawisze i panel systemu sterują sesją")
            value: root.prefs.media_keys ?? true
            onClicked: root.preferenceEdited("media_keys", !value)
        }
        SettingRow {
            visible: Listen.discordAvailable
            height: visible ? 56 : 0
            label: qsTr("Status w Discordzie")
            note: qsTr("pokazuje, czego słuchasz razem z innymi")
            value: root.prefs.discord ?? true
            onClicked: root.preferenceEdited("discord", !value)
        }
    }

    buttons: [
        TextButton {
            variant: TextButton.Filled
            text: qsTr("Gotowe")
            onClicked: root.close()
        }
    ]
}
