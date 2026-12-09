import QtQuick
import QtQuick.Templates as T
import PluListenTogether

// Looking for something to play: a source, a search field, and the results
// to queue; above them a field to paste a link to a track, album or playlist
// from any source.
Item {
    id: root

    /// 0 Spotify, 1 YouTube, 2 SoundCloud
    property int sourceIndex: 1
    property string query: ""

    readonly property var sources: ["spotify", "youtube", "soundcloud"]
    readonly property string source: sources[sourceIndex]
    readonly property bool needsSpotifyLogin: source === "spotify" && (Listen.spotifyUser.length === 0 || !Listen.spotifySearch)
    property var results: []
    property bool loading: false
    property string failure: ""
    /// The request whose answer is the one to show; older ones are ignored.
    property int latest: 0

    signal spotifyLoginRequested()
    signal notify(string text)

    function runSearch() {
        const q = field.text.trim()
        query = q
        failure = ""
        if (q.length === 0 || needsSpotifyLogin) {
            latest = 0
            results = []
            loading = false
            return
        }
        loading = true
        latest = Listen.search(source, q)
    }

    function add(track, next) {
        Listen.command(JSON.stringify({ type: "add", tracks: [track], next: next }))
        notify(next ? qsTr("Zagram jako następny: „%1”").arg(track.title) : qsTr("Dodano do kolejki: „%1”").arg(track.title))
    }

    onSourceIndexChanged: runSearch()

    Component.onCompleted: {
        // `--source sp|yt|sc` and `--search <query>`, for screenshots.
        const args = Qt.application.arguments
        const s = args.indexOf("--source")
        if (s > 0 && s + 1 < args.length)
            sourceIndex = { sp: 0, yt: 1, sc: 2 }[args[s + 1]] ?? 1
        const q = args.indexOf("--search")
        if (q > 0 && q + 1 < args.length) {
            field.text = args[q + 1]
            runSearch()
        }
    }

    Connections {
        target: Listen
        function onSearchResults(requestId, json) {
            if (requestId !== root.latest)
                return
            root.results = JSON.parse(json)
            root.loading = false
        }
        function onSearchFailed(requestId, message) {
            if (requestId !== root.latest)
                return
            root.results = []
            root.failure = message
            root.loading = false
        }
    }

    Timer {
        id: debounce
        interval: 400
        onTriggered: root.runSearch()
    }

    Column {
        id: top

        x: Appearance.sizes.pageMargin
        width: parent.width - 2 * Appearance.sizes.pageMargin
        spacing: 12

        Flow {
            width: parent.width
            spacing: 12

            SegmentedControl {
                currentIndex: root.sourceIndex
                segments: [
                    Segment { text: "Spotify"; symbol: "music_note" },
                    Segment { text: "YouTube"; symbol: "smart_display" },
                    Segment { text: "SoundCloud"; symbol: "cloud" }
                ]
                onActivated: index => root.sourceIndex = index
            }
            SearchField {
                id: field
                width: Math.max(220, top.width - 12 - 400)
                placeholder: qsTr("Szukaj utworów")
                onTextChanged: debounce.restart()
                onAccepted: {
                    debounce.stop()
                    root.runSearch()
                }
            }
        }

        Row {
            width: parent.width
            spacing: 10

            StyledTextField {
                id: link
                width: parent.width - addLink.width - parent.spacing
                implicitHeight: 44
                placeholderText: qsTr("Wklej link do utworu, albumu lub playlisty")
                onAccepted: addLink.clicked()
            }
            TextButton {
                id: addLink
                anchors.verticalCenter: parent.verticalCenter
                variant: TextButton.Tonal
                symbol: "add_link"
                text: qsTr("Dodaj")
                enabled: link.text.trim().length > 0
                onClicked: {
                    if (link.text.trim().length === 0)
                        return
                    Listen.addLink(link.text.trim(), false)
                    link.text = ""
                }
            }
        }
    }

    Item {
        id: body

        y: top.height + 16
        width: parent.width
        height: parent.height - y

        EmptyState {
            anchors.centerIn: parent
            visible: root.needsSpotifyLogin
            symbol: "music_note"
            title: qsTr("Spotify wymaga logowania")
            description: qsTr("Zaloguj się, żeby wyszukiwać i grać utwory ze Spotify.")

            TextButton {
                anchors.horizontalCenter: parent.horizontalCenter
                symbol: "login"
                text: qsTr("Zaloguj się do Spotify")
                onClicked: root.spotifyLoginRequested()
            }
        }

        LoadingState {
            anchors.centerIn: parent
            visible: root.loading && !root.needsSpotifyLogin
            text: qsTr("Szukam…")
        }

        EmptyState {
            anchors.centerIn: parent
            visible: !root.needsSpotifyLogin && !root.loading && (root.failure.length > 0 || root.results.length === 0)
            symbol: root.failure.length > 0 ? "cloud_off" : root.query.length > 0 ? "search_off" : "search"
            title: root.failure.length > 0 ? qsTr("Nie udało się wyszukać") : root.query.length > 0 ? qsTr("Brak wyników") : qsTr("Czego posłuchamy?")
            description: root.failure.length > 0 ? root.failure : root.query.length > 0 ? qsTr("Spróbuj innych słów albo innego źródła.") : qsTr("Wpisz tytuł lub wykonawcę, albo wklej link powyżej.")
        }

        ListView {
            x: Appearance.sizes.pageMargin - 8
            width: parent.width - 2 * Appearance.sizes.pageMargin + 16
            height: parent.height
            visible: !root.needsSpotifyLogin && !root.loading && root.results.length > 0
            clip: true
            spacing: 2
            boundsBehavior: Flickable.StopAtBounds
            model: root.results

            T.ScrollBar.vertical: StyledScrollBar {}

            delegate: ResultRow {
                required property var modelData

                width: ListView.view.width - 14
                title: modelData.title
                artistsText: modelData.artists_line
                durationText: modelData.duration_text
                artwork: modelData.artwork_url ?? ""
                kind: modelData.source
                onAddRequested: root.add(modelData, false)
                onPlayNextRequested: root.add(modelData, true)
            }
        }
    }
}
