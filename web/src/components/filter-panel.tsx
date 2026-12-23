/**
 * Filters as one panel above a list: each dimension a labelled row of
 * chips. A chip that would leave nothing, given the other filters, is
 * left out (unless chosen), and a row with nothing left goes too, so the
 * panel only offers what narrows the list. A long row shows its first
 * few and folds the rest behind "+N more", unless told not to. Several values of one
 * dimension combine with "or", dimensions with "and".
 *
 * The toolbar's Filters button shows or hides it; each list says whether
 * it starts shown, and the choice is remembered per list in this browser.
 *
 * Composed of shadcn parts: a `Collapsible` around the toolbar and the
 * panel (`FilterRoot`), its trigger (`FilterButton`), a `Card`, a
 * `FieldSet` per dimension, and a multiple `ToggleGroup` for its values.
 */

import { useState, type ReactNode } from "react"
import { ListFilter } from "lucide-react"
import { useTranslation } from "react-i18next"

import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Card, CardContent } from "@/components/ui/card"
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
} from "@/components/ui/collapsible"
import { FieldLegend, FieldSet } from "@/components/ui/field"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip"

export type FilterOption = {
  value: string
  label: string
  /** Shown before the label, e.g. a vendor logo. */
  icon?: ReactNode
  /** Shown on hover, e.g. what a status code means. */
  hint?: string
  /** When known, how many matching entries remain. Empty options are hidden. */
  count?: number
}

export type FilterSection = {
  key: string
  title: string
  options: FilterOption[]
  selected: Set<string>
  onChange: (next: Set<string>) => void
  /** Fold a long row behind "+N more" (the default). */
  fold?: boolean
}

/** How many chips a folding row shows before "+N more". */
const FOLD_AT = 12

/** Whether the panel of the list `key` is shown, remembered in this
 * browser. Until someone opens or closes it, `initially`: shown for a
 * short list of dimensions, hidden where the panel would push the list
 * down a long way. */
export function useFilterPanel(
  key: string,
  initially: "shown" | "hidden" = "shown"
): [boolean, (open: boolean) => void] {
  const item = `fastllm.filters.${key}`
  const [open, setOpen] = useState(() => {
    try {
      return (localStorage.getItem(item) ?? initially) !== "hidden"
    } catch {
      return initially === "shown"
    }
  })
  return [
    open,
    (next: boolean) => {
      setOpen(next)
      try {
        localStorage.setItem(item, next ? "shown" : "hidden")
      } catch {
        /* private mode: just this visit */
      }
    },
  ]
}

/** Holds the toolbar with the Filters button, and the panel. */
export function FilterRoot({
  open,
  onOpenChange,
  className,
  children,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  className?: string
  children: ReactNode
}) {
  return (
    <Collapsible open={open} onOpenChange={onOpenChange} className={className}>
      {children}
    </Collapsible>
  )
}

/** Whether any section has a value to offer: else the panel would be an
 * empty card. */
function offers(sections: FilterSection[]): boolean {
  return sections.some((s) => available(s).options.length > 0)
}

/** The toolbar's Filters button: shows or hides the panel, and says how
 * many values are chosen. Disabled while there is nothing to filter by. */
export function FilterButton({ sections }: { sections: FilterSection[] }) {
  const { t } = useTranslation()
  const active = sections.reduce((n, s) => n + s.selected.size, 0)
  return (
    <CollapsibleTrigger asChild>
      <Button
        variant="outline"
        disabled={!offers(sections)}
        className="font-normal data-[state=open]:bg-muted"
      >
        <ListFilter data-icon="inline-start" />
        {t("filter.title")}
        {active > 0 && (
          <Badge variant="secondary" className="tabular-nums">
            {active}
          </Badge>
        )}
      </Button>
    </CollapsibleTrigger>
  )
}

export function FilterPanel({ sections }: { sections: FilterSection[] }) {
  if (!offers(sections)) return null
  return (
    <CollapsibleContent>
      <Card className="py-4">
        <CardContent className="flex flex-col gap-4 px-4">
          {sections
            .map(available)
            .map(
              (s) => s.options.length > 0 && <Section key={s.key} section={s} />
            )}
        </CardContent>
      </Card>
    </CollapsibleContent>
  )
}

/** The section with only the values that leave something, and the
 * chosen ones, so a choice can always be undone where it was made. A
 * section left with none is not drawn. */
export function available(s: FilterSection): FilterSection {
  return {
    ...s,
    options: s.options.filter(
      (o) => o.count === undefined || o.count > 0 || s.selected.has(o.value)
    ),
  }
}

function Section({ section: s }: { section: FilterSection }) {
  const { t } = useTranslation()
  const [all, setAll] = useState(false)
  const long = (s.fold ?? true) && s.options.length > FOLD_AT
  // Chosen values stay in view even where they would be folded away.
  const shown =
    all || !long
      ? s.options
      : s.options.filter((o, i) => i < FOLD_AT || s.selected.has(o.value))
  const hidden = s.options.length - shown.length
  return (
    <FieldSet className="gap-2">
      <FieldLegend
        variant="label"
        className="mb-0 font-normal text-muted-foreground data-[variant=label]:text-xs"
      >
        {s.title}
      </FieldLegend>
      <ToggleGroup
        type="multiple"
        size="sm"
        spacing={1}
        className="flex-wrap justify-start"
        value={[...s.selected]}
        onValueChange={(v) => s.onChange(new Set(v))}
        aria-label={s.title}
      >
        {shown.map((o) => {
          const chip = (
            <ToggleGroupItem
              key={o.value}
              value={o.value}
              aria-description={o.hint}
              className="font-normal"
            >
              {o.icon}
              {o.label}
            </ToggleGroupItem>
          )
          return o.hint ? (
            <Tooltip key={o.value}>
              <TooltipTrigger asChild>{chip}</TooltipTrigger>
              <TooltipContent>{o.hint}</TooltipContent>
            </Tooltip>
          ) : (
            chip
          )
        })}
        {long && (all || hidden > 0) && (
          <Button
            variant="ghost"
            size="sm"
            className="font-normal text-muted-foreground"
            onClick={() => setAll(!all)}
          >
            {all ? t("filter.less") : t("filter.more", { count: hidden })}
          </Button>
        )}
      </ToggleGroup>
    </FieldSet>
  )
}
