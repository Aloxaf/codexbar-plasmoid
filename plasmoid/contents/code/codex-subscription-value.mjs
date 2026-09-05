import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const RECORD_VERSION = 2;
const LEGACY_RECORD_VERSION = 1;

/**
 * Record the main Codex account's decreasing Weekly percentage segments for
 * the local calendar day, then return the value summary consumed by QML.
 */
export function recordCodexSubscriptionValue({
  accountIdentity,
  weeklyRow,
  tokenUsage,
  now = new Date(),
  stateHome = defaultStateHome(),
}) {
  const account = clean(accountIdentity);
  const percentLeft = numberOrNull(weeklyRow?.percentLeft);
  if (!account || percentLeft === null) {
    return null;
  }

  const recordedAt = new Date(now);
  if (!Number.isFinite(recordedAt.getTime())) {
    throw new TypeError("Subscription value sample time must be a valid date");
  }

  const dayKey = formatLocalDayKey(recordedAt);
  const filePath = historyPath(stateHome, account, dayKey);
  const existing = readExistingRecord(filePath, dayKey);
  const segments = existing?.segments || [];
  appendPercentage(segments, percentLeft);
  const record = {
    version: RECORD_VERSION,
    provider: "codex",
    dayKey,
    window: {
      id: String(weeklyRow.id || "secondary"),
      title: String(weeklyRow.title || "Weekly"),
    },
    segments,
  };
  atomicWriteJson(filePath, record);

  const firstSegment = segments[0];
  const lastSegment = segments[segments.length - 1];
  const usedPercentPoints = segments.reduce(
    (total, segment) => total + segment.startPercentLeft - segment.endPercentLeft,
    0,
  );
  const apiValueUSD = numberOrNull(tokenUsage?.sessionCostUSD);
  const estimatedFullQuotaValueUSD = usedPercentPoints > 0 && apiValueUSD !== null
    ? apiValueUSD / usedPercentPoints * 100
    : null;

  return {
    dayKey,
    windowId: record.window.id,
    windowTitle: record.window.title,
    firstPercentLeft: firstSegment.startPercentLeft,
    lastPercentLeft: lastSegment.endPercentLeft,
    usedPercentPoints,
    apiValueUSD,
    estimatedFullQuotaValueUSD,
    currencyCode: tokenUsage?.currencyCode || "USD",
  };
}

/** 将已有每日额度观测换算为周额度估值；无观测的日期保留空缺，不补写历史。 */
export function withCodexSubscriptionValueHistory({
  accountIdentity,
  dailyUsage,
  subscriptionValue = null,
  stateHome = defaultStateHome(),
}) {
  const account = clean(accountIdentity);
  return dailyUsage.map((day) => {
    let estimatedFullQuotaValueUSD = null;
    if (day.dayKey === subscriptionValue?.dayKey) {
      // 今日使用卡片的同一份估值，避免 daily 和 session 费用更新时间不同。
      estimatedFullQuotaValueUSD = subscriptionValue.estimatedFullQuotaValueUSD;
    } else if (account) {
      const record = readExistingRecord(historyPath(stateHome, account, day.dayKey), day.dayKey);
      const usedPercentPoints = record?.segments.reduce(
        (total, segment) => total + segment.startPercentLeft - segment.endPercentLeft,
        0,
      ) || 0;
      const costUSD = numberOrNull(day.costUSD);
      // 补齐日期的全零占位项不代表实际观测到零费用。
      const hasCostObservation = costUSD > 0 || day.totalTokens > 0 || day.models?.length > 0;
      if (usedPercentPoints > 0 && costUSD !== null && costUSD >= 0 && hasCostObservation) {
        estimatedFullQuotaValueUSD = costUSD / usedPercentPoints * 100;
      }
    }
    return { ...day, estimatedFullQuotaValueUSD };
  });
}

function defaultStateHome() {
  return clean(process.env.XDG_STATE_HOME) || path.join(os.homedir(), ".local", "state");
}

function historyPath(stateHome, accountIdentity, dayKey) {
  const accountHash = crypto.createHash("sha256")
    .update(accountIdentity.toLowerCase())
    .digest("hex");
  return path.join(
    stateHome,
    "codexbar-plasmoid",
    "codex-usage-history",
    accountHash,
    `${dayKey}.json`,
  );
}

function readExistingRecord(filePath, dayKey) {
  if (!fs.existsSync(filePath)) {
    return null;
  }
  const record = JSON.parse(fs.readFileSync(filePath, "utf8"));
  if (record?.dayKey !== dayKey) {
    throw new Error(`Invalid Codex usage history record: ${filePath}`);
  }

  if (record.version === LEGACY_RECORD_VERSION) {
    const firstPercentLeft = numberOrNull(record.first?.percentLeft);
    const lastPercentLeft = numberOrNull(record.last?.percentLeft);
    if (firstPercentLeft === null || lastPercentLeft === null) {
      throw new Error(`Invalid Codex usage history record: ${filePath}`);
    }
    const segments = [];
    appendPercentage(segments, firstPercentLeft);
    appendPercentage(segments, lastPercentLeft);
    return { segments };
  }

  if (
    record.version !== RECORD_VERSION
    || !Array.isArray(record.segments)
    || record.segments.length === 0
    || record.segments.some((segment) => {
      const start = numberOrNull(segment?.startPercentLeft);
      const end = numberOrNull(segment?.endPercentLeft);
      return start === null || end === null || start < end;
    })
  ) {
    throw new Error(`Invalid Codex usage history record: ${filePath}`);
  }
  return {
    segments: record.segments.map((segment) => ({
      startPercentLeft: Number(segment.startPercentLeft),
      endPercentLeft: Number(segment.endPercentLeft),
    })),
  };
}

function appendPercentage(segments, percentLeft) {
  const current = segments[segments.length - 1];
  if (!current || percentLeft > current.endPercentLeft) {
    segments.push({ startPercentLeft: percentLeft, endPercentLeft: percentLeft });
    return;
  }
  current.endPercentLeft = percentLeft;
}

function atomicWriteJson(filePath, value) {
  const directory = path.dirname(filePath);
  const temporaryPath = `${filePath}.${process.pid}.${Date.now()}.tmp`;
  fs.mkdirSync(directory, { recursive: true, mode: 0o700 });
  try {
    fs.writeFileSync(temporaryPath, `${JSON.stringify(value, null, 2)}\n`, { mode: 0o600 });
    fs.renameSync(temporaryPath, filePath);
  } finally {
    try { fs.unlinkSync(temporaryPath); } catch {}
  }
}

function formatLocalDayKey(date) {
  const year = date.getFullYear();
  const month = String(date.getMonth() + 1).padStart(2, "0");
  const day = String(date.getDate()).padStart(2, "0");
  return `${year}-${month}-${day}`;
}

function clean(value) {
  return typeof value === "string" ? value.trim() : "";
}

function numberOrNull(value) {
  if (value === null || value === undefined || value === "") {
    return null;
  }
  const number = Number(value);
  return Number.isFinite(number) ? number : null;
}
