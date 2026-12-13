/** One model's row in the price list, and the cells it is drawn with: prices per million tokens, cache writes, extras, capabilities and where the price comes from. */

import {
  AudioLines,
  BadgeCheck,
  Brain,
  Braces,
  ChevronRight,
  Database,
  Eye,
  FileText,
  Globe,
  type LucideIcon,
  Store,
  Video,
  Wrench,
  MoreHorizontal,
  Pencil,
  RotateCcw,
  Trash2,
} from "lucide-react"
import { type ReactNode, useState } from "react"
import { useTranslation } from "react-i18next"

import type { ModelPrice } from "@/api/types"
import { VendorIcon } from "@/components/vendor-icon"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip"
import { TableCell, TableRow } from "@/components/ui/table"
import { usd } from "@/lib/format"
import { vendorById, vendorOfModel } from "@/lib/vendors"
import {
  type Capability,
  capabilitiesOf,
  overrides,
  priceVendor,
  sourceKind,
  sourceOf,
} from "./filters"
import { PriceTiers, hasTiers } from "./price-tiers"
import { onlyBelow, showFrom, stickyEnd } from "@/components/responsive"
import { cn } from "@/lib/utils"

/** A token price, per million tokens, as `$2.50`; `—` when unset. */
export function perMillion(micro: number | null | undefined, lang: string) {
  return micro === null || micro === undefined ? "—" : usd(micro, lang)
}

/** A model with several prices, shown as one row that opens to them. */
export type GroupRow = {
  key: string
  prices: ModelPrice[]
  open: boolean
  onToggle: () => void
}

/**
 * One row of the price list: a price; in the by-model view also a model
 * whose prices fold under it (`group`, showing its lead price), or one
 * of those prices (`nested`).
 */
