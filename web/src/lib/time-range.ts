/**
 * Time ranges for the request log: relative ones ("past 24 hours"),
 * calendar periods ("this week", "prev month"), a custom range, and
 * live (the last hour, refreshed). Each resolves to `[since, until)` in
 * Unix milliseconds, `until` open for ranges that run up to now.
 */

import {
  endOfDay,
  startOfDay,
  startOfMonth,
  startOfWeek,
  startOfYear,
  subDays,
  subMonths,
  subWeeks,
  subYears,
} from "date-fns"

const MIN = 60_000
const HOUR = 60 * MIN
const DAY = 24 * HOUR

/** "Past …": up to now. */
export const RELATIVE = [
  { key: "15m", ms: 15 * MIN },
  { key: "30m", ms: 30 * MIN },
  { key: "1h", ms: HOUR },
  { key: "3h", ms: 3 * HOUR },
  { key: "1d", ms: DAY },
  { key: "2d", ms: 2 * DAY },
  { key: "1w", ms: 7 * DAY },
  { key: "1mo", ms: 30 * DAY },
  { key: "1y", ms: 365 * DAY },
] as const

/** Calendar periods, each beside the one before it. Weeks start Monday. */
export const PERIODS = [
  ["today", "yesterday"],
  ["thisWeek", "prevWeek"],
  ["thisMonth", "prevMonth"],
  ["thisYear", "prevYear"],
] as const

export type RelativeKey = (typeof RELATIVE)[number]["key"]
export type PeriodKey = (typeof PERIODS)[number][number]

export type TimeRange =
  | { kind: "relative"; key: RelativeKey }
  | { kind: "period"; key: PeriodKey }
  /** `[from, to)`, Unix milliseconds, to the minute. */
  | { kind: "custom"; from: number; to: number }
  /** The last hour, refreshed every few seconds. */
  | { kind: "live" }

export const DEFAULT_RANGE: TimeRange = { kind: "relative", key: "1d" }

/** How far back live looks. */
export const LIVE_MS = HOUR

/** `[since, until)` for `r` at `now`; `until` undefined runs to now. */
export function bounds(
  r: TimeRange,
  now: number
): { since: number; until?: number } {
  const week = { weekStartsOn: 1 as const }
  const d = new Date(now)
  switch (r.kind) {
    case "relative":
      return {
        since: now - RELATIVE.find((x) => x.key === r.key)!.ms,
      }
    case "live":
      return { since: now - LIVE_MS }
    case "custom":
      return { since: r.from, until: r.to }
    case "period": {
      const span = (from: Date, to?: Date) => ({
        since: from.getTime(),
        until: to?.getTime(),
      })
      switch (r.key) {
        case "today":
          return span(startOfDay(d))
        case "yesterday":
          return span(startOfDay(subDays(d, 1)), startOfDay(d))
        case "thisWeek":
          return span(startOfWeek(d, week))
        case "prevWeek":
          return span(startOfWeek(subWeeks(d, 1), week), startOfWeek(d, week))
        case "thisMonth":
          return span(startOfMonth(d))
        case "prevMonth":
          return span(startOfMonth(subMonths(d, 1)), startOfMonth(d))
        case "thisYear":
          return span(startOfYear(d))
        case "prevYear":
          return span(startOfYear(subYears(d, 1)), startOfYear(d))
      }
    }
  }
}

/**
 * The short code beside each choice, after the reference: the range's
 * length, "21h" for today at 21:28, "6d" for this week on a Saturday.
 */
export function shortCode(r: TimeRange, now: number): string {
  if (r.kind === "relative") return r.key
  if (r.kind === "live") return "live"
  const { since, until } = bounds(r, now)
  const ms = (until ?? now) - since
  if (ms < DAY) return `${Math.max(1, Math.floor(ms / HOUR))}h`
  if (ms < 60 * DAY) return `${Math.round(ms / DAY)}d`
  if (ms < 360 * DAY) return `${Math.round(ms / (30 * DAY))}mo`
  return `${Math.round(ms / (365 * DAY))}y`
}

/** The range spans further back than logs are kept. */
export function beyondRetention(
  r: TimeRange,
  now: number,
  retentionDays: number
): boolean {
  if (retentionDays === 0) return false
  return bounds(r, now).since < now - retentionDays * DAY
}

/** `2026-11-27 21:28`, local time: how ranges are shown and typed. */
export function formatStamp(ms: number): string {
  const d = new Date(ms)
  const p = (n: number) => String(n).padStart(2, "0")
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`
}

/**
 * A typed local time: `2026-11-27 21:28`, `2026-11-27T21:28`, seconds
 * allowed, or a bare date (midnight). `null` when it is not one.
 */
export function parseStamp(text: string): number | null {
  const m =
    /^\s*(\d{4})-(\d{1,2})-(\d{1,2})(?:[ T](\d{1,2}):(\d{2})(?::(\d{2}))?)?\s*$/.exec(
      text
    )
  if (!m) return null
  const [y, mo, d, h = "0", mi = "0", s = "0"] = m.slice(1)
  const t = new Date(+y, +mo - 1, +d, +h, +mi, +s)
  // Reject what Date rolls over (2026-02-30, 25:00).
  if (
    t.getFullYear() !== +y ||
    t.getMonth() !== +mo - 1 ||
    t.getDate() !== +d ||
    t.getHours() !== +h ||
    t.getMinutes() !== +mi
  )
    return null
  return t.getTime()
}

/**
 * A typed range: two times (`2026-11-27 21:28`, or bare dates) joined
 * by a dash, a tilde or "to". A bare end date runs to the end of that
 * day. `null` when it is not one, or ends before it starts.
 */
export function parseRange(text: string): { from: number; to: number } | null {
  const parts = text.split(/\s+(?:[–—~-]|to|至|到)\s+|\s*[–—~]\s*/)
  if (parts.length !== 2) return null
  const from = parseStamp(parts[0])
  let to = parseStamp(parts[1])
  if (to !== null && !/\d:\d/.test(parts[1])) to = endOfDay(to).getTime() + 1
  if (from === null || to === null || from >= to) return null
  return { from, to }
}

/** For the URL: `1d`, `today`, `live`, or `2026-11-01T09:00..2026-11-28T18:30`. */
export function rangeToParam(r: TimeRange): string {
  if (r.kind === "relative" || r.kind === "period") return r.key
  if (r.kind === "live") return "live"
  const at = (ms: number) => formatStamp(ms).replace(" ", "T")
  return `${at(r.from)}..${at(r.to)}`
}

export function rangeFromParam(v: unknown): TimeRange | undefined {
  if (typeof v !== "string") return undefined
  if (v === "live") return { kind: "live" }
  const rel = RELATIVE.find((x) => x.key === v)
  if (rel) return { kind: "relative", key: rel.key }
  const per = PERIODS.flat().find((x) => x === v)
  if (per) return { kind: "period", key: per }
  const [a, b] = v.split("..")
  if (a !== undefined && b !== undefined) {
    const from = parseStamp(a)
    let to = parseStamp(b)
    // A bare end date means the whole of that day.
    if (to !== null && !b.includes("T")) to = endOfDay(to).getTime() + 1
    if (from !== null && to !== null && from < to)
      return { kind: "custom", from, to }
  }
  return undefined
}

export function sameRange(a: TimeRange, b: TimeRange): boolean {
  if (a.kind !== b.kind) return false
  if (a.kind === "custom" && b.kind === "custom")
    return a.from === b.from && a.to === b.to
  if ("key" in a && "key" in b) return a.key === b.key
  return true
}
