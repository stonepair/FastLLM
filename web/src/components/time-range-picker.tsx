/**
 * Picks the time span a list covers, after a log viewer's range menu:
 * past N minutes to a year, calendar periods (today, this week, …)
 * beside the one before, a custom range typed in or picked on a calendar,
 * and live.
 * Built from shadcn's Popover, Command and Calendar.
 */

import { useRef, useState } from "react"
import type { Locale } from "date-fns"
import { CalendarDays, ChevronDown } from "lucide-react"
import { useTranslation } from "react-i18next"
import type { DateRange } from "react-day-picker"
import { enUS, zhCN } from "date-fns/locale"

import { Button } from "@/components/ui/button"
import { Calendar } from "@/components/ui/calendar"
import { Field, FieldError, FieldLabel } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import {
  Command,
  CommandGroup,
  CommandItem,
  CommandList,
  CommandSeparator,
} from "@/components/ui/command"
import {
  InputGroup,
  InputGroupAddon,
  InputGroupInput,
} from "@/components/ui/input-group"
import { Popover, PopoverAnchor, PopoverContent } from "@/components/ui/popover"
import {
  beyondRetention,
  bounds,
  formatStamp,
  parseRange,
  parseStamp,
  PERIODS,
  RELATIVE,
  sameRange,
  shortCode,
  type TimeRange,
} from "@/lib/time-range"
import { cn } from "@/lib/utils"

/** The short code in its little box, as on each row and the button. */
function Code({ children }: { children: string }) {
  return (
    <span className="inline-flex h-5 min-w-9 shrink-0 items-center justify-center rounded border bg-muted/60 px-1 font-mono text-[11px] text-muted-foreground">
      {children}
    </span>
  )
}

