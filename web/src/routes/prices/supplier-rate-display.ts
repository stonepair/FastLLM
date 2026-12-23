import type { TFunction } from "i18next"

export const quoteColumns = [
  "input",
  "output",
  "cacheRead",
  "cacheWrite",
  "extras",
] as const
export type QuoteColumn = (typeof quoteColumns)[number]
export type QuoteRate = {
  kind: string
  conditions: Record<string, string | number | boolean | string[] | null>
} & (
  { currency: "USD" | "CNY"; amount: string; unit: string } | { text: string }
)

export function quoteColumn(kind: string): QuoteColumn {
  if (/^cacheWrite\d+[mh]$/.test(kind)) return "cacheWrite"
  return quoteColumns.find((column) => column === kind) ?? "extras"
}

const amountFormat = new Intl.NumberFormat("en-US", {
  style: "currency",
  currency: "USD",
  minimumFractionDigits: 2,
  maximumFractionDigits: 15,
})
const integerAmountFormat = new Intl.NumberFormat("en-US", {
  style: "currency",
  currency: "USD",
  maximumFractionDigits: 0,
})

export function displayAmount(amount: string, currency: "USD" | "CNY" = "USD") {
  if (currency === "CNY") {
    const value = Number(amount)
    return new Intl.NumberFormat("zh-CN", {
      style: "currency",
      currency,
      currencyDisplay: "narrowSymbol",
      minimumFractionDigits: Number.isInteger(value) ? 0 : 2,
      maximumFractionDigits: 15,
    }).format(value)
  }
  const value = Number(amount)
  return (Number.isInteger(value) ? integerAmountFormat : amountFormat).format(
    value
  )
}

export function displayUnit(unit: string, t: TFunction) {
  switch (unit.trim().toLowerCase()) {
    case "image":
    case "images processed":
    case "input images":
      return t("prices.supplierQuotes.units.image")
    case "s":
    case "seconds":
      return t("prices.supplierQuotes.units.second")
    case "char":
      return t("prices.supplierQuotes.units.character")
    case "request":
    case "requests":
    case "text requests":
      return t("prices.supplierQuotes.units.request")
    case "search":
      return t("prices.supplierQuotes.units.search")
    case "message":
      return t("prices.supplierQuotes.units.message")
    case "hour":
    case "hours":
    case "1 hour":
    case "1/hour":
      return t("prices.supplierQuotes.units.hour")
    case "1/day":
      return t("prices.supplierQuotes.units.day")
    case "1/month":
      return t("prices.supplierQuotes.units.month")
    case "model/month":
      return t("prices.supplierQuotes.units.modelMonth")
    case "1":
      return t("prices.supplierQuotes.units.unit")
    default:
      return unit
  }
}

export function displayPublishedText(
  text: string,
  column: unknown,
  t: TFunction
) {
  switch (text) {
    case "50% of standard API rates":
      return t("prices.supplierQuotes.halfStandardRate")
    case "Free":
      return t("prices.supplierQuotes.freeRate")
    case "No separate price published":
      return t("prices.supplierQuotes.unpublishedRate")
    case "Limited-time Free":
      return t("prices.supplierQuotes.limitedFreeRate")
  }
  const countRate = text.trim().match(/^(\$[\d,.]+)\s*\/\s*([\d,]+) count$/i)
  if (countRate) {
    return `${countRate[1]} / ${countRate[2] === "1" ? "" : `${countRate[2]} `}${displayUnit("1", t)}`
  }
  if (
    /^\$[\d,.]+$/.test(text.trim()) &&
    typeof column === "string" &&
    /\/\s*1 count\b/i.test(column)
  ) {
    return `${text.trim()} / ${displayUnit("1", t)}`
  }
  return text
}

type ExtraGroup =
  | "batch"
  | "image"
  | "video"
  | "audio"
  | "search"
  | "request"
  | "reasoning"
  | "training"
  | "capacity"
  | "storage"
  | "other"

export function extraGroup(rate: QuoteRate): ExtraGroup {
  if (rate.kind === "batch") return "batch"
  const text = [
    rate.kind,
    rate.conditions.Feature,
    rate.conditions.meter,
    rate.conditions.usage,
  ].join(" ")
  if (/train|tun(e|ing)|reinforcement/i.test(text)) return "training"
  if (/storage/i.test(text)) return "storage"
  if (/provisioned|hosting|throughput/i.test(text)) return "capacity"
  if (/websearch|search|grounding/i.test(text)) return "search"
  if (/imag(e|en)|caption|try.on/i.test(text)) return "image"
  if (/video/i.test(text)) return "video"
  if (/speech|audio|transcri|realtime|clientMessage/i.test(text)) return "audio"
  if (/reasoning/i.test(text)) return "reasoning"
  if (/request|interpreter|session/i.test(text)) return "request"
  return "other"
}

export function commonScope(rates: QuoteRate[], t: TFunction) {
  const scopes = new Set(
    rates.map(({ conditions }) => scopeOf(conditions, t).join(" · "))
  )
  return scopes.size === 1 ? ([...scopes][0] ?? "") : ""
}

