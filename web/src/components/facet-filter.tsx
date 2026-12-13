import { useMemo, useState, type ReactNode } from "react"
import { ChevronDown } from "lucide-react"
import { useTranslation } from "react-i18next"

import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { cn } from "@/lib/utils"
import { Checkbox } from "@/components/ui/checkbox"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import {
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "@/components/ui/popover"
import { Separator } from "@/components/ui/separator"

export type FacetOption = {
  value: string
  label: string
  /** Shown before the label, e.g. a vendor logo. */
  icon?: ReactNode
  /** Upstreams with this value. */
  count: number
}

/**
 * One filter dimension as a button that opens a checklist. Several
 * values of one dimension combine with "or"; dimensions combine with
 * "and". Long lists get a search box.
 */
export function FacetFilter({
  title,
  options,
  selected,
  onChange,
}: {
  title: string
  options: FacetOption[]
  selected: Set<string>
  onChange: (next: Set<string>) => void
}) {
  const { t } = useTranslation()
  const [query, setQuery] = useState("")
  const shown = useMemo(() => {
    const q = query.trim().toLowerCase()
    return q
      ? options.filter((o) => o.label.toLowerCase().includes(q))
      : options
  }, [options, query])
  const chosen = options.filter((o) => selected.has(o.value))

  function toggle(value: string, on: boolean) {
    const next = new Set(selected)
    if (on) next.add(value)
    else next.delete(value)
    onChange(next)
  }

  return (
    <Popover onOpenChange={(open) => !open && setQuery("")}>
      <PopoverTrigger asChild>
        <Button
          variant="outline"
          className={cn(
            "font-normal",
            chosen.length > 0 && "border-primary/60"
          )}
        >
          {title}
          {chosen.length === 1 ? (
            <Badge variant="secondary" className="max-w-32">
              <span className="truncate">{chosen[0].label}</span>
            </Badge>
          ) : chosen.length > 1 ? (
            <Badge variant="secondary" className="tabular-nums">
              {chosen.length}
            </Badge>
          ) : null}
          <ChevronDown data-icon="inline-end" className="opacity-60" />
        </Button>
      </PopoverTrigger>
      <PopoverContent align="start" className="w-64 gap-0 p-0">
        {options.length > 8 && (
          <div className="border-b p-2">
            <Input
              value={query}
              placeholder={t("upstreams.filter.find", { what: title })}
              className="h-8"
              onChange={(e) => setQuery(e.target.value)}
            />
          </div>
        )}
        <ul className="max-h-72 overflow-y-auto p-1">
          {shown.length === 0 ? (
            <li className="px-2 py-3 text-center text-sm text-muted-foreground">
              {t("common.noData")}
            </li>
          ) : (
            shown.map((o) => (
              <li key={o.value}>
                <Label className="flex cursor-pointer items-center gap-2 rounded-md px-2 py-1.5 text-sm font-normal hover:bg-muted">
                  <Checkbox
                    checked={selected.has(o.value)}
                    onCheckedChange={(v) => toggle(o.value, v === true)}
                  />
                  {o.icon}
                  <span className="min-w-0 flex-1 truncate">{o.label}</span>
                </Label>
              </li>
            ))
          )}
        </ul>
        {selected.size > 0 && (
          <>
            <Separator />
            <div className="p-1">
              <Button
                variant="ghost"
                size="sm"
                className="w-full"
                onClick={() => onChange(new Set())}
              >
                {t("upstreams.filter.clearOne")}
              </Button>
            </div>
          </>
        )}
      </PopoverContent>
    </Popover>
  )
}
