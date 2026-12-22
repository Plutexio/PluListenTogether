import QtQuick
import PluListenTogether

// Shown while there is no session: where to connect and which session to
// create or join, on a card in the middle of the sheet. The fields are
// remembered by the client; the session's password only with a session that
// was entered, to offer it again under "Ostatnie sesje". The server key is
// only ever typed in here; once saved the field stays empty and says so.
Flickable {
    id: root

    readonly property var saved: JSON.parse(Listen.settings)
    readonly property bool joining: Listen.phase === "joining"
    // A new session needs a password of at least 8 characters (the server
    // refuses shorter ones).
    readonly property bool weakPassword: passwordField.text.length < 8
    readonly property var recent: JSON.parse(Listen.recent)
    // Set while joining from the recent list: if that fails, the password is
    // most likely what has changed.
    property bool joiningRecent: false

    function submit(create) {
        Listen.connectSession(serverField.text, keyField.text, nickField.text,
                              nameField.text, passwordField.text, create)
    }

    function joinRecent(session) {
        serverField.text = session.server
        nameField.text = session.name
        passwordField.text = ""
        joiningRecent = true
        Listen.joinRecent(session.id, nickField.text)
        // Refused at once (no nick): there was no attempt to wait for.
        if (!joining)
            joiningRecent = false
    }

    contentWidth: width
    contentHeight: Math.max(height, card.height + 48)
    clip: true
    boundsBehavior: Flickable.StopAtBounds

    Component.onCompleted: {
        serverField.text = saved.server_url ?? ""
        nickField.text = saved.nick ?? ""
    }

    Connections {
        target: Listen
        function onPhaseChanged() {
            if (!root.joiningRecent || root.joining)
                return
            root.joiningRecent = false
            // Later, once the field is enabled again.
            if (Listen.phase === "connect" && Listen.connectError.length > 0)
                Qt.callLater(() => passwordField.forceActiveFocus())
        }
    }

    // Who is where, while this page can be seen.
    Timer {
        interval: 5000
        repeat: true
        triggeredOnStart: true
        running: root.visible && root.Window.window !== null && root.Window.window.visible
                 && root.Window.visibility !== Window.Minimized && Listen.phase === "connect"
        onTriggered: Listen.refreshRecent()
    }

    Rectangle {
        id: card

        anchors.horizontalCenter: parent.horizontalCenter
        y: Math.max(24, (root.height - height) / 2)
        width: Math.min(460, root.width - 32)
        height: column.height + 56
        radius: Appearance.rounding.large
        color: Appearance.colors.layer2

        Column {
            id: column

            x: 28
            y: 28
            width: parent.width - 56
            spacing: 14

            Row {
                spacing: 14

                ShapeIcon {
                    anchors.verticalCenter: parent.verticalCenter
                    size: 44
                    iconSize: 24
                    shape: "cookie12"
                    symbol: "headphones"
                    color: Appearance.colors.primaryContainer
                    iconColor: Appearance.colors.onPrimaryContainer
                }
                Column {
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 1

                    TitleText {
                        text: qsTr("Słuchajcie razem")
                        level: "title"
                    }
                    StyledText {
                        text: qsTr("Utwórz sesję albo dołącz do istniejącej")
                        color: Appearance.colors.onSurfaceVariant
                        font.pixelSize: Appearance.fontSize.smaller
                    }
                }
            }

            RecentSessions {
                width: parent.width
                enabled: !root.joining
                sessions: root.recent
                onJoinRequested: session => root.joinRecent(session)
                onForgetRequested: id => Listen.forgetRecent(id)
            }

            StyledTextField {
                id: serverField
                width: parent.width
                enabled: !root.joining
                label: qsTr("Adres serwera")
                placeholderText: "wss://serwer.example/ws"
                inputMethodHints: Qt.ImhUrlCharactersOnly | Qt.ImhNoPredictiveText
            }
            StyledTextField {
                id: keyField
                width: parent.width
                enabled: !root.joining
                label: qsTr("Klucz serwera (tylko do tworzenia sesji)")
                placeholderText: root.saved.has_server_key ? qsTr("zapisany") : ""
                echoMode: TextInput.Password
            }
            StyledTextField {
                id: nickField
                width: parent.width
                enabled: !root.joining
                label: qsTr("Nick")
            }
            StyledTextField {
                id: nameField
                width: parent.width
                enabled: !root.joining
                label: qsTr("Nazwa sesji")
            }
            StyledTextField {
                id: passwordField
                width: parent.width
                enabled: !root.joining
                label: qsTr("Hasło sesji")
                echoMode: TextInput.Password
                onAccepted: root.submit(false)
            }

            Row {
                spacing: 12

                TextButton {
                    enabled: !root.joining && !root.weakPassword
                    variant: TextButton.Tonal
                    symbol: "add"
                    text: qsTr("Utwórz sesję")
                    onClicked: root.submit(true)
                }
                TextButton {
                    enabled: !root.joining
                    symbol: "login"
                    text: qsTr("Dołącz")
                    onClicked: root.submit(false)
                }
                LoadingSpinner {
                    anchors.verticalCenter: parent.verticalCenter
                    width: 32
                    height: 32
                    visible: root.joining
                    running: root.joining
                }
            }

            StyledText {
                width: parent.width
                visible: passwordField.text.length > 0 && root.weakPassword
                text: qsTr("Hasło nowej sesji musi mieć co najmniej 8 znaków.")
                color: Appearance.colors.error
                wrapMode: Text.Wrap
                font.pixelSize: Appearance.fontSize.smallie
            }

            StyledText {
                width: parent.width
                visible: text.length > 0 && !root.joining
                text: Listen.connectError
                color: Appearance.colors.error
                wrapMode: Text.Wrap
                font.pixelSize: Appearance.fontSize.smallie
            }
        }
    }
}
