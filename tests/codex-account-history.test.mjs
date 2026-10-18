import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";

// 默认账号切换只能移动共享图表，不能改变采样范围或历史估值。
test("switching the default Codex account preserves aggregate estimates", () => {
  const temporaryRoot = fs.mkdtempSync(path.join(os.tmpdir(), "codex-account-history-"));
  const mockDir = path.join(temporaryRoot, "bin");
  const env = {
    ...process.env,
    CODEXBAR_MOCK_DIR: mockDir,
    CODEXBAR_NATIVE_CLI: path.join(mockDir, "codexbar-plasmoid"),
    XDG_STATE_HOME: path.join(temporaryRoot, "state"),
    PATH: `${mockDir}:${process.env.PATH}`,
  };
  try {
    execFileSync("bash", ["scripts/setup-mock-cli.sh"], { env });
    // 非默认账号的额外 Credits 同样产生 tokenUsage，不能抢走共享历史的估值。
    const mockCli = path.join(mockDir, "codexbar");
    fs.writeFileSync(mockCli, fs.readFileSync(mockCli, "utf8").replace(
      '"accountEmail": "mock-codex@example.com",',
      '"accountEmail": "mock-codex@example.com", "providerCost": { "used": 0, "currencyCode": "Credits", "period": "Extra usage" },',
    ));
    const read = (account, percent) => JSON.parse(execFileSync(process.execPath, [
      "plasmoid/contents/code/codexbar-plasmoid-helper.mjs",
      "--provider", "codex", "--timeout", "5",
      "--default-codex-account", account, "--anonymize-emails", "false",
    ], {
      env: { ...env, CODEXBAR_MOCK_CODEX_SECOND_WEEKLY_PERCENT: String(percent) },
      encoding: "utf8",
    })).entries.filter(entry => entry.provider === "codex");
    const first = "mock-codex@example.com";
    const second = "mock-codex-second@example.com";
    read(first, 70);
    const before = read(first, 65);
    const after = read(second, 65);
    const beforeCost = before.find(entry => entry.dailyUsage.length > 0);
    const afterCost = after.find(entry => entry.dailyUsage.length > 0);
    assert.equal(after.find(entry => entry.account === first).tokenUsage.currencyCode, "Credits");
    assert.equal(beforeCost.account, first);
    assert.equal(afterCost.account, second);
    assert.equal(before.find(entry => entry.account === second).subscriptionValue.usedPercentPoints, 5);
    assert.equal(after.find(entry => entry.account === first).subscriptionValue.usedPercentPoints, 0);
    assert.deepEqual(
      beforeCost.dailyUsage.map(day => day.estimatedFullQuotaValueUSD),
      afterCost.dailyUsage.map(day => day.estimatedFullQuotaValueUSD),
    );
    assert.ok(beforeCost.dailyUsage.some(day => Math.abs(day.estimatedFullQuotaValueUSD - 64.2) < 1e-9));
    assert.ok(after.every(entry => entry.subscriptionValue.estimatedFullQuotaValueUSD === undefined));
  } finally {
    fs.rmSync(temporaryRoot, { recursive: true, force: true });
  }
});
