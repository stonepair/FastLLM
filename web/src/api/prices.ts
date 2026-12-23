/** Model prices (`crates/server/src/admin/billing.rs`) and usage per model (`logs.rs`). */

import { queryOptions } from "@tanstack/react-query"

import { api } from "./client"
import { changes, keys } from "./keys"
import type {
  DailyUsageReport,
  CatalogUpdate,
  ModelPrice,
  ModelUsageView,
  PriceCatalog,
} from "./types"

export const pricesQuery = queryOptions({
  queryKey: keys.prices,
  queryFn: ({ signal }) => api<ModelPrice[]>("/prices", { signal }),
})

/** The current official catalog and its previous revision. */
export const priceCatalogQuery = queryOptions({
  queryKey: [...keys.prices, "catalog"],
  queryFn: ({ signal }) => api<PriceCatalog>("/price-catalog", { signal }),
})

export const checkPriceCatalog = () =>
  api<CatalogUpdate | null>("/price-catalog/check", { method: "POST" })

export const applyPriceCatalog = ({ generation, version }: CatalogUpdate) =>
  changes(
    api<void>("/price-catalog/apply", {
      method: "POST",
      body: { generation, version },
    }),
    keys.prices
  )

export const rollbackPriceCatalog = (generation: number) =>
  changes(
    api<void>("/price-catalog/rollback", {
      method: "POST",
      body: { generation },
    }),
    keys.prices
  )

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
