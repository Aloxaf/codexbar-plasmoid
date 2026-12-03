import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";

import { recordSubscriptionValue, withSubscriptionValueHistory } from "../plasmoid/contents/code/subscription-value.mjs";

function sample(stateHome, accountIdentity, percentLeft, now) {
  return recordSubscriptionValue({
    accountIdentity,
    weeklyRow: { id: "secondary", title: "Weekly", percentLeft },
    now,
    stateHome,
  });
}

// 各桶独立识别重置和折算，缺少报价的桶只影响覆盖范围。
test("aggregates Antigravity weekly buckets without mixing Codex or unpriced days", (t) => {
  const stateHome = fs.mkdtempSync(path.join(os.tmpdir(), "antigravity-subscription-value-"));
  t.after(() => fs.rmSync(stateHome, { recursive: true, force: true }));
  const now = new Date(2026, 7, 25, 18);
  const provider = "antigravity";
  sample(stateHome, "same@example.com", 100, now);
  sample(stateHome, "same@example.com", 10, now);
  for (const [id, values] of [
    ["gemini-weekly", [88, 83, 100, 95]],
    ["claude-gpt-weekly", [100, 50]],
    ["gemini-argon-wtu-weekly", [100, 50]],
  ]) {
    for (const percentLeft of values) {
      recordSubscriptionValue({
        provider, accountIdentity: "same@example.com", weeklyRow: { id, percentLeft }, now, stateHome,
      });
    }
  }
  const dailyUsage = [
    { dayKey: "2026-08-24", costUSD: 4 },
    { dayKey: "2026-08-25", costUSD: 30, models: [
      { name: "claude-opus-5-5-medium", costUSD: 20 },
      { name: "gemini-4-argon", costUSD: 10 },
      { name: "gemini-3.8-flash-tiered", costUSD: null },
    ] },
  ];
  const args = { provider, dailyUsage, now, stateHome, tokenUsage: { sessionCostUSD: null } };
  const history = withSubscriptionValueHistory(args);
  assert.deepEqual(history.map(day => day.estimatedFullQuotaValueUSD), [null, 60]);
  assert.deepEqual(history[1].weeklyEstimates, [
    { windowId: "claude-gpt-weekly", valueUSD: 40 },
    { windowId: "gemini-argon-wtu-weekly", valueUSD: 20 },
  ]);
  assert.equal(history[1].partialWeeklyEstimate, true);
  dailyUsage[1].models = [{ name: "unknown-model", costUSD: 30 }];
  assert.equal(withSubscriptionValueHistory(args)[1].estimatedFullQuotaValueUSD, null);
});

