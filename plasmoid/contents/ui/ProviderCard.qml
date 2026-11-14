import QtQuick
import QtQuick.Layouts
import QtQuick.Controls as QtControls
import org.kde.kirigami as Kirigami
import org.kde.plasma.components 3.0 as PlasmaComponents3

PlasmaComponents3.Frame {
    id: card

    property var entry
    property string providerName: ""
    property url providerSiteUrl: ""
    property color accentColor: Kirigami.Theme.highlightColor
    property bool showCredits: true
    property bool showHistory: true
    property bool showDefaultAccountAction: false
    property bool defaultAccount: false

    // 汇总近 30 天模型用量，低于总量 1% 的模型合并为 Other。
    readonly property var topModels: {
        const totals = new Map();
        for (const day of (entry && entry.dailyUsage ? entry.dailyUsage : [])) {
            for (const model of day.models) {
                if (model.totalTokens > 0) {
                    totals.set(model.name, (totals.get(model.name) || 0) + model.totalTokens);
                }
            }
        }
        const models = Array.from(totals, ([name, tokens]) => ({ name, tokens }))
            .sort((a, b) => b.tokens - a.tokens);
        const total = models.reduce((sum, model) => sum + model.tokens, 0);
        const top = models.filter(model => model.tokens >= total * 0.01);
        const otherTokens = models.filter(model => model.tokens < total * 0.01)
            .reduce((sum, model) => sum + model.tokens, 0);
        if (otherTokens > 0) {
            top.push({ name: i18n("Other"), tokens: otherTokens, other: true });
        }
        return top;
    }
    readonly property real topModelsTotal: topModels.reduce((sum, model) => sum + model.tokens, 0)
    readonly property var colorModelNames: topModels.filter(model => !model.other).map(model => model.name).sort()
    // 在卡片作用域统一配色，再传给动态加载的历史图。
    readonly property var topModelColors: topModels.map(function(model) {
        if (model.other) return Qt.tint(Kirigami.Theme.backgroundColor,
            Qt.rgba(Kirigami.Theme.textColor.r, Kirigami.Theme.textColor.g, Kirigami.Theme.textColor.b, 0.45));
        return Qt.hsla((card.accentColor.hslHue + card.colorModelNames.indexOf(model.name) * 0.19) % 1,
            card.accentColor.hslSaturation, card.accentColor.hslLightness, 1);
    })

    signal siteRequested()
    signal defaultAccountRequested()

    // 色条和图例共用提示排版，与历史图保持一致。
    component ModelUsageToolTip: PlasmaComponents3.ToolTip {
        required property var model
        delay: 150
        text: i18n("%1 · %2 tokens", model.name,
            card.tokenText(model.tokens))
        contentItem: ColumnLayout {
            spacing: Kirigami.Units.smallSpacing
            Kirigami.Theme.colorSet: Kirigami.Theme.Tooltip
            Kirigami.Theme.inherit: false

            PlasmaComponents3.Label {
                text: model.name
                font.pointSize: Kirigami.Theme.smallFont.pointSize
                font.weight: Font.DemiBold
            }
            PlasmaComponents3.Label {
                text: i18n("Last 30 days")
                font: Kirigami.Theme.smallFont
                opacity: 0.7
                Layout.bottomMargin: Kirigami.Units.smallSpacing
            }
            RowLayout {
                Layout.fillWidth: true
                spacing: Kirigami.Units.largeSpacing * 2
                PlasmaComponents3.Label {
                    Layout.fillWidth: true
                    text: i18n("Tokens")
                    font: Kirigami.Theme.smallFont
                    opacity: 0.7
                }
                PlasmaComponents3.Label {
                    text: card.tokenText(model.tokens)
                    font.pointSize: Kirigami.Theme.smallFont.pointSize
                    font.weight: Font.DemiBold
                }
            }
        }
    }

    padding: 0

    // Collapse to a compact error notice when the entry has an error and no
    // usage data to render (e.g. an expired OpenCode Go session in a
    // secondary browser profile). Keeps the dashboard readable when several
    // accounts of the same provider surface failures.
    readonly property bool isErrorOnly: !!(
        entry && entry.error
        && (!entry.rows || entry.rows.length === 0)
        && !showBalanceSummary()
    )
    opacity: isErrorOnly ? 0.72 : 1.0

    background: Rectangle {
        color: "transparent"
        border.width: 0
    }

    // contentItem so Frame/Control reports a real implicitHeight for ListView
    // content-sizing (children alone are ignored by Control's size calculation).
    contentItem: ColumnLayout {
        id: contentLayout
        spacing: Kirigami.Units.largeSpacing

        RowLayout {
            Layout.fillWidth: true
            spacing: Kirigami.Units.smallSpacing

            Kirigami.Icon {
                id: providerIcon
                Layout.preferredWidth: Kirigami.Units.iconSizes.smallMedium
                Layout.preferredHeight: Kirigami.Units.iconSizes.smallMedium
                source: {
                    const id = String(card.entry ? card.entry.provider : "").toLowerCase().replace(/[-_]/g, "");
                    const known = ["abacus", "alibaba", "amp", "antigravity", "augment", "bedrock", "claude", "codebuff", "codex", "commandcode", "copilot", "crof", "cursor", "deepgram", "deepseek", "demo", "devin", "doubao", "elevenlabs", "factory", "gemini", "grok", "groq", "jetbrains", "kilo", "kimi", "kiro", "llmproxy", "manus", "mimo", "minimax", "mistral", "ollama", "opencode", "opencodego", "openrouter", "perplexity", "stepfun", "synthetic", "t3chat", "venice", "vertexai", "warp", "windsurf", "zai"];
                    if (known.includes(id)) {
                        return Qt.resolvedUrl("../images/ProviderIcon-" + id + ".svg");
                    }
                    return Qt.resolvedUrl("../images/ProviderIcon-codex.svg");
                }
                isMask: true
                color: card.accentColor

                MouseArea {
                    id: providerIconMouseArea
                    anchors.fill: parent
                    enabled: String(card.providerSiteUrl).length > 0
                    hoverEnabled: enabled
                    cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                    onClicked: card.siteRequested()

                    QtControls.ToolTip {
                        visible: providerIconMouseArea.containsMouse
                        text: i18n("Open %1 website", card.providerName)
                    }
                }
            }

            ColumnLayout {
                Layout.fillWidth: true
                spacing: 0

                RowLayout {
                    Layout.fillWidth: true
                    spacing: Kirigami.Units.smallSpacing

                    PlasmaComponents3.Label {
                        Layout.maximumWidth: Math.max(
                            0,
                            parent.width
                                - (defaultAccountButton.visible
                                    ? defaultAccountButton.implicitWidth + parent.spacing
                                    : 0)
                        )
                        text: card.providerName
                        font.bold: true
                        font.pointSize: Kirigami.Theme.defaultFont.pointSize + 1
                        elide: Text.ElideRight
                    }

                    QtControls.ToolButton {
                        id: defaultAccountButton

                        visible: card.showDefaultAccountAction
                        enabled: !card.defaultAccount
                        hoverEnabled: true
                        focusPolicy: Qt.StrongFocus
                        leftPadding: Kirigami.Units.smallSpacing
                        rightPadding: Kirigami.Units.smallSpacing
                        topPadding: 0
                        bottomPadding: 0
                        text: card.defaultAccount ? i18n("Default") : i18n("Set default")
                        onClicked: card.defaultAccountRequested()

                        background: Rectangle {
                            radius: Kirigami.Units.smallSpacing
                            color: defaultAccountButton.hovered || defaultAccountButton.activeFocus
                                ? Qt.rgba(
                                    Kirigami.Theme.textColor.r,
                                    Kirigami.Theme.textColor.g,
                                    Kirigami.Theme.textColor.b,
                                    0.1
                                )
                                : "transparent"
                        }

                        contentItem: PlasmaComponents3.Label {
                            text: defaultAccountButton.text
                            font.pixelSize: Kirigami.Theme.smallFont.pixelSize
                            font.bold: card.defaultAccount
                            color: card.defaultAccount
                                ? card.accentColor
                                : Kirigami.Theme.disabledTextColor
                            horizontalAlignment: Text.AlignHCenter
                            verticalAlignment: Text.AlignVCenter
                        }

                        QtControls.ToolTip {
                            visible: defaultAccountButton.hovered && !card.defaultAccount
                            text: i18n("Use this account for shared Codex totals")
                        }
                    }

                    Item {
                        Layout.fillWidth: true
                    }
                }

                PlasmaComponents3.Label {
                    Layout.fillWidth: true
                    text: subtitle()
                    color: Kirigami.Theme.disabledTextColor
                    font: Kirigami.Theme.smallFont
                    elide: Text.ElideRight
                    visible: text.length > 0
                }
            }

            StatusBadge {
                status: card.entry ? card.entry.status : null
            }

            PlasmaComponents3.ToolButton {
                id: infoButton
                visible: card.footerInfo().length > 0
                icon.name: "help-about"
                icon.width: Kirigami.Units.iconSizes.small
                icon.height: Kirigami.Units.iconSizes.small
                text: i18n("Provider details")
                display: QtControls.AbstractButton.IconOnly
                Accessible.description: card.footerInfo()
                PlasmaComponents3.ToolTip.text: card.footerInfo()
                PlasmaComponents3.ToolTip.visible: hovered || activeFocus
                PlasmaComponents3.ToolTip.delay: Qt.styleHints.mousePressAndHoldInterval
            }
        }

        Repeater {
            visible: !card.isErrorOnly
            model: card.entry && card.entry.rows ? card.entry.rows : []

            UsageBarRow {
                required property var modelData
                Layout.fillWidth: true
                title: modelData.title
                percentLeft: modelData.percentLeft
                resetsAt: modelData.resetsAt || ""
                accentColor: card.accentColor
            }
        }

        UsageBarRow {
            Layout.fillWidth: true
            visible: !card.isErrorOnly && card.entry && card.entry.codeReviewRemainingPercent !== null
            title: i18n("Code review")
            percentLeft: card.entry ? card.entry.codeReviewRemainingPercent : null
            accentColor: card.accentColor
        }

        RowLayout {
            Layout.fillWidth: true
            Layout.topMargin: Kirigami.Units.smallSpacing
            Layout.bottomMargin: Kirigami.Units.smallSpacing
            visible: !card.isErrorOnly && card.showBalanceSummary()
            spacing: Kirigami.Units.largeSpacing

            Rectangle {
                Layout.preferredWidth: Kirigami.Units.iconSizes.small
                Layout.preferredHeight: parent.height
                Layout.minimumHeight: Kirigami.Units.gridUnit * 2.4
                radius: width / 2
                color: card.accentColor
            }

            ColumnLayout {
                Layout.fillWidth: true
                spacing: 0

                PlasmaComponents3.Label {
                    Layout.fillWidth: true
                    text: card.primarySummaryLabel()
                    color: Kirigami.Theme.disabledTextColor
                    font: Kirigami.Theme.smallFont
                    elide: Text.ElideRight
                }

                PlasmaComponents3.Label {
                    Layout.fillWidth: true
                    text: card.primarySummaryValue()
                    font.bold: true
                    font.pointSize: Kirigami.Theme.defaultFont.pointSize + 2
                    elide: Text.ElideRight
                }
            }

            ColumnLayout {
                Layout.fillWidth: true
                visible: card.secondarySummaryValue().length > 0
                spacing: 0

                PlasmaComponents3.Label {
                    Layout.fillWidth: true
                    text: card.secondarySummaryLabel()
                    color: Kirigami.Theme.disabledTextColor
                    font: Kirigami.Theme.smallFont
                    elide: Text.ElideRight
                    horizontalAlignment: Text.AlignRight
                }

                PlasmaComponents3.Label {
                    Layout.fillWidth: true
                    text: card.secondarySummaryValue()
                    font: Kirigami.Theme.smallFont
                    elide: Text.ElideRight
                    horizontalAlignment: Text.AlignRight
                }
            }
        }

        ColumnLayout {
            id: accountSection
            Layout.fillWidth: true
            visible: !card.isErrorOnly && (
                card.showCredits && card.entry && card.entry.creditsRemaining !== null && !card.showBalanceSummary()
                || card.showLimitResetCredits()
            )
            spacing: Kirigami.Units.smallSpacing

            Kirigami.Separator {
                Layout.fillWidth: true
                opacity: 0.35
            }

            PlasmaComponents3.Label {
                Layout.fillWidth: true
                text: i18n("Account")
                font.pointSize: Kirigami.Theme.smallFont.pointSize
                font.weight: Font.DemiBold
            }

            GridLayout {
                id: accountGrid

                Layout.fillWidth: true
                columns: width > Kirigami.Units.gridUnit * 18 ? 2 : 1
                rowSpacing: Kirigami.Units.smallSpacing
                columnSpacing: Kirigami.Units.largeSpacing

                MetricLine {
                    Layout.fillWidth: true
                    Layout.preferredWidth: (accountGrid.width - accountGrid.columnSpacing * (accountGrid.columns - 1)) / accountGrid.columns
                    visible: card.showCredits && card.entry && card.entry.creditsRemaining !== null && !card.showBalanceSummary()
                    titleWidth: Kirigami.Units.gridUnit * 3.5
                    title: i18n("Credits")
                    value: card.entry ? Number(card.entry.creditsRemaining).toLocaleString(Qt.locale(), "f", 2) : "—"
                }

                MetricLine {
                    Layout.fillWidth: true
                    Layout.preferredWidth: (accountGrid.width - accountGrid.columnSpacing * (accountGrid.columns - 1)) / accountGrid.columns
                    visible: card.showLimitResetCredits()
                    titleWidth: Kirigami.Units.gridUnit * 3.5
                    title: i18n("Resets")
                    value: card.limitResetSummaryValue()
                }
            }
        }

        ColumnLayout {
            Layout.fillWidth: true
            visible: !card.isErrorOnly && !!(card.entry && (
                card.entry.tokenUsage || card.entry.subscriptionValue
            ))
            spacing: Kirigami.Units.smallSpacing

            Kirigami.Separator {
                Layout.fillWidth: true
                visible: !accountSection.visible
                opacity: 0.35
            }

            PlasmaComponents3.Label {
                Layout.fillWidth: true
                text: card.entry && card.entry.provider === "codex"
                    ? (card.entry.tokenUsage ? i18n("Cost · All accounts") : i18n("Usage"))
                    : card.entry && card.entry.provider === "antigravity"
                        ? (card.entry.tokenUsage ? i18n("API estimate · Local history") : i18n("Usage"))
                        : i18n("Cost")
                font.pointSize: Kirigami.Theme.smallFont.pointSize
                font.weight: Font.DemiBold
            }

            GridLayout {
                id: costGrid

                Layout.fillWidth: true
                columns: width > Kirigami.Units.gridUnit * 18 ? 2 : 1
                rowSpacing: Kirigami.Units.smallSpacing
                columnSpacing: Kirigami.Units.largeSpacing

                MetricLine {
                    Layout.fillWidth: true
                    Layout.preferredWidth: (costGrid.width - costGrid.columnSpacing * (costGrid.columns - 1)) / costGrid.columns
                    visible: card.entry && card.entry.tokenUsage
                    titleWidth: Kirigami.Units.gridUnit * 3.5
                    title: card.entry && card.entry.tokenUsage ? card.entry.tokenUsage.sessionLabel : i18n("Today")
                    value: costAndTokens("session")
                }

                MetricLine {
                    Layout.fillWidth: true
                    Layout.preferredWidth: (costGrid.width - costGrid.columnSpacing * (costGrid.columns - 1)) / costGrid.columns
                    visible: card.entry && card.entry.tokenUsage
                    titleWidth: Kirigami.Units.gridUnit * 3.5
                    title: card.entry && card.entry.tokenUsage ? card.entry.tokenUsage.last30DaysLabel : i18n("30d")
                    value: costAndTokens("last30")
                }

                MetricLine {
                    Layout.fillWidth: true
                    Layout.preferredWidth: (costGrid.width - costGrid.columnSpacing * (costGrid.columns - 1)) / costGrid.columns
                    visible: !!(card.entry && card.entry.subscriptionValue)
                    titleWidth: Kirigami.Units.gridUnit * 3.5
                    title: i18n("Used")
                    value: card.subscriptionPercentText()
                    description: i18n("Weekly quota consumed today, based on observed changes in the remaining allowance.")
                }

            }
        }

        Loader {
            id: historyLoader

            Layout.fillWidth: true
            // Collapse fully when inactive so content height tracks real cards.
            Layout.preferredHeight: active ? Kirigami.Units.gridUnit * 5 + (item ? item.legendHeight : 0) : 0
            active: !card.isErrorOnly
                && card.showHistory
                && card.entry
                && card.entry.dailyUsage
                && card.entry.dailyUsage.length > 0
            visible: active

            sourceComponent: Component {
                ColumnLayout {
                    readonly property real legendHeight: historyChart.legendHeight
                    spacing: Kirigami.Units.smallSpacing

                    RowLayout {
                        Layout.fillWidth: true

                        PlasmaComponents3.Label {
                            Layout.fillWidth: true
                            text: card.entry && card.entry.provider === "antigravity"
                                ? (card.entry.tokenUsage && card.entry.tokenUsage.partialHistory
                                    ? i18n("Recent usage · Partial history") : i18n("Recent usage · Local"))
                                : card.entry && card.entry.provider === "codex"
                                    ? i18n("Recent usage · All accounts") : i18n("Recent usage")
                            font.pointSize: Kirigami.Theme.smallFont.pointSize
                            font.weight: Font.DemiBold
                        }

                        PlasmaComponents3.Label {
                            text: historyChart.unitLabel
                            font: Kirigami.Theme.smallFont
                            opacity: 0.65
                        }
                    }

                    HistoryChart {
                        id: historyChart
                        Layout.fillWidth: true
                        Layout.fillHeight: true
                        points: card.entry && card.entry.dailyUsage ? card.entry.dailyUsage : []
                        accentColor: card.accentColor
                        colorModelNames: card.colorModelNames
                        estimatedCosts: card.entry && card.entry.provider === "antigravity"
                    }
                }
            }
        }

        ColumnLayout {
            Layout.fillWidth: true
            visible: !card.isErrorOnly && card.showHistory && card.topModels.length > 0
            spacing: Kirigami.Units.smallSpacing

            RowLayout {
                Layout.fillWidth: true

                PlasmaComponents3.Label {
                    Layout.fillWidth: true
                    text: i18n("Top models")
                    font.pointSize: Kirigami.Theme.smallFont.pointSize
                    font.weight: Font.DemiBold
                }

                PlasmaComponents3.Label {
                    text: i18n("30d · tokens")
                    font: Kirigami.Theme.smallFont
                    opacity: 0.65
                }
            }

            Row {
                Layout.fillWidth: true
                Layout.preferredHeight: Kirigami.Units.smallSpacing * 3

                Repeater {
                    model: card.topModels

                    Rectangle {
                        id: modelSegment
                        required property var modelData
                        required property int index
                        width: parent.width * modelData.tokens / card.topModelsTotal
                        height: parent.height
                        color: card.topModelColors[index]
                        opacity: segmentHover.hovered ? 1 : 0.8
                        Behavior on opacity {
                            NumberAnimation { duration: Kirigami.Units.shortDuration }
                        }

                        HoverHandler {
                            id: segmentHover
                        }

                        ModelUsageToolTip {
                            model: modelSegment.modelData
                            visible: segmentHover.hovered
                        }
                    }
                }
            }

            Repeater {
                model: card.topModels.filter(model => !model.other).slice(0, 3)

                RowLayout {
                    id: modelLegendRow
                    required property var modelData
                    required property int index
                    Layout.fillWidth: true
                    spacing: Kirigami.Units.smallSpacing

                    Rectangle {
                        Layout.preferredWidth: Kirigami.Units.smallSpacing * 2
                        Layout.preferredHeight: Kirigami.Units.smallSpacing * 2
                        radius: Kirigami.Units.smallSpacing / 2
                        color: card.topModelColors[index]
                    }

                    PlasmaComponents3.Label {
                        Layout.fillWidth: true
                        Layout.minimumWidth: 0
                        text: modelData.name
                        font: Kirigami.Theme.smallFont
                        elide: Text.ElideRight
                    }

                    PlasmaComponents3.Label {
                        Layout.minimumWidth: implicitWidth
                        text: card.tokenText(modelData.tokens)
                        font: Kirigami.Theme.smallFont
                    }

                    HoverHandler {
                        id: modelHover
                    }

                    ModelUsageToolTip {
                        model: modelLegendRow.modelData
                        visible: modelHover.hovered
                    }
                }
            }
        }

        RowLayout {
            Layout.fillWidth: true
            Layout.topMargin: card.isErrorOnly ? 0 : Kirigami.Units.smallSpacing
            spacing: Kirigami.Units.smallSpacing
            visible: card.entry && card.entry.error

            Kirigami.Icon {
                Layout.preferredWidth: Kirigami.Units.iconSizes.small
                Layout.preferredHeight: Kirigami.Units.iconSizes.small
                source: "dialog-warning"
                color: Kirigami.Theme.negativeTextColor
                visible: card.isErrorOnly
            }

            PlasmaComponents3.Label {
                Layout.fillWidth: true
                text: card.entry && card.entry.error ? (card.entry.error.message || card.entry.error.description || JSON.stringify(card.entry.error)) : ""
                color: Kirigami.Theme.negativeTextColor
                font: card.isErrorOnly ? Kirigami.Theme.defaultFont : Kirigami.Theme.smallFont
                wrapMode: Text.Wrap
                maximumLineCount: card.isErrorOnly ? -1 : 3
                elide: Text.ElideRight
            }
        }

    }

    function subtitle() {
        if (!entry) {
            return "";
        }
        const parts = [];
        if (entry.account) {
            parts.push(entry.account);
        }
        if (entry.organization) {
            parts.push(entry.organization);
        }
        if (entry.plan) {
            parts.push(entry.plan.indexOf("Plan:") === 0 ? entry.plan : i18n("Plan: %1", entry.plan));
        }
        return parts.join(" · ");
    }

    function footerInfo() {
        if (!entry) {
            return "";
        }
        const parts = [];
        if (entry.source) {
            parts.push(i18n("Source: %1", entry.source));
        }
        if (entry.version) {
            parts.push(i18n("Version: %1", entry.version));
        }
        return parts.join(" · ");
    }

    function money(value, code) {
        if (!Number.isFinite(Number(value))) {
            return "—";
        }
        return (code || "USD") + " " + Number(value).toLocaleString(Qt.locale(), "f", 2);
    }

    function tokenText(value) {
        const tokens = Number(value);
        if (!Number.isFinite(tokens)) {
            return "";
        }
        if (tokens >= 1_000_000_000) {
            return Number(tokens / 1_000_000_000).toLocaleString(Qt.locale(), "f", tokens >= 10_000_000_000 ? 1 : 2) + "B";
        }
        if (tokens >= 1_000_000) {
            return Number(tokens / 1_000_000).toLocaleString(Qt.locale(), "f", tokens >= 10_000_000 ? 1 : 2) + "M";
        }
        if (tokens >= 1_000) {
            return Number(tokens / 1_000).toLocaleString(Qt.locale(), "f", tokens >= 10_000 ? 0 : 1) + "K";
        }
        return Math.round(tokens).toLocaleString(Qt.locale(), "f", 0);
    }

    function hasUsageRows() {
        return !!(entry && entry.rows && entry.rows.length > 0);
    }

    function showBalanceSummary() {
        return !!(entry && !hasUsageRows() && (entry.creditsRemaining !== null
            || (entry.provider !== "antigravity" && entry.tokenUsage)));
    }

    function primarySummaryLabel() {
        if (!entry) {
            return "";
        }
        if (entry.creditsRemaining !== null) {
            return i18n("Balance");
        }
        return entry.tokenUsage ? entry.tokenUsage.sessionLabel : "";
    }

    function primarySummaryValue() {
        if (!entry) {
            return "—";
        }
        if (entry.creditsRemaining !== null) {
            return money(entry.creditsRemaining, entry.tokenUsage ? entry.tokenUsage.currencyCode : "USD");
        }
        return entry.tokenUsage ? money(entry.tokenUsage.sessionCostUSD, entry.tokenUsage.currencyCode) : "—";
    }

    function secondarySummaryLabel() {
        if (!entry || !entry.tokenUsage) {
            return "";
        }
        return entry.creditsRemaining !== null ? entry.tokenUsage.sessionLabel : entry.tokenUsage.last30DaysLabel;
    }

    function secondarySummaryValue() {
        if (!entry || !entry.tokenUsage) {
            return "";
        }
        const cost = entry.creditsRemaining !== null ? entry.tokenUsage.sessionCostUSD : entry.tokenUsage.last30DaysCostUSD;
        const tokens = entry.creditsRemaining !== null ? entry.tokenUsage.sessionTokens : entry.tokenUsage.last30DaysTokens;
        const tokenPart = tokenText(tokens);
        return money(cost, entry.tokenUsage.currencyCode) + (tokenPart.length > 0 ? " · " + tokenPart : "");
    }

    function costAndTokens(kind) {
        if (!entry || !entry.tokenUsage) {
            return "—";
        }
        const token = entry.tokenUsage;
        const cost = kind === "session" ? token.sessionCostUSD : token.last30DaysCostUSD;
        const tokens = kind === "session" ? token.sessionTokens : token.last30DaysTokens;
        if (entry.provider === "antigravity") {
            const estimate = cost === null ? "" : (token.partialEstimate ? "≥ " : "") + money(cost, token.currencyCode);
            return [estimate, tokens === null ? "" : tokenText(tokens)].filter(Boolean).join(" · ") || "—";
        }
        const tokenPart = tokenText(tokens);
        return money(cost, token.currencyCode) + (tokenPart.length > 0 ? " · " + tokenPart : "");
    }

    function subscriptionPercentText() {
        const value = Number(entry && entry.subscriptionValue
            ? entry.subscriptionValue.usedPercentPoints
            : NaN);
        if (!Number.isFinite(value)) {
            return "—";
        }
        const digits = Math.abs(value - Math.round(value)) < 0.05 ? 0 : 1;
        return Number(value).toLocaleString(Qt.locale(), "f", digits) + "%";
    }

    function showLimitResetCredits() {
        return !!(entry && entry.limitResetCredits && Number.isFinite(Number(entry.limitResetCredits.availableCount)));
    }

    function limitResetCreditsValue() {
        if (!showLimitResetCredits()) {
            return "";
        }
        const count = Math.max(0, Math.round(Number(entry.limitResetCredits.availableCount)));
        return i18np("%1 available", "%1 available", count);
    }

    function limitResetSummaryValue() {
        const available = limitResetCreditsValue();
        const expires = limitResetExpiresValue();
        return expires.length > 0
            ? available + " · " + expires
            : available;
    }

    function limitResetExpiresValue() {
        if (!showLimitResetCredits()) {
            return "";
        }
        const expiresAt = entry.limitResetCredits.nextExpiresAt;
        if (!expiresAt) {
            return "";
        }
        const date = new Date(expiresAt);
        if (!Number.isFinite(date.getTime())) {
            return "";
        }
        const diffMs = date.getTime() - Date.now();
        if (diffMs <= 0) {
            return i18n("soon");
        }
        const totalMinutes = Math.floor(diffMs / 60000);
        const days = Math.floor(totalMinutes / (60 * 24));
        const hours = Math.floor((totalMinutes % (60 * 24)) / 60);
        if (days > 0) {
            return i18n("%1d %2h", days, hours);
        }
        if (hours > 0) {
            const minutes = totalMinutes % 60;
            return i18n("%1h %2m", hours, minutes);
        }
        return i18n("%1m", Math.max(1, totalMinutes));
    }
}
