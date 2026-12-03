import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const RECORD_VERSION = 2;
const LEGACY_RECORD_VERSION = 1;
const RESETS_AT_TOLERANCE_MS = 60_000;

/**
 * 记录单个账号、单个额度桶当天的周额度消耗。
 */
export function recordSubscriptionValue({
  provider = "codex",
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
  const identity = provider === "codex" ? account.toLowerCase()
    : JSON.stringify([account.toLowerCase(), weeklyRow.id]);
  const accountHash = crypto.createHash("sha256").update(identity).digest("hex");
  const filePath = path.join(historyDirectory(stateHome, provider), accountHash, `${dayKey}.json`);
  const existing = readExistingRecord(filePath, dayKey);
  const segments = existing?.segments || [];
  if (provider === "antigravity") {
    appendAntigravityPercentage(segments, percentLeft, normalizeResetsAt(weeklyRow?.resetsAt));
  } else {
    appendPercentage(segments, percentLeft);
  }
  const record = {
    version: RECORD_VERSION,
    provider,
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
export function withSubscriptionValueHistory({
  provider = "codex",
  dailyUsage,
  tokenUsage,
  now = new Date(),
  stateHome = defaultStateHome(),
}) {
  const historyRoot = historyDirectory(stateHome, provider);
  // 历史账号即使已从配置移除也参与汇总，主账号选择不影响统计口径。
  const accountDirectories = fs.existsSync(historyRoot)
    ? fs.readdirSync(historyRoot, { withFileTypes: true })
      .filter(entry => entry.isDirectory() && /^[a-f0-9]{64}$/.test(entry.name))
      .map(entry => path.join(historyRoot, entry.name))
    : [];
  const todayKey = formatLocalDayKey(new Date(now));
  return dailyUsage.map((day) => {
    let estimatedFullQuotaValueUSD = null;
    const usageByWindow = new Map();
    for (const directory of accountDirectories) {
      const record = readExistingRecord(path.join(directory, `${day.dayKey}.json`), day.dayKey);
      if (!record) continue;
      const windowId = provider === "codex" ? "secondary" : record.windowId;
      const used = record.segments.reduce(
        (total, segment) => total + segment.startPercentLeft - segment.endPercentLeft,
        0,
      );
      usageByWindow.set(windowId, (usageByWindow.get(windowId) ?? 0) + used);
    }
    if (provider === "antigravity") {
      return { ...day, ...antigravityWeeklyEstimate(day, usageByWindow) };
    }
    const usedPercentPoints = usageByWindow.get("secondary") ?? 0;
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

function antigravityWeeklyEstimate(day, usageByWindow) {
  const costByWindow = new Map();
  let partialWeeklyEstimate = day.partialEstimate === true;
  for (const model of day.models ?? []) {
    const name = model.name.toLowerCase();
    const windowId = /^gemini-.*\bargon\b/.test(name) ? "gemini-argon-wtu-weekly"
      : name.startsWith("gemini-") ? "gemini-weekly"
      : /^(claude|gpt|o[134])-/.test(name) ? "claude-gpt-weekly" : null;
    const cost = numberOrNull(model.costUSD);
    if (!windowId || cost === null || cost < 0) {
      partialWeeklyEstimate = true;
      continue;
    }
    costByWindow.set(windowId, (costByWindow.get(windowId) ?? 0) + cost);
  }
  const weeklyEstimates = [];
  for (const windowId of ["gemini-weekly", "claude-gpt-weekly", "gemini-argon-wtu-weekly"]) {
    const used = usageByWindow.get(windowId);
    const cost = costByWindow.get(windowId);
    if (!(used > 0) || cost === undefined) {
      partialWeeklyEstimate = true;
      continue;
    }
    weeklyEstimates.push({ windowId, valueUSD: cost / used * 100 });
  }
  return {
    estimatedFullQuotaValueUSD: weeklyEstimates.length
      ? weeklyEstimates.reduce((total, estimate) => total + estimate.valueUSD, 0) : null,
    partialWeeklyEstimate,
    weeklyEstimates,
  };
}

function defaultStateHome() {
  return clean(process.env.XDG_STATE_HOME) || path.join(os.homedir(), ".local", "state");
}

function historyDirectory(stateHome, provider) {
  return path.join(stateHome, "codexbar-plasmoid", `${provider}-usage-history`);
}

function readExistingRecord(filePath, dayKey) {
  if (!fs.existsSync(filePath)) {
    return null;
  }
  const record = JSON.parse(fs.readFileSync(filePath, "utf8"));
  if (record?.dayKey !== dayKey) {
    throw new Error(`Invalid usage history record: ${filePath}`);
  }

  if (record.version === LEGACY_RECORD_VERSION) {
    const firstPercentLeft = numberOrNull(record.first?.percentLeft);
    const lastPercentLeft = numberOrNull(record.last?.percentLeft);
    if (firstPercentLeft === null || lastPercentLeft === null) {
      throw new Error(`Invalid usage history record: ${filePath}`);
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
    throw new Error(`Invalid usage history record: ${filePath}`);
  }
  return {
    windowId: record.window?.id,
    segments: record.segments.map((segment) => {
      const resetsAt = normalizeResetsAt(segment.resetsAt);
      return {
        startPercentLeft: Number(segment.startPercentLeft),
        endPercentLeft: Number(segment.endPercentLeft),
        ...(resetsAt ? { resetsAt } : {}),
      };
    }),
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

// Antigravity 同一个固定 resetsAt 周期内可能出现预扣退回/最终一致回弹，
// 仅在 resetsAt 推进到新周期（或缺少 resetsAt 且剩余百分比回升）时开启新段。
function appendAntigravityPercentage(segments, percentLeft, resetsAt) {
  const current = segments[segments.length - 1];
  if (!current) {
    segments.push(makeSegment(percentLeft, resetsAt));
    return;
  }
  if (current.resetsAt && resetsAt) {
    if (sameResetCycle(current.resetsAt, resetsAt)) {
      if (percentLeft > current.startPercentLeft) {
        current.startPercentLeft = percentLeft;
      }
      current.endPercentLeft = percentLeft;
      return;
    }
    segments.push(makeSegment(percentLeft, resetsAt));
    return;
  }
  if (percentLeft > current.endPercentLeft) {
    segments.push(makeSegment(percentLeft, resetsAt));
    return;
  }
  if (!current.resetsAt && resetsAt) {
    current.resetsAt = resetsAt;
  }
  current.endPercentLeft = percentLeft;
}

function makeSegment(percentLeft, resetsAt) {
  return resetsAt
    ? { startPercentLeft: percentLeft, endPercentLeft: percentLeft, resetsAt }
    : { startPercentLeft: percentLeft, endPercentLeft: percentLeft };
}

function normalizeResetsAt(value) {
  const text = clean(value);
  if (!text) {
    return null;
  }
  const ms = Date.parse(text);
  return Number.isFinite(ms) ? new Date(ms).toISOString() : null;
}

function sameResetCycle(first, second) {
  if (!first || !second) {
    return false;
  }
  return Math.abs(Date.parse(first) - Date.parse(second)) <= RESETS_AT_TOLERANCE_MS;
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
