import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const RECORD_VERSION = 1;

/**
 * Record the main Codex account's first and latest Weekly percentage for the
 * local calendar day, then return the value summary consumed by QML.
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
  const first = existing?.first || {
    recordedAt: recordedAt.toISOString(),
    percentLeft,
  };
  const record = {
    version: RECORD_VERSION,
    provider: "codex",
    dayKey,
    window: {
      id: String(weeklyRow.id || "secondary"),
      title: String(weeklyRow.title || "Weekly"),
    },
    first,
    last: {
      recordedAt: recordedAt.toISOString(),
      percentLeft,
    },
  };
  atomicWriteJson(filePath, record);

  const usedPercentPoints = Number(first.percentLeft) - percentLeft;
  const apiValueUSD = numberOrNull(tokenUsage?.sessionCostUSD);
  const estimatedFullQuotaValueUSD = usedPercentPoints > 0 && apiValueUSD !== null
    ? apiValueUSD / usedPercentPoints * 100
    : null;

  return {
    dayKey,
    windowId: record.window.id,
    windowTitle: record.window.title,
    firstPercentLeft: Number(first.percentLeft),
    lastPercentLeft: percentLeft,
    usedPercentPoints,
    apiValueUSD,
    estimatedFullQuotaValueUSD,
    currencyCode: tokenUsage?.currencyCode || "USD",
  };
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
  if (
    record?.version !== RECORD_VERSION
    || record?.dayKey !== dayKey
    || numberOrNull(record?.first?.percentLeft) === null
  ) {
    throw new Error(`Invalid Codex usage history record: ${filePath}`);
  }
  return record;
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
