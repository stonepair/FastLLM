import type { TFunction } from "i18next"

import type { Upstream } from "@/api/types"

/** An upstream's standing, worst first: what the status column shows. */
export type Health = "disabled" | "noKey" | "tripped" | "cooling" | "healthy"

export type Tone = "success" | "warning" | "destructive" | "muted"

export const TONE: Record<Health, Tone> = {
  healthy: "success",
  cooling: "warning",
  tripped: "destructive",
  noKey: "destructive",
  disabled: "muted",
}

/** The status dot's colour for each tone. */
export const DOT: Record<Tone, string> = {
  success: "bg-success",
  warning: "bg-warning",
  destructive: "bg-destructive",
  muted: "bg-muted-foreground/40",
}

/** Status filter buckets. */
export type Bucket = "healthy" | "issues" | "disabled"

export function bucketOf(h: Health): Bucket {
  return h === "healthy" ? "healthy" : h === "disabled" ? "disabled" : "issues"
}

/** Whether the upstream's key is cooling down after a failure at `now`. */
export function isCooling(c: Upstream, now: number) {
  const until = c.runtime.cooling_until
  return until !== null && until > now
}

export function healthOf(c: Upstream, now: number): Health {
  if (!c.enabled) return "disabled"
  if (!c.key) return "noKey"
  if (c.runtime.tripped) return "tripped"
  if (isCooling(c, now)) return "cooling"
  return "healthy"
}

/** Takes traffic: enabled, with a key. */
export function isLive(c: Upstream) {
  return c.enabled && c.key !== null
}

/** "Level 1", "Level 2", ...: a failover level by its place in the
 * order. Requests go to level 1 first; the next level only when every
 * upstream of the ones before is unavailable. */
export function levelLabel(t: TFunction, rank: number) {
  return t("upstreams.level", { n: rank + 1 })
}
