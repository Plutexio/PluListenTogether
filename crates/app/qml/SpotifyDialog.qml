import QtQuick
import PluListenTogether

// The Spotify account: logging in (two browser pages, one after the other),
// waiting for them with a way out, and logging out.
StyledDialog {
    id: root

    readonly property bool busy: Listen.spotifyBusy
    readonly property bool loggedIn: Listen.spotifyUser.length > 0

    headline: qsTr("Konto Spotify")
    symbol: "music_note"
    iconShape: "cookie9"
    body: busy ? qsTr("Dokończ logowanie w przeglądarce. Strony otwierają się po kolei; jeśli zamkniesz kartę, wybierz „Anuluj”.")
        : loggedIn ? qsTr("Zalogowano jako %1.").arg(Listen.spotifyUser)
        : qsTr("Otworzą się dwie strony logowania: odtwarzanie, potem wyszukiwanie.")

    LoadingState {
        visible: root.busy
        width: parent.width
        text: qsTr("Czekam na zalogowanie…")
    }

    StyledText {
        width: parent.width
        visible: root.loggedIn && !root.busy && !Listen.spotifySearch
        text: qsTr("Wyszukiwanie: zaloguj się ponownie.")
        color: Appearance.colors.error
        wrapMode: Text.Wrap
    }

    buttons: [
        TextButton {
            variant: TextButton.Tonal
            text: root.busy ? qsTr("Anuluj") : qsTr("Zamknij")
            onClicked: {
                if (root.busy)
                    Listen.spotifyCancelLogin()
                else
                    root.close()
            }
        },
        TextButton {
            visible: !root.busy && (!root.loggedIn || !Listen.spotifySearch)
            symbol: "login"
            text: root.loggedIn ? qsTr("Zaloguj ponownie") : qsTr("Zaloguj")
            onClicked: Listen.spotifyLogin()
        },
        TextButton {
            visible: !root.busy && root.loggedIn
            variant: TextButton.DangerTonal
            symbol: "logout"
            text: qsTr("Wyloguj")
            onClicked: Listen.spotifyLogout()
        }
    ]
}
