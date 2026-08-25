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

test("keeps the first daily percentage and updates the latest percentage", () => {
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
    assert.equal(record.first.percentLeft, 80);
    assert.equal(record.last.percentLeft, 75);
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

test("retains negative changes without estimating a negative value", () => {
  const stateHome = fs.mkdtempSync(path.join(os.tmpdir(), "codex-subscription-value-"));
  try {
    sample(stateHome, "main@example.com", 10, new Date(2026, 7, 25, 9, 0));
    const resetDay = sample(stateHome, "main@example.com", 90, new Date(2026, 7, 25, 18, 0));
    assert.equal(resetDay.usedPercentPoints, -80);
    assert.equal(resetDay.estimatedFullQuotaValueUSD, null);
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
