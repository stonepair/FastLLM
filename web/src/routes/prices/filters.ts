/**
 * The price list's filters, kept in the URL like the upstream list's
 * (`?maker=openai&capability=vision`). Values of one filter combine with
 * "or", filters with "and".
 */

import type { ModelPrice } from "@/api/types"
import { vendorById, vendorOfModel } from "@/lib/vendors"

/** What a model can do, as the bundled catalog lists it, in its order. */
export const CAPABILITIES = [
  "vision",
  "tools",
  "reasoning",
  "json",
  "cache",
  "search",
  "pdf",
  "audio",
  "video",
  "imageGeneration",
  "embedding",
] as const
export type Capability = (typeof CAPABILITIES)[number]

/** What the catalog says `p` can do; empty for a model it does not
 * describe. */
export function capabilitiesOf(p: ModelPrice): Capability[] {
  return (p.capabilities ?? []).filter((c): c is Capability =>
    CAPABILITIES.includes(c as Capability)
  )
}

export const SORTS = ["newest", "usage", "input", "output", "name"] as const

/** The sort a page opens with, left out of the URL. */
export const DEFAULT_SORT: Sort = "newest"
export type Sort = (typeof SORTS)[number]

/** Where a price comes from: the administrator, a model maker's own
 * price list, or a cloud's that resells the model. */
export type Source = "custom" | "builtin" | "cloud"

export type PriceFilters = {
  q?: string
  maker?: string[]
  provider?: string[]
  /** Vendor selection in links created before the two seller groups. */
  vendor?: string[]
  /** What the model can do; a model passes with any of them. */
  capability?: Capability[]
  sort?: Sort
  /** `model`: one row per model, its prices folded under it. */
  view?: "model"
}

export const FILTER_KEYS = ["maker", "provider", "capability"] as const
export type FilterKey = (typeof FILTER_KEYS)[number]
export type SellerKey = Extract<FilterKey, "maker" | "provider">

const list = (v: unknown): string[] | undefined => {
  const items = (Array.isArray(v) ? v : typeof v === "string" ? [v] : [])
    .map(String)
    .filter(Boolean)
  return items.length ? items : undefined
}

function only<T extends string>(
  v: unknown,
  allowed: readonly T[]
): T[] | undefined {
  const items = list(v)?.filter((x): x is T => allowed.includes(x as T))
  return items?.length ? items : undefined
}

/** Reads the filters from the router's parsed search params. */
export function parsePriceFilters(
  search: Record<string, unknown>
): PriceFilters {
  const sort = typeof search.sort === "string" ? search.sort : undefined
  return {
    q: typeof search.q === "string" && search.q ? search.q : undefined,
    maker: list(search.maker),
    provider: list(search.provider),
    vendor: list(search.vendor),
    capability: only(search.capability, CAPABILITIES),
    view: search.view === "model" ? "model" : undefined,
    sort:
      SORTS.includes(sort as Sort) && sort !== DEFAULT_SORT
        ? (sort as Sort)
        : undefined,
  }
}

export function activeCount(f: PriceFilters): number {
  return FILTER_KEYS.reduce(
    (n, k) => n + (f[k]?.length ?? 0),
    f.vendor?.length ?? 0
  )
}

/** The vendor before a Bedrock model id, `anthropic.` in
 * `anthropic.claude-…`. */
const BEDROCK_VENDOR =
  /^(anthropic|openai|amazon|meta|mistral|moonshotai|moonshot|nvidia|qwen|deepseek|xai|ai21|zai|writer|google|minimax|cohere|twelvelabs)\./

/**
 * The model a price is for, without where it is sold: Bedrock's region
 * (`us.`), vendor (`anthropic.`) and version (`-v1:0`) dropped, so
 * `us.anthropic.claude-opus-4-8` and `claude-opus-4-8` are one model.
 */
export function modelKey(model: string): string {
  return model
    .replace(/^(us|us-gov|eu|apac|au|jp|ca|in|global)\./, "")
    .replace(BEDROCK_VENDOR, "")
    .replace(/-v\d+(:\d+)?$/, "")
    .replace(/@\d{8}$/, "")
}

/** One model and its prices, for the by-model view. */
export type ModelGroup = {
  key: string
  /** Its prices: the maker's or the administrator's first, then
   * clouds', cheapest first. */
  prices: ModelPrice[]
  /** The price that speaks for the model: the maker's or the
   * administrator's before a cloud's. */
  lead: ModelPrice
}

/** `prices` (already sorted) by model, each where its first price was. */
export function groupByModel(prices: ModelPrice[]): ModelGroup[] {
  const groups = new Map<string, ModelPrice[]>()
  for (const p of prices) {
    const k = modelKey(p.model)
    const g = groups.get(k)
    if (g) g.push(p)
    else groups.set(k, [p])
  }
  const cloud = (p: ModelPrice) => Number(sourceKind(p) === "cloud")
  return [...groups].map(([key, ps]) => {
    // The maker's (or the administrator's) price first, then clouds',
    // cheapest first.
    const prices = [...ps].sort(
      (a, b) =>
        cloud(a) - cloud(b) ||
        a.input - b.input ||
        a.model.localeCompare(b.model)
    )
    return { key, prices, lead: prices[0] }
  })
}

