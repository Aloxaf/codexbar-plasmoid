import assert from "node:assert/strict";
import test from "node:test";

import { buildModelHistory } from "../plasmoid/contents/code/model-history.mjs";

// 同一模型跨天保持相同位置，重复明细合并，剩余模型与未归属用量合入其他。
test("keeps global top models stable and accounts for every daily total", () => {
  const result = buildModelHistory([
    { totalTokens: 20, models: [
      { name: "A", totalTokens: 2 }, { name: "A", totalTokens: 3 },
      { name: "B", totalTokens: 4 }, { name: "C", totalTokens: 3 }, { name: "D", totalTokens: 2 },
    ] },
    { totalTokens: 15, models: [{ name: "B", totalTokens: 10 }, { name: "C", totalTokens: 5 }] },
    { totalTokens: 7 },
  ]);
  assert.deepEqual(result.values, [20, 15, 7]);
  assert.equal(result.maxValue, 20);
  assert.deepEqual(result.series, [
    { name: "A", other: false }, { name: "B", other: false },
    { name: "C", other: false }, { name: "", other: true },
  ]);
  assert.deepEqual(result.days[0].segments, [
    { value: 5, offset: 0 }, { value: 4, offset: 5 },
    { value: 3, offset: 9 }, { value: 8, offset: 12 },
  ]);
  assert.equal(result.days[0].unattributed, 6);
  assert.equal(result.days[2].unattributed, 7);
  for (const day of result.days) {
    assert.equal(day.segments.reduce((sum, segment) => sum + segment.value, 0), day.total);
  }
});

// 价格与 token 排名相反时，柱高仍按 token；无 token 明细的日期保持未归属。
test("uses tokens for bar heights and model ranking even when costs are available", () => {
  const result = buildModelHistory([
    { costUSD: 100, totalTokens: 100, models: [
      { name: "Expensive", costUSD: 99, totalTokens: 20 },
      { name: "Cheap", costUSD: 1, totalTokens: 80 },
    ] },
    { costUSD: 1, totalTokens: 200, models: [] },
  ]);
  assert.deepEqual(result.values, [100, 200]);
  assert.equal(result.maxValue, 200);
  assert.deepEqual(result.series, [
    { name: "Cheap", other: false }, { name: "Expensive", other: false },
    { name: "", other: true },
  ]);
  assert.deepEqual(result.days[0].segments, [
    { value: 80, offset: 0 }, { value: 20, offset: 80 }, { value: 0, offset: 100 },
  ]);
  assert.equal(result.days[1].unattributed, 200);
});

// 模型用量排名反转或输入顺序变化时，色块和图例仍按名称排列。
test("keeps model order when relative usage changes", () => {
  for (const models of [
    [{ name: "B", totalTokens: 80 }, { name: "A", totalTokens: 20 }],
    [{ name: "A", totalTokens: 80 }, { name: "B", totalTokens: 20 }],
  ]) {
    const result = buildModelHistory([{ totalTokens: 100, models }]);
    assert.deepEqual(result.series, [{ name: "A", other: false }, { name: "B", other: false }]);
  }
});

// 明细与总量冲突时保留每日柱高，并暴露缩放状态供提示解释。
test("scales excess model details without changing daily totals", () => {
  const result = buildModelHistory([
    { totalTokens: 10, models: [{ name: "A", totalTokens: 12 }, { name: "B", totalTokens: 8 }] },
    { totalTokens: 0, models: [{ name: "A", totalTokens: 5 }] },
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
    { totalTokens: 0, models: [{ name: "Phantom", totalTokens: 1000 }] },
    { totalTokens: 6, models: [
      { name: "A", totalTokens: 3 }, { name: "B", totalTokens: 2 }, { name: "C", totalTokens: 1 },
    ] },
  ]);
  assert.deepEqual(result.series, [
    { name: "A", other: false }, { name: "B", other: false }, { name: "C", other: false },
  ]);
  assert.equal(result.days[0].normalized, true);
  assert.deepEqual(result.days[1].segments.map(segment => segment.value), [3, 2, 1]);
});

// 零日不生成可见分段；真实 Other 模型与兜底项可区分。
test("distinguishes a model named Other and handles empty history", () => {
  const result = buildModelHistory([
    { totalTokens: 100, models: [{ name: "Other", totalTokens: 80 }] },
    { totalTokens: 0, models: [] },
  ]);
  assert.deepEqual(result.series, [{ name: "Other", other: false }, { name: "", other: true }]);
  assert.deepEqual(result.days[0].segments, [{ value: 80, offset: 0 }, { value: 20, offset: 80 }]);
  assert.deepEqual(result.days[1].segments, [{ value: 0, offset: 0 }, { value: 0, offset: 0 }]);
  assert.deepEqual(buildModelHistory([]), { values: [], maxValue: 0, series: [], days: [] });
});
