/**
 * The upstream list's filters, kept in the URL (`?group=1&model=gpt-4o`)
 * so a filtered view survives opening an upstream and coming back, and can
 * be shared. Values of one filter combine with "or", filters with "and".
 */

import type { Upstream } from "@/api/types"
import { vendorOf } from "@/lib/vendors"
import { type Bucket, bucketOf, healthOf } from "./health"

export type UpstreamFilters = {
  q?: string
  /** Upstreams serving any of these client model names. */
  model?: string[]
  /** Vendor ids (lib/vendors.ts), or `other` for unrecognised hosts. */
  vendor?: string[]
  protocol?: string[]
  status?: Bucket[]
  /** Group ids, or `none` for upstreams in no group. */
  group?: string[]
  /**
   * Tags as `key:value`. Values of one key combine with "or", different
   * keys with "and" (region:us or region:eu, and billing:card).
   */
  tag?: string[]
}

export const FILTER_KEYS = [
  "model",
  "vendor",
  "protocol",
  "status",
  "group",
  "tag",
] as const

const list = (v: unknown): string[] | undefined => {
  const items = (Array.isArray(v) ? v : typeof v === "string" ? [v] : [])
    .map(String)
    .filter(Boolean)
  return items.length ? items : undefined
}

const BUCKETS = new Set<string>(["healthy", "issues", "disabled"])

/** The one group whose order the list follows: set when exactly one
 * real group is chosen. */
export function orderGroup(f: UpstreamFilters): number | null {
  return f.group?.length === 1 && f.group[0] !== "none"
    ? Number(f.group[0])
    : null
}

/** The one group and one model chosen, whose order the list can show
 * (each upstream's level and share); `null` unless
 * exactly one of each is chosen. With no group chosen, `only` (the one
 * group all the listed upstreams are in, if just one) stands for it:
 * choosing it would show the same upstreams. */
export function orderScope(
  f: UpstreamFilters,
  only: number | null = null
): { group: number; model: string } | null {
  const group = orderGroup(f) ?? (f.group?.length ? null : only)
  return group !== null && f.model?.length === 1
    ? { group, model: f.model[0] }
    : null
}

/** Reads the filters from the router's parsed search params. */
export function parseFilters(search: Record<string, unknown>): UpstreamFilters {
  const status = list(search.status)?.filter((s) => BUCKETS.has(s)) as
    Bucket[] | undefined
  return {
    q: typeof search.q === "string" && search.q ? search.q : undefined,
    model: list(search.model),
    vendor: list(search.vendor),
    protocol: list(search.protocol),
    status: status?.length ? status : undefined,
    group: list(search.group),
    tag: list(search.tag)?.filter((t) => t.includes(":")),
  }
}

/** `key:value` for a tag; keys compare without case. */
export function tagValue(key: string, value: string): string {
  return `${key.toLowerCase()}:${value}`
}

/** The `key:value` strings of an upstream's tags. */
export function tagValues(c: Upstream): string[] {
  return c.tags.map((t) => tagValue(t.key, t.value))
}

/** Filters in effect. */
export function activeCount(f: UpstreamFilters): number {
  return FILTER_KEYS.reduce((n, k) => n + (f[k]?.length ?? 0), 0)
}

/** Vendor id of an upstream, `other` when its host is not recognised. */
export function vendorKey(c: Upstream): string {
  return (
    vendorOf(c.provider === "generic" ? null : c.provider, c.base_url)?.id ??
    "other"
  )
}

type Context = { now: number }

/** Whether `c` passes every filter, optionally ignoring one of them. */
export function matches(
  c: Upstream,
  f: UpstreamFilters,
  ctx: Context,
  except?: (typeof FILTER_KEYS)[number]
): boolean {
  const on = (k: (typeof FILTER_KEYS)[number]) => k !== except && f[k]?.length
  if (on("model") && !c.models.some((m) => f.model!.includes(m.model)))
    return false
  if (on("vendor") && !f.vendor!.includes(vendorKey(c))) return false
  if (on("protocol") && !f.protocol!.includes(c.protocol)) return false
  if (on("status") && !f.status!.includes(bucketOf(healthOf(c, ctx.now))))
    return false
  if (on("group")) {
    const keys = c.groups.length ? c.groups.map((g) => String(g.id)) : ["none"]
    if (!keys.some((g) => f.group!.includes(g))) return false
  }
  if (on("tag")) {
    // Per key: the upstream must have one of the chosen values.
    const mine = new Set(tagValues(c))
    const byKey = new Map<string, string[]>()
    for (const t of f.tag!) {
      const key = t.slice(0, t.indexOf(":"))
      byKey.set(key, [...(byKey.get(key) ?? []), t])
    }
    for (const wanted of byKey.values())
      if (!wanted.some((t) => mine.has(t))) return false
  }
  const q = f.q?.trim().toLowerCase()
  if (q) {
    const hit =
      c.name.toLowerCase().includes(q) ||
      c.base_url.toLowerCase().includes(q) ||
      (c.remark?.toLowerCase().includes(q) ?? false) ||
      c.tags.some((t) => t.value.toLowerCase().includes(q)) ||
      c.models.some(
        (m) =>
          m.model.toLowerCase().includes(q) ||
          (m.upstream_model?.toLowerCase().includes(q) ?? false)
      )
    if (!hit) return false
  }
  return true
}