export function PriceRow({
  price: p,
  usage: u,
  canWrite,
  onEdit,
  onDelete,
  group,
  nested = false,
  inModelView = false,
  withheld = false,
  alias,
  modelActions,
  end,
  actions,
}: {
  price: ModelPrice
  usage?: { requests: number; cost: number }
  canWrite: boolean
  onEdit: (p: ModelPrice) => void
  onDelete: (p: ModelPrice) => void
  group?: GroupRow
  nested?: boolean
  inModelView?: boolean
  /** Greyed and struck through: a group's model it no longer offers. */
  withheld?: boolean
  /** The name used by this upstream, when it maps the client-facing name. */
  alias?: string | null
  modelActions?: ReactNode
  /** A cell of the caller's after usage, such as model state. */
  end?: ReactNode
  actions?: ReactNode
}) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  return (
    <TableRow
      className={cn(
        (group || canWrite) && "cursor-pointer",
        nested && "bg-muted/30"
      )}
      onClick={() => (group ? group.onToggle() : canWrite && onEdit(p))}
    >
      <TableCell className={showFrom("sm")}>
        {group ? <Sellers prices={group.prices} /> : <PriceSource price={p} />}
      </TableCell>
      <TableCell>
        <div className={cn("flex items-center gap-2", nested && "pl-6")}>
          {group ? (
            <ChevronRight
              aria-hidden
              className={cn(
                "size-4 shrink-0 text-muted-foreground transition-transform",
                group.open && "rotate-90"
              )}
            />
          ) : (
            inModelView &&
            !nested && <span aria-hidden className="w-4 shrink-0" />
          )}
          {/* The vendor column's icon, while it is hidden. */}
          <VendorIcon
            name={p.model}
            vendor={vendorById.get(priceVendor(p))}
            size="sm"
            className={onlyBelow("sm")}
          />
          {/* Long Bedrock ids wrap rather than widen the
              table. */}
          <div className="flex min-w-0 flex-col">
            <div className="group flex items-center gap-1">
              <span
                className={cn(
                  "font-mono wrap-anywhere whitespace-normal",
                  nested ? "text-xs text-muted-foreground" : "text-sm",
                  withheld && "text-muted-foreground line-through"
                )}
              >
                {breakable(group ? group.key : p.model)}
              </span>
              {modelActions}
            </div>
            {alias && (
              <span className="font-mono text-xs wrap-anywhere whitespace-normal text-muted-foreground">
                {t("upstreamDetail.sentAs", { model: alias })}
              </span>
            )}
            {!nested && (p.release_date || p.max_input_tokens) && (
              <span className="text-xs whitespace-normal text-muted-foreground tabular-nums">
                {[
                  p.release_date &&
                    t("prices.released", {
                      date: p.release_date,
                    }),
                  p.max_input_tokens &&
                    t("prices.context", {
                      size: contextSize(p.max_input_tokens),
                    }),
                ]
                  .filter(Boolean)
                  .join(" · ")}
              </span>
            )}
          </div>
        </div>
      </TableCell>
      <TableCell className="text-right text-sm tabular-nums">
        {perMillion(p.input, lang)}
      </TableCell>
      <TableCell
        className={cn("text-right text-sm tabular-nums", showFrom("sm"))}
      >
        {perMillion(p.output, lang)}
      </TableCell>
      <TableCell
        className={cn(
          "text-right text-sm text-muted-foreground tabular-nums",
          showFrom("md")
        )}
      >
        {perMillion(p.cache_read ?? p.input, lang)}
      </TableCell>
      <TableCell
        className={cn(
          "text-right text-sm text-muted-foreground tabular-nums",
          showFrom("lg")
        )}
      >
        <CacheWrite price={p} lang={lang} />
      </TableCell>
      <TableCell className={showFrom("2xl")}>
        <Extras price={p} />
      </TableCell>
      <TableCell className="text-center">
        <CapabilityCount price={p} />
      </TableCell>
      <TableCell
        className={cn("text-right text-sm tabular-nums", showFrom("2xl"))}
      >
        {u ? (
          <span className="flex flex-col">
            <span>{t("apiKeys.requests", { count: u.requests })}</span>
            <span className="text-xs text-muted-foreground">
              {usd(u.cost, lang)}
            </span>
          </span>
        ) : (
          <span className="text-muted-foreground">{t("apiKeys.idle")}</span>
        )}
      </TableCell>
      {end !== undefined && (
        <TableCell onClick={(e) => e.stopPropagation()}>{end}</TableCell>
      )}
      {actions && (
        <TableCell onClick={(e) => e.stopPropagation()}>{actions}</TableCell>
      )}
      {canWrite && group && <TableCell className={stickyEnd} />}
      {canWrite && !group && (
        <TableCell onClick={(e) => e.stopPropagation()} className={stickyEnd}>
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <Button
                variant="ghost"
                size="icon-sm"
                aria-label={t("upstreams.actions")}
              >
                <MoreHorizontal />
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end">
              <DropdownMenuGroup>
                <DropdownMenuItem onSelect={() => onEdit(p)}>
                  <Pencil />
                  {t(
                    sourceOf(p) === "builtin"
                      ? "prices.override"
                      : "common.edit"
                  )}
                </DropdownMenuItem>
              </DropdownMenuGroup>
              {sourceOf(p) === "custom" && (
                <>
                  <DropdownMenuSeparator />
                  <DropdownMenuGroup>
                    {overrides(p) ? (
                      <DropdownMenuItem onSelect={() => onDelete(p)}>
                        <RotateCcw />
                        {t("prices.restore")}
                      </DropdownMenuItem>
                    ) : (
                      <DropdownMenuItem
                        variant="destructive"
                        onSelect={() => onDelete(p)}
                      >
                        <Trash2 />
                        {t("common.delete")}
                      </DropdownMenuItem>
                    )}
                  </DropdownMenuGroup>
                </>
              )}
            </DropdownMenuContent>
          </DropdownMenu>
        </TableCell>
      )}
    </TableRow>
  )
}