// Antigravity 同一个固定 resetsAt 周期内的回弹不重复累计，跨周期重置才新开分段。
test("antigravity merges bounces within the same resetsAt cycle and splits real resets", (t) => {
  const stateHome = fs.mkdtempSync(path.join(os.tmpdir(), "antigravity-resets-at-"));
  t.after(() => fs.rmSync(stateHome, { recursive: true, force: true }));
  const now = new Date(2026, 11, 3, 18);
  const cycle1 = "2026-12-01T06:03:57Z";
  const cycle2 = "2026-12-08T06:03:57Z";
  const cycle2Jitter = "2026-12-08T06:04:05Z";

  const push = (percentLeft, resetsAt, day = now) => recordSubscriptionValue({
    provider: "antigravity",
    accountIdentity: "user@example.com",
    weeklyRow: { id: "gemini-weekly", title: "Gemini weekly limit", percentLeft, resetsAt },
    now: day,
    stateHome,
  });

  // 同周期内跌后回弹（含轻微时钟抖动），保持单段净消耗。
  push(90.91, cycle2);
  push(88.26, cycle2);
  push(90.0, cycle2Jitter);
  const sameCycle = push(87.82, cycle2);
  assert.ok(Math.abs(sameCycle.usedPercentPoints - (90.91 - 87.82)) < 1e-9);

  // 首个采样踩到预扣波谷，随后同周期退回到更高起点，应修正起点且不拆段。
  const day2 = new Date(2026, 11, 2, 9);
  push(95.69, cycle2, day2);
  push(96.2, cycle2, day2);
  const settledStart = push(91.14, cycle2, day2);
  assert.ok(Math.abs(settledStart.usedPercentPoints - (96.2 - 91.14)) < 1e-9);

  // 真实周重置（经过 100% 且 resetsAt 为 null，再进入新周期并发生回弹）只保留两段。
  const day1 = new Date(2026, 11, 1, 9);
  push(25.38, cycle1, day1);
  push(19.43, cycle1, day1);
  push(20.75, cycle1, day1);
  push(100, null, day1);
  push(98.41, cycle2, day1);
  push(99.83, cycle2, day1);
  const acrossReset = push(95.93, cycle2, day1);
  assert.ok(Math.abs(acrossReset.usedPercentPoints - ((25.38 - 20.75) + (100 - 95.93))) < 1e-9);

  const historyRoot = path.join(stateHome, "codexbar-plasmoid", "antigravity-usage-history");
  const accountDir = path.join(historyRoot, fs.readdirSync(historyRoot)[0]);
  const day1Record = JSON.parse(fs.readFileSync(path.join(accountDir, "2026-12-01.json"), "utf8"));
  assert.equal(day1Record.segments.length, 2);
  assert.equal(day1Record.segments[0].resetsAt, "2026-12-01T06:03:57.000Z");
  assert.equal(day1Record.segments[1].resetsAt, "2026-12-08T06:03:57.000Z");

  // Codex 保持原有语义：即使 resetsAt 相同，任何正增长都开新段且不写 resetsAt。
  const codexResetsAt = "2026-12-10T00:00:00Z";
  recordSubscriptionValue({
    provider: "codex",
    accountIdentity: "user@example.com",
    weeklyRow: { id: "secondary", title: "Weekly", percentLeft: 85, resetsAt: codexResetsAt },
    now,
    stateHome,
  });
  recordSubscriptionValue({
    provider: "codex",
    accountIdentity: "user@example.com",
    weeklyRow: { id: "secondary", title: "Weekly", percentLeft: 85.1, resetsAt: codexResetsAt },
    now,
    stateHome,
  });
  const codexFinal = recordSubscriptionValue({
    provider: "codex",
    accountIdentity: "user@example.com",
    weeklyRow: { id: "secondary", title: "Weekly", percentLeft: 80, resetsAt: codexResetsAt },
    now,
    stateHome,
  });
  assert.ok(Math.abs(codexFinal.usedPercentPoints - 5.1) < 1e-9);
  const codexRoot = path.join(stateHome, "codexbar-plasmoid", "codex-usage-history");
  const codexDir = path.join(codexRoot, fs.readdirSync(codexRoot)[0]);
  const codexRecord = JSON.parse(fs.readFileSync(path.join(codexDir, "2026-12-03.json"), "utf8"));
  assert.equal(codexRecord.segments.length, 2);
  assert.equal("resetsAt" in codexRecord.segments[0], false);
});

// 历史曲线按日累计重置前后的消耗，缺少观测时不能拿相邻日期补值。
test("maps recorded daily segments to estimates across all accounts without filling gaps", () => {
  const stateHome = fs.mkdtempSync(path.join(os.tmpdir(), "codex-subscription-value-"));
  try {
    [80, 75, 100, 95].forEach((percent, hour) => {
      sample(stateHome, "main@example.com", percent, new Date(2026, 7, 25, 9 + hour));
    });
    sample(stateHome, "main@example.com", 90, new Date(2026, 7, 26, 9));
    sample(stateHome, "main@example.com", 85, new Date(2026, 7, 26, 18));
    sample(stateHome, "main@example.com", 85, new Date(2026, 7, 28, 9));
    sample(stateHome, "other@example.com", 90, new Date(2026, 7, 25, 9));
    sample(stateHome, "other@example.com", 80, new Date(2026, 7, 25, 18));
    const dailyUsage = [
      { dayKey: "2026-08-25", costUSD: 20, totalTokens: 100 },
      { dayKey: "2026-08-26", costUSD: 30 },
      { dayKey: "2026-08-27", costUSD: 40 },
      { dayKey: "2026-08-28", costUSD: 50 },
    ];
    const read = (days = dailyUsage) => withSubscriptionValueHistory({
      dailyUsage: days, stateHome, now: new Date(2026, 7, 29),
    });
    assert.deepEqual(read().map(day => day.estimatedFullQuotaValueUSD), [100, 600, null, null]);
    assert.equal(read()[0].totalTokens, 100);
    assert.equal(dailyUsage[0].estimatedFullQuotaValueUSD, undefined);
    // 新账号开始采样不会改变其他账号已记录的历史消耗。
    sample(stateHome, "new@example.com", 100, new Date(2026, 7, 29, 9));
    assert.deepEqual(read().map(day => day.estimatedFullQuotaValueUSD), [100, 600, null, null]);
    for (const costUSD of [null, undefined, "invalid", -1]) {
      assert.equal(read([{ dayKey: "2026-08-25", costUSD }])[0].estimatedFullQuotaValueUSD, null);
    }
    // 费用日历会补齐全零占位项；额度观测本身不能证明该日费用已成功读取。
    assert.equal(read([{
      dayKey: "2026-08-25", costUSD: 0, totalTokens: 0, models: [],
    }])[0].estimatedFullQuotaValueUSD, null);
    assert.equal(read([{
      dayKey: "2026-08-25", costUSD: 0, totalTokens: 100, models: [],
    }])[0].estimatedFullQuotaValueUSD, 0);
    assert.equal(read([{
      dayKey: "2026-08-25", costUSD: 0, totalTokens: 0, models: [{ name: "test-model", costUSD: 0 }],
    }])[0].estimatedFullQuotaValueUSD, 0);
    const historyRoot = path.join(stateHome, "codexbar-plasmoid", "codex-usage-history");
    assert.equal(fs.readdirSync(historyRoot).length, 3);
  } finally {
    fs.rmSync(stateHome, { recursive: true, force: true });
  }
});

