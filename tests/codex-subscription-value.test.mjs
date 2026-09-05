import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";

import { recordCodexSubscriptionValue, withCodexSubscriptionValueHistory } from "../plasmoid/contents/code/codex-subscription-value.mjs";

function sample(stateHome, accountIdentity, percentLeft, now, sessionCostUSD = 3.21) {
  return recordCodexSubscriptionValue({
    accountIdentity,
    weeklyRow: { id: "secondary", title: "Weekly", percentLeft },
    tokenUsage: { sessionCostUSD, currencyCode: "USD" },
    now,
    stateHome,
  });
}

// 历史曲线按日累计重置前后的消耗，缺少观测时不能拿相邻日期补值。
test("maps recorded daily segments to estimates without filling gaps or crossing accounts", () => {
  const stateHome = fs.mkdtempSync(path.join(os.tmpdir(), "codex-subscription-value-"));
  try {
    [80, 75, 100, 95].forEach((percent, hour) => {
      sample(stateHome, "main@example.com", percent, new Date(2026, 7, 25, 9 + hour));
    });
    sample(stateHome, "main@example.com", 90, new Date(2026, 7, 26, 9));
    sample(stateHome, "main@example.com", 85, new Date(2026, 7, 26, 18));
    sample(stateHome, "main@example.com", 85, new Date(2026, 7, 28, 9));
    const dailyUsage = [
      { dayKey: "2026-08-25", costUSD: 20, totalTokens: 100 },
      { dayKey: "2026-08-26", costUSD: 30 },
      { dayKey: "2026-08-27", costUSD: 40 },
      { dayKey: "2026-08-28", costUSD: 50 },
    ];
    const read = (accountIdentity, days = dailyUsage) => withCodexSubscriptionValueHistory({
      accountIdentity, dailyUsage: days, stateHome,
    });
    assert.deepEqual(read("main@example.com").map(day => day.estimatedFullQuotaValueUSD), [200, 600, null, null]);
    assert.equal(read("main@example.com")[0].totalTokens, 100);
    assert.equal(dailyUsage[0].estimatedFullQuotaValueUSD, undefined);
    assert.deepEqual(read("other@example.com").map(day => day.estimatedFullQuotaValueUSD), [null, null, null, null]);
    for (const costUSD of [null, undefined, "invalid", -1]) {
      assert.equal(read("main@example.com", [{ dayKey: "2026-08-25", costUSD }])[0].estimatedFullQuotaValueUSD, null);
    }
    // 费用日历会补齐全零占位项；额度观测本身不能证明该日费用已成功读取。
    assert.equal(read("main@example.com", [{
      dayKey: "2026-08-25", costUSD: 0, totalTokens: 0, models: [],
    }])[0].estimatedFullQuotaValueUSD, null);
    assert.equal(read("main@example.com", [{
      dayKey: "2026-08-25", costUSD: 0, totalTokens: 100, models: [],
    }])[0].estimatedFullQuotaValueUSD, 0);
    assert.equal(read("main@example.com", [{
      dayKey: "2026-08-25", costUSD: 0, totalTokens: 0, models: [{ name: "test-model", costUSD: 0 }],
    }])[0].estimatedFullQuotaValueUSD, 0);
    const historyRoot = path.join(stateHome, "codexbar-plasmoid", "codex-usage-history");
    assert.equal(fs.readdirSync(historyRoot).length, 1);
    assert.deepEqual(fs.readdirSync(path.join(historyRoot, fs.readdirSync(historyRoot)[0])).sort(), [
      "2026-08-25.json", "2026-08-26.json", "2026-08-28.json",
    ]);
  } finally {
    fs.rmSync(stateHome, { recursive: true, force: true });
  }
});

// 今日曲线必须与 Value 卡片一致，包括卡片因没有消耗而暂无估值的情况。
test("uses the current subscription summary in preference to daily cost", () => {
  const stateHome = fs.mkdtempSync(path.join(os.tmpdir(), "codex-subscription-value-"));
  try {
    sample(stateHome, "main@example.com", 80, new Date(2026, 7, 25, 9));
    const subscriptionValue = sample(stateHome, "main@example.com", 75, new Date(2026, 7, 25, 18), 10);
    const args = {
      accountIdentity: "main@example.com", stateHome,
      dailyUsage: [{ dayKey: "2026-08-25", costUSD: 30 }], subscriptionValue,
    };
    assert.equal(withCodexSubscriptionValueHistory(args)[0].estimatedFullQuotaValueUSD, 200);
    subscriptionValue.estimatedFullQuotaValueUSD = null;
    assert.equal(withCodexSubscriptionValueHistory(args)[0].estimatedFullQuotaValueUSD, null);
  } finally {
    fs.rmSync(stateHome, { recursive: true, force: true });
  }
});