/** Who sells a model: each price list's vendor icon, overlapping, and
 * how many prices it has. */
function Sellers({ prices }: { prices: ModelPrice[] }) {
  const { t } = useTranslation()
  // The maker's own price list, or the administrator's, before a cloud's.
  const vendors = [
    ...new Set(
      [...prices]
        .sort(
          (a, b) =>
            Number(sourceKind(a) === "cloud") -
            Number(sourceKind(b) === "cloud")
        )
        .map(priceVendor)
    ),
  ]
  return (
    <div className="flex items-center gap-3">
      <span className="flex -space-x-1.5">
        {vendors.slice(0, 4).map((id) => {
          const v = vendorById.get(id)
          return (
            <VendorIcon
              key={id}
              name={v?.name ?? id}
              vendor={v}
              className="ring-2 ring-card"
            />
          )
        })}
      </span>
      <span className="text-xs text-muted-foreground">
        {t("prices.sellers", { count: prices.length })}
      </span>
    </div>
  )
}

/** A model id that may wrap after its dots and slashes
 * (`us.anthropic.claude-…`), never inside a word or before `:0`. */
function breakable(model: string) {
  return model
    .split(/(?<=[./])/)
    .flatMap((part, i) => (i === 0 ? [part] : [<wbr key={i} />, part]))
}

/**
 * The vendor column: whose price this is, and under it where the price
 * comes from. A bundled one reads "Official" (the maker's own price) or
 * "Cloud price" (Bedrock's, which differs); one of the administrator's
 * reads "Custom", or "Changed" when it replaces a bundled price.
 */
function PriceSource({ price }: { price: ModelPrice }) {
  const { t } = useTranslation()
  const vendor = vendorById.get(priceVendor(price))
  const cloud =
    sourceOf(price) === "builtin" && price.price_setter === "bedrock"
  const [label, hint] =
    sourceOf(price) === "builtin"
      ? cloud
        ? ["prices.source.cloud", "prices.builtinCloudHint"]
        : ["prices.source.official", "prices.builtinHint"]
      : overrides(price)
        ? ["prices.source.changed", "prices.overrideHint"]
        : ["prices.source.custom", undefined]
  const Mark = cloud ? Store : sourceOf(price) === "builtin" ? BadgeCheck : null
  // A supplier's price says whose model it resells.
  const maker = cloud ? vendorOfModel(price.model) : undefined
  return (
    <div
      className="flex items-center gap-3"
      title={
        hint
          ? t(hint as "prices.builtinHint", { vendor: vendor?.name ?? "" })
          : undefined
      }
    >
      <VendorIcon name={vendor?.name ?? price.model} vendor={vendor} />
      <div className="flex min-w-0 flex-col">
        <span className="truncate text-sm">
          {vendor?.name ?? t("upstreams.filter.otherVendor")}
        </span>
        <span
          className={cn(
            "flex items-center gap-1 text-xs [&_svg]:size-3",
            overrides(price) ? "text-warning" : "text-muted-foreground"
          )}
        >
          {Mark && <Mark aria-hidden />}
          {t(label as "prices.source.official")}
          {maker && (
            <>
              <span aria-hidden>·</span>
              {maker.name}
            </>
          )}
        </span>
      </div>
    </div>
  )
}

/**
 * The cache write price, and under it the long-retention one (Anthropic's
 * 1-hour cache, OpenAI's 12-hour) when the model prices it apart. Shown as
 * billed: a price left unset is the input price, as the server charges it.
 */
function CacheWrite({ price: p, lang }: { price: ModelPrice; lang: string }) {
  const { t } = useTranslation()
  const write = p.cache_write ?? p.input
  return (
    <span className="flex flex-col items-end">
      <span>{perMillion(write, lang)}</span>
      {p.cache_write_long != null && (
        <span className="text-xs">
          {t("prices.cacheWriteLongShort", {
            price: perMillion(p.cache_write_long, lang),
          })}
        </span>
      )}
    </span>
  )
}

