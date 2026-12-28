import { useState, type ReactNode } from "react"
import { useTranslation } from "react-i18next"
import { Check, ChevronDown } from "lucide-react"
import {
  differenceInCalendarDays,
  format,
  parseISO,
  startOfMonth,
  subMonths,
} from "date-fns"
import { enUS, zhCN } from "date-fns/locale"
import { useIsMobile } from "@/hooks/use-mobile"
import { Calendar } from "./ui/calendar"
import { Button } from "./ui/button"
import {
  Command,
  CommandInput,
  CommandEmpty,
  CommandList,
  CommandItem,
} from "./ui/command"
import { Popover, PopoverTrigger, PopoverContent } from "./ui/popover"
import { type UsagePeriod, usageWindow } from "@/lib/usage-period"

function Trigger({
  label,
  text,
  icon,
}: {
  label: string
  text: string
  icon?: ReactNode
}) {
  return (
    <PopoverTrigger
      aria-label={label + " · " + text}
      className="group flex h-9 max-w-full min-w-0 cursor-pointer items-center gap-3 rounded-full bg-muted/75 px-3.5 text-sm whitespace-nowrap transition-colors outline-none hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring data-[state=open]:bg-muted data-[state=open]:ring-2 data-[state=open]:ring-foreground"
    >
      <span className="shrink-0 border-r border-foreground/10 pr-3 text-muted-foreground">
        {label}
      </span>
      <span className="flex max-w-[min(26rem,55vw)] min-w-0 items-center gap-2">
        {icon}
        <span className="truncate">{text}</span>
      </span>
      <ChevronDown className="size-4 shrink-0 transition-transform group-data-[state=open]:rotate-180" />
    </PopoverTrigger>
  )
}

type Option = { id: string; name: string; detail?: string; icon?: ReactNode }

export function UsageFilter({
  label,
  options,
  value,
  onChange,
  placeholder,
  all = false,
}: {
  label: string
  options: Option[]
  value: string
  onChange: (id: string) => void
  placeholder: string
  all?: boolean
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const items: Option[] = all
    ? [{ id: "all", name: t("dashboard.all") }, ...options]
    : options
  const selected = items.find((o) => o.id === value)
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <Trigger
        label={label}
        icon={selected?.icon}
        text={selected?.name ?? "#" + value}
      />
      <PopoverContent
        align="start"
        sideOffset={8}
        collisionPadding={12}
        className="w-fit max-w-[min(24rem,92vw)] min-w-[min(15rem,90vw)] overflow-hidden rounded-xl p-0 shadow-lg"
      >
        <Command
          label={label}
          className="p-0 [&_[data-slot=command-input-wrapper]]:border-b [&_[data-slot=command-input-wrapper]]:p-2 [&_[data-slot=input-group]]:border-none [&_[data-slot=input-group]]:bg-transparent"
        >
          <CommandInput placeholder={placeholder} aria-label={placeholder} />
          <CommandList className="max-h-[min(18rem,calc(var(--radix-popover-content-available-height)-3.5rem))] p-1">
            <CommandEmpty>{t("shell.noResults")}</CommandEmpty>
            {items.map((o) => (
              <CommandItem
                key={o.id}
                value={o.id}
                keywords={[o.name, o.detail ?? ""]}
                data-checked={o.id === value}
                onSelect={() => {
                  onChange(o.id)
                  setOpen(false)
                }}
                className="min-h-10 cursor-pointer rounded-lg px-2.5"
              >
                {o.icon}
                <span className="min-w-0 truncate" title={o.name}>
                  {o.name}
                </span>
                {o.detail && (
                  <span
                    className="max-w-44 truncate text-xs text-muted-foreground"
                    title={o.detail}
                  >
                    {o.detail}
                  </span>
                )}
              </CommandItem>
            ))}
          </CommandList>
        </Command>
      </PopoverContent>
    </Popover>
  )
}

