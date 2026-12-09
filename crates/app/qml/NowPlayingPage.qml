import QtQuick
import QtQuick.Templates as T
import PluListenTogether

// What plays and what comes next: the cover, title and artists with a wavy
// progress bar you can drag to seek, the transport and the local volume,
// then the queue as a list that stays smooth at a hundred entries.
Item {
    id: root

    /// The parsed `Listen.session`, or null.
    property var session: null
    property real volume: 1

    signal searchRequested()
    signal volumeEdited(real volume)

    readonly property var queue: session ? session.queue : []
    readonly property var history: session ? session.history : []
    readonly property var upcoming: session ? session.upcoming : []
    readonly property string repeatMode: session ? session.repeat : "off"
    readonly property int currentIndex: session ? session.current_index : -1
    /// The list below shows the current entry (if any) and then the upcoming.
    readonly property var rows: currentIndex >= 0 ? [queue[currentIndex]].concat(upcoming) : upcoming
    readonly property real rowStep: 62
    /// Whether "Ostatnio grane" is unfolded (`--history-open` starts so).
    property bool historyOpen: Qt.application.arguments.indexOf("--history-open") > 0
    readonly property var current: currentIndex >= 0 ? queue[currentIndex] : null
    readonly property real duration: current ? current.track.duration_ms : 0
    /// Milliseconds into the track as shown (the bar's drag overrides it).
    property real position: 0
    property bool seeking: false
    property real seekFraction: 0
    property real holdUntil: 0
    readonly property real shownFraction: duration > 0 ? Math.max(0, Math.min(1, (seeking ? seekFraction * duration : position) / duration)) : 0
    readonly property bool narrow: width < 640

    function send(command) {
        Listen.command(JSON.stringify(command))
    }

    function nextRepeat() {
        return repeatMode === "off" ? "queue" : repeatMode === "queue" ? "one" : "off"
    }

    function repeatTip() {
        return repeatMode === "off" ? qsTr("Powtarzanie: wył.") : repeatMode === "queue" ? qsTr("Powtarzanie: kolejka") : qsTr("Powtarzanie: utwór")
    }

    /// Puts a track from the history back at the end (or after the current one).
    function addAgain(track, next) {
        Listen.addTracks(JSON.stringify([track]), next)
    }

    // Dragging an upcoming entry. `Move.to` is the final index in the full
    // queue (history included), which is the target row's `fullIndex`.
    property int dragFrom: -1
    property int dragTarget: -1
    property real dragPointerY: 0
    property bool dragCancel: false
    readonly property int firstDraggable: currentIndex >= 0 ? 1 : 0

    function dragBegin(from) {
        dragFrom = from
        dragTarget = from
        dragCancel = false
        dragPointerY = from * rowStep + rowStep / 2
    }

    function dragUpdate(scenePosition) {
        if (dragFrom < 0)
            return
        const p = list.mapFromItem(null, scenePosition.x, scenePosition.y)
        dragPointerY = p.y + list.contentY
        dragTarget = Math.max(firstDraggable, Math.min(list.model.count - 1, Math.floor(dragPointerY / rowStep)))
        // Letting go well outside the list cancels the move.
        dragCancel = p.y < -60 || p.y > list.height + 60 || p.x < -40 || p.x > list.width + 40
        scroller.pointerY = p.y
    }

    function dragEnd() {
        const from = dragFrom, to = dragTarget, cancel = dragCancel
        dragFrom = -1
        dragTarget = -1
        scroller.pointerY = -1
        if (from < 0 || cancel || to === from || to < firstDraggable)
            return
        send({ type: "move", entry: list.model.get(from).entryId, to: list.model.get(to).fullIndex })
    }

    // Keeps the list's model in step with the queue without resetting it, so
    // the scroll position survives a download's progress or a new member.
    function syncQueue() {
        const q = rows
        let same = list.model.count === q.length
        for (let i = 0; same && i < q.length; ++i)
            same = list.model.get(i).entryId === q[i].id
        const row = e => ({
            entryId: e.id,
            title: e.track.title,
            artistsLine: e.artists_line,
            durationText: e.duration_text,
            kind: e.track.source,
            artwork: e.track.artwork_url ?? "",
            addedBy: e.added_by,
            prepText: e.prep_text,
            prepFailed: e.prep.state === "failed",
            isCurrent: e.is_current,
            fullIndex: e.index
        })
        if (same) {
            for (let i = 0; i < q.length; ++i)
                list.model.set(i, row(q[i]))
            return
        }
        const y = list.contentY
        list.model.clear()
        for (let i = 0; i < q.length; ++i)
            list.model.append(row(q[i]))
        list.contentY = y
        list.returnToBounds()
    }

    onRowsChanged: syncQueue()
    Component.onCompleted: syncQueue()

    Timer {
        running: root.visible
        repeat: true
        interval: 250
        triggeredOnStart: true
        onTriggered: {
            if (root.seeking || Date.now() < root.holdUntil)
                return
            const p = Listen.positionMs()
            if (p >= 0)
                root.position = p
        }
    }

    EmptyState {
        anchors.centerIn: parent
        visible: root.queue.length === 0
        symbol: "queue_music"
        title: qsTr("Kolejka jest pusta")
        description: qsTr("Wyszukaj utwór albo wklej link, a zagra u wszystkich naraz.")

        TextButton {
            anchors.horizontalCenter: parent.horizontalCenter
            variant: TextButton.Tonal
            symbol: "search"
            text: qsTr("Szukaj")
            onClicked: root.searchRequested()
        }
    }

    // The player.
    Item {
        id: player

        x: Appearance.sizes.pageMargin
        width: parent.width - 2 * Appearance.sizes.pageMargin
        height: root.queue.length > 0 ? cover.height + 8 : 0
        visible: root.queue.length > 0

        readonly property real coverSize: root.narrow ? 120 : 168

        Artwork {
            id: cover
            width: player.coverSize
            height: player.coverSize
            radius: Appearance.rounding.normal
            source: root.current ? (root.current.track.artwork_url ?? "") : ""
            kind: root.current ? root.current.track.source : ""
        }

        Column {
            anchors.left: cover.right
            anchors.leftMargin: 20
            anchors.right: parent.right
            anchors.top: cover.top
            anchors.bottom: cover.bottom
            spacing: 4

            Column {
                width: parent.width
                height: parent.height - controls.height - 8
                spacing: 4
                clip: true

                StyledText {
                    width: parent.width
                    text: root.current ? root.current.track.title : qsTr("Nic nie gra")
                    font.pixelSize: root.narrow ? Appearance.fontSize.large : Appearance.fontSize.title
                    font.weight: Font.DemiBold
                    elide: Text.ElideRight
                    maximumLineCount: 2
                    wrapMode: Text.Wrap
                }
                StyledText {
                    width: parent.width
                    visible: text.length > 0
                    text: root.current ? root.current.artists_line : ""
                    color: Appearance.colors.onSurfaceVariant
                    font.pixelSize: Appearance.fontSize.small
                    elide: Text.ElideRight
                }
                SourceChip {
                    source: root.current ? root.current.track.source : ""
                }
                StyledText {
                    width: parent.width
                    visible: root.session && root.session.waiting
                    text: qsTr("Czekam na pobranie utworu…")
                    color: Appearance.colors.tertiary
                    font.pixelSize: Appearance.fontSize.smaller
                }
            }

            // Progress and time.
            Item {
                id: progress

                width: parent.width
                height: 28

                WavyProgress {
                    id: bar
                    anchors.left: parent.left
                    anchors.right: times.left
                    anchors.rightMargin: 12
                    anchors.verticalCenter: parent.verticalCenter
                    value: root.shownFraction
                    // A wave that follows the finger, not an animation behind it.
                    shown: root.seeking ? root.shownFraction : value

                    MouseArea {
                        anchors.fill: parent
                        anchors.topMargin: -8
                        anchors.bottomMargin: -8
                        enabled: root.current !== null
                        cursorShape: Qt.PointingHandCursor
                        onPressed: mouse => {
                            root.seeking = true
                            root.seekFraction = Math.max(0, Math.min(1, mouse.x / width))
                        }
                        onPositionChanged: mouse => root.seekFraction = Math.max(0, Math.min(1, mouse.x / width))
                        onReleased: {
                            const target = Math.round(root.seekFraction * root.duration)
                            root.position = target
                            root.holdUntil = Date.now() + 700
                            root.seeking = false
                            root.send({ type: "seek", position_ms: target })
                        }
                        onCanceled: root.seeking = false
                    }
                }
                StyledText {
                    id: times
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    text: Format.mmss(root.seeking ? root.seekFraction * root.duration : root.position) + " / " + Format.mmss(root.duration)
                    tabularNumbers: true
                    color: Appearance.colors.onSurfaceVariant
                    font.pixelSize: Appearance.fontSize.smaller
                }
            }

            Item {
                id: controls

                width: parent.width
                height: 48

                Row {
                    id: transport
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 6

                    IconButton {
                        symbol: "skip_previous"
                        size: 44
                        iconSize: 26
                        enabled: root.current !== null
                        tooltip: qsTr("Poprzedni")
                        onClicked: root.send({ type: "previous", from: root.current.id })
                    }
                    IconButton {
                        readonly property bool showsPause: root.session !== null && (root.session.playing || root.session.waiting)

                        variant: IconButton.Filled
                        symbol: showsPause ? "pause" : "play_arrow"
                        alwaysFilled: true
                        size: 52
                        iconSize: 30
                        tooltip: showsPause ? qsTr("Pauza") : qsTr("Odtwarzaj")
                        onClicked: root.send({ type: showsPause ? "pause" : "play" })
                    }
                    IconButton {
                        symbol: "skip_next"
                        size: 44
                        iconSize: 26
                        enabled: root.current !== null
                        tooltip: qsTr("Następny")
                        onClicked: root.send({ type: "skip", from: root.current.id })
                    }
                    IconButton {
                        symbol: root.repeatMode === "one" ? "repeat_one" : "repeat"
                        toggleable: true
                        toggled: root.repeatMode !== "off"
                        size: 40
                        iconSize: 22
                        tooltip: root.repeatTip()
                        onClicked: root.send({ type: "set_repeat", mode: root.nextRepeat() })
                    }
                    IconButton {
                        symbol: "shuffle"
                        size: 40
                        iconSize: 22
                        enabled: root.upcoming.length > 1
                        tooltip: qsTr("Przetasuj nadchodzące")
                        onClicked: root.send({ type: "shuffle" })
                    }
                }

                Row {
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 4

                    MaterialSymbol {
                        anchors.verticalCenter: parent.verticalCenter
                        text: root.volume <= 0.001 ? "volume_off" : root.volume < 0.5 ? "volume_down" : "volume_up"
                        iconSize: 22
                    }
                    StyledSlider {
                        anchors.verticalCenter: parent.verticalCenter
                        width: Math.max(90, Math.min(170, controls.width - transport.width - 60))
                        from: 0
                        to: 1
                        value: root.volume
                        format: v => Math.round(v * 100) + "%"
                        onMoved: root.volumeEdited(value)
                    }
                }
            }
        }
    }

    // Recently played: folded away by default.
    SectionHeader {
        id: historyHeader

        x: Appearance.sizes.pageMargin
        y: player.height + 20
        width: parent.width - 2 * Appearance.sizes.pageMargin
        visible: root.history.length > 0
        height: visible ? implicitHeight : 0
        title: qsTr("Ostatnio grane")
        titleSize: Appearance.fontSize.large
        symbol: "history"
        iconShape: "clover8"

        trailing: Row {
            spacing: 4

            StyledText {
                anchors.verticalCenter: parent.verticalCenter
                text: root.history.length
                color: Appearance.colors.onSurfaceVariant
                tabularNumbers: true
            }
            IconButton {
                symbol: root.historyOpen ? "expand_less" : "expand_more"
                size: 36
                iconSize: 22
                tooltip: root.historyOpen ? qsTr("Zwiń") : qsTr("Rozwiń")
                onClicked: root.historyOpen = !root.historyOpen
            }
        }
    }

    ListView {
        id: historyList

        x: Appearance.sizes.pageMargin - 8
        y: historyHeader.y + historyHeader.height + 6
        width: parent.width - 2 * Appearance.sizes.pageMargin + 16
        height: historyHeader.visible && root.historyOpen ? Math.min(root.history.length, 3) * root.rowStep : 0
        visible: height > 0
        clip: true
        spacing: 2
        boundsBehavior: Flickable.StopAtBounds
        model: root.historyOpen ? root.history : []

        T.ScrollBar.vertical: StyledScrollBar {}

        delegate: ResultRow {
            required property var modelData

            width: ListView.view.width - 14
            title: modelData.track.title
            artistsText: modelData.artists_line
            durationText: modelData.duration_text
            artwork: modelData.track.artwork_url ?? ""
            kind: modelData.track.source
            addTooltip: qsTr("Dodaj ponownie")
            onAddRequested: root.addAgain(modelData.track, false)
            onPlayNextRequested: root.addAgain(modelData.track, true)
        }
    }

    SectionHeader {
        id: queueHeader

        x: Appearance.sizes.pageMargin
        y: (historyList.visible ? historyList.y + historyList.height : historyHeader.visible ? historyHeader.y + historyHeader.height : player.height) + 20
        width: parent.width - 2 * Appearance.sizes.pageMargin
        visible: root.queue.length > 0
        title: qsTr("Kolejka")
        titleSize: Appearance.fontSize.large
        symbol: "queue_music"
        iconShape: "flower"

        trailing: StyledText {
            text: root.upcoming.length
            color: Appearance.colors.onSurfaceVariant
            tabularNumbers: true
        }
    }

    // While dragging near the list's top or bottom edge it scrolls.
    Timer {
        id: scroller

        property real pointerY: -1

        running: root.dragFrom >= 0 && pointerY >= 0
        interval: 16
        repeat: true
        onTriggered: {
            const edge = 44
            let speed = 0
            if (pointerY < edge)
                speed = -(edge - pointerY) / 3
            else if (pointerY > list.height - edge)
                speed = (pointerY - (list.height - edge)) / 3
            if (speed === 0)
                return
            const max = Math.max(0, list.contentHeight - list.height)
            list.contentY = Math.max(0, Math.min(max, list.contentY + speed))
            root.dragPointerY = pointerY + list.contentY
            root.dragTarget = Math.max(root.firstDraggable, Math.min(list.model.count - 1, Math.floor(root.dragPointerY / root.rowStep)))
        }
    }

    ListView {
        id: list

        x: Appearance.sizes.pageMargin - 8
        y: queueHeader.y + queueHeader.height + 8
        width: parent.width - 2 * Appearance.sizes.pageMargin + 16
        height: parent.height - y
        visible: root.queue.length > 0
        clip: true
        spacing: 2
        boundsBehavior: Flickable.StopAtBounds
        cacheBuffer: 600

        model: ListModel {}

        T.ScrollBar.vertical: StyledScrollBar {}

        delegate: QueueRow {
            required property var model

            width: ListView.view.width - 14
            entryId: model.entryId
            title: model.title
            artistsText: model.artistsLine
            durationText: model.durationText
            kind: model.kind
            artwork: model.artwork
            addedBy: model.addedBy
            prepText: model.prepText
            prepFailed: model.prepFailed
            isCurrent: model.isCurrent
            draggable: !model.isCurrent
            dragShift: root.dragPointerY - (model.index * root.rowStep + root.rowStep / 2)
            canMoveUp: !model.isCurrent && model.index > root.firstDraggable
            canMoveDown: !model.isCurrent && model.index < ListView.view.count - 1
            onDragStarted: root.dragBegin(model.index)
            onDragMoved: scenePosition => root.dragUpdate(scenePosition)
            onDragEnded: root.dragEnd()
            onPlayNowRequested: root.send({ type: "play_now", entry: entryId })
            onPlayNextRequested: {
                // Only entries after the current one are listed, so the
                // final index is right behind it.
                root.send({ type: "move", entry: entryId, to: root.currentIndex + 1 })
            }
            onRemoveRequested: root.send({ type: "remove", entry: entryId })
            // `to` is the final index in the full queue.
            onMoveRequested: delta => root.send({ type: "move", entry: entryId, to: model.fullIndex + delta })
        }

        // Where the dragged entry would land.
        Rectangle {
            visible: root.dragFrom >= 0 && !root.dragCancel && root.dragTarget !== root.dragFrom
            x: 8
            width: list.width - 30
            height: 3
            radius: 1.5
            z: 20
            color: Appearance.colors.primary
            y: root.dragTarget > root.dragFrom ? (root.dragTarget + 1) * root.rowStep - 2 : root.dragTarget * root.rowStep - 2
        }
    }
}
