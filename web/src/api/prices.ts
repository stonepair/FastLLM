/** Model prices (`crates/server/src/admin/billing.rs`) and usage per model (`logs.rs`). */

import { queryOptions } from "@tanstack/react-query"

import { api } from "./client"
import { changes, keys, modelPriceKeys } from "./keys"
import type {
  DailyUsageReport,
  UsageBucketView,
  CatalogUpdate,
  ModelPrice,
  ModelPriceTable,
  ModelUsageView,
  PriceCatalog,
} from "./types"

export const pricesQuery = queryOptions({
  queryKey: keys.prices,
  queryFn: ({ signal }) => api<ModelPrice[]>("/prices", { signal }),
})

export const modelPriceTableQuery = (
  scope: keyof typeof modelPriceKeys,
  id: number
) =>
  queryOptions({
    queryKey: [...modelPriceKeys[scope], id],
    queryFn: ({ signal }) =>
      api<ModelPriceTable>(`/${scope}s/${id}/model-prices`, { signal }),
  })

const effectivePriceKeys = [
  keys.prices,
  modelPriceKeys.group,
  modelPriceKeys.upstream,
] as const

/** The current official catalog and its previous revision. */
export const priceCatalogQuery = queryOptions({
  queryKey: [...keys.prices, "catalog"],
  queryFn: ({ signal }) => api<PriceCatalog>("/price-catalog", { signal }),
})

export const checkPriceCatalog = () =>
  changes(
    api<CatalogUpdate | null>("/price-catalog/check", { method: "POST" }),
    keys.priceSources,
    modelPriceKeys.group,
    modelPriceKeys.upstream
  )

export const applyPriceCatalog = ({ generation, version }: CatalogUpdate) =>
  changes(
    api<void>("/price-catalog/apply", {
      method: "POST",
      body: { generation, version },
    }),
    ...effectivePriceKeys,
    keys.priceSources
  )

export const rollbackPriceCatalog = (generation: number) =>
  changes(
    api<void>("/price-catalog/rollback", {
      method: "POST",
      body: { generation },
    }),
    ...effectivePriceKeys,
    keys.priceSources
  )

/** Creates or replaces one model's price. */
export const putPrice = (body: ModelPrice) =>
  changes(
    api<ModelPrice>("/prices", { method: "PUT", body }),
    ...effectivePriceKeys
  )

export const deletePrice = (model: string) =>
  changes(
    api<void>(`/prices/${encodeURIComponent(model)}`, { method: "DELETE" }),
    ...effectivePriceKeys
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

export const usageBucketsQuery = (query: {
  from: string
  to: string
  by: "model" | "key"
  project?: number
  api_key?: number
}) =>
  queryOptions({
    queryKey: ["usage", "buckets", query],
    // Retained rows must keep their original dates while another window loads.
    queryFn: async ({ signal }) => ({
      from: query.from,
      to: query.to,
      rows: await api<UsageBucketView[]>("/usage/buckets", { query, signal }),
    }),
    staleTime: 30_000,
  })
