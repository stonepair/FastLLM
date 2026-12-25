import { expect, it } from "vitest"
import {
  modelBreakdown,
  usageTotals,
  usageLabels,
  usageSeries,
  usageCsv,
} from "./usage-series"
const day = "2026-12-24"
const labels = usageLabels(day, day)
const row = {
  bucket: 15,
  model: "deepseek-flash",
  key: 1,
  requests: 3,
  cost: 120,
  cached: 60,
  input: 10,
  output: 2,
}
it("uses 24 hourly buckets for one day and inclusive dates across years", () => {
  expect(labels).toHaveLength(24)
  expect(labels[15]).toBe("15:00")
  expect(usageLabels("2026-12-31", "2027-01-02")).toEqual([
    "2026-12-31",
    "2027-01-01",
    "2027-01-02",
  ])
})
it("keeps totals when grouping by key, filling gaps and combining smaller series", () => {
  const rows = Array.from({ length: 7 }, (_, key) => ({ ...row, key }))
  const data = usageSeries(rows, labels, "key")
  expect(data.other).toBe(true)
  expect(data.costs[15].s5).toBe(240)
  expect(data.models[0][1].points[14].requests).toBe(0)
  expect(data.models[0][1].points[15].cached).toBe(420)
  expect(data.total).toEqual({ requests: 21, tokens: 504, cost: 840 })
  expect(usageSeries(rows, labels, "model").costs[15].s0).toBe(840)
})
it("exports hourly timestamps and micro-USD without spreadsheet formulas", () => {
  expect(usageCsv([{ ...row, model: '=a,"b"' }], labels, day)).toContain(
    `2026-12-24 15:00,"'=a,""b""",1,3,0.000120,60,10,2`
  )
})
it("ranks models by requests summed across buckets and keys, independently of spend", () => {
  const rows = [
    { ...row, model: "DeepSeek-Flash", requests: 5, cost: 10000 },
    row,
    { ...row, bucket: 16, key: 2 },
  ]
  for (const by of ["key", "model"] as const) {
    const { models } = usageSeries(rows, labels, by)
    expect(models.map(([name, m]) => [name, m.requests])).toEqual([
      ["deepseek-flash", 6],
      ["DeepSeek-Flash", 5],
    ])
  }
})
it("reorders models by metric and preserves stack totals including Other", () => {
  const rows = Array.from({ length: 7 }, (_, i) => ({
    ...row,
    model: "model" + i,
    requests: 7 - i,
    cached: 100 * i,
  }))
  const series = usageSeries(rows, labels, "model")
  for (const metric of ["requests", "tokens"] as const) {
    const { groups, data } = modelBreakdown(series, metric)
    expect(groups[0].name).toBe(metric === "requests" ? "model0" : "model6")
    expect(groups[5].name).toBeNull()
    expect(groups.reduce((n, g) => n + g.value, 0)).toBe(
      usageTotals(rows)[metric]
    )
    expect(data[15]).toMatchObject({ s0: groups[0].value, s5: groups[5].value })
    expect(data[14]).toMatchObject({ s0: 0, s5: 0 })
  }
})
