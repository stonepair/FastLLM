/**
 * Weights as tiers. Within a level, traffic is split by weight; rather
 * than typing numbers, each upstream is put in a tier: main (twice the
 * standard), standard (the default), light (half), or standby (none:
 * used only when every other upstream of its level is unavailable). The
 * stored weight is the tier's; a weight that is no tier's shows as
 * custom, nearest to a tier, until changed.
 *
 * Tiers are relative, so they mean the same in an order several models
 * share, where which upstreams make up a level depends on the model.
 *
 * No React here, so it can be tested.
 */

export const TIERS = ["main", "standard", "light", "standby"] as const
export type Tier = (typeof TIERS)[number]

/** The tiers along a slider, least traffic first. */
export const SLIDER: readonly Tier[] = ["standby", "light", "standard", "main"]

/** The weight each tier stores. */
export const WEIGHT: Record<Tier, number> = {
  main: 4,
  standard: 2,
  light: 1,
  standby: 0,
}

/** An upstream's tier from its weight as typed: exactly a tier's, or
 * `custom` with the nearest tier (0 only for 0). */
export function tierOf(weight: string): { tier: Tier; custom: boolean } {
  const w = /^\d+$/.test(weight.trim()) ? Number(weight) : WEIGHT.standard
  const exact = TIERS.find((t) => WEIGHT[t] === w)
  if (exact) return { tier: exact, custom: false }
  if (w === 0) return { tier: "standby", custom: false }
  // Nearest by ratio, never standby for an upstream that takes traffic.
  const near = (["main", "standard", "light"] as const).reduce((a, b) =>
    Math.abs(Math.log(w / WEIGHT[a])) <= Math.abs(Math.log(w / WEIGHT[b]))
      ? a
      : b
  )
  return { tier: near, custom: true }
}

/** How many of `weights` are in each tier, custom ones counted apart. */
export function tally(weights: string[]): {
  by: Record<Tier, number>
  custom: number
} {
  const by: Record<Tier, number> = {
    main: 0,
    standard: 0,
    light: 0,
    standby: 0,
  }
  let custom = 0
  for (const w of weights) {
    const t = tierOf(w)
    if (t.custom) custom++
    else by[t.tier]++
  }
  return { by, custom }
}

/** `members` with those in `ids` set to `tier`. */
export function setTier<T extends { id: number; weight: string }>(
  members: T[],
  ids: Set<number>,
  tier: Tier
): T[] {
  return members.map((m) =>
    ids.has(m.id) ? { ...m, weight: String(WEIGHT[tier]) } : m
  )
}

/** Each tier's share of a level's traffic, given the weights of its live
 * upstreams: what one upstream of each tier gets, and all of them
 * together. `null` when nothing in the level takes traffic. */
export function tierShares(
  weights: string[]
): Record<Tier, { each: number; all: number }> | null {
  const w = weights.map((x) => (/^\d+$/.test(x.trim()) ? Number(x) : 0))
  const total = w.reduce((a, b) => a + b, 0)
  if (total === 0) return null
  const out = {} as Record<Tier, { each: number; all: number }>
  for (const t of TIERS) {
    const n = weights.filter((x) => {
      const r = tierOf(x)
      return !r.custom && r.tier === t
    }).length
    out[t] = { each: WEIGHT[t] / total, all: (n * WEIGHT[t]) / total }
  }
  return out
}