function meterOf({ usage, meter }: QuoteRate["conditions"]) {
  if (typeof usage === "string") return usage
  return typeof meter === "string" ? meter : ""
}

const cacheWriteModality = /^(\d+[mh])\s+(batch\s+)?(?:cache\s+)?write\b/i

export function cacheWriteDuration(rate: QuoteRate) {
  if (quoteColumn(rate.kind) !== "cacheWrite") return
  const duration = rate.kind.match(/^cacheWrite(\d+[mh])$/)?.[1]
  if (duration) return duration
  const { modality } = rate.conditions
  if (typeof modality === "string") {
    const term = modality.match(cacheWriteModality)?.[1]
    if (term) return term.toLowerCase()
  }
  const meter = meterOf(rate.conditions)
  return meter
    .match(/(?:cache_write_tokens_|cache[-_ ]write[-_ ]|cdwr)(\d+[mh])\b/i)?.[1]
    ?.toLowerCase()
}

function scopeOf(conditions: QuoteRate["conditions"], t: TFunction) {
  const {
    region,
    Region,
    tier,
    tabs,
    ["Request Type"]: requestType,
  } = conditions
  const meter = meterOf(conditions)
  const locality = /\b(?:data\s*zone|dzone|dzn|dz)\b/i.test(meter)
    ? "dataZone"
    : /\b(?:regional|regnl)\b/i.test(meter)
      ? "regional"
      : /(?:^|[\s_-])(?:global|glbl|gl)(?=[\s_-]|$)/i.test(meter)
        ? "global"
        : ""
  const mode = /(?:^|[\s_-])batch(?=[\s_-]|$)/i.test(meter) ? "Batch" : ""
  const deployment = locality && t(`prices.supplierQuotes.scopes.${locality}`)
  return [
    ...new Set(
      [region ?? Region, tier, tabs, requestType, deployment, mode]
        .filter(
          (value): value is string => typeof value === "string" && value !== ""
        )
        .map((value) => {
          if (value === "Batch requests") return "Batch"
          if (value === "Online requests") return "Online"
          return value
        })
    ),
  ]
}

const rateLabels = new Set([
  "reasoning",
  "audioInput",
  "audioOutput",
  "webSearch",
  "request",
  "image",
  "transcription",
  "speechInput",
  "speechOutput",
  "realtime",
  "clientMessage",
  "video",
])

const dayOrder = [
  "monday",
  "tuesday",
  "wednesday",
  "thursday",
  "friday",
  "saturday",
  "sunday",
]

function utcTime(value: number) {
  const digits = String(value).padStart(4, "0")
  return `${digits.slice(0, -2)}:${digits.slice(-2)}`
}

