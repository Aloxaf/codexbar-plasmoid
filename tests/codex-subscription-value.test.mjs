import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";

import { recordCodexSubscriptionValue } from "../plasmoid/contents/code/codex-subscription-value.mjs";

function sample(stateHome, accountIdentity, percentLeft, now, sessionCostUSD = 3.21) {
  return recordCodexSubscriptionValue({
    accountIdentity,
    weeklyRow: { id: "secondary", title: "Weekly", percentLeft },
    tokenUsage: { sessionCostUSD, currencyCode: "USD" },
    now,
    stateHome,
  });
}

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
