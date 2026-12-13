/**
 * The price list's filters, kept in the URL like the upstream list's
 * (`?maker=openai&capability=vision`). Values of one filter combine with
 * "or", filters with "and".
 */

import type { ModelPrice } from "@/api/types"
import { vendorOfModel } from "@/lib/vendors"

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
  /** Official prices: the maker's own (vendor ids, or `other`). */
  maker?: string[]
  /** Suppliers' prices: a cloud reselling another maker's model. The
   * two combine with "or": both are who sells it. */
  provider?: string[]
  /** What the model can do; a model passes with any of them. */
  capability?: Capability[]
  sort?: Sort
  /** `model`: one row per model, its prices folded under it. */
  view?: "model"
}

export const FILTER_KEYS = ["maker", "provider", "capability"] as const
export type FilterKey = (typeof FILTER_KEYS)[number]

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
    capability: only(search.capability, CAPABILITIES),
    view: search.view === "model" ? "model" : undefined,
    sort:
      SORTS.includes(sort as Sort) && sort !== DEFAULT_SORT
        ? (sort as Sort)
        : undefined,
  }
}

export function activeCount(f: PriceFilters): number {
  return FILTER_KEYS.reduce((n, k) => n + (f[k]?.length ?? 0), 0)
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
 * came from (the maker's own API, or Bedrock reselling it); for one of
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
  dashscope: "qwen",
  zai: "zhipu",
  volcengine: "doubao",
}

/** The vendor whose price list a bundled price is from: the maker's own
 * API, or the cloud that resells the model (Bedrock). */
export function setterOf(p: ModelPrice): string | undefined {
  const s = p.price_setter
  return s ? (SETTER_VENDOR[s] ?? s) : undefined
}

/** Whose model `p` is: for an official price, whose price list it is
 * (the maker's own); else the maker its name says. `other` when none
 * is known. The `maker` filter's value. */
export function makerOf(p: ModelPrice): string {
  return sourceKind(p) === "builtin"
    ? (setterOf(p) ?? vendorKey(p.model))
    : vendorKey(p.model)
}

/** Who resells `p`'s model when its price is a cloud's, not the
 * maker's own: the `provider` filter's value. */
export function providerOf(p: ModelPrice): string | undefined {
  return sourceKind(p) === "cloud" ? priceVendor(p) : undefined
}

/** Where `p` comes from, for ordering and labels. */
export function sourceKind(p: ModelPrice): Source {
  if (sourceOf(p) === "custom") return "custom"
  return p.price_setter === "bedrock" ? "cloud" : "builtin"
}

/** Whether `p` is the administrator's in place of a bundled price. */
export const overrides = (p: ModelPrice) => p.source === "override"

/** Whether `p` passes every filter, optionally ignoring one of them. */
export function matches(
  p: ModelPrice,
  f: PriceFilters,
  except?: FilterKey
): boolean {
  const on = (k: FilterKey) => k !== except && (f[k]?.length ?? 0) > 0
  // Who sells it: an official price, or a supplier's. Counting either
  // leaves both out, so each shows what choosing it would add.
  const seller = except === "maker" || except === "provider"
  if (!seller && (on("maker") || on("provider"))) {
    const v = providerOf(p)
    const hit = v
      ? (f.provider ?? []).includes(v)
      : (f.maker ?? []).includes(makerOf(p))
    if (!hit) return false
  }
  if (on("capability")) {
    const mine = capabilitiesOf(p)
    if (!f.capability!.some((x) => mine.includes(x))) return false
  }
  const q = f.q?.trim().toLowerCase()
  return !q || p.model.toLowerCase().includes(q)
}

/** Orders prices as `sort` asks; ties by name. */
export function compare(
  sort: Sort,
  requests: Map<string, number>
): (a: ModelPrice, b: ModelPrice) => number {
  const byName = (a: ModelPrice, b: ModelPrice) =>
    a.model.localeCompare(b.model)
  // Newest first; models with no known date after every dated one.
  const byDate = (a: ModelPrice, b: ModelPrice) =>
    (b.release_date ?? "").localeCompare(a.release_date ?? "")
  switch (sort) {
    case "newest":
      return (a, b) => byDate(a, b) || byName(a, b)
    case "input":
      return (a, b) => b.input - a.input || byName(a, b)
    case "output":
      return (a, b) => b.output - a.output || byName(a, b)
    case "name":
      return byName
    case "usage":
      return (a, b) =>
        (requests.get(b.model) ?? 0) - (requests.get(a.model) ?? 0) ||
        byDate(a, b) ||
        byName(a, b)
  }
}
