import QtQuick
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import org.kde.plasma.components 3.0 as PlasmaComponents3
import "../code/model-history.mjs" as ModelHistory

Item {
    id: chart

    property var points: []
    property color accentColor: Kirigami.Theme.highlightColor
    property var colorModelNames: []
    property bool estimatedCosts: false

    readonly property var history: ModelHistory.buildModelHistory(points || [])
    readonly property bool hasCosts: points.some(point => Number(point.costUSD) > 0 && Number.isFinite(Number(point.costUSD)))
    readonly property string unitLabel: i18n("tokens")
    readonly property real maxValue: history.maxValue
    readonly property var weeklyValues: (points || []).map(function(point) {
        const value = point.estimatedFullQuotaValueUSD;
        return value !== null && value !== undefined && Number.isFinite(Number(value)) && Number(value) >= 0
            ? Number(value) : null;
    })
    readonly property bool hasWeeklyValues: weeklyValues.some(value => value !== null)
    readonly property real weeklyScaleMax: {
        const maximum = Math.max(0, ...weeklyValues.filter(value => value !== null));
        if (maximum <= 0) return 1;
        const step = Math.pow(10, Math.floor(Math.log10(maximum)));
        return Math.ceil(maximum / step) * step;
    }
    readonly property real weeklyAxisWidth: hasWeeklyValues ? weeklyAxisMaximum.implicitWidth + Kirigami.Units.smallSpacing * 2 : 0
    readonly property real legendHeight: legend.visible ? legend.implicitHeight + Kirigami.Units.smallSpacing : 0
    // 从服务商强调色派生固定配色，其他用量使用主题灰色。
    readonly property var seriesColors: history.series.map(function(series, index) {
        const sharedIndex = chart.colorModelNames.indexOf(series.name);
        return series.other
            ? Qt.tint(Kirigami.Theme.backgroundColor, Qt.rgba(Kirigami.Theme.textColor.r, Kirigami.Theme.textColor.g, Kirigami.Theme.textColor.b, 0.45))
            : Qt.hsla((chart.accentColor.hslHue + (sharedIndex >= 0 ? sharedIndex : index) * 0.19) % 1,
                chart.accentColor.hslSaturation, chart.accentColor.hslLightness, 1);
    })

    RowLayout {
        id: bars
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.rightMargin: chart.weeklyAxisWidth
        anchors.top: parent.top
        anchors.bottom: dateLabels.top
        anchors.bottomMargin: Kirigami.Units.smallSpacing
        spacing: Kirigami.Units.smallSpacing * 0.75

        Repeater {
            model: chart.history.days

            Item {
                id: dayCell

                required property var modelData
                required property int index

                Layout.fillWidth: true
                Layout.fillHeight: true

                readonly property real value: modelData.total
                readonly property bool hasUsage: dayCell.value > 0
                // 日汇总与模型明细分组排版，不混入额度重置记录。
                PlasmaComponents3.ToolTip {
                    id: dayTooltip
                    readonly property var point: chart.points[dayCell.index]
                    readonly property string dayTitle: point.dayKey === Qt.formatDate(new Date(), "yyyy-MM-dd")
                        ? i18n("Today · %1", chart.formatShortDate(point.dayKey))
                        : chart.formatShortDate(point.dayKey)
                    readonly property string costText: point.costUSD === null ? "—"
                        : "USD " + Number(point.costUSD || 0).toLocaleString(Qt.locale(), "f", point.costUSD > 0 && point.costUSD < 1 ? 4 : 2)
                    readonly property string tokensText: point.totalTokens === null ? "—" : chart.formatTokenCount(point.totalTokens)
                    readonly property var models: point.models || []
                    readonly property bool hasWeeklyEstimate: point.estimatedFullQuotaValueUSD !== null
                        && point.estimatedFullQuotaValueUSD !== undefined
                        && Number.isFinite(Number(point.estimatedFullQuotaValueUSD))
                    readonly property string weeklyEstimateText: (point.partialWeeklyEstimate ? "≥ " : "")
                        + "USD " + Number(point.estimatedFullQuotaValueUSD).toLocaleString(Qt.locale(), "f", 2)
                    visible: dayHover.hovered
                    delay: 250
                    text: dayTitle + (chart.hasCosts ? "\n" + costText : "") + "\n" + i18n("%1 tokens", tokensText)
                        + (hasWeeklyEstimate ? "\n" + i18n("Est. weekly: %1", weeklyEstimateText) : "")

                    contentItem: ColumnLayout {
                        spacing: Kirigami.Units.smallSpacing
                        Kirigami.Theme.colorSet: Kirigami.Theme.Tooltip
                        Kirigami.Theme.inherit: false

                        PlasmaComponents3.Label {
                            text: dayTooltip.dayTitle
                            font: Kirigami.Theme.smallFont
                            opacity: 0.7
                            Layout.bottomMargin: Kirigami.Units.smallSpacing
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            visible: chart.hasCosts
                            PlasmaComponents3.Label {
                                Layout.fillWidth: true
                                text: chart.estimatedCosts ? i18n("API estimate") : i18n("Cost")
                                font: Kirigami.Theme.smallFont
                                opacity: 0.7
                            }
                            PlasmaComponents3.Label {
                                text: dayTooltip.costText
                                font.family: Kirigami.Theme.smallFont.family
                                font.pixelSize: Kirigami.Theme.smallFont.pixelSize
                                font.weight: Font.DemiBold
                            }
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            PlasmaComponents3.Label {
                                Layout.fillWidth: true
                                text: i18n("Tokens")
                                font: Kirigami.Theme.smallFont
                                opacity: 0.7
                            }
                            PlasmaComponents3.Label {
                                text: dayTooltip.tokensText
                                font.family: Kirigami.Theme.smallFont.family
                                font.pixelSize: Kirigami.Theme.smallFont.pixelSize
                                font.weight: Font.DemiBold
                            }
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            visible: dayTooltip.hasWeeklyEstimate
                            PlasmaComponents3.Label {
                                Layout.fillWidth: true
                                text: dayTooltip.point.partialWeeklyEstimate ? i18n("Est. weekly · Partial") : i18n("Est. weekly")
                                font: Kirigami.Theme.smallFont
                                opacity: 0.7
                            }
                            PlasmaComponents3.Label {
                                text: dayTooltip.weeklyEstimateText
                                font.family: Kirigami.Theme.smallFont.family
                                font.pixelSize: Kirigami.Theme.smallFont.pixelSize
                                font.weight: Font.DemiBold
                            }
                        }

                        Kirigami.Separator {
                            Layout.fillWidth: true
                            Layout.topMargin: Kirigami.Units.smallSpacing
                            Layout.bottomMargin: Kirigami.Units.smallSpacing
                            visible: dayTooltip.models.length > 0
                            opacity: 0.4
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            visible: dayTooltip.models.length > 0
                            spacing: Kirigami.Units.largeSpacing

                            ColumnLayout {
                                Layout.fillWidth: true
                                Layout.maximumWidth: Kirigami.Units.gridUnit * 11
                                spacing: Kirigami.Units.smallSpacing

                                PlasmaComponents3.Label {
                                    text: i18n("Model")
                                    font: Kirigami.Theme.smallFont
                                    opacity: 0.7
                                }

                                Repeater {
                                    model: dayTooltip.models
                                    RowLayout {
                                        id: modelRow
                                        required property var modelData
                                        Layout.fillWidth: true
                                        spacing: Kirigami.Units.smallSpacing

                                        Rectangle {
                                            Layout.preferredWidth: Kirigami.Units.smallSpacing * 2
                                            Layout.preferredHeight: Kirigami.Units.smallSpacing * 2
                                            radius: Kirigami.Units.smallSpacing / 2
                                            color: {
                                                const index = chart.history.series.findIndex(series => !series.other && series.name === modelRow.modelData.name);
                                                return index >= 0 ? chart.seriesColors[index] : Kirigami.Theme.disabledTextColor;
                                            }
                                        }
                                        PlasmaComponents3.Label {
                                            Layout.fillWidth: true
                                            Layout.minimumWidth: 0
                                            text: modelRow.modelData.name
                                            font: Kirigami.Theme.smallFont
                                            elide: Text.ElideRight
                                        }
                                    }
                                }
                            }

                            ColumnLayout {
                                visible: chart.hasCosts
                                spacing: Kirigami.Units.smallSpacing
                                PlasmaComponents3.Label {
                                    Layout.alignment: Qt.AlignRight
                                    text: i18n("USD")
                                    font: Kirigami.Theme.smallFont
                                    opacity: 0.7
                                }
                                Repeater {
                                    model: dayTooltip.models
                                    PlasmaComponents3.Label {
                                        required property var modelData
                                        Layout.alignment: Qt.AlignRight
                                        text: modelData.costUSD === null ? "—"
                                            : Number(modelData.costUSD || 0).toLocaleString(Qt.locale(), "f", modelData.costUSD > 0 && modelData.costUSD < 1 ? 4 : 2)
                                        font: Kirigami.Theme.smallFont
                                    }
                                }
                            }

                            ColumnLayout {
                                spacing: Kirigami.Units.smallSpacing
                                PlasmaComponents3.Label {
                                    Layout.alignment: Qt.AlignRight
                                    text: i18n("Tokens")
                                    font: Kirigami.Theme.smallFont
                                    opacity: 0.7
                                }
                                Repeater {
                                    model: dayTooltip.models
                                    PlasmaComponents3.Label {
                                        required property var modelData
                                        Layout.alignment: Qt.AlignRight
                                        text: chart.formatTokenCount(modelData.totalTokens)
                                        font: Kirigami.Theme.smallFont
                                    }
                                }
                            }
                        }
                    }
                }

                HoverHandler {
                    id: dayHover
                }

                // 整列提供悬停区域，低用量的日期也容易查看。
                Rectangle {
                    anchors.fill: parent
                    color: dayHover.hovered
                        ? Qt.rgba(chart.accentColor.r, chart.accentColor.g, chart.accentColor.b, 0.12)
                        : "transparent"
                    radius: Kirigami.Units.smallSpacing / 2
                }

                // 柱间保留空隙；零用量只保留图表基线。
                Canvas {
                    id: stackedBar
                    anchors.horizontalCenter: parent.horizontalCenter
                    anchors.bottom: parent.bottom
                    width: parent.width
                    height: dayCell.hasUsage
                        ? Math.max(Kirigami.Units.smallSpacing / 4, parent.height * dayCell.value / chart.maxValue)
                        : 0
                    opacity: dayHover.hovered ? 1 : 0.8
                    antialiasing: true

                    readonly property var segments: dayCell.modelData.segments
                    readonly property var colors: chart.seriesColors
                    readonly property color fallbackColor: chart.accentColor
                    onSegmentsChanged: requestPaint()
                    onColorsChanged: requestPaint()
                    onFallbackColorChanged: requestPaint()
                    onWidthChanged: requestPaint()
                    onHeightChanged: requestPaint()

                    onPaint: {
                        const ctx = getContext("2d");
                        ctx.reset();
                        ctx.clearRect(0, 0, width, height);
                        if (height <= 0) return;
                        const radius = Math.min(Kirigami.Units.smallSpacing / 2, width / 4, height / 2);
                        ctx.save();
                        ctx.beginPath();
                        ctx.roundedRect(0, 0, width, height, radius, radius);
                        ctx.clip();
                        // 只裁整根柱的外轮廓，内部色块保持无缝拼接。
                        ctx.fillStyle = colors.length ? colors[0] : fallbackColor;
                        ctx.fillRect(0, 0, width, height);
                        for (let index = 0; index < segments.length; index++) {
                            const segment = segments[index];
                            if (segment.value <= 0) continue;
                            ctx.fillStyle = colors[index];
                            ctx.fillRect(0, height * (1 - (segment.offset + segment.value) / dayCell.value),
                                width, height * segment.value / dayCell.value);
                        }
                        ctx.restore();
                    }
                }

            }
        }
    }

    // 周额度估算独立使用右轴，缺少每日观测时断线，不补插值。
    Canvas {
        id: weeklyLine
        anchors.fill: bars
        antialiasing: true
        visible: chart.hasWeeklyValues
        readonly property var values: chart.weeklyValues
        readonly property real scaleMaximum: chart.weeklyScaleMax
        readonly property color strokeColor: Qt.hsla(
            (chart.accentColor.hslHue + 0.08) % 1, 0.18,
            Kirigami.Theme.textColor.hslLightness * 0.55 + Kirigami.Theme.backgroundColor.hslLightness * 0.45, 0.8)
        onValuesChanged: requestPaint()
        onScaleMaximumChanged: requestPaint()
        onStrokeColorChanged: requestPaint()
        onWidthChanged: requestPaint()
        onHeightChanged: requestPaint()

        onPaint: {
            const ctx = getContext("2d");
            ctx.reset();
            ctx.clearRect(0, 0, width, height);
            const inset = Kirigami.Units.smallSpacing / 2;
            const cellWidth = (width - bars.spacing * (values.length - 1)) / Math.max(1, values.length);
            const positions = values.map((value, index) => value === null ? null : ({
                x: cellWidth / 2 + index * (cellWidth + bars.spacing),
                y: inset + Math.max(0, height - inset * 2) * (1 - value / scaleMaximum)
            }));
            ctx.strokeStyle = strokeColor;
            ctx.fillStyle = strokeColor;
            ctx.lineWidth = Kirigami.Units.smallSpacing * 0.375;
            ctx.lineJoin = "round";
            ctx.lineCap = "round";
            ctx.beginPath();
            let connected = false;
            for (const position of positions) {
                if (position === null) {
                    connected = false;
                    continue;
                }
                if (connected) ctx.lineTo(position.x, position.y);
                else ctx.moveTo(position.x, position.y);
                connected = true;
            }
            ctx.stroke();
            for (const position of positions) {
                if (position === null) continue;
                ctx.beginPath();
                ctx.arc(position.x, position.y, inset, 0, Math.PI * 2);
                ctx.fill();
            }
        }
    }

    PlasmaComponents3.Label {
        id: weeklyAxisMaximum
        anchors.right: parent.right
        anchors.top: bars.top
        visible: chart.hasWeeklyValues
        text: Number(chart.weeklyScaleMax).toLocaleString(Qt.locale(), "f", chart.weeklyScaleMax < 1 ? 2 : 0)
        font: Kirigami.Theme.smallFont
        opacity: 0.7
    }

    PlasmaComponents3.Label {
        anchors.right: parent.right
        anchors.bottom: bars.bottom
        visible: chart.hasWeeklyValues
        text: "0"
        font: Kirigami.Theme.smallFont
        opacity: 0.7
    }

    Rectangle {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.rightMargin: chart.weeklyAxisWidth
        anchors.bottom: dateLabels.top
        anchors.bottomMargin: Kirigami.Units.smallSpacing
        height: Kirigami.Units.smallSpacing / 4
        color: Kirigami.Theme.textColor
        opacity: 0.12
    }

    RowLayout {
        id: dateLabels
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.rightMargin: chart.weeklyAxisWidth
        anchors.bottom: parent.bottom
        anchors.bottomMargin: chart.legendHeight

        PlasmaComponents3.Label {
            Layout.fillWidth: true
            text: chart.points.length > 0 ? chart.formatShortDate(chart.points[0].dayKey) : ""
            font: Kirigami.Theme.smallFont
            opacity: 0.65
        }

        PlasmaComponents3.Label {
            text: chart.points.length > 1 ? chart.formatShortDate(chart.points[chart.points.length - 1].dayKey) : ""
            font: Kirigami.Theme.smallFont
            opacity: 0.65
        }
    }

    Flow {
        id: legend
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        visible: chart.history.series.length > 0
        spacing: Kirigami.Units.smallSpacing * 2

        Repeater {
            model: chart.history.series

            Row {
                id: legendItem
                required property var modelData
                required property int index
                spacing: Kirigami.Units.smallSpacing

                Rectangle {
                    anchors.verticalCenter: parent.verticalCenter
                    width: Kirigami.Units.smallSpacing * 2
                    height: width
                    radius: Kirigami.Units.smallSpacing / 2
                    color: chart.seriesColors[legendItem.index]
                }

                PlasmaComponents3.Label {
                    width: Math.min(implicitWidth, Math.max(0,
                        (legend.width - legend.spacing) / 2 - Kirigami.Units.smallSpacing * 3))
                    text: legendItem.modelData.other ? i18n("Other") : legendItem.modelData.name
                    font: Kirigami.Theme.smallFont
                    elide: Text.ElideRight
                }

                HoverHandler { id: legendHover }
                PlasmaComponents3.ToolTip.visible: legendHover.hovered
                PlasmaComponents3.ToolTip.delay: Qt.styleHints.mousePressAndHoldInterval
                PlasmaComponents3.ToolTip.text: modelData.other
                    ? i18n("Other models and usage without a model breakdown") : modelData.name
            }
        }

    }

    function formatShortDate(dayKey) {
        const date = new Date(String(dayKey) + "T00:00:00");
        return Number.isFinite(date.getTime()) ? Qt.formatDate(date, "MMM d") : "";
    }

    function formatTokenCount(value) {
        const n = Number(value);
        if (!Number.isFinite(n) || n <= 0) {
            return "0";
        }
        if (n >= 1_000_000_000) {
            return Number(n / 1_000_000_000).toLocaleString(Qt.locale(), "f", n >= 10_000_000_000 ? 1 : 2) + "B";
        }
        if (n >= 1_000_000) {
            return Number(n / 1_000_000).toLocaleString(Qt.locale(), "f", n >= 10_000_000 ? 1 : 2) + "M";
        }
        if (n >= 1_000) {
            return Number(n / 1_000).toLocaleString(Qt.locale(), "f", n >= 10_000 ? 0 : 1) + "K";
        }
        return Number(n).toLocaleString(Qt.locale(), "f", 0);
    }
}
