import {
  differenceInCalendarDays,
  format,
  parseISO,
  startOfMonth,
  subDays,
  subMonths,
} from "date-fns"

type WindowDates = { from: string; to: string }
export type UsagePeriod =
  7 | 30 | 90 | "today" | "yesterday" | "thisMonth" | "prevMonth" | WindowDates

// "today" is the gateway's calendar date, independent of the browser clock.
export function usageWindow(today: string, period: UsagePeriod): WindowDates {
  if (typeof period === "object") return period
  const date = parseISO(today)
  const iso = (d: Date) => format(d, "yyyy-MM-dd")
  if (typeof period === "number")
    return { from: iso(subDays(date, period - 1)), to: today }
  if (period === "today") return { from: today, to: today }
  if (period === "yesterday") {
    const day = iso(subDays(date, 1))
    return { from: day, to: day }
  }
  const first = startOfMonth(date)
  if (period === "thisMonth") return { from: iso(first), to: today }
  return { from: iso(subMonths(first, 1)), to: iso(subDays(first, 1)) }
}

export function previousWindow(from: string, to: string): WindowDates {
  const first = parseISO(from)
  const days = differenceInCalendarDays(parseISO(to), first) + 1
  return {
    from: format(subDays(first, days), "yyyy-MM-dd"),
    to: format(subDays(first, 1), "yyyy-MM-dd"),
  }
}