export function TimeRangePicker({
  value,
  onChange,
  now,
  retentionDays,
  retentionNote,
}: {
  value: TimeRange
  onChange: (r: TimeRange) => void
  /** When the range was picked: what "past …" counts back from. */
  now: number
  /** Days of logs kept; 0 keeps them forever. */
  retentionDays?: number
  /** What is kept that long, for the note (request logs by default). */
  retentionNote?: (days: number) => string
}) {
  const { t, i18n } = useTranslation()
  const [open, setOpen] = useState(false)
  const [picking, setPicking] = useState(false)
  const zh = i18n.language.startsWith("zh")

  const pick = (r: TimeRange) => {
    onChange(r)
    setOpen(false)
    setPicking(false)
  }
  const { since, until } = bounds(value, now)
  const label =
    value.kind === "live"
      ? t("timeRange.live")
      : `${formatStamp(since)} – ${formatStamp(until ?? now)}`
  const kept = retentionDays ?? 0
  // What is being typed over the range; null while not editing.
  const [draft, setDraft] = useState<string | null>(null)
  const anchor = useRef<HTMLDivElement>(null)
  const typed = draft === null ? null : parseRange(draft)
  const row = (r: TimeRange, text: string) => (
    <CommandItem
      key={JSON.stringify(r)}
      value={`${shortCode(r, now)} ${text}`}
      data-checked={sameRange(r, value)}
      onSelect={() => pick(r)}
      className="gap-2.5 data-[checked=true]:text-primary"
    >
      <Code>{shortCode(r, now)}</Code>
      <span className="truncate">{text}</span>
    </CommandItem>
  )

  return (
    <Popover
      open={open}
      onOpenChange={(o) => {
        setOpen(o)
        if (!o) setPicking(false)
      }}
    >
      {/* The range itself is text: a click both edits it and opens the
          presets below, so you can type over it and press Enter, or pick. */}
      <PopoverAnchor asChild>
        <InputGroup
          ref={anchor}
          // Calm while editing: no focus ring or accent border, so the
          // box reads as one quiet control with its menu.
          className="w-auto cursor-pointer bg-card"
          data-invalid={draft !== null && typed === null ? true : undefined}
        >
          <InputGroupAddon className="pl-1.5">
            {value.kind === "live" ? (
              <span className="flex h-5 min-w-9 items-center justify-center">
                <span className="size-2 rounded-full bg-success" aria-hidden />
              </span>
            ) : (
              <Code>{shortCode(value, now)}</Code>
            )}
          </InputGroupAddon>
          <InputGroupInput
            aria-label={t("timeRange.label")}
            aria-haspopup="listbox"
            aria-expanded={open}
            aria-invalid={draft !== null && typed === null ? true : undefined}
            // As wide as its text, like a label, while staying editable.
            className="[field-sizing:content] w-auto min-w-0 tabular-nums"
            value={draft ?? label}
            onFocus={(e) => {
              if (value.kind !== "live") setDraft(label)
              e.currentTarget.select()
              setOpen(true)
            }}
            onClick={() => setOpen(true)}
            onChange={(e) => {
              setDraft(e.target.value)
              setOpen(true)
            }}
            // Leaving the field for the menu keeps the menu; it closes
            // itself when you leave both.
            onBlur={() => setDraft(null)}
            onKeyDown={(e) => {
              if (e.key === "Escape") {
                setDraft(null)
                setOpen(false)
                e.currentTarget.blur()
              } else if (e.key === "Enter" && typed) {
                pick({ kind: "custom", ...typed })
                setDraft(null)
                e.currentTarget.blur()
              } else if (e.key === "ArrowDown") {
                // Into the list, as with a combobox.
                e.preventDefault()
                setOpen(true)
                requestAnimationFrame(() =>
                  document
                    .querySelector<HTMLElement>("[data-time-range-list]")
                    ?.focus()
                )
              }
            }}
          />
          {/* Part of the box, not a button of its own: a click anywhere
              here edits the range and opens the menu. */}
          <InputGroupAddon align="inline-end" className="pr-2">
            <ChevronDown
              aria-hidden
              className={cn(
                "text-muted-foreground transition-transform",
                open && "rotate-180"
              )}
            />
          </InputGroupAddon>
        </InputGroup>
      </PopoverAnchor>
      <PopoverContent
        align="start"
        className="w-auto p-0"
        // Opened from the field: typing stays there.
        onOpenAutoFocus={(e) => e.preventDefault()}
        // A click back in the field is not "outside".
        onInteractOutside={(e) => {
          if (anchor.current?.contains(e.target as Node)) e.preventDefault()
        }}
      >
        {picking ? (
          <CustomRange
            value={value.kind === "custom" ? value : bounds(value, now)}
            now={now}
            locale={zh ? zhCN : enUS}
            onCancel={() => setPicking(false)}
            onApply={(from, to) => pick({ kind: "custom", from, to })}
          />
        ) : (
          <Command className="w-80" data-time-range-list tabIndex={-1}>
            <CommandList className="max-h-[min(70vh,34rem)]">
              <CommandGroup>
                {RELATIVE.map((r) =>
                  row(
                    { kind: "relative", key: r.key },
                    t(`timeRange.past.${r.key}`)
                  )
                )}
              </CommandGroup>
              <CommandSeparator />
              <CommandGroup>
                <div className="grid grid-cols-2 gap-x-1">
                  {PERIODS.flat().map((p) =>
                    row({ kind: "period", key: p }, t(`timeRange.period.${p}`))
                  )}
                </div>
              </CommandGroup>
              <CommandSeparator />
              <CommandGroup>
                <CommandItem
                  value="custom"
                  data-checked={value.kind === "custom"}
                  onSelect={() => setPicking(true)}
                  className="gap-2.5 data-[checked=true]:text-primary"
                >
                  <span className="flex h-5 min-w-9 items-center justify-center">
                    <CalendarDays />
                  </span>
                  {t("timeRange.custom")}
                </CommandItem>
                <CommandItem
                  value="live"
                  data-checked={value.kind === "live"}
                  onSelect={() => pick({ kind: "live" })}
                  className="gap-2.5 data-[checked=true]:text-primary"
                >
                  <span className="flex h-5 min-w-9 items-center justify-center">
                    <span className="relative flex size-2">
                      <span
                        aria-hidden
                        className="absolute inline-flex size-full animate-ping rounded-full bg-success opacity-50 motion-reduce:hidden"
                      />
                      <span
                        aria-hidden
                        className="relative inline-flex size-2 rounded-full bg-success"
                      />
                    </span>
                  </span>
                  {t("timeRange.live")}
                  <span className="ml-auto pr-5 text-xs text-muted-foreground">
                    {t("timeRange.liveHint")}
                  </span>
                </CommandItem>
              </CommandGroup>
              {kept > 0 && (
                <p
                  className={cn(
                    "border-t px-3 py-2 text-xs text-muted-foreground",
                    beyondRetention(value, now, kept) && "text-warning"
                  )}
                >
                  {retentionNote?.(kept) ??
                    t("timeRange.retention", { days: kept })}
                </p>
              )}
            </CommandList>
          </Command>
        )}
      </PopoverContent>
    </Popover>
  )
}

