/** 将每日用量转换为全期固定的前三模型及其他分段，所有分段共用费用或 token 单位。 */
export function buildModelHistory(points) {
  const usesCost = points.some(point => Number(point.costUSD) > 0 && Number.isFinite(Number(point.costUSD)));
  const metric = usesCost ? "costUSD" : "totalTokens";
  const totals = new Map();
  const days = points.map(point => {
    const rawTotal = Number(point[metric]);
    const total = Number.isFinite(rawTotal) && rawTotal > 0 ? rawTotal : 0;
    const models = new Map();
    for (const model of point.models || []) {
      const value = Number(model[metric]);
      if (Number.isFinite(value) && value > 0) {
        models.set(model.name, (models.get(model.name) || 0) + value);
      }
    }
    const modelTotal = Array.from(models.values()).reduce((sum, value) => sum + value, 0);
    // 外部模型明细可能高于日汇总；缩放组成，保持柱高忠于每日总量。
    const normalized = modelTotal > total;
    if (normalized) {
      for (const [name, value] of models) {
        models.set(name, value * total / modelTotal);
      }
    }
    for (const [name, value] of models) {
      if (value > 0) {
        totals.set(name, (totals.get(name) || 0) + value);
      }
    }
    return { total, models, normalized, unattributed: Math.max(0, total - modelTotal) };
  });
  const values = days.map(day => day.total);
  const maxValue = values.reduce((max, value) => Math.max(max, value), 0);
  const series = Array.from(totals.entries())
    .sort((a, b) => b[1] - a[1])
    .slice(0, 3)
    .map(([name]) => ({ name, other: false }));
  if (series.length && days.some(day => day.unattributed > 0
    || Array.from(day.models).some(([name, value]) => value > 0 && !series.some(item => item.name === name)))) {
    series.push({ name: "", other: true });
  }
  return {
    usesCost,
    values,
    maxValue,
    series,
    days: days.map(day => {
      let offset = 0;
      const segments = series.map(item => {
        const value = item.other ? Math.max(0, day.total - offset) : day.models.get(item.name) || 0;
        const segment = { value, offset };
        offset += value;
        return segment;
      });
      return { total: day.total, segments, normalized: day.normalized, unattributed: day.unattributed };
    }),
  };
}