export function UsageDateFilter({
  today,
  value,
  onChange,
}: {
  today: string
  value: UsagePeriod
  onChange: (v: UsagePeriod) => void
}) {
  const { t, i18n } = useTranslation()
  const mobile = useIsMobile()
  const [open, setOpen] = useState(false)
  const [anchor, setAnchor] = useState<Date>()
  const [custom, setCustom] = useState(false)
  const end = parseISO(today)
  const { from, to } = usageWindow(today, value)
  const start = parseISO(from)
  const finish = parseISO(to)
  const [month, setMonth] = useState(start)
  const zh = i18n.language.startsWith("zh")
  const presets = [
    ["today", t("timeRange.period.today")],
    ["yesterday", t("timeRange.period.yesterday")],
    [7, t("overview.lastDays", { count: 7 })],
    [30, t("overview.lastDays", { count: 30 })],
    [90, t("overview.lastDays", { count: 90 })],
    ["thisMonth", t("timeRange.period.thisMonth")],
    ["prevMonth", t("timeRange.period.prevMonth")],
    ["custom", t("dashboard.custom")],
  ] as const
  const display =
    typeof value === "object"
      ? format(start, "MM/dd") + " – " + format(finish, "MM/dd")
      : (presets.find(([id]) => id === value)?.[1] ?? "")
  const pick = (v: UsagePeriod) => {
    onChange(v)
    setOpen(false)
  }
  const commit = (a: Date, b: Date) =>
    pick({
      from: format(a < b ? a : b, "yyyy-MM-dd"),
      to: format(a < b ? b : a, "yyyy-MM-dd"),
    })
  return (
    <Popover
      open={open}
      onOpenChange={(next) => {
        if (next) {
          setAnchor(undefined)
          setCustom(typeof value === "object")
          setMonth(startOfMonth(mobile ? finish : subMonths(finish, 1)))
        }
        setOpen(next)
      }}
    >
      <Trigger label={t("overview.period")} text={display} />
      <PopoverContent
        align="start"
        sideOffset={8}
        collisionPadding={10}
        className="max-h-(--radix-popover-content-available-height) w-fit max-w-[calc(100vw-20px)] gap-0 overflow-auto rounded-xl p-1 shadow-lg md:flex-row"
      >
        <div className="grid grid-cols-4 gap-0.5 border-b pb-1 md:flex md:w-32 md:flex-col md:border-r md:border-b-0 md:pr-1 md:pb-0">
          {presets.map(([id, text]) => {
            const active = custom ? id === "custom" : id === value
            return (
              <button
                type="button"
                key={id}
                aria-pressed={active}
                className="flex min-h-9 cursor-pointer items-center justify-center gap-1 rounded-lg px-1 text-xs hover:bg-muted/70 aria-pressed:bg-muted md:min-h-10 md:justify-between md:px-2.5 md:text-sm"
                onClick={() => {
                  if (id === "custom") {
                    setAnchor(undefined)
                    setCustom(true)
                  } else pick(id)
                }}
              >
                {text}
                {active && <Check className="hidden size-4 md:block" />}
              </button>
            )
          })}
        </div>
        <div className="flex flex-col items-center">
          <Calendar
            mode="range"
            numberOfMonths={mobile ? 1 : 2}
            today={end}
            endMonth={end}
            month={month}
            onMonthChange={setMonth}
            locale={zh ? zhCN : enUS}
            weekStartsOn={0}
            showOutsideDays={false}
            className="[--cell-radius:999px] [--cell-size:min(2.25rem,11vw)] md:px-4 [&_[data-selected=true]:has([data-range-start=true][data-range-end=true])]:bg-transparent [&_[data-selected=true]:has([data-range-start=true][data-range-end=true])]:after:hidden"
            classNames={{
              week: "mt-0.5 flex w-full",
              today: "font-semibold underline underline-offset-4",
              disabled: "opacity-30",
            }}
            selected={
              anchor
                ? { from: anchor, to: anchor }
                : { from: start, to: finish }
            }
            disabled={(d) =>
              d > end ||
              (!!anchor && Math.abs(differenceInCalendarDays(d, anchor)) >= 90)
            }
            onSelect={(_, day) => {
              if (anchor) commit(anchor, day)
              else {
                setCustom(true)
                setAnchor(day)
              }
            }}
          />
          {custom && (
            <div className="flex w-full items-center justify-between gap-2 border-t p-2 text-xs text-muted-foreground">
              <span>
                {anchor ? format(anchor, "yyyy-MM-dd") : t("dashboard.range")}
              </span>
              {anchor && (
                <Button size="sm" onClick={() => commit(anchor, anchor)}>
                  {t("dashboard.singleDay")}
                </Button>
              )}
            </div>
          )}
        </div>
      </PopoverContent>
    </Popover>
  )
}
