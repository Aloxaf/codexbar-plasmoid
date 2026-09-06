import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const RECORD_VERSION = 2;
const LEGACY_RECORD_VERSION = 1;

/**
 * 记录单个 Codex 账号当天的周额度消耗，供账号卡片展示和汇总历史使用。
 */
export function recordCodexSubscriptionValue({
  accountIdentity,
  weeklyRow,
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

  return {
    dayKey,
    windowId: record.window.id,
    windowTitle: record.window.title,
    firstPercentLeft: firstSegment.startPercentLeft,
    lastPercentLeft: lastSegment.endPercentLeft,
    usedPercentPoints,
  };
}

/** 汇总所有已记录账号的每日额度消耗，以本机总费用换算综合周额度估值。 */
export function withCodexSubscriptionValueHistory({
  dailyUsage,
  tokenUsage,
  now = new Date(),
  stateHome = defaultStateHome(),
}) {
  const historyRoot = path.join(stateHome, "codexbar-plasmoid", "codex-usage-history");
  // 历史账号即使已从配置移除也参与汇总，主账号选择不影响统计口径。
  const accountDirectories = fs.existsSync(historyRoot)
    ? fs.readdirSync(historyRoot, { withFileTypes: true })
      .filter(entry => entry.isDirectory() && /^[a-f0-9]{64}$/.test(entry.name))
      .map(entry => path.join(historyRoot, entry.name))
    : [];
  const todayKey = formatLocalDayKey(new Date(now));
  return dailyUsage.map((day) => {
    let estimatedFullQuotaValueUSD = null;
    const usedPercentPoints = accountDirectories.reduce((total, directory) => {
      const record = readExistingRecord(path.join(directory, `${day.dayKey}.json`), day.dayKey);
      return total + (record?.segments.reduce(
        (total, segment) => total + segment.startPercentLeft - segment.endPercentLeft,
        0,
      ) || 0);
    }, 0);
    // 今日 session 费用更新更及时；历史日的全零占位项不代表实际零费用观测。
    const isToday = day.dayKey === todayKey;
    const costUSD = numberOrNull(isToday ? tokenUsage?.sessionCostUSD : day.costUSD);
    const hasCostObservation = isToday
      ? costUSD !== null
      : costUSD > 0 || day.totalTokens > 0 || day.models?.length > 0;
    if (usedPercentPoints > 0 && costUSD !== null && costUSD >= 0 && hasCostObservation) {
      estimatedFullQuotaValueUSD = costUSD / usedPercentPoints * 100;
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