/** The vendor a model's name says made it, or `other`. */
export function vendorKey(model: string): string {
  return vendorOfModel(model)?.id ?? "other"
}

/**
 * The vendor whose price `p` is: for a bundled price, whose price list it
 * came from (the maker's own API or a cloud reseller); for one of
 * the administrator's, the model's maker. `other` when not recognised.
 */
export function priceVendor(p: ModelPrice): string {
  return (
    (sourceOf(p) === "builtin" ? setterOf(p) : undefined) ?? vendorKey(p.model)
  )
}

/** Where `p` comes from: the administrator's, or the bundled catalog. */
export function sourceOf(p: ModelPrice): "custom" | "builtin" {
  return p.source === "builtin" ? "builtin" : "custom"
}

/**
 * Vendor ids (lib/vendors.ts) of whose price list a bundled price is
 * from, by the server's `price_setter`.
 */
const SETTER_VENDOR: Record<string, string> = {
  google: "gemini",
  zai: "zhipu",
  volcengine: "doubao",
}

/** The vendor whose price list a bundled price is from. */
export function setterOf(p: ModelPrice): string | undefined {
  const s = p.price_setter
  if (s === "dashscope" && vendorKey(p.model) === "qwen") return "qwen"
  return s ? (SETTER_VENDOR[s] ?? s) : undefined
}

/** Where `p` comes from, for ordering and labels. */
export function sourceKind(p: ModelPrice): Source {
  if (sourceOf(p) === "custom") return "custom"
  const seller = setterOf(p)
  return seller === "bedrock" || seller === "dashscope" ? "cloud" : "builtin"
}

/** Whether `p` is the administrator's in place of a bundled price. */
export const overrides = (p: ModelPrice) => p.source === "override"

export type PriceFilterFields = {
  vendor: string
  seller: SellerKey
  capabilities: readonly string[]
  search: readonly string[]
}

export function priceFilterFields(p: ModelPrice): PriceFilterFields {
  return {
    vendor: priceVendor(p),
    seller: sourceKind(p) === "cloud" ? "provider" : "maker",
    capabilities: capabilitiesOf(p),
    search: [p.model, vendorById.get(priceVendor(p))?.name ?? ""],
  }
}

export function matchesPriceFields(
  row: PriceFilterFields,
  filters: PriceFilters,
  except?: FilterKey
) {
  if (except !== "maker" && except !== "provider") {
    const hasSelection =
      filters.maker?.length ||
      filters.provider?.length ||
      filters.vendor?.length
    if (
      hasSelection
        ? !filters[row.seller]?.includes(row.vendor) &&
          !filters.vendor?.includes(row.vendor)
        : row.seller !== "maker"
    )
      return false
  }
  if (
    except !== "capability" &&
    filters.capability?.length &&
    !filters.capability.some((capability) =>
      row.capabilities.includes(capability)
    )
  ) {
    return false
  }
  const query = filters.q?.trim().toLowerCase()
  return (
    !query || row.search.some((value) => value.toLowerCase().includes(query))
  )
}

export function matches(price: ModelPrice, filters: PriceFilters) {
  const fields = priceFilterFields(price)
  const sellerFilter =
    filters.maker?.length || filters.provider?.length || filters.vendor?.length
  return matchesPriceFields(
    { ...fields, search: [price.model] },
    filters,
    sellerFilter ? undefined : "maker"
  )
}

/** Newest first, followed by undated models in name order. */
export function compareRelease(
  a: { model: string; release_date?: string | null },
  b: { model: string; release_date?: string | null }
) {
  return (
    (b.release_date ?? "").localeCompare(a.release_date ?? "") ||
    a.model.localeCompare(b.model)
  )
}

type SortablePrice = {
  model: string
  release_date?: string | null
  input: number | null
  output: number | null
  usageModel?: string | null
}

/** Orders prices as `sort` asks; ties by name. */
export function compare(
  sort: Sort,
  requests: Map<string, number>
): (a: SortablePrice, b: SortablePrice) => number {
  const byName = (a: SortablePrice, b: SortablePrice) =>
    a.model.localeCompare(b.model)
  const requestCount = (price: SortablePrice) =>
    price.usageModel === null
      ? -1
      : (requests.get(price.usageModel ?? price.model) ?? 0)
  switch (sort) {
    case "newest":
      return compareRelease
    case "input":
      return (a, b) => (b.input ?? -1) - (a.input ?? -1) || byName(a, b)
    case "output":
      return (a, b) => (b.output ?? -1) - (a.output ?? -1) || byName(a, b)
    case "name":
      return byName
    case "usage":
      return (a, b) => requestCount(b) - requestCount(a) || compareRelease(a, b)
  }
}
