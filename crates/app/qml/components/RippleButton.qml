import QtQuick
import QtQuick.Templates as T
import PluListenTogether

// End4's RippleButton: a state layer that tints on hover, ripples from the
// press and can be toggled. A press squishes it, a release springs it back:
// a small button gives properly, a wide row barely moves. Right and middle
// clicks are reported on their own.
T.AbstractButton {
    id: root

    property bool toggled: false
    property var scheme: Appearance.colors
    property real buttonRadius: Appearance.rounding.small
    property real buttonRadiusPressed: buttonRadius
    readonly property real effectiveRadius: down ? buttonRadiusPressed : buttonRadius
    property color colBackground: "transparent"
    property color colBackgroundHover: scheme.layer1Hover
    property color colBackgroundToggled: scheme.primary
    property color colBackgroundToggledHover: scheme.primaryHover
    property color colRipple: scheme.layer1Active
    property color colRippleToggled: scheme.primaryActive
    property bool rippleEnabled: true
    property bool pointingHandCursor: true
    property alias backgroundItem: backgroundRectangle
    /// Shown on hover; created only while it is.
    property string tooltip
    property bool bounce: true

    signal secondaryClicked(point position)
    signal middleClicked()

    hoverEnabled: true
    // Click focus would let other mouse buttons grab and press it.
    focusPolicy: Qt.TabFocus
    opacity: enabled ? 1 : 0.38
    scale: bounce && down ? 1 - Math.min(0.1, 5 / Math.max(width, 1)) : 1
    implicitWidth: Math.max(implicitBackgroundWidth + leftInset + rightInset,
                            implicitContentWidth + leftPadding + rightPadding)
    implicitHeight: Math.max(implicitBackgroundHeight + topInset + bottomInset,
                             implicitContentHeight + topPadding + bottomPadding)
    padding: 8

    Behavior on scale {
        enabled: !Appearance.performanceMode
        Bounce {}
    }

    background: Rectangle {
        id: backgroundRectangle

        implicitHeight: 40
        radius: root.effectiveRadius
        color: {
            const rest = root.toggled ? root.colBackgroundToggled : root.colBackground
            const hover = root.toggled ? root.colBackgroundToggledHover : root.colBackgroundHover
            return root.hovered ? Appearance.fadeable(hover, rest) : Appearance.fadeable(rest, hover)
        }
        border.width: root.visualFocus ? 2 : 0
        border.color: root.scheme.secondary

        Behavior on color {
            ElementMoveFastColor {}
        }
        Behavior on radius {
            ElementMoveFast {}
        }

        Ripple {
            id: ripple
            anchors.fill: parent
            cornerRadius: backgroundRectangle.radius
            color: root.toggled ? root.colRippleToggled : root.colRipple
        }
    }

    onPressed: {
        if (rippleEnabled)
            ripple.start(pressX - leftInset, pressY - topInset)
    }
    onReleased: ripple.release()
    onCanceled: ripple.release()

    // As big as the button, so the tooltip places itself by the button.
    Loader {
        anchors.fill: parent
        active: root.tooltip.length > 0 && root.hovered
        sourceComponent: StyledToolTip {
            visible: true
            text: root.tooltip
        }
    }

    HoverHandler {
        cursorShape: root.pointingHandCursor && root.enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
    }

    TapHandler {
        acceptedButtons: Qt.RightButton | Qt.MiddleButton
        gesturePolicy: TapHandler.WithinBounds
        onTapped: (eventPoint, button) => {
            if (button === Qt.RightButton)
                root.secondaryClicked(eventPoint.position)
            else
                root.middleClicked()
        }
    }
}