test("keeps one segment while the daily percentage decreases", () => {
  const stateHome = fs.mkdtempSync(path.join(os.tmpdir(), "codex-subscription-value-"));
  try {
    const first = sample(stateHome, "main@example.com", 80, new Date(2026, 7, 25, 9, 0));
    assert.equal(first.dayKey, "2026-08-25");
    assert.equal(first.usedPercentPoints, 0);
    assert.equal(first.estimatedFullQuotaValueUSD, null);

    const latest = sample(stateHome, "main@example.com", 75, new Date(2026, 7, 25, 18, 0));
    assert.equal(latest.firstPercentLeft, 80);
    assert.equal(latest.lastPercentLeft, 75);
    assert.equal(latest.usedPercentPoints, 5);
    assert.equal(latest.estimatedFullQuotaValueUSD, 64.2);

    const historyRoot = path.join(stateHome, "codexbar-plasmoid", "codex-usage-history");
    const accountDirectories = fs.readdirSync(historyRoot);
    assert.equal(accountDirectories.length, 1);
    assert.ok(!accountDirectories[0].includes("main@example.com"));
    const record = JSON.parse(fs.readFileSync(
      path.join(historyRoot, accountDirectories[0], "2026-08-25.json"),
      "utf8",
    ));
    assert.equal(record.version, 2);
    assert.deepEqual(record.segments, [
      { startPercentLeft: 80, endPercentLeft: 75 },
    ]);
  } finally {
    fs.rmSync(stateHome, { recursive: true, force: true });
  }
});

test("starts a new permanent record on each local calendar day", () => {
  const stateHome = fs.mkdtempSync(path.join(os.tmpdir(), "codex-subscription-value-"));
  try {
    sample(stateHome, "main@example.com", 80, new Date(2026, 7, 25, 23, 0));
    const nextDay = sample(stateHome, "main@example.com", 72, new Date(2026, 7, 26, 8, 0));
    assert.equal(nextDay.dayKey, "2026-08-26");
    assert.equal(nextDay.firstPercentLeft, 72);
    assert.equal(nextDay.usedPercentPoints, 0);

    const historyRoot = path.join(stateHome, "codexbar-plasmoid", "codex-usage-history");
    const accountDirectory = path.join(historyRoot, fs.readdirSync(historyRoot)[0]);
    assert.deepEqual(fs.readdirSync(accountDirectory).sort(), [
      "2026-08-25.json",
      "2026-08-26.json",
    ]);
  } finally {
    fs.rmSync(stateHome, { recursive: true, force: true });
  }
});

// 恢复额度后，前一段的消耗不能被新额度抵消。
test("adds usage across recovery segments", () => {
  const stateHome = fs.mkdtempSync(path.join(os.tmpdir(), "codex-subscription-value-"));
  try {
    const percentages = [90, 88, 85, 99];
    percentages.forEach((percentLeft, hour) => {
      sample(stateHome, "main@example.com", percentLeft, new Date(2026, 7, 25, 9 + hour, 0), 9);
    });
    const latest = sample(stateHome, "main@example.com", 95, new Date(2026, 7, 25, 13, 0), 9);

    assert.equal(latest.firstPercentLeft, 90);
    assert.equal(latest.lastPercentLeft, 95);
    assert.equal(latest.usedPercentPoints, 9);
    assert.equal(latest.estimatedFullQuotaValueUSD, 100);

    const historyRoot = path.join(stateHome, "codexbar-plasmoid", "codex-usage-history");
    const accountDirectory = path.join(historyRoot, fs.readdirSync(historyRoot)[0]);
    const record = JSON.parse(fs.readFileSync(
      path.join(accountDirectory, "2026-08-25.json"),
      "utf8",
    ));
    assert.deepEqual(record.segments, [
      { startPercentLeft: 90, endPercentLeft: 85 },
      { startPercentLeft: 99, endPercentLeft: 95 },
    ]);
  } finally {
    fs.rmSync(stateHome, { recursive: true, force: true });
  }
});

// 上游百分比可信，因此任何正增长都代表一次额度恢复。
test("starts a segment for any positive percentage increase", () => {
  const stateHome = fs.mkdtempSync(path.join(os.tmpdir(), "codex-subscription-value-"));
  try {
    sample(stateHome, "main@example.com", 85, new Date(2026, 7, 25, 9, 0));
    const latest = sample(stateHome, "main@example.com", 85.1, new Date(2026, 7, 25, 10, 0));

    assert.equal(latest.usedPercentPoints, 0);
    const historyRoot = path.join(stateHome, "codexbar-plasmoid", "codex-usage-history");
    const accountDirectory = path.join(historyRoot, fs.readdirSync(historyRoot)[0]);
    const record = JSON.parse(fs.readFileSync(
      path.join(accountDirectory, "2026-08-25.json"),
      "utf8",
    ));
    assert.deepEqual(record.segments, [
      { startPercentLeft: 85, endPercentLeft: 85 },
      { startPercentLeft: 85.1, endPercentLeft: 85.1 },
    ]);
  } finally {
    fs.rmSync(stateHome, { recursive: true, force: true });
  }
});