/** A context window as the model lists show it: `128K`, `1M`, `1.1M`. */
function contextSize(n: number): string {
  if (n >= 1_000_000) return `${+(n / 1_000_000).toFixed(1)}M`
  return `${Math.round(n / 1000)}K`
}

/** Each capability's mark, in the filter and the table. */
const CAPABILITY_ICONS: Record<Capability, LucideIcon> = {
  vision: Eye,
  tools: Wrench,
  reasoning: Brain,
  json: Braces,
  cache: Database,
  search: Globe,
  pdf: FileText,
  audio: AudioLines,
  video: Video,
}

export function CapabilityIcon({ capability }: { capability: Capability }) {
  const Icon = CAPABILITY_ICONS[capability]
  return <Icon aria-hidden />
}

const CAPABILITY_TONES: Record<Capability, string> = {
  vision: "tone-c1",
  tools: "tone-c6",
  reasoning: "tone-c7",
  json: "tone-c3",
  cache: "tone-neutral",
  search: "tone-c2",
  pdf: "tone-c4",
  audio: "tone-c5",
  video: "tone-c8",
}

function CapabilityCount({ price }: { price: ModelPrice }) {
  const { t, i18n } = useTranslation()
  const [open, setOpen] = useState(false)
  const capabilities = [...new Set(capabilitiesOf(price))]
  if (capabilities.length === 0)
    return <span className="text-sm text-muted-foreground">—</span>

  const count = capabilities.length.toLocaleString(i18n.language)
  return (
    <Tooltip open={open} onOpenChange={setOpen}>
      <TooltipTrigger asChild>
        <Badge
          asChild
          variant="secondary"
          className="h-6 min-w-6 cursor-pointer tabular-nums hover:bg-accent"
        >
          <button
            type="button"
            aria-label={t("prices.capabilityCount", { total: count })}
            onClick={(event) => {
              event.stopPropagation()
              event.preventDefault()
              setOpen(true)
            }}
          >
            {count}
          </button>
        </Badge>
      </TooltipTrigger>
      <TooltipContent
        sideOffset={6}
        className="max-w-[min(16rem,calc(100vw-2rem))] flex-wrap gap-1.5 bg-popover p-2.5 text-popover-foreground shadow-md ring-1 ring-border"
        arrowClassName="bg-popover fill-popover"
      >
        {capabilities.map((capability) => (
          <span
            key={capability}
            className={cn(
              "inline-flex h-6 items-center gap-1 rounded-md px-2 text-xs whitespace-nowrap ring-1 ring-inset [&>svg]:size-3.5",
              CAPABILITY_TONES[capability]
            )}
          >
            <CapabilityIcon capability={capability} />
            {t(`prices.capability.${capability}`)}
          </span>
        ))}
      </TooltipContent>
    </Tooltip>
  )
}

function Extras({ price: p }: { price: ModelPrice }) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  const badges: string[] = []
  if (p.fast_ratio != null)
    badges.push(t("prices.extra.fast", { ratio: p.fast_ratio / 1_000_000 }))
  if (p.web_search != null)
    badges.push(t("prices.extra.search", { price: usd(p.web_search, lang) }))
  if ((p.per_request ?? 0) > 0)
    badges.push(
      t("prices.extra.perRequest", { price: usd(p.per_request ?? 0, lang) })
    )
  const tiered = hasTiers(p)
  if (badges.length === 0 && !tiered)
    return <span className="text-sm text-muted-foreground">—</span>
  return (
    <span className="flex flex-wrap gap-1">
      {tiered && <PriceTiers price={p} />}
      {badges.map((b) => (
        <Badge key={b} variant="secondary" className="font-normal">
          {b}
        </Badge>
      ))}
    </span>
  )
}
