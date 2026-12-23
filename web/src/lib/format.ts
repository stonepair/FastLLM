/** Small display helpers shared by pages. */

/** "in 3 minutes", "2 hours ago": `ms` (Unix milliseconds) relative to now. */
export function relativeTime(
  ms: number,
  lang: string,
  now = Date.now()
): string {
  const rtf = new Intl.RelativeTimeFormat(lang, { numeric: "auto" })
  const s = Math.round((ms - now) / 1000)
  const abs = Math.abs(s)
  if (abs < 60) return rtf.format(s, "second")
  if (abs < 3600) return rtf.format(Math.round(s / 60), "minute")
  if (abs < 86_400) return rtf.format(Math.round(s / 3600), "hour")
  return rtf.format(Math.round(s / 86_400), "day")
}

/** 812 ms, 1.4 s. */
export function duration(ms: number): string {
  return ms < 1000 ? `${Math.round(ms)} ms` : `${(ms / 1000).toFixed(1)} s`
}

/** 0.4%, 12% */
export function percent(part: number, whole: number): string {
  if (whole === 0) return "0%"
  const p = (part / whole) * 100
  return `${p < 10 ? p.toFixed(1) : Math.round(p)}%`
}

/** micro-USD as dollars: $0, $0.000006, $0.0042, $1.23, $1,234. */
export function usd(micro: number, lang: string): string {
  const v = micro / 1_000_000
  const a = Math.abs(v)
  // Enough digits that a non-zero amount never shows as $0.00.
  const digits = v === 0 ? 2 : a < 0.0001 ? 6 : a < 0.01 ? 4 : a < 100 ? 2 : 0
  return new Intl.NumberFormat(lang, {
    style: "currency",
    currency: "USD",
    currencyDisplay: "narrowSymbol",
    minimumFractionDigits: digits,
    maximumFractionDigits: digits,
  }).format(v)
}

/** A ratio in parts per million as a multiplier: 1×, 1.5×, 0.8×. */
export function ratio(ppm: number, digits = 3): string {
  const v = ppm / 1_000_000
  return `${Number(v.toFixed(digits))}×`
}

/** "2026-11-27 15:54:02": `ms` (Unix milliseconds) in local time. */
export function dateTime(ms: number): string {
  const d = new Date(ms)
  const p = (n: number) => String(n).padStart(2, "0")
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`
}

/** A balance to the cent, as a wallet shows it: $101.26, $0.00. Below a
 * cent, the finer `usd` form so it never reads $0.00. */
export function money(micro: number, lang: string): string {
  if (micro !== 0 && Math.abs(micro) < 10_000) return usd(micro, lang)
  return new Intl.NumberFormat(lang, {
    style: "currency",
    currency: "USD",
    currencyDisplay: "narrowSymbol",
    minimumFractionDigits: 2,
    maximumFractionDigits: 2,
  }).format(micro / 1_000_000)
}

export function exactCny(micro: number, lang: string): string {
  return new Intl.NumberFormat(lang, {
    style: "currency",
    currency: "CNY",
    currencyDisplay: "narrowSymbol",
    minimumFractionDigits: micro % 1_000_000 === 0 ? 0 : 2,
    maximumFractionDigits: 6,
  }).format(micro / 1_000_000)
}

/** USD with up to six decimal places, for exact balance adjustments. */
export function exactUsd(micro: number, lang: string, minDigits = 2): string {
  return new Intl.NumberFormat(lang, {
    style: "currency",
    currency: "USD",
    currencyDisplay: "narrowSymbol",
    minimumFractionDigits: minDigits,
    maximumFractionDigits: 6,
  }).format(micro / 1_000_000)
}

/** An order's cash amount in its charge currency's minor units. */
export function paymentAmount(cents: number, currency: string, lang: string) {
  return new Intl.NumberFormat(lang, {
    style: "currency",
    currency,
    currencyDisplay: "narrowSymbol",
  }).format(cents / 100)
}
