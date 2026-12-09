import QtQuick
import PluListenTogether

// A symbol on a Material shape (end4's MaterialShapeWrappedMaterialSymbol).
// A new shape morphs in with a springy overshoot; hovered, the shape turns
// 24° and the symbol leans 10° the other way. Still at rest.
Item {
    id: root

    property string shape: "cookie9"
    property bool keepsShape: false
    property bool hovered: false
    property string symbol
    property real size: 40
    property real iconSize: Math.round(size * 0.5)
    property real fill: 1
    property color color: Appearance.colors.secondaryContainer
    property color iconColor: Appearance.colors.onSecondaryContainer

    property string fromShape: shape
    property real progress: 1
    // It arrives as it is; only later changes morph.
    property bool settled: false

    implicitWidth: size
    implicitHeight: size

    Component.onCompleted: settled = true

    onShapeChanged: {
        if (!settled || Appearance.performanceMode) {
            fromShape = shape
            progress = 1
            return
        }
        // From whichever shape is showing most.
        fromShape = progress >= 0.5 ? body.morphTo : body.shape
        progress = 0
        settle.restart()
    }

    NumberAnimation {
        id: settle
        target: root
        property: "progress"
        to: 1
        duration: 460
        easing.type: Easing.OutBack
        easing.overshoot: 2.2
    }

    MaterialShape {
        id: body
        anchors.fill: parent
        keepsShape: root.keepsShape
        shape: root.fromShape
        morphTo: root.shape
        morph: root.progress
        color: root.color
        // Room for the overshoot.
        extent: 0.92
        spinAngle: root.hovered ? 24 : 0

        Behavior on spinAngle {
            enabled: !Appearance.performanceMode
            Bounce {}
        }
        Behavior on color {
            ElementMoveFastColor {}
        }
    }

    MaterialSymbol {
        anchors.centerIn: parent
        text: root.symbol
        iconSize: root.iconSize
        fill: root.fill
        color: root.iconColor
        rotation: root.hovered ? -10 : 0

        Behavior on rotation {
            enabled: !Appearance.performanceMode
            Bounce {}
        }
    }
}
