import { useState, type ReactNode } from "react"
import { Check, ChevronsUpDown } from "lucide-react"
import { useTranslation } from "react-i18next"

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

/** Searchable model selector. An empty value represents the optional default. */
export function ModelPicker({
  models,
  value,
  onChange,
  defaultLabel,
  groupHeading,
  showSelectionCheck = false,
  renderAdornment,
  id,
  label,
  placeholder,
  className,
}: {
  models: readonly string[]
  value: string
  onChange: (model: string) => void
  defaultLabel?: string
  groupHeading?: string
  showSelectionCheck?: boolean
  renderAdornment?: (model: string) => ReactNode
  id?: string
  label?: string
  placeholder?: string
  className?: string
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const pick = (model: string) => {
    onChange(model)
    setOpen(false)
  }
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <Button
          id={id}
          type="button"
          variant="outline"
          role="combobox"
          aria-expanded={open}
          aria-label={label}
          disabled={!defaultLabel && models.length === 0}
          className={cn("w-72 justify-between font-normal", className)}
        >
          {!value && defaultLabel ? (
            <span className="truncate">{defaultLabel}</span>
          ) : !value && placeholder ? (
            <span className="truncate text-muted-foreground">
              {placeholder}
            </span>
          ) : (
            <span className="flex min-w-0 items-center gap-2">
              <VendorIcon
                name={value}
                vendor={vendorOfModel(value)}
                size="sm"
              />
              <span className="truncate font-mono">{value}</span>
              {renderAdornment?.(value)}
            </span>
          )}
          <ChevronsUpDown className="opacity-50" data-icon="inline-end" />
        </Button>
      </PopoverTrigger>
      <PopoverContent
        align="start"
        className="w-80 max-w-(--radix-popover-content-available-width) p-0"
      >
        <Command>
          <CommandInput
            aria-label={t("connect.findModel")}
            placeholder={t("connect.findModel")}
          />
          <CommandList className="max-h-[min(18rem,calc(var(--radix-popover-content-available-height)-3rem))]">
            <CommandEmpty>{t("filter.noMatch")}</CommandEmpty>
            {defaultLabel && (
              <CommandGroup>
                <CommandItem
                  value="default"
                  keywords={[defaultLabel]}
                  onSelect={() => pick("")}
                >
                  {showSelectionCheck && (
                    <Check className={cn(value && "opacity-0")} aria-hidden />
                  )}
                  {defaultLabel}
                </CommandItem>
              </CommandGroup>
            )}
            {defaultLabel && models.length > 0 && <CommandSeparator />}
            {models.length > 0 && (
              <CommandGroup heading={groupHeading}>
                {models.map((m) => (
                  <CommandItem
                    key={m}
                    value={`model:${m}`}
                    keywords={[m]}
                    onSelect={() => pick(m)}
                  >
                    {showSelectionCheck && (
                      <Check
                        className={cn(value !== m && "opacity-0")}
                        aria-hidden
                      />
                    )}
                    <VendorIcon name={m} vendor={vendorOfModel(m)} size="sm" />
                    <span className="truncate font-mono">{m}</span>
                    {renderAdornment?.(m)}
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
