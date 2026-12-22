import QtQuick
import PluListenTogether

// The sessions entered lately that are alive now, to go back with one click.
// Takes no room when there are none.
Column {
    id: root

    /// `view::recent_json`, parsed.
    property var sessions: []

    signal joinRequested(var session)
    signal forgetRequested(string id)

    visible: sessions.length > 0
    spacing: 4

    SectionLabel {
        width: parent.width
        inset: 0
        text: qsTr("Ostatnie sesje")
    }

    Repeater {
        model: root.sessions

        Item {
            id: row

            required property var modelData

            width: root.width
            height: 44

            Column {
                anchors.left: parent.left
                anchors.right: actions.left
                anchors.rightMargin: 12
                anchors.verticalCenter: parent.verticalCenter
                spacing: 1

                StyledText {
                    width: parent.width
                    text: row.modelData.name
                    textFormat: Text.PlainText
                    elide: Text.ElideRight
                    maximumLineCount: 1
                }
                StyledText {
                    width: parent.width
                    text: row.modelData.people
                    elide: Text.ElideRight
                    color: Appearance.colors.onSurfaceVariant
                    font.pixelSize: Appearance.fontSize.smaller
                }
            }

            Row {
                id: actions

                anchors.right: parent.right
                anchors.verticalCenter: parent.verticalCenter
                spacing: 4

                TextButton {
                    variant: TextButton.Tonal
                    text: qsTr("Dołącz")
                    onClicked: root.joinRequested(row.modelData)
                }
                IconButton {
                    symbol: "close"
                    iconSize: 20
                    tooltip: qsTr("Usuń z listy")
                    onClicked: root.forgetRequested(row.modelData.id)
                }
            }
        }
    }
}
