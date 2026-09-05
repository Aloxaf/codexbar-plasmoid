import QtQuick
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import org.kde.plasma.components 3.0 as PlasmaComponents3

RowLayout {
    id: metric

    property string title: ""
    property string value: ""
    property string description: ""
    // When > 0, reserve a fixed title column so stacked MetricLines align values.
    property real titleWidth: 0
    property int valueAlignment: Text.AlignLeft

    spacing: Kirigami.Units.smallSpacing

    PlasmaComponents3.ToolTip.text: description
    PlasmaComponents3.ToolTip.visible: metricHover.hovered && description.length > 0
    PlasmaComponents3.ToolTip.delay: Qt.styleHints.mousePressAndHoldInterval
    Accessible.description: description

    HoverHandler {
        id: metricHover
    }

    PlasmaComponents3.Label {
        id: titleLabel
        Layout.preferredWidth: metric.titleWidth > 0 ? metric.titleWidth : implicitWidth
        Layout.maximumWidth: metric.titleWidth > 0 ? metric.titleWidth : -1
        text: metric.title
        opacity: 0.7
        font: Kirigami.Theme.smallFont
        elide: Text.ElideRight
    }

    PlasmaComponents3.Label {
        Layout.fillWidth: true
        text: metric.value
        font: Kirigami.Theme.smallFont
        elide: Text.ElideRight
        horizontalAlignment: metric.valueAlignment
    }
}
