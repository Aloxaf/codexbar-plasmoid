import assert from "node:assert/strict";
import test from "node:test";

import { buildModelHistory } from "../plasmoid/contents/code/model-history.mjs";

// 同一模型跨天保持相同位置，重复明细合并，剩余模型与未归属用量合入其他。
test("keeps global top models stable and accounts for every daily total", () => {
  const result = buildModelHistory([
    { costUSD: 20, models: [
      { name: "A", costUSD: 2 }, { name: "A", costUSD: 3 },
      { name: "B", costUSD: 4 }, { name: "C", costUSD: 3 }, { name: "D", costUSD: 2 },
    ] },
    { costUSD: 15, models: [{ name: "B", costUSD: 10 }, { name: "C", costUSD: 5 }] },
    { costUSD: 7 },
  ]);
  assert.equal(result.usesCost, true);
  assert.deepEqual(result.values, [20, 15, 7]);
  assert.equal(result.maxValue, 20);
  assert.deepEqual(result.series, [
    { name: "B", other: false }, { name: "C", other: false },
    { name: "A", other: false }, { name: "", other: true },
  ]);
  assert.deepEqual(result.days[0].segments, [
    { value: 4, offset: 0 }, { value: 3, offset: 4 },
    { value: 5, offset: 7 }, { value: 8, offset: 12 },
  ]);
  assert.equal(result.days[0].unattributed, 6);
  assert.equal(result.days[2].unattributed, 7);
  for (const day of result.days) {
    assert.equal(day.segments.reduce((sum, segment) => sum + segment.value, 0), day.total);
  }
});

// 费用图中没有费用明细时，不能以模型 token 冒充费用组成。
test("leaves unclassified history unstacked and uses cost for the entire series", () => {
  const result = buildModelHistory([
    { costUSD: 5, totalTokens: 100, models: [{ name: "A", totalTokens: 100 }] },
    { costUSD: 0, totalTokens: 200, models: [] },
  ]);
  assert.equal(result.usesCost, true);
  assert.deepEqual(result.values, [5, 0]);
  assert.deepEqual(result.series, []);
  assert.deepEqual(result.days.map(day => day.segments), [[], []]);
});

// 明细与总量冲突时保留每日柱高，并暴露缩放状态供提示解释。
test("scales excess model details without changing daily totals", () => {
  const result = buildModelHistory([
    { costUSD: 10, models: [{ name: "A", costUSD: 12 }, { name: "B", costUSD: 8 }] },
    { costUSD: 0, models: [{ name: "A", costUSD: 5 }] },
  ]);
  assert.deepEqual(result.days[0], {
    total: 10, segments: [{ value: 6, offset: 0 }, { value: 4, offset: 6 }],
    normalized: true, unattributed: 0,
  });
  assert.equal(result.days[1].normalized, true);
  assert.equal(result.days[1].segments.reduce((sum, segment) => sum + segment.value, 0), 0);
});

// 零总量日的异常模型明细不应挤掉实际有用量的模型，也不应生成空图例。
test("ranks models by their normalized visible usage", () => {
  const result = buildModelHistory([
    { costUSD: 0, models: [{ name: "Phantom", costUSD: 1000 }] },
    { costUSD: 6, models: [
      { name: "A", costUSD: 3 }, { name: "B", costUSD: 2 }, { name: "C", costUSD: 1 },
    ] },
  ]);
  assert.deepEqual(result.series, [
    { name: "A", other: false }, { name: "B", other: false }, { name: "C", other: false },
  ]);
  assert.equal(result.days[0].normalized, true);
  assert.deepEqual(result.days[1].segments.map(segment => segment.value), [3, 2, 1]);
});

// 全期无费用时切换 token，零日不生成可见分段；真实 Other 模型与兜底项可区分。
test("falls back to tokens and distinguishes a model named Other", () => {
  const result = buildModelHistory([
    { totalTokens: 100, models: [{ name: "Other", totalTokens: 80 }] },
    { totalTokens: 0, models: [] },
  ]);
  assert.equal(result.usesCost, false);
  assert.deepEqual(result.series, [{ name: "Other", other: false }, { name: "", other: true }]);
  assert.deepEqual(result.days[0].segments, [{ value: 80, offset: 0 }, { value: 20, offset: 80 }]);
  assert.deepEqual(result.days[1].segments, [{ value: 0, offset: 0 }, { value: 0, offset: 0 }]);
  assert.deepEqual(buildModelHistory([]), { usesCost: false, values: [], maxValue: 0, series: [], days: [] });
});