// v1 只保留两个端点；按新规则重放，避免猜测已经丢失的中间采样。
test("migrates version 1 endpoints through the segment rules", () => {
  const stateHome = fs.mkdtempSync(path.join(os.tmpdir(), "codex-subscription-value-"));
  try {
    sample(stateHome, "main@example.com", 10, new Date(2026, 7, 25, 9, 0));
    const historyRoot = path.join(stateHome, "codexbar-plasmoid", "codex-usage-history");
    const accountDirectory = path.join(historyRoot, fs.readdirSync(historyRoot)[0]);
    const recordPath = path.join(accountDirectory, "2026-08-25.json");
    fs.writeFileSync(recordPath, `${JSON.stringify({
      version: 1,
      provider: "codex",
      dayKey: "2026-08-25",
      window: { id: "secondary", title: "Weekly" },
      first: { recordedAt: "2026-08-25T01:00:00.000Z", percentLeft: 10 },
      last: { recordedAt: "2026-08-25T02:00:00.000Z", percentLeft: 90 },
    }, null, 2)}\n`);

    const latest = sample(stateHome, "main@example.com", 85, new Date(2026, 7, 25, 11, 0));
    assert.equal(latest.usedPercentPoints, 5);
    const migrated = JSON.parse(fs.readFileSync(recordPath, "utf8"));
    assert.equal(migrated.version, 2);
    assert.deepEqual(migrated.segments, [
      { startPercentLeft: 10, endPercentLeft: 10 },
      { startPercentLeft: 90, endPercentLeft: 85 },
    ]);

    sample(stateHome, "main@example.com", 80, new Date(2026, 7, 26, 9, 0));
    const decreasingRecordPath = path.join(accountDirectory, "2026-08-26.json");
    fs.writeFileSync(decreasingRecordPath, `${JSON.stringify({
      version: 1,
      provider: "codex",
      dayKey: "2026-08-26",
      window: { id: "secondary", title: "Weekly" },
      first: { recordedAt: "2026-08-26T01:00:00.000Z", percentLeft: 80 },
      last: { recordedAt: "2026-08-26T02:00:00.000Z", percentLeft: 75 },
    }, null, 2)}\n`);

    // 展示旧日期只读取端点，不迁移或重写历史文件。
    const historical = withCodexSubscriptionValueHistory({
      accountIdentity: "main@example.com",
      dailyUsage: [{ dayKey: "2026-08-26", costUSD: 10 }],
      stateHome,
    });
    assert.equal(historical[0].estimatedFullQuotaValueUSD, 200);
    assert.equal(JSON.parse(fs.readFileSync(decreasingRecordPath, "utf8")).version, 1);

    const decreasing = sample(stateHome, "main@example.com", 70, new Date(2026, 7, 26, 11, 0));
    assert.equal(decreasing.usedPercentPoints, 10);
    assert.deepEqual(
      JSON.parse(fs.readFileSync(decreasingRecordPath, "utf8")).segments,
      [{ startPercentLeft: 80, endPercentLeft: 70 }],
    );
  } finally {
    fs.rmSync(stateHome, { recursive: true, force: true });
  }
});

test("records percentage changes when today's API value is unavailable", () => {
  const stateHome = fs.mkdtempSync(path.join(os.tmpdir(), "codex-subscription-value-"));
  try {
    recordCodexSubscriptionValue({
      accountIdentity: "main@example.com",
      weeklyRow: { id: "secondary", title: "Weekly", percentLeft: 60 },
      tokenUsage: null,
      now: new Date(2026, 7, 25, 9, 0),
      stateHome,
    });
    const latest = recordCodexSubscriptionValue({
      accountIdentity: "main@example.com",
      weeklyRow: { id: "secondary", title: "Weekly", percentLeft: 55 },
      tokenUsage: null,
      now: new Date(2026, 7, 25, 18, 0),
      stateHome,
    });
    assert.equal(latest.usedPercentPoints, 5);
    assert.equal(latest.apiValueUSD, null);
    assert.equal(latest.estimatedFullQuotaValueUSD, null);
  } finally {
    fs.rmSync(stateHome, { recursive: true, force: true });
  }
});
