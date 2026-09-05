import QtQuick
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import org.kde.plasma.components 3.0 as PlasmaComponents3

ColumnLayout {
    id: row

    property string title: ""
    property real percentLeft: 0
    property string resetsAt: ""
    property color accentColor: Kirigami.Theme.highlightColor
    readonly property color remainingColor: {
        const value = Number(percentLeft);
        if (!Number.isFinite(value)) {
            return accentColor;
        }
        if (value <= 10) {
            return Kirigami.Theme.negativeTextColor;
        }
        if (value <= 25) {
            return Kirigami.Theme.neutralTextColor;
        }
        return accentColor;
    }

    spacing: Kirigami.Units.smallSpacing

    PlasmaComponents3.ToolTip.delay: Qt.styleHints.mousePressAndHoldInterval
    PlasmaComponents3.ToolTip.visible: hoverHandler.hovered && PlasmaComponents3.ToolTip.text !== ""
    PlasmaComponents3.ToolTip.text: row.resetsAt && Number.isFinite(new Date(row.resetsAt).getTime())
        ? i18n("Resets at %1", Qt.formatDateTime(new Date(row.resetsAt), Qt.DefaultLocaleLongDate)) : ""

    HoverHandler {
        id: hoverHandler
    }

    function formatResetTime(value) {
        if (!value) {
            return "";
        }
        const date = new Date(value);
        if (!Number.isFinite(date.getTime())) {
            return "";
        }
        const diffMs = date.getTime() - Date.now();
        if (diffMs <= 0) {
            return i18n("Resetting...");
        }
        const totalSeconds = Math.floor(diffMs / 1000);
        const days = Math.floor(totalSeconds / 86400);
        const hours = Math.floor((totalSeconds % 86400) / 3600);
        const minutes = Math.floor((totalSeconds % 3600) / 60);

        if (days > 0) {
            return i18n("Resets in %1d %2h", days, hours);
        }
        if (hours > 0) {
            return i18n("Resets in %1h %2m", hours, minutes);
        }
        return i18n("Resets in %1m", Math.max(1, minutes));
    }

    RowLayout {
        Layout.fillWidth: true

        PlasmaComponents3.Label {
            Layout.fillWidth: true
            text: row.title
            font.pointSize: Kirigami.Theme.smallFont.pointSize
            font.weight: Font.Medium
            opacity: 0.75
            elide: Text.ElideRight
        }

        PlasmaComponents3.Label {
            text: Number.isFinite(Number(row.percentLeft))
                ? i18n("%1 left", Math.round(Number(row.percentLeft)) + "%")
                : "—"
            font: Kirigami.Theme.smallFont
        }
    }

    Rectangle {
        Layout.fillWidth: true
        Layout.preferredHeight: Kirigami.Units.smallSpacing
        radius: height / 2
        color: Qt.rgba(Kirigami.Theme.textColor.r, Kirigami.Theme.textColor.g, Kirigami.Theme.textColor.b, 0.09)

        Rectangle {
            anchors.left: parent.left
            anchors.top: parent.top
            anchors.bottom: parent.bottom
            width: parent.width * Math.max(0, Math.min(100, Number(row.percentLeft))) / 100
            radius: parent.radius
            color: row.remainingColor
        }
    }

    PlasmaComponents3.Label {
        Layout.fillWidth: true
        visible: row.resetsAt.length > 0 && formatResetTime(row.resetsAt) !== ""
        text: formatResetTime(row.resetsAt)
        opacity: 0.7
        font: Kirigami.Theme.smallFont
        elide: Text.ElideRight
        horizontalAlignment: Text.AlignRight
    }
}
