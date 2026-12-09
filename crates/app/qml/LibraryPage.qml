import QtQuick
import QtQuick.Templates as T
import PluListenTogether

// The Spotify library: the liked songs and the playlists, and inside one of
// them its tracks to queue, one by one or all at once.
Item {
    id: root

    readonly property bool needsLogin: Listen.spotifyUser.length === 0 || !Listen.spotifySearch
    property var playlists: []
    property bool loaded: false
    property bool loading: false
    property string failure: ""

    /// The open list: "" for the list of lists, "liked" or a playlist id.
    property string openId: ""
    property string openTitle: ""
    property var tracks: []
    property bool tracksLoading: false
    property bool truncated: false
    /// Which answer to `libraryOpen` counts; older ones are ignored.
    property string wantedId: ""

    readonly property var entries: [{ id: "liked", name: qsTr("Polubione utwory"), owner: "", tracks: -1, image: "" }].concat(playlists)

    signal spotifyLoginRequested()
    signal notify(string text)

    function reload() {
        if (needsLogin)
            return
        loading = true
        failure = ""
        Listen.libraryLoad()
    }

    function open(entry) {
        openId = entry.id
        openTitle = entry.name
        wantedId = entry.id
        tracks = []
        truncated = false
        failure = ""
        tracksLoading = true
        Listen.libraryOpen(entry.id)
    }

    function back() {
        openId = ""
        wantedId = ""
        failure = ""
        tracksLoading = false
    }

    function addAll(next) {
        if (tracks.length === 0)
            return
        Listen.addTracks(JSON.stringify(tracks), next)
    }

    function addOne(track, next) {
        Listen.addTracks(JSON.stringify([track]), next)
    }

    function subtitleOf(entry) {
        if (entry.tracks < 0)
            return qsTr("Twoje ulubione utwory ze Spotify")
        const owner = entry.owner.length > 0 ? entry.owner + " · " : ""
        return owner + qsTr("%n utw.", "", entry.tracks)
    }

    onNeedsLoginChanged: if (!needsLogin && visible && !loaded) reload()
    onVisibleChanged: if (visible && !loaded && !loading) reload()

    Component.onCompleted: {
        // `--open-playlist <n|liked>`, for screenshots: opens it once the
        // list is in.
        const args = Qt.application.arguments
        const at = args.indexOf("--open-playlist")
        if (at > 0 && at + 1 < args.length)
            pendingOpen = args[at + 1]
    }
    property string pendingOpen: ""

    Connections {
        target: Listen
        function onLibraryPlaylists(json) {
            root.playlists = JSON.parse(json)
            root.loaded = true
            root.loading = false
            if (root.pendingOpen.length > 0) {
                const want = root.pendingOpen
                root.pendingOpen = ""
                const entry = want === "liked" ? root.entries[0] : root.playlists[Number(want)]
                if (entry)
                    root.open(entry)
            }
        }
        function onLibraryTracks(listId, json, truncated) {
            if (listId !== root.wantedId)
                return
            root.tracks = JSON.parse(json)
            root.truncated = truncated
            root.tracksLoading = false
        }
        function onLibraryFailed(message) {
            root.failure = message
            root.loading = false
            root.tracksLoading = false
        }
    }

    EmptyState {
        anchors.centerIn: parent
        visible: root.needsLogin
        symbol: "library_music"
        title: qsTr("Spotify wymaga logowania")
        description: qsTr("Zaloguj się, żeby zobaczyć swoje playlisty i polubione utwory.")

        TextButton {
            anchors.horizontalCenter: parent.horizontalCenter
            symbol: "login"
            text: qsTr("Zaloguj się do Spotify")
            onClicked: root.spotifyLoginRequested()
        }
    }

    // The list of lists.
    Item {
        anchors.fill: parent
        visible: !root.needsLogin && root.openId.length === 0

        SectionHeader {
            id: header

            x: Appearance.sizes.pageMargin
            width: parent.width - 2 * Appearance.sizes.pageMargin
            title: qsTr("Twoja biblioteka")
            titleSize: Appearance.fontSize.large
            symbol: "library_music"
            iconShape: "flower"

            trailing: IconButton {
                symbol: "refresh"
                size: 36
                iconSize: 20
                enabled: !root.loading
                tooltip: qsTr("Odśwież")
                onClicked: root.reload()
            }
        }

        LoadingState {
            anchors.centerIn: parent
            visible: root.loading && !root.loaded
            text: qsTr("Wczytuję bibliotekę…")
        }

        EmptyState {
            anchors.centerIn: parent
            visible: root.failure.length > 0 && !root.loading
            symbol: "cloud_off"
            title: qsTr("Nie udało się wczytać biblioteki")
            description: root.failure

            TextButton {
                anchors.horizontalCenter: parent.horizontalCenter
                variant: TextButton.Tonal
                symbol: "refresh"
                text: qsTr("Spróbuj ponownie")
                onClicked: root.reload()
            }
        }

        ListView {
            id: lists

            x: Appearance.sizes.pageMargin - 8
            y: header.height + 12
            width: parent.width - 2 * Appearance.sizes.pageMargin + 16
            height: parent.height - y - hint.height - 20
            visible: root.loaded && root.failure.length === 0
            clip: true
            spacing: 2
            boundsBehavior: Flickable.StopAtBounds
            model: root.entries

            T.ScrollBar.vertical: StyledScrollBar {}

            delegate: PlaylistRow {
                required property var modelData

                width: ListView.view.width - 14
                title: modelData.name
                subtitle: root.subtitleOf(modelData)
                artwork: modelData.image ?? ""
                symbol: modelData.id === "liked" ? "favorite" : ""
                onClicked: root.open(modelData)
            }
        }

        StyledText {
            id: hint

            x: Appearance.sizes.pageMargin
            anchors.bottom: parent.bottom
            anchors.bottomMargin: 12
            width: parent.width - 2 * Appearance.sizes.pageMargin
            visible: root.loaded
            text: qsTr("Playlisty tworzone przez Spotify (np. Discover Weekly) nie są dostępne.")
            color: Appearance.colors.onSurfaceVariant
            font.pixelSize: Appearance.fontSize.smaller
            wrapMode: Text.Wrap
        }
    }

    // One list's tracks.
    Item {
        anchors.fill: parent
        visible: !root.needsLogin && root.openId.length > 0

        Flow {
            id: bar

            x: Appearance.sizes.pageMargin
            width: parent.width - 2 * Appearance.sizes.pageMargin
            spacing: 10

            TextButton {
                variant: TextButton.Tonal
                symbol: "arrow_back"
                text: qsTr("Wstecz")
                onClicked: root.back()
            }
            TextButton {
                symbol: "playlist_add"
                text: qsTr("Dodaj wszystkie")
                enabled: root.tracks.length > 0
                onClicked: root.addAll(false)
            }
            TextButton {
                variant: TextButton.Tonal
                symbol: "queue_play_next"
                text: qsTr("Zagraj wszystkie jako następne")
                enabled: root.tracks.length > 0
                onClicked: root.addAll(true)
            }
        }

        TitleText {
            id: listTitle

            x: Appearance.sizes.pageMargin
            y: bar.height + 12
            width: parent.width - 2 * Appearance.sizes.pageMargin
            text: root.openTitle
            elide: Text.ElideRight
            font.pixelSize: Appearance.fontSize.large
        }
        StyledText {
            id: note

            x: Appearance.sizes.pageMargin
            y: listTitle.y + listTitle.height + 2
            width: parent.width - 2 * Appearance.sizes.pageMargin
            visible: root.tracks.length > 0
            text: (root.truncated ? qsTr("Pokazano pierwsze %1 utworów.").arg(root.tracks.length) : qsTr("Utworów: %1.").arg(root.tracks.length))
                + (root.tracks.length > 100 ? " " + qsTr("Naraz dodasz do 100 utworów.") : "")
            color: Appearance.colors.onSurfaceVariant
            font.pixelSize: Appearance.fontSize.smaller
            wrapMode: Text.Wrap
        }

        LoadingState {
            anchors.centerIn: parent
            visible: root.tracksLoading
            text: qsTr("Wczytuję utwory…")
        }

        EmptyState {
            anchors.centerIn: parent
            visible: !root.tracksLoading && (root.failure.length > 0 || root.tracks.length === 0)
            symbol: root.failure.length > 0 ? "cloud_off" : "music_off"
            title: root.failure.length > 0 ? qsTr("Nie udało się wczytać utworów") : qsTr("Ta lista jest pusta")
            description: root.failure.length > 0 ? root.failure : qsTr("Nie ma tu jeszcze żadnych utworów.")
        }

        ListView {
            x: Appearance.sizes.pageMargin - 8
            y: note.y + note.height + 10
            width: parent.width - 2 * Appearance.sizes.pageMargin + 16
            height: parent.height - y
            visible: !root.tracksLoading && root.tracks.length > 0
            clip: true
            spacing: 2
            boundsBehavior: Flickable.StopAtBounds
            model: root.tracks

            T.ScrollBar.vertical: StyledScrollBar {}

            delegate: ResultRow {
                required property var modelData

                width: ListView.view.width - 14
                title: modelData.title
                artistsText: modelData.artists_line
                durationText: modelData.duration_text
                artwork: modelData.artwork_url ?? ""
                kind: modelData.source
                onAddRequested: root.addOne(modelData, false)
                onPlayNextRequested: root.addOne(modelData, true)
            }
        }
    }
}
