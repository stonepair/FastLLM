import { useState } from "react"
import { Check, ChevronsUpDown } from "lucide-react"
import { useTranslation } from "react-i18next"

import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import {
  Command,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
  CommandSeparator,
} from "@/components/ui/command"
import {
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "@/components/ui/popover"
import { VendorIcon } from "@/components/vendor-icon"
import { cn } from "@/lib/utils"
import { vendorOfModel } from "@/lib/vendors"

/** The default order, picked when no model is. */
export const DEFAULT = "__default"

/**
 * Which order to show: the group's default, or one model's. Searchable;
 * models with upstreams left out of their own order come first, then
 * models with their own order, then the rest (most served first, as
 * given).
 */
export function ModelPicker({
  models,
  own,
  waiting,
  value,
  onChange,
  withDefault = true,
}: {
  /** The group's models, most served first. */
  models: string[]
  /** Models with their own order. */
  own: Set<string>
  /** Models whose own order leaves upstreams out. */
  waiting: Set<string>
  value: string
  onChange: (model: string) => void
  /** Offer the default order too; off where one model must be chosen. */
  withDefault?: boolean
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const rank = (m: string) => (waiting.has(m) ? 0 : own.has(m) ? 1 : 2)
  const sorted = [...models].sort((a, b) => rank(a) - rank(b))
  const pick = (m: string) => {
    onChange(m)
    setOpen(false)
  }
  const tag = (m: string) =>
    waiting.has(m) ? (
      <Badge variant="outline" className="ml-auto text-warning">
        {t("groups.form.orderNeedsLook")}
      </Badge>
    ) : own.has(m) ? (
      <Badge variant="secondary" className="ml-auto">
        {t("groups.form.orderOwn")}
      </Badge>
    ) : null

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <Button
          type="button"
          variant="outline"
          role="combobox"
          aria-expanded={open}
          aria-label={t("groups.form.orderFor")}
          className="w-72 justify-between font-normal"
        >
          {value === DEFAULT ? (
            <span className="truncate">{t("groups.form.orderDefault")}</span>
          ) : (
            <span className="flex min-w-0 items-center gap-2">
              <VendorIcon
                name={value}
                vendor={vendorOfModel(value)}
                size="sm"
              />
              <span className="truncate font-mono">{value}</span>
              {tag(value)}
            </span>
          )}
          <ChevronsUpDown className="opacity-50" data-icon="inline-end" />
        </Button>
      </PopoverTrigger>
      <PopoverContent align="start" className="w-80 p-0">
        <Command>
          <CommandInput placeholder={t("groups.form.orderFind")} />
          <CommandList>
            <CommandEmpty>{t("filter.noMatch")}</CommandEmpty>
            {withDefault && (
              <CommandGroup>
                <CommandItem value={DEFAULT} onSelect={() => pick(DEFAULT)}>
                  <Check
                    className={cn(value !== DEFAULT && "opacity-0")}
                    aria-hidden
                  />
                  {t("groups.form.orderDefault")}
                </CommandItem>
              </CommandGroup>
            )}
            {withDefault && sorted.length > 0 && <CommandSeparator />}
            {sorted.length > 0 && (
              <CommandGroup heading={t("groups.form.orderByModel")}>
                {sorted.map((m) => (
                  <CommandItem key={m} value={m} onSelect={() => pick(m)}>
                    <Check
                      className={cn(value !== m && "opacity-0")}
                      aria-hidden
                    />
                    <VendorIcon name={m} vendor={vendorOfModel(m)} size="sm" />
                    <span className="truncate font-mono">{m}</span>
                    {tag(m)}
                  </CommandItem>
                ))}
              </CommandGroup>
            )}
          </CommandList>
        </Command>
      </PopoverContent>
    </Popover>
  )
}