export function rateConditions(
  rate: QuoteRate,
  scope: string,
  t: TFunction,
  locale: string
) {
  const c = rate.conditions
  const k = `prices.supplierQuotes.conditions` as const
  const parts: string[] = []
  const rateScope = scopeOf(c, t).join(" · ")
  if (rateScope && rateScope !== scope) parts.push(rateScope)

  const duration = cacheWriteDuration(rate)
  if (duration) {
    parts.push(
      t(duration.endsWith("h") ? `${k}.hours` : `${k}.minutes`, {
        count: Number(duration.slice(0, -1)),
      })
    )
  }
  const meter = meterOf(c)
  const modality = typeof c.modality === "string" ? c.modality : ""
  const durationModality = duration && modality.match(cacheWriteModality)
  if (durationModality) {
    if (durationModality[2] && !/batch/i.test(rateScope)) parts.push("Batch")
  } else if (
    modality &&
    !/^(inputk?|output|cache tokens|cache hit|cache read|cached input \(read\)|cache write)\**$/i.test(
      modality
    )
  ) {
    parts.push(
      modality
        .replace(/^(input|output)\b[: ]+\(?([^()]+)\)?$/i, "$2")
        .replace(/\s*[*†‡]+$/, "")
    )
  }
  if (typeof c.Feature === "string")
    parts.push(c.Feature.replace(/\s*[*†‡]+$/, ""))
  if (typeof c.Method === "string")
    parts.push(c.Method.replace(/\s*[*†‡]+$/, ""))
  if (/long[_ -](?:ctx|context)|\bloco\b/i.test(meter))
    parts.push(t(`${k}.longContext`))
  if (/\bshco\b/i.test(meter)) parts.push(t(`${k}.shortContext`))

  const number = new Intl.NumberFormat(locale)
  const floor = c.min_prompt_tokens ?? c.min_tokens
  const ceil = c.max_tokens_exclusive
  if (typeof ceil === "number" && typeof floor === "number" && floor > 0) {
    parts.push(
      t(`${k}.tokenRange`, {
        min: number.format(floor),
        max: number.format(ceil - 1),
      })
    )
  } else if (typeof ceil === "number") {
    parts.push(t(`${k}.tokenMax`, { max: number.format(ceil - 1) }))
  } else if (typeof floor === "number" && floor > 0) {
    parts.push(t(`${k}.tokenMin`, { min: number.format(floor) }))
  }
  if (typeof c.column === "string") {
    const band = c.column.match(
      /(<=|=<|≥|≤|>|<)\s*([\d.,]+\s*[KMB]?)\s*(?:input )?tokens/i
    )
    if (band)
      parts.push(`${band[1].replace(/<=|=</, "≤")} ${band[2].trim()} Token`)
    if (/CodeMender/i.test(c.column)) parts.push("CodeMender")
  }
  if (Array.isArray(c.utc_days)) {
    const scheduledDays = c.utc_days
    const days = dayOrder.filter((day) => scheduledDays.includes(day))
    if (days.length === 5 && days[4] === "friday")
      parts.push(t(`${k}.weekdays`))
    else if (days.length === 2 && days[0] === "saturday")
      parts.push(t(`${k}.weekends`))
    else if (days.length > 0 && days.length < 7) {
      const dayFormat = new Intl.DateTimeFormat(locale, {
        weekday: "short",
        timeZone: "UTC",
      })
      parts.push(
        days
          .map((day) =>
            dayFormat.format(
              new Date(Date.UTC(2024, 0, 1 + dayOrder.indexOf(day)))
            )
          )
          .join(" / ")
      )
    }
  }
  if (typeof c.utc_start === "number" && typeof c.utc_end === "number") {
    parts.push(
      `${utcTime(c.utc_start)}–${c.utc_end === 0 && c.utc_start > 0 ? "24:00" : utcTime(c.utc_end)} UTC`
    )
  }
  if (
    typeof c.begin === "string" &&
    typeof c.end === "string" &&
    (c.begin !== "0" || c.end !== "Inf")
  ) {
    parts.push(c.end === "Inf" ? `≥ ${c.begin}` : `${c.begin}–${c.end}`)
  }
  for (const key of ["resolution", "size", "Output Resolution"] as const) {
    if (typeof c[key] === "string")
      parts.push(c[key].replace(/(\d)x(?=\d)/gi, "$1 × "))
  }
  for (const key of [
    "mode",
    "quality",
    "option",
    "style",
    "operation",
  ] as const) {
    if (typeof c[key] === "string") {
      const value = c[key]
        .replaceAll("-", "_")
        .replaceAll(" ", "_")
        .toLowerCase()
      parts.push(
        t(`prices.supplierQuotes.values.${value}`, {
          defaultValue: c[key].replaceAll("_", " "),
        })
      )
    }
  }
  for (const key of [
    "video_input",
    "audio",
    "streaming",
    "voice_control",
  ] as const) {
    if (typeof c[key] === "boolean") parts.push(t(`${k}.${key}_${c[key]}`))
  }
  if (c.rate_kind === "add_on") parts.push(t(`${k}.surcharge`))
  if (typeof c.duration_over_seconds === "number")
    parts.push(t(`${k}.longerThan`, { count: c.duration_over_seconds }))
  if (typeof c.min_pixels === "number" || typeof c.max_pixels === "number") {
    const min =
      typeof c.min_pixels === "number" ? number.format(c.min_pixels) : undefined
    const max =
      typeof c.max_pixels === "number" ? number.format(c.max_pixels) : undefined
    parts.push(
      `${min && max ? `${min}–${max}` : min ? `≥ ${min}` : `≤ ${max}`} px`
    )
  }
  if (rateLabels.has(rate.kind))
    parts.unshift(
      t(`prices.supplierQuotes.rates.${rate.kind}`, { defaultValue: rate.kind })
    )
  return [...new Set(parts)].join(" · ")
}

export function primaryRate(
  entries: { rate: QuoteRate; condition: string }[],
  column: QuoteColumn
) {
  const standard = entries.filter(
    ({ rate, condition }) => rate.kind === column && !condition
  )
  if (standard.length === 1) return standard[0]
  const initialContextBand = entries.filter(
    ({ rate }) =>
      rate.kind === column &&
      (rate.conditions.min_tokens == null ||
        rate.conditions.min_tokens === 0) &&
      typeof rate.conditions.max_tokens_exclusive === "number" &&
      Object.keys(rate.conditions).every(
        (key) => key === "min_tokens" || key === "max_tokens_exclusive"
      )
  )
  if (initialContextBand.length === 1) return initialContextBand[0]
  if (entries.length === 1) return entries[0]
  const amounts = new Set(
    entries.map(({ rate }) =>
      "text" in rate
        ? rate.text
        : `${rate.currency} ${rate.amount} / ${rate.unit}`
    )
  )
  return amounts.size === 1 ? entries[0] : undefined
}

export function comparableRateRange(rates: QuoteRate[]) {
  const first = rates[0]
  if (!first || "text" in first) return
  let min = Number(first.amount)
  let max = min
  for (const rate of rates) {
    if (
      "text" in rate ||
      rate.unit !== first.unit ||
      rate.currency !== first.currency
    )
      return
    const amount = Number(rate.amount)
    if (!Number.isFinite(amount)) return
    min = Math.min(min, amount)
    max = Math.max(max, amount)
  }
  return {
    min,
    max,
    unit: first.unit,
    ...(first.currency === "CNY" ? { currency: first.currency } : {}),
  }
}