// 今日使用 provider 总费用，避免 daily 与 session 更新时间不同造成估值滞后。
test("uses today's total session cost and aggregates account consumption", () => {
  const stateHome = fs.mkdtempSync(path.join(os.tmpdir(), "codex-subscription-value-"));
  try {
    sample(stateHome, "main@example.com", 80, new Date(2026, 7, 25, 9));
    sample(stateHome, "main@example.com", 75, new Date(2026, 7, 25, 18));
    sample(stateHome, "other@example.com", 90, new Date(2026, 7, 25, 9));
    sample(stateHome, "other@example.com", 85, new Date(2026, 7, 25, 18));
    const args = {
      stateHome, now: new Date(2026, 7, 25, 19),
      dailyUsage: [{ dayKey: "2026-08-25", costUSD: 30 }],
      tokenUsage: { sessionCostUSD: 10 },
    };
    assert.equal(withSubscriptionValueHistory(args)[0].estimatedFullQuotaValueUSD, 100);
    args.tokenUsage.sessionCostUSD = 0;
    assert.equal(withSubscriptionValueHistory(args)[0].estimatedFullQuotaValueUSD, 0);
    args.tokenUsage = null;
    assert.equal(withSubscriptionValueHistory(args)[0].estimatedFullQuotaValueUSD, null);
  } finally {
    fs.rmSync(stateHome, { recursive: true, force: true });
  }
});

// 单账号摘要仅报告额度消耗，费用归属由 provider 汇总处理。
test("keeps one segment while the daily percentage decreases", () => {
  const stateHome = fs.mkdtempSync(path.join(os.tmpdir(), "codex-subscription-value-"));
  try {
    const first = sample(stateHome, "main@example.com", 80, new Date(2026, 7, 25, 9, 0));
    assert.equal(first.dayKey, "2026-08-25");
    assert.equal(first.usedPercentPoints, 0);

    const latest = sample(stateHome, "main@example.com", 75, new Date(2026, 7, 25, 18, 0));
    assert.equal(latest.firstPercentLeft, 80);
    assert.equal(latest.lastPercentLeft, 75);
    assert.equal(latest.usedPercentPoints, 5);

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
      sample(stateHome, "main@example.com", percentLeft, new Date(2026, 7, 25, 9 + hour, 0));
    });
    const latest = sample(stateHome, "main@example.com", 95, new Date(2026, 7, 25, 13, 0));

    assert.equal(latest.firstPercentLeft, 90);
    assert.equal(latest.lastPercentLeft, 95);
    assert.equal(latest.usedPercentPoints, 9);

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
    const historical = withSubscriptionValueHistory({
      now: new Date(2026, 7, 29),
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

// 额度采样不依赖本地费用读取结果。
test("records percentage changes independently of API costs", () => {
  const stateHome = fs.mkdtempSync(path.join(os.tmpdir(), "codex-subscription-value-"));
  try {
    recordSubscriptionValue({
      accountIdentity: "main@example.com",
      weeklyRow: { id: "secondary", title: "Weekly", percentLeft: 60 },
      now: new Date(2026, 7, 25, 9, 0),
      stateHome,
    });
    const latest = recordSubscriptionValue({
      accountIdentity: "main@example.com",
      weeklyRow: { id: "secondary", title: "Weekly", percentLeft: 55 },
      now: new Date(2026, 7, 25, 18, 0),
      stateHome,
    });
    assert.equal(latest.usedPercentPoints, 5);
  } finally {
    fs.rmSync(stateHome, { recursive: true, force: true });
  }
});
