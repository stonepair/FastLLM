import type { UsageBucketView } from "@/api/types"

export function usageLabels(from: string, to: string) {
  if (from === to)
    return Array.from(
      { length: 24 },
      (_, i) => String(i).padStart(2, "0") + ":00"
    )
  const start = Date.parse(from)
  return Array.from(
    { length: 1 + (Date.parse(to) - start) / 86400000 },
    (_, i) => new Date(start + i * 86400000).toISOString().slice(0, 10)
  )
}

export function usageSeries(
  rows: UsageBucketView[],
  labels: string[],
  by: "key" | "model"
) {
  const makeSeries = () =>
    labels.map((label) => ({
      label,
      requests: 0,
      cached: 0,
      input: 0,
      output: 0,
    }))
  const models = new Map<
    string,
    { requests: number; tokens: number; points: ReturnType<typeof makeSeries> }
  >()
  const total = { requests: 0, tokens: 0, cost: 0 }
  for (const r of rows) {
    const m = models.get(r.model) ?? {
      requests: 0,
      tokens: 0,
      points: makeSeries(),
    }
    const point = m.points[r.bucket]
    const tokens = r.cached + r.input + r.output
    point.requests += r.requests
    point.cached += r.cached
    point.input += r.input
    point.output += r.output
    m.requests += r.requests
    m.tokens += tokens
    models.set(r.model, m)
    total.requests += r.requests
    total.tokens += tokens
    total.cost += r.cost
  }
  return {
    total,
    models: [...models].sort((a, b) => b[1].requests - a[1].requests),
    ...spendSeries(rows, labels, by),
  }
}

export function spendSeries(
  rows: UsageBucketView[],
  labels: string[],
  by: "key" | "model"
) {
  const spend = new Map<string | null, number>()
  for (const r of rows) {
    const group = by === "key" ? (r.key?.toString() ?? null) : r.model
    spend.set(group, (spend.get(group) ?? 0) + r.cost)
  }
  const ranked = [...spend].sort((a, b) => b[1] - a[1])
  const groups = ranked.slice(0, 5).map(([id]) => id)
  const costs = labels.map(
    (label) =>
      ({
        label,
        ...Object.fromEntries(
          Array.from({ length: 6 }, (_, i) => ["s" + i, 0])
        ),
      }) as { label: string } & Record<`s${number}`, number>
  )
  for (const r of rows) {
    const id = by === "key" ? (r.key?.toString() ?? null) : r.model
    const i = groups.indexOf(id)
    costs[r.bucket][`s${i < 0 ? 5 : i}`] += r.cost
  }
  return {
    groups,
    other: ranked.length > 5,
    costs,
  }
}

export function usageCsv(
  rows: UsageBucketView[],
  labels: string[],
  from: string
) {
  const lines = [
    "date,model,api_key_id,requests,cost_usd,cached_input,input_including_cache_writes,output_including_reasoning",
  ]
  for (const r of rows) {
    const label = labels[r.bucket]
    const date = label.includes(":") ? from + " " + label : label
    const model = r.model.replace(/^([\s]*[=+@-])/, "'$1").replaceAll('"', '""')
    lines.push(
      [
        date,
        '"' + model + '"',
        r.key ?? "",
        r.requests,
        (r.cost / 1e6).toFixed(6),
        r.cached,
        r.input,
        r.output,
      ].join(",")
    )
  }
  return lines.join("\r\n")
}

export type SummaryMetric = "requests" | "tokens"

export function usageTotals(rows: UsageBucketView[]) {
  let requests = 0
  let tokens = 0
  for (const row of rows) {
    requests += row.requests
    tokens += row.cached + row.input + row.output
  }
  return { requests, tokens }
}

export function modelBreakdown(
  series: ReturnType<typeof usageSeries>,
  metric: SummaryMetric
) {
  const ranked = series.models
    .filter(([, m]) => m[metric] > 0)
    .sort((a, b) => b[1][metric] - a[1][metric])
  const groups = ranked
    .slice(0, 5)
    .map(([name, m]) => ({ name: name as string | null, value: m[metric] }))
  if (ranked.length > 5)
    groups.push({
      name: null,
      value: ranked.slice(5).reduce((n, [, m]) => n + m[metric], 0),
    })
  const data = series.costs.map(({ label }, bucket) => {
    const values = groups.map(() => 0)
    ranked.forEach(([, model], index) => {
      const p = model.points[bucket]
      values[Math.min(index, 5)] +=
        metric === "requests" ? p.requests : p.cached + p.input + p.output
    })
    return { label, ...Object.fromEntries(values.map((v, i) => ["s" + i, v])) }
  })
  return { data, groups }
}
