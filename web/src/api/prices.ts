/** Model prices (`crates/server/src/admin/billing.rs`) and usage per model (`logs.rs`). */

import { queryOptions } from "@tanstack/react-query"

import { api } from "./client"
import { changes, keys } from "./keys"
import type {
  DailyUsageReport,
  ModelPrice,
  ModelUsageView,
  PriceCatalog,
} from "./types"

export const pricesQuery = queryOptions({
  queryKey: keys.prices,
  queryFn: ({ signal }) => api<ModelPrice[]>("/prices", { signal }),
})

/** About the bundled official prices. */
export const priceCatalogQuery = queryOptions({
  queryKey: [...keys.prices, "catalog"],
  queryFn: ({ signal }) => api<PriceCatalog>("/price-catalog", { signal }),
  staleTime: Infinity,
})

/** Creates or replaces one model's price. */
export const putPrice = (body: ModelPrice) =>
  changes(api<ModelPrice>("/prices", { method: "PUT", body }), keys.prices)

export const deletePrice = (model: string) =>
  changes(
    api<void>(`/prices/${encodeURIComponent(model)}`, { method: "DELETE" }),
    keys.prices
  )

/** Usage per day and model over the last `days`: the overview's data. */
export const dailyUsageQuery = (days: number) =>
  queryOptions({
    queryKey: keys.dailyUsage(days),
    queryFn: ({ signal }) =>
      api<DailyUsageReport>("/usage/daily", { query: { days }, signal }),
  })

/** Requests per model over the last `hours`, with what they cost. */
export const modelUsageQuery = (hours: number) =>
  queryOptions({
    queryKey: keys.usage(hours),
    queryFn: ({ signal }) =>
      api<ModelUsageView[]>("/usage", { query: { hours }, signal }),
  })