/**
 * A custom range: start and end typed as `YYYY-MM-DD HH:mm`, like any
 * text, or filled from the calendar (a start day at 00:00, an end day
 * at 23:59). The calendar follows what is typed.
 */
function CustomRange({
  value,
  now,
  locale,
  onCancel,
  onApply,
}: {
  value: { since?: number; until?: number; from?: number; to?: number }
  now: number
  locale: Locale
  onCancel: () => void
  onApply: (from: number, to: number) => void
}) {
  const { t } = useTranslation()
  const start = value.from ?? value.since ?? now - 86_400_000
  const end = value.to ?? value.until ?? now
  const [fromText, setFromText] = useState(formatStamp(start))
  // The month shown: the arrows move it, and a typed start jumps to it.
  const [month, setMonth] = useState(() => new Date(start))
  const [toText, setToText] = useState(formatStamp(end))
  const from = parseStamp(fromText)
  const to = parseStamp(toText)
  const order = from !== null && to !== null && from >= to
  const ok = from !== null && to !== null && !order
  const days: DateRange | undefined =
    from !== null
      ? { from: new Date(from), to: to !== null ? new Date(to) : undefined }
      : undefined

  // A day picked on the calendar keeps the time typed for it, or takes
  // the start or end of the day.
  const onDays = (r: DateRange | undefined) => {
    const at = (day: Date, keep: number | null, h: number, m: number) => {
      const d = new Date(day)
      if (keep !== null) {
        const k = new Date(keep)
        d.setHours(k.getHours(), k.getMinutes(), 0, 0)
      } else d.setHours(h, m, 0, 0)
      return d.getTime()
    }
    if (r?.from) setFromText(formatStamp(at(r.from, from, 0, 0)))
    if (r?.to) setToText(formatStamp(at(r.to, to, 23, 59)))
  }
  const err = (text: string, parsed: number | null) =>
    parsed === null && text.trim() !== "" ? t("timeRange.badTime") : undefined

  return (
    <form
      className="flex flex-col"
      onSubmit={(e) => {
        e.preventDefault()
        if (ok) onApply(from, to)
      }}
    >
      <div className="grid grid-cols-2 gap-3 border-b p-3">
        <Field data-invalid={Boolean(err(fromText, from)) || undefined}>
          <FieldLabel htmlFor="tr-from">{t("timeRange.from")}</FieldLabel>
          <Input
            id="tr-from"
            className="font-mono tabular-nums"
            value={fromText}
            onChange={(e) => {
              setFromText(e.target.value)
              const at = parseStamp(e.target.value)
              if (at !== null) setMonth(new Date(at))
            }}
            placeholder="2026-11-27 09:00"
            aria-invalid={Boolean(err(fromText, from)) || undefined}
            autoFocus
          />
          <FieldError>{err(fromText, from)}</FieldError>
        </Field>
        <Field data-invalid={Boolean(err(toText, to) || order) || undefined}>
          <FieldLabel htmlFor="tr-to">{t("timeRange.to")}</FieldLabel>
          <Input
            id="tr-to"
            className="font-mono tabular-nums"
            value={toText}
            onChange={(e) => setToText(e.target.value)}
            placeholder="2026-11-28 18:00"
            aria-invalid={Boolean(err(toText, to) || order) || undefined}
          />
          <FieldError>
            {err(toText, to) ?? (order ? t("timeRange.badOrder") : undefined)}
          </FieldError>
        </Field>
      </div>
      <Calendar
        mode="range"
        numberOfMonths={2}
        weekStartsOn={1}
        locale={locale}
        selected={days}
        onSelect={onDays}
        month={month}
        onMonthChange={setMonth}
        disabled={{ after: new Date(now) }}
      />
      <div className="flex items-center justify-between gap-2 border-t p-2 pl-3">
        <span className="text-xs text-muted-foreground">
          {t("timeRange.typeHint")}
        </span>
        <div className="flex gap-2">
          <Button type="button" variant="ghost" size="sm" onClick={onCancel}>
            {t("common.cancel")}
          </Button>
          <Button type="submit" size="sm" disabled={!ok}>
            {t("timeRange.apply")}
          </Button>
        </div>
      </div>
    </form>
  )
}
